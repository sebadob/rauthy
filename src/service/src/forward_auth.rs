use crate::oidc::consent_grant::exists_consent_grant;
use actix_web::http::StatusCode;
use actix_web::http::header::{HeaderName, HeaderValue, LOCATION};
use actix_web::{HttpRequest, HttpResponse};
use jiff::Timestamp;
use rauthy_api_types::forward_auth::{ForwardAuthCallbackParams, ForwardAuthParams};
use rauthy_common::constants::TRUSTED_PROXIES;
use rauthy_common::sha256;
use rauthy_common::utils::real_ip_from_req;
use rauthy_data::entity::auth_codes::AuthCode;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::forward_auth::{ForwardAuthCallbackState, ForwardAuthSession};
use rauthy_data::entity::sessions::{Session, SessionState};
use rauthy_data::entity::users::User;
use rauthy_data::entity::users_values::UserValues;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::borrow::Cow;
use std::net::IpAddr;
use std::str::FromStr;
use tracing::{debug, error};

pub async fn get_forward_auth_client(
    client_id: String,
    req: HttpRequest,
    params: ForwardAuthParams,
) -> Result<HttpResponse, ErrorResponse> {
    validate_proxy(&req)?;

    let proto = http_scheme(get_header("X-Forwarded-Proto", &req)?);
    if !params.danger_cookie_insecure && proto.eq_ignore_ascii_case("http") {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Non-encrypted requests are forbidden",
        ));
    }

    let host = get_header("X-Forwarded-Host", &req)?;
    let origin = format!("{proto}://{host}");

    let forwarded_uri = get_header_alt("X-Forwarded-URI", "X-Original-URL", &req)?;
    let method = get_header("X-Forwarded-Method", &req)?;
    let check_csrf = !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD");

    let client = get_client_validated(client_id, &origin).await?;
    client.validate_enabled()?;

    let session = match ForwardAuthSession::from_cookie(&req, params.danger_cookie_insecure).await {
        None => {
            debug!("No session found");
            None
        }
        Some(s) => {
            debug!(fwd_auth_session = ?s);
            if s.validate(&req, &client.id).is_ok() {
                if check_csrf {
                    match s.validate_csrf(&req, params.danger_cookie_insecure) {
                        Ok(()) => Some(s),
                        Err(err) => {
                            error!(?err, "CSRF token check");
                            None
                        }
                    }
                } else {
                    Some(s)
                }
            } else {
                None
            }
        }
    };

    // The forwarded app has no session of its own that a consent revoke could end. Without a grant,
    // the user is sent to the login page, which asks for it.
    let session = match session {
        None => None,
        Some(s) => {
            let user_id = s.inner.user_id.as_deref().unwrap_or_default();
            match exists_consent_grant(user_id, &client.id, None).await {
                // A session from a weaker login must step up, which the login page takes care of.
                Ok(()) => s
                    .inner
                    .assurance()
                    .is_some_and(|a| a.meets(client.required_assurance()))
                    .then_some(s),
                Err(err) if err.error == ErrorResponseType::ConsentRequired => None,
                Err(err) => return Err(err),
            }
        }
    };

    if session.is_none() {
        let redirect_uris = client.get_redirect_uris();
        let redirect_uri = match redirect_uris.first() {
            None => {
                debug!("The first configured `redirect_uri` must be absolute for `forward_auth`");
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "The first configured `redirect_uri` must be absolute for `forward_auth`",
                ));
            }
            Some(uri) => {
                if !uri.starts_with(&origin) {
                    debug!(
                        "The first configured `redirect_uri` must start with the `X-Forwarded-Host`"
                    );
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "The first configured `redirect_uri` must start with the `X-Forwarded-Host`",
                    ));
                }
                if uri.ends_with('*') {
                    debug!(
                        "The first configured `redirect_uri` must be absolute for `forward_auth`"
                    );
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "The first configured `redirect_uri` must be absolute for `forward_auth`",
                    ));
                }
                uri
            }
        };

        let iss = &RauthyConfig::get().issuer;
        let cid = client.id;
        let state = ForwardAuthCallbackState {
            client_id: cid.clone(),
            peer_ip: real_ip_from_req(&req)?,
            origin,
            forwarded_uri: forwarded_uri.to_string(),
            danger_cookie_insecure: params.danger_cookie_insecure,
        }
        .encrypted_str()?;
        // The `redirect_uri` is admin-configured and may itself contain query characters, so it
        // must be percent-encoded inside the Location query string.
        let redirect_uri_enc = percent_encoding::percent_encode(
            redirect_uri.as_bytes(),
            percent_encoding::NON_ALPHANUMERIC,
        );
        let location = format!(
            "{iss}oidc/authorize?client_id={cid}&redirect_uri={redirect_uri_enc}&response_type=code&state={state}&fwda=true"
        );

        let status =
            StatusCode::from_u16(params.redirect_state).unwrap_or(StatusCode::UNAUTHORIZED);

        debug!("HTTP {status} redirect to: {location}");
        return Ok(HttpResponse::build(status)
            .insert_header((LOCATION, location))
            .finish());
    }
    let mut session = session.unwrap().inner;

    // we don't have the middleware auto-updater for last_seen at this point
    let now = Timestamp::now().as_second();
    if session.last_seen < now - 10 {
        session.touch_last_seen().await?;
    }

    debug!("Checking user and client validity");

    let Some(user_id) = session.user_id.clone() else {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            "missing user_id in valid session - this should never happen",
        ));
    };
    let user = User::find(user_id).await?;
    user.check_enabled()?;
    user.check_expired()?;
    client.validate_user_groups(&user)?;

    let headers = &RauthyConfig::get().vars.auth_headers;
    if headers.enable {
        let mfa_enabled = user.has_webauthn_enabled();
        let pref_username = if headers.enable_pref_username {
            UserValues::find_preferred_username(&user.id).await?
        } else {
            None
        };

        let mut builder = HttpResponse::Ok();
        for (name, value) in [
            auth_header(&headers.user, &user.id)?,
            auth_header(&headers.roles, &user.roles)?,
            auth_header(&headers.groups, user.groups.as_deref().unwrap_or_default())?,
            auth_header(&headers.email, &user.email)?,
            auth_header(&headers.email_verified, &user.email_verified.to_string())?,
            auth_header(
                &headers.family_name,
                user.family_name.as_deref().unwrap_or_default(),
            )?,
            auth_header(&headers.given_name, &user.given_name)?,
            auth_header(&headers.mfa, &mfa_enabled.to_string())?,
        ] {
            builder.insert_header((name, value));
        }

        if let Some(username) = pref_username {
            builder.insert_header(auth_header(&headers.preferred_username, &username)?);
        }

        Ok(builder.finish())
    } else {
        Ok(HttpResponse::Ok().finish())
    }
}

pub async fn get_forward_auth_client_callback(
    client_id: String,
    req: HttpRequest,
    params: ForwardAuthCallbackParams,
) -> Result<HttpResponse, ErrorResponse> {
    validate_proxy(&req)?;

    let ip = real_ip_from_req(&req)?;
    let proto = http_scheme(get_header("X-Forwarded-Proto", &req)?);
    let host = get_header("X-Forwarded-Host", &req)?;
    let origin = format!("{proto}://{host}");
    debug!(origin);

    let state = ForwardAuthCallbackState::from_str(params.state.as_str())?;
    debug!(?state);

    if !state.danger_cookie_insecure && proto.eq_ignore_ascii_case("http") {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Non-encrypted requests are forbidden",
        ));
    }

    if state.client_id != client_id {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Mismatch in client_id",
        ));
    }
    if RauthyConfig::get().vars.access.session_validate_ip && state.peer_ip != ip {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "State created from different IP",
        ));
    }
    if state.origin != origin {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "State created from different Origin",
        ));
    }

    let client = get_client_validated(client_id, &origin).await?;
    client.validate_enabled()?;

    let Some(auth_code) = AuthCode::find_remove(params.code).await? else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Invalid auth code or code expired",
        ));
    };
    if auth_code.client_id != client.id {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Mismatch in AuthCode.client_id",
        ));
    }
    if !auth_code.is_for_client(&client) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Invalid auth code or code expired",
        ));
    }
    // Bind the presented `state` to this exact authorization code. Without this check, an
    // attacker on the same proxy IP could pair their own valid `state` with a victim's
    // unconsumed auth code.
    if let Some(st) = auth_code.state {
        if st.as_slice() != sha256!(params.state.as_bytes()) {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "The `state` does not match this authorization code",
            ));
        }
    } else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "The internal `state` binding is missing",
        ));
    }
    let now = Timestamp::now().as_second();
    if auth_code.exp < now {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "AuthCode has expired",
        ));
    }
    let Some(sid) = auth_code.session_id else {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            "AuthCode does not contain a SessionID when it should",
        ));
    };

    let user = User::find(auth_code.user_id).await?;
    user.check_enabled()?;
    user.check_expired()?;
    client.validate_user_groups(&user)?;

    let mut session = Session::find(sid).await?;
    if session.user_id.as_deref() != Some(user.id.as_str()) {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            "The Session and the AuthCode belong to different users",
        ));
    }
    client.required_assurance().validate(session.assurance())?;

    // all good

    // update session metadata
    if session.state != SessionState::Auth {
        // A Session is only set to `SessionState::Auth` AFTER a successful and complete
        // auth code flow. Because of this, it is possible to get here with an `init` session.
        session.state = SessionState::Auth;
        session.validate_user_expiry(&user)?;
        session.user_id = Some(user.id.clone());
        session.roles = Some(user.roles);
        session.groups = user.groups;
    }
    session.last_seen = Timestamp::now().as_second();
    session.upsert().await?;

    let fwd_session = ForwardAuthSession {
        client_id: client.id,
        inner: session,
    };
    let (cookie_session, cookie_csrf) = fwd_session.build_cookies(state.danger_cookie_insecure)?;

    Ok(HttpResponse::build(StatusCode::from_u16(302).unwrap())
        .insert_header((LOCATION, state.forwarded_uri))
        .cookie(cookie_session)
        .cookie(cookie_csrf)
        .finish())
}

#[inline]
async fn get_client_validated(client_id: String, origin: &str) -> Result<Client, ErrorResponse> {
    let client = Client::find(client_id).await?;
    client.validate_enabled()?;

    match client.get_allowed_origins() {
        None => {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "No `allowed_origin`s configured for this client",
            ));
        }
        Some(origins) => {
            if !origins.iter().any(|o| o == origin) {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!(
                        "The origin '{origin}' is not an `allowed_origin` for this \
                        client"
                    ),
                ));
            }
        }
    }

    if client.challenge.is_some() {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "A client used for `forward_auth` must not have PKCE enabled",
        ));
    }

    Ok(client)
}

#[inline]
pub fn auth_header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), ErrorResponse> {
    let name = HeaderName::from_str(name).map_err(|_| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Invalid header name '{name}'"),
        )
    })?;
    let value = if RauthyConfig::get().vars.auth_headers.percent_encode {
        percent_encode_header_value(value)
    } else {
        Cow::Borrowed(value)
    };
    let value = HeaderValue::from_str(&value).map_err(|_| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Invalid value for header '{name}'"),
        )
    })?;

    Ok((name, value))
}

/// Percent-encodes (UTF-8) non-ASCII bytes, control characters and `%` itself.
/// Other ASCII characters, including spaces and commas, stay the same.
#[inline]
fn percent_encode_header_value(value: &str) -> Cow<'_, str> {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS.add(b'%');
    percent_encoding::utf8_percent_encode(value, SET).into()
}

/// Proxies forward WebSocket upgrades with `ws` / `wss`, while the origins a client allows are
/// always `http` / `https`.
#[inline]
fn http_scheme(proto: &str) -> &str {
    if proto.eq_ignore_ascii_case("wss") {
        "https"
    } else if proto.eq_ignore_ascii_case("ws") {
        "http"
    } else {
        proto
    }
}

#[inline]
fn get_header<'a>(key: &str, req: &'a HttpRequest) -> Result<&'a str, ErrorResponse> {
    match req.headers().get(key) {
        None => {
            debug!("Missing header {key}");
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Missing header {key}"),
            ))
        }
        Some(v) => v.to_str().map_err(|err| {
            debug!("Header {key} is not valid UTF-8: {err:?}");
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Header {key} is not valid UTF-8"),
            )
        }),
    }
}

#[inline]
fn get_header_alt<'a>(
    key_first: &str,
    key_second: &str,
    req: &'a HttpRequest,
) -> Result<&'a str, ErrorResponse> {
    match get_header(key_first, req) {
        Ok(v) => Ok(v),
        Err(_) => {
            if let Ok(v) = get_header(key_second, req) {
                Ok(v)
            } else {
                debug!("Missing at least one of headers {key_first} / {key_second}");
                Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("Missing at least one of headers {key_first} / {key_second}"),
                ))
            }
        }
    }
}

#[inline]
fn validate_proxy(req: &HttpRequest) -> Result<(), ErrorResponse> {
    // the proxy can always be trusted when listening on UDS
    if matches!(
        RauthyConfig::get().vars.server.scheme.as_ref(),
        "unix_http" | "unix_https"
    ) {
        return Ok(());
    }

    let mut is_match = false;

    let proxy_ip = match req.connection_info().peer_addr() {
        None => {
            debug!("Cannot extract peer IP from HTTP request");
            return Err(ErrorResponse::new(
                ErrorResponseType::Connection,
                "Cannot extract peer IP from HTTP request",
            ));
        }
        Some(s) => match IpAddr::from_str(s) {
            Ok(ip) => ip,
            Err(err) => {
                debug!(?err, "Cannot parse peer IP from HTTP request");
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Cannot parse peer IP from HTTP request",
                ));
            }
        },
    };

    for cidr in TRUSTED_PROXIES.get().unwrap() {
        if cidr.contains(&proxy_ip) {
            is_match = true;
            break;
        }
    }

    if is_match {
        Ok(())
    } else {
        debug!("Invalid proxy peer IP");
        Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Invalid proxy peer IP",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_percent_encode_header_value() {
        assert_eq!(
            percent_encode_header_value("admin,user_1 x@y.z"),
            "admin,user_1 x@y.z"
        );
        assert_eq!(percent_encode_header_value("admins,users"), "admins,users");
        assert_eq!(percent_encode_header_value("山田"), "%E5%B1%B1%E7%94%B0");
        assert_eq!(percent_encode_header_value("100%"), "100%25");
        assert_eq!(percent_encode_header_value("a\nb\x7f"), "a%0Ab%7F");
    }

    #[test]
    fn test_http_scheme() {
        assert_eq!(http_scheme("wss"), "https");
        assert_eq!(http_scheme("WSS"), "https");
        assert_eq!(http_scheme("ws"), "http");
        assert_eq!(http_scheme("Ws"), "http");
        assert_eq!(http_scheme("https"), "https");
        assert_eq!(http_scheme("http"), "http");
    }
}
