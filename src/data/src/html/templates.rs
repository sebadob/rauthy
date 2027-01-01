use crate::entity::consent_sources::LoginConsentContent;
use crate::entity::password::PasswordPolicy;
use crate::rauthy_config::RauthyConfig;
use actix_web::http::StatusCode;
use actix_web::http::header::VARY;
use actix_web::{HttpResponse, HttpResponseBuilder};
use askama::Template;
use rauthy_api_types::generic::PasswordPolicyResponse;
use rauthy_common::constants::{HEADER_HTML, VARY_LOCALE};
use rauthy_common::language::Language;
use rauthy_error::ErrorResponse;
use rauthy_i18n::{I18nAdmin, I18nCommon};
use serde::Serialize;
use std::borrow::Cow;
use std::fmt::{Debug, Display, Formatter};

#[derive(Debug, Clone)]
pub enum FrontendAction {
    Refresh,
    /// The session is still valid, but the user has to give consent before the refresh.
    RefreshConsent,
    MfaLogin(String),
    None,
}

impl Display for FrontendAction {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            FrontendAction::Refresh => write!(f, "Refresh"),
            FrontendAction::RefreshConsent => write!(f, "RefreshConsent"),
            FrontendAction::MfaLogin(s) => write!(f, "MfaLogin {s}"),
            FrontendAction::None => write!(f, "None"),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct TplClientData {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct TplRegAccInitImmediate {
    pub enabled: bool,
    /// Only set when `enabled` is set — the `[passwords]` policy the registration form validates
    /// its password fields against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password_policy: Option<PasswordPolicyResponse>,
}

#[derive(Debug, Serialize)]
pub struct TplPasswordReset {
    pub csrf_token: String,
    pub magic_link_id: String,
    pub needs_mfa: bool,
    pub password_policy: PasswordPolicyResponse,
    /// Seconds until the reset page redirects after a successful reset, `0` disables it.
    pub redirect_timeout: u16,
    pub user_id: String,
}

// If you add new values to this template, make sure to also create a
// matching constant in the UI and make proper use of it:
// -> frontend/src/utils/constants.ts -> TPL_* values
#[derive(Debug)]
pub enum HtmlTemplate {
    AdminButtonHide(bool),
    AtprotoId(String),
    /// Auth providers as pre-built, cached JSON value
    AuthProviders(String),
    ClientName(String),
    ClientUrl(String),
    ClientFaviconUpdated(Option<i64>),
    ClientLogoUpdated(Option<i64>),
    ClientLogoUpdatedDark(Option<i64>),
    ConsentContent(LoginConsentContent),
    CsrfToken(String),
    DashboardEnabled(bool),
    EmailOld(String),
    EmailNew(String),
    ErrorDetails(Cow<'static, str>),
    ErrorText(Cow<'static, str>),
    DeviceUserCodeLength(u8),
    IsOtpEmailEnabled(bool),
    IsOtpTimeEnabled(bool),
    IsRegOpen(bool),
    LoginAction(FrontendAction),
    OtpLength(u8),
    PasskeyRegType,
    PasswordReset(TplPasswordReset),
    RegAccInitImmediate(TplRegAccInitImmediate),
    PasswordResetLinkAlways(bool),
    RestrictedEmailDomain(Vec<String>),
    StatusCode(StatusCode),
    UserValues,
}

impl HtmlTemplate {
    /// Returns the `id` that will be used for the HTML `<template>` element.
    #[must_use]
    pub fn id(&self) -> &'static str {
        match self {
            Self::AdminButtonHide(_) => "tpl_admin_btn_hide",
            Self::AtprotoId(_) => "tpl_atproto_id",
            Self::AuthProviders(_) => "tpl_auth_providers",
            Self::ClientName(_) => "tpl_client_name",
            Self::ClientUrl(_) => "tpl_client_url",
            Self::ClientFaviconUpdated(_) => "tpl_client_favicon_updated",
            Self::ClientLogoUpdated(_) => "tpl_client_logo_updated",
            Self::ClientLogoUpdatedDark(_) => "tpl_client_logo_updated_dark",
            Self::ConsentContent(_) => "tpl_consent_content",
            Self::CsrfToken(_) => "tpl_csrf_token",
            Self::DashboardEnabled(_) => "tpl_dashboard_enabled",
            Self::EmailOld(_) => "tpl_email_old",
            Self::EmailNew(_) => "tpl_email_new",
            Self::ErrorDetails(_) => "tpl_error_details",
            Self::ErrorText(_) => "tpl_error_text",
            Self::DeviceUserCodeLength(_) => "tpl_device_user_code_length",
            Self::IsOtpEmailEnabled(_) => "tpl_is_otp_email_enabled",
            Self::IsOtpTimeEnabled(_) => "tpl_is_otp_time_enabled",
            Self::IsRegOpen(_) => "tpl_is_reg_open",
            Self::LoginAction(_) => "tpl_login_action",
            Self::OtpLength(_) => "tpl_otp_length",
            Self::PasskeyRegType => "tpl_passkey_reg_type",
            Self::PasswordReset(_) => "tpl_password_reset",
            Self::RegAccInitImmediate(_) => "tpl_reg_acc_init_immediate",
            Self::PasswordResetLinkAlways(_) => "tpl_password_reset_link_always",
            Self::RestrictedEmailDomain(_) => "tpl_restricted_email_domain",
            Self::StatusCode(_) => "tpl_status_code",
            Self::UserValues => "tpl_user_values_config",
        }
    }

    // TODO find a way to borrow values dynamically, no matter the type
    //  -> does askama accept generic traits like `Display`?
    #[must_use]
    pub fn inner(&self) -> String {
        match self {
            Self::AdminButtonHide(i)
            | Self::DashboardEnabled(i)
            | Self::IsOtpEmailEnabled(i)
            | Self::IsOtpTimeEnabled(i)
            | Self::IsRegOpen(i)
            | Self::PasswordResetLinkAlways(i) => i.to_string(),
            Self::AtprotoId(i)
            | Self::AuthProviders(i)
            | Self::ClientName(i)
            | Self::ClientUrl(i)
            | Self::CsrfToken(i)
            | Self::EmailOld(i)
            | Self::EmailNew(i) => i.clone(),
            Self::ClientFaviconUpdated(i) => i.map_or_default(|i| i.to_string()),
            Self::ClientLogoUpdated(i) | Self::ClientLogoUpdatedDark(i) => {
                i.map_or_default(|i| i.to_string())
            }
            Self::ConsentContent(i) => i.to_json_escaped(),
            Self::ErrorDetails(i) | Self::ErrorText(i) => i.to_string(),
            Self::DeviceUserCodeLength(i) | Self::OtpLength(i) => i.to_string(),
            Self::LoginAction(i) => i.to_string(),
            Self::PasskeyRegType => RauthyConfig::get().vars.webauthn.passkey_reg_type_str(),
            Self::PasswordReset(i) => serde_json::to_string(i).unwrap(),
            Self::RegAccInitImmediate(i) => serde_json::to_string(i).unwrap(),
            Self::RestrictedEmailDomain(i) => serde_json::to_string(i).unwrap(),
            Self::StatusCode(i) => i.to_string(),
            Self::UserValues => {
                serde_json::to_string(&RauthyConfig::get().vars.user_values).unwrap()
            }
        }
    }

    /// The configured restricted E-Mail domains, sorted for a deterministic order in the UI.
    pub(crate) fn restricted_email_domains() -> Vec<String> {
        let mut domains: Vec<String> = RauthyConfig::get()
            .vars
            .user_registration
            .domain_restriction
            .iter()
            .cloned()
            .collect();
        domains.sort_unstable();
        domains
    }

    /// The registration page renders password fields only with
    /// `user_registration.danger_reg_acc_init_immediate`, and then it needs the `[passwords]`
    /// policy, because the policy endpoint requires an authenticated session.
    pub async fn reg_acc_init_immediate() -> Result<Self, ErrorResponse> {
        let enabled = RauthyConfig::get()
            .vars
            .user_registration
            .danger_reg_acc_init_immediate;

        let password_policy = if enabled {
            let policy = PasswordPolicy::find().await?;
            Some(PasswordPolicyResponse::from(policy))
        } else {
            None
        };

        Ok(Self::RegAccInitImmediate(TplRegAccInitImmediate {
            enabled,
            password_policy,
        }))
    }
}

/// The bare language code used in `/auth/v1/i18n/...` URLs. The frontend requests translations
/// with its canonical codes (`zh`, never `zhhans`), and taking the first two characters of
/// `html_lang()` yields exactly those codes for every language.
fn i18n_code(lang: Language) -> &'static str {
    &lang.html_lang()[..2]
}

/// Builds the complete admin preload tag for inline insertion via Askama's `safe` filter. This is
/// deliberate raw markup. Every interpolated value is internally controlled, the bare language code
/// and the content hash of the bundle the endpoint serves for it.
fn i18n_admin_preload(lang: Language) -> String {
    let code = i18n_code(lang);
    // Polish has no admin translation, the bundle falls back to English like the endpoint does.
    let hash = I18nAdmin::from(&lang).content_hash();
    // Eight characters are enough entropy to turn every translation update into a new URL. The
    // endpoint ignores the query, it exists purely to cache-bust browsers.
    let hash8 = &hash[..8];
    format!(
        r#"<link rel="preload" as="fetch" type="application/json" href="/auth/v1/i18n/admin/{code}?h={hash8}" />"#
    )
}

/// The cache-busting hash prefix of the common bundle preload URL for [`lang`]. The endpoint
/// ignores the query parameter, it exists purely to make every translation update a new URL.
fn i18n_common_hash(lang: Language) -> String {
    I18nCommon::from(&lang).content_hash()[..8].to_owned()
}

#[derive(Default, Template)]
#[template(path = "html/index.html")]
pub struct IndexHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl IndexHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let vars = &RauthyConfig::get().vars;
        let templates = vec![
            HtmlTemplate::AdminButtonHide(vars.access.admin_button_hide),
            HtmlTemplate::DashboardEnabled(!vars.clients_dashboard.disable),
            HtmlTemplate::IsRegOpen(vars.user_registration.enable),
        ];

        let res = IndexHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &templates,
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/dashboard.html")]
pub struct DashboardHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl DashboardHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = DashboardHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/account.html")]
pub struct AccountHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AccountHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64, templates: &[HtmlTemplate]) -> String {
        let res = AccountHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates,
        };
        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin.html")]
pub struct AdminHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/device.html")]
pub struct DeviceHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl DeviceHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = DeviceHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[HtmlTemplate::DeviceUserCodeLength(
                RauthyConfig::get().vars.device_grant.user_code_length as u8,
            )],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/fedcm.html")]
pub struct FedCMHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl FedCMHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = FedCMHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Debug, Default, Template)]
#[template(path = "html/error.html")]
pub struct ErrorHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl ErrorHtml<'_> {
    pub fn build<C>(
        lang: &Language,
        theme_ts: i64,
        status_code: StatusCode,
        details_text: C,
    ) -> String
    where
        C: Into<Cow<'static, str>>,
    {
        let res = ErrorHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::StatusCode(status_code),
                HtmlTemplate::ErrorText(details_text.into()),
            ],
        };

        res.render().unwrap()
    }

    #[must_use]
    pub fn response(body: String, status_code: StatusCode) -> HttpResponse {
        HttpResponseBuilder::new(status_code)
            .insert_header(HEADER_HTML)
            .insert_header((VARY, VARY_LOCALE))
            .body(body)
    }
}

// The error template is defined 3 more times.
// This may look a bit ugly here in the code, but is actually better for the efficiency and
// performance down the road. The same error template is being pre-compiled 4 times with just
// slightly different resource links. This makes it possible to just server the correct error
// page in every location without the need to dynamically modify the path for each render.

#[derive(Debug, Default, Template)]
#[template(path = "html/error/error.html")]
pub struct Error1Html<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl Error1Html<'_> {
    pub fn build<C>(
        lang: &Language,
        theme_ts: i64,
        status_code: StatusCode,
        details_text: C,
    ) -> String
    where
        C: Into<Cow<'static, str>>,
    {
        let res = Error1Html {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::StatusCode(status_code),
                HtmlTemplate::ErrorText(details_text.into()),
            ],
        };

        res.render().unwrap()
    }
}

#[derive(Debug, Default, Template)]
#[template(path = "html/error/error/error.html")]
pub struct Error2Html<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl Error2Html<'_> {
    pub fn build<C>(
        lang: &Language,
        theme_ts: i64,
        status_code: StatusCode,
        details_text: C,
    ) -> String
    where
        C: Into<Cow<'static, str>>,
    {
        let res = Error2Html {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::StatusCode(status_code),
                HtmlTemplate::ErrorText(details_text.into()),
            ],
        };

        res.render().unwrap()
    }
}

#[derive(Debug, Default, Template)]
#[template(path = "html/error/error/error/error.html")]
pub struct Error3Html<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl Error3Html<'_> {
    pub fn build<C>(
        lang: &Language,
        theme_ts: i64,
        status_code: StatusCode,
        details_text: C,
    ) -> String
    where
        C: Into<Cow<'static, str>>,
    {
        let res = Error3Html {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::StatusCode(status_code),
                HtmlTemplate::ErrorText(details_text.into()),
            ],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/api_keys.html")]
pub struct AdminApiKeysHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminApiKeysHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminApiKeysHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/attributes.html")]
pub struct AdminAttributesHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminAttributesHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminAttributesHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/blacklist.html")]
pub struct AdminBlacklistHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminBlacklistHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminBlacklistHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/clients.html")]
pub struct AdminClientsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminClientsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminClientsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/argon2.html")]
pub struct AdminConfigArgon2Html<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigArgon2Html<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigArgon2Html {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/backups.html")]
pub struct AdminConfigBackupsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigBackupsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigBackupsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/encryption.html")]
pub struct AdminConfigEncryptionHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigEncryptionHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigEncryptionHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/jwks.html")]
pub struct AdminConfigJwksHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigJwksHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigJwksHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/policy.html")]
pub struct AdminConfigPolicyHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigPolicyHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigPolicyHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/config/tos.html")]
pub struct AdminConfigToSHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminConfigToSHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminConfigToSHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/docs.html")]
pub struct AdminDocsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminDocsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminDocsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/events.html")]
pub struct AdminEventsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminEventsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminEventsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/groups.html")]
pub struct AdminGroupsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminGroupsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminGroupsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/kv.html")]
pub struct AdminKVHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminKVHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminKVHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/roles.html")]
pub struct AdminRolesHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminRolesHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminRolesHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/scopes.html")]
pub struct AdminScopesHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminScopesHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminScopesHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/pam.html")]
pub struct AdminPAMHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminPAMHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminPAMHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/sessions.html")]
pub struct AdminSessionsHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminSessionsHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminSessionsHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/users.html")]
pub struct AdminUsersHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AdminUsersHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = AdminUsersHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::IsOtpEmailEnabled(RauthyConfig::get().vars.otp.email.enable),
                HtmlTemplate::IsOtpTimeEnabled(RauthyConfig::get().vars.otp.time.enable),
            ],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/oidc/authorize.html")]
pub struct AuthorizeHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl AuthorizeHtml<'_> {
    #[must_use]
    pub fn build(
        lang: &Language,
        client_id: &str,
        theme_ts: i64,
        templates: &[HtmlTemplate],
    ) -> String {
        let res = AuthorizeHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id,
            theme_ts,
            templates,
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/oidc/callback.html")]
pub struct CallbackHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl CallbackHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = CallbackHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/admin/providers.html")]
pub struct ProvidersHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl ProvidersHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = ProvidersHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: i18n_admin_preload(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/providers/callback.html")]
pub struct ProviderCallbackHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl ProviderCallbackHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        let res = ProviderCallbackHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            client_id: "rauthy",
            theme_ts,
            ..Default::default()
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/oidc/logout.html")]
pub struct LogoutHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl LogoutHtml<'_> {
    #[must_use]
    pub fn build(csrf_token: String, lang: &Language, theme_ts: i64) -> String {
        let res = LogoutHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[HtmlTemplate::CsrfToken(csrf_token)],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/users/{id}/reset/reset.html")]
pub struct PwdResetHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl PwdResetHtml<'_> {
    // If the email is Some(_), this means that the user has webauthn enabled and does not need
    // to provide the email manually
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64, template: TplPasswordReset) -> String {
        let res = PwdResetHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                HtmlTemplate::PasswordReset(template),
                HtmlTemplate::PasskeyRegType,
            ],
        };

        res.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "error/blocked.html")]
pub struct BlockedHtml;

impl BlockedHtml {
    #[must_use]
    pub fn build() -> String {
        BlockedHtml.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "error/429.html")]
pub struct TooManyRequestsHtml {
    pub ip: String,
    pub exp: i64,
}

impl TooManyRequestsHtml {
    #[must_use]
    pub fn build(ip: String, exp: i64) -> String {
        TooManyRequestsHtml { ip, exp }.render().unwrap()
    }
}

#[derive(Default, Template)]
#[template(path = "html/users/{id}/email_confirm/email_confirm.html")]
pub struct UserEmailChangeConfirmHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl UserEmailChangeConfirmHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64, templates: &[HtmlTemplate]) -> String {
        UserEmailChangeConfirmHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates,
        }
        .render()
        .expect("rendering email_confirm.html")
    }
}

#[derive(Default, Template)]
#[template(path = "html/users/register.html")]
pub struct UserRegisterHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl UserRegisterHtml<'_> {
    #[must_use]
    pub fn build(
        lang: &Language,
        theme_ts: i64,
        acc_init: HtmlTemplate,
        auth_providers: HtmlTemplate,
        client_name: String,
    ) -> String {
        UserRegisterHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[
                acc_init,
                HtmlTemplate::ClientName(client_name),
                HtmlTemplate::RestrictedEmailDomain(HtmlTemplate::restricted_email_domains()),
                HtmlTemplate::UserValues,
                auth_providers,
            ],
        }
        .render()
        .expect("rendering register.html")
    }
}

#[derive(Default, Template)]
#[template(path = "html/users/{id}/revoke/revoke.html")]
pub struct UserRevokeHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl UserRevokeHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64) -> String {
        UserRevokeHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates: &[],
        }
        .render()
        .expect("rendering revoke.html")
    }
}

#[derive(Default, Template)]
#[template(path = "html/users/password_reset.html")]
pub struct UserPasswordResetHtml<'a> {
    lang: &'a str,
    i18n_lang: &'a str,
    i18n_common_hash: String,
    i18n_admin_link: String,
    client_id: &'a str,
    theme_ts: i64,
    templates: &'a [HtmlTemplate],
}

impl UserPasswordResetHtml<'_> {
    #[must_use]
    pub fn build(lang: &Language, theme_ts: i64, templates: &[HtmlTemplate]) -> String {
        UserPasswordResetHtml {
            lang: lang.html_lang(),
            i18n_lang: i18n_code(*lang),
            i18n_common_hash: i18n_common_hash(*lang),
            i18n_admin_link: String::new(),
            client_id: "rauthy",
            theme_ts,
            templates,
        }
        .render()
        .expect("rendering password_reset.html")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The consent template is the escaped JSON of the content, see
    /// [`LoginConsentContent::to_json_escaped`].
    #[test]
    fn consent_content_template_is_escaped() {
        let json = r#"{"source":"remote","content_hash":"h","name":null,"scopes":[],
            "intro":"</template>","terms_url":null,"default_scopes":[],"granted_scopes":[]}"#;
        let content = serde_json::from_str::<LoginConsentContent>(json).unwrap();
        let escaped = content.to_json_escaped();
        let tpl = HtmlTemplate::ConsentContent(content);
        assert_eq!(tpl.id(), "tpl_consent_content");
        assert_eq!(tpl.inner(), escaped);
    }

    #[test]
    fn admin_kv_does_not_render_the_groups_page() {
        let kv = AdminKVHtml::build(&Language::En, 0);
        let groups = AdminGroupsHtml::build(&Language::En, 0);
        assert_ne!(kv, groups);
    }

    #[test]
    fn i18n_preload_link_carries_the_bare_language_code() {
        let zh = AdminKVHtml::build(&Language::ZhHans, 0);
        assert!(
            zh.contains(r#"<html lang="zh-Hans">"#),
            "missing html lang attribute"
        );
        assert!(
            zh.contains("/auth/v1/i18n/common/zh?h="),
            "preload must use the bare zh code with its cache buster"
        );

        let de = AccountHtml::build(&Language::De, 0, &[]);
        assert!(
            de.contains("/auth/v1/i18n/common/de?h="),
            "preload must use the bare de code with its cache buster"
        );
    }

    #[test]
    fn admin_pages_carry_the_admin_preload_link() {
        let admin = AdminKVHtml::build(&Language::De, 0);
        assert!(
            admin.contains(r#"href="/auth/v1/i18n/admin/de?h="#),
            "missing unescaped admin preload link with cache buster"
        );

        let pl = AdminKVHtml::build(&Language::Pl, 0);
        assert!(
            pl.contains("/auth/v1/i18n/admin/pl?h="),
            "Polish must use its canonical code with the English bundle hash"
        );

        let public = AccountHtml::build(&Language::De, 0, &[]);
        assert!(
            !public.contains("/auth/v1/i18n/admin/"),
            "public pages must never preload admin translations"
        );
    }
}
