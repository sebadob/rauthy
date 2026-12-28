use crate::cust_validation::*;
use crate::oidc::{GrantType, JwkKeyPairAlg};
use rauthy_common::regex::{
    RE_CLIENT_ID, RE_CLIENT_ID_STRICT, RE_CLIENT_NAME, RE_CLIENT_REDIRECT_URI, RE_CLIENT_URI,
    RE_GROUPS, RE_SCOPE_SPACE, RE_TOKEN_ENDPOINT_AUTH_METHOD, RE_URI,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

fn default_dyn_grant_types() -> Vec<GrantType> {
    vec![GrantType::AuthorizationCode]
}

// https://openid.net/specs/openid-connect-registration-1_0.html#ClientMetadata
#[derive(Validate, Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct DynamicClientRequest {
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub redirect_uris: Vec<String>,
    /// Defaults to `["authorization_code"]` when omitted (RFC 7591 section 2).
    ///
    /// Validation: cannot be empty
    #[validate(length(min = 1))]
    #[serde(default = "default_dyn_grant_types")]
    pub grant_types: Vec<GrantType>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub client_name: Option<String>,
    /// Validation: URI with a non-empty host part, e.g. `https://app.example.com`, without `#`
    /// or `,` (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub client_uri: Option<String>,
    /// Validation: `Vec<^[a-zA-Z0-9\+.@/-]{0,48}$>`
    #[validate(custom(function = "validate_vec_contact"))]
    pub contacts: Option<Vec<String>>,
    pub id_token_signed_response_alg: Option<JwkKeyPairAlg>,
    /// Validation: `^(client_secret_post|client_secret_basic|none)$`
    #[validate(regex(
        path = "*RE_TOKEN_ENDPOINT_AUTH_METHOD",
        code = "client_secret_post|client_secret_basic|none"
    ))]
    pub token_endpoint_auth_method: Option<String>,
    pub token_endpoint_auth_signing_alg: Option<JwkKeyPairAlg>,
    // Rauthy will only accept the following defaults
    // `response_type=code`
    // `subject_type=public`
    // `require_auth_time=true` (always added by Rauthy anyway)
    //
    // The following must never be accepted for security reasons,
    // because the registration may be unauthenticated:
    // - logo_uri
    // - client_uri
    // - policy_uri
    // - tos_uri
    //
    // Unsupported values:
    // - application_type (may come in the future)
    // - contacts (may come in the future)
    // - jwks_uri
    // - jwks
    // - sector_identifier_uri
    // - id_token_encrypted_response_alg
    // - id_token_encrypted_response_enc
    // - userinfo_signed_response_alg
    // - userinfo_encrypted_response_alg
    // - userinfo_encrypted_response_enc
    // - request_object_signing_alg
    // - request_object_encryption_alg
    // - request_object_encryption_enc
    // - default_max_age (can be specified during auth init with `max_age`)
    // - default_acr_values
    // - initiate_login_uri
    // - request_uris (may come in the future with `request_uri` during login)
    /// Validation: URI with a non-empty host or RFC 8252 private-use custom scheme, e.g.
    /// `https://app.example.com` or `app.immich:///oauth-callback`, without `#` or `,`
    /// (RE_CLIENT_REDIRECT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_REDIRECT_URI",
        code = "^(?:(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?|[a-zA-Z][a-zA-Z0-9+\\-]*(?:\\.[a-zA-Z0-9][a-zA-Z0-9+\\-]*)+:(?:///|/)(?:[a-zA-Z0-9.:_\\-&?=~!$'()*+%@][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?)$"
    ))]
    pub post_logout_redirect_uri: Option<String>,
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub backchannel_logout_uri: Option<String>,
}

/// This request is used for ephemeral clients, which are needed for Solid OIDC for instance.
#[derive(Serialize, Deserialize, Validate, ToSchema)]
pub struct EphemeralClientRequest {
    /// Validation: `^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,256}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,256}$"
    ))]
    pub client_id: String,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub client_name: Option<String>,
    /// Validation: URI with a non-empty host part, e.g. `https://app.example.com`, without `#`
    /// or `,` (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub client_uri: Option<String>,
    /// Validation: `Vec<^[a-zA-Z0-9\+.@/-]{0,48}$>`
    #[validate(custom(function = "validate_vec_contact"))]
    pub contacts: Option<Vec<String>>,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub redirect_uris: Vec<String>,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    /// Deliberately a `Vec<String>` and not a `Vec<GrantType>`, unlike every other grant-type
    /// field: this document is fetched from a remote source and
    /// `ephemeral_clients.ignore_unknown_auth_flows` (#1644) strips unsupported grant types
    /// *after* deserialization. Typing this as the enum would make `serde` reject the whole
    /// document before the strip could run, which would defeat the opt-in entirely.
    ///
    /// Validation:
    /// `Vec<^(authorization_code|client_credentials|urn:ietf:params:oauth:grant-type:
    /// device_code|urn:ietf:params:oauth:grant-type:token-exchange|password|refresh_token)$>`
    #[validate(custom(function = "validate_vec_grant_type"))]
    pub grant_types: Option<Vec<String>>,
    /// Validation: `60 <= access_token_lifetime <= 86400`
    #[validate(range(min = 60, max = 86400))]
    pub default_max_age: Option<i32>,
    /// Validation: `[a-zA-Z0-9-_/:\s*]{0,512}`
    #[validate(regex(path = "*RE_SCOPE_SPACE", code = "[a-zA-Z0-9-_/:\\s*]{0,512}"))]
    pub scope: Option<String>,
    pub require_auth_time: Option<bool>,

    pub access_token_signed_response_alg: Option<JwkKeyPairAlg>,
    pub id_token_signed_response_alg: Option<JwkKeyPairAlg>,
    /// RFC 8707 resource indicators this ephemeral client may request. When present, a
    /// requested `resource` is validated against this list; when absent, `resource` is
    /// only honored if `ephemeral_clients.danger_allow_unvalidated_resource` is enabled.
    ///
    /// Validation: `Vec<^[a-zA-Z0-9,.:/_\\-&?=~!$'()*+%@]+$>`
    #[validate(custom(function = "validate_vec_resource"))]
    pub allowed_resources: Option<Vec<String>>,
}

#[derive(Validate, Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct NewClientRequest {
    /// Validation: `^[a-zA-Z0-9._\-]{2,256}$`
    #[validate(regex(path = "*RE_CLIENT_ID_STRICT", code = "^[a-zA-Z0-9._\\-]{2,256}$"))]
    pub id: String,
    /// Validation: None - will not be deserialized
    #[serde(skip_deserializing)]
    pub secret: Option<Vec<u8>>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub name: Option<String>,
    /// Validation: bool
    pub confidential: bool,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub redirect_uris: Vec<String>,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    /// Consent source: `local` or an `https://` URL serving the consent content. Only used with
    /// `consent.enable`. A `[[consent.sources]]` entry for the requested `resource` takes
    /// precedence over this value, which in turn takes precedence over `local`. `None` falls back
    /// to `local`.
    ///
    /// Validation: `^(local|https://[a-zA-Z0-9,.:/_\\-&?=~!$'()*+%@]+)$`, at most 1024 bytes,
    /// no userinfo, no fragment and no `lang` query key, which Rauthy appends on each fetch.
    /// Checked when the client is saved, not by `validate()`, so that an error never echoes the
    /// value.
    #[serde(default)]
    pub consent: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UpdateClientRequest {
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub name: Option<String>,
    pub confidential: bool,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub redirect_uris: Vec<String>,
    /// Validation: `Vec<URI>` with a non-empty host or RFC 8252 private-use custom scheme, without
    /// `#` or `,`
    #[validate(custom(function = "validate_vec_uri"))]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    /// Validation: `Vec<^(http|https)://[a-z0-9.:-]+$>`
    #[validate(custom(function = "validate_vec_origin"))]
    pub allowed_origins: Option<Vec<String>>,
    pub enabled: bool,
    /// Validation: cannot be empty
    #[validate(length(min = 1))]
    pub flows_enabled: Vec<GrantType>,
    pub access_token_alg: JwkKeyPairAlg,
    pub id_token_alg: JwkKeyPairAlg,
    /// Validation: `10 <= auth_code_lifetime <= 300`
    #[validate(range(min = 10, max = 300))]
    pub auth_code_lifetime: i32,
    /// Validation: `10 <= access_token_lifetime <= 86400`
    #[validate(range(min = 10, max = 86400))]
    pub access_token_lifetime: i32,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_scopes"))]
    pub scopes: Vec<String>,
    /// Validation: `Vec<^[a-z0-9-_/:\s]{0,64}$>`
    #[validate(custom(function = "validate_vec_scopes"))]
    pub default_scopes: Vec<String>,
    /// Validation: `Vec<^(plain|S256)$>`
    #[validate(custom(function = "validate_vec_challenge"))]
    pub challenges: Option<Vec<String>>,
    pub force_mfa: bool,
    /// Validation: URI with a non-empty host part, e.g. `https://app.example.com`, without `#`
    /// or `,` (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub client_uri: Option<String>,
    /// Validation: `Vec<^[a-zA-Z0-9\+.@/-]{0,48}$>`
    #[validate(custom(function = "validate_vec_contact"))]
    pub contacts: Option<Vec<String>>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub backchannel_logout_uri: Option<String>,
    /// Validation: `^[a-zA-Z0-9-_/,:*\\s]{2,64}$`
    #[validate(regex(path = "*RE_GROUPS", code = "^[a-zA-Z0-9-_/,:*\\s]{2,64}$"))]
    pub restrict_group_prefix: Option<String>,
    /// Admin-defined custom claims emitted into `client_credentials` tokens.
    /// Validation: JSON object, max 1024 serialized characters
    #[serde(default)]
    #[validate(custom(function = "validate_claims"))]
    pub claims: Option<serde_json::Value>,
    /// When `true`, `claims` are emitted at the token root instead of nested
    /// under `custom`. Collisions with reserved claims fail token issuance.
    #[serde(default)]
    pub claims_at_root: bool,
    /// RFC 8707 allow-list of resource indicators this client may request. An empty /
    /// missing list rejects any `resource` request parameter with `invalid_target`.
    ///
    /// Validation: `Vec<^[a-zA-Z0-9,.:/_\\-&?=~!$'()*+%@]+$>`
    #[validate(custom(function = "validate_vec_resource"))]
    pub allowed_resources: Option<Vec<String>>,
    /// Audiences that are always added to this client's tokens, independent of any
    /// `resource` request parameter. Useful for clients that cannot send a `resource`.
    ///
    /// Validation: `Vec<^[a-zA-Z0-9,.:/_\\-&?=~!$'()*+%@]+$>`
    #[validate(custom(function = "validate_vec_resource"))]
    pub default_aud: Option<Vec<String>>,
    /// Consent source: `local` or an `https://` URL serving the consent content. Only used with
    /// `consent.enable`. A `[[consent.sources]]` entry for the requested `resource` takes
    /// precedence over this value, which in turn takes precedence over `local`. `None` falls back
    /// to `local`.
    ///
    /// Validation: `^(local|https://[a-zA-Z0-9,.:/_\\-&?=~!$'()*+%@]+)$`, at most 1024 bytes,
    /// no userinfo, no fragment and no `lang` query key, which Rauthy appends on each fetch.
    /// Checked when the client is saved, not by `validate()`, so that an error never echoes the
    /// value.
    #[serde(default)]
    pub consent: Option<String>,
    /// RFC 8693: when `true`, an `actor_token` in a token exchange must have been issued to
    /// this client; any other is rejected.
    #[serde(default)]
    pub actor_same_client: bool,
    #[validate(nested)]
    pub scim: Option<ScimClientRequestResponse>,
    #[validate(nested)]
    pub ssf: Option<SsfStreamRequestResponse>,
}

#[derive(Default, Validate, Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct ClientSecretRequest {
    /// Validation: Value between 1 and 24
    #[validate(range(min = 1, max = 24))]
    pub cache_current_hours: Option<u8>,
    /// Optional externally-provisioned client secret. When given, it is written to the client
    /// (encrypted with the active ENC_KEY) instead of generating a new random one. This makes
    /// continuous declarative provisioning against a live instance possible (the bootstrap
    /// `Plain` secret only applies to an empty database), the same way e.g. auth providers are
    /// provisioned with their `client_secret` via the API.
    ///
    /// Validation: length of exactly `SECRET_LEN_CLIENTS` (64) characters
    #[validate(length(min = 64, max = 64))]
    pub secret: Option<String>,
}

#[derive(Debug, Deserialize, Validate, ToSchema, IntoParams)]
pub struct ClientValidateRedirectUriRequest {
    /// Validation: URI with a non-empty host part, e.g. `https://app.example.com`, without `#`
    /// or `,` (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub redirect_uri: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema, Validate)]
pub struct ScimClientRequestResponse {
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub bearer_token: String,
    /// Validation: URI with a non-empty host part, e.g. `https://app.example.com`, without `#`
    /// or `,` (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub base_uri: String,
    pub sync_groups: bool,
    /// Validation: `^[a-zA-Z0-9-_/,:*\\s]{2,64}$`
    #[validate(regex(path = "*RE_GROUPS", code = "^[a-zA-Z0-9-_/,:*\\s]{2,64}$"))]
    pub group_sync_prefix: Option<String>,
}

/// SSF stream configuration for a client.
///
/// SSF (Shared Signals Framework) allows a client to receive security event
/// notifications from the Rauthy IdP. Each client has at most one stream
/// defining a push URI where events are sent.
#[derive(Debug, Serialize, Deserialize, ToSchema, Validate)]
pub struct SsfStreamRequestResponse {
    /// Validation: URI with a non-empty host part (RE_CLIENT_URI)
    #[validate(regex(
        path = "*RE_CLIENT_URI",
        code = "^(?:[a-zA-Z][a-zA-Z0-9+.\\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\\-&?=~!$'()*+%@]*)?$"
    ))]
    pub push_uri: String,
    /// `true` for push mode (Rauthy pushes events immediately),
    /// `false` for poll mode (client pulls events)
    pub is_push: bool,
    /// Credentials for authenticating to the push URI (e.g. bearer token)
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub credentials: String,
}



#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Debug, Deserialize))]
pub struct ClientResponse {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub enabled: bool,
    pub confidential: bool,
    pub redirect_uris: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_logout_redirect_uris: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_origins: Option<Vec<String>>,
    pub flows_enabled: Vec<GrantType>,
    pub access_token_alg: JwkKeyPairAlg,
    pub id_token_alg: JwkKeyPairAlg,
    pub auth_code_lifetime: i32,
    pub access_token_lifetime: i32,
    pub scopes: Vec<String>,
    pub default_scopes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub challenges: Option<Vec<String>>,
    pub force_mfa: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contacts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backchannel_logout_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restrict_group_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claims: Option<serde_json::Value>,
    pub claims_at_root: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_resources: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_aud: Option<Vec<String>>,
    pub actor_same_client: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scim: Option<ScimClientRequestResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssf: Option<SsfStreamRequestResponse>,
}

/// A client row for the landing page dashboard. `restrict_group_prefix` is deliberately not
/// exposed, because it is internal routing information that must not leave the backend.
#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Debug, Deserialize))]
pub struct DashboardClientResponse {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub client_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo_updated: Option<i64>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct ClientSecretResponse {
    pub id: String,
    pub confidential: bool,
    pub secret: Option<String>,
}

#[derive(PartialEq, Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Debug, Deserialize))]
pub struct DynamicClientResponse {
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contacts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backchannel_logout_uri: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    // TODO can we "trust" in a client doing a PUT on Self before en expiry to
    //  implement proper forced secret rotation from time to time? -> not mentioned in RFC
    /// Unix timestamp in seconds
    pub client_secret_expires_at: i64,

    pub redirect_uris: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_logout_redirect_uri: Option<String>,

    // only Some(_) after new token has been issued
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_access_token: Option<String>,
    // This is the uri for PUT requests from Self -> only provide if `registration_access_token`
    // has been updated as well
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_client_uri: Option<String>,

    pub grant_types: Vec<GrantType>,
    pub id_token_signed_response_alg: String,
    pub token_endpoint_auth_method: String,
    pub token_endpoint_auth_signing_alg: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `validate()` must not check `consent`: its error would echo the URL, which may carry
    /// userinfo credentials, into the 400 body and the debug log. `consent` is validated in
    /// `Client::validate_consent` instead.
    const CONSENT_WITH_SECRET: &str = "https://user:secret@consent.example.com/x";

    #[test]
    fn dyn_client_grant_types_default_to_authorization_code() {
        let req = serde_json::from_value::<DynamicClientRequest>(json!({
            "redirect_uris": ["https://client.example.com/cb"],
            "token_endpoint_auth_method": "none",
        }))
        .unwrap();
        assert_eq!(req.grant_types, vec![GrantType::AuthorizationCode]);
        req.validate().unwrap();

        let req = serde_json::from_value::<DynamicClientRequest>(json!({
            "redirect_uris": ["https://client.example.com/cb"],
            "grant_types": [],
        }))
        .unwrap();
        assert!(req.validate().is_err());
    }

    #[test]
    fn new_client_validation_skips_the_consent() {
        let req = serde_json::from_value::<NewClientRequest>(json!({
            "id": "client",
            "confidential": false,
            "redirect_uris": ["https://client.example.com/cb"],
            "consent": CONSENT_WITH_SECRET,
        }))
        .unwrap();
        req.validate().unwrap();
    }

    #[test]
    fn update_client_validation_skips_the_consent() {
        let req = serde_json::from_value::<UpdateClientRequest>(json!({
            "confidential": false,
            "redirect_uris": ["https://client.example.com/cb"],
            "enabled": true,
            "flows_enabled": ["authorization_code"],
            "access_token_alg": "EdDSA",
            "id_token_alg": "EdDSA",
            "auth_code_lifetime": 60,
            "access_token_lifetime": 1800,
            "scopes": ["openid"],
            "default_scopes": ["openid"],
            "force_mfa": false,
            "consent": CONSENT_WITH_SECRET,
        }))
        .unwrap();
        req.validate().unwrap();
    }

    #[test]
    fn client_uri_requires_host_while_redirect_uris_allow_rfc8252_schemes() {
        let base = |client_uri: Option<&str>, scim_base_uri: Option<&str>| {
            let scim = scim_base_uri.map(|base_uri| {
                json!({
                    "bearer_token": "secret_token_value",
                    "base_uri": base_uri,
                    "sync_groups": false,
                })
            });
            serde_json::from_value::<UpdateClientRequest>(json!({
                "confidential": false,
                "redirect_uris": [
                    "app.immich:///oauth-callback",
                    "com.example.app:/oauth2redirect"
                ],
                "post_logout_redirect_uris": ["com.example.app:/logout"],
                "enabled": true,
                "flows_enabled": ["authorization_code"],
                "access_token_alg": "EdDSA",
                "id_token_alg": "EdDSA",
                "auth_code_lifetime": 60,
                "access_token_lifetime": 1800,
                "scopes": ["openid"],
                "default_scopes": ["openid"],
                "force_mfa": false,
                "client_uri": client_uri,
                "scim": scim,
            }))
            .unwrap()
        };

        base(
            Some("https://app.example.com"),
            Some("https://scim.example.com"),
        )
        .validate()
        .unwrap();

        for empty_host in ["", "com.example.app:/home", "app.immich:///home"] {
            assert!(
                base(Some(empty_host), None).validate().is_err(),
                "{empty_host}"
            );
            assert!(
                base(None, Some(empty_host)).validate().is_err(),
                "{empty_host}"
            );
        }
    }
}
