// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use serde::{Deserialize, Serialize};

/// OAuth authorization server metadata (RFC 8414), trimmed to the fields the ATProto flow uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthAuthorizationServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    // https://datatracker.ietf.org/doc/html/rfc9126#section-5
    pub pushed_authorization_request_endpoint: Option<String>,
    // https://datatracker.ietf.org/doc/html/rfc9207#section-3
    pub authorization_response_iss_parameter_supported: Option<bool>,
    pub token_endpoint_auth_methods_supported: Option<Vec<String>>,
    // https://datatracker.ietf.org/doc/html/rfc9449#section-5.1
    pub dpop_signing_alg_values_supported: Option<Vec<String>>,
    // https://datatracker.ietf.org/doc/html/draft-ietf-oauth-resource-metadata-08
    pub protected_resources: Option<Vec<String>>,
}

/// OAuth protected resource metadata, trimmed to the fields the ATProto flow uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthProtectedResourceMetadata {
    pub resource: String,
    pub authorization_servers: Option<Vec<String>>,
}

/// The public client metadata document served at `/atproto/client_metadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClientMetadata {
    pub client_id: String,
    pub redirect_uris: Vec<String>,
    pub scope: String,
    // https://atproto.com/specs/oauth#client-id-metadata-document
    pub response_types: Vec<String>,
    pub grant_types: Vec<String>,
    pub token_endpoint_auth_method: String,
    // https://datatracker.ietf.org/doc/html/rfc9449#section-5.2
    pub dpop_bound_access_tokens: bool,
}

/// The authorization code token response (RFC 6749 § 5.1) with the ATProto `sub` extension,
/// which adds the user's DID so the client can resolve the PDS as the token audience.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub sub: Option<String>,
}

/// The token set stored inside the cached ATProto session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub iss: String,
    pub sub: String,
    pub aud: String,
    pub access_token: String,
}

/// The callback parameters of the authorization server redirect.
#[derive(Debug, Clone)]
pub struct CallbackParams {
    pub code: String,
    pub state: String,
    pub iss: Option<String>,
}
