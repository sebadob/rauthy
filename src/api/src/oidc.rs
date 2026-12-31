use crate::{ReqPrincipal, map_auth_step};
use actix_web::body::BoxBody;
use actix_web::cookie::time::OffsetDateTime;
use actix_web::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    CACHE_CONTROL, CONTENT_ENCODING, CONTENT_SECURITY_POLICY, CONTENT_TYPE, EntityTag, HeaderName,
    HeaderValue, VARY,
};
use actix_web::http::{StatusCode, header};
use actix_web::web::{Form, Json, Query};
use actix_web::{HttpRequest, HttpResponse, HttpResponseBuilder, ResponseError, get, post, web};
use jiff::Timestamp;
use rauthy_api_types::generic::LogoTheme;
use rauthy_api_types::oidc::{
    AuthRequest, CertsParams, DeviceAcceptedRequest, DeviceCodeResponse, DeviceGrantRequest,
    DeviceVerifyRequest, DeviceVerifyResponse, GrantType, JWKSCerts, JWKSPublicKeyCerts,
    LoginRefreshRequest, LoginRequest, LogoutRequest, OAuth2ErrorResponse, OAuth2ErrorTypeResponse,
    SessionInfoResponse, TokenInfo, TokenRequest, TokenRevocationRequest, TokenValidationRequest,
};
use rauthy_api_types::sessions::SessionState;
use rauthy_api_types::users::{LoginResponse, Userinfo};
use rauthy_common::compression::{ContentEncoding, compress_br_dyn, compress_gzip_dyn};
use rauthy_common::constants::{
    APPLICATION_JSON, COOKIE_MFA, HEADER_HTML, HEADER_RETRY_NOT_BEFORE, PROVIDER_ATPROTO,
    VARY_ENCODING, VARY_LOCALE,
};
use rauthy_common::language::Language;
use rauthy_common::sha256;
use rauthy_common::utils::{base64_encode, real_ip_from_req};
use rauthy_data::AuthStep;
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::auth_codes::authorization_redirect;
use rauthy_data::entity::auth_providers::{
    AuthProvider, AuthProviderTemplate, NewFederatedUserCreated,
};
use rauthy_data::entity::browser_id::{BrowserId, BrowserIdSetNew};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::devices::DeviceAuthCode;
use rauthy_data::entity::fed_cm::FedCMLoginStatus;
use rauthy_data::entity::ip_rate_limit::DeviceIpRateLimit;
use rauthy_data::entity::jwk::{CertsShape, JWKS, JWKSCached, JWKSPublicKey, JwkKeyPair};
use rauthy_data::entity::logos::{Logo, LogoType};
use rauthy_data::entity::mfa_cookie::MfaCookie;
use rauthy_data::entity::pow::PowEntity;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::theme::ThemeCssFull;
use rauthy_data::entity::users::User;
use rauthy_data::entity::well_known::WellKnown;
use rauthy_data::html::templates::{
    AuthorizeHtml, CallbackHtml, Error1Html, ErrorHtml, FrontendAction, HtmlTemplate,
};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::{
    AuthFlow, LOGIN_COMPLETE, LOGIN_SUCCESS, LoginMethod, POW_SOLVE_DURATION, RATE_LIMITED,
};
use rauthy_service::forward_auth::auth_header;
use rauthy_service::oidc::auth_providers::login_start::{
    IdpHintLoginStart, login_start_idp_hint, resolve_idp_hint,
};
use rauthy_service::oidc::consent_grant::{ConsentAsk, ConsentRequest, consent_to_ask};
use rauthy_service::oidc::{authorize, logout, token_info, token_revocation, userinfo, validation};
use rauthy_service::token_set::TokenSet;
use rauthy_service::{login_delay, oidc};
use spow::pow::Pow;
use std::borrow::Cow;
use std::mem;
use std::ops::Add;
use std::sync::LazyLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};
use validator::Validate;

const CERTS_CACHE_CONTROL: HeaderValue =
    HeaderValue::from_static("public, max-age=0, must-revalidate");

/// OIDC Authorization HTML
///
/// Starts the authorization_code flow. Log in with username / password.<br>
/// If one does not exist, a new session will be opened with the 'Init' state and set's a cookie.
#[utoipa::path(
    get,
    path = "/oidc/authorize",
    tag = "oidc",
    params(AuthRequest),
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest on invalid params", body = ErrorResponse),
    ),
)]
#[get("/oidc/authorize")]
pub async fn get_authorize(
    req: HttpRequest,
    accept_encoding: web::Header<header::AcceptEncoding>,
    browser_id: BrowserId,
    Query(params): Query<AuthRequest>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    params.validate()?;

    let principal = principal.into_inner();
    let lang = Language::try_from(&req).unwrap_or_default();

    let (client, origin_header) = match validation::validate_auth_code_req_params(
        &req,
        &params.client_id,
        &params.redirect_uri,
        &params.code_challenge,
        &params.code_challenge_method,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            error!("Client used invalid request parameters: {:?}", err.message);
            let status = err.status_code();
            let body = Error1Html::build(
                &lang,
                ThemeCssFull::find_theme_ts_rauthy().await?,
                status,
                err.message,
            );
            return Ok(ErrorHtml::response(body, status));
        }
    };
    // ephemeral clients cannot have a custom theme
    let client_id_theme = if client.is_ephemeral() {
        "rauthy"
    } else {
        &client.id
    };
    let theme_ts = ThemeCssFull::find_theme_ts(client_id_theme.to_string()).await?;

    // check prompt and max_age to possibly force a new session
    let force_new_session = if params.prompt.as_ref().is_some_and(|p| p.contains("login")) {
        true
    } else if let Some(max_age) = params.max_age {
        if let Some(session) = &principal.session {
            let session_created = session.exp
                - RauthyConfig::get()
                    .vars
                    .lifetimes
                    .session_lifetime
                    .as_secs() as i64;
            Timestamp::now().as_second() > session_created + max_age
        } else {
            true
        }
    } else {
        // We keep ignoring `select_account|create` options as they have no meaning with Rauthy.
        false
    };

    // check if the user needs to do a MFA login each time
    let mut action = FrontendAction::None;
    let mut mfa_user_id: Option<String> = None;
    if !force_new_session {
        // we need to check this because a user could deactivate MFA in another browser or
        // be deleted while still having existing mfa cookies somewhere else
        if let Ok(mfa_cooke) = MfaCookie::parse_validate(&ApiCookie::from_req(&req, COOKIE_MFA))
            && let Ok(user) = User::find_by_email(mfa_cooke.email.clone()).await
            && (user.has_webauthn_enabled() || user.has_otp_enabled().await)
        {
            mfa_user_id = Some(user.id);
            action = FrontendAction::MfaLogin(mfa_cooke.email);
        }
    }

    // RFC 9207 - error responses carry `iss` as well
    let redirect_error = |error: &str| {
        let loc = authorization_redirect(
            &params.redirect_uri,
            &[("error", error)],
            params.state.as_deref(),
            &RauthyConfig::get().issuer,
        );
        HttpResponse::Found()
            .insert_header(("location", loc))
            .finish()
    };

    // check for `prompt=none` and redirect if we don't have a valid session
    let prompt_none = params.prompt.as_ref().is_some_and(|p| p.contains("none"));
    let is_session_valid = !force_new_session && principal.validate_session_auth().is_ok();
    if prompt_none && !is_session_valid {
        return Ok(redirect_error("login_required"));
    }

    let resource = params.resource.as_deref();
    if let Some(resource) = resource
        && let Err(err) = client.validate_resource_request(resource)
    {
        warn!(
            "Invalid `resource` in the authorization request: {}",
            err.message
        );
        return Ok(redirect_error("invalid_target"));
    }
    if RauthyConfig::get()
        .vars
        .consent
        .missing_required_resource(&client, resource)
    {
        warn!("Authorization request without the `resource` the consent requires");
        return Ok(redirect_error("consent_required"));
    }

    // the consent to ask for, if the user's grant does not cover the request
    let prompt_consent = params
        .prompt
        .as_ref()
        .is_some_and(|p| p.contains("consent"));
    let ask = if prompt_consent {
        ConsentAsk::Always
    } else {
        ConsentAsk::IfNotCovered
    };
    let scopes = params
        .scope
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    let scopes = client.sanitize_login_scopes(Some(&scopes));
    // a valid session, or a valid MFA cookie for the user the form logs in, has proven the user,
    // whose grant may then be shown
    let user_id = if is_session_valid {
        principal
            .session
            .as_ref()
            .and_then(|s| s.user_id.as_deref())
    } else {
        mfa_user_id.as_deref()
    };
    let consent_req = ConsentRequest {
        client: &client,
        resource,
        scopes: &scopes,
        lang,
    };
    let consent = match consent_to_ask(&consent_req, user_id, ask).await {
        Ok(consent) => consent,
        Err(err) => return Ok(redirect_error(consent_error_code(&err))),
    };
    if prompt_none && consent.is_some() {
        return Ok(redirect_error("consent_required"));
    }

    let auth_providers_json = AuthProviderTemplate::get_all_json_template().await?;
    let logo_updated = Logo::find_updated(&client.id, &LogoType::Client, LogoTheme::Light).await?;
    let logo_updated_dark =
        Logo::find_updated(&client.id, &LogoType::Client, LogoTheme::Dark).await?;
    let favicon_updated = Logo::find_client_favicon_updated(&client.id).await?;

    let mut templates = Vec::with_capacity(13);
    templates.push(HtmlTemplate::AuthProviders(auth_providers_json));
    templates.push(HtmlTemplate::ClientName(client.name.unwrap_or_default()));
    templates.push(HtmlTemplate::ClientUrl(
        client.client_uri.unwrap_or_default(),
    ));
    templates.push(HtmlTemplate::ClientFaviconUpdated(favicon_updated));
    templates.push(HtmlTemplate::ClientLogoUpdated(logo_updated));
    templates.push(HtmlTemplate::ClientLogoUpdatedDark(logo_updated_dark));
    templates.push(HtmlTemplate::IsRegOpen(
        RauthyConfig::get().vars.user_registration.enable,
    ));
    templates.push(HtmlTemplate::PasswordResetLinkAlways(
        RauthyConfig::get().vars.access.password_reset_link_always,
    ));
    templates.push(HtmlTemplate::PasskeyRegType);
    if RauthyConfig::get().vars.atproto.enable {
        let provider_atproto = AuthProvider::find_by_iss(PROVIDER_ATPROTO.to_string()).await?;
        templates.push(HtmlTemplate::AtprotoId(provider_atproto.id));
    }

    // if the user is still authenticated and everything is valid -> immediate refresh, after the
    // consent if one is needed
    if is_session_valid && (consent.is_some() || !prompt_consent) {
        let csrf = principal.get_session_csrf_token()?;

        templates.push(HtmlTemplate::CsrfToken(csrf.to_string()));
        let action = match consent {
            Some(consent) => {
                templates.push(HtmlTemplate::ConsentContent(consent));
                FrontendAction::RefreshConsent
            }
            None => FrontendAction::Refresh,
        };
        templates.push(HtmlTemplate::LoginAction(action));

        let body = AuthorizeHtml::build(&lang, client_id_theme, theme_ts, &templates);
        Ok(build_authorize_resp(
            &accept_encoding,
            body,
            None,
            origin_header,
            &browser_id,
        ))
    } else {
        // check if we can re-use a still valid session or need to create a new one
        let session = if principal.session.is_some() {
            if principal.validate_session_auth_or_init().is_ok() {
                #[allow(clippy::unnecessary_unwrap)]
                principal.session.unwrap()
            } else {
                Session::new(
                    RauthyConfig::get().vars.lifetimes.session_lifetime,
                    Some(real_ip_from_req(&req)?),
                )
            }
        } else {
            Session::new(
                RauthyConfig::get().vars.lifetimes.session_lifetime,
                Some(real_ip_from_req(&req)?),
            )
        };

        if let Err(err) = session.upsert().await {
            let status = err.status_code();
            let body = Error1Html::build(&lang, theme_ts, status, err.message);
            return Ok(ErrorHtml::response(body, status));
        }

        // A hint that cannot be used is an error, also when a consent to ask for leaves the login
        // to the login page, which then continues with the `idp_hint` itself.
        if RauthyConfig::get().vars.auth_providers.server_side_hint
            && let Some(idp_hint) = params.idp_hint.as_deref()
        {
            let start = match resolve_idp_hint(idp_hint).await {
                Ok(provider) if consent.is_none() => {
                    login_start_idp_hint(&params, provider, lang).await
                }
                Ok(_) => Ok(None),
                Err(err) => Err(err),
            };
            match start {
                Ok(Some(start)) => return Ok(idp_hint_bridge_resp(start, &session, &browser_id)),
                Ok(None) => {}
                Err(err) => {
                    error!("Cannot start the upstream login of the `idp_hint`: {err}");
                    let status = err.status_code();
                    let body = Error1Html::build(&lang, theme_ts, status, err.message);
                    return Ok(ErrorHtml::response(body, status));
                }
            }
        }

        if let Some(consent) = consent {
            templates.push(HtmlTemplate::ConsentContent(consent));
        }
        templates.push(HtmlTemplate::CsrfToken(session.csrf_token.clone()));
        templates.push(HtmlTemplate::LoginAction(action));

        let body = AuthorizeHtml::build(&lang, client_id_theme, theme_ts, &templates);
        Ok(build_authorize_resp(
            &accept_encoding,
            body,
            Some(&session),
            origin_header,
            &browser_id,
        ))
    }
}

/// Stores the upstream PKCE verifier, the xsrf token and the session CSRF token where the login
/// page would have put them, and
/// forwards the browser to the upstream provider. The callback page then finishes the login as
/// usual.
const IDP_HINT_BRIDGE_JS: &str = "const d=JSON.parse(document.getElementById('d').textContent);\
localStorage.setItem('pkce_verifier_upstream',d.v);\
localStorage.setItem('provider_token',d.x);\
localStorage.setItem('sct',d.c);\
sessionStorage.setItem('provider_login_page',window.location.href);\
window.location.replace(d.l);";

static IDP_HINT_BRIDGE_CSP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "default-src 'none'; script-src 'sha256-{}'; base-uri 'none'; form-action 'none'; \
        frame-ancestors 'none';",
        base64_encode(sha256!(IDP_HINT_BRIDGE_JS.as_bytes()))
    )
});

fn idp_hint_bridge_resp(
    start: IdpHintLoginStart<'_>,
    session: &Session,
    browser_id: &BrowserId,
) -> HttpResponse {
    let body = idp_hint_bridge_body(
        &start.pkce_verifier,
        &start.xsrf_token,
        &session.csrf_token,
        start.location.to_str().unwrap_or_default(),
    );

    let mut builder = HttpResponse::Ok();
    builder
        .insert_header(HEADER_HTML)
        .insert_header((CONTENT_SECURITY_POLICY, IDP_HINT_BRIDGE_CSP.as_str()))
        .cookie(start.cookie)
        .cookie(session.client_cookie());
    if RauthyConfig::get().vars.fedcm.experimental_enable {
        builder.cookie(session.client_cookie_fed_cm());
    }
    if browser_id.needs_set_new() == BrowserIdSetNew::Yes {
        builder.cookie(BrowserId::new_cookie());
    }
    builder.body(body)
}

fn idp_hint_bridge_body(
    pkce_verifier: &str,
    xsrf_token: &str,
    csrf_token: &str,
    location: &str,
) -> String {
    // escaped for the `<script>` element it is embedded in
    let data = serde_json::json!({
        "v": pkce_verifier,
        "x": xsrf_token,
        "c": csrf_token,
        "l": location,
    })
    .to_string()
    .replace('<', "\\u003c")
    .replace('>', "\\u003e")
    .replace('&', "\\u0026");
    format!(
        r#"<!DOCTYPE html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><script id="d" type="application/json">{data}</script><script>{IDP_HINT_BRIDGE_JS}</script></head><body></body></html>"#
    )
}

/// The `error` of the authorization redirect when the consent to ask for cannot be resolved:
/// `temporarily_unavailable` for the back pressure of the consent fetcher, else `server_error`.
fn consent_error_code(err: &ErrorResponse) -> &'static str {
    if matches!(err.error, ErrorResponseType::ServiceUnavailable(_)) {
        debug!("The consent for the authorization request is busy: {err}");
        "temporarily_unavailable"
    } else {
        error!("Cannot resolve the consent for the authorization request: {err}");
        "server_error"
    }
}

fn build_authorize_resp(
    accept_encoding: &header::AcceptEncoding,
    body: String,
    session: Option<&Session>,
    origin_header: Option<(HeaderName, HeaderValue)>,
    browser_id: &BrowserId,
) -> HttpResponse {
    let (body, encoding): (BoxBody, Option<&'static str>) =
        if accept_encoding.contains(&"gzip".parse().unwrap()) {
            // for dynamic, fast compression, gzip wins over brotli
            (compress_gzip_dyn(body), Some("gzip"))
        } else if accept_encoding.contains(&"br".parse().unwrap()) {
            (compress_br_dyn(body), Some("br"))
        } else {
            (BoxBody::new(body), None)
        };

    let mut builder = HttpResponse::Ok();
    builder
        .insert_header(HEADER_HTML)
        .insert_header((VARY, VARY_ENCODING));
    if let Some(encoding) = encoding {
        builder.insert_header((CONTENT_ENCODING, encoding));
    }

    if browser_id.needs_set_new() == BrowserIdSetNew::Yes {
        builder.cookie(BrowserId::new_cookie());
    }
    if let Some(session) = session {
        builder.cookie(session.client_cookie());
        if RauthyConfig::get().vars.fedcm.experimental_enable {
            builder.cookie(session.client_cookie_fed_cm());
        }
    }
    if let Some(origin) = origin_header {
        builder
            .insert_header(origin)
            .insert_header((
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET"),
            ))
            .insert_header((
                ACCESS_CONTROL_ALLOW_CREDENTIALS,
                HeaderValue::from_static("true"),
            ));
    }

    builder.body(body)
}

/// POST login credentials to proceed with the authorization_code flow
///
/// This is the 2nd step of the authorization_code flow.<br>
/// The already validated params from the GET /auth/v1/oidc/authorize + Username + Password + CSRF
/// Token
/// + *rauthy-session* Cookie will be validated. On success, it will return an empty body but with
/// **Location** and possibly **Allowed-Origins** header set.<br>
/// If the user has MFA configured, this will be requested after a successful login via credentials
/// first.
///
/// **Permissions**
/// - `session-init`
/// - `session-auth`
#[utoipa::path(
    post,
    path = "/oidc/authorize",
    tag = "oidc",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Correct credentials, but needs to continue with MFA Login, one entry per method the user may choose", body = Vec<LoginResponse>),
        (status = 202, description = "Correct credentials and no MFA Login required, adds Location header"),
        (status = 400, description = "Password required, invalid form credentials, missing / bad input data, or `ConsentRequired` carrying the consent content to ask for", body = ErrorResponse),
        (status = 401, description = "Invalid authentication, expired session, or CSRF token error", body = ErrorResponse),
        (status = 503, description = "`ServiceUnavailable`: the consent fetcher is busy, retry after the `x-retry-not-before` timestamp", body = ErrorResponse),
    ),
)]
#[post("/oidc/authorize")]
pub async fn post_authorize(
    req: HttpRequest,
    Json(payload): Json<LoginRequest>,
    principal: ReqPrincipal,
    browser_id: BrowserId,
) -> Result<HttpResponse, ErrorResponse> {
    post_authorize_handle(req, payload, principal, browser_id).await
}

// extracted to be easily usable by post_dev_only_endpoints()
#[inline(always)]
pub async fn post_authorize_handle(
    req: HttpRequest,
    mut payload: LoginRequest,
    principal: ReqPrincipal,
    browser_id: BrowserId,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth_or_init()?;
    payload.validate()?;

    let start = Instant::now();

    let session = principal.get_session()?;

    let challenge = Pow::validate(&payload.pow)?;
    if let Some(dur_ms) = payload.pow_solve_dur_ms
        && dur_ms >= 0
    {
        POW_SOLVE_DURATION.record(u64::try_from(dur_ms).unwrap_or(u64::MAX));
    }
    PowEntity::check_prevent_reuse(challenge.to_string()).await?;

    // Before the user checks, so that neither error reveals anything about the credentials.
    let client = Client::find_maybe_ephemeral(mem::take(&mut payload.client_id)).await?;
    if RauthyConfig::get()
        .vars
        .consent
        .missing_required_resource(&client, payload.resource.as_deref())
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "a `resource` is required",
        ));
    }

    let uses_password_form = payload.email.is_some() && payload.resident_key_token.is_none();
    let uses_resident_key = payload.resident_key_token.is_some();
    let has_password = payload.password.is_some();

    let mut has_password_been_hashed = false;
    let mut add_login_delay = true;
    let mut user_needs_mfa = false;
    let mut user_failed_logins = None;

    let res = match authorize::post_authorize(
        &req,
        payload,
        client,
        session.clone(),
        &mut has_password_been_hashed,
        &mut add_login_delay,
        &mut user_needs_mfa,
        &mut user_failed_logins,
        browser_id,
    )
    .await
    {
        Ok(auth_step) => {
            // Record only when a password was actually presented and verified, because the
            // request shape alone cannot tell a password login from a session reuse or any
            // other credential-free authorize that still carries an email.
            if has_password_been_hashed {
                LOGIN_SUCCESS.fetch_add(LoginMethod::Password, AuthFlow::AuthorizationCode);
                if matches!(auth_step, AuthStep::LoggedIn(_)) {
                    LOGIN_COMPLETE.fetch_add(LoginMethod::Password, AuthFlow::AuthorizationCode);
                }
            } else if uses_resident_key {
                // Resident key logins complete inline here and never reach the webauthn finish.
                LOGIN_SUCCESS.fetch_add(LoginMethod::Webauthn, AuthFlow::AuthorizationCode);
                if matches!(auth_step, AuthStep::LoggedIn(_)) {
                    LOGIN_COMPLETE.fetch_add(LoginMethod::Webauthn, AuthFlow::AuthorizationCode);
                }
            }
            match map_auth_step(auth_step, &req, NewFederatedUserCreated::No).await {
                Err(err) if err.is_server_error() => {
                    return Err(login_delay::generic_server_error(&err));
                }
                res => res,
            }
        }
        Err(err) if is_consent_error(&err) => {
            // Only returned after the user checks: the consent content to ask for, which is not
            // logged and carries the user's grant only once a factor proved the user, or the
            // back pressure of the consent source or ephemeral client fetcher, to be retried.
            debug!(error = ?err.error, "POST /authorize asks for consent or a retry");
            return Err(err);
        }
        Err(err) => {
            if err.is_server_error() {
                return Err(login_delay::generic_server_error(&err));
            }
            warn!("POST /authorize Error: {:?}", err);
            // Credential and request errors always must return the exact same error type to prevent
            // information enumeration. Server errors are handled above with a generic 500 and
            // details only in the logs. The remaining exceptions, all returned only after the user
            // checks, are a missing MFA while the credentials were correct, an expired password, a
            // client group prefix mismatch, and, above, `ConsentRequired` and the back pressure of
            // the consent source or ephemeral client fetcher. In those cases, we return the
            // original error to be able to display the info in the UI.
            if user_needs_mfa {
                // in this case, we can return directly without any login delay
                return Err(err);
            }

            if let ErrorResponseType::PasswordRefresh = err.error {
                info!("User password has expired");
                return Err(err);
            }

            if let ErrorResponseType::Forbidden = err.error {
                // We only get a forbidden if there is a mismatch in group prefix restriction,
                // and we can return the "true" error directly for best UX.
                error!("User login with not matching client group prefix");
                return Err(err);
            }

            // Normalize by the submitted form step, even when the account does not exist.
            // Safari can retry a challenged POST and reuse its already consumed proof of work.
            let (kind, message) = match (uses_password_form, has_password) {
                (true, false) => (ErrorResponseType::PasswordRequired, "Password required"),
                (true, true) => (
                    ErrorResponseType::InvalidCredentials,
                    "Invalid user credentials",
                ),
                _ => (ErrorResponseType::Unauthorized, "Invalid user credentials"),
            };
            let err = Err(ErrorResponse::new(kind, message));
            if !add_login_delay {
                return err;
            }
            err
        }
    };

    let ip = real_ip_from_req(&req)?;
    login_delay::handle_login_delay(
        ip,
        start,
        res,
        has_password_been_hashed,
        user_failed_logins,
        true,
    )
    .await
}

/// `ConsentRequired` and the fetcher back pressure, which `POST /authorize` passes through instead
/// of the normalized credentials error.
fn is_consent_error(err: &ErrorResponse) -> bool {
    matches!(
        err.error,
        ErrorResponseType::ConsentRequired | ErrorResponseType::ServiceUnavailable(_)
    )
}

/// Immediate login refresh with valid session
///
/// This endpoint is used from the login form if an authenticated and valid session still exists
/// and the user wants to log in to another client. Since the session is still valid, an auth code
/// can be issued without further authentication checks to provide a better UX.
#[utoipa::path(
    post,
    path = "/oidc/authorize/refresh",
    tag = "oidc",
    request_body = LoginRefreshRequest,
    responses(
        (status = 202, description = "Accepted"),
        (status = 400, description = "BadRequest, or `ConsentRequired` carrying the consent content to ask for", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 503, description = "`ServiceUnavailable`: the consent fetcher is busy, retry after the `x-retry-not-before` timestamp", body = ErrorResponse),
    ),
)]
#[post("/oidc/authorize/refresh")]
pub async fn post_authorize_refresh(
    req: HttpRequest,
    Json(payload): Json<LoginRefreshRequest>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    payload.validate()?;

    let session = principal.into_inner().session.unwrap();

    let (client, header_origin) = validation::validate_auth_code_req_params(
        &req,
        &payload.client_id,
        &payload.redirect_uri,
        &payload.code_challenge,
        &payload.code_challenge_method,
    )
    .await?;

    let auth_step =
        authorize::post_authorize_refresh(&req, session, client, header_origin, payload).await?;
    map_auth_step(auth_step, &req, NewFederatedUserCreated::No).await
}

#[get("/oidc/callback")]
pub async fn get_callback_html(
    principal: ReqPrincipal,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth_or_init()?;

    let lang = Language::try_from(&req).unwrap_or_default();
    let body = CallbackHtml::build(&lang, ThemeCssFull::find_theme_ts_rauthy().await?);
    Ok(HttpResponse::Ok()
        .insert_header(HEADER_HTML)
        .insert_header((VARY, VARY_LOCALE))
        .body(body))
}

/// JWT Token public JWKS
///
/// Returns the Json Web Key Set (JWKS) for independent validation of the signed JWT Tokens.
#[utoipa::path(
    get,
    path = "/oidc/certs",
    tag = "oidc",
    params(CertsParams),
    responses(
        (status = 200, description = "Ok", body = JWKSCerts),
        (status = 304, description = "Not Modified on a matching `If-None-Match`"),
    ),
)]
#[get("/oidc/certs")]
pub async fn get_certs(
    req: HttpRequest,
    accept_encoding: Option<web::Header<header::AcceptEncoding>>,
    params: Query<CertsParams>,
) -> Result<HttpResponse, ErrorResponse> {
    // `skip_akp` defaults to the inverse of the PQC switch: a deployment that does not generate
    // post-quantum keys also does not serve them by default, and one that does publishes its `AKP`
    // keys unless a client asks for the reduced set.
    let shape = CertsShape {
        skip_okp: params.skip_okp.unwrap_or(false),
        skip_akp: params
            .skip_akp
            .unwrap_or(!RauthyConfig::get().vars.access.pqc_signatures_enabled),
        rfc_9864: params.rfc_9864.unwrap_or(false),
    };

    // RFC 9110 § 12.5.3: every coding with a non-zero weight is acceptable and the highest one
    // wins, which is exactly what actix's own negotiation on this typed header implements. Every
    // shape is cached pre-compressed under its own key and built with the static compression level,
    // once per shape and key rotation. It is rebuilt that rarely, so the best compression the
    // client accepts wins over the one that is cheapest to build.
    let encoding = match accept_encoding
        .map(web::Header::into_inner)
        .and_then(|ae| ae.negotiate([header::Encoding::brotli(), header::Encoding::gzip()].iter()))
    {
        Some(header::Encoding::Known(header::ContentEncoding::Brotli)) => ContentEncoding::Br,
        Some(header::Encoding::Known(header::ContentEncoding::Gzip)) => ContentEncoding::Gzip,
        _ => ContentEncoding::Identity,
    };
    let JWKSCached {
        etag,
        encoding,
        data,
    } = JWKS::find_certs_cached(encoding, shape).await?;
    let etag = EntityTag::new_strong(etag);

    // RFC 7232 § 3.1: a client sends the `ETag` of its last response back in `If-None-Match`.
    let quoted_etag = etag.to_string();
    let not_modified = req
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|if_none_match| {
            if_none_match == "*"
                || if_none_match
                    .split(',')
                    .any(|v| v.trim() == etag.tag() || v.trim() == quoted_etag)
        });

    // With ML-DSA keys this response is multiple kilobytes, and it only ever changes on a key
    // rotation, so a client which already has this exact response gets nothing back.
    if not_modified {
        // A `304` carries no payload, so the fields describing one,
        // `Content-Encoding` among them, stay out of it.
        return Ok(HttpResponse::NotModified()
            .insert_header((
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            ))
            .insert_header((header::ETAG, etag))
            .insert_header((CACHE_CONTROL, CERTS_CACHE_CONTROL))
            .insert_header((VARY, VARY_ENCODING))
            .finish());
    }

    Ok(HttpResponse::Ok()
        .insert_header((
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ))
        .insert_header((CONTENT_TYPE, APPLICATION_JSON))
        .insert_header((CONTENT_ENCODING, encoding.header()))
        .insert_header((VARY, VARY_ENCODING))
        .insert_header((header::ETAG, etag))
        .insert_header((CACHE_CONTROL, CERTS_CACHE_CONTROL))
        .body(data))
}

/// Single JWK by kid
///
/// Returns a single Json Web Key (JWK) by given kid
#[utoipa::path(
    get,
    path = "/oidc/certs/{kid}",
    tag = "oidc",
    responses((status = 200, description = "Ok", body = JWKSPublicKeyCerts)),
)]
#[get("/oidc/certs/{kid}")]
pub async fn get_cert_by_kid(
    kid: web::Path<String>,
    params: Query<CertsParams>,
) -> Result<HttpResponse, ErrorResponse> {
    let kid = kid.into_inner();
    let kp = JwkKeyPair::find(kid.clone()).await?;
    let pub_key = JWKSPublicKey::from_key_pair(&kp)?;

    // `CertsParams` shapes the collection response only. A key that is addressed by `kid` is
    // always served, and a client that asked to strip its kty from the collection still has to be
    // able to resolve that same key by `kid`.
    Ok(HttpResponse::Ok()
        .insert_header((
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ))
        .json(pub_key.into_pub_cert(params.rfc_9864.unwrap_or(false))))
}

/// POST for starting an OAuth 2 Device Authorization Grant flow
#[utoipa::path(
    post,
    path = "/oidc/device",
    tag = "oidc",
    request_body = DeviceGrantRequest,
    responses(
        (status = 200, description = "Ok", body = DeviceCodeResponse),
        (status = 400, description = "BadRequest", body = OAuth2ErrorResponse),
    ),
)]
#[post("/oidc/device")]
pub async fn post_device_auth(
    req: HttpRequest,
    Form(payload): Form<DeviceGrantRequest>,
) -> HttpResponse {
    if let Err(err) = payload.validate() {
        return ErrorResponse::from(err).error_response();
    }

    if RauthyConfig::get().vars.device_grant.rate_limit.is_some() {
        match real_ip_from_req(&req) {
            Err(err) => {
                error!("{err}");
                return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                    error_description: Some(Cow::from(
                        "internal error - cannot extract IP from request",
                    )),
                });
            }
            Ok(ip) => {
                match DeviceIpRateLimit::is_limited(ip.to_string()).await {
                    Ok(dt) => {
                        if let Some(dt) = dt {
                            RATE_LIMITED.fetch_add(1, Ordering::Relaxed);
                            return HttpResponse::TooManyRequests()
                                .insert_header((HEADER_RETRY_NOT_BEFORE, dt.as_second()))
                                .json(OAuth2ErrorResponse {
                                    error: OAuth2ErrorTypeResponse::InvalidRequest,
                                    error_description: Some(Cow::from(format!(
                                        "no further requests allowed before: {dt}",
                                    ))),
                                });
                        }
                    }
                    Err(_) => {
                        return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                            error: OAuth2ErrorTypeResponse::InvalidRequest,
                            error_description: Some(Cow::from(
                                "Internal Server Error - Cache Lookup",
                            )),
                        });
                    }
                }

                if let Err(err) = DeviceIpRateLimit::insert(ip.to_string()).await {
                    error!(?err, "inserting IP into the cache for rate-limiting",);
                }
            }
        }
    }

    let Ok(client) = Client::find(payload.client_id).await else {
        return HttpResponse::NotFound().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::InvalidClient,
            error_description: Some(Cow::from("`client_id` does not exist")),
        });
    };

    if !client.enabled {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::UnauthorizedClient,
            error_description: Some(Cow::from("Client has been disabled")),
        });
    }

    if let Err(err) = client.validate_flow(GrantType::DeviceCode) {
        return HttpResponse::Forbidden().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::UnauthorizedClient,
            error_description: Some(err.message),
        });
    }

    let scopes = if let Some(scopes) = payload.scope {
        let iter = scopes.split(' ').collect::<Vec<&str>>();
        for scope in iter {
            if !client.scopes.contains(scope) {
                return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
                    error: OAuth2ErrorTypeResponse::InvalidScope,
                    error_description: Some(Cow::from(format!(
                        "Allowed scopes: {}",
                        client.scopes
                    ))),
                });
            }
        }
        Some(scopes)
    } else {
        None
    };

    if client.confidential {
        let Some(secret) = payload.client_secret.clone() else {
            return HttpResponse::Unauthorized().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::UnauthorizedClient,
                error_description: Some(Cow::from("Missing `client_secret`")),
            });
        };
        if client.validate_secret(secret, &req).await.is_err() {
            return HttpResponse::Unauthorized().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::UnauthorizedClient,
                error_description: Some(Cow::from("Invalid `client_secret`")),
            });
        }
    }

    // RFC 8707: validated like on `/oidc/authorize` and bound to the device code
    if let Some(resource) = payload.resource.as_deref()
        && let Err(err) = client.validate_resource_request(resource)
    {
        return HttpResponse::BadRequest().json(OAuth2ErrorResponse {
            error: OAuth2ErrorTypeResponse::InvalidTarget,
            error_description: Some(err.message),
        });
    }

    // we are good - create the code
    let code = match DeviceAuthCode::new(
        scopes,
        client.id,
        client.created_micros,
        payload.client_secret,
        payload.nonce,
        payload.resource,
        payload.device_name,
    )
    .await
    {
        Ok(code) => code,
        Err(err) => {
            return HttpResponse::InternalServerError().json(OAuth2ErrorResponse {
                error: OAuth2ErrorTypeResponse::InvalidRequest,
                error_description: Some(err.message),
            });
        }
    };

    let user_code = code.user_code();
    let verification_uri = code.verification_uri();
    let verification_uri_complete = Some(code.verification_uri_complete());
    let resp = DeviceCodeResponse {
        device_code: &code.device_code,
        user_code,
        verification_uri,
        verification_uri_complete,
        expires_in: RauthyConfig::get()
            .vars
            .device_grant
            .code_lifetime
            .as_secs(),
        interval: Some(
            RauthyConfig::get()
                .vars
                .device_grant
                .poll_interval
                .as_secs(),
        ),
    };

    HttpResponse::Ok().json(resp)
}

/// POST for verifying an OAuth 2 Device Authorization Grant flow
#[utoipa::path(
    post,
    path = "/oidc/device/verify",
    tag = "oidc",
    request_body = DeviceVerifyRequest,
    responses(
        (status = 200, description = "Ok", body = DeviceVerifyResponse),
        (status = 400, description = "BadRequest", body = ErrorResponse),
    ),
)]
#[post("/oidc/device/verify")]
#[tracing::instrument(level = "debug", skip_all, fields(user_code = payload.user_code))]
pub async fn post_device_verify(
    Json(payload): Json<DeviceVerifyRequest>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    payload.validate()?;

    let challenge = Pow::validate(&payload.pow)?;
    if let Some(dur_ms) = payload.pow_solve_dur_ms
        && dur_ms >= 0
    {
        POW_SOLVE_DURATION.record(u64::try_from(dur_ms).unwrap_or(u64::MAX));
    }
    PowEntity::check_prevent_reuse(challenge.to_string()).await?;

    let mut device_code = DeviceAuthCode::find_pending(payload.user_code.clone())
        .await?
        .ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "DeviceAuthCode does not exist".to_string(),
            )
        })?;

    match payload.device_accepted {
        DeviceAcceptedRequest::Accept => {
            // The session tells whether this login actually used MFA, the device poll cannot.
            let client = Client::find(device_code.client_id.clone()).await?;
            if client.force_mfa && !principal.has_mfa_active() {
                return Err(ErrorResponse::new(
                    ErrorResponseType::MfaRequired,
                    "MFA is required for this client",
                ));
            }

            device_code.verified_by = Some(principal.user_id()?.to_string());
            device_code.save().await?;

            // If very unlucky, we might get a race-condition here because of no distributed
            // lock and the consistent, concurrent polling from the device waiting for approval.
            // The polling device will update the cached code with the last poll timestamp. When
            // this happens, there is a tiny window between fetching and validation, where a client
            // might update a just approved code with a stale device code that reverts the approval.
            // To counter this, we have this very short wait and refetch here to make sure our
            // approval got through.
            // 50ms is very conservative. The full poll check request will usually take less than
            // 1ms, and we also only need to do it once, since devices will usually wait at least
            // 5s between polls and are rate-limited.
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Some(mut device_code) = DeviceAuthCode::find_pending(payload.user_code).await?
                && device_code.verified_by.is_none()
            {
                device_code.verified_by = Some(principal.user_id()?.to_string());
                device_code.save().await?;
            }

            Ok(HttpResponse::Accepted().finish())
        }
        DeviceAcceptedRequest::Decline => {
            device_code.delete().await?;
            Ok(HttpResponse::NoContent().finish())
        }
        DeviceAcceptedRequest::Pending => {
            // Show the user which client the device logs in to, and as whom, before they accept.
            let client = Client::find(device_code.client_id).await?;
            let user = User::find(principal.user_id()?.to_string()).await?;
            Ok(HttpResponse::Ok().json(DeviceVerifyResponse {
                scopes: device_code.scopes,
                client_id: client.id,
                client_name: client.name,
                user_email: user.email,
                device_name: device_code.device_name,
            }))
        }
    }
}

/// Logout HTML page
///
/// Returns an HTML page which can be used for logging the user out. Invalidates the session and
/// deletes all possibly existing refresh tokens from the database. Does an automatic logout if the
/// `id_token_hint` is given.
#[utoipa::path(
    get,
    path = "/oidc/logout",
    tag = "oidc",
    params(LogoutRequest),
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
    ),
)]
#[get("/oidc/logout")]
pub async fn get_logout(
    req: HttpRequest,
    Query(params): Query<LogoutRequest>,
    principal: Option<ReqPrincipal>,
) -> Result<HttpResponse, ErrorResponse> {
    if let Err(err) = params.validate() {
        return Ok(ErrorResponse::from(err).error_response());
    }

    if params.id_token_hint.is_some() {
        logout::post_logout_handle(req, params, None).await
    } else if let Some(principal) = principal {
        // If we get any logout errors, maybe because there is no session anymore or whatever
        // happens, just redirect to Rauthys root page, since the user is not logged-in anyway
        // anymore.
        if principal.validate_session_auth().is_err() {
            return Ok(HttpResponse::build(StatusCode::from_u16(302).unwrap())
                .insert_header(("location", "/auth/v1/"))
                .finish());
        }

        Ok(
            logout::get_logout_html(req, principal.into_inner().session.unwrap())
                .await
                .unwrap_or_else(|_| {
                    HttpResponse::build(StatusCode::from_u16(302).unwrap())
                        .insert_header(("location", "/auth/v1/"))
                        .finish()
                }),
        )
    } else {
        Ok(HttpResponse::build(StatusCode::from_u16(302).unwrap())
            .insert_header(("location", "/auth/v1/"))
            .finish())
    }
}

/// Send the logout confirmation
///
/// This is the corresponding endpoint for the `GET /auth/v1/oidc/logout`
#[utoipa::path(
    post,
    path = "/oidc/logout",
    tag = "oidc",
    params(LogoutRequest),
    responses(
        (status = 200, description = "Ok without `post_logout_redirect_uri`"),
        (status = 301, description = "if a `post_logout_redirect_uri` was given"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
    ),
)]
#[post("/oidc/logout")]
pub async fn post_logout(
    Form(payload): Form<LogoutRequest>,
    principal: Option<ReqPrincipal>,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;
    let session = principal.and_then(|p| p.validate_session_auth().ok().cloned());
    logout::post_logout_handle(req, payload, session).await
}

/// Rotate JWKs
///
/// Rotates all currently exiting JWKs (Json Web Keys) for signing new tokens. This is a manual
/// operation currently, but this may be handled by a scheduler in the future.<br>
/// When the JWKs are rotated, all newly signed tokens from that point on will use the completely
/// random secure new JWKs.
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    post,
    path = "/oidc/rotate_jwk",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[post("/oidc/rotate_jwk")]
pub async fn rotate_jwk(principal: ReqPrincipal) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Secrets, AccessRights::Update)?;

    JWKS::rotate().await.map(|()| HttpResponse::Ok().finish())
}

/// Create a new session
///
/// You can use this endpoint to create a new session outside the `/authorize` page when logging
/// in. This endpoint is used inside Rauthy's integration tests internally and may be used, if you
/// want to create your own login or other user facing UI components.
/// This endpoint will return a session in `Init` state. You will need to log in and verify your
/// credentials, but it is a prerequisite for using the `/authorize` endpoint.
///
/// CAUTION: You will never see the returned CSRF token again - save it somewhere safe!
#[utoipa::path(
    post,
    path = "/oidc/session",
    tag = "oidc",
    responses(
        (status = 201, description = "Created"),
    ),
)]
#[post("/oidc/session")]
pub async fn post_session(
    principal: ReqPrincipal,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    if principal.validate_session_auth_or_init().is_ok() {
        return Ok(HttpResponse::Ok().finish());
    }

    let session = Session::new(
        RauthyConfig::get().vars.lifetimes.session_lifetime,
        real_ip_from_req(&req).ok(),
    );
    session.upsert().await?;
    let cookie = session.client_cookie();

    let timeout = OffsetDateTime::from_unix_timestamp(session.last_seen)
        .unwrap()
        .add(RauthyConfig::get().vars.lifetimes.session_lifetime);
    let info = SessionInfoResponse {
        id: session.id.as_str().into(),
        csrf_token: Some(session.csrf_token.as_str().into()),
        user_id: session.user_id.as_deref().map(Into::into),
        roles: session.roles.as_deref().map(Into::into),
        groups: session.groups.as_deref().map(Into::into),
        exp: OffsetDateTime::from_unix_timestamp(session.exp).unwrap(),
        timeout,
        state: SessionState::from(session.state()?),
    };

    if RauthyConfig::get().vars.fedcm.experimental_enable {
        Ok(HttpResponse::Created()
            .cookie(cookie)
            .cookie(session.client_cookie_fed_cm())
            .json(info))
    } else {
        Ok(HttpResponse::Created().cookie(cookie).json(info))
    }
}

/// OIDC sessioninfo
///
/// Returns information about the current session. This is currently only used in the Rauthy Admin
/// UI and does not make much sense anywhere else. Only works with a fully authenticated session.
#[utoipa::path(
    get,
    path = "/oidc/sessioninfo",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok", body = SessionInfoResponse),
    ),
)]
#[get("/oidc/sessioninfo")]
pub async fn get_session_info(principal: ReqPrincipal) -> HttpResponse {
    if let Err(err) = principal.validate_session_auth() {
        return HttpResponse::Unauthorized()
            .insert_header(FedCMLoginStatus::LoggedOut.as_header_pair())
            .json(err);
    }
    let session = match principal.get_session() {
        Ok(s) => s,
        Err(err) => {
            return HttpResponse::Unauthorized()
                .insert_header(FedCMLoginStatus::LoggedOut.as_header_pair())
                .json(err);
        }
    };
    if session.user_id.is_none() {
        return HttpResponse::InternalServerError().json(ErrorResponse::new(
            ErrorResponseType::Internal,
            "no user_id for authenticated session",
        ));
    }

    let timeout = OffsetDateTime::from_unix_timestamp(session.last_seen)
        .unwrap()
        .add(RauthyConfig::get().vars.lifetimes.session_timeout);
    let info = SessionInfoResponse {
        id: session.id.as_str().into(),
        csrf_token: None,
        user_id: session.user_id.as_deref().map(Into::into),
        roles: session.roles.as_deref().map(Into::into),
        groups: session.groups.as_deref().map(Into::into),
        exp: OffsetDateTime::from_unix_timestamp(session.exp).unwrap(),
        timeout,
        state: SessionState::from(
            session
                .state()
                .unwrap_or(rauthy_data::entity::sessions::SessionState::Unknown),
        ),
    };

    HttpResponse::Ok()
        .insert_header(FedCMLoginStatus::LoggedIn.as_header_pair())
        .json(info)
}

// TODO maybe generate a new csrf token each time this endpoint is used. This would boost the
// security but at the same time make it impossible to have 2 windows of rauthy open in 2 browsers
// at the same time, since they would invalidate each others XSRF tokens. Additionally, external
// clients could just use this endpoint (which they usually should not by specification) and
// generate a new token without the user knowing about it. --> Think about it
/// Session CSRF Token
///
/// Returns the CSRF token for the current session in exchange for a valid `access_token`.
/// Returning the CSRF token this way is safe, since it needs the Session Cookie + JWT Token, which
/// is never set as a cookie at all.
///
/// **Permissions**
/// - token-auth && session-auth
#[utoipa::path(
    get,
    path = "/oidc/sessioninfo/xsrf",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok", body = SessionInfoResponse),
    ),
)]
#[get("/oidc/sessioninfo/xsrf")]
pub async fn get_session_xsrf(principal: ReqPrincipal) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    let session = principal.get_session()?;

    let timeout = OffsetDateTime::from_unix_timestamp(session.last_seen)
        .unwrap()
        .add(RauthyConfig::get().vars.lifetimes.session_timeout);
    let info = SessionInfoResponse {
        id: session.id.as_str().into(),
        csrf_token: Some(session.csrf_token.as_str().into()),
        user_id: session.user_id.as_deref().map(Into::into),
        roles: session.roles.as_deref().map(Into::into),
        groups: session.groups.as_deref().map(Into::into),
        exp: OffsetDateTime::from_unix_timestamp(session.exp).unwrap(),
        timeout,
        state: SessionState::from(session.state()?),
    };
    Ok(HttpResponse::Ok().json(info))
}

/// The token endpoint for the OAuth2 / OIDC workflow.
///
/// The accepted options and values depend on the clients config.<br>
/// Username enumeration will be prevented and no matter if the request was successful or not, it
/// will always take about the same amount of time, except for the first 5-7 (successful) request
/// after a fresh restart of the application.
#[utoipa::path(
    post,
    path = "/oidc/token",
    tag = "oidc",
    request_body(content = TokenRequest, content_type = "application/x-www-form-urlencoded"),
    responses(
        (status = 200, description = "Ok", body = TokenSet),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[post("/oidc/token")]
#[tracing::instrument(level = "debug", skip_all, fields(grant_type = payload.grant_type.as_str()))]
pub async fn post_token(
    req: HttpRequest,
    browser_id: BrowserId,
    Form(payload): Form<TokenRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let ip = real_ip_from_req(&req)?;

    if payload.grant_type == GrantType::DeviceCode {
        // the `urn:ietf:params:oauth:grant-type:device_code` needs
        // a fully customized handling here with customized error response
        // to meet the oauth rfc
        return Ok(oidc::grant_type_device_code(ip, payload).await);
    }

    let start = Instant::now();
    let has_password_been_hashed = payload.grant_type == GrantType::Password;
    let mut user_failed_logins = None;

    let res = match oidc::get_token_set(payload, browser_id, req, &mut user_failed_logins).await {
        Ok((token_set, headers)) => {
            let mut builder = HttpResponseBuilder::new(StatusCode::OK);
            for h in headers {
                builder.insert_header(h);
            }
            let resp = builder.json(token_set);
            Ok(resp)
        }
        Err(err) => {
            error!("{}", err.message);
            if !has_password_been_hashed {
                return Err(err);
            }
            match &err.error {
                ErrorResponseType::Disabled
                | ErrorResponseType::NotFound
                | ErrorResponseType::PasswordExpired
                | ErrorResponseType::Unauthorized => Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Invalid user credentials",
                )),
                _ => Err(err),
            }
        }
    };

    login_delay::handle_login_delay(
        ip,
        start,
        res,
        has_password_been_hashed,
        user_failed_logins,
        true,
    )
    .await
}

#[utoipa::path(
    post,
    path = "/oidc/token/revoke",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[post("/oidc/token/revoke")]
pub async fn post_token_revoke(
    req: HttpRequest,
    Form(payload): Form<TokenRevocationRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    let cors_header = token_revocation::handle_token_revocation(req, payload).await?;

    if let Some((n, v)) = cors_header {
        Ok(HttpResponse::Ok()
            .insert_header((n, v))
            .insert_header((
                ACCESS_CONTROL_ALLOW_METHODS,
                header::HeaderValue::from_static("POST"),
            ))
            .insert_header((
                ACCESS_CONTROL_ALLOW_HEADERS,
                header::HeaderValue::from_static("authorization, content-type"),
            ))
            .finish())
    } else {
        Ok(HttpResponse::Ok().finish())
    }
}

/// The token introspection endpoint for OAuth2
///
/// By default, this endpoint requires authorization.
/// You can authorize in 2 different ways:
/// 1. `Basic` auth with `client_id:client_secret`
/// 2. `Bearer` JWT token
///
/// If your client application can't provide any, you can disable authorization for this endpoint
/// by setting `DANGER_DISABLE_INTROSPECT_AUTH=true` in the Rauthy config.
/// Only do this, if you know what you are doing and have other ways to prevent public access to
/// this endpoint.
#[utoipa::path(
    post,
    path = "/oidc/introspect",
    tag = "oidc",
    request_body = TokenValidationRequest,
    responses(
        (status = 200, description = "Ok", body = TokenInfo),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[post("/oidc/introspect")]
pub async fn post_token_introspect(
    req: HttpRequest,
    Form(payload): Form<TokenValidationRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let (info, cors_header) = token_info::get_token_info(&req, &payload.token).await?;
    if let Some((n, v)) = cors_header {
        Ok(HttpResponse::Ok()
            .insert_header((n, v))
            .insert_header((CONTENT_TYPE, APPLICATION_JSON))
            .insert_header((
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("POST"),
            ))
            .insert_header((
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization"),
            ))
            .body(info))
    } else {
        Ok(HttpResponse::Ok()
            .insert_header((CONTENT_TYPE, APPLICATION_JSON))
            .body(info))
    }
}

/// The userinfo endpoint for the OIDC standard.
///
/// Depending on the JWT token from the *Authorization* header, it will return information about
/// the requesting user / token.
#[utoipa::path(
    get,
    path = "/oidc/userinfo",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok", body = Userinfo),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/oidc/userinfo")]
pub async fn get_userinfo(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    let (info, cors_header) = userinfo::get_userinfo(req).await?;
    if let Some((n, v)) = cors_header {
        Ok(HttpResponse::Ok()
            .insert_header((n, v))
            .insert_header((
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET"),
            ))
            .insert_header((
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization"),
            ))
            .json(info))
    } else {
        Ok(HttpResponse::Ok().json(info))
    }
}

/// The userinfo endpoint for the OIDC standard.
///
/// Depending on the JWT token from the *Authorization* header, it will return information about
/// the requesting user / token.
#[utoipa::path(
    post,
    path = "/oidc/userinfo",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok", body = Userinfo),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[post("/oidc/userinfo")]
pub async fn post_userinfo(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    let (info, cors_header) = userinfo::get_userinfo(req).await?;
    if let Some((n, v)) = cors_header {
        Ok(HttpResponse::Ok()
            .insert_header((n, v))
            .insert_header((
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("POST"),
            ))
            .insert_header((
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization"),
            ))
            .json(info))
    } else {
        Ok(HttpResponse::Ok().json(info))
    }
}

/// GET forward authentication
///
/// This endpoint is very similar to the `/userinfo`, but instead of returning information about
/// the user inside the body, information is added to the headers with an empty body.
/// This makes it possible to use this endpoint in combination with a reverse proxy and can be used
/// for authn/authz on downstream applications via Headers.
///
/// However, header based authentication as a lot of pitfalls outside the scope of Rauthy and
/// you should only use it, if your downstream apps do not support OIDC natively, and you have no
/// other choice.
///
/// Even though forward auth can be used to check general authentication / access to an application,
/// it can never implement a really secure, proper way to mitigate potential CSRF Attacks. This is
/// something, that the downstream application would have to manage.
#[utoipa::path(
    get,
    path = "/oidc/forward_auth",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[get("/oidc/forward_auth")]
pub async fn get_forward_auth(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    let (info, _) = userinfo::get_userinfo(req).await?;

    let headers = &RauthyConfig::get().vars.auth_headers;
    if headers.enable {
        let mut builder = HttpResponse::Ok();
        for (name, value) in [
            auth_header(&headers.user, &info.id)?,
            auth_header(&headers.roles, &info.roles.join(","))?,
            auth_header(
                &headers.groups,
                &info.groups.map_or_default(|g| g.join(",")),
            )?,
            auth_header(&headers.email, &info.email.unwrap_or_default())?,
            auth_header(
                &headers.email_verified,
                &info.email_verified.unwrap_or(false).to_string(),
            )?,
            auth_header(&headers.family_name, &info.family_name.unwrap_or_default())?,
            auth_header(&headers.given_name, &info.given_name.unwrap_or_default())?,
            auth_header(&headers.mfa, &info.mfa_enabled.to_string())?,
        ] {
            builder.insert_header((name, value));
        }

        if headers.enable_pref_username
            && let Some(username) = info.preferred_username
        {
            builder.insert_header(auth_header(&headers.preferred_username, &username)?);
        }

        Ok(builder.finish())
    } else {
        Ok(HttpResponse::Ok().finish())
    }
}

/// The `.well-known` endpoint for OIDC Client auto discovery.
///
/// Capable OIDC clients can use this endpoint to auto-discover all necessary OIDC information and
/// endpoints that are provided by rauthy to automatically choose the best / safest options.
pub(crate) async fn well_known_response() -> Result<HttpResponse, ErrorResponse> {
    let wk = WellKnown::json().await?;
    Ok(HttpResponse::Ok()
        .insert_header((CONTENT_TYPE, APPLICATION_JSON))
        .insert_header((
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        ))
        .body(wk))
}

#[utoipa::path(
    get,
    path = "/.well-known/openid-configuration",
    tag = "oidc",
    responses(
        (status = 200, description = "Ok", body = WellKnown),
    ),
)]
#[get("/.well-known/openid-configuration")]
pub async fn get_well_known() -> Result<HttpResponse, ErrorResponse> {
    well_known_response().await
}

// RFC 8414 alias for `/.well-known/openid-configuration`. Some MCP clients
// (ChatGPT's connector backend) prefer the RFC 8414 endpoint for AS-metadata
// discovery and won't read `client_id_metadata_document_supported` from the
// OIDC-only doc. Body is identical; we just expose it under the second path.
#[get("/.well-known/oauth-authorization-server")]
pub async fn get_well_known_oauth() -> Result<HttpResponse, ErrorResponse> {
    well_known_response().await
}

// RFC 8414 §3.1 path-insertion alias for the AS-metadata document. Because
// rauthy's issuer carries a path component (`https://<host>/auth/v1/`), an
// RFC-compliant client forms the metadata URL by INSERTING
// `/.well-known/oauth-authorization-server` between host and issuer path, i.e.
// `https://<host>/.well-known/oauth-authorization-server/auth/v1`. claude.ai
// probes exactly this path-insertion form; without it the request falls through
// to the SPA catch-all (301 -> HTML), so the client never reads
// `client_id_metadata_document_supported` and falls back to Dynamic Client
// Registration. The `/auth/v1` segment is rauthy's fixed API mount prefix (see
// the hardcoded issuer in `rauthy_config.rs`), so the route can be a constant.
// Body is identical to `get_well_known_oauth`. See issue #1643.
//
// Both the trailing-slash and no-slash forms are served: the issuer path is
// `/auth/v1/` (with a trailing slash), so a strict client may preserve it, while
// claude.ai probes the no-slash form. rauthy runs no `NormalizePath` middleware,
// so each exact path needs its own route.
#[get("/.well-known/oauth-authorization-server/auth/v1")]
pub async fn get_well_known_oauth_rfc8414() -> Result<HttpResponse, ErrorResponse> {
    well_known_response().await
}

#[get("/.well-known/oauth-authorization-server/auth/v1/")]
pub async fn get_well_known_oauth_rfc8414_trailing() -> Result<HttpResponse, ErrorResponse> {
    well_known_response().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_idp_hint_bridge_body() {
        let body = idp_hint_bridge_body(
            "verifier",
            "xsrf",
            "csrf",
            "https://idp.example.com/authorize?a=1&b=</script><script>alert(1)",
        );

        // nothing in the data can end its `<script>` element
        assert_eq!(body.matches("</script>").count(), 2);
        assert!(body.contains(r"a=1\u0026b=\u003c/script\u003e"));

        // the CSP allows exactly the script that is served
        let script = body
            .split("<script>")
            .nth(1)
            .and_then(|s| s.split("</script>").next())
            .unwrap();
        assert_eq!(script, IDP_HINT_BRIDGE_JS);
        let hash = format!("'sha256-{}'", base64_encode(sha256!(script.as_bytes())));
        assert!(IDP_HINT_BRIDGE_CSP.contains(&hash));

        let data = body
            .split(r#"<script id="d" type="application/json">"#)
            .nth(1)
            .and_then(|s| s.split("</script>").next())
            .unwrap();
        let data: serde_json::Value = serde_json::from_str(data).unwrap();
        assert_eq!(
            data["l"],
            "https://idp.example.com/authorize?a=1&b=</script><script>alert(1)"
        );
    }

    /// The bridge writes the values where the callback page reads them.
    #[test]
    fn test_idp_hint_bridge_storage_keys() {
        let constants = include_str!("../../../frontend/src/utils/constants.ts");
        for (name, key) in [
            ("PKCE_VERIFIER_UPSTREAM", "pkce_verifier_upstream"),
            ("PROVIDER_TOKEN", "provider_token"),
            ("PROVIDER_LOGIN_PAGE", "provider_login_page"),
            ("CSRF_TOKEN", "sct"),
        ] {
            assert!(
                constants.contains(&format!("export const {name} = '{key}';")),
                "{name}"
            );
            assert!(IDP_HINT_BRIDGE_JS.contains(&format!("'{key}'")), "{key}");
        }
    }

    #[test]
    fn test_consent_error_code() {
        let busy = ErrorResponse::new(ErrorResponseType::ServiceUnavailable(1), "busy");
        assert_eq!(consent_error_code(&busy), "temporarily_unavailable");
        for typ in [
            ErrorResponseType::TooManyRequests(1),
            ErrorResponseType::Connection,
            ErrorResponseType::Internal,
        ] {
            let err = ErrorResponse::new(typ.clone(), "err");
            assert_eq!(consent_error_code(&err), "server_error", "{typ:?}");
        }
    }

    #[test]
    fn test_is_consent_error() {
        for typ in [
            ErrorResponseType::ConsentRequired,
            ErrorResponseType::ServiceUnavailable(1),
        ] {
            assert!(
                is_consent_error(&ErrorResponse::new(typ.clone(), "")),
                "{typ:?}"
            );
        }
        for typ in [
            ErrorResponseType::TooManyRequests(1),
            ErrorResponseType::BadRequest,
            ErrorResponseType::NotFound,
            ErrorResponseType::Unauthorized,
            ErrorResponseType::InvalidCredentials,
        ] {
            assert!(
                !is_consent_error(&ErrorResponse::new(typ.clone(), "")),
                "{typ:?}"
            );
        }
    }
}
