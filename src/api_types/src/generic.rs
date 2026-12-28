use crate::sessions::SessionState;
use rauthy_common::constants::PASSWORD_MAX_LEN_I32;
use rauthy_common::language::Language;
use rauthy_common::regex::{RE_ALNUM, RE_SEARCH};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use validator::Validate;

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct EncKeyMigrateRequest {
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub key_id: String,
}

#[derive(PartialEq, Eq, Deserialize)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct I18nRequest {
    pub content: I18nContent,
}

#[derive(PartialEq, Eq, Deserialize)]
#[cfg_attr(debug_assertions, derive(Serialize))]
#[serde(rename_all = "camelCase")]
pub enum I18nContent {
    Account,
    Authorize,
    Device,
    EmailChangeConfirm,
    Error,
    Index,
    Logout,
    PasswordReset,
    Register,
}

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct LogoParams {
    pub updated: Option<i64>,
    /// The theme the logo is made for. A `GET` falls back to the `light` logo.
    #[serde(default)]
    pub theme: LogoTheme,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogoTheme {
    /// Also the only logo for all themes, if no `dark` one exists
    #[default]
    Light,
    Dark,
}

impl LogoTheme {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

impl From<String> for LogoTheme {
    fn from(value: String) -> Self {
        match value.as_str() {
            "dark" => Self::Dark,
            _ => Self::Light,
        }
    }
}

#[derive(Deserialize, Validate, ToSchema, IntoParams)]
pub struct PaginationParams {
    #[validate(range(min = 1))]
    pub page_size: Option<u16>,
    pub offset: Option<u16>,
    pub backwards: Option<bool>,
    /// Validation: `[a-zA-Z0-9]`
    #[validate(regex(path = "*RE_ALNUM", code = "[a-zA-Z0-9]"))]
    pub continuation_token: Option<String>,
    /// Ignored for anything else than `/sessions`. Defaults to `SessionState::Auth`.
    pub session_state: Option<SessionState>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct PasswordHashTimesRequest {
    #[validate(range(min = 500))]
    pub target_time: u32,
    #[validate(range(min = 32768))]
    pub m_cost: Option<u32>,
    #[validate(range(min = 2))]
    pub p_cost: Option<u32>,
}

#[derive(Deserialize, Validate, ToSchema)]
#[cfg_attr(debug_assertions, derive(Serialize))]
pub struct PasswordPolicyRequest {
    /// Validation: `8 <= length_min <= 1024`
    #[validate(range(min = 8, max = PASSWORD_MAX_LEN_I32))]
    pub length_min: i32,
    /// Validation: `8 <= length_max <= 1024`
    #[validate(range(min = 8, max = PASSWORD_MAX_LEN_I32))]
    pub length_max: i32,
    /// Validation: `1 <= include_lower_case <= 32`
    #[validate(range(min = 1, max = 32))]
    pub include_lower_case: Option<i32>,
    /// Validation: `1 <= include_upper_case <= 32`
    #[validate(range(min = 1, max = 32))]
    pub include_upper_case: Option<i32>,
    /// Validation: `1 <= include_digits <= 32`
    #[validate(range(min = 1, max = 32))]
    pub include_digits: Option<i32>,
    /// Validation: `1 <= include_special <= 32`
    #[validate(range(min = 1, max = 32))]
    pub include_special: Option<i32>,
    /// Validation: `1 <= valid_days <= 3650`
    #[validate(range(min = 1, max = 3650))]
    pub valid_days: Option<i32>,
    /// Validation: `1 <= not_recently_used <= 10`
    #[validate(range(min = 1, max = 10))]
    pub not_recently_used: Option<i32>,
}

#[derive(Deserialize, Validate, ToSchema)]
pub struct SearchParams {
    /// Data type
    pub ty: SearchParamsType,
    /// Index
    pub idx: SearchParamsIdx,
    /// The actual search query - validation: `[,:/_&?=~#!$()*+@\p{L}\p{M}\p{N}\p{Zs}'.-]+`, which
    /// is the `given_name` / `family_name` characters plus everything of an email, id, username,
    /// session id, or IP
    #[validate(regex(
        path = "*RE_SEARCH",
        code = "[\\p{L}\\p{M}\\p{N}\\p{Zs}'.\\-,:/_&?=~#!$()*+@]+"
    ))]
    pub q: String,
    pub limit: Option<u16>,
}

#[derive(PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchParamsIdx {
    // user params
    Id,
    Email,
    Name,
    Username,
    // session params
    UserId,
    SessionId,
    Ip,
}

#[derive(PartialEq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchParamsType {
    User,
    Session,
}

#[derive(Serialize, ToSchema)]
pub struct AppVersionResponse {
    pub current: String,
    pub last_check: Option<i64>,
    pub latest: Option<String>,
    pub latest_url: Option<String>,
    pub update_available: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Argon2ParamsResponse {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct EncKeysResponse<'a> {
    pub active: &'a str,
    pub keys: Vec<&'a str>,
}

#[derive(Default, Serialize, ToSchema)]
pub struct HealthResponse {
    pub db_healthy: bool,
    pub cache_healthy: bool,
}

#[derive(Serialize, ToSchema)]
pub struct I18nConfigResponse {
    pub common: Vec<Language>,
    pub admin: Vec<Language>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct KeepAliveResponse {
    /// The session's next idle timeout deadline.
    /// format: `OffsetDateTime`
    #[schema(value_type = str)]
    #[serde(with = "time::serde::rfc3339")]
    pub timeout: OffsetDateTime,
}

#[derive(Serialize, ToSchema)]
pub struct LoginTimeResponse {
    pub argon2_params: Argon2ParamsResponse,
    pub login_time: i64,
    pub num_cpus: usize,
}

#[derive(Debug, Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct PasswordPolicyResponse {
    pub length_min: i32,
    pub length_max: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_lower_case: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_upper_case: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_digits: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_special: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_days: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_recently_used: Option<i32>,
}

#[derive(Serialize, ToSchema)]
#[cfg_attr(debug_assertions, derive(Deserialize))]
pub struct InstanceLabelResponse<'a> {
    pub label: Option<&'a str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_policy_max_length_matches_the_hard_limit() {
        let policy = |length_max: i32| PasswordPolicyRequest {
            length_min: 8,
            length_max,
            include_lower_case: None,
            include_upper_case: None,
            include_digits: None,
            include_special: None,
            valid_days: None,
            not_recently_used: None,
        };
        assert!(
            policy(128).validate().is_ok(),
            "the seeded default policy stays valid"
        );
        assert!(
            policy(PASSWORD_MAX_LEN_I32).validate().is_ok(),
            "the policy can be raised up to the request limit"
        );
        assert!(
            policy(PASSWORD_MAX_LEN_I32 + 1).validate().is_err(),
            "anything above the request limit is rejected"
        );
    }
}
