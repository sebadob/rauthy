use crate::cust_validation::validate_vec_scopes;
use crate::generic::PasswordPolicyResponse;
use crate::sessions::SessionState;
use actix_web::HttpRequest;
use actix_web::http::header;
use rauthy_common::constants::PASSWORD_MAX_LEN;
use rauthy_common::regex::{
    RE_ALNUM, RE_ALNUM_64, RE_BASE64, RE_CLIENT_ID, RE_CLIENT_NAME, RE_CODE_CHALLENGE_METHOD,
    RE_CODE_VERIFIER, RE_LOWERCASE, RE_RESOURCE, RE_SCOPE_SPACE, RE_URI,
};
use rauthy_common::utils::base64_decode;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::{Display, Formatter};
use std::str::FromStr;
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

/// The OAuth 2.0 / OIDC grant types (flows) Rauthy supports.
///
/// The wire format is the grant type identifier itself, which for the extended grants is the
/// full URN. Keeping this an enum rather than a validated `String` makes it type-safe in code
/// and self-documenting in the OpenAPI spec.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub enum GrantType {
    #[default]
    #[serde(rename = "authorization_code")]
    AuthorizationCode,
    #[serde(rename = "client_credentials")]
    ClientCredentials,
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "refresh_token")]
    RefreshToken,
    #[serde(rename = "urn:ietf:params:oauth:grant-type:device_code")]
    DeviceCode,
    #[serde(rename = "urn:ietf:params:oauth:grant-type:token-exchange")]
    TokenExchange,
}

impl GrantType {
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::ClientCredentials => "client_credentials",
            Self::Password => "password",
            Self::RefreshToken => "refresh_token",
            Self::DeviceCode => "urn:ietf:params:oauth:grant-type:device_code",
            Self::TokenExchange => "urn:ietf:params:oauth:grant-type:token-exchange",
        }
    }

    /// Joins the given flows into the CSV format used for `clients.flows_enabled`.
    pub fn csv(flows: &[Self]) -> String {
        flows
            .iter()
            .map(GrantType::as_str)
            .collect::<Vec<_>>()
            .join(",")
    }
}

impl FromStr for GrantType {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = match s {
            "authorization_code" => Self::AuthorizationCode,
            "client_credentials" => Self::ClientCredentials,
            "password" => Self::Password,
            "refresh_token" => Self::RefreshToken,
            "urn:ietf:params:oauth:grant-type:device_code" => Self::DeviceCode,
            "urn:ietf:params:oauth:grant-type:token-exchange" => Self::TokenExchange,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("Invalid `grant_type`: {s}"),
                ));
            }
        };
        Ok(slf)
    }
}

impl Display for GrantType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The RFC 8693 token type identifiers (RFC 8693 §3). These are a different URN namespace from
/// [`GrantType`]: `urn:ietf:params:oauth:token-type:*` rather than
/// `urn:ietf:params:oauth:grant-type:*`, so the two are not interchangeable.
///
/// Rauthy accepts and issues access tokens, and issues an ID-JAG for an ID token, but every
/// RFC-defined type is listed so that "a token type we do not support" can be told apart from
/// "not a token type at all".
///
/// Unlike [`GrantType`], this is deliberately *not* the wire type of `subject_token_type`,
/// `actor_token_type` and `requested_token_type`. Those stay `Option<String>` and are parsed
/// here in the handler: RFC 8693 §2.2.2 requires the token endpoint to answer with an OAuth
/// error object, and rejecting at `serde` level would replace ours with a generic
/// deserialization error before the handler ever runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
pub enum TokenType {
    #[serde(rename = "urn:ietf:params:oauth:token-type:access_token")]
    AccessToken,
    #[serde(rename = "urn:ietf:params:oauth:token-type:refresh_token")]
    RefreshToken,
    #[serde(rename = "urn:ietf:params:oauth:token-type:id_token")]
    IdToken,
    #[serde(rename = "urn:ietf:params:oauth:token-type:saml1")]
    Saml1,
    #[serde(rename = "urn:ietf:params:oauth:token-type:saml2")]
    Saml2,
    #[serde(rename = "urn:ietf:params:oauth:token-type:jwt")]
    Jwt,
    /// draft-ietf-oauth-identity-assertion-authz-grant
    #[serde(rename = "urn:ietf:params:oauth:token-type:id-jag")]
    IdJag,
}

impl TokenType {
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AccessToken => "urn:ietf:params:oauth:token-type:access_token",
            Self::RefreshToken => "urn:ietf:params:oauth:token-type:refresh_token",
            Self::IdToken => "urn:ietf:params:oauth:token-type:id_token",
            Self::Saml1 => "urn:ietf:params:oauth:token-type:saml1",
            Self::Saml2 => "urn:ietf:params:oauth:token-type:saml2",
            Self::Jwt => "urn:ietf:params:oauth:token-type:jwt",
            Self::IdJag => "urn:ietf:params:oauth:token-type:id-jag",
        }
    }
}

impl FromStr for TokenType {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = match s {
            "urn:ietf:params:oauth:token-type:access_token" => Self::AccessToken,
            "urn:ietf:params:oauth:token-type:refresh_token" => Self::RefreshToken,
            "urn:ietf:params:oauth:token-type:id_token" => Self::IdToken,
            "urn:ietf:params:oauth:token-type:saml1" => Self::Saml1,
            "urn:ietf:params:oauth:token-type:saml2" => Self::Saml2,
            "urn:ietf:params:oauth:token-type:jwt" => Self::Jwt,
            "urn:ietf:params:oauth:token-type:id-jag" => Self::IdJag,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("Invalid token type: {s}"),
                ));
            }
        };
        Ok(slf)
    }
}

impl Display for TokenType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AddressClaim {
    pub formatted: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub street_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locality: Option<String>,
    // pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct AuthRequest {
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,128}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,256}$"
    ))]
    pub client_id: String,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub redirect_uri: String,
    /// Validation: `[a-z0-9-_/]{2,128}`
    #[validate(regex(path = "*RE_LOWERCASE", code = "[a-z0-9-_/]{2,128}"))]
    pub response_type: String,
    /// Validation: `[a-zA-Z0-9-_/:\s*]{0,512}`
    #[validate(regex(path = "*RE_SCOPE_SPACE", code = "[a-zA-Z0-9-_/:\\s*]{0,512}"))]
    #[serde(default = "default_scope")]
    pub scope: String,
    /// Validation: max length 2048
    #[validate(length(max = 2048))]
    pub state: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub code_challenge: Option<String>,
    /// Validation: `plain|S256`
    #[validate(regex(path = "*RE_CODE_CHALLENGE_METHOD", code = "plain|S256"))]
    pub code_challenge_method: Option<String>,
    #[validate(range(min = 0))]
    pub max_age: Option<i64>,
    /// Validation: `[a-zA-Z0-9_\s]{0,128}`
    #[validate(regex(path = "*RE_SCOPE_SPACE", code = "[a-zA-Z0-9_\\s]{0,128}"))]
    pub prompt: Option<String>,
    /// RFC 8707 resource indicator. Must be an absolute URI without a fragment. The
    /// requested resource is validated against the client's `allowed_resources` and,
    /// on success, added to the issued access token's `aud`.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$` (no `#`; RFC 8707 forbids a fragment)
    #[validate(regex(path = "*RE_RESOURCE", code = "[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$"))]
    pub resource: Option<String>,
    /// Only read for a server-side `idp_hint` login, where it is validated as part of the
    /// upstream login request. The login page reads it from the URL itself.
    pub nonce: Option<String>,
    /// The id of the upstream auth provider to log in with.
    ///
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub idp_hint: Option<String>,
    /// `true` for a login triggered via Forward Auth, set by Rauthy internally. A `String`, like
    /// the login page reads it, so that any other value does not reject the request.
    pub fwda: Option<String>,
}

#[inline]
fn default_scope() -> String {
    String::from("openid")
}

#[derive(Serialize, Deserialize, Validate, ToSchema)]
pub struct BackchannelLogoutRequest {
    #[validate(regex(path = "*RE_BASE64"))]
    pub logout_token: String,
}

/// The response shape switches of `GET /oidc/certs`.
///
/// All three shape the collection response only. `GET /oidc/certs/{kid}` always serves the key it
/// is asked for, also to a client that asked to strip that key type from the collection.
#[derive(Debug, Deserialize, IntoParams, ToSchema)]
pub struct CertsParams {
    /// Strict JWKS parsers that fail on the `OKP` key type drop all of its keys with this.
    pub skip_okp: Option<bool>,
    /// Strict JWKS parsers that fail on the RFC 9964 `AKP` key type drop all of its keys with
    /// this. Defaults to the inverse of `access.pqc_signatures_enabled`.
    pub skip_akp: Option<bool>,
    /// Serializes `Ed25519` in the RFC 9864 notation.
    pub rfc_9864: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
#[serde(rename_all = "lowercase")]
pub enum DeviceAcceptedRequest {
    Accept,
    Decline,
    Pending,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Clone, Serialize))]
pub struct LoginRequest {
    /// Validation: `email`
    #[validate(email)]
    pub email: Option<String>,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password: Option<String>,
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,128}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,128}$"
    ))]
    pub pow: String,
    /// Optional client-side PoW solve duration in milliseconds, recorded as a metric only.
    pub pow_solve_dur_ms: Option<i64>,
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,128}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,128}$"
    ))]
    pub client_id: String,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub redirect_uri: String,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_scopes"))]
    pub scopes: Option<Vec<String>>,
    /// Validation: max length 2048
    #[validate(length(max = 2048))]
    pub state: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub nonce: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub code_challenge: Option<String>,
    /// Validation: `plain|S256`
    #[validate(regex(path = "*RE_CODE_CHALLENGE_METHOD", code = "plain|S256"))]
    pub code_challenge_method: Option<String>,
    /// RFC 8707 resource indicator forwarded from the authorization request, carried
    /// into the auth code so the issued access token can be audience-restricted.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$` (no `#`; RFC 8707 forbids a fragment)
    #[validate(regex(path = "*RE_RESOURCE", code = "[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$"))]
    pub resource: Option<String>,
    #[validate(length(max = 64))]
    pub resident_key_token: Option<String>,
    /// Set by Rauthy internally if this was a login triggered via Forward Auth. If set, it will
    /// do additional state lookup checks.
    pub fwda: Option<bool>,
    /// The consent given on the login page. Required with `consent.enable`, unless the user's
    /// consent grant already covers the requested scopes for the current consent content.
    #[validate(nested)]
    pub consent: Option<LoginConsent>,
}

/// The consent a user gives on the login page for the consent content shown there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Validate, ToSchema)]
pub struct LoginConsent {
    /// The `content_hash` of the consent content that was shown.
    ///
    /// Validation: `^[a-zA-Z0-9]{64}$`
    #[validate(regex(path = "*RE_ALNUM_64", code = "^[a-zA-Z0-9]{64}$"))]
    pub content_hash: String,
    /// Must contain all `default_scopes` of the client, and only requested scopes.
    ///
    /// Validation: `Vec<^[a-zA-Z0-9-_/,:*.]{2,64}$>`
    #[validate(custom(function = "validate_vec_scopes"))]
    pub accepted_scopes: Vec<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct LoginRefreshRequest {
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,128}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,128}$"
    ))]
    pub client_id: String,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub redirect_uri: String,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_scopes"))]
    pub scopes: Option<Vec<String>>,
    /// Validation: max length 2048
    #[validate(length(max = 2048))]
    pub state: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub nonce: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub code_challenge: Option<String>,
    /// Validation: `plain|S256`
    #[validate(regex(path = "*RE_CODE_CHALLENGE_METHOD", code = "plain|S256"))]
    pub code_challenge_method: Option<String>,
    /// RFC 8707 resource indicator forwarded from the authorization request, carried
    /// into the auth code so the issued access token can be audience-restricted.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$` (no `#`; RFC 8707 forbids a fragment)
    #[validate(regex(path = "*RE_RESOURCE", code = "[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$"))]
    pub resource: Option<String>,
    /// Set by Rauthy internally if this was a login triggered via Forward Auth. If set, it will
    /// do additional state lookup checks.
    pub fwda: Option<bool>,
    /// The consent given on the login page, see [`LoginRequest::consent`].
    #[validate(nested)]
    pub consent: Option<LoginConsent>,
}

#[derive(Default, Deserialize, Validate, ToSchema, IntoParams)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct LogoutRequest {
    /// Valid `id_token` issued by Rauthy to do an RP Initiated Logout.
    /// https://openid.net/specs/openid-connect-rpinitiated-1_0.html
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub id_token_hint: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub post_logout_redirect_uri: Option<String>,
    /// Validation: max length 2048
    #[validate(length(max = 2048))]
    pub state: Option<String>,
    /// Logout Token used for OIDC Backchannel Logout
    /// https://openid.net/specs/openid-connect-backchannel-1_0.html#LogoutToken
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub logout_token: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct DeviceGrantRequest {
    /// Validation: `[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+$"))]
    pub client_id: String,
    /// Validation: max length is 256
    #[validate(length(max = 256))]
    pub client_secret: Option<String>,
    /// Validation: `[a-zA-Z0-9-_/:\s*]{0,512}`
    #[validate(regex(path = "*RE_SCOPE_SPACE", code = "[a-zA-Z0-9-_/:\\s*]{0,512}"))]
    pub scope: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub nonce: Option<String>,
    /// RFC 8707 resource indicator. Must be an absolute URI without a fragment. The
    /// requested resource is validated against the client's `allowed_resources`, bound to
    /// the device code and, on success, added to the issued access token's `aud`.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$` (no `#`; RFC 8707 forbids a fragment)
    #[validate(regex(path = "*RE_RESOURCE", code = "[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$"))]
    pub resource: Option<String>,
    /// The name the device gives itself. It is shown on the approval page and becomes the first
    /// name of the device. Without it, the device is named after its id.
    ///
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub device_name: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct DeviceVerifyRequest {
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub user_code: String,
    /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
    pub pow: String,
    /// Optional client-side PoW solve duration in milliseconds, recorded as a metric only.
    pub pow_solve_dur_ms: Option<i64>,
    /// If `DeviceAcceptedRequest::Pending`, information about the request will be returned.
    /// If `DeviceAcceptedRequest::Accept` - the device will get a Token Set
    /// If `DeviceAcceptedRequest::Decline` - the code request will be deleted and rejected
    pub device_accepted: DeviceAcceptedRequest,
}

#[derive(Default, Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct TokenRequest {
    pub grant_type: GrantType,
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub code: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub redirect_uri: Option<String>,
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,128}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,128}$"
    ))]
    pub client_id: Option<String>,
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub client_secret: Option<String>,
    /// Validation: `[a-zA-Z0-9-\\._~+/=]+`
    #[validate(regex(path = "*RE_CODE_VERIFIER", code = "[a-zA-Z0-9-\\._~+/=]+"))]
    pub code_verifier: Option<String>,
    /// Validation: max length is 256
    #[validate(length(max = 256))]
    pub device_code: Option<String>,
    /// Validation: `email`
    #[validate(email)]
    pub username: Option<String>,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub refresh_token: Option<String>,
    /// RFC 8707 resource indicator. Must be an absolute URI without a fragment. On a
    /// `refresh_token` grant it may only narrow (be a subset of) the resources granted
    /// to the original token, never widen them.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$` (no `#`; RFC 8707 forbids a fragment)
    #[validate(regex(path = "*RE_RESOURCE", code = "[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]+$"))]
    pub resource: Option<String>,

    /// RFC 8693 token exchange: the token that represents the identity on whose behalf the
    /// request is made. Rauthy accepts an access token here, or an ID token for an ID-JAG.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub subject_token: Option<String>,
    /// RFC 8693 token exchange: the type of the `subject_token`. Rauthy accepts
    /// `urn:ietf:params:oauth:token-type:access_token`, and
    /// `urn:ietf:params:oauth:token-type:id_token` for an ID-JAG.
    ///
    /// Validation: max length is 256
    #[validate(length(max = 256))]
    pub subject_token_type: Option<String>,
    /// RFC 8693 token exchange: the token that represents the identity of the acting party.
    /// If given, the exchanged token is a delegation and will contain an `act` claim.
    /// Rauthy only accepts an access token here.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub actor_token: Option<String>,
    /// RFC 8693 token exchange: the type of the `actor_token`. Rauthy only accepts
    /// `urn:ietf:params:oauth:token-type:access_token`.
    ///
    /// Validation: max length is 256
    #[validate(length(max = 256))]
    pub actor_token_type: Option<String>,
    /// RFC 8693 token exchange: the type of token the client wants back. Rauthy issues
    /// `urn:ietf:params:oauth:token-type:access_token`, which is also the default, and
    /// `urn:ietf:params:oauth:token-type:id-jag`.
    ///
    /// Validation: max length is 256
    #[validate(length(max = 256))]
    pub requested_token_type: Option<String>,
    /// RFC 8693 token exchange: the target of the exchanged token. Validated against the
    /// client's `allowed_resources`, exactly like `resource`. For an ID-JAG, the required issuer
    /// of the Resource Authorization Server from `[[id_jag.audiences]]`.
    ///
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub audience: Option<String>,
    /// RFC 8693 token exchange: the scopes for the exchanged token. May only narrow the
    /// scopes of the `subject_token`, never widen them. For an ID-JAG, the scopes of the
    /// Resource Authorization Server allowed in `[[id_jag.audiences]]`.
    ///
    /// Validation: `[a-zA-Z0-9-_/:\s*]{0,512}`
    #[validate(regex(path = "*RE_SCOPE_SPACE", code = "[a-zA-Z0-9-_/:\\s*]{0,512}"))]
    pub scope: Option<String>,
}

impl TokenRequest {
    // by RFC, the client auth can be either sent inside the POST body, or as an Authorization
    // header
    pub fn try_get_client_id_secret(
        &self,
        req: &HttpRequest,
    ) -> Result<(String, Option<String>), ErrorResponse> {
        let auth_header = req.headers().get(header::AUTHORIZATION).map(|h| {
            let (_, b64) = h
                .to_str()
                .unwrap_or_default()
                .split_once(' ')
                .unwrap_or(("", ""));
            b64
        });

        if let Some(header) = auth_header {
            let decoded = String::from_utf8(base64_decode(header)?)?;
            match decoded.split_once(':') {
                None => Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Bad Authorization header",
                )),
                Some((client_id, client_secret)) => {
                    Ok((client_id.to_string(), Some(client_secret.to_string())))
                }
            }
        } else {
            Ok((
                self.client_id.clone().unwrap_or_default(),
                self.client_secret.clone(),
            ))
        }
    }
}

#[derive(Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct TokenRevocationRequest {
    pub token: String,
    pub token_type_hint: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct TokenValidationRequest {
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$"))]
    pub token: String,
}

#[derive(Serialize, ToSchema)]
pub struct DeviceCodeResponse<'a> {
    pub device_code: &'a str,
    pub user_code: &'a str,
    pub verification_uri: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<u64>,
}

#[derive(Serialize, ToSchema)]
pub struct DeviceVerifyResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
    /// The client the device logs in to.
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    /// The E-Mail of the logged-in user, who would accept the request.
    pub user_email: String,
    /// The name the device gave itself when it started the flow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct JktClaim<'a> {
    pub jkt: &'a str,
}

/// RFC 8693 §4.1 `act` (actor) claim. Identifies the party acting on behalf of the `sub`.
/// Nests recursively, so a chain of delegation keeps the whole history: the outermost `act`
/// is the current actor, and each nested `act` is the one it in turn acts for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ActClaim<'a> {
    pub sub: &'a str,
    #[schema(no_recursion)]
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    pub act: Option<Box<ActClaim<'a>>>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub enum JwkKeyPairAlg {
    RS256,
    RS384,
    RS512,
    // Current or "old" notation for Ed25519
    #[default]
    EdDSA,
    // New notation for EdDSA (RFC 9864)
    Ed25519,
    // RFC 9964 / FIPS 204 ML-DSA.
    #[serde(rename = "ML-DSA-44")]
    MlDsa44,
    #[serde(rename = "ML-DSA-65")]
    MlDsa65,
    #[serde(rename = "ML-DSA-87")]
    MlDsa87,
}

impl Display for JwkKeyPairAlg {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            JwkKeyPairAlg::RS256 => "RS256",
            JwkKeyPairAlg::RS384 => "RS384",
            JwkKeyPairAlg::RS512 => "RS512",
            JwkKeyPairAlg::EdDSA => "EdDSA",
            JwkKeyPairAlg::Ed25519 => "Ed25519",
            JwkKeyPairAlg::MlDsa44 => "ML-DSA-44",
            JwkKeyPairAlg::MlDsa65 => "ML-DSA-65",
            JwkKeyPairAlg::MlDsa87 => "ML-DSA-87",
        };
        write!(f, "{s}")
    }
}

#[derive(Default, Serialize, Deserialize, ToSchema)]
pub enum JwkKeyPairType {
    RSA,
    #[default]
    OKP,
    // RFC 9964 "Algorithm Key Pair" - ML-DSA and future post-quantum algorithms
    AKP,
}

#[derive(Serialize, ToSchema)]
pub struct JWKSPublicKeyCerts {
    pub kty: JwkKeyPairType,
    #[serde(rename = "use")]
    pub _use: &'static str,
    pub alg: JwkKeyPairAlg,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crv: Option<String>, // Ed25519
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<String>, // RSA
    #[serde(skip_serializing_if = "Option::is_none")]
    pub e: Option<String>, // RSA
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<String>, // OKP
    /// RFC 9964 § 3 - the raw FIPS 204 public key for an `AKP` key. `pub` is a Rust keyword.
    #[serde(rename = "pub", skip_serializing_if = "Option::is_none")]
    pub pub_key: Option<String>,
}

#[derive(Default, Serialize, ToSchema)]
pub struct JWKSCerts {
    pub keys: Vec<JWKSPublicKeyCerts>,
}

#[derive(Serialize, ToSchema)]
pub struct PasswordResetResponse {
    pub csrf_token: String,
    pub password_policy: PasswordPolicyResponse,
}

#[derive(Serialize, ToSchema)]
pub struct OAuth2ErrorResponse<'a> {
    pub error: OAuth2ErrorTypeResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_description: Option<Cow<'a, str>>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OAuth2ErrorTypeResponse {
    InvalidRequest,
    InvalidClient,
    InvalidGrant,
    UnauthorizedClient,
    UnsupportedGrantType,
    InvalidScope,
    // specific to the device grant
    AuthorizationPending,
    SlowDown,
    AccessDenied,
    ExpiredToken,
    // RFC 8707 §2
    InvalidTarget,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct SessionInfoResponse<'a> {
    pub id: Cow<'a, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub csrf_token: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Cow<'a, str>>,
    /// format: `OffsetDateTime`
    #[schema(value_type = str)]
    #[serde(with = "time::serde::rfc3339")]
    pub exp: OffsetDateTime,
    /// format: `OffsetDateTime`
    #[schema(value_type = str)]
    #[serde(with = "time::serde::rfc3339")]
    pub timeout: OffsetDateTime,
    pub state: SessionState,
}

/// RFC 7519 `aud` (audience) claim value: a single audience string, or an array of
/// them. Rauthy serializes a single audience as a plain string (so there is no change
/// for existing consumers) and only emits a JSON array when two or more audiences are
/// present (RFC 8707 `resource` indicators, the per-client `default_aud`, or the
/// `solid` audience for Solid-OIDC ephemeral clients). Both forms are valid per the RFC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum Audience<'a> {
    Single(Cow<'a, str>),
    Multiple(Vec<Cow<'a, str>>),
}

impl<'a> Audience<'a> {
    /// A single-valued audience.
    pub fn single(value: impl Into<Cow<'a, str>>) -> Self {
        Self::Single(value.into())
    }

    /// Builds the most specific representation for the given audiences: a `Single` for
    /// exactly one value, otherwise a `Multiple`. The input is expected to be
    /// de-duplicated already by the caller.
    #[must_use]
    pub fn from_values(mut values: Vec<Cow<'a, str>>) -> Self {
        if values.len() == 1 {
            Self::Single(values.swap_remove(0))
        } else {
            Self::Multiple(values)
        }
    }

    /// `true` if there is no audience value at all, or all values are empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Single(s) => s.is_empty(),
            Self::Multiple(v) => v.is_empty() || v.iter().all(|s| s.is_empty()),
        }
    }

    /// `true` if `needle` is one of the contained audiences.
    #[must_use]
    pub fn contains(&self, needle: &str) -> bool {
        match self {
            Self::Single(s) => s == needle,
            Self::Multiple(v) => v.iter().any(|s| s == needle),
        }
    }
}

#[derive(Default, Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct TokenInfo<'a> {
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<&'a str>,
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    pub aud: Option<Audience<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nbf: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exp: Option<i64>,
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    pub cnf: Option<JktClaim<'a>>,
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    pub act: Option<ActClaim<'a>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::Validate;

    /// The consent of a login is validated with the login, for both login requests.
    #[test]
    fn login_requests_validate_the_consent() {
        let consent = |hash: &str, scope: &str| {
            format!(r#"{{"content_hash": "{hash}", "accepted_scopes": ["{scope}"]}}"#)
        };
        let hash = "a".repeat(64);
        for (consent, is_valid) in [
            (consent(&hash, "openid"), true),
            (consent("not-a-hash", "openid"), false),
            (consent(&hash, "open id"), false),
        ] {
            let refresh = format!(
                r#"{{"client_id": "my-client", "redirect_uri": "https://app.example.com/cb",
                "consent": {consent}}}"#
            );
            let req: LoginRefreshRequest = serde_json::from_str(&refresh).unwrap();
            assert_eq!(req.validate().is_ok(), is_valid, "{refresh}");

            let login = format!(
                r#"{{"email": "u@example.com", "pow": "pow", "client_id": "my-client",
                "redirect_uri": "https://app.example.com/cb", "consent": {consent}}}"#
            );
            let req: LoginRequest = serde_json::from_str(&login).unwrap();
            let has_err = req
                .validate()
                .is_err_and(|err| err.errors().contains_key("consent"));
            assert_eq!(has_err, !is_valid, "{login}");
        }
    }

    // Regression test for RFC 8707 `resource` being dropped on the silent re-auth path.
    // The refresh authorize request must deserialize and validate a `resource` just like
    // the full-login `LoginRequest` does, so audience-bound tokens survive later logins.
    #[test]
    fn login_refresh_request_carries_valid_resource() {
        let json = r#"{
            "client_id": "my-client",
            "redirect_uri": "https://app.example.com/callback",
            "resource": "https://mcp.example.com/mcp"
        }"#;

        let req: LoginRefreshRequest =
            serde_json::from_str(json).expect("must deserialize the resource field");
        assert_eq!(req.resource.as_deref(), Some("https://mcp.example.com/mcp"));
        assert!(
            req.validate().is_ok(),
            "a valid absolute-URI resource must pass validation"
        );
    }

    #[test]
    fn login_refresh_request_rejects_invalid_resource() {
        let json = r#"{
            "client_id": "my-client",
            "redirect_uri": "https://app.example.com/callback",
            "resource": "not a valid uri"
        }"#;

        let req: LoginRefreshRequest =
            serde_json::from_str(json).expect("must deserialize even an invalid resource");
        assert!(
            req.validate().is_err(),
            "a resource with disallowed characters must fail validation"
        );
    }

    // RFC 8707 §2: the `resource` MUST be an absolute URI without a fragment. The
    // fragment-excluding `RE_RESOURCE` validator must reject a `#` fragment.
    #[test]
    fn login_refresh_request_rejects_resource_with_fragment() {
        let json = r#"{
            "client_id": "my-client",
            "redirect_uri": "https://app.example.com/callback",
            "resource": "https://mcp.example.com/mcp#frag"
        }"#;

        let req: LoginRefreshRequest =
            serde_json::from_str(json).expect("must deserialize even a fragmented resource");
        assert!(
            req.validate().is_err(),
            "a resource containing a URI fragment must fail validation"
        );
    }

    #[test]
    fn login_refresh_request_validates_code_challenge_method() {
        for valid in [None, Some("S256"), Some("plain")] {
            let method_field = match valid {
                Some(m) => format!(",\n            \"code_challenge_method\": \"{m}\""),
                None => String::new(),
            };
            let json = format!(
                r#"{{
            "client_id": "my-client",
            "redirect_uri": "https://app.example.com/callback"{method_field}
        }}"#
            );
            let req: LoginRefreshRequest = serde_json::from_str(&json).expect("must deserialize");
            assert!(
                req.validate().is_ok(),
                "method {valid:?} should pass validation"
            );
        }

        for invalid in ["S", "256", "la", "MD5", ""] {
            let json = format!(
                r#"{{
            "client_id": "my-client",
            "redirect_uri": "https://app.example.com/callback",
            "code_challenge_method": "{invalid}"
        }}"#
            );
            let req: LoginRefreshRequest = serde_json::from_str(&json).expect("must deserialize");
            assert!(
                req.validate().is_err(),
                "method '{invalid}' must fail validation"
            );
        }
    }
}
