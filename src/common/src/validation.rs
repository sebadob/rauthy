use crate::constants::CONSENT_SOURCE_MAX_LEN;
use crate::regex::RE_RESOURCE;
use ammonia::Url;
use ammonia::url::form_urlencoded;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::borrow::Cow;

/// Query keys an authorization response sets itself (RFC 6749 §4.1.2 / §4.1.2.1, RFC 9207).
pub const RESERVED_REDIRECT_QUERY_KEYS: [&str; 6] = [
    "code",
    "state",
    "error",
    "error_description",
    "error_uri",
    "iss",
];

/// Schemes that must never be accepted as redirect URIs, even when authority-bearing
/// (e.g. `javascript://example.com/%0aalert(1)`).
const FORBIDDEN_REDIRECT_SCHEMES: [&str; 7] = [
    "javascript",
    "data",
    "vbscript",
    "file",
    "blob",
    "about",
    "mailto",
];

/// Validates a redirect URI. Makes sure it is absolute and can be parsed successfully, does not
/// use a forbidden scheme, and has a host. Also rejects any `#` or `,` in the URL, as well as
/// reserved auth query params if `validate_reserved_params`.
pub fn validate_redirect_uri(
    uri: &str,
    allow_wildcard: bool,
    validate_reserved_params: bool,
) -> Result<Url, ErrorResponse> {
    if !allow_wildcard && uri.ends_with('*') {
        return bad_request("wildcard `redirect_uri` not allowed");
    }
    if uri.contains(['#', ',']) {
        return bad_request("`redirect_uri` must not contain any of: # ,");
    }
    let Ok(url) = Url::parse(uri) else {
        return bad_request("cannot parse `redirect_uri`");
    };
    if FORBIDDEN_REDIRECT_SCHEMES.contains(&url.scheme()) {
        return bad_request("`redirect_uri` scheme not allowed");
    }
    if url.host().is_none() {
        return bad_request("invalid `redirect_uri` - missing origin");
    }

    for pair in url.query().unwrap_or_default().split(['&', ';']) {
        let Some((key, _)) = form_urlencoded::parse(pair.as_bytes()).next() else {
            continue;
        };
        if key.chars().any(char::is_control) {
            return bad_request("`redirect_uri` must not contain control characters");
        }
        if validate_reserved_params
            && let Some(reserved) = reserved_query_key(&key, RESERVED_REDIRECT_QUERY_KEYS.as_ref())
        {
            return bad_request(format!(
                "`redirect_uri` must not contain reserved query param {reserved}"
            ));
        }
    }

    Ok(url)
}

/// Returns the key of `reserved_keys` a decoded query `key` would be folded into by common
/// parsers.
#[inline]
fn reserved_query_key(key: &str, reserved_keys: &[&'static str]) -> Option<&'static str> {
    let key = key.trim().to_ascii_lowercase();
    // PHP turns `.` and ` ` into `_`, and `code[]` / `iss[0]` become arrays under the plain key
    let normalized = key.replace(['.', ' '], "_");
    let base = normalized
        .split_once('[')
        .map_or(normalized.as_str(), |(base, _)| base);

    reserved_keys
        .iter()
        .copied()
        .find(|reserved| *reserved == base)
        .or_else(|| {
            // `qs` with `allowDots` nests `iss.x` under `iss`
            reserved_keys.iter().copied().find(|reserved| {
                key.strip_prefix(reserved)
                    .is_some_and(|rest| rest.starts_with(['[', '.']))
            })
        })
}

#[inline]
/// `value` must be an absolute `https://` URL with a host, without userinfo and without a
/// fragment.
pub fn validate_https_url(value: &str) -> Result<Url, String> {
    // The errors never contain `value`, which may carry credentials.
    let url = Url::parse(value).map_err(|err| format!("invalid URL: {err}"))?;
    if url.scheme() != "https" {
        return Err("the URL must be an https URL".to_string());
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("the URL has no host".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the URL must not contain userinfo".to_string());
    }
    if url.fragment().is_some() {
        return Err("the URL must not contain a fragment".to_string());
    }
    Ok(url)
}

/// The grammar of a remote consent source URL, checked by `ConsentSource::parse`, which both the
/// client API (through `Client::validate_consent`) and the runtime use: at most
/// [`CONSENT_SOURCE_MAX_LEN`] bytes of [`RE_RESOURCE`] characters, an URL accepted by
/// [`validate_https_url`], and no `lang` query key, which is appended on each fetch.
///
/// Any debug build accepts a plain `http://localhost` URL as well, so that a local dev server can
/// serve its own consent document from `GET /auth/v1/dev/consent`. The fetcher only fetches it
/// with `dev.dev_mode` or `http_client.danger_unencrypted`, else the fetch fails and the login
/// shows the `local` content.
pub fn validate_consent_source_url(value: &str) -> Result<Url, String> {
    if value.len() > CONSENT_SOURCE_MAX_LEN {
        return Err(format!(
            "consent source URL must not exceed {CONSENT_SOURCE_MAX_LEN} bytes"
        ));
    }
    if !RE_RESOURCE.is_match(value) {
        return Err(format!(
            "consent source URL must match `{}`",
            RE_RESOURCE.as_str()
        ));
    }
    #[cfg(not(debug_assertions))]
    let url = validate_https_url(value)?;
    #[cfg(debug_assertions)]
    let url = match value.strip_prefix("http://localhost") {
        Some(rest) if rest.is_empty() || rest.starts_with([':', '/', '?']) => {
            // the very same checks for the https variant of the URL
            validate_https_url(&format!("https://localhost{rest}"))?;
            Url::parse(value).map_err(|err| format!("invalid URL: {err}"))?
        }
        _ => validate_https_url(value)?,
    };
    if url
        .query_pairs()
        .any(|(k, _)| reserved_query_key(&k, &["lang"]).is_some())
    {
        return Err(
            "consent source URL must not contain a `lang` query parameter in any case or form, it \
             is added by Rauthy"
                .to_string(),
        );
    }
    Ok(url)
}

fn bad_request<T: Into<Cow<'static, str>>>(msg: T) -> Result<Url, ErrorResponse> {
    Err(ErrorResponse::new(ErrorResponseType::BadRequest, msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_consent_source_url() {
        for v in [
            "https://consent.example.com",
            "https://consent.example.com/api?v=1&language=x",
            "https://127.0.0.1:8443/consent",
        ] {
            assert!(validate_consent_source_url(v).is_ok(), "{v}");
        }
        for v in [
            "",
            "local",
            "https://",
            "http://consent.example.com",
            "https://consent.example.com/#x",
            "https://consent.example.com/a b",
            "https://consent.example.com/a\nb",
            "https://u:p@consent.example.com/api",
            "https://u@consent.example.com/api",
            "https://:p@consent.example.com/api",
            "https://consent.example.com/api?lang=en",
            "https://consent.example.com/api?v=1&lang=",
            "https://consent.example.com/api?LANG=de",
            "https://consent.example.com/api?lang%5B%5D=de",
            "https://consent.example.com/api?lang%5B0%5D=x",
            "https://consent.example.com/api?lang.x=1",
            "https://consent.example.com/api?l%61ng=en",
        ] {
            assert!(validate_consent_source_url(v).is_err(), "{v}");
        }

        let prefix = "https://consent.example.com/";
        let max = format!(
            "{prefix}{}",
            "a".repeat(CONSENT_SOURCE_MAX_LEN - prefix.len())
        );
        assert!(validate_consent_source_url(&max).is_ok());
        assert!(validate_consent_source_url(&format!("{max}a")).is_err());
    }

    /// Debug builds only, for the consent document of the local dev server.
    #[test]
    #[cfg(debug_assertions)]
    fn test_consent_source_url_http_localhost() {
        for v in [
            "http://localhost",
            "http://localhost:8080/auth/v1/dev/consent",
            "http://localhost/consent?v=1",
        ] {
            assert!(validate_consent_source_url(v).is_ok(), "{v}");
        }
        for v in [
            "http://localhost.example.com/consent",
            "http://localhostx/consent",
            "http://127.0.0.1:8080/consent",
            "http://localhost:8080/consent#x",
            "http://localhost:8080/consent?lang=en",
            // `localhost` as the userinfo of another host
            "http://localhost:x@evil.example/consent",
            "http://localhost@evil.example/consent",
        ] {
            assert!(validate_consent_source_url(v).is_err(), "{v}");
        }
    }

    #[test]
    fn test_https_url_rejects_userinfo() {
        assert!(validate_https_url("https://example.com/terms").is_ok());
        assert!(validate_https_url("https://u:p@example.com/terms").is_err());
        assert!(validate_https_url("https://u@example.com/terms").is_err());
    }

    #[test]
    fn test_url_errors_do_not_echo_the_value() {
        for v in [
            "https://user:secret@host/x",
            "http://user:secret@host/x",
            "https://user:secret@host/x#secret",
            "https://user:secret@host/x?lang=secret",
            "https://user:secret@host/x y",
            "https://host/x?token=secret&lang=en",
            "https://host/x?token=secret#f",
            "https://?token=secret",
            "secret",
        ] {
            let err = validate_consent_source_url(v).unwrap_err();
            assert!(!err.contains("secret"), "{v}: {err}");
            if let Err(err) = validate_https_url(v) {
                assert!(!err.contains("secret"), "{v}: {err}");
            }
        }
    }

    #[test]
    fn test_redirect_uri() {
        let uris = vec![
            "http://localhost:1234/callback",
            "https://localhost:33333/callback/secure",
            "http://localhost/callback",
            "https://localhost/callback/secure",
            "http://localhost/callback?query=param",
            "http://localhost/callback?query=param&another=one",
            "https://example.com",
            "https://example.com/",
            "https://example.com/cb",
            "tauri://my.app",
            "https://app.example.com/cb",
            "https://app.example.com/cb?foo=bar&x=y",
            "http://localhost:1234/cb?foo=bar",
            "https://app.example.com/cb?foo=iss&issuer=x&code_x=1",
        ];
        for uri in uris {
            validate_redirect_uri(uri, false, false).unwrap();
        }

        let uris = vec![
            "http://localhost/callback",
            "http://localhost:1234/*",
            "http://localhost/*",
            "https://localhost:33333/callback/*",
            "https://example.com/*",
            "https://example.com:8000/*",
            "tauri://my.app/*",
        ];
        for uri in uris {
            validate_redirect_uri(uri, true, false).unwrap();
        }

        let uris = vec![
            "http://localhost:1234/*",
            "http://localhost/*",
            "https://localhost:33333/callback/*",
            "https://example.com/*",
            "https://example.com:8000/*",
            "tauri://my.app/*",
        ];
        for uri in &uris {
            assert!(validate_redirect_uri(uri, false, false).is_err());
        }

        let good = vec![
            "https://example.com/?code=123",
            "https://example.com/?state=456",
            "https://example.com/?error=nonono",
            "https://example.com/?iss=evil.org",
            "https://app.example.com/cb?%69ss=x",
            "https://app.example.com/cb?x=1;iss=https://evil.example",
            "https://app.example.com/cb?x=1;%69ss=x",
            "https://app.example.com/*?x=1;state=x",
            "http://localhost/cb?%69ss=x",
            "http://localhost/cb?x=1;iss=x",
            "https://app.example.com/cb?+iss=x",
            "https://app.example.com/cb?%20iss=x",
        ];

        let bad = vec![
            // control characters in a decoded key
            "https://app.example.com/cb?%09iss=x",
            "https://app.example.com/cb?iss%00=x",
            "https://app.example.com/cb?x%0Ay=1",
            "https://app.example.com/cb?%7Fcode=x",
            // fragments are rejected, wildcard registrations included
            "https://app.example.com/#/callback",
            "https://app.example.com/cb#",
            "https://app.example.com/cb?foo=bar#/route",
            "https://app.example.com/cb#/callback?iss=https%3A%2F%2Fattacker.example%2F",
            "https://app.example.com/#/*",
            "http://localhost/cb#x",
        ];
        for uri in &good {
            validate_redirect_uri(uri, false, false).unwrap();
        }
        for uri in bad {
            assert!(validate_redirect_uri(uri, false, false).is_err());
        }

        for uri in good {
            assert!(validate_redirect_uri(uri, false, true).is_err());
        }
    }

    #[test]
    fn test_redirect_uri_forbidden_schemes() {
        let forbidden = [
            "javascript://example.com/%0aalert(1)",
            "JavaScript://example.com/x",
            "JAVASCRIPT://example.com/*",
            "data://example.com/x",
            "DATA://example.com/x",
            "vbscript://example.com/x",
            "VBScript://example.com/x",
            "file://evil.example/etc/passwd",
            "FILE://evil.example/etc/passwd",
            "blob://example.com/x",
            "BLOB://example.com/x",
            "about://blank",
            "ABOUT://blank",
            "mailto://example.com/x",
            "MailTo://example.com/x",
        ];
        for uri in forbidden {
            let err = validate_redirect_uri(uri, true, false).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert!(err.message.contains("scheme"), "{uri}: {}", err.message);
        }

        let allowed = ["HTTPS://app.example.com/cb", "oc://android.opencloud.eu"];
        for uri in allowed {
            validate_redirect_uri(uri, false, true).unwrap();
        }
    }
}
