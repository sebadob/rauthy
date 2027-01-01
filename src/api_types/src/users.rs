use crate::cust_validation::{validate_vec_groups, validate_vec_roles};
use crate::oidc::AddressClaim;
use hiqlite::macros::FromRow;
use rauthy_common::constants::PASSWORD_MAX_LEN;
use rauthy_common::language::Language;
use rauthy_common::regex::{
    RE_ALNUM, RE_ALNUM_48, RE_ALNUM_64, RE_APP_ID, RE_ATTR, RE_ATTR_DESC, RE_CITY, RE_CLIENT_ID,
    RE_CLIENT_NAME, RE_DATE_STR, RE_MFA_CODE, RE_PHONE, RE_PREFERRED_USERNAME, RE_RESOURCE,
    RE_RESOURCE_OR_EMPTY, RE_STREET, RE_URI, RE_USER_NAME,
};
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::net::IpAddr;
use std::str::FromStr;
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

#[derive(Serialize, ToSchema)]
pub struct UserPictureConfig {
    pub upload_allowed: bool,
    pub content_len_limit: u32,
}

#[derive(Deserialize, Validate, ToSchema)]
pub struct DeviceRequest {
    /// Validation: `[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+$`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+$"))]
    pub device_id: String,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}`
    #[validate(regex(
        path = "*RE_CLIENT_NAME",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}()._-]{2,128}"
    ))]
    pub name: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
pub struct MfaAwaitRequest {
    /// Validation: `^[a-zA-Z0-9]{48}$`
    #[validate(regex(path = "*RE_MFA_CODE", code = "^[a-zA-Z0-9]{48}$"))]
    pub code: String,
    /// Validation: `^[a-zA-Z0-9]{12}$`
    #[validate(regex(path = "*RE_APP_ID", code = "^[a-zA-Z0-9]{12}$"))]
    pub req_id: String,
}

#[derive(PartialEq, Eq, Deserialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub enum MfaPurpose {
    Login(String),
    Discover,
    MfaModToken,
    PamLogin,
    PasswordNew,
    PasswordReset,
    Test,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct NewUserRequest {
    /// Validation: `email`
    #[validate(email)]
    pub email: String,
    /// Validation: `[user_values.preferred_username] -> regex_rust`
    #[validate(regex(path = "RE_PREFERRED_USERNAME"))]
    pub preferred_username: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub family_name: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub given_name: Option<String>,
    pub language: Language,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_groups"))]
    pub groups: Option<Vec<String>>,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_roles"))]
    pub roles: Vec<String>,
    // TODO max validation for inner i64 is broken in the macro in v0.18.1
    // #[validate(range(min = 1719784800, max = 4070905200))]
    /// Unix timestamp in seconds
    #[validate(range(min = 1_719_784_800))]
    pub user_expires: Option<i64>,
    /// Validation: Valid Timezone in the format of `Europe/Berlin`
    #[validate(length(max = 48))]
    pub tz: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct NewUserRegistrationRequest {
    #[validate(email)]
    pub email: String,
    /// Only read when `[user_registration].danger_reg_acc_init_immediate` is set, it is validated
    /// against the `[passwords]` policy in `User::apply_password_rules`.
    pub password: Option<String>,
    /// Validation: `[user_values.preferred_username] -> regex_rust`
    #[validate(regex(path = "RE_PREFERRED_USERNAME"))]
    pub preferred_username: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub family_name: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub given_name: Option<String>,
    #[validate(nested)]
    pub user_values: Option<UserValuesRequest>,
    /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
    pub pow: String,
    /// Optional client-side PoW solve duration in milliseconds, recorded as a metric only.
    pub pow_solve_dur_ms: Option<i64>,
    /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
    pub redirect_uri: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct PasskeyRequest {
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub name: String,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct PasswordResetRequest {
    /// Validation: `[a-zA-Z0-9]{64}`
    #[validate(regex(path = "*RE_ALNUM_64", code = "[a-zA-Z0-9]{64}"))]
    pub magic_link_id: String,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password: String,
    /// Validation: `[a-zA-Z0-9]{48}`
    #[validate(regex(path = "*RE_ALNUM_48", code = "[a-zA-Z0-9]{48}"))]
    pub mfa_code: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct PreferredUsernameRequest {
    /// Validation: `[user_values.preferred_username] -> regex_rust`
    #[validate(regex(path = "RE_PREFERRED_USERNAME"))]
    pub preferred_username: Option<String>,
    /// Can only be set with an active `rauthy_admin` session
    pub force_overwrite: Option<bool>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct RequestResetRequest {
    /// Validation: `email`
    #[validate(email)]
    pub email: String,
    /// Redirect URI used after a successful reset - validation: `[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]"))]
    pub redirect_uri: Option<String>,
    /// Validation: `[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]+`
    #[validate(regex(path = "*RE_URI", code = "[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]+"))]
    pub pow: String,
    /// Optional client-side PoW solve duration in milliseconds, recorded as a metric only.
    pub pow_solve_dur_ms: Option<i64>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UpdateUserRequest {
    /// Validation: `email`
    #[validate(email)]
    pub email: String,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub given_name: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub family_name: Option<String>,
    pub language: Option<Language>,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password: Option<String>,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_roles"))]
    pub roles: Vec<String>,
    /// Validation: `Vec<^[a-z0-9-_/,:*]{2,64}$>`
    #[validate(custom(function = "validate_vec_groups"))]
    pub groups: Option<Vec<String>>,
    pub enabled: bool,
    pub email_verified: bool,
    // TODO max validation for inner i64 is broken in the macro in v0.18.1
    // #[validate(range(min = 1719784800, max = 4070905200))]
    /// Unix timestamp in seconds
    #[validate(range(min = 1_719_784_800))]
    pub user_expires: Option<i64>,
    #[validate(nested)]
    pub user_values: Option<UserValuesRequest>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UpdateUserSelfRequest {
    /// Validation: `email`
    #[validate(email)]
    pub email: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub given_name: Option<String>,
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub family_name: Option<String>,
    pub language: Option<Language>,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password_current: Option<String>,
    pub mfa_code: Option<String>,
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password_new: Option<String>,
    #[validate(nested)]
    pub user_values: Option<UserValuesRequest>,
}

#[derive(Debug, Default, PartialEq, Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UserValuesRequest {
    /// Validation: `[0-9]{4}-[0-9]{2}-[0-9]{2}`
    #[validate(regex(path = "*RE_DATE_STR", code = "[0-9]{4}-[0-9]{2}-[0-9]{2}"))]
    pub birthdate: Option<String>,
    /// Validation: `+[0-9]{0,32}`
    #[validate(regex(path = "*RE_PHONE", code = "+[0-9]{0,32}"))]
    pub phone: Option<String>,
    /// Validation: `[a-zA-Z0-9À-ÿ-.\s]{0,48}`
    #[validate(regex(path = "*RE_STREET", code = "[a-zA-Z0-9À-ÿ-.\\s]{0,48}"))]
    pub street: Option<String>,
    /// Validation: `[a-zA-Z0-9]`, max length 24
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"), length(max = 24))]
    pub zip: Option<String>,
    /// Validation: `[a-zA-Z0-9À-ÿ-\s]{0,48}`
    #[validate(regex(path = "*RE_CITY", code = "[a-zA-Z0-9À-ÿ-\\s]{0,48}"))]
    pub city: Option<String>,
    /// Validation: `[a-zA-Z0-9À-ÿ-\s]{0,48}`
    #[validate(regex(path = "*RE_CITY", code = "[a-zA-Z0-9À-ÿ-\\s]{0,48}"))]
    pub country: Option<String>,
    /// Validation: Valid Timezone in the format of `Europe/Berlin`
    #[validate(length(max = 48))]
    pub tz: Option<String>,
}

// serde's variant name would be `Email`, which is not the DB column form, nor `as_str`, nor
// what the frontend declares.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UserAttrConfigTyp {
    Email,
}

impl FromStr for UserAttrConfigTyp {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = match s {
            "email" => Self::Email,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "invalid value for UserAttrConfigTyp",
                ));
            }
        };
        Ok(slf)
    }
}

impl UserAttrConfigTyp {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            UserAttrConfigTyp::Email => "email",
        }
    }
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UserAttrConfigRequest {
    /// Validation: `^[a-zA-Z0-9-_/]{2,32}$`
    #[validate(regex(path = "*RE_ATTR", code = "^[a-z0-9-_/]{2,32}$"))]
    pub name: String,
    /// Validation: `^[a-zA-Z0-9-_/]{0,128}$`
    #[validate(regex(path = "*RE_ATTR_DESC", code = "[a-zA-Z0-9À-ÿ-\\s]{2,128}"))]
    pub desc: Option<String>,
    pub default_value: Option<serde_json::Value>,
    /// Currently ignored - will be implemented in a future version
    pub typ: Option<UserAttrConfigTyp>,
    pub user_editable: Option<bool>,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UserAttrValueRequest {
    /// Validation: `^[a-zA-Z0-9-_/]{2,32}$`
    #[validate(regex(path = "*RE_ATTR", code = "^[a-z0-9-_/]{2,32}$"))]
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct UserAttrValuesUpdateRequest {
    #[validate(nested)]
    pub values: Vec<UserAttrValueRequest>,
}

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct UserConsentDeleteParams {
    /// Validation: `^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,256}$`
    #[validate(regex(
        path = "*RE_CLIENT_ID",
        code = "^[a-zA-Z0-9,.:/_\\-&?=~#!$'()*+%]{2,256}$"
    ))]
    pub client_id: String,
    /// Left out for a consent without a resource. An empty value is rejected, unlike the
    /// `resource` filter of `GET /users/{id}/consents`, where an empty value selects the
    /// consents without a resource.
    ///
    /// Validation: `^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{1,1024}$`
    #[validate(
        length(max = 1024, code = "^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{1,1024}$"),
        regex(
            path = "*RE_RESOURCE",
            code = "^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{1,1024}$"
        )
    )]
    pub resource: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct UserConsentsParams {
    /// Left out for all consents. Only return consents for this resource, or with an empty
    /// value only the consents without a resource. `DELETE /users/{id}/consents` differs: there,
    /// a consent without a resource is selected by leaving `resource` out, and an empty value is
    /// rejected.
    ///
    /// Validation: `^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{0,1024}$`
    #[validate(regex(
        path = "*RE_RESOURCE_OR_EMPTY",
        code = "^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{0,1024}$"
    ))]
    pub resource: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
pub struct UserRevokeParams {
    /// Validation: IpAddr
    #[schema(value_type = str)]
    pub ip: IpAddr,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct MfaModTokenRequest {
    /// Validation: Applies password policy - max 1024 characters
    #[validate(length(max = PASSWORD_MAX_LEN))]
    pub password: Option<String>,
    #[validate(length(min = 48, max = 48))]
    pub mfa_code: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct WebauthnAuthStartRequest {
    pub purpose: MfaPurpose,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct WebauthnAuthFinishRequest {
    /// Validation: `[a-zA-Z0-9]{48}`
    #[validate(regex(path = "*RE_ALNUM_48", code = "[a-zA-Z0-9]{48}"))]
    pub code: String,
    /// Note: `ToSchema` does currently not exist for `webauthn_rs::prelude::PublicKeyCredential`
    #[schema(value_type = str)]
    pub data: webauthn_rs::prelude::PublicKeyCredential,
}

#[derive(Deserialize, Validate, ToSchema)]
pub struct WebauthnDeleteRequest {
    #[validate(length(min = 32, max = 32))]
    pub mfa_mod_token_id: Option<String>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct WebauthnRegStartRequest {
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub passkey_name: String,
    /// Validation: `[a-zA-Z0-9]{64}`
    #[validate(regex(path = "*RE_ALNUM_64", code = "[a-zA-Z0-9]{64}"))]
    pub magic_link_id: Option<String>,
    #[validate(length(min = 32, max = 32))]
    pub mfa_mod_token_id: Option<String>,
    pub allow_rk: Option<bool>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct WebauthnRegFinishRequest {
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub passkey_name: String,
    /// Note: `ToSchema` does currently not exist for `webauthn_rs::prelude::PublicKeyCredential`
    #[schema(value_type = str)]
    pub data: webauthn_rs::prelude::RegisterPublicKeyCredential,
    /// Validation: `[a-zA-Z0-9]{64}`
    #[validate(regex(path = "*RE_ALNUM_64", code = "[a-zA-Z0-9]{64}"))]
    pub magic_link_id: Option<String>,
    /// A hint from the UI if `allow_rk` was set during the start of the ceremony. This helps
    /// improve compatibility with authenticators that do not send any additional information
    /// whether they created a resident key.
    pub allow_rk_hint: Option<bool>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct WebIdRequest {
    pub custom_triples: Option<String>,
    pub expose_email: bool,
}

#[derive(Serialize, ToSchema)]
pub struct DeviceResponse {
    pub id: String,
    pub client_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Unix timestamp in seconds
    pub created: i64,
    /// Unix timestamp in seconds
    pub access_exp: i64,
    /// Unix timestamp in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_exp: Option<i64>,
    pub peer_ip: String,
    pub name: String,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct MfaModTokenResponse {
    pub id: String,
    pub user_id: String,
    pub exp: i64,
    pub ip: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "lowercase")]
pub enum OtpKind {
    #[default]
    Email,
    Phone,
    Time,
}

impl OtpKind {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            OtpKind::Email => "email",
            OtpKind::Phone => "phone",
            OtpKind::Time => "time",
        }
    }
}

impl Display for OtpKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for OtpKind {
    type Err = ErrorResponse;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "email" => Ok(Self::Email),
            "phone" => Ok(Self::Phone),
            "time" => Ok(Self::Time),
            _ => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot parse OtpKind",
            )),
        }
    }
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct OtpGetResponse {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub last_used: i64,
    pub kind: OtpKind,
    pub is_active: bool,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct OtpCreateResponse {
    #[serde(flatten)]
    pub otp: OtpGetResponse,
    /// Only exists for the kind `time`, and only in this response. It cannot be requested again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totp: Option<TotpSetupResponse>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct TotpSetupResponse {
    /// base32 encoded without padding, for manual input
    pub secret: String,
    /// `otpauth://` URI
    pub uri: String,
    /// The `uri` as QR code
    pub qr_code_svg: String,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpCreateRequest {
    /// Validation: `[\p{L}\p{M}\p{N}\p{Zs}'.-]{1,32}`
    #[validate(regex(path = "*RE_USER_NAME", code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.-]{1,32}"))]
    pub otp_name: Option<String>,
    pub otp_kind: OtpKind,
    #[validate(length(min = 32, max = 32))]
    pub mfa_mod_token_id: String,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpActivateRequest {
    pub otp_id: String,
    pub otp_code: String,
    #[validate(length(min = 32, max = 32))]
    pub mfa_mod_token_id: String,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpDeleteRequest {
    pub otp_id: String,
    #[validate(length(min = 32, max = 32))]
    pub mfa_mod_token_id: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ActiveOtp {
    pub otp_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub otp_name: Option<String>,
    pub otp_kind: OtpKind,
}

#[derive(Serialize, ToSchema)]
pub struct OtpLoginResponse {
    pub code: String,
    pub active_otps: Vec<ActiveOtp>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpAuthStartRequest {
    pub otp_id: String,
    pub purpose: MfaPurpose,
}

#[derive(Serialize, ToSchema)]
pub struct OtpAuthStartResponse {
    pub code: String,
    pub exp: i64,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpAuthResendRequest {
    #[validate(regex(path = "*RE_ALNUM_48", code = "[a-zA-Z0-9]{48}"))]
    pub code: String,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct OtpAuthFinishRequest {
    #[validate(regex(path = "*RE_ALNUM_48", code = "[a-zA-Z0-9]{48}"))]
    pub code: String,
    pub otp_code: String,
}

#[derive(Serialize, ToSchema)]
pub struct OtpLoginFinishResponse {
    pub loc: String,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct PasskeyResponse {
    pub name: String,
    /// Unix timestamp in seconds
    pub registered: i64,
    /// Unix timestamp in seconds
    pub last_used: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resident_key: Option<bool>,
    /// The AAGUID of the authenticator, if it was present in the attestation data.
    /// Formatted as a UUID-style string (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aaguid: Option<String>,
    /// Will be set for an attested device.
    pub description: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct ResidentKeyToken {
    pub resident_key_token: String,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserAttrConfigValueResponse {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typ: Option<UserAttrConfigTyp>,
    pub user_editable: bool,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserAttrConfigResponse {
    pub values: Vec<UserAttrConfigValueResponse>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserAttrValueResponse {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserAttrValuesResponse {
    pub values: Vec<UserAttrValueResponse>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserConsentDeleteResponse {
    /// `false` if there was no consent to delete
    pub consent_deleted: bool,
    pub refresh_tokens_deleted: usize,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserConsentsDeleteResponse {
    pub consents_deleted: usize,
    /// From all clients of the deleted consents together
    pub refresh_tokens_deleted: usize,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserConsentResponse {
    pub client_id: String,
    /// `None` if the client does not exist (anymore), is ephemeral, or has no name
    pub client_name: Option<String>,
    /// `None` for a consent without a resource
    pub resource: Option<String>,
    pub scopes: Vec<String>,
    /// Unix timestamp in seconds
    pub created: i64,
    /// Unix timestamp in seconds
    pub updated: i64,
    /// The user agent of the last consent
    pub user_agent: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserEditableAttrResponse {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub typ: Option<UserAttrConfigTyp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserEditableAttrsResponse {
    pub values: Vec<UserEditableAttrResponse>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct Userinfo {
    pub id: String,
    pub sub: String,
    pub name: String,
    pub roles: Vec<String>,
    pub mfa_enabled: bool,

    // scope: address
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<AddressClaim>,

    // scope: email
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_verified: Option<bool>,

    // scope: groups
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,

    // scope: profile
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub birthdate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoneinfo: Option<String>,

    // scope: phone
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_number_verified: Option<bool>,

    // scope: webid
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webid: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
#[serde(rename_all = "snake_case")]
pub enum UserAccountTypeResponse {
    New,
    Password,
    Passkey,
    Federated,
    FederatedPasskey,
    FederatedPassword,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserResponse {
    pub id: String,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family_name: Option<String>,
    pub language: Language,
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub groups: Option<Vec<String>>,
    pub enabled: bool,
    pub email_verified: bool,
    /// Unix timestamp in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_expires: Option<i64>,
    /// Unix timestamp in seconds
    pub created_at: i64,
    /// Unix timestamp in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_login: Option<i64>,
    /// Unix timestamp in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failed_login: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_login_attempts: Option<i64>,
    /// Unix timestamp in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_expires: Option<i64>,
    pub account_type: UserAccountTypeResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webauthn_user_id: Option<String>, /* TODO get rid of the webauthn user id ? Not needed
                                           * at all? */
    pub user_values: UserValuesResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_provider_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub federation_uid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture_id: Option<String>,
}

#[derive(Serialize, Deserialize, FromRow, FromPgRow, ToSchema)]
pub struct UserResponseSimple {
    pub id: String,
    pub email: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
    pub created_at: i64,
    pub last_login: Option<i64>,
    pub picture_id: Option<String>,
}

#[derive(Default, Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct UserValuesResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub birthdate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preferred_username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct WebId {
    pub user_id: String,
    pub expose_email: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_triples: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct WebIdResponse {
    pub webid: WebId,
    pub issuer: String,
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub given_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family_name: Option<String>,
    pub language: Language,
}

#[derive(Serialize, ToSchema)]
pub struct WebauthnAuthStartResponse {
    pub code: String,
    #[schema(value_type = str)]
    pub rcr: webauthn_rs::prelude::RequestChallengeResponse,
    pub exp: u64,
}

#[derive(Serialize, ToSchema)]
pub struct WebauthnLoginFinishResponse {
    pub loc: String,
}

#[derive(Serialize, ToSchema)]
pub struct WebauthnLoginResponse {
    pub code: String,
    pub exp: u64,
}

/// One entry of the list a login that needs MFA responds with, one per method the user may
/// complete the login with. All entries carry the same `code`. Untagged: each entry serializes
/// exactly like the inner response, and an `OtpLoginResponse` is the one with `active_otps`.
#[derive(Serialize, ToSchema)]
#[serde(untagged)]
pub enum LoginResponse {
    Webauthn(WebauthnLoginResponse),
    Otp(OtpLoginResponse),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attr_config_typ_wire_form_is_lowercase() {
        use utoipa::PartialSchema;

        // The stored column, `as_str`, `FromStr`, and the frontend type all use "email", so the
        // JSON form must be that too, not serde's variant name.
        assert_eq!(
            serde_json::json!("email"),
            serde_json::to_value(UserAttrConfigTyp::Email).unwrap()
        );
        assert_eq!("email", UserAttrConfigTyp::Email.as_str());
        assert!(
            serde_json::from_str::<UserAttrConfigTyp>("\"email\"").is_ok(),
            "the lowercase form must deserialize"
        );
        assert!(
            "email".parse::<UserAttrConfigTyp>().is_ok(),
            "FromStr is the DB column form"
        );

        let req = r#"{"name":"attr-1","desc":null,"default_value":null,"typ":"email","user_editable":null}"#;
        assert!(
            serde_json::from_str::<UserAttrConfigRequest>(req).is_ok(),
            "a request with the lowercase typ must deserialize"
        );

        let schema = serde_json::to_value(UserAttrConfigTyp::schema()).unwrap();
        assert_eq!(serde_json::json!(["email"]), schema["enum"], "{schema}");
    }

    #[test]
    fn consent_delete_params_resource() {
        let params = |resource: Option<String>| UserConsentDeleteParams {
            client_id: "client".to_string(),
            resource,
        };
        assert!(params(None).validate().is_ok());
        assert!(
            params(Some("https://api.example.com".to_string()))
                .validate()
                .is_ok()
        );
        assert!(params(Some(String::new())).validate().is_err());
        assert!(
            params(Some("https://api.example.com#frag".to_string()))
                .validate()
                .is_err()
        );
        let prefix = "https://api.example.com/";
        let max = format!("{prefix}{}", "a".repeat(1024 - prefix.len()));
        assert_eq!(max.len(), 1024);
        assert!(params(Some(max.clone())).validate().is_ok());
        // an over-long value reports the documented pattern, like an invalid character
        let err = params(Some(format!("{max}a"))).validate().unwrap_err();
        let codes = err
            .field_errors()
            .get("resource")
            .unwrap()
            .iter()
            .map(|e| e.code.to_string())
            .collect::<Vec<_>>();
        assert_eq!(codes, ["^[a-zA-Z0-9,.:/_-&?=~!$'()*+%@]{1,1024}$"]);
        assert!(params(Some(" ".to_string())).validate().is_err());
        assert!(
            params(Some("https://api.example.com/ä".to_string()))
                .validate()
                .is_err()
        );
    }

    #[test]
    fn consents_params_resource() {
        let params = |resource: Option<String>| UserConsentsParams { resource };
        assert!(params(None).validate().is_ok());
        // an empty filter selects the consents without a resource
        assert!(params(Some(String::new())).validate().is_ok());
        assert!(
            params(Some("https://api.example.com/v1?x=1".to_string()))
                .validate()
                .is_ok()
        );
        assert!(
            params(Some("https://api.example.com#frag".to_string()))
                .validate()
                .is_err()
        );
        assert!(params(Some(" ".to_string())).validate().is_err());
        let prefix = "https://api.example.com/";
        let max = format!("{prefix}{}", "a".repeat(1024 - prefix.len()));
        assert_eq!(max.len(), 1024);
        assert!(params(Some(max.clone())).validate().is_ok());
        assert!(params(Some(format!("{max}a"))).validate().is_err());
        assert!(
            params(Some("https://api.example.com/ä".to_string()))
                .validate()
                .is_err()
        );
    }

    #[test]
    fn password_max_length_is_the_hard_request_limit() {
        let upd = |len: usize| UpdateUserSelfRequest {
            email: None,
            given_name: None,
            family_name: None,
            language: None,
            password_current: Some("a".repeat(len)),
            mfa_code: None,
            password_new: Some("a".repeat(len)),
            user_values: None,
        };
        assert!(
            upd(256).validate().is_ok(),
            "passwords from imports with more than the old 256 chars limit are accepted"
        );
        assert!(upd(PASSWORD_MAX_LEN as usize).validate().is_ok());
        assert!(upd(PASSWORD_MAX_LEN as usize + 1).validate().is_err());
    }

    /// Each entry of the MFA login list serializes exactly like the response it wraps.
    #[test]
    fn login_response_serializes_untagged() {
        let reqs = vec![
            LoginResponse::Webauthn(WebauthnLoginResponse {
                code: "c0de".to_string(),
                exp: 60,
            }),
            LoginResponse::Otp(OtpLoginResponse {
                code: "c0de".to_string(),
                active_otps: vec![ActiveOtp {
                    otp_id: "otp1".to_string(),
                    otp_name: None,
                    otp_kind: OtpKind::Time,
                }],
            }),
        ];
        let json = serde_json::to_value(&reqs).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                { "code": "c0de", "exp": 60 },
                {
                    "code": "c0de",
                    "active_otps": [{ "otp_id": "otp1", "otp_kind": "time" }],
                },
            ])
        );
    }
}
