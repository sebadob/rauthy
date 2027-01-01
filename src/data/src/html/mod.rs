use crate::database::{Cache, DB};
use crate::entity::auth_providers::AuthProviderTemplate;
use crate::entity::clients::Client;
use crate::entity::logos::{Logo, LogoType};
use crate::html::templates::{
    AccountHtml, AdminApiKeysHtml, AdminAttributesHtml, AdminBlacklistHtml, AdminClientsHtml,
    AdminConfigArgon2Html, AdminConfigBackupsHtml, AdminConfigEncryptionHtml, AdminConfigJwksHtml,
    AdminConfigPolicyHtml, AdminConfigToSHtml, AdminEventsHtml, AdminGroupsHtml, AdminHtml,
    AdminKVHtml, AdminPAMHtml, AdminRolesHtml, AdminScopesHtml, AdminSessionsHtml, AdminUsersHtml,
    DashboardHtml, DeviceHtml, FedCMHtml, HtmlTemplate, IndexHtml, LogoutHtml,
    ProviderCallbackHtml, ProvidersHtml, UserPasswordResetHtml, UserRegisterHtml,
};
use crate::rauthy_config::RauthyConfig;
use actix_web::body::BoxBody;
use actix_web::http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, VARY};
use actix_web::{HttpRequest, HttpResponse};
use rauthy_api_types::generic::LogoTheme;
use rauthy_common::compression::{compress_br, compress_br_dyn, compress_gzip, compress_gzip_dyn};
use rauthy_common::constants::{HEADER_HTML, VARY_LOCALE_ENCODING};
use rauthy_common::language::Language;
use rauthy_error::ErrorResponse;
use serde::Deserialize;
use templates::AdminDocsHtml;
use tracing::debug;

pub mod templates;
#[cfg(debug_assertions)]
pub mod templates_dev;

#[derive(Debug, Deserialize)]
pub enum HtmlCached {
    Account,
    Admin,
    AdminApiKeys,
    AdminAttributes,
    AdminBlacklist,
    AdminClients,
    AdminEvents,
    AdminGroups,
    AdminKV,
    AdminProviders,
    AdminRoles,
    AdminScopes,
    AdminPAM,
    AdminSessions,
    AdminUsers,
    AuthProviderCallback,
    ConfigArgon2,
    ConfigBackups,
    ConfigEncryption,
    ConfigJwks,
    ConfigPolicy,
    ConfigToS,
    Device,
    Docs,
    FedCM,
    Index,
    Dashboard,
    Logout(String),
    PasswordReset,
    UserRegistration,
}

impl HtmlCached {
    #[inline]
    fn as_str(&self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Admin => "admin",
            Self::AdminApiKeys => "admin_api_keys",
            Self::AdminAttributes => "admin_attributes",
            Self::AdminBlacklist => "admin_blacklist",
            Self::AdminClients => "admin_clients",
            Self::AdminEvents => "admin_events",
            Self::AdminGroups => "admin_groups",
            Self::AdminKV => "admin_kv",
            Self::AdminProviders => "admin_providers",
            Self::AdminRoles => "admin_roles",
            Self::AdminScopes => "admin_scopes",
            Self::AdminPAM => "admin_pam",
            Self::AdminSessions => "admin_sessions",
            Self::AdminUsers => "admin_users",
            Self::AuthProviderCallback => "auth_provider_cb",
            Self::ConfigArgon2 => "cfg_argon2",
            Self::ConfigBackups => "cfg_backup",
            Self::ConfigEncryption => "cfg_encryption",
            Self::ConfigJwks => "cfg_jwks",
            Self::ConfigPolicy => "cfg_policy",
            Self::ConfigToS => "cfg_tos",
            Self::Device => "device",
            Self::Docs => "docs",
            Self::FedCM => "fed_cm",
            Self::Index => "index",
            Self::Dashboard => "dashboard",
            Self::Logout(_) => "logout",
            Self::PasswordReset => "password_reset",
            Self::UserRegistration => "user_reg",
        }
    }

    #[inline]
    fn cache_key(&self, lang: Language, encoding: &str) -> String {
        format!("{}_{}_{encoding}", self.as_str(), lang.as_str())
    }

    /// Handles the request and builds a full `HttpResponse` with compression and caching.
    #[tracing::instrument(level = "debug", skip(req, theme_ts, with_cache))]
    pub async fn handle(
        self,
        req: HttpRequest,
        theme_ts: i64,
        with_cache: bool,
    ) -> Result<HttpResponse, ErrorResponse> {
        // TODO refactor the `AcceptEncoding` from `api` into `common` and re-use it here.
        let encoding = if let Some(enc) = req.headers().get(ACCEPT_ENCODING) {
            let accept = enc.to_str().unwrap_or("none");
            if accept.contains("br") {
                "br"
            } else if accept.contains("gzip") {
                "gzip"
            } else {
                "none"
            }
        } else {
            "none"
        };
        // A missing `Content-Encoding` means identity per RFC 9110, so "none" is never sent.
        let content_encoding = (encoding != "none").then_some(encoding);

        let lang = Language::try_from(&req).unwrap_or_default();
        debug!(language = ?lang);
        let cache_key = if with_cache {
            if let Some(bytes) = DB::hql()
                .get_bytes(Cache::Html, self.cache_key(lang, encoding))
                .await?
            {
                let mut builder = HttpResponse::Ok();
                builder
                    .insert_header((VARY, VARY_LOCALE_ENCODING))
                    .insert_header(HEADER_HTML);
                if let Some(content_encoding) = content_encoding {
                    builder.insert_header((CONTENT_ENCODING, content_encoding));
                }
                return Ok(builder.body(bytes));
            }
            self.cache_key(lang, encoding)
        } else {
            String::default()
        };

        let html = match self {
            Self::Account => {
                let providers = AuthProviderTemplate::get_all_json_template().await?;
                AccountHtml::build(
                    &lang,
                    theme_ts,
                    &[
                        HtmlTemplate::AuthProviders(providers),
                        HtmlTemplate::UserValues,
                        HtmlTemplate::OtpLength(RauthyConfig::get().vars.otp.length),
                        HtmlTemplate::IsOtpEmailEnabled(RauthyConfig::get().vars.otp.email.enable),
                        HtmlTemplate::IsOtpTimeEnabled(RauthyConfig::get().vars.otp.time.enable),
                        HtmlTemplate::PasskeyRegType,
                    ],
                )
            }
            Self::Admin => AdminHtml::build(&lang, theme_ts),
            Self::AdminApiKeys => AdminApiKeysHtml::build(&lang, theme_ts),
            Self::AdminAttributes => AdminAttributesHtml::build(&lang, theme_ts),
            Self::AdminBlacklist => AdminBlacklistHtml::build(&lang, theme_ts),
            Self::AdminClients => AdminClientsHtml::build(&lang, theme_ts),
            Self::AdminEvents => AdminEventsHtml::build(&lang, theme_ts),
            Self::AdminKV => AdminKVHtml::build(&lang, theme_ts),
            Self::AdminGroups => AdminGroupsHtml::build(&lang, theme_ts),
            Self::AdminProviders => ProvidersHtml::build(&lang, theme_ts),
            Self::AdminRoles => AdminRolesHtml::build(&lang, theme_ts),
            Self::AdminScopes => AdminScopesHtml::build(&lang, theme_ts),
            Self::AdminPAM => AdminPAMHtml::build(&lang, theme_ts),
            Self::AdminSessions => AdminSessionsHtml::build(&lang, theme_ts),
            Self::AdminUsers => AdminUsersHtml::build(&lang, theme_ts),
            Self::AuthProviderCallback => ProviderCallbackHtml::build(&lang, theme_ts),
            Self::ConfigArgon2 => AdminConfigArgon2Html::build(&lang, theme_ts),
            Self::ConfigBackups => AdminConfigBackupsHtml::build(&lang, theme_ts),
            Self::ConfigEncryption => AdminConfigEncryptionHtml::build(&lang, theme_ts),
            Self::ConfigJwks => AdminConfigJwksHtml::build(&lang, theme_ts),
            Self::ConfigPolicy => AdminConfigPolicyHtml::build(&lang, theme_ts),
            Self::ConfigToS => AdminConfigToSHtml::build(&lang, theme_ts),
            Self::Device => DeviceHtml::build(&lang, theme_ts),
            Self::Docs => AdminDocsHtml::build(&lang, theme_ts),
            Self::FedCM => FedCMHtml::build(&lang, theme_ts),
            Self::Index => IndexHtml::build(&lang, theme_ts),
            Self::Dashboard => DashboardHtml::build(&lang, theme_ts),
            Self::Logout(csrf_token) => LogoutHtml::build(csrf_token, &lang, theme_ts),
            Self::PasswordReset => {
                let typ = LogoType::Client;
                UserPasswordResetHtml::build(
                    &lang,
                    theme_ts,
                    &[
                        HtmlTemplate::ClientLogoUpdated(
                            Logo::find_updated("rauthy", &typ, LogoTheme::Light).await?,
                        ),
                        HtmlTemplate::ClientLogoUpdatedDark(
                            Logo::find_updated("rauthy", &typ, LogoTheme::Dark).await?,
                        ),
                    ],
                )
            }
            Self::UserRegistration => {
                let providers = AuthProviderTemplate::get_all_json_template().await?;
                // named by the consent block of a registration with a login
                let client_name = Client::find("rauthy".to_string()).await?.name;
                let acc_init = HtmlTemplate::reg_acc_init_immediate().await?;
                UserRegisterHtml::build(
                    &lang,
                    theme_ts,
                    acc_init,
                    HtmlTemplate::AuthProviders(providers),
                    client_name.unwrap_or_default(),
                )
            }
        };

        if with_cache {
            let bytes = match encoding {
                "br" => compress_br(html.as_bytes()).await?,
                "gzip" => compress_gzip(html.as_bytes()).await?,
                _ => html.as_bytes().to_vec(),
            };

            DB::hql()
                .put_bytes(Cache::Html, cache_key, bytes.clone(), None)
                .await?;

            let mut builder = HttpResponse::Ok();
            builder
                .insert_header((VARY, VARY_LOCALE_ENCODING))
                .insert_header(HEADER_HTML);
            if let Some(content_encoding) = content_encoding {
                builder.insert_header((CONTENT_ENCODING, content_encoding));
            }
            Ok(builder.body(bytes))
        } else {
            let body = match encoding {
                // gzip wins over brotli for dynamic, fast compression
                "gzip" => compress_gzip_dyn(html),
                "br" => compress_br_dyn(html),
                _ => BoxBody::new(html),
            };

            let mut builder = HttpResponse::Ok();
            builder
                .insert_header((VARY, VARY_LOCALE_ENCODING))
                .insert_header(HEADER_HTML);
            if let Some(content_encoding) = content_encoding {
                builder.insert_header((CONTENT_ENCODING, content_encoding));
            }
            Ok(builder.body(body))
        }
    }
}
