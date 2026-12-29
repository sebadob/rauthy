use crate::oidc::consent_grant::{ConsentAsk, ConsentRequest, consent_to_ask, consented_docs};
use crate::ssf::{SsfActor, SsfAssuranceLevel};
use crate::user_values_validator::UserValuesValidator;
use actix_web::HttpRequest;
use actix_web::http::header;
use actix_web::http::header::{HeaderName, HeaderValue};
use rauthy_api_types::oidc::{GrantType, LoginConsent, LoginRefreshRequest, LoginRequest};
use rauthy_common::constants::COOKIE_MFA;
use rauthy_common::language::Language;
use rauthy_common::sha256;
use rauthy_common::utils::{get_rand, real_ip_from_req};
use rauthy_data::acr::Acr;
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::entity::auth_codes::{AuthCode, AuthCodeToSAwait};
use rauthy_data::entity::browser_id::BrowserId;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::consent_sources::ConsentContent;
use rauthy_data::entity::cred_stuff_detect::CredStuffDetect;
use rauthy_data::entity::forward_auth::ForwardAuthCallbackState;
use rauthy_data::entity::login_locations::LoginLocation;
use rauthy_data::entity::mfa_cookie::MfaCookie;
use rauthy_data::entity::one_time_password::{OtpLoginReq, OtpToSAwaitData};
use rauthy_data::entity::sessions::{Session, SessionState};
use rauthy_data::entity::user_consents::{PendingConsent, UserConsent};
use rauthy_data::entity::users::{AccountType, User};
use rauthy_data::entity::webauthn::auth_req::{WebauthnLoginReq, WebauthnToSAwaitData};
use rauthy_data::entity::webauthn::rk_token::ResidentKeyToken;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_data::{
    AuthStep, AuthStepAwaitMfa, AuthStepLoggedIn, AwaitToSAccept, MfaMethod, MfaMethods,
};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::ops::Add;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time;
use tokio::time::Instant;
use tracing::{error, trace, warn};
use zeroize::Zeroize;

// The time taken between a "user does not exists" and a "user needs to provide password".
// To prevent username enumeration, and since there is some work work todo between these 2 steps,
// we are recording the time it takes between these 2 points to delay a "user does not exist"
// response properly.
// The initial value is just a starting point. It will be moved to the actual time taken for each
// instance on the specific hardware after a couple of logins.
static TIME_TAKEN_FAST_PATH_MICROS: AtomicU64 = AtomicU64::new(100);

#[allow(clippy::too_many_arguments)]
pub async fn post_authorize(
    req: &HttpRequest,
    req_data: LoginRequest,
    client: Client,
    mut session: Session,
    has_password_been_hashed: &mut bool,
    add_login_delay: &mut bool,
    user_needs_mfa: &mut bool,
    user_failed_logins: &mut Option<i64>,
    browser_id: BrowserId,
) -> Result<AuthStep, ErrorResponse> {
    debug_assert!(*add_login_delay);
    debug_assert!(!*has_password_been_hashed);
    debug_assert!(!*user_needs_mfa);
    debug_assert!(user_failed_logins.is_none());

    // These depend on the client only and leak nothing about an account, so they run before a
    // password may be hashed: a request no client of ours would ever accept must not buy the work
    // of an Argon2id hash. Their failure is a request error and not a login attempt, so it gets
    // no login delay either.
    let client_checks = client
        .validate_enabled()
        .and_then(|()| client.validate_redirect_uri(&req_data.redirect_uri))
        .and_then(|()| client.validate_flow(GrantType::AuthorizationCode))
        .and_then(|()| client.get_validated_origin_header(req));
    let header_origin = match client_checks {
        Ok(origin) => origin,
        Err(err) => {
            *add_login_delay = false;
            if let Some(mut pwd) = req_data.password {
                pwd.zeroize();
            }
            return Err(err);
        }
    };

    let (user_res, is_rk_authenticated) = if let Some(code) = req_data.resident_key_token {
        let user_id = ResidentKeyToken::get_validated_user_id(&code, &session, &browser_id).await?;
        (User::find(user_id).await, true)
    } else if let Some(email) = req_data.email.clone() {
        (User::find_by_email(email).await, false)
    } else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "One of `resident_key_token` or `email` must be provided",
        ));
    };

    let mut user = match user_res {
        Ok(u) => u,
        Err(err) if err.is_server_error() => {
            if let Some(mut pwd) = req_data.password {
                pwd.zeroize();
            }
            return Err(err);
        }
        Err(err) => {
            // The UI does not show the password input form when there is no user yet.
            // To prevent username enumeration, we should not add a login delay if a user does not
            // even exist when the UI is in that phase where the user does not provide any
            // password.
            if req_data.password.is_none() {
                *add_login_delay = false;
            }
            CredStuffDetect::trigger(
                real_ip_from_req(req)?,
                req_data.email.as_deref().unwrap_or_default(),
                req_data.password.as_deref(),
            )
            .await;
            if let Some(mut pwd) = req_data.password {
                pwd.zeroize();
            }

            // Make sure to prevent username enumeration between "user does not exist" and
            // "user needs to provide a password". We need to do some work between those 2 points,
            // but for the best UX, we also don't want to apply the big login delay when hashing
            // passwords.
            time::sleep(Duration::from_micros(
                TIME_TAKEN_FAST_PATH_MICROS.load(Ordering::Relaxed),
            ))
            .await;

            return Err(err);
        }
    };
    let inst_user_found = Instant::now();

    // If a possibly existing mfa cookie does not match the given email, or the user
    // has webauthn or otp disabled in the meantime, ignore it
    let has_mfa_cookie = if (user.has_webauthn_enabled() || user.has_otp_enabled().await)
        && let Ok(c) = MfaCookie::parse_validate(&ApiCookie::from_req(req, COOKIE_MFA))
    {
        c.email == user.email
    } else {
        false
    };

    let account_type = user.account_type();
    let first_factor = if is_rk_authenticated || has_mfa_cookie || req_data.password.is_some() {
        FirstFactor::Proven
    } else {
        FirstFactor::Pending
    };

    // Only allow an empty password, if the user has a passkey only account or a valid MFA cookie.
    let user_must_provide_password = !is_rk_authenticated
        && req_data.password.is_none()
        && account_type != AccountType::Passkey
        && !has_mfa_cookie;
    if user_must_provide_password {
        trace!("No user password has been provided");

        // if we get here, the UI did the first step from the login form
        // -> username only without password
        // We should not add a delay in that case, because the user did nothing wrong, we just need
        // to get the password, because it is no passkey-only account.
        *add_login_delay = false;
        update_time_taken_fp(inst_user_found);

        return Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "User needs to provide a password",
        ));
    }
    update_time_taken_fp(inst_user_found);

    if account_type == AccountType::New {
        // the user has created an account, but no password has been set so far
        return Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "The account has not been set up yet",
        ));
    }

    if let Some(mut pwd) = req_data.password {
        *has_password_been_hashed = true;
        if let Err(err) = user.validate_password(pwd.clone()).await {
            if err.is_server_error() {
                pwd.zeroize();
                return Err(err);
            }

            let ip = real_ip_from_req(req)?;
            CredStuffDetect::trigger(ip, &user.email, Some(&pwd)).await;

            user.save_login_failure().await?;

            *user_failed_logins = user.failed_login_attempts;

            return Err(err);
        }

        // This would also send a location notification if an attacker only knows a password but
        // is later on unable to fully compromise an account when MFA is missing. However, this is
        // not really a false positive. We want to inform a user even if only the password got
        // stolen, so that users change them even without full account compromise.
        LoginLocation::spawn_background_check(user.clone(), req, browser_id)?;

        // In case of a webauthn login, the info will be updated on ceremony auth_finish.
        user.save_login_success().await?;
    }
    // If the password was correct, we don't want a login delay anymore.
    // It should only prevent username enumeration and brute force, not degrade the UX.
    *add_login_delay = false;

    // Very important to do these checks only AFTER a possibly existing password for the user was
    // validated to never leak data. The errors of these 2 checks are forwarded to the UI for better
    // UX, to inform the user about an issue with their account while their password was ok.
    // This means we do the work for hashing the password even for a disabled user, but it leaks
    // no data at all to someone who does not know the correct password.
    user.check_enabled()?;
    user.check_expired()?;

    // If we had a Resident Key authentication already, there is no need for another MFA request.
    let mfa_methods = if is_rk_authenticated {
        MfaMethods::empty()
    } else {
        user.allowed_mfa_methods().await
    };

    if !mfa_methods.is_empty() {
        *user_needs_mfa = true;
    }

    finish_authorize(
        req,
        user,
        client,
        &mut session,
        AuthorizeData {
            redirect_uri: req_data.redirect_uri,
            scopes: req_data.scopes,
            state: req_data.state,
            nonce: req_data.nonce,
            code_challenge: req_data.code_challenge,
            code_challenge_method: req_data.code_challenge_method,
            resource: req_data.resource,
            consent: req_data.consent,
            first_factor,
            header_origin,
            mfa_methods,
            is_forward_auth: req_data.fwda,
        },
        Some(user_needs_mfa),
        None,
    )
    .await
}

#[inline]
fn update_time_taken_fp(start: Instant) {
    // The way in which it's updated is not really thread-safe, and some values could get lost, but
    // we don't care. All we need is a good middle ground to prevent the enumeration. We only care
    // about doing it quickly here, hence the relaxed ordering and possibility to lose an update.
    TIME_TAKEN_FAST_PATH_MICROS.store(
        // The downcast of `start.elapsed().as_micros()` is fine. We will never even nearly need a
        // u128 for these. The expected micros are in the 2-digit or lower 3-digit range.
        u64::midpoint(
            TIME_TAKEN_FAST_PATH_MICROS.load(Ordering::Relaxed),
            start.elapsed().as_micros() as u64,
        ),
        Ordering::Relaxed,
    );
}

pub async fn post_authorize_refresh(
    req: &HttpRequest,
    mut session: Session,
    client: Client,
    header_origin: Option<(HeaderName, HeaderValue)>,
    req_data: LoginRefreshRequest,
) -> Result<AuthStep, ErrorResponse> {
    let user_id = session.user_id.as_ref().ok_or_else(|| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            "No linked user_id for already validated session",
        )
    })?;
    let user = User::find(user_id.clone()).await?;
    user.check_enabled()?;
    user.check_expired()?;

    let mfa_methods = if RauthyConfig::get().vars.lifetimes.session_renew_mfa {
        user.allowed_mfa_methods().await
    } else {
        MfaMethods::empty()
    };

    finish_authorize(
        req,
        user,
        client,
        &mut session,
        AuthorizeData {
            redirect_uri: req_data.redirect_uri,
            scopes: req_data.scopes,
            state: req_data.state,
            nonce: req_data.nonce,
            code_challenge: req_data.code_challenge,
            code_challenge_method: req_data.code_challenge_method,
            // the silent re-auth authorize request still carries the RFC 8707 `resource`,
            // thread it through so audience-bound tokens survive subsequent logins
            resource: req_data.resource,
            consent: req_data.consent,
            first_factor: FirstFactor::Proven,
            header_origin,
            mfa_methods,
            is_forward_auth: req_data.fwda,
        },
        None,
        None,
    )
    .await
}

pub(crate) struct AuthorizeData {
    pub redirect_uri: String,
    pub scopes: Option<Vec<String>>,
    pub state: Option<String>,
    pub nonce: Option<String>,
    pub code_challenge: Option<String>,
    pub code_challenge_method: Option<String>,
    pub resource: Option<String>,
    pub consent: Option<LoginConsent>,
    pub first_factor: FirstFactor,
    pub header_origin: Option<(HeaderName, HeaderValue)>,
    pub mfa_methods: MfaMethods,
    pub is_forward_auth: Option<bool>,
}

/// Whether a factor has proven the user before [`finish_authorize`]. Until one has, the user's
/// consent grant is neither shown nor used.
pub(crate) enum FirstFactor {
    /// The password, a resident key, a valid MFA cookie for the user's email, an upstream provider
    /// or a valid session of the user.
    Proven,
    /// Only the WebAuthn or OTP ceremony proves the user: a passkey-only account.
    Pending,
}

/// Expects the user checks already been done, but does all the necessary client validations.
/// `user_needs_mfa` is used to add a login delay during `POST /authorize` and not necessary
/// otherwise.
///
/// With `consent.enable`, fails with `ConsentRequired` carrying the `LoginConsentContent` JSON
/// as message when `data.consent` is missing and the user's grant does not cover the request
/// (always for [`FirstFactor::Pending`], whose grant is not used), or when `data.consent` is for
/// other content or not valid for the client, and with `ServiceUnavailable` for the back pressure
/// of the consent fetcher. A valid consent is written as the user's grant after the last required
/// factor: right away, or after the WebAuthn or OTP ceremony. The auth code gets only its
/// accepted scopes.
pub(crate) async fn finish_authorize(
    req: &HttpRequest,
    user: User,
    client: Client,
    session: &mut Session,
    data: AuthorizeData,
    user_needs_mfa: Option<&mut bool>,
    acr: Option<Acr>,
) -> Result<AuthStep, ErrorResponse> {
    // The assurance level this login proves, computed before `provider_level` is consumed by the
    // client validation below.
    let acr = if let Some(acr) = acr {
        acr
    } else if session.user_id.as_deref() == Some(user.id.as_str()) {
        // a session bound to this user has completed a ceremony, so it carries its level
        session
            .acr()
            .expect("a session bound to this user always carries its assurance level")
    } else {
        Acr::password()
    };

    client.validate_enabled()?;
    client
        .validate_mfa(&user, Some(acr))
        .await
        .inspect_err(|_| {
            // in this case, we do not want to add a login delay
            // the user password was correct, we only need an mfa being added to the account
            if let Some(needs_mfa) = user_needs_mfa {
                *needs_mfa = true;
            }
        })?;
    client.validate_user_groups(&user)?;
    client.validate_redirect_uri(&data.redirect_uri)?;
    client.validate_code_challenge(&data.code_challenge, &data.code_challenge_method)?;

    if let Some(resource) = data.resource.as_deref() {
        client.validate_resource_request(resource)?;
    }

    let mut scopes = client.sanitize_login_scopes(data.scopes.as_deref());

    let resource = data.resource.as_deref();
    if RauthyConfig::get()
        .vars
        .consent
        .missing_required_resource(&client, resource)
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "a `resource` is required",
        ));
    }
    let user_id = match data.first_factor {
        FirstFactor::Proven => Some(user.id.as_str()),
        FirstFactor::Pending => None,
    };
    let consent_req = ConsentRequest {
        client: &client,
        resource,
        scopes: &scopes,
        lang: Language::try_from(req).unwrap_or_default(),
    };
    let pending_consent = match data.consent {
        None => {
            if let Some(content) =
                consent_to_ask(&consent_req, user_id, ConsentAsk::IfNotCovered).await?
            {
                return Err(ErrorResponse::new(
                    ErrorResponseType::ConsentRequired,
                    content.to_json_escaped(),
                ));
            }
            None
        }
        Some(_) if !RauthyConfig::get().vars.consent.enable => None,
        Some(consent) => {
            // Read before a factor may have proven the user to keep its scopes, but only shown
            // once one has.
            let grant = UserConsent::find(&user.id, &client.id, resource).await?;
            let shown = user_id.and(grant.as_ref());
            match consented_docs(&consent_req, Some(&consent), shown).await? {
                None => None,
                Some(docs) => {
                    let accepted = &consent.accepted_scopes;

                    // The scopes of the grant this login did not request stay granted only while
                    // the content of the whole grant is unchanged: the same language, intro,
                    // terms and every scope. Of the requested ones, only the accepted stay.
                    let kept = grant
                        .as_ref()
                        .filter(|grant| grant.is_content_current(&docs))
                        .map_or_default(|grant| {
                            grant
                                .scopes()
                                .filter(|g| !scopes.iter().any(|s| s == g))
                                .map(String::from)
                                .collect::<Vec<_>>()
                        });
                    scopes.retain(|s| accepted.contains(s));
                    let mut grant_scopes = Vec::with_capacity(scopes.len() + kept.len());
                    // the auth code owns the requested scopes
                    grant_scopes.extend(scopes.iter().cloned());
                    grant_scopes.extend(kept);
                    grant_scopes.sort_unstable();
                    // the content of the granted scopes, from the documents the user confirmed
                    let content_hash = ConsentContent::build(&docs, &grant_scopes).content_hash;
                    Some(PendingConsent {
                        client_id: client.id.clone(),
                        client_created_micros: client.created_micros,
                        resource: data.resource.clone(),
                        scopes: grant_scopes,
                        content_hash,
                    })
                }
            }
        }
    };

    let config = RauthyConfig::get();
    let mut code_lifetime = Duration::from_secs(client.auth_code_lifetime as u64);
    // Use max TTL to allow time for either method when both are available
    let mfa_exp = data
        .mfa_methods
        .iter()
        .map(|m| match m {
            MfaMethod::Webauthn => config.vars.webauthn.req_exp,
            MfaMethod::Otp => config.vars.otp.exp,
        })
        .max();
    if let Some(mfa_exp) = mfa_exp {
        code_lifetime = code_lifetime.add(mfa_exp);
    }
    let need_tos_accept = user.needs_tos_update().await?;
    if need_tos_accept {
        code_lifetime = code_lifetime.add(config.vars.tos.accept_timeout);
    }
    let needs_user_update = UserValuesValidator::does_user_need_update(&user, &client.id).await?;

    let state = data.state.as_deref();
    let state_hash = if data.is_forward_auth == Some(true) {
        let state = state.unwrap_or_default();
        let cb = ForwardAuthCallbackState::from_str(state)?;
        if client.id != cb.client_id {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Mismatch in client_id for forward auth state",
            ));
        }
        if config.vars.access.session_validate_ip {
            let peer_ip = cb.peer_ip.to_string();
            let session_ip = session.remote_ip.as_deref().unwrap_or_default();
            if peer_ip.as_str() != session_ip {
                warn!(
                    "Mismatch in forward auth peer_ip for forward auth state. peer IP: {} / Session IP: {}",
                    peer_ip, session_ip
                );
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Mismatch in peer_ip for forward auth state",
                ));
            }
        }
        Some(sha256!(state.as_bytes()).to_vec())
    } else {
        // We do NOT save the state here on purpose. It exists on `AuthCode` only to harden
        // forward auth logins, where we manage the state, because we are also our own client.
        // The `state` is for hardening on the client side, which this function does not belong to.
        None
    };

    let code = AuthCode::new(
        user.id.clone(),
        client.id,
        client.created_micros,
        data.redirect_uri.clone(),
        Some(session.id.clone()),
        data.code_challenge,
        data.code_challenge_method,
        data.nonce,
        scopes,
        data.resource,
        state_hash,
        code_lifetime,
    );
    // safe downcase - originated from u32 and then only added tiny amounts
    code.save(code_lifetime.as_secs() as i64).await?;

    // a ceremony may be the only factor, the grant waits for the last one
    let pending_consent = match pending_consent {
        Some(pending) if data.mfa_methods.is_empty() => {
            pending.upsert(&user, req).await?;
            None
        }
        pending => pending,
    };

    // We don't need another location check - we can only get here with an already authenticated
    // session and no auth-check is being performed.

    let header_loc = code.build_location_header(data.state.as_deref());

    // check if we need to validate the 2nd factor
    if !data.mfa_methods.is_empty() {
        // MFA is required. Each allowed method gets its own login request in its own cache, all
        // under the same code. Starting any of them removes all of them.
        let step = AuthStepAwaitMfa {
            code: get_rand(48),
            header_csrf: Session::get_csrf_header(&session.csrf_token),
            header_origin: data.header_origin,
            email: user.email.clone(),
            mfa_methods: data.mfa_methods,
            active_otps: if data.mfa_methods.contains(MfaMethod::Otp) {
                user.get_otp_kind().await?
            } else {
                Vec::new()
            },
            session: session.clone(),
        };

        let header_origin = step
            .header_origin
            .as_ref()
            .map(|h| h.1.to_str().unwrap().to_string());

        for method in data.mfa_methods.iter() {
            match method {
                MfaMethod::Webauthn => {
                    WebauthnLoginReq {
                        code: step.code.clone(),
                        user_id: user.id.clone(),
                        header_loc: header_loc.clone(),
                        header_origin: header_origin.clone(),
                        tos_await_data: need_tos_accept.then(|| WebauthnToSAwaitData {
                            auth_code: code.id.clone(),
                            auth_code_lifetime: client.auth_code_lifetime,
                        }),
                        needs_user_update,
                        session_id: session.id.clone(),
                        pending_consent: pending_consent.clone(),
                    }
                    .save()
                    .await?;
                }
                MfaMethod::Otp => {
                    OtpLoginReq {
                        code: step.code.clone(),
                        user_id: user.id.clone(),
                        header_loc: header_loc.clone(),
                        header_origin: header_origin.clone(),
                        tos_await_data: need_tos_accept.then(|| OtpToSAwaitData {
                            auth_code: code.id.clone(),
                            auth_code_lifetime: client.auth_code_lifetime,
                        }),
                        needs_user_update,
                        session_id: session.id.clone(),
                        pending_consent: pending_consent.clone(),
                    }
                    .save()
                    .await?;
                }
            }
        }

        Ok(AuthStep::AwaitMfa(step))
    } else {
        // password only account
        let previous_state = session.state.clone();
        let previous_acr = if SsfActor::is_active() {
            match session.acr() {
                Some(acr) => Some(SsfAssuranceLevel::find_for_user(&user, acr).await?),
                None => None,
            }
        } else {
            None
        };
        session.set_authenticated(&user, acr).await?;

        if SsfActor::is_active()
            && previous_acr.is_some()
            && let Err(err) = SsfActor::assurance_level_change(
                user.id.clone(),
                previous_acr,
                SsfAssuranceLevel {
                    acr,
                    backup_eligible: None,
                },
            )
            .await
        {
            error!(?err, "Could not emit SSF assurance-level-change");
        }
        if previous_state == SessionState::Init
            && let Err(err) = SsfActor::session_established(&user, session).await
        {
            error!(?err, "Could not emit SSF session-established");
        }

        if need_tos_accept {
            let code_await = AuthCodeToSAwait {
                auth_code: code.id,
                await_code: AuthCodeToSAwait::generate_code(),
                auth_code_lifetime: client.auth_code_lifetime,
                header_loc,
                header_origin: data
                    .header_origin
                    .as_ref()
                    .map(|(_, v)| v.to_str().unwrap().to_string()),
                needs_user_update,
            };
            code_await.save().await?;

            Ok(AuthStep::AwaitToSAccept(AwaitToSAccept {
                code: code_await.await_code,
                user_id: user.id,
                header_csrf: Session::get_csrf_header(&session.csrf_token),
                header_origin: data.header_origin,
            }))
        } else {
            Ok(AuthStep::LoggedIn(AuthStepLoggedIn {
                user_id: user.id,
                email: user.email,
                header_loc: (header::LOCATION, HeaderValue::from_str(&header_loc)?),
                header_csrf: Session::get_csrf_header(&session.csrf_token),
                header_origin: data.header_origin,
                needs_user_update,
            }))
        }
    }
}
