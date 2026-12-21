use crate::oidc::consent_grant::{ConsentRequest, consented_docs};
use actix_web::cookie::Cookie;
use actix_web::http::header::HeaderValue;
use cryptr::utils::secure_random_alnum;
use rauthy_api_types::auth_providers::ProviderLoginRequest;
use rauthy_api_types::oidc::AuthRequest;
use rauthy_common::constants::{
    COOKIE_UPSTREAM_CALLBACK, PROVIDER_ATPROTO, UPSTREAM_AUTH_CALLBACK_ID_LEN,
    UPSTREAM_AUTH_CALLBACK_TIMEOUT_SECS,
};
use rauthy_common::language::Language;
use rauthy_common::regex::RE_URI;
use rauthy_common::sha256;
use rauthy_common::utils::base64_url_encode;
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::entity::atproto;
use rauthy_data::entity::auth_provider_apple::AuthProviderCallbackApple;
use rauthy_data::entity::auth_providers::{
    AuthProvider, AuthProviderCallback, AuthProviderCallbackLink, AuthProviderType,
};
use rauthy_data::entity::clients::Client;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::fmt::Write;
use tracing::error;

/// What an upstream provider login is started for.
pub enum ProviderLoginStart {
    /// A login to the client of the request, with the consent content in this language.
    Login(Language),
    /// Linking the account of the logged-in user to the provider, which issues no auth code.
    Link(AuthProviderCallbackLink),
}

/// returns (encrypted cookie, xsrf token, location header, optional allowed origins)
///
/// # Errors
///
/// For a [`ProviderLoginStart::Login`], besides the provider and client checks, the consent
/// errors of [`consented_docs`]: the consent is checked again after the upstream login, but
/// checked here first, because a refused consent would spend the single-use upstream callback.
pub async fn login_start<'a>(
    payload: ProviderLoginRequest,
    start: ProviderLoginStart,
) -> Result<(Cookie<'a>, String, HeaderValue), ErrorResponse> {
    let provider = AuthProvider::find(&payload.provider_id).await?;

    provider.validate_enabled()?;
    if !RauthyConfig::get().vars.atproto.enable && provider.issuer == PROVIDER_ATPROTO {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "atproto is disabled",
        ));
    }

    let client = Client::find(payload.client_id).await?;
    let link = match start {
        ProviderLoginStart::Link(link) => Some(link),
        ProviderLoginStart::Login(lang) => {
            client.validate_enabled()?;
            client.validate_redirect_uri(&payload.redirect_uri)?;
            let resource = payload.resource.as_deref();
            if let Some(resource) = resource {
                client.validate_resource_request(resource)?;
            }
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
            let consent_req = ConsentRequest {
                client: &client,
                resource,
                scopes: &client.sanitize_login_scopes(payload.scopes.as_deref()),
                lang,
            };
            consented_docs(&consent_req, payload.consent.as_ref(), None).await?;
            None
        }
    };

    let callback_id = secure_random_alnum(UPSTREAM_AUTH_CALLBACK_ID_LEN);

    // An Apple login pins what its authorization request is built from, and it carries a nonce
    // of its own: Apple has no PKCE, so the nonce is what binds the `id_token` to this login.
    let apple = if provider.typ == AuthProviderType::Apple {
        provider.validate_apple_endpoints()?;
        Some(AuthProviderCallbackApple {
            nonce: secure_random_alnum(32),
            client_id: provider.client_id.clone(),
            issuer: provider.issuer.clone(),
        })
    } else {
        None
    };
    let apple_location = apple.as_ref().map(|apple| {
        AppleAuthorizeRequest {
            authorization_endpoint: &provider.authorization_endpoint,
            client_id: &provider.client_id,
            scope: &provider.scope,
            redirect_uri: &RauthyConfig::get().provider_callback_uri_form_post,
            state: &callback_id,
            nonce: &apple.nonce,
        }
        .url()
    });

    let slf = AuthProviderCallback {
        callback_id,
        xsrf_token: secure_random_alnum(32),
        typ: provider.typ,

        req_client_id: client.id,
        req_scopes: payload.scopes,
        req_redirect_uri: payload.redirect_uri,
        req_state: payload.state,
        req_nonce: payload.nonce,
        req_code_challenge: payload.code_challenge,
        req_code_challenge_method: payload.code_challenge_method,
        req_resource: payload.resource,
        req_consent: payload.consent,

        provider_id: provider.id,

        pkce_challenge: payload.pkce_challenge,
        is_forward_auth: payload.fwda,

        link,
        apple,
    };

    let mut location = if let Some(location) = apple_location {
        location
    } else {
        let mut location = format!(
            "{}{}client_id={}&redirect_uri={}&response_type=code&scope={}&state={}",
            provider.authorization_endpoint,
            // append parameters if there are already some parameters
            if provider.authorization_endpoint.contains('?') {
                '&'
            } else {
                '?'
            },
            provider.client_id,
            RauthyConfig::get().provider_callback_uri_encoded,
            provider.scope,
            slf.callback_id
        );
        if provider.use_pkce {
            write!(
                location,
                "&code_challenge={}&code_challenge_method=S256",
                slf.pkce_challenge
            )
            .expect("write to always succeed");
        }
        location
    };

    if let Some(input) = payload
        .handle
        .filter(|_| provider.issuer == PROVIDER_ATPROTO)
    {
        // Intentional: with dev mode on, rauthy's own dev-only handlers serve the ATProto
        // documents, so the full flow can be tested locally against this backend without a real
        // server. That requires loopback and private targets, so the guard is skipped here in
        // every build where dev mode is enabled — it is the marker for such a local setup.
        if !RauthyConfig::get().vars.dev.dev_mode {
            validate_atproto_identifier(&input)?;
        }

        // The handle parser only accepts the bare domain form, so drop a leading `@` before
        // passing it along.
        let input = input.strip_prefix('@').unwrap_or(&input);

        location = atproto::Client::authorize(input, &slf.callback_id)
            .await
            .map_err(|error| {
                error!(%error, "failed to start authorization for ATProto");
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "failed to start authorization for ATProto",
                )
            })?;
    }

    let cookie = ApiCookie::build(
        COOKIE_UPSTREAM_CALLBACK,
        &slf.callback_id,
        i64::from(UPSTREAM_AUTH_CALLBACK_TIMEOUT_SECS),
    );

    slf.save().await?;
    if slf.apple.is_some() {
        // Opened only once the callback itself is stored, and before the browser learns where to
        // go: the slot for the response never exists without the callback it belongs to.
        AuthProviderCallbackApple::insert_post_slot(&slf.callback_id).await?;
    }

    Ok((
        cookie,
        slf.xsrf_token,
        HeaderValue::from_str(&location).expect("Location HeaderValue to be correct"),
    ))
}

/// What the authorization request of an Apple login is built from.
struct AppleAuthorizeRequest<'a> {
    authorization_endpoint: &'a str,
    client_id: &'a str,
    /// As stored: the single scopes joined with `+`.
    scope: &'a str,
    redirect_uri: &'a str,
    state: &'a str,
    nonce: &'a str,
}

impl AppleAuthorizeRequest<'_> {
    /// The authorization URL. Apple only sends the name and email of a user with
    /// `response_mode=form_post`, and wants the scopes separated by a percent-encoded space.
    fn url(&self) -> String {
        use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

        // everything but the unreserved characters of RFC 3986
        const VALUE: &AsciiSet = &NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'.')
            .remove(b'_')
            .remove(b'~');

        let scope = self.scope.replace('+', " ");
        let params = [
            ("client_id", self.client_id),
            ("redirect_uri", self.redirect_uri),
            ("response_type", "code"),
            ("response_mode", "form_post"),
            ("scope", scope.as_str()),
            ("state", self.state),
            ("nonce", self.nonce),
        ];

        let mut url = String::with_capacity(256);
        url.push_str(self.authorization_endpoint);
        // append parameters if there are already some parameters
        let mut separator = if self.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        for (key, value) in params {
            write!(
                url,
                "{separator}{key}={}",
                utf8_percent_encode(value, VALUE)
            )
            .expect("write to a String to always succeed");
            separator = '&';
        }
        url
    }
}

/// An upstream login started by the backend for an `idp_hint`, see [`login_start_idp_hint`].
pub struct IdpHintLoginStart<'a> {
    pub cookie: Cookie<'a>,
    pub xsrf_token: String,
    pub location: HeaderValue,
    /// The upstream PKCE verifier, which the login page would have generated itself.
    pub pkce_verifier: String,
}

/// The enabled provider an `idp_hint` names.
///
/// # Errors
///
/// An unknown or disabled provider.
pub async fn resolve_idp_hint(idp_hint: &str) -> Result<AuthProvider, ErrorResponse> {
    let provider = AuthProvider::find(idp_hint).await?;
    provider.validate_enabled()?;
    Ok(provider)
}

/// Starts the upstream login of `auth_providers.server_side_hint` from the authorization request,
/// with the PKCE pair the login page would have generated.
///
/// `Ok(None)` for an ATProto provider, which needs the handle the login page asks for.
///
/// # Errors
///
/// The errors of [`login_start`].
pub async fn login_start_idp_hint<'a>(
    params: &AuthRequest,
    provider: AuthProvider,
    lang: Language,
) -> Result<Option<IdpHintLoginStart<'a>>, ErrorResponse> {
    if provider.issuer == PROVIDER_ATPROTO {
        return Ok(None);
    }

    // `AuthRequest` leaves the `nonce` to the login page, which sends it with this validation.
    if let Some(nonce) = &params.nonce
        && !RE_URI.is_match(nonce)
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "invalid `nonce`",
        ));
    }

    let pkce_verifier = secure_random_alnum(64);
    let payload = ProviderLoginRequest {
        email: None,
        client_id: params.client_id.clone(),
        redirect_uri: params.redirect_uri.clone(),
        scopes: Some(params.scope.split_whitespace().map(String::from).collect()),
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_challenge: params.code_challenge.clone(),
        code_challenge_method: params.code_challenge_method.clone(),
        resource: params.resource.clone(),
        pow: String::default(),
        provider_id: provider.id,
        pkce_challenge: base64_url_encode(sha256!(pkce_verifier.as_bytes())),
        handle: None,
        fwda: (params.fwda.as_deref() == Some("true")).then_some(true),
        consent: None,
    };
    let (cookie, xsrf_token, location) =
        login_start(payload, ProviderLoginStart::Login(lang)).await?;

    Ok(Some(IdpHintLoginStart {
        cookie,
        xsrf_token,
        location,
        pkce_verifier,
    }))
}

/// Rejects literal internal hosts in atproto identifiers.
fn validate_atproto_identifier(input: &str) -> Result<(), ErrorResponse> {
    let host: String = if let Some((_, host)) = input.rsplit_once('@') {
        host.to_string()
    } else if let Some(rest) = input.strip_prefix("did:web:") {
        rest.split(':')
            .next()
            .unwrap_or_default()
            .replace("%3A", ":")
            .replace("%3a", ":")
    } else {
        return Ok(());
    };

    let host = host.trim();

    let ip_literal = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else if host.parse::<std::net::IpAddr>().is_ok() {
        host
    } else if let Some((h, _)) = host.rsplit_once(':') {
        if h.parse::<std::net::IpAddr>().is_ok() {
            h
        } else {
            host
        }
    } else {
        host
    };

    let host_plain = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else if let Some((prefix, port)) = host.rsplit_once(':')
        && !prefix.ends_with(':')
        && port.chars().all(|c| c.is_ascii_digit())
    {
        prefix
    } else {
        host.trim_matches(['[', ']'])
    };
    if host_plain.is_empty() || host_plain.eq_ignore_ascii_case("localhost") {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "atproto identifier must not point to loopback / internal hosts",
        ));
    }
    if let Ok(ip) = ip_literal
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.to_canonical())
    {
        let unsafe_ip = ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_multicast()
            || matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[0] == 10)
            || matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[0] == 172 && (16..=31).contains(&v4.octets()[1]))
            || matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[0] == 192 && v4.octets()[1] == 168)
            || matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[0] == 169 && v4.octets()[1] == 254)
            || matches!(ip, std::net::IpAddr::V6(v6) if (v6.segments()[0] & 0xfe00) == 0xfc00)
            || matches!(ip, std::net::IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80);
        if unsafe_ip {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "atproto identifier must not point to loopback / private networks",
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The authorization URL must carry exactly one of each parameter Apple expects, with the
    /// values intact after decoding.
    #[test]
    fn test_apple_authorize_url() {
        let request = AppleAuthorizeRequest {
            authorization_endpoint: "https://appleid.apple.com/auth/authorize",
            client_id: "com.example.web",
            scope: "name+email",
            redirect_uri: "https://id.example.com/auth/v1/providers/form_post",
            state: "State123",
            nonce: "Nonce456",
        };
        let url = request.url();
        assert!(
            url.contains("scope=name%20email"),
            "Apple wants a percent-encoded space between scopes: {url}"
        );

        let url = reqwest::Url::parse(&url).unwrap();
        assert_eq!(url.path(), "/auth/authorize");
        let pairs = url.query_pairs().collect::<Vec<_>>();
        let expected = [
            ("client_id", "com.example.web"),
            (
                "redirect_uri",
                "https://id.example.com/auth/v1/providers/form_post",
            ),
            ("response_type", "code"),
            ("response_mode", "form_post"),
            ("scope", "name email"),
            ("state", "State123"),
            ("nonce", "Nonce456"),
        ];
        assert_eq!(
            pairs.len(),
            expected.len(),
            "no duplicate and no extra parameter"
        );
        for (key, value) in expected {
            let values = pairs
                .iter()
                .filter(|(k, _)| k == key)
                .map(|(_, v)| v.as_ref())
                .collect::<Vec<_>>();
            assert_eq!(values, [value], "{key}");
        }

        // parameters an endpoint already has are kept, the others are appended
        let request = AppleAuthorizeRequest {
            authorization_endpoint: "http://127.0.0.1:8081/auth/v1/dev/apple/authorize?mock=first",
            ..request
        };
        let url = reqwest::Url::parse(&request.url()).unwrap();
        let pairs = url.query_pairs().collect::<Vec<_>>();
        assert_eq!(pairs.len(), expected.len() + 1);
        assert_eq!(pairs[0], ("mock".into(), "first".into()));
    }

    #[test]
    fn test_validate_atproto_identifier() {
        assert!(validate_atproto_identifier("alice@example.com").is_ok());
        assert!(validate_atproto_identifier("@alice@example.com").is_ok());
        assert!(validate_atproto_identifier("did:web:example.com").is_ok());
        assert!(validate_atproto_identifier("did:web:example.com:user:path").is_ok());
        assert!(validate_atproto_identifier("did:plc:abc123").is_ok());
        assert!(validate_atproto_identifier("did:key:z6Mk...").is_ok());
        assert!(validate_atproto_identifier("alice@localhost").is_err());
        assert!(validate_atproto_identifier("@alice@localhost").is_err());
        assert!(validate_atproto_identifier("alice@localhost:8080").is_err());
        assert!(validate_atproto_identifier("alice@127.0.0.1").is_err());
        assert!(validate_atproto_identifier("alice@127.0.0.1:8080").is_err());
        assert!(validate_atproto_identifier("alice@[::1]:8080").is_err());
        assert!(validate_atproto_identifier("did:web:localhost").is_err());
        assert!(validate_atproto_identifier("did:web:localhost%3A8080").is_err());
        assert!(validate_atproto_identifier("did:web:127.0.0.1%3a443").is_err());
        assert!(validate_atproto_identifier("did:web:127.0.0.1:443:user").is_err());
        assert!(validate_atproto_identifier("did:web:10.0.0.1").is_err());
        assert!(validate_atproto_identifier("did:web:172.16.0.1").is_err());
        assert!(validate_atproto_identifier("did:web:192.168.1.1").is_err());
        assert!(validate_atproto_identifier("did:web:169.254.169.254").is_err());
        assert!(validate_atproto_identifier("alice@[::1]").is_err());
        assert!(validate_atproto_identifier("alice@[fc00::1]").is_err());
        assert!(validate_atproto_identifier("alice@[fe80::1]").is_err());
    }
}
