// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::database::{Cache, DB};
use crate::entity::atproto::dns;
use crate::rauthy_config::RauthyConfig;
use rauthy_api_types::atproto::{OAuthAuthorizationServerMetadata, OAuthProtectedResourceMetadata};
use rauthy_common::constants::{CACHE_TTL_ATPROTO, CACHE_TTL_ATPROTO_NEGATIVE};
use rauthy_common::http_client;
use rauthy_common::regex::RE_ATPROTO_HANDLE_DOMAIN;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use regex::Regex;
use reqwest::Url;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::sync::LazyLock;

/// The PLC directory used to resolve `did:plc` (https://plc.directory).
const PLC_DIRECTORY_URL: &str = "https://plc.directory/";
/// The maximum length of a DID per the ATProto spec.
const MAX_DID_LEN: usize = 2048;
/// The maximum length of a handle per the ATProto spec.
const MAX_HANDLE_LEN: usize = 253;

/// A validated AT Protocol DID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Did(String);

impl Did {
    /// Parses and validates a DID.
    ///
    /// # Errors
    ///
    /// For a DID that is too long or does not match the ATProto DID syntax.
    pub fn new(did: &str) -> Result<Self, ErrorResponse> {
        // https://atproto.com/specs/did#at-protocol-did-identifier-syntax
        static RE_DID: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^did:[a-z]+:[a-zA-Z0-9._:%-]*[a-zA-Z0-9._-]$").expect("valid DID regex")
        });

        if did.len() > MAX_DID_LEN {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "DID too long",
            ));
        }
        if !RE_DID.is_match(did) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid DID",
            ));
        }
        Ok(Self(did.to_string()))
    }
}

impl AsRef<str> for Did {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Display for Did {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Resolves a DID or handle login input to the authorization server metadata, plus the resolved
/// DID and the PDS URL when the input was a DID or handle. A `https://` input is used directly as
/// a PDS or entryway URL and resolves no identity.
///
/// # Errors
///
/// For an invalid identifier, a failed or inconsistent resolution, or an unreachable
/// authorization server.
pub async fn resolve(
    input: &str,
) -> Result<(OAuthAuthorizationServerMetadata, Option<(Did, String)>), ErrorResponse> {
    if input.starts_with("https://") {
        // Assume the input is a PDS URL first, then fall back to an entryway issuer.
        let metadata = match as_metadata_via_pds(input).await {
            Ok(metadata) => metadata,
            Err(_) => authorization_server_metadata(input).await?,
        };
        return Ok((metadata, None));
    }

    let (did, pds) = resolve_identity(input).await?;
    let metadata = as_metadata_via_pds(&pds).await?;
    Ok((metadata, Some((did, pds))))
}

/// Re-resolves the identity of the token's `sub` and verifies that its authorization server is
/// the expected issuer, returning the PDS as the token audience. The token response must only
/// be trusted after this check, see the ATProto OAuth framework.
///
/// # Errors
///
/// For an unresolvable DID or an issuer mismatch.
pub async fn verify_sub_issuer(did: &Did, expected_iss: &str) -> Result<String, ErrorResponse> {
    let document = resolve_did_document(did).await?;
    let pds = document.pds_endpoint()?;
    let metadata = as_metadata_via_pds(&pds).await?;
    if metadata.issuer != expected_iss {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!(
                "issuer mismatch: expected {expected_iss}, got {}",
                metadata.issuer
            ),
        ));
    }
    Ok(pds)
}

/// Fetches the authorization server metadata of an issuer.
///
/// # Errors
///
/// For an unreachable issuer or invalid metadata.
pub async fn authorization_server_metadata(
    issuer: &str,
) -> Result<OAuthAuthorizationServerMetadata, ErrorResponse> {
    let url = well_known_url(issuer, "/.well-known/oauth-authorization-server")?;
    cached_fetch_json(&url, &format!("as_meta:{issuer}"), CACHE_TTL_ATPROTO).await
}

/// Resolves a DID or handle input to the PDS URL of that identity.
///
/// # Errors
///
/// For an unsupported identifier, an unreachable directory or DID document, or a document
/// without a valid `atproto_pds` service.
async fn resolve_identity(input: &str) -> Result<(Did, String), ErrorResponse> {
    let key = format!("identity:{input}");
    if let Some(cached) = DB::hql()
        .get::<_, _, CachedIdentity>(Cache::Atproto, key.as_str())
        .await?
    {
        return match cached {
            CachedIdentity::Resolved(did, pds) => Ok((Did::new(&did)?, pds)),
            CachedIdentity::NotFound => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid ATProto identifier",
            )),
        };
    }

    let resolved: Result<(Did, String), ErrorResponse> = async {
        let (did, document) = match parse_identifier(input)? {
            AtIdentifier::Did(did) => {
                let document = resolve_did_document(&did).await?;
                (did, document)
            }
            AtIdentifier::Handle(handle) => {
                let did = resolve_handle(&handle).await?;
                let document = resolve_did_document(&did).await?;
                if let Some(aka) = &document.also_known_as
                    && !aka
                        .iter()
                        .any(|aka| aka.strip_prefix("at://") == Some(handle.as_str()))
                {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        format!("did document for `{did}` does not include the handle `{handle}`"),
                    ));
                }
                (did, document)
            }
        };
        Ok((did, document.pds_endpoint()?))
    }
    .await;

    let (cached, ttl) = match &resolved {
        Ok((did, pds)) => (
            CachedIdentity::Resolved(did.to_string(), pds.clone()),
            CACHE_TTL_ATPROTO,
        ),
        Err(_) => (CachedIdentity::NotFound, CACHE_TTL_ATPROTO_NEGATIVE),
    };
    DB::hql()
        .put(Cache::Atproto, key.as_str(), &cached, ttl)
        .await?;
    resolved
}

/// The cached result of one identity resolution. A resolved entry is kept for
/// [`CACHE_TTL_ATPROTO`], a failed one only for [`CACHE_TTL_ATPROTO_NEGATIVE`] so an invalid
/// identifier is not re-looked-up on every attempt but can still recover once the short TTL passes.
#[derive(Serialize, Deserialize)]
enum CachedIdentity {
    Resolved(String, String),
    NotFound,
}

enum AtIdentifier {
    Did(Did),
    Handle(String),
}

fn parse_identifier(input: &str) -> Result<AtIdentifier, ErrorResponse> {
    if let Ok(did) = Did::new(input) {
        return Ok(AtIdentifier::Did(did));
    }
    validate_handle(input)?;
    Ok(AtIdentifier::Handle(input.to_string()))
}

fn validate_handle(handle: &str) -> Result<(), ErrorResponse> {
    // https://atproto.com/specs/handle#handle-identifier-syntax
    if handle.len() > MAX_HANDLE_LEN || !RE_ATPROTO_HANDLE_DOMAIN.is_match(handle) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Invalid ATProto identifier",
        ));
    }
    Ok(())
}

async fn resolve_handle(handle: &str) -> Result<Did, ErrorResponse> {
    for record in dns::resolve_txt(&format!("_atproto.{handle}")).await? {
        if let Some(did) = record.strip_prefix("did=") {
            return Did::new(did);
        }
    }
    Err(ErrorResponse::new(
        ErrorResponseType::BadRequest,
        format!("no DID found for handle `{handle}`"),
    ))
}

async fn resolve_did_document(did: &Did) -> Result<DidDocument, ErrorResponse> {
    let url = match did
        .as_ref()
        .strip_prefix("did:")
        .and_then(|rest| rest.split_once(':'))
    {
        Some(("web", method_specific)) => did_web_url(method_specific)?,
        Some(("plc", _)) => format!("{PLC_DIRECTORY_URL}{did}"),
        _ => {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("unsupported DID method: {did}"),
            ));
        }
    };
    cached_fetch_json(&url, &format!("did_doc:{did}"), CACHE_TTL_ATPROTO).await
}

fn did_web_url(method_specific: &str) -> Result<String, ErrorResponse> {
    let (domain, rest) = method_specific
        .split_once(':')
        .unwrap_or((method_specific, ""));
    if !rest.is_empty() {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "did:web with path segments is not supported",
        ));
    }
    // %3A encodes the port separator inside a did:web domain
    // TODO don't hand-roll this. we have dependencies that handle urlencoding
    let domain = domain.replace("%3A", ":").replace("%3a", ":");
    // In dev mode, the ATProto documents are served by rauthy's own dev handlers on http.
    #[cfg(debug_assertions)]
    let scheme = {
        if RauthyConfig::get().vars.dev.dev_mode {
            "http"
        } else {
            "https"
        }
    };
    #[cfg(not(debug_assertions))]
    let scheme = "https";
    Ok(format!("{scheme}://{domain}/.well-known/did.json"))
}

async fn as_metadata_via_pds(pds: &str) -> Result<OAuthAuthorizationServerMetadata, ErrorResponse> {
    let rs_metadata = resource_server_metadata(pds).await?;
    // ATPROTO requires one, and only one, authorization server entry
    let servers = rs_metadata
        .authorization_servers
        .as_ref()
        .filter(|servers| !servers.is_empty())
        .ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("no authorization server found for PDS: {pds}"),
            )
        })?;
    if servers.len() > 1 {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("unable to determine authorization server for PDS: {pds}"),
        ));
    }

    let metadata = authorization_server_metadata(&servers[0]).await?;
    if let Some(protected) = &metadata.protected_resources
        && !protected.contains(&rs_metadata.resource)
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("pds {pds} is not protected by issuer: {}", metadata.issuer),
        ));
    }
    Ok(metadata)
}

async fn resource_server_metadata(
    pds: &str,
) -> Result<OAuthProtectedResourceMetadata, ErrorResponse> {
    let url = well_known_url(pds, "/.well-known/oauth-protected-resource")?;
    cached_fetch_json(&url, &format!("rs_meta:{pds}"), CACHE_TTL_ATPROTO).await
}

fn well_known_url(base: &str, path: &str) -> Result<String, ErrorResponse> {
    let mut url = Url::parse(base).map_err(|_| {
        ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("invalid URL: {base}"),
        )
    })?;
    url.set_path(path);
    url.set_query(None);
    Ok(url.to_string())
}

async fn cached_fetch_json<T: Serialize + DeserializeOwned>(
    url: &str,
    key: &str,
    ttl: Option<i64>,
) -> Result<T, ErrorResponse> {
    if let Some(cached) = DB::hql().get::<_, _, T>(Cache::Atproto, key).await? {
        return Ok(cached);
    }
    let value = fetch_json::<T>(url).await?;
    DB::hql().put(Cache::Atproto, key, &value, ttl).await?;
    Ok(value)
}

async fn fetch_json<T: DeserializeOwned>(url: &str) -> Result<T, ErrorResponse> {
    let response = http_client().get(url).send().await.map_err(|_| {
        ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error connecting to {url}"),
        )
    })?;
    if !response.status().is_success() {
        return Err(ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error connecting to {url}"),
        ));
    }
    Ok(response.json().await?)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DidDocument {
    id: String,
    #[serde(default)]
    also_known_as: Option<Vec<String>>,
    #[serde(default)]
    service: Option<Vec<DidService>>,
}

impl DidDocument {
    /// The `AtprotoPersonalDataServer` service endpoint of the document.
    fn pds_endpoint(&self) -> Result<String, ErrorResponse> {
        let full_id = format!("{}#atproto_pds", self.id);
        let endpoint = self
            .service
            .as_ref()
            .and_then(|services| {
                services
                    .iter()
                    .find(|service| {
                        (service.id == "#atproto_pds" || service.id == full_id)
                            && service.typ == "AtprotoPersonalDataServer"
                    })
                    .map(|service| service.service_endpoint.as_str())
            })
            .ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!(
                        "no valid `AtprotoPersonalDataServer` service found in `{}`",
                        self.id
                    ),
                )
            })?;

        let url = Url::parse(endpoint).map_err(|_| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("invalid PDS endpoint `{endpoint}` in `{}`", self.id),
            )
        })?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("invalid PDS endpoint `{endpoint}` in `{}`", self.id),
            ));
        }
        Ok(endpoint.to_string())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct DidService {
    id: String,
    #[serde(rename = "type")]
    typ: String,
    service_endpoint: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_did_validation() {
        assert!(Did::new("did:plc:abc123").is_ok());
        assert!(Did::new("did:web:example.com").is_ok());
        assert!(Did::new("did:web:example.com:users:alice").is_ok());
        // the syntax allows any method, only `web` and `plc` are resolvable
        assert!(Did::new("did:key:z6Mk").is_ok());
        assert!(Did::new("did:web:").is_err());
        assert!(Did::new("not-a-did").is_err());
        assert!(Did::new(&"did:plc:".repeat(600)).is_err());
    }

    #[test]
    fn test_handle_validation() {
        assert!(validate_handle("alice.bsky.social").is_ok());
        // handles are domain-like, `@` and email addresses are not valid
        assert!(validate_handle("alice@example.com").is_err());
        assert!(validate_handle("@alice.bsky.social").is_err());
        assert!(validate_handle("alice@localhost").is_err());
        assert!(validate_handle("-alice.bsky.social").is_err());
        assert!(validate_handle("alice.bsky.-social").is_err());
        assert!(validate_handle(&"a".repeat(254)).is_err());
    }

    #[test]
    fn test_pds_endpoint() {
        let document: DidDocument = serde_json::from_str(
            r##"{
                "id": "did:plc:abc123",
                "service": [
                    {
                        "id": "#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": "https://bsky.social"
                    }
                ]
            }"##,
        )
        .expect("failed to parse did document");
        assert_eq!(
            document.pds_endpoint().expect("failed to get pds"),
            "https://bsky.social"
        );

        // the full-id form is accepted as well
        let document: DidDocument = serde_json::from_str(
            r#"{
                "id": "did:plc:abc123",
                "service": [
                    {
                        "id": "did:plc:abc123#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": "https://bsky.social"
                    }
                ]
            }"#,
        )
        .expect("failed to parse did document");
        assert_eq!(
            document.pds_endpoint().expect("failed to get pds"),
            "https://bsky.social"
        );

        let document: DidDocument =
            serde_json::from_str(r#"{"id": "did:plc:abc123", "service": []}"#)
                .expect("failed to parse did document");
        assert!(document.pds_endpoint().is_err());
    }
}
