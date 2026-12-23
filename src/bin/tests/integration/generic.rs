use crate::common::{get_auth_headers, get_backend_url, get_issuer};
use crate::{expect_status, expect_status_json};
use pretty_assertions::assert_eq;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, VARY};
use serde::Deserialize;
use std::error::Error;

#[tokio::test]
async fn test_get_ping() -> Result<(), Box<dyn Error>> {
    let url = format!("{}/ping", get_backend_url());
    let res = reqwest::get(&url).await?;
    expect_status!(res, 200);
    Ok(())
}

// Re-defined and copy & pasted here to be able to get rid of lots of
// memory allocations in prod, because `Deserialize` will not work with
// `'static` lifetimes.
// All fields of the discovery document are deserialized, only the asserted ones are read.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub struct WellKnown {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub backchannel_logout_supported: bool,
    pub backchannel_logout_session_supported: bool,
    pub device_authorization_endpoint: String,
    pub token_endpoint: String,
    pub introspection_endpoint: String,
    pub userinfo_endpoint: String,
    pub end_session_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub jwks_uri: String,
    pub grant_types_supported: Vec<String>,
    pub response_types_supported: Vec<String>,
    pub subject_types_supported: Vec<String>,
    pub id_token_signing_alg_values_supported: Vec<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
    pub token_endpoint_auth_signing_alg_values_supported: Vec<String>,
    pub claims_supported: Vec<String>,
    pub claim_types_supported: Vec<String>,
    pub scopes_supported: Vec<String>,
    pub code_challenge_methods_supported: Vec<String>,
    pub dpop_signing_alg_values_supported: Vec<String>,
    pub service_documentation: String,
    pub ui_locales_supported: Vec<String>,
    pub claims_parameter_supported: bool,
    pub authorization_response_iss_parameter_supported: bool,
    pub client_id_metadata_document_supported: bool,
    pub identity_chaining_requested_token_types_supported: Vec<String>,
    pub id_jag_signing_alg_values_supported: Vec<String>,
}

#[tokio::test]
async fn test_get_well_known() -> Result<(), Box<dyn Error>> {
    let url = format!("{}/.well-known/openid-configuration", get_backend_url());
    let res = reqwest::get(&url).await?;

    let content = expect_status_json!(res, 200, WellKnown);
    // strip trailing /
    assert_eq!(content.issuer[..content.issuer.len() - 1], get_issuer());
    // RFC 9207
    assert!(content.authorization_response_iss_parameter_supported);
    // public and ephemeral (CIMD) clients authenticate with PKCE only
    assert!(
        content
            .token_endpoint_auth_methods_supported
            .iter()
            .any(|m| m == "none")
    );
    assert!(content.client_id_metadata_document_supported);
    // `config-test.toml` has an `[[id_jag.audiences]]` entry
    assert_eq!(
        content.identity_chaining_requested_token_types_supported,
        vec!["urn:ietf:params:oauth:token-type:id-jag"]
    );
    assert!(
        content
            .id_jag_signing_alg_values_supported
            .iter()
            .any(|alg| alg == "RS256")
    );
    // `config-test.toml` enables `access.pqc_signatures_enabled`, which advertises the RFC 9964
    // sets in every list of algorithms Rauthy signs with
    for algs in [
        &content.id_token_signing_alg_values_supported,
        &content.token_endpoint_auth_signing_alg_values_supported,
        &content.dpop_signing_alg_values_supported,
        &content.id_jag_signing_alg_values_supported,
    ] {
        assert!(
            algs.iter().any(|alg| alg == "ML-DSA-65"),
            "the discovery doc advertises ML-DSA-65"
        );
    }
    // don't test the rest for now as it might change soon again

    Ok(())
}

// Regression for issue #1643: because the issuer carries a path
// (`.../auth/v1/`), RFC 8414 §3.1 mandates the AS-metadata URL be formed by
// INSERTING `/.well-known/oauth-authorization-server` between host and path.
// claude.ai probes exactly this path-insertion form; it must return the same
// JSON well-known document (not the SPA fallback) so the client can read
// `client_id_metadata_document_supported`.
#[tokio::test]
async fn test_get_well_known_oauth_rfc8414() -> Result<(), Box<dyn Error>> {
    let backend = get_backend_url();
    let root = backend.strip_suffix("/auth/v1").unwrap_or(&backend);

    // Both the no-slash form (probed by claude.ai) and the trailing-slash form
    // (issuer path is `/auth/v1/`) must return the well-known document, not the SPA.
    for url in [
        format!("{root}/.well-known/oauth-authorization-server/auth/v1"),
        format!("{root}/.well-known/oauth-authorization-server/auth/v1/"),
    ] {
        let res = reqwest::get(&url).await?;

        let res = expect_status!(res, 200, "unexpected status for {url}");
        assert_eq!(
            res.headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json"),
            "unexpected content-type for {url}",
        );
        let content = res.json::<WellKnown>().await?;
        // strip trailing /
        assert_eq!(content.issuer[..content.issuer.len() - 1], get_issuer());
        assert!(content.authorization_response_iss_parameter_supported);
    }

    Ok(())
}

#[derive(Debug, Deserialize)]
struct BackupListing {
    name: String,
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct BackupListings {
    local: Vec<BackupListing>,
}

/// A local backup download must declare its length and deliver all of it.
#[tokio::test]
async fn test_backup_download_is_complete() -> Result<(), Box<dyn Error>> {
    if std::env::var("HIQLITE").as_deref() == Ok("false") {
        // backups only exist for Hiqlite
        return Ok(());
    }

    let (headers, _) = crate::common::session_headers().await;
    let client = reqwest::Client::new();
    let url = format!("{}/backup", get_backend_url());

    let res = client.post(&url).headers(headers.clone()).send().await?;
    assert!(res.status().is_success(), "{}", res.status());

    let listings: BackupListings = client
        .get(&url)
        .headers(headers.clone())
        .send()
        .await?
        .json()
        .await?;
    assert!(!listings.local.is_empty());

    for listing in &listings.local {
        let res = client
            .get(format!(
                "{}/backup/local/{}",
                get_backend_url(),
                listing.name
            ))
            .headers(headers.clone())
            .send()
            .await?;
        assert_eq!(res.status(), 200);
        assert_eq!(res.content_length(), listing.size);

        let bytes = res.bytes().await?;
        assert_eq!(Some(bytes.len() as u64), listing.size);
        assert!(bytes.starts_with(b"SQLite format 3\0"));
    }

    Ok(())
}

/// Owned mirror of `rauthy_api_types::sessions::SessionResponse`, which borrows and therefore
/// cannot be deserialized. The session search must answer in the same shape as `GET /sessions`.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct SessionSearchResult {
    id: String,
    user_id: Option<String>,
    is_mfa: bool,
    state: String,
    exp: i64,
    last_seen: i64,
    remote_ip: Option<String>,
}

/// The session search idx is `ILIKE` on Postgres and `LIKE` on SQLite, both case-insensitive, and
/// the admin session of `get_auth_headers` always talks to the local backend.
#[tokio::test]
async fn test_search_sessions_by_ip() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let url = format!("{}/search?ty=session&idx=ip&q=127.0.0.1", get_backend_url());

    let res = reqwest::Client::new()
        .get(&url)
        .headers(auth_headers)
        .send()
        .await?;
    let sessions = expect_status_json!(res, 200, Vec<SessionSearchResult>);
    assert!(
        !sessions.is_empty(),
        "the admin session must be found by IP"
    );
    for session in &sessions {
        assert_eq!(
            session.remote_ip.as_deref(),
            Some("127.0.0.1"),
            "every result matches the IP query"
        );
    }

    Ok(())
}

/// `Vary` names the request header a response was selected from (RFC 9110 § 12.5.5), and
/// `/timezones` answers with the pre-compressed body the request can decode, cached `public` for
/// 30 days. A cache which keys on the `Content-Encoding` of the response has a single key for
/// every variant and serves the first stored body to clients that cannot decode it.
#[tokio::test]
async fn test_timezones_vary_accept_encoding() -> Result<(), Box<dyn Error>> {
    let url = format!("{}/timezones", get_backend_url());
    let http = reqwest::Client::builder()
        .brotli(false)
        .build()
        .expect("a client without automatic decompression");
    let res = http.get(&url).header(ACCEPT_ENCODING, "br").send().await?;

    // `expect_status!` consumes the `Response`, so the headers are read first.
    let headers = res.headers();
    assert_eq!(
        headers
            .get(CONTENT_ENCODING)
            .expect("a `Content-Encoding`")
            .to_str()?,
        "br",
        "the endpoint serves its brotli body to a request that accepts it"
    );
    assert_eq!(
        headers.get(VARY).expect("a `Vary`").to_str()?,
        "Accept-Encoding",
        "the cache has to key on the request header that selected this body"
    );
    expect_status!(res, 200, "GET /timezones");

    Ok(())
}
