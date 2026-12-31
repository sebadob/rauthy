use crate::ssf::SsfActor;
use crate::token_set::{
    AuthCodeFlow, AuthTime, ConsentCheck, DeviceCodeFlow, TokenNonce, TokenScopes, TokenSet,
};
use actix_web::HttpResponse;
use jiff::Timestamp;
use rauthy_api_types::oidc::{OAuth2ErrorResponse, OAuth2ErrorTypeResponse, TokenRequest};
use rauthy_common::utils::new_store_id;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_dyn::ClientDyn;
use rauthy_data::entity::devices::{DeviceAuthCode, DeviceEntity};
use rauthy_data::entity::users::User;
use rauthy_data::events::event::Event;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::{TOKENS_ISSUED, TokenFlow};
use std::borrow::Cow;
use std::net::IpAddr;
use std::ops::{Add, Sub};
use std::sync::atomic::Ordering;
use tracing::{debug, error, warn};

/// Return a [TokenSet](crate::models::response::TokenSet) for the `device_code` flow
#[tracing::instrument(skip_all, fields(client_id = payload.client_id))]
pub async fn grant_type_device_code(peer_ip: IpAddr, payload: TokenRequest) -> HttpResponse {
    let Some(device_code) = &payload.device_code else {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::InvalidRequest,
            error_description: Some(Cow::from("`device_code` is missing")),
        });
    };

    // Acquire the distributed lock to serialize the read-modify-write cycle against the
    // user accept/decline path, so a stale read from this poll can never overwrite a
    // concurrent approval.
    let lock = match DeviceAuthCode::acquire_lock(device_code).await {
        Ok(lock) => lock,
        Err(err) => {
            error!(?err, "acquiring device code lock");
            return match err.error {
                ErrorResponseType::BadRequest => {
                    HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                        error: OAuth2ErrorTypeResponse::ExpiredToken,
                        error_description: Some(Cow::from(
                            "invalid `device_code` or request has expired",
                        )),
                    })
                }
                _ => HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from("internal error")),
                }),
            };
        }
    };

    let Ok(Some(mut code)) = DeviceAuthCode::find_by_device_code(device_code).await else {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::ExpiredToken,
            error_description: Some(Cow::from("invalid `device_code` or request has expired")),
        });
    };

    if Some(code.client_id.as_str()) != payload.client_id.as_deref() {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::InvalidRequest,
            error_description: Some(Cow::from("Invalid `client_id`")),
        });
    }

    // We need to check the device_code again, because the `find_by_device_code` uses the
    // `user_code` as cache index under the hood for smaller footprints and the ability to find it
    // in both ways without duplicated data.
    if !constant_time_eq::constant_time_eq(code.device_code.as_bytes(), device_code.as_bytes()) {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::UnauthorizedClient,
            error_description: Some(Cow::from("Invalid `device_code`")),
        });
    }

    if !constant_time_eq::constant_time_eq(
        // TODO compare to live-secret because of graceful secret migration
        code.client_secret.as_ref().map_or_default(String::as_bytes),
        payload
            .client_secret
            .as_ref()
            .map_or_default(String::as_bytes),
    ) {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::UnauthorizedClient,
            error_description: Some(Cow::from("Invalid `client_secret`")),
        });
    }

    // RFC 8707: a `resource` on the token request may only narrow (here: match) the
    // resource bound at the device authorization request, never widen or introduce a new one.
    if let Some(requested) = payload.resource.as_deref()
        && code.resource.as_deref() != Some(requested)
    {
        warn!("token request `resource` was not granted at the device authorization request");
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::InvalidTarget,
            error_description: Some(Cow::from(
                "the requested `resource` was not granted at the device authorization request",
            )),
        });
    }

    debug!("device oidc code poll request is valid");
    let mut error = OAuth2ErrorTypeResponse::AuthorizationPending;
    let mut error_description = Cow::default();

    // Check last_poll and make sure interval is being respected.
    // We allow it to be 500ms shorter than specified to not get into
    // possible problems with slightly inaccurate client implementations.
    let now = Timestamp::now();
    let interval = RauthyConfig::get().vars.device_grant.poll_interval;
    let poll_thres = now
        .sub(interval)
        .add(jiff::SignedDuration::from_millis(100));
    if poll_thres < code.last_poll {
        warn!("device does not respect the poll interval");
        code.warnings += 1;
        if code.warnings >= 3 {
            warn!("deleting device OIDC code request early because of not respected poll interval");

            error = OAuth2ErrorTypeResponse::AccessDenied;
            error_description = Cow::from("poll interval has not been respected");
            if let Err(err) = code.delete().await {
                // this should never happen
                error!(?err, "deleting DeviceAuthCode from the cache");
            }

            // Return early to not revive the just deleted code with an update below.
            return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                error,
                error_description: Some(error_description),
            });
        }
        error = OAuth2ErrorTypeResponse::SlowDown;
        error_description = Cow::from("must respect the poll interval");
    }

    // check validation
    if let Some(verified_by) = &code.verified_by {
        let user = match User::find(verified_by.clone()).await {
            Ok(user) => user,
            Err(err) => {
                // at this point, this should never fail - only if the DB went down in the meantime
                error!("{:?}", err);
                return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from(err.to_string())),
                });
            }
        };

        let client = match Client::find(code.client_id.clone()).await {
            Ok(client) => client,
            Err(err) => {
                // at this point, this should never fail - only if the DB went down in the meantime
                error!("{:?}", err);
                return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from(err.to_string())),
                });
            }
        };

        // the code was issued for a deleted client with the same id
        if !code.is_for_client(&client) {
            if let Err(err) = code.delete().await {
                error!(?err, "deleting DeviceAuthCode");
            }
            return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::ExpiredToken,
                error_description: Some(Cow::from("invalid `device_code` or request has expired")),
            });
        }

        // `force_mfa` is checked in `post_device_verify`, where the approving session is known.
        let access: Result<(), ErrorResponse> = user
            .check_enabled()
            .and_then(|()| user.check_expired())
            .and_then(|()| client.validate_user_groups(&user));
        if let Err(err) = access {
            if let Err(err) = code.delete().await {
                error!(?err, "deleting DeviceAuthCode");
            }
            return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::AccessDenied,
                error_description: Some(err.message),
            });
        }

        let (access_exp, refresh_exp) = DeviceEntity::expiries(&client, now);

        // Claim immediately before issuing tokens.
        let code: DeviceAuthCode = match DeviceAuthCode::find(code.user_code().to_string()).await {
            Ok(Some(code)) => code,
            Ok(None) => {
                return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::ExpiredToken,
                    error_description: Some(Cow::from(
                        "invalid `device_code` or request has expired",
                    )),
                });
            }
            Err(err) => {
                error!(?err, "claiming DeviceAuthCode");
                return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from("internal error")),
                });
            }
        };

        // The entry has been atomically claimed via `get_remove`. No concurrent operation
        // can modify it anymore, so the lock can be released before the expensive
        // token generation.
        drop(lock);

        let id = new_store_id();
        let device_id = id.clone();
        let device = DeviceEntity {
            id: id.clone(),
            client_id: code.client_id,
            user_id: Some(user.id.clone()),
            created: now.as_second(),
            access_exp,
            refresh_exp,
            peer_ip: peer_ip.to_string(),
            name: code.device_name.unwrap_or_else(|| id.clone()),
            client_created_micros: code.client_created_micros,
        };
        if let Err(err) = device.insert().await {
            error!("{:?}", err);
            return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::InvalidRequest,
                error_description: Some(Cow::from(err.to_string())),
            });
        }
        debug!("New Device with ID {id} has been created");

        // update timestamp if it is a dynamic client
        if client.is_dynamic()
            && let Err(err) = ClientDyn::update_used(&client.id).await
        {
            error!(
                "Error updating last_used timestamp for dyn client: {}",
                err.message
            );
        }

        let ts = match TokenSet::from_user(
            &user,
            &client,
            AuthTime::now(),
            None,
            None,
            None,
            code.nonce.map(TokenNonce),
            code.scopes.map(TokenScopes::new),
            None,
            code.resource,
            AuthCodeFlow::No,
            DeviceCodeFlow::Yes(id),
            // no consent step
            ConsentCheck::Exempt,
        )
        .await
        {
            Ok(ts) => ts,
            Err(err) => {
                error!(?err, "Building Device TokenSet");
                return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from(err.to_string())),
                });
            }
        };

        if SsfActor::is_active()
            && let Err(err) = SsfActor::session_established_for_device(&user, device_id).await
        {
            error!(
                ?err,
                "Could not emit SSF session-established for device code"
            );
        }

        TOKENS_ISSUED[TokenFlow::DeviceCode as usize].fetch_add(1, Ordering::Relaxed);

        if RauthyConfig::get().vars.events.generate_token_issued
            && let Err(err) = Event::token_issued("device_code", &client.id, Some(&user.email))
                .send()
                .await
        {
            error!(?err, "Cannot create device_code token issued event");
        }

        return HttpResponse::Ok().json(ts);
    }

    code.last_poll = now;
    if let Err(err) = code.save().await {
        // this should never happen
        error!(?err, "Error saving the DeviceAuthCode");
    }

    HttpResponse::BadRequest().json(OAuth2ErrorResponse {
        error,
        error_description: Some(error_description),
    })
}
