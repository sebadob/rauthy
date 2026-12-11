// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

//! Mock ATProto server for the integration tests, served by rauthy's own dev endpoints.

use actix_web::http::header::{HeaderMap, LOCATION};
use actix_web::{HttpResponse, web};
use dashmap::DashMap;
use futures::StreamExt;
use rauthy_common::utils::{base64_url_no_pad_decode, base64_url_no_pad_encode, get_rand};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::sync::LazyLock;

/// The email of the mocked `getSession` response. The integration tests assert the user created
/// with it and delete it afterwards.
pub const MOCK_EMAIL: &str = "atproto-integration@localhost";
/// The mocked authorization codes that the token endpoint refuses with a 500. The integration
/// test uses it to cover the failing token exchange.
pub const TOKEN_FAIL_CODE: &str = "token_fail";

/// One pushed authorization request (RFC 9126), stored until the user is redirected to it.
struct ParEntry {
    state: String,
    code_challenge: String,
}

/// The pushed authorization requests, keyed by their `request_uri`.
static PAR_ENTRIES: LazyLock<DashMap<String, ParEntry>> = LazyLock::new(DashMap::default);
/// The issued authorization codes mapped to their PKCE challenge, removed on first use.
static AUTH_CODES: LazyLock<DashMap<String, String>> = LazyLock::new(DashMap::default);
/// The DPoP nonces issued per pushed request state, binding a nonce to the login flow that
/// requested it. Removed once the pushed request was accepted.
static PAR_NONCES: LazyLock<DashMap<String, String>> = LazyLock::new(DashMap::default);

/// Dev-only: the DID document of the test backend, served at the canonical did:web path.
pub fn get_did_json() -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let did = format!("did:web:{}", config.vars.server.pub_url.replace(':', "%3A"));
    // The trailing slash is on purpose: it pins that the getSession URL is joined onto the PDS
    // endpoint instead of concatenated, which a bare origin would never expose.
    Ok(HttpResponse::Ok().json(serde_json::json!({
        "id": did,
        "service": [
            {
                "id": "#atproto_pds",
                "type": "AtprotoPersonalDataServer",
                "serviceEndpoint": format!("{}/", config.pub_url_with_scheme),
            },
        ],
    })))
}

/// Dev-only: the protected resource metadata of the test backend, served at its canonical path.
pub fn get_oauth_protected_resource() -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "resource": config.pub_url_with_scheme,
        "authorization_servers": [config.pub_url_with_scheme],
    })))
}

/// Dev-only: the authorization server metadata of the test backend, served at its canonical path.
/// All endpoints point back at this backend's own dev endpoints.
pub fn get_oauth_authorization_server() -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }
    let base = &config.pub_url_with_scheme;

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/auth/v1/dev/atproto/authorize"),
        "token_endpoint": format!("{base}/auth/v1/dev/atproto/token"),
        "pushed_authorization_request_endpoint": format!("{base}/auth/v1/dev/atproto/par"),
        "require_pushed_authorization_requests": true,
        "authorization_response_iss_parameter_supported": true,
        "token_endpoint_auth_methods_supported": ["none"],
        "dpop_signing_alg_values_supported": ["ES256"],
    })))
}

/// Dev-only: the mocked `com.atproto.server.getSession` response of the PDS.
pub fn get_get_session() -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    Ok(HttpResponse::Ok().json(serde_json::json!({
        "data": {
            "email": MOCK_EMAIL,
            "emailConfirmed": true,
        },
    })))
}

/// Dev-only: the mocked authorization endpoint. It looks up the pushed request and sends the user
/// back to rauthy's provider callback with the pushed state and a freshly issued code.
pub fn get_atproto_authorize(
    query: web::Query<AtprotoAuthorizeQuery>,
) -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let request_uri = query.into_inner().request_uri;
    let Some((_, entry)) = PAR_ENTRIES.remove(&request_uri) else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "unknown request_uri",
        ));
    };
    let code = get_rand(16);
    AUTH_CODES.insert(code.clone(), entry.code_challenge);

    let mut serializer = form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("code", &code);
    serializer.append_pair("state", &entry.state);
    serializer.append_pair("iss", &config.pub_url_with_scheme);
    let query_str = serializer.finish();
    Ok(HttpResponse::Found()
        .append_header((
            LOCATION,
            format!("{}?{query_str}", config.provider_callback_uri),
        ))
        .finish())
}

/// Dev-only: the mocked PAR and token endpoints of the authorization server.
pub async fn post_atproto_mock(
    typ: web::Path<String>,
    mut payload: web::Payload,
    headers: &HeaderMap,
) -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let mut body = web::BytesMut::new();
    while let Some(chunk) = payload.next().await {
        body.extend_from_slice(&chunk?);
    }
    let bytes = body.as_ref();

    match typ.as_str() {
        "par" => {
            let params: ParParams = serde_urlencoded::from_bytes(bytes)?;
            if params.code_challenge_method != "S256" {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "only the S256 code challenge method is supported",
                ));
            }

            // The issued nonce is bound to the login flow that requested it: a proof presenting
            // any other nonce is rejected without a fresh challenge, so a flow reusing the nonce
            // of another login fails instead of silently sharing cached state.
            let proof_nonce = dpop_proof_nonce(headers);
            let issued = PAR_NONCES
                .get(&params.state)
                .map(|entry| entry.value().clone());
            match (issued.as_deref(), proof_nonce.as_deref()) {
                // the proof carries the nonce issued for this flow
                (Some(expected), Some(presented)) if expected == presented => {}
                (None, None) => {
                    let nonce = get_rand(16);
                    PAR_NONCES.insert(params.state, nonce.clone());
                    return Ok(HttpResponse::BadRequest()
                        .append_header(("dpop-nonce", nonce))
                        .json(serde_json::json!({"error": "use_dpop_nonce"})));
                }
                _ => {
                    return Ok(HttpResponse::BadRequest().json(serde_json::json!({
                        "error": "invalid_dpop_proof",
                    })));
                }
            }
            PAR_NONCES.remove(&params.state);

            let request_uri = format!(
                "{}/auth/v1/dev/atproto/par/{}",
                config.pub_url_with_scheme,
                get_rand(16)
            );
            PAR_ENTRIES.insert(
                request_uri.clone(),
                ParEntry {
                    state: params.state,
                    code_challenge: params.code_challenge,
                },
            );
            Ok(HttpResponse::Created().json(serde_json::json!({"request_uri": request_uri})))
        }
        "token" => {
            let params: TokenParams = serde_urlencoded::from_bytes(bytes)?;
            if params.code == TOKEN_FAIL_CODE {
                return Ok(HttpResponse::InternalServerError().json(serde_json::json!({
                    "error": "mock",
                    "error_description": "the token endpoint fails on purpose",
                })));
            }

            let Some((_, code_challenge)) = AUTH_CODES.remove(&params.code) else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "unknown code",
                ));
            };
            let challenge =
                base64_url_no_pad_encode(rauthy_common::sha256!(params.code_verifier.as_bytes()));
            if challenge != code_challenge {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "invalid code_verifier",
                ));
            }

            let did = format!("did:web:{}", config.vars.server.pub_url.replace(':', "%3A"));
            Ok(HttpResponse::Ok().json(serde_json::json!({
                "access_token": format!("mock-at-token-{}", params.code),
                "sub": did,
            })))
        }
        _ => {
            tracing::warn!("unhandled ATProto mock request: {typ}");
            Ok(HttpResponse::NotFound().finish())
        }
    }
}

/// The `nonce` claim of the DPoP proof carried in the request header, if the proof has one.
/// The mock does not verify signatures, it only reads the claims to bind nonces to their flow.
fn dpop_proof_nonce(headers: &HeaderMap) -> Option<String> {
    // rauthy sends the bare proof JWT, like its own incoming DPoP validation expects
    let jwt = headers.get("dpop")?.to_str().ok()?;
    let claims = jwt.split('.').nth(1)?;
    let json: serde_json::Value =
        serde_json::from_slice(&base64_url_no_pad_decode(claims).ok()?).ok()?;
    json.get("nonce")?.as_str().map(str::to_string)
}

#[derive(serde::Deserialize)]
pub struct AtprotoAuthorizeQuery {
    pub request_uri: String,
}

#[derive(serde::Deserialize)]
struct ParParams {
    state: String,
    code_challenge: String,
    code_challenge_method: String,
}

#[derive(serde::Deserialize)]
struct TokenParams {
    code: String,
    code_verifier: String,
}
