use crate::oidc::consent_grant::effective_scope;
use crate::ssf::{SsfActor, SsfAssuranceLevel};
use crate::token_set::{
    AuthCodeFlow, AuthTime, ConsentCheck, DeviceCodeFlow, DpopFingerprint, SessionId, TokenScopes,
    TokenSet, cap_acr_for_user,
};
use actix_web::HttpRequest;
use actix_web::http::header::{HeaderName, HeaderValue};
use jiff::Timestamp;
use rauthy_api_types::oidc::GrantType;
use rauthy_common::constants::REFRESH_TOKEN_VALIDATION_LEN;
use rauthy_data::acr::Acr;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::devices::DeviceEntity;
use rauthy_data::entity::dpop_proof::DPoPProof;
use rauthy_data::entity::issued_tokens::IssuedToken;
use rauthy_data::entity::refresh_tokens::RefreshToken;
use rauthy_data::entity::refresh_tokens_devices::RefreshTokenDevice;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::user_consents::UserConsent;
use rauthy_data::entity::users::User;
use rauthy_data::entity::webauthn::passkey::PasskeyEntity;
use rauthy_data::events::event::Event;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::{JwtAmrValue, JwtRefreshClaims, JwtTokenType};
use rauthy_jwt::token::JwtToken;
use rauthy_metrics::{TOKENS_ISSUED, TokenFlow};
use std::ops::Add;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::{debug, error, warn};

/// Validates request parameters for the authorization and refresh endpoints
pub async fn validate_auth_code_req_params(
    req: &HttpRequest,
    client_id: &str,
    redirect_uri: &str,
    code_challenge: &Option<String>,
    code_challenge_method: &Option<String>,
) -> Result<(Client, Option<(HeaderName, HeaderValue)>), ErrorResponse> {
    let client = Client::find_maybe_ephemeral(String::from(client_id))
        .await
        .map_err(|mut err| {
            if err.error == ErrorResponseType::NotFound {
                err.message = format!("Client '{client_id}' does not exist").into();
            }
            err
        })?;

    client.validate_enabled()?;
    client.validate_redirect_uri(redirect_uri)?;
    client.validate_flow(GrantType::AuthorizationCode)?;
    let header = client.get_validated_origin_header(req)?;

    if client.challenge.is_some() {
        if code_challenge.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'code_challenge' is missing",
            ));
        }
        // 'plain' is the default method to be assumed by the OAuth specification when it is not
        // further specified.
        let method = if let Some(m) = code_challenge_method {
            m.to_owned()
        } else {
            String::from("plain")
        };
        client.validate_challenge_method(&method)?;
    }

    Ok((client, header))
}

/// `resource` is the optional RFC 8707 `resource` of the token request. It may only narrow the
/// resource granted to the refresh token, which with a single granted resource means it must
/// match it. Without it, the granted resource is carried forward unchanged.
pub async fn validate_and_refresh_token(
    client: Client,
    refresh_token: &str,
    resource: Option<&str>,
    req: &HttpRequest,
) -> Result<(TokenSet, Option<String>), ErrorResponse> {
    let clock_skew = RauthyConfig::get().vars.lifetimes.refresh_token_grace_time;
    let mut buf = Vec::with_capacity(256);
    // A usage before the `nbf` is the leak signal the `nbf` exists for. It is validated here like
    // every other claim, and its dedicated error type is what triggers the invalidation below -
    // the rule lives in the JWT validation only. Every other validation error is rejected as it
    // is, because it has innocent explanations like expiry or clock skew.
    if let Err(err) = JwtToken::validate_claims_into(
        refresh_token,
        Some(JwtTokenType::Refresh),
        clock_skew,
        &mut buf,
        false,
    )
    .await
    {
        if err.error == ErrorResponseType::JwtTokenNotValidYet {
            invalidate_early_usage(refresh_token).await;
        }
        return Err(refresh_error_as_invalid_grant(err));
    }
    let claims: JwtRefreshClaims =
        serde_json::from_slice(&buf).map_err(|err| refresh_error_as_invalid_grant(err.into()))?;

    // An underflow is impossible because the token is already validated at this point.
    // However, doing this additional check is a bit safer.
    // TODO use `std::hint::unlikely` as soon as it's part of stable rust
    if refresh_token.len() < REFRESH_TOKEN_VALIDATION_LEN {
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidGrant,
            "Invalid refresh token",
        ));
    }
    let (_, validation_str) =
        refresh_token.split_at(refresh_token.len() - REFRESH_TOKEN_VALIDATION_LEN);

    if client.id != claims.common.azp {
        // If this is a non-matching client.id, this is most probably a malicious request.
        // -> invalidate the refresh token immediately
        let device = if claims.common.did.is_some() {
            RefreshTokenDevice::find_opt(validation_str)
                .await
                .unwrap_or_else(|err| {
                    error!(?err, "looking up the refresh token of a client.id mismatch");
                    None
                })
        } else {
            None
        };
        let deleted = if let Some(rt) = device {
            rt.delete().await
        } else {
            match RefreshToken::find_opt(validation_str).await {
                Ok(Some(rt)) => rt.delete().await,
                Ok(None) => Ok(()),
                Err(err) => {
                    error!(?err, "looking up the refresh token of a client.id mismatch");
                    Ok(())
                }
            }
        };
        if let Err(err) = deleted {
            error!(?err, "deleting the refresh token of a failed refresh");
        }
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidGrant,
            "Mismatch in client.id",
        ));
    }

    // RFC 8707: a refresh can never widen or switch the granted resource
    if let Some(requested) = resource
        && claims.resource != Some(requested)
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidTarget,
            "the requested `resource` was not granted to the refresh token",
        ));
    }

    let header_origin = client.get_validated_origin_header(req)?;

    // validate DPoP proof
    let (dpop_fingerprint, dpop_nonce) = if let Some(cnf) = &claims.common.cnf {
        // if the refresh token contains the 'cnf' header, we must validate the DPoP as well
        if let Some(proof) = DPoPProof::opt_validated_from(req, &header_origin).await? {
            let fingerprint = proof.jwk_fingerprint()?;
            if fingerprint != cnf.jkt {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "The refresh token is bound to a missing DPoP proof",
                ));
            }
            debug!("DPoP-Bound refresh token accepted");
            (Some(DpopFingerprint(fingerprint)), proof.claims.nonce)
        } else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "The refresh token is bound to a missing DPoP proof",
            ));
        }
    } else {
        (None, None)
    };

    let ts = rotate_refresh_token(client, claims, validation_str, clock_skew, dpop_fingerprint)
        .await
        .map_err(refresh_error_as_invalid_grant)?;

    Ok((ts, dpop_nonce))
}

async fn rotate_refresh_token(
    client: Client,
    claims: JwtRefreshClaims<'_>,
    validation_str: &str,
    clock_skew: Duration,
    dpop_fingerprint: Option<DpopFingerprint>,
) -> Result<TokenSet, ErrorResponse> {
    enum Source {
        Token(RefreshToken),
        Device(RefreshTokenDevice),
    }

    let user = User::find(claims.uid.to_string()).await?;
    user.check_enabled()?;
    user.check_expired()?;
    client.validate_user_groups(&user)?;

    // a device token issued before `consent_exempt` existed is exempt by its signed `did`
    let consent = if claims.consent_exempt || claims.common.did.is_some() {
        ConsentCheck::Exempt
    } else {
        ConsentCheck::Required
    };

    // Both kinds of refresh tokens are kept until their replacement exists, to fence the rotation.
    // A failed row check is permanent for the token -> it is deleted.
    let now_plus_skew = Timestamp::now().add(clock_skew).as_second();
    let (rt_scope, session_id, source) = if let Some(device_id) = claims.common.did {
        let mut rt = RefreshTokenDevice::find_opt(validation_str)
            .await?
            .ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::NotFound,
                    "Device Refresh Token not found",
                )
            })?;

        let check = if rt.exp < now_plus_skew {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Device Refresh Token has expired",
            ))
        } else if rt.device_id != device_id {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "'device_id' does not match",
            ))
        } else if rt.user_id != user.id {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "'user_id' does not match",
            ))
        } else {
            Ok(())
        };
        if let Err(err) = check {
            if let Err(err) = rt.delete().await {
                error!(?err, "deleting the refresh token of a failed refresh");
            }
            return Err(err);
        }

        let device = match DeviceEntity::find(device_id).await {
            Err(err) if err.error == ErrorResponseType::NotFound => {
                if let Err(err) = rt.delete().await {
                    error!(?err, "deleting the refresh token of a failed refresh");
                }
                return Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Invalid refresh token",
                ));
            }
            Err(err) => return Err(err),
            Ok(device) => device,
        };
        if !device.is_for_client(&client) {
            // cascades to the device's refresh tokens
            if let Err(err) = DeviceEntity::invalidate(device_id).await {
                error!(?err, "deleting device authorized for a deleted client");
                if let Err(err) = rt.delete().await {
                    error!(?err, "deleting the refresh token of a failed refresh");
                }
            }
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid refresh token",
            ));
        }

        // Keep the device's expiries in line with the rotated tokens, like the initial grant
        // does, so the cleanup does not remove a device that is still in use. This happens
        // before any token is issued, so a failure leaves the source usable for a retry. The
        // update skips a device whose refresh tokens have been revoked since `find_opt`, and the
        // refresh stops there. How a revocation interleaves with each step of this refresh is
        // drawn at `DeviceEntity::delete_refresh_tokens`.
        let (access_exp, refresh_exp) = DeviceEntity::expiries(&client, Timestamp::now());
        if !DeviceEntity::update_exp(device_id, access_exp, refresh_exp).await? {
            if let Err(err) = rt.delete().await {
                error!(?err, "deleting the refresh token of a revoked device");
            }
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Device Refresh Token not found",
            ));
        }

        (rt.scope.take(), None, Source::Device(rt))
    } else {
        let mut rt = RefreshToken::find_opt(validation_str)
            .await?
            .ok_or_else(|| {
                ErrorResponse::new(ErrorResponseType::NotFound, "Refresh Token not found")
            })?;

        let check = if rt.exp < now_plus_skew {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Refresh Token has expired",
            ))
        } else if rt.user_id != user.id {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "'user_id' does not match",
            ))
        } else if rt.client_id != client.id {
            Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "'client_id' does not match",
            ))
        } else if !rt.is_for_client(&client) {
            Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid refresh token",
            ))
        } else {
            Ok(())
        };
        if let Err(err) = check {
            if let Err(err) = rt.delete().await {
                error!(?err, "deleting the refresh token of a failed refresh");
            }
            return Err(err);
        }

        let rt_scope = rt.scope.take();
        let vars = &RauthyConfig::get().vars.consent;
        let rt_scope = if vars.enable && consent == ConsentCheck::Required {
            if vars.missing_required_resource(&client, claims.resource) {
                tracing::warn!("refresh token without a `resource` for a client that requires one");
                return Err(ErrorResponse::new(
                    ErrorResponseType::InvalidGrant,
                    "a `resource` is required",
                ));
            }
            let Some(grant) = UserConsent::find(&user.id, &client.id, claims.resource).await?
            else {
                tracing::warn!("no consent grant for the refresh token");
                // it may have escaped a revocation and must not come back with a new consent
                RefreshToken::discard(&rt.id).await?;
                return Err(ErrorResponse::new(
                    ErrorResponseType::InvalidGrant,
                    "no consent grant for this client",
                ));
            };
            // `None` means the client's `default_scopes`, which the grant never narrows
            match rt_scope {
                None => None,
                Some(rt_scope) => {
                    let scope = effective_scope(&rt_scope, &grant, &client);
                    if scope.is_empty() {
                        tracing::warn!(
                            "no scope of the refresh token is covered by the consent grant"
                        );
                        return Err(ErrorResponse::new(
                            ErrorResponseType::InvalidGrant,
                            "the consent grant covers no scope of the refresh token",
                        ));
                    }
                    Some(scope)
                }
            }
        } else {
            rt_scope
        };

        (
            rt_scope,
            rt.session_id.take().map(SessionId),
            Source::Token(rt),
        )
    };

    // at this point, everything has been validated -> we can issue a new TokenSet safely
    debug!("Refresh Token - all good!");

    // A token refresh is NOT a fresh user authentication, so `last_login` must not be bumped
    // here - otherwise `auth_time` (derived from `last_login`) would advance on every refresh.
    // The `auth_time` is carried on the refresh token claims instead (see below).

    let auth_time = if let Some(ts) = claims.common.auth_time {
        AuthTime::given(ts)
    } else {
        // This is not 100% correct but will make the migration from older to new refresh
        // tokens smooth. In a future release, the `auth_time` can be set to 'required' in the
        // claims. Optional for now to still accept older tokens.
        // As soon as no old refresh tokens exist anymore, this branch will never be used anyway.
        AuthTime::now()
    };

    // Parse the wire strings into `JwtAmrValue` so the issuance pipeline stays typed.
    let amr = claims.common.amr.as_deref().map(|amr| {
        amr.iter()
            .map(|v| JwtAmrValue::from_str(v).unwrap())
            .collect::<Vec<_>>()
    });

    let previous_acr = claims
        .common
        .acr
        .map(|value| Acr::try_from(i32::from(value)).map_err(refresh_error_as_invalid_grant))
        .transpose()?;
    let (current_acr, _) = if SsfActor::is_active() {
        cap_acr_for_user(&user, previous_acr).await
    } else {
        (previous_acr, false)
    };
    let presented_session_id = session_id.as_ref().map(|sid| sid.0.clone());
    let result = TokenSet::from_user(
        &user,
        &client,
        auth_time,
        // a refresh carries its effective `acr` forward like any other claim
        current_acr,
        amr,
        dpop_fingerprint,
        None,
        rt_scope.map(TokenScopes::new),
        session_id,
        // carry the granted resource forward so the refreshed access token keeps its
        // audience binding; a refresh can never widen it
        claims.resource.map(String::from),
        AuthCodeFlow::No,
        // A refreshed device token must stay bound to its device: the access token keeps its
        // `did`, and the new refresh token is stored as a device refresh token again, so that
        // a device revocation still invalidates the whole chain.
        claims.common.did.map_or(DeviceCodeFlow::No, |did| {
            DeviceCodeFlow::Yes(did.to_string())
        }),
        consent,
    )
    .await;
    let ts = match result {
        Err(err) => {
            let deleted = match &source {
                Source::Token(rt) => rt.delete().await,
                Source::Device(rt) => rt.delete().await,
            };
            if let Err(err) = deleted {
                error!(?err, "deleting the refresh token of a failed refresh");
            }
            return Err(err);
        }
        Ok(ts) => ts,
    };

    let replacement_id = ts
        .refresh_token
        .as_deref()
        .map(|replacement| {
            replacement
                .len()
                .checked_sub(REFRESH_TOKEN_VALIDATION_LEN)
                .and_then(|start| replacement.get(start..))
                .ok_or_else(|| {
                    ErrorResponse::new(ErrorResponseType::Internal, "Invalid rotated refresh token")
                })
        })
        .transpose()?;
    match source {
        Source::Token(rt) => {
            let Some(replacement_id) = replacement_id else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "Missing rotated refresh token",
                ));
            };
            rt.finish_rotation(replacement_id).await?;
        }
        Source::Device(rt) => match replacement_id {
            // nothing to fence: the device token is consumed
            None => rt.delete_checked().await?,
            Some(replacement_id) => rt.finish_rotation(replacement_id).await?,
        },
    }

    if SsfActor::is_active()
        && let Some(session_id) = presented_session_id
        && let Err(err) = SsfActor::session_presented_by_id(&user, session_id).await
    {
        error!(?err, "Could not emit SSF session-presented after refresh");
    }

    if SsfActor::is_active()
        && let (Some(previous), Some(current)) = (previous_acr, current_acr)
        && previous > current
    {
        let result = async {
            let passkeys = if previous == Acr::Six || current == Acr::Six {
                PasskeyEntity::find_for_user(&user.id).await?
            } else {
                Vec::new()
            };
            let previous_level = SsfAssuranceLevel::from_passkeys(previous, &passkeys);
            let current_level = SsfAssuranceLevel::from_passkeys(current, &passkeys);
            SsfActor::assurance_level_change(user.id.clone(), Some(previous_level), current_level)
                .await
        }
        .await;
        if let Err(err) = result {
            error!(
                ?err,
                "Could not emit SSF assurance-level-change after ACR downgrade"
            );
        }
    }

    TOKENS_ISSUED[TokenFlow::Refresh as usize].fetch_add(1, Ordering::Relaxed);

    if RauthyConfig::get().vars.events.generate_token_issued {
        Event::token_issued("refresh", &client.id, Some(&user.email))
            .send()
            .await?;
    }

    Ok(ts)
}

/// Invalidates everything a refresh token used before its `nbf` originates from: the refresh
/// token itself, the `access_token` issued with it, and the session or device they come from -
/// but nothing else of the user. The rows are found by the token's validation string, so this
/// covers both kinds of refresh tokens, and a missing row just means there is nothing left to
/// invalidate. Every step is best-effort and logged, because the refresh answers `invalid_grant`
/// either way.
async fn invalidate_early_usage(refresh_token: &str) {
    if refresh_token.len() < REFRESH_TOKEN_VALIDATION_LEN {
        return;
    }
    let (_, validation_str) =
        refresh_token.split_at(refresh_token.len() - REFRESH_TOKEN_VALIDATION_LEN);

    let device_rt = RefreshTokenDevice::find_opt(validation_str)
        .await
        .unwrap_or_else(|err| {
            error!(
                ?err,
                "looking up the device refresh token of an early usage"
            );
            None
        });
    if let Some(device_rt) = device_rt {
        warn!("device refresh token used before its `nbf`, invalidating it");
        if let Err(err) = RefreshTokenDevice::discard(&device_rt.id).await {
            error!(
                ?err,
                "discarding the device refresh token of an early usage"
            );
        }
        if let Err(err) = IssuedToken::revoke_for_device(device_rt.device_id.as_str()).await {
            error!(?err, "revoking the issued tokens of an early usage");
        }
        if SsfActor::is_active()
            && let Err(err) = SsfActor::session_revoked_for_device(
                device_rt.user_id.clone(),
                device_rt.device_id.clone(),
            )
            .await
        {
            error!(
                ?err,
                "Could not emit SSF session-revoked for early device token usage"
            );
        }
        return;
    }

    let rt = RefreshToken::find_opt(validation_str)
        .await
        .unwrap_or_else(|err| {
            error!(?err, "looking up the refresh token of an early usage");
            None
        });
    let Some(rt) = rt else {
        return;
    };

    warn!("refresh token used before its `nbf`, invalidating it and its session");
    if let Err(err) = RefreshToken::discard(&rt.id).await {
        error!(?err, "discarding the refresh token of an early usage");
    }
    // The `access_token` issued with this refresh token goes with it, by its `jti`. That covers a
    // refresh token without a session, and the access token dies even when the session lookup
    // below finds nothing.
    if let Some(jti) = rt.access_token_jti.as_deref()
        && let Err(err) = IssuedToken::revoke(jti.to_string()).await
    {
        error!(?err, "revoking the access token of an early usage");
    }
    if let Some(sid) = rt.session_id.as_deref() {
        match Session::find(sid.to_string()).await {
            Ok(session) => {
                let session_id = session.id.clone();
                if let Err(err) = RefreshToken::delete_by_sid(session.id.clone()).await {
                    error!(?err, "deleting the refresh tokens of an early usage");
                }
                if let Err(err) = IssuedToken::revoke_for_session(&session.id, true).await {
                    error!(?err, "revoking the issued tokens of an early usage");
                }
                if let Err(err) = session.delete().await {
                    error!(?err, "deleting the session of an early usage");
                }
                if SsfActor::is_active()
                    && let Err(err) =
                        SsfActor::session_revoked(rt.user_id.clone(), Some(session_id)).await
                {
                    error!(
                        ?err,
                        "Could not emit SSF session-revoked for early token usage"
                    );
                }
            }
            // the session is already gone, so there is nothing left to invalidate
            Err(err) if err.error == ErrorResponseType::NotFound => {}
            Err(err) => error!(?err, "looking up the session of an early usage"),
        }
    }
}

/// RFC 6749 §5.2: a grant rejection is `invalid_grant`, a 5xx stays an infrastructure error.
fn refresh_error_as_invalid_grant(mut err: ErrorResponse) -> ErrorResponse {
    use actix_web::ResponseError;

    if err.status_code().is_client_error() {
        debug!(?err, "rejecting the refresh grant");
        err.error = ErrorResponseType::InvalidGrant;
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_refresh_error_as_invalid_grant() {
        for typ in [
            ErrorResponseType::BadRequest,
            ErrorResponseType::Forbidden,
            ErrorResponseType::Unauthorized,
        ] {
            let err = refresh_error_as_invalid_grant(ErrorResponse::new(typ, "some message"));
            assert_eq!(err.error, ErrorResponseType::InvalidGrant);
            assert_eq!(err.message, "some message");
        }

        for typ in [ErrorResponseType::Database, ErrorResponseType::Internal] {
            assert_eq!(
                refresh_error_as_invalid_grant(ErrorResponse::new(typ.clone(), "x")).error,
                typ
            );
        }
    }
}
