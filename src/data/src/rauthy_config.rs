use crate::email::mailer::{EMail, SmtpConnMode};
use crate::email::mailer_callback::EMailCallback;
use crate::entity::clients::Client;
use crate::entity::consent_sources::ConsentSource;
use crate::entity::jwk::JwkKeyPairAlg;
use crate::events::event::{Event, EventLevel};
use crate::events::listener::EventRouterMsg;
use crate::fido_mds::masks::{AttachmentHintMask, KeyProtectionMask, MdsCertLevel};
use crate::ipgeo::country_code_from_alpha_2;
use crate::migration::bootstrap::generated_secrets;
use crate::secrets::RauthySecrets;
use crate::vault_config::VaultConfig;
use crate::{ListenScheme, UdsPermissions};
use croner::Cron;
use croner::errors::CronError;
use croner::parser::{CronParser, Seconds, Year};
use cryptr::EncKeys;
use hiqlite::NodeConfig;
use jiff::fmt::strtime;
use jiff::{Timestamp, ZonedDateTime};
use rauthy_common::cidr::{Cidr, CidrLookup};
use rauthy_common::constants::{CookieMode, DEFAULT_CONFIG_PATH};
use rauthy_common::language::Language;
use rauthy_common::logging::LogLevelAccess;
use rauthy_common::regex::{RE_LINUX_USERNAME, RE_PREFERRED_USERNAME, RE_RESOURCE};
use rauthy_common::time_zones::find_time_zone;
use rauthy_common::utils::{base64_encode, get_rand};
use rauthy_error::Error;
use regex::Regex;
use serde::Serialize;
use spow::pow::Pow;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet, btree_map};
use std::error::Error as StdError;
use std::fmt::{Display, Formatter};
use std::ops::{Add, Sub};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;
use std::{env, mem};
use tokio::fs;
use tokio::sync::mpsc;
use tokio_postgres::config;
use toml::Value;
use tracing::{debug, info, warn};
use utoipa::ToSchema;
use webauthn_rs::Webauthn;

static CONFIG: OnceLock<RauthyConfig> = OnceLock::new();

const FROM_SECRETS: &str = "$SECRETS";

/// The difficulty range `spow` accepts. Outside of it, every `Pow::with_difficulty` call returns an
/// `Err`, which would break the login PoW with a 500 at runtime instead of failing at startup.
const POW_DIFFICULTY_MIN: u8 = 10;
const POW_DIFFICULTY_MAX: u8 = 99;

/// How long rolling log files are kept when `logging.log_file` is set. Changing this changes how
/// much disk space the default log file cleanup will occupy.
const DEFAULT_LOG_FILE_KEEP_FOR: Duration = Duration::from_hours(30 * 24);

/// Generates post-quantum signing keys when `true`; today that is ML-DSA (FIPS 204). The default is
/// `false` so a release that only adds the algorithm changes nothing for existing deployments, and
/// flipping it to `true` is the work of a major release. Every deployment can override it with
/// `access.pqc_signatures_enabled`.
const PQC_SIGNATURES_DEFAULT_ENABLED: bool = false;

/// The default `access.token_len_limit`. An ML-DSA-65 Bearer token is ~4900 characters: 80 header,
/// ~400 claims and a 4412 character signature. Anything below this and `rauthy-jwt` rejects the
/// token on its size check. The default goes up to 8192, which also covers a token signed with
/// ML-DSA-87 by another issuer.
const TOKEN_LEN_LIMIT_DEFAULT: u32 = 8192;

/// The default `lifetimes.refresh_nbf_skew_duration`: how far before the linked access token's
/// `exp` a refresh token becomes valid. Many clients refresh a fixed time before expiry and the
/// common JS ones use 120 s, so 150 s accepts them with a margin. Raising it accepts clients that
/// refresh even earlier, lowering it protects late refreshers better.
const REFRESH_NBF_SKEW_DURATION_DEFAULT: Duration = Duration::from_secs(150);

/// The default `lifetimes.refresh_nbf_skew_percent`: how much of the access token's lifetime must
/// have passed, measured from its `iat`, before the refresh token becomes valid. Clients that
/// refresh at a fraction of the window, like the Angular OAuth client at 75 %, need this rule. The
/// refresh token's `nbf` is the earlier of both rules, so this is the one that wins for every
/// lifetime above 500 s. It must stay > 0: `nbf == iat` would make the refresh token valid at
/// issuance and drop the early usage detection completely.
const REFRESH_NBF_SKEW_PERCENT_DEFAULT: u8 = 70;

#[derive(Debug)]
pub struct RauthyConfig {
    pub argon2_params: argon2::Params,
    pub issuer: String,
    pub is_primary_node: bool,
    pub is_ha_cluster: bool,
    pub listen_scheme: ListenScheme,
    pub log_level_access: LogLevelAccess,
    pub provider_callback_uri: String,
    pub provider_callback_uri_encoded: String,
    pub pub_url_with_scheme: String,
    pub tx_email: mpsc::Sender<(EMail, EMailCallback)>,
    pub tx_events: flume::Sender<Event>,
    pub tx_events_router: flume::Sender<EventRouterMsg>,
    pub webauthn: Webauthn,
    pub vars: Vars,
}

impl RauthyConfig {
    pub async fn build(
        path_config: String,
        path_secrets: String,
        tx_email: mpsc::Sender<(EMail, EMailCallback)>,
        tx_events: flume::Sender<Event>,
        tx_events_router: flume::Sender<EventRouterMsg>,
    ) -> Result<(Self, hiqlite::NodeConfig), Box<dyn StdError>> {
        let (vars, node_config) = Box::pin(Vars::load(&path_config, path_secrets)).await;
        vars.validate();
        if let Err(err) = node_config.is_valid() {
            panic!("Invalid `[cluster]` config: {err}");
        }
        if vars.user_pictures.storage_type == "file" && node_config.nodes.len() > 1 {
            panic!("You can only use local file storage for User Pictures for a single instance");
        }
        if env::var("MIGRATE_DB_FROM").is_ok() && node_config.nodes.len() > 1 {
            panic!(
                "`MIGRATE_DB_FROM` only works with a single node in `HQL_NODES`. Remove the other \
                nodes for the migration and add them again afterwards."
            );
        }

        let listen_scheme = match vars.server.scheme.as_ref() {
            "http" => {
                info!(
                    "Listen URL: http://{}:{}",
                    vars.server.listen_address, vars.server.port_http
                );
                ListenScheme::Http
            }
            "https" => {
                info!(
                    "Listen URL: https://{}:{}",
                    vars.server.listen_address, vars.server.port_https
                );
                ListenScheme::Https
            }
            "http_https" => {
                let port = format!("{{{}|{}}}", vars.server.port_http, vars.server.port_https);
                info!(
                    "Listen URL: {{http|https}}://{}:{port}",
                    vars.server.listen_address
                );
                ListenScheme::HttpHttps
            }
            #[cfg(not(target_os = "windows"))]
            "unix_http" => {
                info!("Listen URL: unix+http:{}", vars.server.listen_address);
                ListenScheme::UnixHttp
            }
            #[cfg(not(target_os = "windows"))]
            "unix_https" => {
                info!("Listen URL: unix+https:{}", vars.server.listen_address);
                ListenScheme::UnixHttps
            }
            _ => panic!(
                "'LISTEN_SCHEME' environment variable not correctly set (http | https | http_https)"
            ),
        };

        let argon2_params = argon2::Params::new(
            vars.hashing.argon2_m_cost,
            vars.hashing.argon2_t_cost,
            vars.hashing.argon2_p_cost,
            None,
        )
        .expect("Unable to build Argon2id params, check the values in the [hashing] section");

        #[cfg(target_os = "windows")]
        let is_https = matches!(listen_scheme, ListenScheme::HttpHttps | ListenScheme::Https)
            || vars.server.proxy_mode;
        #[cfg(not(target_os = "windows"))]
        let is_https = matches!(
            listen_scheme,
            ListenScheme::HttpHttps | ListenScheme::Https | ListenScheme::UnixHttps
        ) || vars.server.proxy_mode;
        let issuer_scheme = if is_https { "https" } else { "http" };
        let issuer = format!("{issuer_scheme}://{}/auth/v1/", vars.server.pub_url);

        let Ok(log_level_access) = LogLevelAccess::from_str(&vars.logging.level_access) else {
            panic!(
                "Invalid value for `logging.level_access`: {}",
                vars.logging.level_access
            );
        };

        let pub_url = &vars.server.pub_url;
        let provider_callback_uri = {
            #[cfg(target_os = "windows")]
            let scheme = if listen_scheme == ListenScheme::Http && !vars.server.proxy_mode {
                "http"
            } else {
                "https"
            };

            #[cfg(not(target_os = "windows"))]
            let scheme = if (listen_scheme == ListenScheme::Http && !vars.server.proxy_mode)
                || listen_scheme == ListenScheme::UnixHttp
            {
                "http"
            } else {
                "https"
            };

            let pub_url = if vars.dev.dev_mode {
                vars.dev.provider_callback_url.as_deref().unwrap_or(pub_url)
            } else {
                pub_url
            };
            format!("{scheme}://{pub_url}/auth/v1/providers/callback")
        };
        let provider_callback_uri_encoded = provider_callback_uri
            .replace(':', "%3A")
            .replace('/', "%2F");

        #[cfg(target_os = "windows")]
        let pub_url_with_scheme = {
            let scheme = if listen_scheme == ListenScheme::Http && !vars.server.proxy_mode {
                "http"
            } else {
                "https"
            };
            format!("{}://{}", scheme, pub_url)
        };

        #[cfg(not(target_os = "windows"))]
        let pub_url_with_scheme = {
            let scheme = if (listen_scheme == ListenScheme::Http && !vars.server.proxy_mode)
                || listen_scheme == ListenScheme::UnixHttp
            {
                "http"
            } else {
                "https"
            };
            format!("{scheme}://{pub_url}")
        };

        let rp_origin = webauthn_rs::prelude::Url::parse(&vars.webauthn.rp_origin)
            .expect("Cannot parse `webauthn.rp_origin` to URL");
        let builder = webauthn_rs::WebauthnBuilder::new(&vars.webauthn.rp_id, &rp_origin)
            .expect("Invalid `webauthn.rp_id`")
            // Set a "nice" relying party name. Has no security properties - may be changed in the
            // future.
            .rp_name(&vars.webauthn.rp_name);
        let webauthn = builder.build().expect("Invalid `webauthn.rp_name`");

        let slf = Self {
            argon2_params,
            issuer,
            is_primary_node: node_config.node_id == 1 || node_config.nodes.len() == 1,
            is_ha_cluster: node_config.nodes.len() > 1,
            listen_scheme,
            log_level_access,
            provider_callback_uri,
            provider_callback_uri_encoded,
            pub_url_with_scheme,
            tx_email,
            tx_events,
            tx_events_router,
            webauthn,
            vars,
        };

        Ok((slf, node_config))
    }

    pub fn debug_logs() {
        let slf = Self::get();

        // we don't to log everything, just the important values
        info!("Public URL: {}", slf.vars.server.pub_url);
        debug!("Proxy Mode: {}", slf.vars.server.proxy_mode);
        debug!("Trusted Proxies: {:?}", slf.vars.server.trusted_proxies);
        info!("Issuer: {}", slf.issuer);
        debug!("HA Deployment: {}", slf.is_ha_cluster);
        debug!(
            "Argon2id Params: m_code: {}, t_cost: {}, p_cost: {}",
            slf.argon2_params.m_cost(),
            slf.argon2_params.t_cost(),
            slf.argon2_params.p_cost()
        );

        if slf.vars.dev.dev_mode {
            warn!("You started with DEV Mode enabled. Do NOT use this in production!");
        }
        if !slf.vars.consent.enable && !slf.vars.consent.sources.is_empty() {
            warn!(
                "{} `[[consent.sources]]` configured, but `consent.enable` is `false` - they \
                are validated, but not used",
                slf.vars.consent.sources.len()
            );
        }
    }

    pub fn init_static(mut self) {
        let Ok(enc_keys) = EncKeys::try_parse(
            self.vars.encryption.key_active.clone(),
            self.vars.encryption.keys.clone(),
        ) else {
            panic!(
                r"The `ENC_KEYS`are not correctly set up. Please take a look at the documentation:
    https://sebadob.github.io/rauthy/config/encryption.html"
            );
        };

        Pow::init_bytes(enc_keys.get_key(&enc_keys.enc_key_active).unwrap());
        enc_keys.init().unwrap();

        if self.vars.metrics.bearer_token.is_none() {
            let token = get_rand(24);
            info!("Generated a random `metrics.bearer_token` for `/metrics` scrapes: {token}");
            self.vars.metrics.bearer_token = Some(token);
        }

        CONFIG.set(self).unwrap();
    }

    #[inline(always)]
    pub fn get() -> &'static Self {
        CONFIG.get().unwrap()
    }

    pub fn try_get() -> Option<&'static Self> {
        CONFIG.get()
    }
}

#[derive(Debug)]
pub struct Vars {
    pub dev: VarsDev,
    pub access: VarsAccess,
    pub clients_dashboard: VarsClientsDashboard,
    pub auth_headers: VarsAuthHeaders,
    pub atproto: VarsAtproto,
    pub auth_providers: VarsAuthProviders,
    pub backchannel_logout: VarsBackchannelLogout,
    pub bootstrap: VarsBootstrap,
    pub consent: VarsConsent,
    pub cred_stuff_detect: VarsCredStuff,
    pub database: VarsDatabase,
    pub device_grant: VarsDeviceGrant,
    pub dpop: VarsDpop,
    pub dynamic_clients: VarsDynamicClients,
    pub email: VarsEmail,
    pub encryption: VarsEncryption,
    pub ephemeral_clients: VarsEphemeralClients,
    pub events: VarsEvents,
    pub fedcm: ConfigVarsFedCM,
    pub geo: ConfigVarsGeo,
    pub hashing: VarsHashing,
    pub http_client: VarsHttpClient,
    pub i18n: VarsI18n,
    pub id_jag: VarsIdJag,
    pub lifetimes: VarsLifetimes,
    pub ldap: VarsLdap,
    pub logging: VarsLogging,
    pub matrix: VarsMatrix,
    pub metrics: VarsMetrics,
    pub mfa: VarsMfa,
    pub otp: VarsOtp,
    pub pam: VarsPam,
    pub pow: VarsPow,
    pub ssf: VarsSsf,
    pub scim: VarsScim,
    pub server: VarsServer,
    pub sponsor: VarsSponsor,
    pub suspicious_requests: VarsSuspiciousRequests,
    pub templates: VarsTemplates,
    pub tls: VarsTls,
    pub tos: VarsToS,
    pub user_delete: VarsUserDelete,
    pub user_pictures: VarsUserPictures,
    pub user_registration: VarsUserRegistration,
    pub user_values: VarsUserValuesConfig,
    pub webauthn: VarsWebauthn,
}

impl Default for Vars {
    fn default() -> Self {
        Self {
            dev: VarsDev {
                dev_mode: false,
                dpop_http: false,
                insecure_cookie: false,
                provider_callback_url: None,
            },
            access: VarsAccess {
                userinfo_strict: true,
                danger_disable_introspect_auth: false,
                rfc_8252_enable: false,
                disable_refresh_token_nbf: false,
                sec_header_block: true,
                session_validate_ip: true,
                password_reset_cookie_binding: false,
                peer_ip_header_name: None,
                cookie_mode: CookieMode::Host,
                cookie_set_path: true,
                client_credentials_map_sub: false,
                token_len_limit: TOKEN_LEN_LIMIT_DEFAULT,
                pqc_signatures_enabled: PQC_SIGNATURES_DEFAULT_ENABLED,
                token_revoke_on_logout: false,
                token_revoke_device_tokens: false,
                whoami_headers: false,
                admin_button_hide: false,
                password_reset_link_always: false,
                redirect_root_to_account: false,
                admin: VarsAccessAdmin {
                    cidr_allowlist: CidrLookup::default(),
                    country_allowlist: ahash::HashSet::default(),
                    country_block_unknown: false,
                },
            },
            clients_dashboard: VarsClientsDashboard {
                disable: false,
                session_guard: true,
                root_redirect: false,
            },
            auth_headers: VarsAuthHeaders {
                enable: false,
                enable_pref_username: false,
                percent_encode: false,
                user: "x-forwarded-user".into(),
                roles: "x-forwarded-user-roles".into(),
                groups: "x-forwarded-user-groups".into(),
                email: "x-forwarded-user-email".into(),
                email_verified: "x-forwarded-user-email-verified".into(),
                family_name: "x-forwarded-user-family-name".into(),
                given_name: "x-forwarded-user-given-name".into(),
                mfa: "x-forwarded-user-mfa".into(),
                preferred_username: "x-forwarded-user-pref-username".into(),
            },
            backchannel_logout: VarsBackchannelLogout {
                retry_count: 100,
                danger_allow_http: false,
                danger_allow_insecure: false,
                token_lifetime: Duration::from_secs(30),
                allow_clock_skew: Duration::from_secs(5),
                allowed_token_lifetime: Duration::from_mins(2),
            },
            bootstrap: VarsBootstrap {
                admin_email: "admin@localhost".to_string(),
                password_plain: None,
                password_argon2id: None,
                api_key: None,
                api_key_secret: None,
                bootstrap_dir: "bootstrap".into(),
                generated_secrets_file: String::new().into(),
                generated_secrets_ttl: Duration::from_mins(10),
                reconcile: false,
            },
            consent: VarsConsent {
                enable: false,
                content_cache_ttl: Duration::from_hours(1),
                sources: BTreeMap::default(),
            },
            cred_stuff_detect: VarsCredStuff {
                enable: true,
                blacklist_duration: Duration::from_hours(24),
                blacklist_threshold: 15,
                scan_window: Duration::from_hours(3),
            },
            database: VarsDatabase {
                hiqlite: true,
                health_check_delay: Duration::from_secs(30),
                pg_host: None,
                pg_port: 5432,
                pg_user: None,
                pg_password: None,
                pg_db_name: "rauthy".into(),
                pg_tls: config::SslMode::Prefer,
                pg_tls_no_verify: false,
                pg_tls_root_ca: None,
                pg_max_conn: 20,
                migrate_pg_host: None,
                migrate_pg_port: 5432,
                migrate_pg_user: None,
                migrate_pg_password: None,
                migrate_pg_db_name: "rauthy".into(),
                sched_user_exp: Duration::from_hours(1),
                sched_user_exp_delete: None,
            },
            device_grant: VarsDeviceGrant {
                code_lifetime: Duration::from_mins(5),
                user_code_length: 8,
                rate_limit: None,
                poll_interval: Duration::from_secs(5),
                refresh_token_lifetime: Duration::from_hours(3 * 24),
            },
            dpop: VarsDpop {
                force_nonce: true,
                nonce_exp: Duration::from_mins(15),
            },
            dynamic_clients: VarsDynamicClients {
                enable: false,
                allowed_scopes: vec![
                    "openid".into(),
                    "profile".into(),
                    "email".into(),
                    "groups".into(),
                ],
                default_scopes: vec!["openid".into()],
                reg_token: None,
                default_token_lifetime: Duration::from_mins(30),
                secret_auto_rotate: true,
                cleanup_interval: Duration::from_hours(1),
                cleanup_threshold: Duration::from_hours(1),
                cleanup_inactive_threshold: None,
                rate_limit_reg: Duration::from_hours(1),
                allowed_resources: Vec::default(),
                default_token_alg: JwkKeyPairAlg::EdDSA,
            },
            email: VarsEmail {
                rauthy_admin_email: None,
                sub_prefix: "Rauthy IAM".into(),
                smtp_url: None,
                smtp_port: None,
                smtp_username: None,
                smtp_password: None,
                smtp_from: "Rauthy <rauthy@localhost>".into(),
                smtp_tls_mode: EmailTlsMode::Tls,
                connect_retries: 3,
                jobs: VarsEmailJobs {
                    orphaned_pickup: Duration::from_mins(5),
                    scheduler_interval: Duration::from_mins(5),
                    batch_size: 3,
                    batch_delay: Duration::from_secs(2),
                },
                smtp_conn_mode: SmtpConnMode::Default,
                xoauth_url: None,
                xoauth_client_id: None,
                xoauth_client_secret: None,
                xoauth_scope: None,
                microsoft_graph_uri: None,
                root_ca: None,
                tz_fmt: VarsEmailTzFmt {
                    cs: "%-d. %-m. %Y %T (%Z)".into(),
                    de: "%d.%m.%Y %T (%Z)".into(),
                    en: "%m/%d/%Y %T (%Z)".into(),
                    es: "%d/%m/%Y %T (%Z)".into(),
                    fr: "%d/%m/%Y %T (%Z)".into(),
                    it: "%d/%m/%Y %T (%Z)".into(),
                    ja: "%Y/%m/%d %T (%Z)".into(),
                    ko: "%Y-%m-%d %T (%Z)".into(),
                    nl: "%d-%m-%Y %T (%Z)".into(),
                    pl: "%d.%m.%Y %T (%Z)".into(),
                    no: "%d.%m.%Y %T (%Z)".into(),
                    pt: "%d/%m/%Y %T (%Z)".into(),
                    ru: "%d.%m.%Y %T (%Z)".into(),
                    uk: "%d.%m.%Y %T (%Z)".into(),
                    zhhans: "%d-%m-%Y %T (%Z)".into(),
                    tz_fallback: "UTC".into(),
                },
                password_exp: Duration::from_hours(10 * 24),
            },
            encryption: VarsEncryption {
                key_active: String::default(),
                keys: Vec::default(),
            },
            ephemeral_clients: VarsEphemeralClients {
                enable: false,
                enable_web_id: false,
                enable_solid_aud: false,
                force_mfa: false,
                allowed_flows: vec!["authorization_code".into()],
                allowed_scopes: vec![
                    "openid".into(),
                    "profile".into(),
                    "email".into(),
                    "webid".into(),
                ],
                default_scopes: None,
                cache_lifetime: Duration::from_hours(1),
                danger_allow_unvalidated_resource: false,
                ignore_unknown_auth_flows: false,
                allowed_resources: Vec::default(),
                max_document_bytes: 65536,
                danger_allow_private_addresses: false,
            },
            events: VarsEvents {
                email: None,
                matrix_user_id: None,
                matrix_room_id: None,
                matrix_access_token: None,
                matrix_user_password: None,
                matrix_server_url: "https://matrix.org".into(),
                matrix_root_ca_path: None,
                matrix_danger_disable_tls_validation: false,
                matrix_error_no_panic: false,
                slack_webhook: None,
                notify_level_email: EventLevel::Warning,
                notify_level_matrix: EventLevel::Notice,
                notify_level_slack: EventLevel::Notice,
                persist_level: EventLevel::Info,
                cleanup_threshold: Duration::from_hours(60 * 24),
                generate_token_issued: true,
                level_new_user: EventLevel::Info,
                level_user_email_change: EventLevel::Notice,
                level_user_password_reset: EventLevel::Notice,
                level_rauthy_admin: EventLevel::Notice,
                level_rauthy_version: EventLevel::Notice,
                level_jwks_rotate: EventLevel::Notice,
                level_secrets_migrated: EventLevel::Notice,
                level_rauthy_start: EventLevel::Info,
                level_rauthy_healthy: EventLevel::Notice,
                level_rauthy_unhealthy: EventLevel::Critical,
                level_ip_blacklisted: EventLevel::Warning,
                level_cred_stuff: EventLevel::Warning,
                level_backchannel_logout_failed: EventLevel::Critical,
                level_force_logout: EventLevel::Notice,
                level_user_login_revoke: EventLevel::Warning,
                level_consent_granted: EventLevel::Notice,
                level_consent_revoked: EventLevel::Notice,
                level_scim_task_failed: EventLevel::Critical,
                level_email_send_error: EventLevel::Critical,
                level_suspicious_request: EventLevel::Notice,
                level_new_login_location: EventLevel::Notice,
                level_token_issued: EventLevel::Info,
                level_ldap_login: EventLevel::Info,
                level_group_created: EventLevel::Info,
                level_group_updated: EventLevel::Info,
                level_group_deleted: EventLevel::Info,
                level_role_created: EventLevel::Info,
                level_role_updated: EventLevel::Info,
                level_role_deleted: EventLevel::Info,
                level_user_groups_changed: EventLevel::Info,
                level_user_roles_changed: EventLevel::Info,
                level_user_deleted: EventLevel::Info,
                level_failed_logins_25: EventLevel::Critical,
                level_failed_logins_20: EventLevel::Critical,
                level_failed_logins_15: EventLevel::Warning,
                level_failed_logins_10: EventLevel::Warning,
                level_failed_logins_7: EventLevel::Notice,
                level_failed_login: EventLevel::Info,
                disable_app_version_check: false,
            },
            fedcm: ConfigVarsFedCM {
                experimental_enable: false,
                session_lifetime: 2_592_000,
                session_timeout: 259_200,
            },
            geo: ConfigVarsGeo {
                block_is_whitelist: None,
                block_unknown: false,
                country_header: None,
                country_list: ahash::HashSet::default(),
                maxmind_account_id: None,
                maxmind_license_key: None,
                maxmind_db_dir: "data".into(),
                maxmind_db_type: "GeoLite2-Country".into(),
                maxmind_update_cron: "0 0 5 * * * *".into(),
                db_type: GeoDbType::Maxmind,
                ip2location_db_path: None,
                ip2location_db_dir: "data".into(),
                ip2location_db_code: "DB1LITEMMDB".into(),
                ip2location_download_token: None,
                ip2location_update_cron: "0 0 5 * * * *".into(),
            },
            hashing: VarsHashing {
                argon2_m_cost: 131_072,
                argon2_t_cost: 4,
                argon2_p_cost: 8,
                max_hash_threads: 2,
                hash_await_warn_time: Duration::from_secs(1),
            },
            http_client: VarsHttpClient {
                connect_timeout: Duration::from_secs(10),
                request_timeout: Duration::from_secs(10),
                min_tls: "1.3".into(),
                idle_timeout: Duration::from_mins(15),
                danger_unencrypted: false,
                danger_insecure: false,
                root_ca_bundle: None,
            },
            i18n: VarsI18n {
                filter_lang_common: vec![
                    "cs".into(),
                    "de".into(),
                    "en".into(),
                    "es".into(),
                    "fr".into(),
                    "it".into(),
                    "ja".into(),
                    "ko".into(),
                    "nb".into(),
                    "nl".into(),
                    "pl".into(),
                    "pt".into(),
                    "ru".into(),
                    "uk".into(),
                    "zhhans".into(),
                ],
                filter_lang_admin: vec![
                    "cs".into(),
                    "de".into(),
                    "en".into(),
                    "es".into(),
                    "fr".into(),
                    "it".into(),
                    "ja".into(),
                    "ko".into(),
                    "nb".into(),
                    "nl".into(),
                    "pt".into(),
                    "ru".into(),
                    "uk".into(),
                    "zhhans".into(),
                ],
            },
            id_jag: VarsIdJag {
                audiences: BTreeMap::default(),
            },
            lifetimes: VarsLifetimes {
                refresh_nbf_skew_duration: REFRESH_NBF_SKEW_DURATION_DEFAULT,
                refresh_nbf_skew_percent: REFRESH_NBF_SKEW_PERCENT_DEFAULT,
                refresh_token_grace_time: Duration::from_secs(5),
                refresh_token_lifetime: Duration::from_hours(48),
                session_lifetime: Duration::from_hours(10),
                session_renew_mfa: false,
                session_timeout: Duration::from_mins(90),
                magic_link_pwd_reset: Duration::from_mins(30),
                magic_link_pwd_first: Duration::from_hours(3 * 24),
                jwk_autorotate_cron: "0 30 3 1 * * *".into(),
            },
            logging: VarsLogging {
                level: "info".into(),
                level_database: "info".into(),
                level_access: "modifying".into(),
                log_file: None,
                log_file_cleanup: "0 0 3 * * * *".into(),
                log_file_keep_for: DEFAULT_LOG_FILE_KEEP_FOR,
                log_file_archive_after: None,
                log_fmt: "text".into(),
            },
            matrix: VarsMatrix {
                msc3861_enable: false,
            },
            metrics: VarsMetrics {
                bearer_token: None,
                basic_auth: None,
            },
            mfa: VarsMfa {
                admin_force_mfa: true,
                optional_select_mfa: false,
                admin_passkey_only: true,
            },
            otp: VarsOtp {
                enable: false,
                length: 6,
                exp: Duration::from_mins(5),
                renew_exp: Duration::from_hours(30 * 24),
                digest_len_default: 512,
                email: VarsOtpEmail {
                    enable: true,
                },
                time: VarsOtpTime {
                    enable: false,
                },
            },
            ldap: VarsLdap {
                enable: false,
                listen_address: "0.0.0.0".into(),
                port: 6360,
                base_dn: "dc=rauthy,dc=local".into(),
                cert_path: None,
                key_path: None,
                plain_text: false,
                disable_ip_brute_force_protection: false,
                max_connections: 1000,
            },
            pam: VarsPam {
                remote_password_len: 24,
                remote_password_ttl: Duration::from_mins(2),
                authorized_keys: VarsPamAuthorizedKeys {
                    authorized_keys_enable: true,
                    auth_required: true,
                    blacklist_used_keys: true,
                    blacklist_cleanup_threshold: Duration::from_hours(730 * 24),
                    include_comments: true,
                    forced_key_expiry: Duration::from_hours(365 * 24),
                },
            },
            pow: VarsPow {
                difficulty: 19,
                exp: Duration::from_secs(30),
            },
            ssf: VarsSsf {
                enable: false,
                session_events: false,
                sweep_interval: Duration::from_secs(600),
                retry_interval: Duration::from_secs(30),
            },
            scim: VarsScim {
                sync_delete_groups: false,
                sync_delete_users: false,
                retry_count: 100,
            },
            server: VarsServer {
                listen_address: "0.0.0.0".into(),
                port_http: 8080,
                port_https: 8443,
                scheme: "http_https".into(),
                uds_permissions: UdsPermissions::default(),
                pub_url: String::default(),
                http_workers: 0,
                proxy_mode: false,
                trusted_proxies: Vec::default(),
                additional_allowed_origin_schemes: Vec::default(),
                swagger_ui_enable: false,
                swagger_ui_public: false,
                see_keep_alive: Duration::from_secs(30),
                ssp_threshold: 1000,
                instance_label: None,
            },
            sponsor: VarsSponsor {
                email_reminder_disable: false
            },
            suspicious_requests: VarsSuspiciousRequests {
                blacklist: Duration::from_hours(24),
                log: false,
                cidr_allowlist: CidrLookup::default(),
            },
            templates: VarsTemplates {
                password_new: VarsTemplatesLanguages {
                    cs: VarsTemplate {
                        subject: "Nové heslo".into(),
                        header: "Nové heslo –".into(),
                        text: None,
                        click_link: Some("Kliknutím na odkaz níže přejdete k nastavení hesla.".into()),
                        validity: Some("Z bezpečnostních důvodů platí odkaz jen krátkou dobu.".into()),
                        expires: Some("Odkaz platí do:".into()),
                        button: Some("Nastavit heslo".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    de: VarsTemplate
                    {
                        subject: "Neues Passwort".into(),
                        header: "Neues Passwort für".into(),
                        text: None,
                        click_link:
                        Some("Zum Setzen eines neuen Passwortes den unten stehenden Link nutzen."
                                .into()),
                        validity: Some("Dieser Link ist aus Sicherheitsgründen nur für kurze Zeit gültig."
                                .into()),
                        expires: Some("Link gültig bis:".into()),
                        button: Some("Passwort Setzen".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    en: VarsTemplate
                    {
                        subject: "New Password".into(),
                        header: "New password for".into(),
                        text: None,
                        click_link: Some("Click the link below to get forwarded to the password form."
                                .into()),
                        validity:
                        Some("This link is only valid for a short period of time for security reasons."
                                .into()),
                        expires: Some("Link expires:".into()),
                        button: Some("Set Password".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    es: VarsTemplate {
                        subject: "Nueva contraseña".into(),
                        header: "Nueva contraseña para".into(),
                        text: None,
                        click_link: Some("Haga clic en el enlace de abajo para acceder al formulario de contraseña.".into()),
                        validity: Some("Por motivos de seguridad, este enlace solo es válido durante un breve período de tiempo.".into()),
                        expires: Some("El enlace caduca el:".into()),
                        button: Some("Establecer contraseña".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    fr: VarsTemplate
                    {
                        subject: "Nouveau mot de passe".into(),
                        header: "Nouveau mot de passe pour".into(),
                        text: None,
                        click_link:
                        Some("Cliquez sur le lien ci-dessous pour être redirigé vers le formulaire de mot de passe."
                                .into()),
                        validity:
                        Some("Ce lien n'est valable que pendant une courte période pour des raisons de sécurité."
                                .into()),
                        expires: Some("Le lien expire :".into()),
                        button: Some("Définir le mot de passe".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    it: VarsTemplate {
                        subject: "Nuova password".into(),
                        header: "Nuova password per".into(),
                        text: None,
                        click_link: Some("Apri il link qui sotto per impostare la password.".into()),
                        validity: Some("Per motivi di sicurezza, il link è valido solo per un breve periodo.".into()),
                        expires: Some("Il link scade il:".into()),
                        button: Some("Imposta password".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    ja: VarsTemplate {
                        subject: "新しいパスワードの設定".into(),
                        header: "新しいパスワードの設定 -".into(),
                        text: None,
                        click_link: Some("下のリンクをクリックして、パスワードの設定画面を開いてください。".into()),
                        validity: Some("このリンクは、安全のため短い時間だけ有効です。".into()),
                        expires: Some("リンクの有効期限:".into()),
                        button: Some("パスワードを設定する".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    ko: VarsTemplate
                    {
                        subject: "새 비밀번호".into(),
                        header: "새 비밀번호를 설정해 주세요:".into(),
                        text: None,
                        click_link: Some("비밀번호 입력창으로 이동하려면, 아래의 링크를 클릭해 주세요."
                                .into()),
                        validity: Some("이 링크는 보안상의 이유로 짧은 시간 동안에만 유효합니다.".into()),
                        expires: Some("링크 만료일:".into()),
                        button: Some("비밀번호 설정".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    nb: VarsTemplate
                    {
                        subject: "Ny passord".into(),
                        header: "Ny passord for".into(),
                        text: None,
                        click_link: Some("Klikk på lenken under for å sette et nytt passord.".into()),
                        validity: Some("Denne lenken er kun gyldig i en kort periode av sikkerhetsgrunner."
                                .into()),
                        expires: Some("Lenken gyldig til:".into()),
                        button: Some("Sett passord".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    nl: VarsTemplate
                    {
                        subject: "Nieuw wachtwoord".into(),
                        header: "Nieuw wachtwoord voor".into(),
                        text: None,
                        click_link: Some("Klik op de onderstaande link om een nieuw wachtwoord in te stellen."
                                .into()),
                        validity: Some("Deze link is om veiligheidsredenen slechts korte tijd geldig."
                                .into()),
                        expires: Some("Link geldig tot:".into()),
                        button: Some("Wachtwoord instellen".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    pl: VarsTemplate
                    {
                        subject: "Nowe hasło".into(),
                        header: "Nowe hasło dla".into(),
                        text: None,
                        click_link: Some("Kliknij poniższy link, aby przejść do formularza ustawienia hasła."
                                .into()),
                        validity:
                        Some("Ze względów bezpieczeństwa ten link jest ważny tylko przez krótki czas."
                                .into()),
                        expires: Some("Link wygasa:".into()),
                        button: Some("Ustaw hasło".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    pt: VarsTemplate {
                        subject: "Nova palavra-passe".into(),
                        header: "Nova palavra-passe para".into(),
                        text: None,
                        click_link: Some("Clique na ligação abaixo para aceder ao formulário da palavra-passe.".into()),
                        validity: Some("Por motivos de segurança, esta ligação só é válida durante um curto período de tempo.".into()),
                        expires: Some("A ligação expira em:".into()),
                        button: Some("Definir palavra-passe".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    ru: VarsTemplate
                    {
                        subject: "Новый пароль".into(),
                        header: "Новый пароль для".into(),
                        text: None,
                        click_link:
                        Some("Нажмите на ссылку ниже, чтобы перейти к форме установки пароля."
                                .into()),
                        validity:
                        Some("Из соображений безопасности эта ссылка действительна только в течение короткого времени."
                                .into()),
                        expires: Some("Ссылка действительна до:".into()),
                        button: Some("Установить пароль".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    uk: VarsTemplate
                    {
                        subject: "Новий пароль".into(),
                        header: "Новий пароль для".into(),
                        text: None,
                        click_link:
                        Some("Натисніть посилання нижче, щоб перейти до форми встановлення пароля."
                                .into()),
                        validity:
                        Some("З міркувань безпеки це посилання дійсне лише протягом короткого часу."
                                .into()),
                        expires: Some("Посилання дійсне до:".into()),
                        button: Some("Встановити пароль".into()),
                        footer: None,
                        button_text_request_new: None,
                    },
                    zhhans: VarsTemplate
                    {
                        subject: "新密码".into(),
                        header: "新密码".into(),
                        text: None,
                        click_link: Some("点击下方链接以打开密码设置表单。".into()),
                        validity: Some("出于安全考虑，此链接仅在短时间内有效。".into()),
                        expires: Some("链接过期时间：".into()),
                        button: Some("设置密码".into()),
                        footer: None,
                        button_text_request_new: None,

                    },
                },
                password_reset: VarsTemplatesLanguages {
                    cs: VarsTemplate {
                        subject: "Žádost o obnovení hesla".into(),
                        header: "Žádost o obnovení hesla –".into(),
                        text: None,
                        click_link: Some("Kliknutím na odkaz níže přejdete k obnovení hesla.".into()),
                        validity: Some("Z bezpečnostních důvodů platí odkaz jen krátkou dobu.".into()),
                        expires: Some("Odkaz platí do:".into()),
                        button: Some("Obnovit heslo".into()),
                        footer: Some("Pokud odkaz vypršel, můžete si vyžádat nový.".into()),
                        button_text_request_new: Some("Vyžádat nový odkaz".into()),
                    },
                    de: VarsTemplate {
                        subject: "Passwort Reset angefordert".into(),
                        header: "Passwort Reset angefordert für".into(),
                        text: None,
                        click_link: Some("Für den Passwort Reset den unten stehenden Link nutzen."
                                .into()),
                        validity: Some("Dieser Link ist aus Sicherheitsgründen nur für kurze Zeit gültig."
                                .into()),
                        expires: Some("Link gültig bis:".into()),
                        button: Some("Passwort Zurücksetzen".into()),
                        footer: Some(
                            "Sollte der Link abgelaufen sein, kann ein neuer angefordert werden."
                                    .into(),
                        ),
                        button_text_request_new: Some("Neuen Link Anfordern".into()),
                    },
                    en: VarsTemplate {
                        subject: "Password Reset Request".into(),
                        header: "Password reset request for".into(),
                        text: None,
                        click_link:
                        Some("Click the link below to get forwarded to the password request form.".into()),
                        validity:
                        Some("This link is only valid for a short period of time for security reasons."
                                .into()),
                        expires: Some("Link expires:".into()),
                        button: Some("Reset Password".into()),
                        footer: Some("If this link has expired, you can request a new one.".into()),
                        button_text_request_new: Some("Request New Link".into()),
                    },
                    es: VarsTemplate {
                        subject: "Solicitud de restablecimiento de contraseña".into(),
                        header: "Solicitud de restablecimiento de contraseña para".into(),
                        text: None,
                        click_link: Some("Haga clic en el enlace de abajo para acceder al formulario de restablecimiento de contraseña.".into()),
                        validity: Some("Por motivos de seguridad, este enlace solo es válido durante un breve período de tiempo.".into()),
                        expires: Some("El enlace caduca el:".into()),
                        button: Some("Restablecer contraseña".into()),
                        footer: Some("Si este enlace ha caducado, puede solicitar uno nuevo.".into()),
                        button_text_request_new: Some("Solicitar nuevo enlace".into()),
                    },
                    fr: VarsTemplate {
                        subject: "Demande de réinitialisation du mot de passe".into(),
                        header: "Demande de réinitialisation du mot de passe pour".into(),
                        text: None,
                        click_link:
                        Some("Cliquez sur le lien ci-dessous pour être redirigé vers le formulaire de demande de mot de passe.".into()),
                        validity:
                        Some("Ce lien n'est valable que pendant une courte période pour des raisons de sécurité.".into()),
                        expires: Some("Le lien expire :".into()),
                        button: Some("Réinitialiser le mot de passe".into()),
                        footer: Some("Si ce lien a expiré, vous pouvez en demander un nouveau.".into()),
                        button_text_request_new: Some("Demander un nouveau lien".into()),
                    },
                    it: VarsTemplate {
                        subject: "Richiesta di reimpostazione della password".into(),
                        header: "Richiesta di reimpostazione della password per".into(),
                        text: None,
                        click_link: Some("Apri il link qui sotto per reimpostare la password.".into()),
                        validity: Some("Per motivi di sicurezza, il link è valido solo per un breve periodo.".into()),
                        expires: Some("Il link scade il:".into()),
                        button: Some("Reimposta password".into()),
                        footer: Some("Se il link è scaduto, puoi richiederne uno nuovo.".into()),
                        button_text_request_new: Some("Richiedi un nuovo link".into()),
                    },
                    ja: VarsTemplate {
                        subject: "パスワードリセットのご依頼".into(),
                        header: "パスワードリセットのご依頼 -".into(),
                        text: None,
                        click_link: Some("下のリンクをクリックして、パスワードのリセット画面を開いてください。".into()),
                        validity: Some("このリンクは、安全のため短い時間だけ有効です。".into()),
                        expires: Some("リンクの有効期限:".into()),
                        button: Some("パスワードをリセットする".into()),
                        footer: Some("リンクの有効期限が切れている場合は、新しいリンクを依頼できます。".into()),
                        button_text_request_new: Some("新しいリンクを依頼する".into()),
                    },
                    ko: VarsTemplate {
                        subject: "비밀번호 초기화 요청".into(),
                        header: "비밀번호 초기화 요청:".into(),
                        text: None,
                        click_link:
                        Some("비밀번호 초기화 요청 창으로 이동하려면, 아래의 링크를 클릭해 주세요."
                                .into()),
                        validity: Some("이 링크는 보안상의 이유로 짧은 시간 동안에만 유효합니다.".into()),
                        expires: Some("링크 만료일:".into()),
                        button: Some("비밀번호 초기화".into()),
                        footer: Some("If this link has expired, you can request a new one.".into()),
                        button_text_request_new: Some("Request New Link".into()),

                    },
                    nb: VarsTemplate {
                        subject: "Passordtilbakestilling etterspurt".into(),
                        header: "Passordtilbakestilling etterspurt for".into(),
                        text: None,
                        click_link: Some("Klikk på lenken under for å tilbakestille passordet.".into()),
                        validity: Some("Denne lenken er kun gyldig i en kort periode av sikkerhetsgrunner."
                                .into()),
                        expires: Some("Lenken utløper:".into()),
                        button: Some("Tilbakestill passord".into()),
                        footer: Some("Hvis lenken har utløpt, kan du be om en ny.".into()),
                        button_text_request_new: Some("Be om ny lenke".into()),
                    },
                    nl: VarsTemplate {
                        subject: "Wachtwoordreset aangevraagd".into(),
                        header: "Wachtwoordreset aangevraagd voor".into(),
                        text: None,
                        click_link: Some("Klik op de onderstaande link om uw wachtwoord te resetten.".into()),
                        validity: Some("Deze link is om veiligheidsredenen slechts korte tijd geldig."
                                .into()),
                        expires: Some("Link vervalt:".into()),
                        button: Some("Wachtwoord resetten".into()),
                        footer: Some("Als deze link is verlopen, kunt u een nieuwe aanvragen.".into()),
                        button_text_request_new: Some("Nieuwe link aanvragen".into()),
                    },
                    pl: VarsTemplate {
                        subject: "Prośba o reset hasła".into(),
                        header: "Prośba o reset hasła dla".into(),
                        text: None,
                        click_link:
                        Some("Kliknij poniższy link, aby przejść do formularza resetu hasła.".into()),
                        validity:
                        Some("Ze względów bezpieczeństwa ten link jest ważny tylko przez krótki czas."
                                .into()),
                        expires: Some("Link wygasa:".into()),
                        button: Some("Zresetuj hasło".into()),
                        footer: Some("Jeśli ten link wygasł, możesz poprosić o nowy.".into()),
                        button_text_request_new: Some("Poproś o nowy link".into()),
                    },
                    pt: VarsTemplate {
                        subject: "Pedido de redefinição da palavra-passe".into(),
                        header: "Pedido de redefinição da palavra-passe para".into(),
                        text: None,
                        click_link: Some("Clique na ligação abaixo para aceder ao formulário de redefinição da palavra-passe.".into()),
                        validity: Some("Por motivos de segurança, esta ligação só é válida durante um curto período de tempo.".into()),
                        expires: Some("A ligação expira em:".into()),
                        button: Some("Redefinir palavra-passe".into()),
                        footer: Some("Se esta ligação tiver expirado, pode pedir uma nova.".into()),
                        button_text_request_new: Some("Pedir nova ligação".into()),
                    },
                    ru: VarsTemplate {
                        subject: "Запрос на сброс пароля".into(),
                        header: "Запрос на сброс пароля для".into(),
                        text: None,
                        click_link: Some("Нажмите на ссылку ниже, чтобы перейти к форме сброса пароля."
                                .into()),
                        validity:
                        Some("Из соображений безопасности эта ссылка действительна только в течение короткого времени."
                                .into()),
                        expires: Some("Ссылка действительна до:".into()),
                        button: Some("Сбросить пароль".into()),
                        footer: Some(
                            "Если срок действия ссылки истёк, вы можете запросить новую.".into(),
                        ),
                        button_text_request_new: Some("Запросить новую ссылку".into()),
                    },
                    uk: VarsTemplate {
                        subject: "Запит на скидання пароля".into(),
                        header: "Запит на скидання пароля для".into(),
                        text: None,
                        click_link: Some("Натисніть посилання нижче, щоб перейти до форми скидання пароля."
                                .into()),
                        validity:
                        Some("З міркувань безпеки це посилання дійсне лише протягом короткого часу."
                                .into()),
                        expires: Some("Посилання дійсне до:".into()),
                        button: Some("Скинути пароль".into()),
                        footer: Some(
                            "Якщо термін дії посилання минув, ви можете запросити нове.".into(),
                        ),
                        button_text_request_new: Some("Запросити нове посилання".into()),
                    },
                    zhhans: VarsTemplate {
                        subject: "密码重置请求".into(),
                        header: "密码重置请求：".into(),
                        text: None,
                        click_link: Some("点击下方链接以打开密码重置表单。".into()),
                        validity: Some("出于安全考虑，此链接仅在短时间内有效。".into()),
                        expires: Some("链接过期时间".into()),
                        button: Some("重置密码".into()),
                        footer: Some("If this link has expired, you can request a new one.".into()),
                        button_text_request_new: Some("Request New Link".into()),
                    },
                },
                email_registered_already: VarsTemplatesLanguages {
                    cs: VarsTemplate {
                        subject: "E-mail je již registrován".into(),
                        header: "E-mail je již registrován – ".into(),
                        text: Some(r"Někdo se pokusil zaregistrovat nový účet s vaší e-mailovou adresou,
ačkoli účet s touto adresou již existuje. Pokud jste to byli vy a šlo o omyl,
můžete tuto zprávu ignorovat. Pokud jste zapomněli heslo, můžete si ho
obnovit pomocí odkazu níže.
Pokud jste se registrovat nepokoušeli, nemusíte se obávat.
Váš účet nebyl napaden a žádná data neunikla.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Vyžádat odkaz na obnovení hesla".into()),
                    },
                    de: VarsTemplate {
                        subject: "E-Mail bereits registriert".into(),
                        header: "E-Mail bereits registriert - ".into(),
                        text: Some(r"Es wurde versucht einen neuen Account mit dieser E-Mail Adresse zu registrieren,
während diese Adresse bereits registriert war. Falls dies ein Fehler war, kann diese
E-Mail ignoriert werden. Sollte jedoch das Passwort verloren gegangen sein und ein
neues wird benötigt, so kann der unten stehende Link dafür genutzt werden.
Falls diese Nachricht durch jemand Anderen ausgelöst wurde - keine Sorge, der Account
ist sicher und es gab keinerlei Datenlecks.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Passwort-Zurücksetzen Link anfordern".into()),
                    },
                    en: VarsTemplate {
                        subject: "E-Mail registered already".into(),
                        header: "E-Mail registered already - ".into(),
                        text: Some(r"Someone tried to register a new account with your E-Mail address
while an account exists already. If that was you, and it was a mistake, you
can ignore this message. However, if you forgot your password, you can use
the link below to reset it.
If it was not you trying to register the new account - no need to worry.
Your account has not been compromised and no data was leaked.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Request password reset Link".into()),
                    },
                    es: VarsTemplate {
                        subject: "Correo electrónico ya registrado".into(),
                        header: "Correo electrónico ya registrado - ".into(),
                        text: Some(r"Alguien ha intentado registrar una cuenta nueva con su dirección de correo electrónico,
pero ya existe una cuenta con esa dirección. Si fue usted y se trató de un error,
puede ignorar este mensaje. Sin embargo, si ha olvidado su contraseña, puede usar
el enlace de abajo para restablecerla.
Si no fue usted quien intentó registrar la nueva cuenta, no se preocupe.
Su cuenta no se ha visto comprometida y no se ha filtrado ningún dato.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Solicitar enlace para restablecer la contraseña".into()),
                    },
                    fr: VarsTemplate {
                        subject: "e-mail déjà enregistré".into(),
                        header: "e-mail déjà enregistré - ".into(),
                        text: Some(r"Quelqu'un a essayé d'enregistrer un nouveau compte avec votre adresse e-mail
alors qu'un compte existe déjà. Si c'était vous et que c'était une erreur, vous pouvez ignorer ce message.
Cependant, si vous avez oublié votre mot de passe,
vous pouvez utiliser le lien ci-dessous pour le réinitialiser.
Si ce n'est pas vous qui essayez d'enregistrer le nouveau compte, ne vous inquiétez pas.
Votre compte n'a pas été compromis et aucune donnée n'a été divulguée.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Demander un lien de réinitialisation du mot de passe".into()),
                    },
                    it: VarsTemplate {
                        subject: "Indirizzo email già registrato".into(),
                        header: "Indirizzo email già registrato –".into(),
                        text: Some(r"Qualcuno ha provato a registrare un nuovo account con il tuo indirizzo email,
ma esiste già un account associato a questo indirizzo. Se sei stato tu e si è
trattato di un errore, puoi ignorare questo messaggio. Se hai dimenticato la
password, puoi reimpostarla usando il link qui sotto.
Se non hai richiesto tu la registrazione, il tuo account è al sicuro e nessun
dato è stato divulgato.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Richiedi un link per reimpostare la password".into()),
                    },
                    ja: VarsTemplate {
                        subject: "このメールアドレスは登録済みです".into(),
                        header: "このメールアドレスは登録済みです -".into(),
                        text: Some(r"すでにアカウントがあるメールアドレスで、新しいアカウントの登録が試みられました。
ご自身の操作ミスであれば、このメッセージは無視してかまいません。
パスワードを忘れた場合は、下のリンクからリセットできます。
ご自身による登録でない場合も、心配はいりません。
アカウントは侵害されておらず、情報も漏れていません。".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("パスワードリセットのリンクを依頼する".into()),
                    },
                    ko: VarsTemplate {
                        subject: "E-Mail registered already".into(),
                        header: "E-Mail registered already - ".into(),
                        text: Some(r"Someone tried to register a new account with your E-Mail address
while an account exists already. If that was you, and it was a mistake, you
can ignore this message. However, if you forgot your password, you can use
the link below to reset it.
If it was not you trying to register the new account - no need to worry.
Your account has not been compromised and no data was leaked.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Request password reset Link".into()),
                    },
                    nb: VarsTemplate {
                        subject: "E-Mail registered already".into(),
                        header: "E-Mail registered already - ".into(),
                        text: Some(r"Someone tried to register a new account with your E-Mail address
while an account exists already. If that was you, and it was a mistake, you
can ignore this message. However, if you forgot your password, you can use
the link below to reset it.
If it was not you trying to register the new account - no need to worry.
Your account has not been compromised and no data was leaked.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Request password reset Link".into()),
                    },
                    nl: VarsTemplate {
                        subject: "E-Mail al geregistreerd".into(),
                        header: "E-Mail al geregistreerd - ".into(),
                        text: Some(r"Iemand heeft geprobeerd een nieuw account te registreren met uw e-mailadres,
terwijl er al een account bestaat. Als u dat zelf was en het een vergissing was, kunt u
dit bericht negeren. Als u echter uw wachtwoord bent vergeten, kunt u
de onderstaande link gebruiken om het te resetten.
Als u zelf niet probeerde een nieuw account te registreren - geen zorgen.
Uw account is niet gecompromitteerd en er zijn geen gegevens gelekt.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Wachtwoordreset link aanvragen".into()),
                    },
                    pl: VarsTemplate {
                        subject: "Adres e-mail jest już zarejestrowany".into(),
                        header: "Adres e-mail jest już zarejestrowany - ".into(),
                        text: Some(r"Ktoś próbował założyć nowe konto na Twój adres e-mail,
chociaż konto już istnieje. Jeśli to Ty i zrobiłeś to przez pomyłkę, możesz
zignorować tę wiadomość. Jeśli jednak nie pamiętasz hasła, możesz je zresetować
za pomocą poniższego linku.
Jeśli to nie Ty próbowałeś założyć nowe konto, nie musisz się martwić.
Twoje konto nie zostało naruszone i żadne dane nie wyciekły.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Poproś o link do resetu hasła".into()),
                    },
                    pt: VarsTemplate {
                        subject: "E-mail já registado".into(),
                        header: "E-mail já registado - ".into(),
                        text: Some(r"Alguém tentou registar uma nova conta com o seu endereço de e-mail,
mas já existe uma conta com este endereço. Se a tentativa foi sua e se tratou de um engano,
pode ignorar esta mensagem. No entanto, se se esqueceu da sua palavra-passe, pode usar
a ligação abaixo para a redefinir.
Se a tentativa de registo não foi sua, não precisa de se preocupar.
A sua conta não foi comprometida e nenhum dado foi divulgado.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Pedir ligação para redefinir a palavra-passe".into()),
                    },
                    ru: VarsTemplate {
                        subject: "E-Mail уже зарегистрирован".into(),
                        header: "E-Mail уже зарегистрирован - ".into(),
                        text: Some(r"Кто-то попытался зарегистрировать новый аккаунт с вашим адресом E-Mail,
в то время как аккаунт уже существует. Если это были вы и произошла ошибка,
можете проигнорировать это сообщение. Однако если вы забыли пароль, вы можете
воспользоваться ссылкой ниже для его сброса.
Если регистрацию пытался выполнить кто-то другой — не беспокойтесь.
Ваш аккаунт не был скомпрометирован и утечки данных не произошло.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Запросить ссылку для сброса пароля".into()),
                    },
                    uk: VarsTemplate {
                        subject: "E-Mail registered already".into(),
                        header: "E-Mail registered already - ".into(),
                        text: Some(r"Someone tried to register a new account with your E-Mail address
while an account exists already. If that was you, and it was a mistake, you
can ignore this message. However, if you forgot your password, you can use
the link below to reset it.
If it was not you trying to register the new account - no need to worry.
Your account has not been compromised and no data was leaked.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Request password reset Link".into()),
                    },
                    zhhans: VarsTemplate {
                        subject: "E-Mail registered already".into(),
                        header: "E-Mail registered already - ".into(),
                        text: Some(r"Someone tried to register a new account with your E-Mail address
while an account exists already. If that was you, and it was a mistake, you
can ignore this message. However, if you forgot your password, you can use
the link below to reset it.
If it was not you trying to register the new account - no need to worry.
Your account has not been compromised and no data was leaked.".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: Some("Request password reset Link".into()),
                    },
                },
                email_otp: VarsTemplatesLanguages {
                    cs: VarsTemplate {
                        subject: "Jednorázový kód".into(),
                        header: "Jednorázový kód –".into(),
                        text: Some("Váš jednorázový kód:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    de: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password für".into(),
                        text: Some("Das Einmalpasswort ist das Folgende:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    en: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    es: VarsTemplate {
                        subject: "Código de un solo uso".into(),
                        header: "Código de un solo uso para".into(),
                        text: Some("Su código de un solo uso es:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    fr: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    it: VarsTemplate {
                        subject: "Codice monouso".into(),
                        header: "Codice monouso per".into(),
                        text: Some("Il tuo codice monouso è:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    ja: VarsTemplate {
                        subject: "ワンタイムパスワード".into(),
                        header: "ワンタイムパスワード -".into(),
                        text: Some("ワンタイムパスワードは次のとおりです:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    ko: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    nb: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    nl: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    pl: VarsTemplate {
                        subject: "Hasło jednorazowe".into(),
                        header: "Hasło jednorazowe dla".into(),
                        text: Some("Twój kod OTP to:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    pt: VarsTemplate {
                        subject: "Código de utilização única".into(),
                        header: "Código de utilização única para".into(),
                        text: Some("O seu código de utilização única é:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    ru: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    uk: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                    zhhans: VarsTemplate {
                        subject: "One Time Password".into(),
                        header: "One Time Password for".into(),
                        text: Some("Your OTP is the following:".into()),
                        click_link: None,
                        validity: None,
                        expires: None,
                        button: None,
                        footer: None,
                        button_text_request_new: None,
                    },
                },
            },
            tls: VarsTls {
                cert_path: None,
                key_path: None,
                generate_self_signed: false,
                poll_watch_interval: None,
            },
            tos: VarsToS {
                accept_timeout: Duration::from_mins(15),
            },
            user_delete: VarsUserDelete {
                enable_self_delete: false,
            },
            user_pictures: VarsUserPictures {
                storage_type: "db".into(),
                path: "./pictures".into(),
                s3_url: None,
                bucket: None,
                region: None,
                s3_key: None,
                s3_secret: None,
                s3_path_style: true,
                upload_limit_mb: 10,
                public: false,
            },
            user_registration: VarsUserRegistration {
                enable: false,
                domain_restriction: HashSet::default(),
                domain_blacklist: Vec::default(),
                allow_open_redirect: false,
                post_reset_redirect_uri: None,
                reject_plus_subaddressing: false,
                reserved_names: default_reserved_names(),
                danger_reg_acc_init_immediate: false,
            },
            user_values: VarsUserValuesConfig {
                given_name: UserValueConfigValue::Required,
                family_name: UserValueConfigValue::Optional,
                birthdate: UserValueConfigValue::Optional,
                street: UserValueConfigValue::Optional,
                zip: UserValueConfigValue::Optional,
                city: UserValueConfigValue::Optional,
                country: UserValueConfigValue::Optional,
                phone: UserValueConfigValue::Optional,
                tz: UserValueConfigValue::Optional,
                revalidate_during_login: false,
                name_order_reverse: false,
                password_reset_redirect_timeout: 5,
                self_service_email_change_deny: false,
                preferred_username: VarsUserPreferredUsername {
                    preferred_username: UserValueConfigValue::Optional,
                    immutable: true,
                    blacklist: vec!["admin".into(), "administrator".into(), "root".into()],
                    pattern_html: "^[a-z][a-z0-9_\\-]{1,61}$".into(),
                    pattern_hint: None,
                    email_fallback: true,
                },
            },
            webauthn: VarsWebauthn {
                rp_id: String::default(),
                rp_origin: String::default(),
                rp_name: "Rauthy IAM".into(),
                req_exp: Duration::from_mins(1),
                data_exp: Duration::from_secs(90),
                renew_exp: Duration::from_hours(90 * 24),
                force_uv: false,
                no_password_exp: true,
                optimistic_attestation: false,
                force_passkey_cert_level: None,
                force_passkey_protection: None,
                force_passkey_attachment: None,
                passkey_reg_type: vec![PasskeyRegType::Default, PasskeyRegType::ResidentKey],
            },
            atproto: VarsAtproto {
                enable: false,
                auto_onboarding: false,
            },
            auth_providers: VarsAuthProviders {
                server_side_hint: false,
            },
        }
    }
}

impl Vars {
    pub async fn load(path_config: &str, path_secrets: String) -> (Self, hiqlite::NodeConfig) {
        let use_vault_config = env::var("USE_VAULT_CONFIG")
            .unwrap_or_else(|_| "false".to_string())
            .parse::<bool>()
            .expect("Cannot parse USE_VAULT_CONFIG as bool");
        let slf = Self::default();

        let config = if use_vault_config {
            match VaultConfig::load_config().await {
                Ok(config) => config,
                Err(err) => {
                    panic!("Cannot read config from Vault. {err}");
                }
            }
        } else {
            match fs::read_to_string(path_config).await {
                Ok(s) => s,
                // A config via env vars only is a valid setup, but only for the default path.
                // A file that was given explicitly, or exists but cannot be read, is an error.
                Err(err)
                    if err.kind() == std::io::ErrorKind::NotFound
                        && path_config == DEFAULT_CONFIG_PATH =>
                {
                    warn!("Cannot read config from {}: {:?}", path_config, err);
                    String::default()
                }
                Err(err) => {
                    panic!("Cannot read config from {path_config}: {err}");
                }
            }
        };

        Box::pin(Self::parse(slf, config, path_secrets)).await
    }

    async fn parse(
        mut slf: Vars,
        config: String,
        path_secrets: String,
    ) -> (Self, hiqlite::NodeConfig) {
        // Note: these inner parsers are very verbose, but they allow the upfront memory allocation
        // and memory fragmentation, after the quite big toml has been freed and the config stays
        // in static memory.
        // It will also be easier in the future to maybe add other config sources into the mix
        // and use something else as default very easily, like e.g. a config fetched from a Vault.

        let mut table = config
            .parse::<toml::Table>()
            .expect("Cannot parse Config TOML file");

        let mut secrets = Self::parse_secrets(&mut table, path_secrets);

        slf.parse_dev(&mut table);
        slf.parse_atproto(&mut table);
        slf.parse_auth_providers(&mut table);
        slf.parse_access(&mut table);
        slf.parse_clients_dashboard(&mut table);
        slf.parse_auth_headers(&mut table);
        slf.parse_backchannel_logout(&mut table);
        slf.parse_bootstrap(&mut table);
        slf.parse_consent(&mut table);
        slf.parse_cred_stuff(&mut table);
        slf.parse_database(&mut table, &mut secrets);
        slf.parse_device_grant(&mut table);
        slf.parse_dpop(&mut table);
        slf.parse_dynamic_clients(&mut table, &mut secrets);
        slf.parse_email(&mut table, &mut secrets);
        slf.parse_encryption(&mut table, &mut secrets);
        slf.parse_ephemeral_clients(&mut table);
        slf.parse_events(&mut table, &mut secrets);
        slf.parse_fedcm(&mut table);
        slf.parse_geo(&mut table, &mut secrets);
        slf.parse_hashing(&mut table);
        slf.parse_otp(&mut table);
        slf.parse_http_client(&mut table);
        slf.parse_i18n(&mut table);
        slf.parse_id_jag(&mut table);
        slf.parse_lifetimes(&mut table);
        slf.parse_ldap(&mut table);
        slf.parse_logging(&mut table);
        slf.parse_matrix(&mut table);
        slf.parse_metrics(&mut table, &mut secrets);
        slf.parse_mfa(&mut table);
        slf.parse_pam(&mut table);
        slf.parse_pow(&mut table);
        slf.parse_ssf(&mut table);
        slf.parse_scim(&mut table);
        slf.parse_server(&mut table);
        slf.parse_sponsor(&mut table);
        slf.parse_suspicious_requests(&mut table);
        slf.parse_templates(&mut table);
        slf.parse_tls(&mut table);
        slf.parse_tos(&mut table);
        slf.parse_user_delete(&mut table);
        slf.parse_user_pictures(&mut table, &mut secrets);
        slf.parse_user_registration(&mut table);
        slf.parse_user_values(&mut table);
        slf.parse_webauthn(&mut table);

        let node_config = slf.parse_hiqlite_config(&mut table, secrets).await;
        slf.resolve_bootstrap_generated_secrets_file(&node_config);

        check_table_empty(&table, "<root>");

        (slf, node_config)
    }

    fn parse_secrets(table: &mut toml::Table, path_secrets_file: String) -> RauthySecrets {
        // When we allow overwriting the default startup arg via config, the location of the file
        // can be managed in version control and does not need an adjustment to the service def
        // on each node.
        // -> `secrets_file` at the root of the config always has the higher priority
        if let Some(path) = t_str(table, "", "secrets_file", "SECRETS_FILE") {
            RauthySecrets::read_or_default(path)
        } else {
            RauthySecrets::read_or_default(path_secrets_file)
        }
    }

    fn parse_dev(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "dev");

        if let Some(v) = t_bool(&mut table, "dev", "dev_mode", "DEV_MODE") {
            self.dev.dev_mode = v;
        }
        if let Some(v) = t_bool(&mut table, "dev", "dpop_http", "DEV_DPOP_HTTP") {
            self.dev.dpop_http = v;
        }
        if let Some(v) = t_bool(&mut table, "dev", "insecure_cookie", "HQL_INSECURE_COOKIE") {
            self.dev.insecure_cookie = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "dev",
            "provider_callback_url",
            "DEV_MODE_PROVIDER_CALLBACK_URL",
        ) {
            self.dev.provider_callback_url = Some(v);
        }

        check_table_empty(&table, "dev");
    }

    fn parse_auth_providers(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "auth_providers");

        if let Some(v) = t_bool(
            &mut table,
            "auth_providers",
            "server_side_hint",
            "AUTH_PROVIDERS_SERVER_SIDE_HINT",
        ) {
            self.auth_providers.server_side_hint = v;
        }

        check_table_empty(&table, "auth_providers");
    }

    fn parse_atproto(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "atproto");

        if let Some(v) = t_bool(&mut table, "atproto", "enable", "ATPROTO_ENABLE") {
            self.atproto.enable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "atproto",
            "auto_onboarding",
            "ATPROTO_AUTO_ONBOARDING",
        ) {
            self.atproto.auto_onboarding = v;
        }

        check_table_empty(&table, "atproto");
    }

    fn parse_access(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "access");

        if let Some(v) = t_bool(&mut table, "access", "userinfo_strict", "USERINFO_STRICT") {
            self.access.userinfo_strict = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "danger_disable_introspect_auth",
            "DANGER_DISABLE_INTROSPECT_AUTH",
        ) {
            self.access.danger_disable_introspect_auth = v;
        }
        if let Some(v) = t_bool(&mut table, "access", "rfc_8252_enable", "RFC_8252_ENABLE") {
            self.access.rfc_8252_enable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "disable_refresh_token_nbf",
            "DISABLE_REFRESH_TOKEN_NBF",
        ) {
            self.access.disable_refresh_token_nbf = v;
        }
        if let Some(v) = t_bool(&mut table, "access", "sec_header_block", "SEC_HEADER_BLOCK") {
            self.access.sec_header_block = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "session_validate_ip",
            "SESSION_VALIDATE_IP",
        ) {
            self.access.session_validate_ip = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "password_reset_cookie_binding",
            "PASSWORD_RESET_COOKIE_BINDING",
        ) {
            self.access.password_reset_cookie_binding = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "access",
            "peer_ip_header_name",
            "PEER_IP_HEADER_NAME",
        ) {
            self.access.peer_ip_header_name = Some(v);
        }
        if let Some(v) = t_str(&mut table, "access", "cookie_mode", "COOKIE_MODE") {
            self.access.cookie_mode = CookieMode::from(v.as_str());
        }
        if let Some(v) = t_bool(&mut table, "access", "cookie_set_path", "COOKIE_SET_PATH") {
            self.access.cookie_set_path = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "client_credentials_map_sub",
            "CLIENT_CREDENTIALS_MAP_SUB",
        ) {
            self.access.client_credentials_map_sub = v;
        }
        if let Some(v) = t_u32(&mut table, "access", "token_len_limit", "TOKEN_LEN_LIMIT") {
            self.access.token_len_limit = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "pqc_signatures_enabled",
            "PQC_SIGNATURES_ENABLED",
        ) {
            self.access.pqc_signatures_enabled = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "token_revoke_on_logout",
            "TOKEN_REVOKE_ON_LOGOUT",
        ) {
            self.access.token_revoke_on_logout = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "token_revoke_device_tokens",
            "TOKEN_REVOKE_DEVICE_TOKENS",
        ) {
            self.access.token_revoke_device_tokens = v;
        }
        if let Some(v) = t_bool(&mut table, "access", "whoami_headers", "WHOAMI_HEADERS") {
            self.access.whoami_headers = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "admin_button_hide",
            "ADMIN_BUTTON_HIDE",
        ) {
            self.access.admin_button_hide = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "password_reset_link_always",
            "PASSWORD_RESET_LINK_ALWAYS",
        ) {
            self.access.password_reset_link_always = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "access",
            "redirect_root_to_account",
            "REDIRECT_ROOT_TO_ACCOUNT",
        ) {
            self.access.redirect_root_to_account = v;
        }

        // [access.admin]
        let mut admin = t_table(&mut table, "admin");
        if let Some(ranges) = t_str_vec(
            &mut admin,
            "access.admin",
            "cidr_allowlist",
            "ADMIN_CIDR_ALLOWLIST",
        ) {
            self.access.admin.cidr_allowlist = CidrLookup::from_cidrs(ranges.iter().map(|range| {
                Cidr::from_str(range.trim()).unwrap_or_else(|err| {
                    panic!("Cannot parse access.admin.cidr_allowlist entry '{range}': {err}")
                })
            }));
        }
        if let Some(codes) = t_str_vec(
            &mut admin,
            "access.admin",
            "country_allowlist",
            "ADMIN_COUNTRY_ALLOWLIST",
        ) {
            self.access.admin.country_allowlist =
                parse_country_code_set(&codes, "access.admin.country_allowlist");
        }
        if let Some(v) = t_bool(
            &mut admin,
            "access.admin",
            "country_block_unknown",
            "ADMIN_COUNTRY_BLOCK_UNKNOWN",
        ) {
            self.access.admin.country_block_unknown = v;
        }
        check_table_empty(&admin, "access.admin");

        check_table_empty(&table, "access");
    }

    fn parse_clients_dashboard(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "clients_dashboard");

        if let Some(v) = t_bool(
            &mut table,
            "clients_dashboard",
            "disable",
            "CLIENTS_DASHBOARD_DISABLE",
        ) {
            self.clients_dashboard.disable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "clients_dashboard",
            "session_guard",
            "CLIENTS_DASHBOARD_SESSION_GUARD",
        ) {
            self.clients_dashboard.session_guard = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "clients_dashboard",
            "root_redirect",
            "CLIENTS_DASHBOARD_ROOT_REDIRECT",
        ) {
            self.clients_dashboard.root_redirect = v;
        }

        check_table_empty(&table, "clients_dashboard");
    }

    fn parse_auth_headers(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "auth_headers");

        if let Some(v) = t_bool(&mut table, "auth_headers", "enable", "AUTH_HEADERS_ENABLE") {
            self.auth_headers.enable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "auth_headers",
            "enable_pref_username",
            "AUTH_HEADERS_ENABLE_PREF_USERNAME",
        ) {
            self.auth_headers.enable_pref_username = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "auth_headers",
            "percent_encode",
            "AUTH_HEADERS_PERCENT_ENCODE",
        ) {
            self.auth_headers.percent_encode = v;
        }

        if let Some(v) = t_str(&mut table, "auth_headers", "user", "AUTH_HEADER_USER") {
            self.auth_headers.user = v.into();
        }
        if let Some(v) = t_str(&mut table, "auth_headers", "roles", "AUTH_HEADER_ROLES") {
            self.auth_headers.roles = v.into();
        }
        if let Some(v) = t_str(&mut table, "auth_headers", "groups", "AUTH_HEADER_GROUPS") {
            self.auth_headers.groups = v.into();
        }
        if let Some(v) = t_str(&mut table, "auth_headers", "email", "AUTH_HEADER_EMAIL") {
            self.auth_headers.email = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "auth_headers",
            "email_verified",
            "AUTH_HEADER_EMAIL_VERIFIED",
        ) {
            self.auth_headers.email_verified = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "auth_headers",
            "family_name",
            "AUTH_HEADER_FAMILY_NAME",
        ) {
            self.auth_headers.family_name = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "auth_headers",
            "given_name",
            "AUTH_HEADER_GIVEN_NAME",
        ) {
            self.auth_headers.given_name = v.into();
        }
        if let Some(v) = t_str(&mut table, "auth_headers", "mfa", "AUTH_HEADER_MFA") {
            self.auth_headers.mfa = v.into();
        }

        if let Some(v) = t_str(
            &mut table,
            "auth_headers",
            "preferred_username",
            "AUTH_HEADER_PREF_USERNAME",
        ) {
            self.auth_headers.preferred_username = v.into();
        }

        check_table_empty(&table, "auth_headers");
    }

    fn parse_backchannel_logout(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "backchannel_logout");

        if let Some(v) = t_u16(
            &mut table,
            "backchannel_logout",
            "retry_count",
            "BACKCHANNEL_LOGOUT_RETRY_COUNT",
        ) {
            self.backchannel_logout.retry_count = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "backchannel_logout",
            "danger_allow_http",
            "BACKCHANNEL_DANGER_ALLOW_HTTP",
        ) {
            self.backchannel_logout.danger_allow_http = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "backchannel_logout",
            "danger_allow_insecure",
            "BACKCHANNEL_DANGER_ALLOW_INSECURE",
        ) {
            self.backchannel_logout.danger_allow_insecure = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "backchannel_logout",
            "token_lifetime",
            "LOGOUT_TOKEN_LIFETIME",
        ) {
            self.backchannel_logout.token_lifetime = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "backchannel_logout",
            "allow_clock_skew",
            "LOGOUT_TOKEN_ALLOW_CLOCK_SKEW",
        ) {
            self.backchannel_logout.allow_clock_skew = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "backchannel_logout",
            "allowed_token_lifetime",
            "LOGOUT_TOKEN_ALLOWED_LIFETIME",
        ) {
            self.backchannel_logout.allowed_token_lifetime = v;
        }

        check_table_empty(&table, "backchannel_logout");
    }

    fn parse_bootstrap(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "bootstrap");

        if let Some(v) = t_str(
            &mut table,
            "bootstrap",
            "admin_email",
            "BOOTSTRAP_ADMIN_EMAIL",
        ) {
            self.bootstrap.admin_email = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "bootstrap",
            "password_plain",
            "BOOTSTRAP_ADMIN_PASSWORD_PLAIN",
        ) {
            self.bootstrap.password_plain = Some(v);
        }
        if let Some(v) = t_str(
            &mut table,
            "bootstrap",
            "password_argon2id",
            "BOOTSTRAP_ADMIN_PASSWORD_ARGON2ID",
        ) {
            self.bootstrap.password_argon2id = Some(v);
        }
        if let Some(v) = t_str(&mut table, "bootstrap", "api_key", "BOOTSTRAP_API_KEY") {
            self.bootstrap.api_key = Some(v);
        }
        if let Some(v) = t_str(
            &mut table,
            "bootstrap",
            "api_key_secret",
            "BOOTSTRAP_API_KEY_SECRET",
        ) {
            self.bootstrap.api_key_secret = Some(v);
        }
        if let Some(v) = t_str(&mut table, "bootstrap", "bootstrap_dir", "BOOTSTRAP_DIR") {
            self.bootstrap.bootstrap_dir = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "bootstrap",
            "generated_secrets_file",
            "BOOTSTRAP_GENERATED_SECRETS_FILE",
        ) {
            self.bootstrap.generated_secrets_file = v.into();
        }
        if let Some(v) = t_duration(
            &mut table,
            "bootstrap",
            "generated_secrets_ttl",
            "BOOTSTRAP_GENERATED_SECRETS_TTL",
        ) {
            self.bootstrap.generated_secrets_ttl = v;
        }
        if let Some(v) = t_bool(&mut table, "bootstrap", "reconcile", "BOOTSTRAP_RECONCILE") {
            self.bootstrap.reconcile = v;
        }

        check_table_empty(&table, "bootstrap");
    }

    fn resolve_bootstrap_generated_secrets_file(&mut self, node_config: &NodeConfig) {
        if self.bootstrap.generated_secrets_file.is_empty() {
            self.bootstrap.generated_secrets_file =
                generated_secrets::default_file_path(&node_config.data_dir).into();
        }
    }

    fn parse_consent(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "consent");

        if let Some(v) = t_bool(&mut table, "consent", "enable", "CONSENT_ENABLE") {
            self.consent.enable = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "consent",
            "content_cache_ttl",
            "CONSENT_CONTENT_CACHE_TTL",
        ) {
            if v.is_zero() {
                panic!("`consent.content_cache_ttl` must be at least 1s");
            }
            self.consent.content_cache_ttl = v;
        }

        if let Some(value) = table.remove("sources") {
            let Value::Array(arr) = value else {
                panic!("{}", err_t("sources", "consent", "Array"));
            };
            for entry in arr {
                let Value::Table(mut table) = entry else {
                    panic!("{}", err_t("<entry>", "consent.sources", "Table"));
                };

                let resource = t_str(&mut table, "consent.sources", "resource", "")
                    .expect("`resource` is mandatory for `[[consent.sources]]`");
                let source = t_str(&mut table, "consent.sources", "source", "")
                    .expect("`source` is mandatory for `[[consent.sources]]`");
                let name = t_str(&mut table, "consent.sources", "name", "")
                    .expect("`name` is mandatory for `[[consent.sources]]`");
                check_table_empty(&table, "consent.sources");

                let entry = match VarsConsentSource::new(resource, &source, name) {
                    Ok(entry) => entry,
                    Err(err) => panic!("Invalid `[[consent.sources]]`: {err}"),
                };
                match self.consent.sources.entry(entry.resource.clone()) {
                    btree_map::Entry::Vacant(slot) => {
                        slot.insert(entry);
                    }
                    btree_map::Entry::Occupied(slot) => panic!(
                        "Invalid `[[consent.sources]]`: duplicate `resource` '{}'",
                        slot.key()
                    ),
                }
            }
        }

        check_table_empty(&table, "consent");
    }

    fn parse_cred_stuff(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "cred_stuff_detection");

        if let Some(v) = t_bool(
            &mut table,
            "cred_stuff_detection",
            "enable",
            "CRED_STUFF_ENABLE",
        ) {
            self.cred_stuff_detect.enable = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "cred_stuff_detection",
            "blacklist_duration",
            "CRED_STUFF_BLACKLIST_DUR",
        ) {
            self.cred_stuff_detect.blacklist_duration = v;
        }
        if let Some(v) = t_u32(
            &mut table,
            "cred_stuff_detection",
            "blacklist_threshold",
            "CRED_STUFF_BLACKLIST_THRES",
        ) {
            self.cred_stuff_detect.blacklist_threshold = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "cred_stuff_detection",
            "scan_window",
            "CRED_STUFF_SCAN_WINDOW",
        ) {
            self.cred_stuff_detect.scan_window = v;
        }

        check_table_empty(&table, "cred_stuff_detection");
    }

    fn parse_database(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "database");

        if let Some(v) = t_bool(&mut table, "database", "hiqlite", "HIQLITE") {
            self.database.hiqlite = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "database",
            "health_check_delay",
            "HEALTH_CHECK_DELAY",
        ) {
            self.database.health_check_delay = v;
        }

        if let Some(v) = t_str(&mut table, "database", "pg_host", "PG_HOST") {
            self.database.pg_host = Some(v);
        }
        if let Some(v) = t_u16(&mut table, "database", "pg_port", "PG_PORT") {
            self.database.pg_port = v;
        }
        if let Some(v) = t_str(&mut table, "database", "pg_user", "PG_USER") {
            if v == FROM_SECRETS {
                self.database.pg_user = mem::take(&mut secrets.database.pg_user);
            } else {
                self.database.pg_user = Some(v);
            }
        }
        if let Some(v) = t_str(&mut table, "database", "pg_password", "PG_PASSWORD") {
            if v == FROM_SECRETS {
                self.database.pg_password = mem::take(&mut secrets.database.pg_password);
            } else {
                self.database.pg_password = Some(v);
            }
        }
        if let Some(v) = t_str(&mut table, "database", "pg_db_name", "PG_DB_NAME") {
            self.database.pg_db_name = v.into();
        }
        if let Some(v) = t_str(&mut table, "database", "pg_tls", "PG_TLS") {
            self.database.pg_tls = match v.as_str() {
                "disable" => config::SslMode::Disable,
                "prefer" => config::SslMode::Prefer,
                "require" => config::SslMode::Require,
                _ => panic!("`pg_tls` must be one of: disable, prefer, require"),
            };
        }
        if let Some(v) = t_bool(
            &mut table,
            "database",
            "pg_tls_no_verify",
            "PG_TLS_NO_VERIFY",
        ) {
            self.database.pg_tls_no_verify = v;
        }
        if let Some(v) = t_str(&mut table, "database", "pg_tls_root_ca", "PG_TLS_ROOT_CA") {
            self.database.pg_tls_root_ca = Some(v);
        }
        if let Some(v) = t_u16(&mut table, "database", "pg_max_conn", "PG_MAX_CONN") {
            self.database.pg_max_conn = v;
        }

        if let Some(v) = t_str(&mut table, "database", "migrate_pg_host", "MIGRATE_PG_HOST") {
            self.database.migrate_pg_host = Some(v);
        }
        if let Some(v) = t_u16(&mut table, "database", "migrate_pg_port", "MIGRATE_PG_PORT") {
            self.database.migrate_pg_port = v;
        }
        if let Some(v) = t_str(&mut table, "database", "migrate_pg_user", "MIGRATE_PG_USER") {
            if v == FROM_SECRETS {
                self.database.migrate_pg_user = mem::take(&mut secrets.database.migrate_pg_user);
            } else {
                self.database.migrate_pg_user = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "database",
            "migrate_pg_password",
            "MIGRATE_PG_PASSWORD",
        ) {
            if v == FROM_SECRETS {
                self.database.migrate_pg_password =
                    mem::take(&mut secrets.database.migrate_pg_password);
            } else {
                self.database.migrate_pg_password = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "database",
            "migrate_pg_db_name",
            "MIGRATE_PG_DB_NAME",
        ) {
            self.database.migrate_pg_db_name = v.into();
        }

        if let Some(v) = t_duration(&mut table, "database", "sched_user_exp", "SCHED_USER_EXP") {
            self.database.sched_user_exp = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "database",
            "sched_user_exp_delete",
            "SCHED_USER_EXP_DELETE",
        ) {
            self.database.sched_user_exp_delete = Some(v);
        }

        check_table_empty(&table, "database");
    }

    fn parse_device_grant(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "device_grant");

        if let Some(v) = t_duration(
            &mut table,
            "device_grant",
            "code_lifetime",
            "DEVICE_GRANT_CODE_LIFETIME",
        ) {
            self.device_grant.code_lifetime = v;
        }
        if let Some(v) = t_u32(
            &mut table,
            "device_grant",
            "user_code_length",
            "DEVICE_GRANT_USER_CODE_LENGTH",
        ) {
            self.device_grant.user_code_length = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "device_grant",
            "rate_limit",
            "DEVICE_GRANT_RATE_LIMIT",
        ) {
            self.device_grant.rate_limit = Some(v);
        }
        if let Some(v) = t_duration(
            &mut table,
            "device_grant",
            "poll_interval",
            "DEVICE_GRANT_POLL_INTERVAL",
        ) {
            self.device_grant.poll_interval = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "device_grant",
            "refresh_token_lifetime",
            "DEVICE_GRANT_REFRESH_TOKEN_LIFETIME",
        ) {
            self.device_grant.refresh_token_lifetime = v;
        }

        check_table_empty(&table, "device_grant");
    }

    fn parse_dpop(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "dpop");

        if let Some(v) = t_bool(&mut table, "dpop", "force_nonce", "DPOP_FORCE_NONCE") {
            self.dpop.force_nonce = v;
        }
        if let Some(v) = t_duration(&mut table, "dpop", "nonce_exp", "DPOP_NONCE_EXP") {
            self.dpop.nonce_exp = v;
        }

        check_table_empty(&table, "dpop");
    }

    /// The config-time twin of `Client::validate_token_alg`: an algorithm with no key set would
    /// only fail at the first token request. `parse_access` must have run before, because the
    /// client-side gate reads the config `OnceLock`, which the config itself is still building.
    fn check_signing_alg(&self, alg: JwkKeyPairAlg, key: &str) {
        if matches!(alg, JwkKeyPairAlg::MlDsa87) {
            panic!("Invalid `{key}`: {alg} is validated only - Rauthy never signs with it");
        }
        if matches!(alg, JwkKeyPairAlg::MlDsa44 | JwkKeyPairAlg::MlDsa65)
            && !self.access.pqc_signatures_enabled
        {
            panic!(
                "Invalid `{key}`: {alg} signing is disabled - enable \
                `access.pqc_signatures_enabled` first"
            );
        }
    }

    fn parse_dynamic_clients(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "dynamic_clients");

        if let Some(v) = t_bool(
            &mut table,
            "dynamic_clients",
            "enable",
            "ENABLE_DYN_CLIENT_REG",
        ) {
            self.dynamic_clients.enable = v;
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "dynamic_clients",
            "allowed_scopes",
            "DYN_CLIENT_ALLOWED_SCOPES",
        ) {
            self.dynamic_clients.allowed_scopes = trimmed_scopes(v);
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "dynamic_clients",
            "default_scopes",
            "DYN_CLIENT_DEFAULT_SCOPES",
        ) {
            self.dynamic_clients.default_scopes = trimmed_scopes(v);
        }
        if let Some(v) = t_str(
            &mut table,
            "dynamic_clients",
            "reg_token",
            "DYN_CLIENT_REG_TOKEN",
        ) {
            if v == FROM_SECRETS {
                self.dynamic_clients.reg_token = mem::take(&mut secrets.dynamic_clients.reg_token);
            } else {
                self.dynamic_clients.reg_token = Some(v);
            }
        }
        if let Some(v) = t_duration(
            &mut table,
            "dynamic_clients",
            "default_token_lifetime",
            "DYN_CLIENT_DEFAULT_TOKEN_LIFETIME",
        ) {
            self.dynamic_clients.default_token_lifetime = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "dynamic_clients",
            "secret_auto_rotate",
            "DYN_CLIENT_SECRET_AUTO_ROTATE",
        ) {
            self.dynamic_clients.secret_auto_rotate = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "dynamic_clients",
            "cleanup_interval",
            "DYN_CLIENT_CLEANUP_INTERVAL",
        ) {
            self.dynamic_clients.cleanup_interval = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "dynamic_clients",
            "cleanup_threshold",
            "DYN_CLIENT_CLEANUP",
        ) {
            self.dynamic_clients.cleanup_threshold = v;
        }
        self.dynamic_clients.cleanup_inactive_threshold = t_duration(
            &mut table,
            "dynamic_clients",
            "cleanup_inactive_threshold",
            "DYN_CLIENT_CLEANUP_INACTIVE_THRESHOLD",
        );
        if let Some(v) = t_duration(
            &mut table,
            "dynamic_clients",
            "rate_limit_reg",
            "DYN_CLIENT_RATE_LIMIT_REG",
        ) {
            self.dynamic_clients.rate_limit_reg = v;
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "dynamic_clients",
            "allowed_resources",
            "DYN_CLIENT_ALLOWED_RESOURCES",
        ) {
            self.dynamic_clients.allowed_resources = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "dynamic_clients",
            "default_token_alg",
            "DYN_CLIENT_DEFAULT_TOKEN_ALG",
        ) {
            let alg = JwkKeyPairAlg::from_str(&v).unwrap_or_else(|_| {
                panic!("Invalid `dynamic_clients.default_token_alg`: unknown `alg` '{v}'")
            });
            self.check_signing_alg(alg, "dynamic_clients.default_token_alg");
            self.dynamic_clients.default_token_alg = alg;
        }

        check_table_empty(&table, "dynamic_clients");
    }

    fn parse_email(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "email");

        self.email.rauthy_admin_email = t_str(
            &mut table,
            "email",
            "rauthy_admin_email",
            "RAUTHY_ADMIN_EMAIL",
        );
        if let Some(v) = t_str(&mut table, "email", "sub_prefix", "EMAIL_SUB_PREFIX") {
            self.email.sub_prefix = v.into();
        }
        self.email.smtp_url = t_str(&mut table, "email", "smtp_url", "SMTP_URL");
        self.email.smtp_port = t_u16(&mut table, "email", "smtp_port", "SMTP_PORT");

        if let Some(v) = t_str(&mut table, "email", "smtp_username", "SMTP_USERNAME") {
            if v == FROM_SECRETS {
                self.email.smtp_username = mem::take(&mut secrets.email.smtp_username);
            } else {
                self.email.smtp_username = Some(v);
            }
        }
        if let Some(v) = t_str(&mut table, "email", "smtp_password", "SMTP_PASSWORD") {
            if v == FROM_SECRETS {
                self.email.smtp_password = mem::take(&mut secrets.email.smtp_password);
            } else {
                self.email.smtp_password = Some(v);
            }
        }

        if let Some(v) = t_str(&mut table, "email", "smtp_from", "SMTP_FROM") {
            self.email.smtp_from = v.into();
        }
        if let Some(v) = t_u16(
            &mut table,
            "email",
            "connect_retries",
            "SMTP_CONNECT_RETRIES",
        ) {
            self.email.connect_retries = v;
        }
        self.email.root_ca = t_str(&mut table, "email", "root_ca", "SMTP_ROOT_CA");
        if let Some(v) = t_str(&mut table, "email", "smtp_conn_mode", "SMTP_CONN_MODE") {
            self.email.smtp_conn_mode = SmtpConnMode::from(v.as_str());
        }

        self.email.xoauth_url = t_str(&mut table, "email", "xoauth_url", "SMTP_XOAUTH2_URL");

        if let Some(v) = t_str(
            &mut table,
            "email",
            "xoauth_client_id",
            "SMTP_XOAUTH2_CLIENT_ID",
        ) {
            if v == FROM_SECRETS {
                self.email.xoauth_client_id = mem::take(&mut secrets.email.xoauth_client_id);
            } else {
                self.email.xoauth_client_id = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "email",
            "xoauth_client_secret",
            "SMTP_XOAUTH2_CLIENT_SECRET",
        ) {
            if v == FROM_SECRETS {
                self.email.xoauth_client_secret =
                    mem::take(&mut secrets.email.xoauth_client_secret);
            } else {
                self.email.xoauth_client_secret = Some(v);
            }
        }

        self.email.xoauth_scope = t_str(&mut table, "email", "xoauth_scope", "SMTP_XOAUTH2_SCOPE");

        self.email.microsoft_graph_uri = t_str(
            &mut table,
            "email",
            "microsoft_graph_uri",
            "SMTP_MICROSOFT_GRAPH_URI",
        );

        if let Some(mode) = t_str(&mut table, "email", "smtp_tls_mode", "SMTP_TLS_MODE") {
            self.email.smtp_tls_mode = if mode.eq_ignore_ascii_case("tls") {
                EmailTlsMode::Tls
            } else if mode.eq_ignore_ascii_case("starttls") {
                EmailTlsMode::StartTls
            } else if mode.eq_ignore_ascii_case("danger-insecure") {
                EmailTlsMode::DangerInsecure
            } else {
                panic!(
                    "Unknown variant for 'email.smtp_tls_mode'. Expected one of: tls, starttls, danger-insecure"
                )
            };
        }

        // [email.jobs]
        let mut jobs = t_table(&mut table, "jobs");

        if let Some(v) = t_duration(&mut jobs, "email.jobs", "password_exp", "EMAIL_PWD_EXP") {
            self.email.password_exp = v;
        }

        if let Some(v) = t_duration(
            &mut jobs,
            "email.jobs",
            "orphaned_pickup",
            "EMAIL_JOBS_ORPHANED_PICKUP",
        ) {
            self.email.jobs.orphaned_pickup = v;
        }
        if let Some(v) = t_duration(
            &mut jobs,
            "email.jobs",
            "scheduler_interval",
            "EMAIL_JOBS_SCHED",
        ) {
            self.email.jobs.scheduler_interval = v;
        }
        if let Some(v) = t_u16(
            &mut jobs,
            "email.jobs",
            "batch_size",
            "EMAIL_JOBS_BATCH_SIZE",
        ) {
            if v == 0 {
                panic!("[email.jobs].batch_size must not be 0");
            }
            self.email.jobs.batch_size = v;
        }
        if let Some(v) = t_duration(
            &mut jobs,
            "email.jobs",
            "batch_delay",
            "EMAIL_JOBS_BATCH_DELAY",
        ) {
            self.email.jobs.batch_delay = v;
        }
        check_table_empty(&jobs, "email.jobs");

        // [email.tz_fmt]
        let mut tz_fmt = t_table(&mut table, "tz_fmt");

        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "cs", "TZ_FMT_CS") {
            self.email.tz_fmt.cs = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "de", "TZ_FMT_DE") {
            self.email.tz_fmt.de = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "en", "TZ_FMT_EN") {
            self.email.tz_fmt.en = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "es", "TZ_FMT_ES") {
            self.email.tz_fmt.es = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "fr", "TZ_FMT_FR") {
            self.email.tz_fmt.fr = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "it", "TZ_FMT_IT") {
            self.email.tz_fmt.it = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "ja", "TZ_FMT_JA") {
            self.email.tz_fmt.ja = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "ko", "TZ_FMT_KO") {
            self.email.tz_fmt.ko = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "nl", "TZ_FMT_NL") {
            self.email.tz_fmt.nl = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "no", "TZ_FMT_NO") {
            self.email.tz_fmt.no = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "pl", "TZ_FMT_PL") {
            self.email.tz_fmt.pl = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "pt", "TZ_FMT_PT") {
            self.email.tz_fmt.pt = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "uk", "TZ_FMT_UK") {
            self.email.tz_fmt.uk = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "ru", "TZ_FMT_RU") {
            self.email.tz_fmt.ru = v.into();
        }
        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "zhhans", "TZ_FMT_ZHHANS") {
            self.email.tz_fmt.zhhans = v.into();
        }

        if let Some(v) = t_str(&mut tz_fmt, "email.tz_fmt", "tz_fallback", "TZ_FALLBACK") {
            self.email.tz_fmt.tz_fallback = v.into();
        }
        check_table_empty(&tz_fmt, "email.tz_fmt");

        check_table_empty(&table, "email");
    }

    fn parse_encryption(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "encryption");

        if let Some(v) = t_str(&mut table, "encryption", "key_active", "ENC_KEY_ACTIVE") {
            if v == FROM_SECRETS {
                self.encryption.key_active = mem::take(&mut secrets.encryption.key_active);
            } else {
                self.encryption.key_active = v;
            }
        }
        if let Some(v) = t_str_vec(&mut table, "encryption", "keys", "ENC_KEYS") {
            if v.first().map(String::as_str) == Some(FROM_SECRETS) {
                self.encryption.keys = mem::take(&mut secrets.encryption.keys);
            } else {
                self.encryption.keys = v;
            }
        }

        check_table_empty(&table, "encryption");
    }

    fn parse_ephemeral_clients(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "ephemeral_clients");

        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "enable",
            "ENABLE_EPHEMERAL_CLIENTS",
        ) {
            self.ephemeral_clients.enable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "enable_web_id",
            "ENABLE_WEB_ID",
        ) {
            self.ephemeral_clients.enable_web_id = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "enable_solid_aud",
            "ENABLE_SOLID_AUD",
        ) {
            self.ephemeral_clients.enable_solid_aud = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "force_mfa",
            "EPHEMERAL_CLIENTS_FORCE_MFA",
        ) {
            self.ephemeral_clients.force_mfa = v;
        }

        if let Some(v) = t_str_vec(
            &mut table,
            "ephemeral_clients",
            "allowed_flows",
            "EPHEMERAL_CLIENTS_ALLOWED_FLOWS",
        ) {
            self.ephemeral_clients.allowed_flows = v.into_iter().map(Cow::from).collect::<Vec<_>>();
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "ephemeral_clients",
            "allowed_scopes",
            "EPHEMERAL_CLIENTS_ALLOWED_SCOPES",
        ) {
            self.ephemeral_clients.allowed_scopes = trimmed_scopes(v);
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "ephemeral_clients",
            "default_scopes",
            "EPHEMERAL_CLIENTS_DEFAULT_SCOPES",
        ) {
            let v = trimmed_scopes(v);
            if !v.is_empty() {
                self.ephemeral_clients.default_scopes = Some(v);
            }
        }

        if let Some(v) = t_duration(
            &mut table,
            "ephemeral_clients",
            "cache_lifetime",
            "EPHEMERAL_CLIENTS_CACHE_LIFETIME",
        ) {
            self.ephemeral_clients.cache_lifetime = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "danger_allow_unvalidated_resource",
            "EPHEMERAL_CLIENTS_DANGER_ALLOW_UNVALIDATED_RESOURCE",
        ) {
            self.ephemeral_clients.danger_allow_unvalidated_resource = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "ignore_unknown_auth_flows",
            "EPHEMERAL_CLIENTS_IGNORE_UNKNOWN_AUTH_FLOWS",
        ) {
            self.ephemeral_clients.ignore_unknown_auth_flows = v;
        }

        if let Some(v) = t_str_vec(
            &mut table,
            "ephemeral_clients",
            "allowed_resources",
            "EPHEMERAL_CLIENTS_ALLOWED_RESOURCES",
        ) {
            self.ephemeral_clients.allowed_resources = v;
        }

        if let Some(v) = t_u32(
            &mut table,
            "ephemeral_clients",
            "max_document_bytes",
            "EPHEMERAL_CLIENTS_MAX_DOCUMENT_BYTES",
        ) {
            self.ephemeral_clients.max_document_bytes = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "ephemeral_clients",
            "danger_allow_private_addresses",
            "EPHEMERAL_CLIENTS_DANGER_ALLOW_PRIVATE_ADDRESSES",
        ) {
            self.ephemeral_clients.danger_allow_private_addresses = v;
        }

        check_table_empty(&table, "ephemeral_clients");
    }

    fn parse_events(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "events");

        if let Some(v) = t_str(&mut table, "events", "email", "EVENT_EMAIL") {
            self.events.email = Some(v);
        }

        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_user_id",
            "EVENT_MATRIX_USER_ID",
        ) {
            if v == FROM_SECRETS {
                self.events.matrix_user_id = mem::take(&mut secrets.events.matrix_user_id);
            } else {
                self.events.matrix_user_id = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_room_id",
            "EVENT_MATRIX_ROOM_ID",
        ) {
            self.events.matrix_room_id = Some(v);
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_access_token",
            "EVENT_MATRIX_ACCESS_TOKEN",
        ) {
            if v == FROM_SECRETS {
                self.events.matrix_access_token =
                    mem::take(&mut secrets.events.matrix_access_token);
            } else {
                self.events.matrix_access_token = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_user_password",
            "EVENT_MATRIX_USER_PASSWORD",
        ) {
            if v == FROM_SECRETS {
                self.events.matrix_user_password =
                    mem::take(&mut secrets.events.matrix_user_password);
            } else {
                self.events.matrix_user_password = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_server_url",
            "EVENT_MATRIX_SERVER_URL",
        ) {
            self.events.matrix_server_url = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "matrix_root_ca_path",
            "EVENT_MATRIX_ROOT_CA_PATH",
        ) {
            self.events.matrix_root_ca_path = Some(v);
        }
        if let Some(v) = t_bool(
            &mut table,
            "events",
            "matrix_danger_disable_tls_validation",
            "EVENT_MATRIX_DANGER_DISABLE_TLS_VALIDATION",
        ) {
            self.events.matrix_danger_disable_tls_validation = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "events",
            "matrix_error_no_panic",
            "EVENT_MATRIX_ERROR_NO_PANIC",
        ) {
            self.events.matrix_error_no_panic = v;
        }

        if let Some(v) = t_str(&mut table, "events", "slack_webhook", "EVENT_SLACK_WEBHOOK") {
            if v == FROM_SECRETS {
                self.events.slack_webhook = mem::take(&mut secrets.events.slack_webhook);
            } else {
                self.events.slack_webhook = Some(v);
            }
        }

        if let Some(v) = t_str(
            &mut table,
            "events",
            "notify_level_email",
            "EVENT_NOTIFY_LEVEL_EMAIL",
        ) {
            self.events.notify_level_email =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for notify_level_email");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "notify_level_matrix",
            "EVENT_NOTIFY_LEVEL_MATRIX",
        ) {
            self.events.notify_level_matrix =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for notify_level_matrix");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "notify_level_slack",
            "EVENT_NOTIFY_LEVEL_SLACK",
        ) {
            self.events.notify_level_slack =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for notify_level_slack");
        }
        if let Some(v) = t_str(&mut table, "events", "persist_level", "EVENT_PERSIST_LEVEL") {
            self.events.persist_level =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for persist_level");
        }

        if let Some(v) = t_duration(
            &mut table,
            "events",
            "cleanup_threshold",
            "EVENT_CLEANUP_THRESHOLD",
        ) {
            self.events.cleanup_threshold = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "events",
            "generate_token_issued",
            "EVENT_GENERATE_TOKEN_ISSUED",
        ) {
            self.events.generate_token_issued = v;
        }

        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_new_user",
            "EVENT_LEVEL_NEW_USER",
        ) {
            self.events.level_new_user =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_new_user");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_email_change",
            "EVENT_LEVEL_USER_EMAIL_CHANGE",
        ) {
            self.events.level_user_email_change = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_user_email_change");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_password_reset",
            "EVENT_LEVEL_USER_PASSWORD_RESET",
        ) {
            self.events.level_user_password_reset = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_user_password_reset");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_rauthy_admin",
            "EVENT_LEVEL_RAUTHY_ADMIN",
        ) {
            self.events.level_rauthy_admin =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_rauthy_admin");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_rauthy_version",
            "EVENT_LEVEL_RAUTHY_VERSION",
        ) {
            self.events.level_rauthy_version =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_rauthy_version");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_jwks_rotate",
            "EVENT_LEVEL_JWKS_ROTATE",
        ) {
            self.events.level_jwks_rotate =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_jwks_rotate");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_new_login_location",
            "EVENT_LEVEL_NEW_LOGIN_LOCATION",
        ) {
            self.events.level_new_login_location = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_new_login_location");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_secrets_migrated",
            "EVENT_LEVEL_SECRETS_MIGRATED",
        ) {
            self.events.level_secrets_migrated = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_secrets_migrated");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_rauthy_start",
            "EVENT_LEVEL_RAUTHY_START",
        ) {
            self.events.level_rauthy_start =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_rauthy_start");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_rauthy_healthy",
            "EVENT_LEVEL_RAUTHY_HEALTHY",
        ) {
            self.events.level_rauthy_healthy =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_rauthy_healthy");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_rauthy_unhealthy",
            "EVENT_LEVEL_RAUTHY_UNHEALTHY",
        ) {
            self.events.level_rauthy_unhealthy = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_rauthy_unhealthy");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_ip_blacklisted",
            "EVENT_LEVEL_IP_BLACKLISTED",
        ) {
            self.events.level_ip_blacklisted =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_ip_blacklisted");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_cred_stuff",
            "EVENT_LEVEL_CRED_STUFF",
        ) {
            self.events.level_cred_stuff =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_cred_stuff");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_backchannel_logout_failed",
            "EVENT_LEVEL_BACKCHANNEL_LOGOUT_FAILED",
        ) {
            self.events.level_backchannel_logout_failed = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for backchannel_logout_failed");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_force_logout",
            "EVENT_LEVEL_FORCE_LOGOUT",
        ) {
            self.events.level_force_logout =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for force_logout");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_login_revoke",
            "EVENT_LEVEL_USER_LOGIN_REVOKE",
        ) {
            self.events.level_user_login_revoke =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for user_login_revoke");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_consent_granted",
            "EVENT_LEVEL_CONSENT_GRANTED",
        ) {
            self.events.level_consent_granted =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for consent_granted");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_consent_revoked",
            "EVENT_LEVEL_CONSENT_REVOKED",
        ) {
            self.events.level_consent_revoked =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for consent_revoked");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_scim_task_failed",
            "EVENT_LEVEL_SCIM_TASK_FAILED",
        ) {
            self.events.level_scim_task_failed =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for scim_task_failed");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_email_send_error",
            "EVENT_LEVEL_EMAIL_SEND_ERROR",
        ) {
            self.events.level_email_send_error =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for email_send_error");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_suspicious_request",
            "EVENT_LEVEL_SUSPICIOUS_REQUEST",
        ) {
            self.events.level_suspicious_request =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for suspicious_request");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_token_issued",
            "EVENT_LEVEL_TOKEN_ISSUED",
        ) {
            self.events.level_token_issued =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_token_issued");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_ldap_login",
            "EVENT_LEVEL_LDAP_LOGIN",
        ) {
            self.events.level_ldap_login =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_ldap_login");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_group_created",
            "EVENT_LEVEL_GROUP_CREATED",
        ) {
            self.events.level_group_created =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_group_created");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_group_updated",
            "EVENT_LEVEL_GROUP_UPDATED",
        ) {
            self.events.level_group_updated =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_group_updated");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_group_deleted",
            "EVENT_LEVEL_GROUP_DELETED",
        ) {
            self.events.level_group_deleted =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_group_deleted");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_role_created",
            "EVENT_LEVEL_ROLE_CREATED",
        ) {
            self.events.level_role_created =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_role_created");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_role_updated",
            "EVENT_LEVEL_ROLE_UPDATED",
        ) {
            self.events.level_role_updated =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_role_updated");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_role_deleted",
            "EVENT_LEVEL_ROLE_DELETED",
        ) {
            self.events.level_role_deleted =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_role_deleted");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_groups_changed",
            "EVENT_LEVEL_USER_GROUPS_CHANGED",
        ) {
            self.events.level_user_groups_changed = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_user_groups_changed");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_roles_changed",
            "EVENT_LEVEL_USER_ROLES_CHANGED",
        ) {
            self.events.level_user_roles_changed = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_user_roles_changed");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_user_deleted",
            "EVENT_LEVEL_USER_DELETED",
        ) {
            self.events.level_user_deleted =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_user_deleted");
        }

        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_logins_25",
            "EVENT_LEVEL_FAILED_LOGINS_25",
        ) {
            self.events.level_failed_logins_25 = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_failed_logins_25");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_logins_20",
            "EVENT_LEVEL_FAILED_LOGINS_20",
        ) {
            self.events.level_failed_logins_20 = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_failed_logins_20");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_logins_15",
            "EVENT_LEVEL_FAILED_LOGINS_15",
        ) {
            self.events.level_failed_logins_15 = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_failed_logins_15");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_logins_10",
            "EVENT_LEVEL_FAILED_LOGINS_10",
        ) {
            self.events.level_failed_logins_10 = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_failed_logins_10");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_logins_7",
            "EVENT_LEVEL_FAILED_LOGINS_7",
        ) {
            self.events.level_failed_logins_7 = EventLevel::from_str(&v)
                .expect("Cannot parse EventLevel for level_failed_logins_7");
        }
        if let Some(v) = t_str(
            &mut table,
            "events",
            "level_failed_login",
            "EVENT_LEVEL_FAILED_LOGIN",
        ) {
            self.events.level_failed_login =
                EventLevel::from_str(&v).expect("Cannot parse EventLevel for level_failed_login");
        }

        if let Some(v) = t_bool(
            &mut table,
            "events",
            "disable_app_version_check",
            "DISABLE_APP_VERSION_CHECK",
        ) {
            self.events.disable_app_version_check = v;
        }

        check_table_empty(&table, "events");
    }

    fn parse_fedcm(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "fedcm");

        if let Some(v) = t_bool(
            &mut table,
            "fedcm",
            "experimental_enable",
            "EXPERIMENTAL_FED_CM_ENABLE",
        ) {
            self.fedcm.experimental_enable = v;
        }
        if let Some(v) = t_u32(
            &mut table,
            "fedcm",
            "session_lifetime",
            "SESSION_LIFETIME_FED_CM",
        ) {
            self.fedcm.session_lifetime = v;
        }
        if let Some(v) = t_u32(
            &mut table,
            "fedcm",
            "session_timeout",
            "SESSION_TIMEOUT_FED_CM",
        ) {
            self.fedcm.session_timeout = v;
        }

        check_table_empty(&table, "fedcm");
    }

    fn parse_geo(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "geolocation");

        if let Some(v) = t_bool(
            &mut table,
            "geolocation",
            "block_unknown",
            "GEO_BLOCK_UNKNOWN",
        ) {
            self.geo.block_unknown = v;
        }
        self.geo.country_header = t_str(
            &mut table,
            "geolocation",
            "country_header",
            "GEO_COUNTRY_HEADER",
        );

        if let Some(v) = t_str(&mut table, "geolocation", "country_list_type", "") {
            match v.as_str() {
                "whitelist" => self.geo.block_is_whitelist = Some(true),
                "blacklist" => self.geo.block_is_whitelist = Some(false),
                _ => {
                    panic!("`geolocation.country_list_type` can only be `whitelist` or `blacklist`")
                }
            }

            if let Some(v) = t_str_vec(&mut table, "geolocation", "country_list", "") {
                self.geo.country_list = parse_country_code_set(&v, "geolocation.country_list");
            }
        }

        self.geo.maxmind_license_key = t_str(
            &mut table,
            "geolocation",
            "maxmind_license_key",
            "GEO_MAXMIND_LICENSE",
        );

        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "maxmind_account_id",
            "GEO_MAXMIND_ACC_ID",
        ) {
            if v == FROM_SECRETS {
                self.geo.maxmind_account_id = mem::take(&mut secrets.geo.maxmind_account_id);
            } else {
                self.geo.maxmind_account_id = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "maxmind_license_key",
            "GEO_MAXMIND_LICENSE",
        ) {
            if v == FROM_SECRETS {
                self.geo.maxmind_license_key = mem::take(&mut secrets.geo.maxmind_license_key);
            } else {
                self.geo.maxmind_license_key = Some(v);
            }
        }

        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "maxmind_db_dir",
            "GEO_MAXMIND_DIR",
        ) {
            self.geo.maxmind_db_dir = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "maxmind_db_type",
            "GEO_MAXMIND_DB_TYPE",
        ) {
            self.geo.maxmind_db_type = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "maxmind_update_cron",
            "GEO_MAXMIND_UPDATE_CRON",
        ) {
            self.geo.maxmind_update_cron = v.into();
        }

        if let Some(v) = t_str(&mut table, "geolocation", "db_type", "GEO_DB_TYPE") {
            self.geo.db_type = v.parse::<GeoDbType>().unwrap_or_else(|err| panic!("{err}"));
        }

        self.geo.ip2location_db_path = t_str(
            &mut table,
            "geolocation",
            "ip2location_db_path",
            "GEO_IP2LOCATION_DB_PATH",
        );

        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "ip2location_db_dir",
            "GEO_IP2LOCATION_DIR",
        ) {
            self.geo.ip2location_db_dir = v.into();
        }
        let db_code = t_str(
            &mut table,
            "geolocation",
            "ip2location_db_code",
            "GEO_IP2LOCATION_DB_CODE",
        );
        if let Some(v) = db_code {
            self.geo.ip2location_db_code = v.into();
        } else if self.geo.db_type == GeoDbType::Ip2Location {
            // commercial DB1 by default, LITE DB1 for `ip2location_lite`
            self.geo.ip2location_db_code = "DB1MMDB".into();
        }
        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "ip2location_download_token",
            "GEO_IP2LOCATION_DOWNLOAD_TOKEN",
        ) {
            if v == FROM_SECRETS {
                self.geo.ip2location_download_token =
                    mem::take(&mut secrets.geo.ip2location_download_token);
            } else {
                self.geo.ip2location_download_token = Some(v);
            }
        }
        if let Some(v) = t_str(
            &mut table,
            "geolocation",
            "ip2location_update_cron",
            "GEO_IP2LOCATION_UPDATE_CRON",
        ) {
            self.geo.ip2location_update_cron = v.into();
        }

        check_table_empty(&table, "geolocation");
    }

    fn parse_hashing(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "hashing");

        if let Some(v) = t_u32(&mut table, "hashing", "argon2_m_cost", "ARGON2_M_COST") {
            self.hashing.argon2_m_cost = v;
        }
        if let Some(v) = t_u32(&mut table, "hashing", "argon2_t_cost", "ARGON2_T_COST") {
            self.hashing.argon2_t_cost = v;
        }
        if let Some(v) = t_u32(&mut table, "hashing", "argon2_p_cost", "ARGON2_P_COST") {
            self.hashing.argon2_p_cost = v;
        }

        if let Some(v) = t_u32(
            &mut table,
            "hashing",
            "max_hash_threads",
            "MAX_HASH_THREADS",
        ) {
            self.hashing.max_hash_threads = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "hashing",
            "hash_await_warn_time",
            "HASH_AWAIT_WARN_TIME",
        ) {
            self.hashing.hash_await_warn_time = v;
        }

        check_table_empty(&table, "hashing");
    }

    async fn parse_hiqlite_config(
        &mut self,
        table: &mut toml::Table,
        secrets: RauthySecrets,
    ) -> hiqlite::NodeConfig {
        let table = t_table(table, "cluster");

        if self.encryption.key_active.is_empty() || self.encryption.keys.is_empty() {
            panic!("Missing `encryption.keys` / `encryption.key_active`");
        }
        let Ok(enc_keys) = cryptr::EncKeys::try_parse(
            self.encryption.key_active.clone(),
            self.encryption.keys.clone(),
        ) else {
            panic!("Invalid ENC_KEYS / ENC_KEY_ACTIVE");
        };

        match NodeConfig::from_toml_table(table, "cluster", Some(secrets.cluster), Some(enc_keys))
            .await
        {
            Ok(config) => config,
            Err(err) => {
                panic!("Error parsing `[cluster]` section: {err:?}");
            }
        }
    }

    fn parse_otp(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "otp");
        if let Some(v) = t_bool(&mut table, "otp", "enable", "OTP_ENABLE") {
            self.otp.enable = v;
        }
        if let Some(v) = t_u8(&mut table, "otp", "length", "OTP_LENGTH") {
            if !(6..9).contains(&v) {
                panic!("otp.length must be between 6 and 8");
            }
            self.otp.length = v;
        }
        if let Some(v) = t_duration(&mut table, "otp", "exp", "OTP_EXP") {
            self.otp.exp = v;
        }
        if let Some(v) = t_duration(&mut table, "otp", "renew_exp", "OTP_RENEW_EXP") {
            self.otp.renew_exp = v;
        }
        if let Some(v) = t_u16(
            &mut table,
            "otp",
            "digest_len_default",
            "OTP_DIGEST_LEN_DEFAULT",
        ) {
            self.otp.digest_len_default = if v == 256 || v == 384 || v == 512 {
                v
            } else {
                512
            };
        }

        let mut table_email = t_table(&mut table, "email");
        if let Some(v) = t_bool(&mut table_email, "otp.email", "enable", "OTP_EMAIL_ENABLE") {
            self.otp.email.enable = v;
        }

        let mut table_time = t_table(&mut table, "time");
        if let Some(v) = t_bool(&mut table_time, "otp.time", "enable", "OTP_TIME_ENABLE") {
            self.otp.time.enable = v;
        }

        if !self.otp.enable {
            self.otp.email.enable = false;
            self.otp.time.enable = false;
        } else if !self.otp.email.enable && !self.otp.time.enable {
            panic!("otp.enable requires at least one of: otp.email.enable, otp.time.enable");
        }

        check_table_empty(&table, "otp");
        check_table_empty(&table_email, "otp.email");
        check_table_empty(&table_time, "otp.time");
    }

    fn parse_http_client(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "http_client");

        if let Some(v) = t_duration(
            &mut table,
            "http_client",
            "connect_timeout",
            "HTTP_CONNECT_TIMEOUT",
        ) {
            self.http_client.connect_timeout = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "http_client",
            "request_timeout",
            "HTTP_REQUEST_TIMEOUT",
        ) {
            self.http_client.request_timeout = v;
        }
        if let Some(v) = t_str(&mut table, "http_client", "min_tls", "HTTP_MIN_TLS") {
            self.http_client.min_tls = v.into();
        }
        if let Some(v) = t_duration(
            &mut table,
            "http_client",
            "idle_timeout",
            "HTTP_IDLE_TIMEOUT",
        ) {
            self.http_client.idle_timeout = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "http_client",
            "danger_unencrypted",
            "HTTP_DANGER_UNENCRYPTED",
        ) {
            self.http_client.danger_unencrypted = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "http_client",
            "danger_insecure",
            "HTTP_DANGER_INSECURE",
        ) {
            self.http_client.danger_insecure = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "http_client",
            "root_ca_bundle",
            "HTTP_CUST_ROOT_CA_BUNDLE",
        ) {
            self.http_client.root_ca_bundle = Some(v);
        }

        check_table_empty(&table, "http_client");
    }

    fn parse_i18n(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "i18n");

        if let Some(v) = t_str_vec(
            &mut table,
            "i18n",
            "filter_lang_common",
            "FILTER_LANG_COMMON",
        ) {
            self.i18n.filter_lang_common = v.into_iter().map(Cow::from).collect::<Vec<_>>();
        }
        if let Some(v) = t_str_vec(&mut table, "i18n", "filter_lang_admin", "FILTER_LANG_ADMIN") {
            self.i18n.filter_lang_admin = v.into_iter().map(Cow::from).collect::<Vec<_>>();
        }

        check_table_empty(&table, "i18n");
    }

    fn parse_id_jag(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "id_jag");

        if let Some(value) = table.remove("audiences") {
            let Value::Array(arr) = value else {
                panic!("{}", err_t("audiences", "id_jag", "Array"));
            };
            for entry in arr {
                let Value::Table(mut table) = entry else {
                    panic!("{}", err_t("<entry>", "id_jag.audiences", "Table"));
                };

                let audience = t_str(&mut table, "id_jag.audiences", "audience", "")
                    .expect("`audience` is mandatory for `[[id_jag.audiences]]`");
                let clients = t_str_vec(&mut table, "id_jag.audiences", "clients", "")
                    .expect("`clients` is mandatory for `[[id_jag.audiences]]`");
                let resources =
                    t_str_vec(&mut table, "id_jag.audiences", "resources", "").unwrap_or_default();
                let scopes =
                    t_str_vec(&mut table, "id_jag.audiences", "scopes", "").unwrap_or_default();
                let alg = t_str(&mut table, "id_jag.audiences", "alg", "").map_or(
                    JwkKeyPairAlg::RS256,
                    |alg| {
                        JwkKeyPairAlg::from_str(&alg).unwrap_or_else(|_| {
                            panic!("Invalid `[[id_jag.audiences]]`: unknown `alg` '{alg}'")
                        })
                    },
                );
                // Rauthy signs the ID-JAG itself, so the same algorithm gate applies as for a
                // client's signing algorithms.
                self.check_signing_alg(alg, "[[id_jag.audiences]]");
                check_table_empty(&table, "id_jag.audiences");

                if audience.is_empty() {
                    panic!("Invalid `[[id_jag.audiences]]`: `audience` must not be empty");
                }
                match self.id_jag.audiences.entry(audience) {
                    btree_map::Entry::Vacant(slot) => {
                        slot.insert(VarsIdJagAudience {
                            alg,
                            clients,
                            resources,
                            scopes,
                        });
                    }
                    btree_map::Entry::Occupied(slot) => panic!(
                        "Invalid `[[id_jag.audiences]]`: duplicate `audience` '{}'",
                        slot.key()
                    ),
                }
            }
        }

        check_table_empty(&table, "id_jag");
    }

    fn parse_lifetimes(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "lifetimes");

        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "refresh_nbf_skew_duration",
            "REFRESH_NBF_SKEW_DURATION",
        ) {
            self.lifetimes.refresh_nbf_skew_duration = v;
        }
        if let Some(v) = t_u8(
            &mut table,
            "lifetimes",
            "refresh_nbf_skew_percent",
            "REFRESH_NBF_SKEW_PERCENT",
        ) {
            self.lifetimes.refresh_nbf_skew_percent = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "refresh_token_grace_time",
            "REFRESH_TOKEN_GRACE_TIME",
        ) {
            self.lifetimes.refresh_token_grace_time = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "refresh_token_lifetime",
            "REFRESH_TOKEN_LIFETIME",
        ) {
            self.lifetimes.refresh_token_lifetime = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "session_lifetime",
            "SESSION_LIFETIME",
        ) {
            self.lifetimes.session_lifetime = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "lifetimes",
            "session_renew_mfa",
            "SESSION_RENEW_MFA",
        ) {
            self.lifetimes.session_renew_mfa = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "session_timeout",
            "SESSION_TIMEOUT",
        ) {
            self.lifetimes.session_timeout = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "magic_link_pwd_reset",
            "ML_LT_PWD_RESET",
        ) {
            self.lifetimes.magic_link_pwd_reset = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "lifetimes",
            "magic_link_pwd_first",
            "ML_LT_PWD_FIRST",
        ) {
            self.lifetimes.magic_link_pwd_first = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "lifetimes",
            "jwk_autorotate_cron",
            "JWK_AUTOROTATE_CRON",
        ) {
            self.lifetimes.jwk_autorotate_cron = v.into();
        }

        check_table_empty(&table, "lifetimes");
    }

    fn parse_logging(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "logging");

        if let Some(v) = t_str(&mut table, "logging", "level", "LOG_LEVEL") {
            self.logging.level = v.into();
        }
        if let Some(v) = t_str(
            &mut table,
            "logging",
            "level_database",
            "LOG_LEVEL_DATABASE",
        ) {
            self.logging.level_database = v.into();
        }
        if let Some(v) = t_str(&mut table, "logging", "level_access", "LOG_LEVEL_ACCESS") {
            self.logging.level_access = v.into();
        }
        if let Some(v) = t_str(&mut table, "logging", "log_file", "LOG_FILE") {
            self.logging.log_file = Some(v.into());
        }
        if let Some(v) = t_str(
            &mut table,
            "logging",
            "log_file_cleanup",
            "LOG_FILE_CLEANUP",
        ) {
            self.logging.log_file_cleanup = v.into();
        }
        if let Some(v) = t_duration(
            &mut table,
            "logging",
            "log_file_keep_for",
            "LOG_FILE_KEEP_FOR",
        ) {
            self.logging.log_file_keep_for = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "logging",
            "log_file_archive_after",
            "LOG_FILE_ARCHIVE_AFTER",
        ) {
            self.logging.log_file_archive_after = Some(v);
        }
        if let Some(v) = t_str(&mut table, "logging", "log_fmt", "LOG_FMT") {
            self.logging.log_fmt = v.into();
        }

        check_table_empty(&table, "logging");
    }

    fn parse_matrix(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "matrix");

        if let Some(v) = t_bool(
            &mut table,
            "matrix",
            "msc3861_enable",
            "MATRIX_SUPPORT_ENABLE",
        ) {
            self.matrix.msc3861_enable = v;
        }

        check_table_empty(&table, "matrix");
    }

    fn parse_metrics(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "metrics");

        if let Some(v) = t_str(
            &mut table,
            "metrics",
            "bearer_token",
            "METRICS_BEARER_TOKEN",
        ) {
            if v == FROM_SECRETS {
                self.metrics.bearer_token = mem::take(&mut secrets.metrics.bearer_token);
            } else {
                self.metrics.bearer_token = Some(v);
            }
        }

        if let Some(v) = t_str(&mut table, "metrics", "basic_auth", "METRICS_BASIC_AUTH") {
            let value = if v == FROM_SECRETS {
                mem::take(&mut secrets.metrics.basic_auth)
            } else {
                Some(v)
            };
            // Store the credentials base64 encoded, so the endpoint only needs a
            // constant-time string compare against the incoming header.
            self.metrics.basic_auth = value.map(|v| base64_encode(v.as_bytes()));
        }

        check_table_empty(&table, "metrics");
    }

    fn parse_mfa(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "mfa");

        if let Some(v) = t_bool(&mut table, "mfa", "admin_force_mfa", "ADMIN_FORCE_MFA") {
            self.mfa.admin_force_mfa = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "mfa",
            "optional_select_mfa",
            "OPTIONAL_SELECT_MFA",
        ) {
            self.mfa.optional_select_mfa = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "mfa",
            "admin_passkey_only",
            "ADMIN_PASSKEY_ONLY",
        ) {
            self.mfa.admin_passkey_only = v;
        }

        check_table_empty(&table, "mfa");
    }

    fn parse_ldap(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "ldap");

        if let Some(v) = t_bool(&mut table, "ldap", "enable", "LDAP_ENABLE") {
            self.ldap.enable = v;
        }
        if let Some(v) = t_str(&mut table, "ldap", "listen_address", "LDAP_LISTEN_ADDRESS") {
            self.ldap.listen_address = v;
        }
        if let Some(v) = t_u16(&mut table, "ldap", "port", "LDAP_PORT") {
            self.ldap.port = v;
        }
        if let Some(v) = t_str(&mut table, "ldap", "base_dn", "LDAP_BASE_DN") {
            self.ldap.base_dn = v.to_lowercase();
        }
        // shortcut: does not handle escaped `,` / `=`, which no sane base DN contains
        let base_dn_valid = self.ldap.base_dn.split(',').all(|rdn| {
            rdn.split_once('=')
                .is_some_and(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        });
        if !base_dn_valid {
            panic!("ldap.base_dn '{}' is not a valid DN", self.ldap.base_dn);
        }
        self.ldap.cert_path = t_str(&mut table, "ldap", "cert_path", "LDAP_TLS_CERT");
        self.ldap.key_path = t_str(&mut table, "ldap", "key_path", "LDAP_TLS_KEY");
        if self.ldap.cert_path.is_some() != self.ldap.key_path.is_some() {
            panic!("ldap.cert_path and ldap.key_path must be set together");
        }
        if let Some(v) = t_bool(&mut table, "ldap", "plain_text", "LDAP_PLAIN_TEXT") {
            self.ldap.plain_text = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "ldap",
            "disable_ip_brute_force_protection",
            "LDAP_DISABLE_IP_BRUTE_FORCE_PROTECTION",
        ) {
            self.ldap.disable_ip_brute_force_protection = v;
        }
        if let Some(v) = t_u32(
            &mut table,
            "ldap",
            "max_connections",
            "LDAP_MAX_CONNECTIONS",
        ) {
            if v == 0 {
                panic!("ldap.max_connections must be greater than 0");
            }
            self.ldap.max_connections = v;
        }

        check_table_empty(&table, "ldap");
    }

    fn parse_pam(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "pam");

        if let Some(v) = t_u8(
            &mut table,
            "pam",
            "remote_password_len",
            "PAM_REMOTE_PASSWORD_LEN",
        ) {
            self.pam.remote_password_len = v;
        }
        if let Some(v) = t_duration(
            &mut table,
            "pam",
            "remote_password_ttl",
            "PAM_REMOTE_PASSWORD_TTL",
        ) {
            self.pam.remote_password_ttl = v;
        }

        // [pam.authorized_keys]
        let mut auth_keys = t_table(&mut table, "authorized_keys");

        if let Some(v) = t_bool(
            &mut auth_keys,
            "pam.authorized_keys",
            "authorized_keys_enable",
            "PAM_SSH_AUTHORIZED_KEYS_ENABLE",
        ) {
            self.pam.authorized_keys.authorized_keys_enable = v;
        }
        if let Some(v) = t_bool(
            &mut auth_keys,
            "pam.authorized_keys",
            "auth_required",
            "PAM_SSH_AUTH_REQUIRED",
        ) {
            self.pam.authorized_keys.auth_required = v;
        }
        if let Some(v) = t_bool(
            &mut auth_keys,
            "pam.authorized_keys",
            "blacklist_used_keys",
            "PAM_SSH_BLACKLIST_SSH_KEYS",
        ) {
            self.pam.authorized_keys.blacklist_used_keys = v;
        }
        if let Some(v) = t_duration(
            &mut auth_keys,
            "pam.authorized_keys",
            "blacklist_cleanup_threshold",
            "PAM_SSH_BLACKLIST_CLEANUP_THRESHOLD",
        ) {
            self.pam.authorized_keys.blacklist_cleanup_threshold = v;
        }
        if let Some(v) = t_bool(
            &mut auth_keys,
            "pam.authorized_keys",
            "include_comments",
            "PAM_SSH_INCLUDE_COMMENTS",
        ) {
            self.pam.authorized_keys.include_comments = v;
        }
        if let Some(v) = t_duration(
            &mut auth_keys,
            "pam.authorized_keys",
            "forced_key_expiry",
            "PAM_SSH_KEY_EXP",
        ) {
            self.pam.authorized_keys.forced_key_expiry = v;
        }
        check_table_empty(&auth_keys, "pam.authorized_keys");

        check_table_empty(&table, "pam");
    }

    fn parse_pow(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "pow");

        if let Some(v) = t_u8(&mut table, "pow", "difficulty", "POW_DIFFICULTY") {
            self.pow.difficulty = v;
        }
        if let Some(v) = t_duration(&mut table, "pow", "exp", "POW_EXP") {
            self.pow.exp = v;
        }

        check_table_empty(&table, "pow");
    }

    fn parse_scim(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "scim");

        if let Some(v) = t_bool(
            &mut table,
            "scim",
            "sync_delete_groups",
            "SCIM_SYNC_DELETE_GROUPS",
        ) {
            self.scim.sync_delete_groups = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "scim",
            "sync_delete_users",
            "SCIM_SYNC_DELETE_USERS",
        ) {
            self.scim.sync_delete_users = v;
        }
        if let Some(v) = t_u16(&mut table, "scim", "retry_count", "SCIM_RETRY_COUNT") {
            self.scim.retry_count = v;
        }

        check_table_empty(&table, "scim");
    }

    fn parse_ssf(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "ssf");

        if let Some(v) = t_bool(&mut table, "ssf", "enable", "SSF_ENABLE") {
            self.ssf.enable = v;
        }
        if let Some(v) = t_bool(&mut table, "ssf", "session_events", "SSF_SESSION_EVENTS") {
            self.ssf.session_events = v;
        }
        if let Some(v) = t_duration(&mut table, "ssf", "sweep_interval", "SSF_SWEEP_INTERVAL") {
            if v.is_zero() {
                panic!("`ssf.sweep_interval` must be greater than 0");
            }
            self.ssf.sweep_interval = v;
        }
        if let Some(v) = t_duration(&mut table, "ssf", "retry_interval", "SSF_RETRY_INTERVAL") {
            if v.is_zero() {
                panic!("`ssf.retry_interval` must be greater than 0");
            }
            self.ssf.retry_interval = v;
        }

        check_table_empty(&table, "ssf");
    }

    fn parse_server(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "server");

        if let Some(v) = t_str(&mut table, "server", "listen_address", "LISTEN_ADDRESS") {
            self.server.listen_address = v.into();
        }
        if let Some(v) = t_u16(&mut table, "server", "port_http", "LISTEN_PORT_HTTP") {
            self.server.port_http = v;
        }
        if let Some(v) = t_u16(&mut table, "server", "port_https", "LISTEN_PORT_HTTPS") {
            self.server.port_https = v;
        }
        if let Some(v) = t_str(&mut table, "server", "scheme", "LISTEN_SCHEME") {
            self.server.scheme = v.into();
        }
        if let Some(v) = t_str(&mut table, "server", "uds_permissions", "UDS_PERMISSIONS") {
            let Ok(perms) = UdsPermissions::from_str(&v) else {
                panic!("Invalid value for `server.uds_permissions`: '{v}'");
            };
            self.server.uds_permissions = perms;
        }
        if let Some(v) = t_str(&mut table, "server", "pub_url", "PUB_URL") {
            self.server.pub_url = v;
        }
        if let Some(v) = t_u16(&mut table, "server", "http_workers", "HTTP_WORKERS") {
            self.server.http_workers = v;
        }

        if let Some(v) = t_bool(&mut table, "server", "proxy_mode", "PROXY_MODE") {
            self.server.proxy_mode = v;
        }
        if let Some(v) = t_str_vec(&mut table, "server", "trusted_proxies", "TRUSTED_PROXIES") {
            self.server.trusted_proxies = v;
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "server",
            "additional_allowed_origin_schemes",
            "ADDITIONAL_ALLOWED_ORIGIN_SCHEMES",
        ) {
            self.server.additional_allowed_origin_schemes = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "server",
            "swagger_ui_enable",
            "SWAGGER_UI_ENABLE",
        ) {
            self.server.swagger_ui_enable = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "server",
            "swagger_ui_public",
            "SWAGGER_UI_PUBLIC",
        ) {
            self.server.swagger_ui_public = v;
        }

        if let Some(v) = t_duration(&mut table, "server", "see_keep_alive", "SSE_KEEP_ALIVE") {
            self.server.see_keep_alive = v;
        }
        if let Some(v) = t_u16(&mut table, "server", "ssp_threshold", "SSP_THRESHOLD") {
            self.server.ssp_threshold = v;
        }
        if let Some(v) = t_str(&mut table, "server", "instance_label", "INSTANCE_LABEL") {
            self.server.instance_label = Some(v);
        }

        check_table_empty(&table, "server");
    }

    fn parse_sponsor(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "sponsor");

        if let Some(v) = t_bool(
            &mut table,
            "sponsor",
            "email_reminder_disable",
            "SPONSOR_EMAIL_REMINDER_DISABLE",
        ) {
            self.sponsor.email_reminder_disable = v;
        }

        check_table_empty(&table, "sponsor");
    }

    fn parse_suspicious_requests(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "suspicious_requests");

        if let Some(v) = t_duration(
            &mut table,
            "suspicious_requests",
            "blacklist",
            "SUSPICIOUS_REQUESTS_BLACKLIST",
        ) {
            self.suspicious_requests.blacklist = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "suspicious_requests",
            "log",
            "SUSPICIOUS_REQUESTS_LOG",
        ) {
            self.suspicious_requests.log = v;
        }
        if let Some(ranges) = t_str_vec(
            &mut table,
            "suspicious_requests",
            "cidr_allowlist",
            "SUSPICIOUS_REQUESTS_CIDR_ALLOWLIST",
        ) {
            self.suspicious_requests.cidr_allowlist =
                CidrLookup::from_cidrs(ranges.iter().map(|range| {
                    Cidr::from_str(range.trim()).unwrap_or_else(|err| {
                        panic!(
                            "Cannot parse suspicious_requests.cidr_allowlist entry '{range}': {err}"
                        )
                    })
                }));
        }

        check_table_empty(&table, "suspicious_requests");
    }

    fn parse_templates(&mut self, table: &mut toml::Table) {
        let Some(Value::Array(arr)) = table.remove("templates") else {
            return;
        };

        for entry in arr {
            let Value::Table(mut table) = entry else {
                panic!("{}", err_t("<entry>", "templates", "Table"));
            };

            let lang = t_str(&mut table, "[templates]", "lang", "")
                .expect("`lang` is mandatory for `[[templates]]`");
            let typ = t_str(&mut table, "[templates]", "typ", "")
                .expect("`typ` is mandatory for `[[templates]]`");

            let is_password_new = match typ.as_str() {
                "password_new" => true,
                "password_reset" => false,
                _ => {
                    panic!(
                        "Invalid value for `templates.typ`, allowed are: password_new password_reset"
                    )
                }
            };
            let mut tpl = match lang.as_str() {
                "en" => {
                    if is_password_new {
                        self.templates.password_new.en.clone()
                    } else {
                        self.templates.password_reset.en.clone()
                    }
                }
                "cs" => {
                    if is_password_new {
                        self.templates.password_new.cs.clone()
                    } else {
                        self.templates.password_reset.cs.clone()
                    }
                }
                "de" => {
                    if is_password_new {
                        self.templates.password_new.de.clone()
                    } else {
                        self.templates.password_reset.de.clone()
                    }
                }
                "es" => {
                    if is_password_new {
                        self.templates.password_new.es.clone()
                    } else {
                        self.templates.password_reset.es.clone()
                    }
                }
                "fr" => {
                    if is_password_new {
                        self.templates.password_new.fr.clone()
                    } else {
                        self.templates.password_reset.fr.clone()
                    }
                }
                "it" => {
                    if is_password_new {
                        self.templates.password_new.it.clone()
                    } else {
                        self.templates.password_reset.it.clone()
                    }
                }
                "ja" => {
                    if is_password_new {
                        self.templates.password_new.ja.clone()
                    } else {
                        self.templates.password_reset.ja.clone()
                    }
                }
                "ko" => {
                    if is_password_new {
                        self.templates.password_new.ko.clone()
                    } else {
                        self.templates.password_reset.ko.clone()
                    }
                }
                "nb" => {
                    if is_password_new {
                        self.templates.password_new.nb.clone()
                    } else {
                        self.templates.password_reset.nb.clone()
                    }
                }
                "nl" => {
                    if is_password_new {
                        self.templates.password_new.nl.clone()
                    } else {
                        self.templates.password_reset.nl.clone()
                    }
                }
                "pl" => {
                    if is_password_new {
                        self.templates.password_new.pl.clone()
                    } else {
                        self.templates.password_reset.pl.clone()
                    }
                }
                "pt" => {
                    if is_password_new {
                        self.templates.password_new.pt.clone()
                    } else {
                        self.templates.password_reset.pt.clone()
                    }
                }
                "ru" => {
                    if is_password_new {
                        self.templates.password_new.ru.clone()
                    } else {
                        self.templates.password_reset.ru.clone()
                    }
                }
                "uk" => {
                    if is_password_new {
                        self.templates.password_new.uk.clone()
                    } else {
                        self.templates.password_reset.uk.clone()
                    }
                }
                "zh_hans" => {
                    if is_password_new {
                        self.templates.password_new.zhhans.clone()
                    } else {
                        self.templates.password_reset.zhhans.clone()
                    }
                }
                _ => {
                    panic!(
                        "Invalid value for `templates.lang`, allowed are: en cs de es fr it ja ko nb nl pl pt ru uk zh_hans"
                    )
                }
            };

            if let Some(v) = t_str(&mut table, "templates", "subject", "") {
                tpl.subject = v.into();
            }
            if let Some(v) = t_str(&mut table, "templates", "header", "") {
                tpl.header = v.into();
            }
            if let Some(v) = t_str(&mut table, "templates", "text", "") {
                tpl.text = Some(v);
            }
            if let Some(v) = t_str(&mut table, "templates", "click_link", "") {
                tpl.click_link = Some(v.into());
            }
            if let Some(v) = t_str(&mut table, "templates", "validity", "") {
                tpl.validity = Some(v.into());
            }
            if let Some(v) = t_str(&mut table, "templates", "expires", "") {
                tpl.expires = Some(v.into());
            }
            if let Some(v) = t_str(&mut table, "templates", "footer", "") {
                tpl.footer = Some(v);
            }
            if let Some(v) = t_str(&mut table, "templates", "button", "") {
                tpl.button = Some(v.into());
            }
            if let Some(v) = t_str(&mut table, "templates", "button_text_request_new", "") {
                tpl.button_text_request_new = Some(v.into());
            }

            match lang.as_str() {
                "en" => {
                    if is_password_new {
                        self.templates.password_new.en = tpl;
                    } else {
                        self.templates.password_reset.en = tpl;
                    }
                }
                "cs" => {
                    if is_password_new {
                        self.templates.password_new.cs = tpl;
                    } else {
                        self.templates.password_reset.cs = tpl;
                    }
                }
                "de" => {
                    if is_password_new {
                        self.templates.password_new.de = tpl;
                    } else {
                        self.templates.password_reset.de = tpl;
                    }
                }
                "es" => {
                    if is_password_new {
                        self.templates.password_new.es = tpl;
                    } else {
                        self.templates.password_reset.es = tpl;
                    }
                }
                "fr" => {
                    if is_password_new {
                        self.templates.password_new.fr = tpl;
                    } else {
                        self.templates.password_reset.fr = tpl;
                    }
                }
                "it" => {
                    if is_password_new {
                        self.templates.password_new.it = tpl;
                    } else {
                        self.templates.password_reset.it = tpl;
                    }
                }
                "ja" => {
                    if is_password_new {
                        self.templates.password_new.ja = tpl;
                    } else {
                        self.templates.password_reset.ja = tpl;
                    }
                }
                "ko" => {
                    if is_password_new {
                        self.templates.password_new.ko = tpl;
                    } else {
                        self.templates.password_reset.ko = tpl;
                    }
                }
                "nb" => {
                    if is_password_new {
                        self.templates.password_new.nb = tpl;
                    } else {
                        self.templates.password_reset.nb = tpl;
                    }
                }
                "nl" => {
                    if is_password_new {
                        self.templates.password_new.nl = tpl;
                    } else {
                        self.templates.password_reset.nl = tpl;
                    }
                }
                "pl" => {
                    if is_password_new {
                        self.templates.password_new.pl = tpl;
                    } else {
                        self.templates.password_reset.pl = tpl;
                    }
                }
                "pt" => {
                    if is_password_new {
                        self.templates.password_new.pt = tpl;
                    } else {
                        self.templates.password_reset.pt = tpl;
                    }
                }
                "ru" => {
                    if is_password_new {
                        self.templates.password_new.ru = tpl;
                    } else {
                        self.templates.password_reset.ru = tpl;
                    }
                }
                "uk" => {
                    if is_password_new {
                        self.templates.password_new.uk = tpl;
                    } else {
                        self.templates.password_reset.uk = tpl;
                    }
                }
                "zh_hans" => {
                    if is_password_new {
                        self.templates.password_new.zhhans = tpl;
                    } else {
                        self.templates.password_reset.zhhans = tpl;
                    }
                }
                _ => {
                    panic!(
                        "Invalid value for `templates.lang`, allowed are: en cs de es fr it ja ko nb nl pl pt ru uk zh_hans"
                    )
                }
            }

            check_table_empty(&table, "[[templates]]");
        }
    }

    fn parse_tls(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "tls");

        if let Some(v) = t_str(&mut table, "tls", "cert_path", "TLS_CERT") {
            self.tls.cert_path = Some(v);
        }
        if let Some(v) = t_str(&mut table, "tls", "key_path", "TLS_KEY") {
            self.tls.key_path = Some(v);
        }

        if let Some(v) = t_bool(
            &mut table,
            "tls",
            "generate_self_signed",
            "TLS_GENERATE_SELF_SIGNED",
        ) {
            self.tls.generate_self_signed = v;
        }
        self.tls.poll_watch_interval = t_duration(
            &mut table,
            "tls",
            "poll_watch_interval",
            "TLS_POLL_WATCH_INTERVAL",
        );

        check_table_empty(&table, "tls");
    }

    fn parse_tos(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "tos");

        if let Some(v) = t_duration(&mut table, "tos", "accept_timeout", "TOS_ACCEPT_TIMEOUT") {
            self.tos.accept_timeout = v;
        }

        check_table_empty(&table, "tos");
    }

    fn parse_user_delete(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "user_delete");

        if let Some(v) = t_bool(
            &mut table,
            "user_delete",
            "enable_self_delete",
            "USER_ENABLE_SELF_DELETE",
        ) {
            self.user_delete.enable_self_delete = v;
        }

        check_table_empty(&table, "user_delete");
    }

    fn parse_user_pictures(&mut self, table: &mut toml::Table, secrets: &mut RauthySecrets) {
        let mut table = t_table(table, "user_pictures");

        if let Some(v) = t_str(
            &mut table,
            "user_pictures",
            "storage_type",
            "PICTURE_STORAGE_TYPE",
        ) {
            if !["db", "file", "s3", "disabled"].contains(&v.as_str()) {
                panic!("`user_pictures.storage_type` must be one of: db file s3 disabled");
            }
            self.user_pictures.storage_type = v.into();
        }
        if let Some(v) = t_str(&mut table, "user_pictures", "path", "PICTURE_PATH") {
            self.user_pictures.path = v.into();
        }

        if let Some(v) = t_str(&mut table, "user_pictures", "s3_url", "PIC_S3_URL") {
            self.user_pictures.s3_url = v.into();
        }
        if let Some(v) = t_str(&mut table, "user_pictures", "bucket", "PIC_S3_BUCKET") {
            self.user_pictures.bucket = Some(v);
        }
        if let Some(v) = t_str(&mut table, "user_pictures", "region", "PIC_S3_REGION") {
            self.user_pictures.region = Some(v);
        }
        if let Some(v) = t_str(&mut table, "user_pictures", "s3_key", "PIC_S3_KEY") {
            if v == FROM_SECRETS {
                self.user_pictures.s3_key = mem::take(&mut secrets.user_pictures.s3_key);
            } else {
                self.user_pictures.s3_key = Some(v);
            }
        }
        if let Some(v) = t_str(&mut table, "user_pictures", "s3_secret", "PIC_S3_SECRET") {
            if v == FROM_SECRETS {
                self.user_pictures.s3_secret = mem::take(&mut secrets.user_pictures.s3_secret);
            } else {
                self.user_pictures.s3_secret = Some(v);
            }
        }
        if let Some(v) = t_bool(
            &mut table,
            "user_pictures",
            "s3_path_style",
            "PIC_S3_PATH_STYLE",
        ) {
            self.user_pictures.s3_path_style = v;
        }

        if let Some(v) = t_u16(
            &mut table,
            "user_pictures",
            "upload_limit_mb",
            "PICTURE_UPLOAD_LIMIT_MB",
        ) {
            self.user_pictures.upload_limit_mb = v;
        }
        if let Some(v) = t_bool(&mut table, "user_pictures", "public", "PICTURE_PUBLIC") {
            self.user_pictures.public = v;
        }

        check_table_empty(&table, "user_pictures");
    }

    fn parse_user_registration(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "user_registration");

        if let Some(v) = t_bool(&mut table, "user_registration", "enable", "OPEN_USER_REG") {
            self.user_registration.enable = v;
        }
        if let Some(v) = t_str_or_vec(
            &mut table,
            "user_registration",
            "domain_restriction",
            "USER_REG_DOMAIN_RESTRICTION",
        ) {
            self.user_registration.domain_restriction =
                v.into_iter().map(|v| v.to_lowercase()).collect();
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "user_registration",
            "domain_blacklist",
            "USER_REG_DOMAIN_BLACKLIST",
        ) {
            self.user_registration.domain_blacklist =
                v.into_iter().map(|v| v.to_lowercase()).collect();
        }
        if let Some(v) = t_bool(
            &mut table,
            "user_registration",
            "allow_open_redirect",
            "USER_REG_OPEN_REDIRECT",
        ) {
            self.user_registration.allow_open_redirect = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "user_registration",
            "post_reset_redirect_uri",
            "USER_REG_POST_RESET_REDIRECT_URI",
        ) {
            self.user_registration.post_reset_redirect_uri = Some(v);
        }
        if let Some(v) = t_bool(
            &mut table,
            "user_registration",
            "reject_plus_subaddressing",
            "USER_REG_REJECT_PLUS_SUBADDRESSING",
        ) {
            self.user_registration.reject_plus_subaddressing = v;
        }
        if let Some(v) = t_str_vec(
            &mut table,
            "user_registration",
            "reserved_names",
            "USER_REG_RESERVED_NAMES",
        ) {
            self.user_registration.reserved_names =
                v.into_iter().map(|name| name.to_lowercase()).collect();
        }

        if let Some(v) = t_bool(
            &mut table,
            "user_registration",
            "danger_reg_acc_init_immediate",
            "USER_REG_DANGER_REG_ACC_INIT_IMMEDIATE",
        ) {
            self.user_registration.danger_reg_acc_init_immediate = v;
        }

        check_table_empty(&table, "user_registration");
    }

    fn parse_user_values(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "user_values");

        if let Some(v) = t_str(&mut table, "user_values", "given_name", "") {
            self.user_values.given_name = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "family_name", "") {
            self.user_values.family_name = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "birthdate", "") {
            self.user_values.birthdate = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "street", "") {
            self.user_values.street = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "zip", "") {
            self.user_values.zip = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "city", "") {
            self.user_values.city = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "country", "") {
            self.user_values.country = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "phone", "") {
            self.user_values.phone = UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_str(&mut table, "user_values", "tz", "") {
            self.user_values.tz = UserValueConfigValue::from(v.as_str());
        }

        if let Some(v) = t_bool(
            &mut table,
            "user_values",
            "revalidate_during_login",
            "USER_VALUES_REVALIDATE_DURING_LOGIN",
        ) {
            self.user_values.revalidate_during_login = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "user_values",
            "name_order_reverse",
            "USER_VALUES_NAME_ORDER_REVERSE",
        ) {
            self.user_values.name_order_reverse = v;
        }
        if let Some(v) = t_u16(
            &mut table,
            "user_values",
            "password_reset_redirect_timeout",
            "PASSWORD_RESET_REDIRECT_TIMEOUT",
        ) {
            self.user_values.password_reset_redirect_timeout = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "user_values",
            "self_service_email_change_deny",
            "USER_VALUES_SELF_SERVICE_EMAIL_CHANGE_DENY",
        ) {
            self.user_values.self_service_email_change_deny = v;
        }

        let mut pref_username = t_table(&mut table, "preferred_username");

        if let Some(v) = t_str(
            &mut pref_username,
            "user_values.preferred_username",
            "preferred_username",
            "PREFERRED_USERNAME",
        ) {
            self.user_values.preferred_username.preferred_username =
                UserValueConfigValue::from(v.as_str());
        }
        if let Some(v) = t_bool(
            &mut pref_username,
            "user_values.preferred_username",
            "immutable",
            "PREFERRED_USERNAME_IMMUTABLE",
        ) {
            self.user_values.preferred_username.immutable = v;
        }
        if let Some(v) = t_str_vec(
            &mut pref_username,
            "user_values.preferred_username",
            "blacklist",
            "",
        ) {
            self.user_values.preferred_username.blacklist =
                v.into_iter().map(Cow::from).collect::<Vec<_>>();
        }
        if let Some(v) = t_str(
            &mut pref_username,
            "user_values.preferred_username",
            "regex_rust",
            "",
        ) {
            RE_PREFERRED_USERNAME
                .set(
                    Regex::new(&v)
                        .expect("Invalid value for user_values.preferred_username.regex_rust"),
                )
                .unwrap();
        }
        if let Some(v) = t_str(
            &mut pref_username,
            "user_values.preferred_username",
            "pattern_html",
            "",
        ) {
            self.user_values.preferred_username.pattern_html = v.into();
        }
        self.user_values.preferred_username.pattern_hint = t_str(
            &mut pref_username,
            "user_values.preferred_username",
            "pattern_hint",
            "",
        );
        if let Some(v) = t_bool(
            &mut pref_username,
            "user_values.preferred_username",
            "email_fallback",
            "PREFERRED_USERNAME_EMAIL_FALLBACK",
        ) {
            self.user_values.preferred_username.email_fallback = v;
        }

        // linux username regex as fallback
        let _ = RE_PREFERRED_USERNAME.set(RE_LINUX_USERNAME.clone());

        check_table_empty(&pref_username, "user_values.preferred_username");
        check_table_empty(&table, "user_values");
    }

    fn parse_webauthn(&mut self, table: &mut toml::Table) {
        let mut table = t_table(table, "webauthn");

        if let Some(v) = t_str(&mut table, "webauthn", "rp_id", "RP_ID") {
            self.webauthn.rp_id = v;
        }
        if let Some(v) = t_str(&mut table, "webauthn", "rp_origin", "RP_ORIGIN") {
            self.webauthn.rp_origin = v;
        }
        if let Some(v) = t_str(&mut table, "webauthn", "rp_name", "RP_NAME") {
            self.webauthn.rp_name = v.into();
        }
        if let Some(v) = t_duration(&mut table, "webauthn", "req_exp", "WEBAUTHN_REQ_EXP") {
            self.webauthn.req_exp = v;
        }
        if let Some(v) = t_duration(&mut table, "webauthn", "data_exp", "WEBAUTHN_DATA_EXP") {
            self.webauthn.data_exp = v;
        }
        if let Some(v) = t_duration(&mut table, "webauthn", "renew_exp", "WEBAUTHN_RENEW_EXP") {
            self.webauthn.renew_exp = v;
        }
        if let Some(v) = t_bool(&mut table, "webauthn", "force_uv", "WEBAUTHN_FORCE_UV") {
            self.webauthn.force_uv = v;
        }
        if let Some(v) = t_bool(
            &mut table,
            "webauthn",
            "no_password_exp",
            "WEBAUTHN_NO_PASSWORD_EXPIRY",
        ) {
            self.webauthn.no_password_exp = v;
        }

        if let Some(v) = t_bool(
            &mut table,
            "webauthn",
            "optimistic_attestation",
            "WEBAUTHN_OPT_ATTESTATION",
        ) {
            self.webauthn.optimistic_attestation = v;
        }
        if let Some(v) = t_str(
            &mut table,
            "webauthn",
            "force_passkey_cert_level",
            "WEBAUTHN_PK_CERT_LEVEL",
        ) {
            self.webauthn.force_passkey_cert_level = Some(
                v.parse()
                        .expect("Cannot parse webauthn.force_passkey_cert_level - expected one of: FIDO_CERTIFIED, FIDO_CERTIFIED_L1, FIDO_CERTIFIED_L1plus, FIDO_CERTIFIED_L2, FIDO_CERTIFIED_L2plus, FIDO_CERTIFIED_L3, FIDO_CERTIFIED_L3plus"),
            );
        }
        if let Some(values) = t_str_vec(
            &mut table,
            "webauthn",
            "force_passkey_protection",
            "WEBAUTHN_PK_PROT",
        ) && !values.is_empty()
        {
            let mut prot = KeyProtectionMask::default();
            for v in values {
                prot = prot.insert(
                    v.parse()
                            .expect("Cannot parse entry of webauthn.force_passkey_protection - expected one of: software, hardware, tee, secure_element, remote_handle"),
                );
            }
            self.webauthn.force_passkey_protection = Some(prot);
        }
        if let Some(values) = t_str_vec(
            &mut table,
            "webauthn",
            "force_passkey_attachment",
            "WEBAUTHN_PK_ATT",
        ) && !values.is_empty()
        {
            let mut att = AttachmentHintMask::default();
            for v in values {
                att = att.insert(
                    v.parse()
                            .expect("Cannot parse entry of webauthn.force_passkey_attachment - expected one of: internal, external, wired, wireless, nfc, bluetooth, network, wifi_direct, smart"),
                );
            }
            self.webauthn.force_passkey_attachment = Some(att);
        }
        if let Some(v) = t_str(
            &mut table,
            "webauthn",
            "passkey_reg_type",
            "WEBAUTHN_PASSKEY_REG_TYPE",
        ) {
            self.webauthn.passkey_reg_type = parse_passkey_reg_type(&v);
        }

        check_table_empty(&table, "webauthn");
    }

    pub fn validate(&self) {
        if !self.database.hiqlite
            && (self.database.pg_host.is_none()
                || self.database.pg_user.is_none()
                || self.database.pg_password.is_none())
        {
            panic!("Database set to Postgres but missing `database.pg_*` config");
        }

        if self.device_grant.user_code_length > 255 {
            panic!("device_grant.user_code_length must be <=255");
        }

        if !(POW_DIFFICULTY_MIN..=POW_DIFFICULTY_MAX).contains(&self.pow.difficulty) {
            panic!(
                "`pow.difficulty` must be within {POW_DIFFICULTY_MIN}..={POW_DIFFICULTY_MAX}, it is: {}",
                self.pow.difficulty
            );
        }

        if !(1..=100).contains(&self.lifetimes.refresh_nbf_skew_percent) {
            panic!(
                "`lifetimes.refresh_nbf_skew_percent` must be within 1..=100, it is: {}",
                self.lifetimes.refresh_nbf_skew_percent
            );
        }

        if let Err(err) = validate_max_document_bytes(self.ephemeral_clients.max_document_bytes) {
            panic!("{err}");
        }

        validate_cron("geo.maxmind_update_cron", &self.geo.maxmind_update_cron);
        validate_cron(
            "geo.ip2location_update_cron",
            &self.geo.ip2location_update_cron,
        );
        self.validate_geo();
        validate_cron(
            "lifetimes.jwk_autorotate_cron",
            &self.lifetimes.jwk_autorotate_cron,
        );
        validate_cron("logging.log_file_cleanup", &self.logging.log_file_cleanup);
        self.validate_ephemeral_clients();
        self.validate_ldap();
        self.validate_reg_acc_init_immediate();
        self.validate_used_after_db_init();

        if self.dynamic_clients.enable && self.dynamic_clients.reg_token.is_none() {
            warn!(
                "Open dynamic client registration - consider setting a registration token, if possible."
            );
        }

        if self.email.smtp_conn_mode == SmtpConnMode::XOauth2
            || self.email.smtp_conn_mode == SmtpConnMode::MicrosoftGraph
        {
            if self.email.xoauth_url.is_none() {
                panic!("'xoauth_url' not set");
            }
            if self.email.xoauth_client_id.is_none() {
                panic!("'xoauth_client_id' not set");
            }
            if self.email.xoauth_client_secret.is_none() {
                panic!("'xoauth_client_secret' not set");
            }
            if self.email.xoauth_scope.is_none() {
                panic!("'xoauth_scope' not set");
            }
        }
        if self.email.smtp_conn_mode == SmtpConnMode::MicrosoftGraph
            && self.email.microsoft_graph_uri.is_none()
        {
            panic!("'microsoft_graph_uri' not set");
        }

        if self.encryption.keys.is_empty() || self.encryption.key_active.is_empty() {
            panic!("Missing `encryption.keys` / `encryption.key_active`");
        }

        if self.geo.block_is_whitelist.unwrap_or(false) && self.geo.country_list.is_empty() {
            panic!(
                "`geolocation.country_list_type` is set to `whitelist` but \
                `geolocation.country_list` is empty, this will not work, because it would block \
                all requests."
            );
        }

        if self.server.pub_url.is_empty() {
            panic!("Empty `server.pub_url`");
        }
        if self.server.pub_url.contains("://") {
            panic!(
                "The `server.pub_url` must not contain the Scheme. Rauthy builds it automatically \
                depending on a few other values."
            );
        }

        // UNIX socket connections carry no peer address, so there is nothing to match against
        // `trusted_proxies` - they pass the trust check via the dummy address instead.
        let is_unix_listen = matches!(self.server.scheme.as_ref(), "unix_http" | "unix_https");
        if self.server.proxy_mode && self.server.trusted_proxies.is_empty() && !is_unix_listen {
            panic!("`server.proxy_mode` is set but `server.trusted_proxies` is empty");
        }

        if self.webauthn.rp_id.is_empty() {
            panic!("`webauthn.rp_id` is missing");
        }
        if self.webauthn.rp_origin.is_empty() {
            panic!("`webauthn.rp_origin` is missing");
        }
        let (_, webauthn_port) = self
            .webauthn
            .rp_origin
            .rsplit_once(':')
            .expect("Invalid format for `webauthn.rp_origin` - missing port");
        if webauthn_port.parse::<u16>().is_err() {
            panic!("Invalid value for `webauthn.rp_origin` port");
        }
    }
}

impl Vars {
    /// Settings that are only used after `DB::init()`. An invalid value would panic there with
    /// the storage layer already running, or even later at runtime, like the time zone during an
    /// E-Mail send. Rejecting them here makes them fail before anything was started.
    fn validate_used_after_db_init(&self) {
        if self.database.sched_user_exp.is_zero() {
            panic!("`database.sched_user_exp` must be greater than 0");
        }

        if let Err(err) = self.email.smtp_from.parse::<lettre::message::Mailbox>() {
            panic!(
                "Invalid `email.smtp_from` '{}': {err}",
                self.email.smtp_from
            );
        }

        self.validate_smtp();

        self.email.tz_fmt.validate();

        if self.events.matrix_user_id.is_some() {
            if self.events.matrix_room_id.is_none() {
                panic!("`events.matrix_user_id` is set but `events.matrix_room_id` is not");
            }
            if self.events.matrix_access_token.is_none()
                && self.events.matrix_user_password.is_none()
            {
                panic!(
                    "`events.matrix_user_id` is set, but neither `events.matrix_access_token` nor \
                    `events.matrix_user_password`"
                );
            }
        }

        let pic = &self.user_pictures;
        if pic.storage_type == "s3" {
            for (key, value) in [
                ("s3_url", &pic.s3_url),
                ("bucket", &pic.bucket),
                ("region", &pic.region),
                ("s3_key", &pic.s3_key),
                ("s3_secret", &pic.s3_secret),
            ] {
                if value.is_none() {
                    panic!(
                        "`user_pictures.storage_type` is `s3` but `user_pictures.{key}` is not set"
                    );
                }
            }
            if let Some(url) = &pic.s3_url
                && let Err(err) = url.parse::<reqwest::Url>()
            {
                panic!("Invalid `user_pictures.s3_url` '{url}': {err}");
            }
        }

        if let Ok(from) = env::var("MIGRATE_DB_FROM")
            && !from.starts_with("sqlite:")
            && !from.starts_with("postgres")
        {
            panic!("`MIGRATE_DB_FROM` must start with `sqlite:` or `postgres`");
        }
        if env::var("MIGRATE_DB_FROM").is_ok_and(|from| from.starts_with("postgres")) {
            for (key, value) in [
                ("migrate_pg_host", &self.database.migrate_pg_host),
                ("migrate_pg_user", &self.database.migrate_pg_user),
                ("migrate_pg_password", &self.database.migrate_pg_password),
            ] {
                if value.is_none() {
                    panic!("`MIGRATE_DB_FROM` is Postgres but `database.{key}` is not set");
                }
            }
        }
    }

    /// The mailer reads these when it connects, after `DB::init()`.
    fn validate_smtp(&self) {
        use lettre::transport::smtp::client::{Certificate, TlsParameters};
        use rustls::pki_types::CertificateDer;
        use rustls::pki_types::pem::PemObject;

        let email = &self.email;
        let Some(smtp_url) = &email.smtp_url else {
            return;
        };
        if !matches!(
            email.smtp_conn_mode,
            SmtpConnMode::Default | SmtpConnMode::XOauth2
        ) || email.smtp_tls_mode == EmailTlsMode::DangerInsecure
        {
            return;
        }

        if email.smtp_username.is_none() {
            panic!("`email.smtp_url` is set but `email.smtp_username` is not");
        }
        if email.smtp_conn_mode == SmtpConnMode::Default && email.smtp_password.is_none() {
            panic!("`email.smtp_url` is set but `email.smtp_password` is not");
        }

        if let Some(root_ca) = &email.root_ca {
            // `Certificate::from_pem()` accepts input without any certificate in it.
            match CertificateDer::pem_slice_iter(root_ca.as_bytes()).collect::<Result<Vec<_>, _>>()
            {
                Ok(certs) if certs.is_empty() => {
                    panic!("Invalid `email.root_ca`: no PEM certificate found")
                }
                Ok(_) => {}
                Err(err) => panic!("Invalid `email.root_ca`: {err}"),
            }
            let cert = Certificate::from_pem(root_ca.as_bytes())
                .unwrap_or_else(|err| panic!("Invalid `email.root_ca`: {err}"));
            if let Err(err) = TlsParameters::builder(smtp_url.clone())
                .add_root_certificate(cert)
                .build_rustls()
            {
                panic!("Cannot use `email.root_ca` for `email.smtp_url` '{smtp_url}': {err}");
            }
        }
    }

    fn validate_geo(&self) {
        let geo = &self.geo;
        let ip2location_configured = geo.ip2location_db_path.is_some()
            || geo
                .ip2location_download_token
                .as_deref()
                .is_some_and(|t| !t.is_empty());

        match geo.db_type {
            GeoDbType::Maxmind => {
                if ip2location_configured {
                    panic!(
                        "`geolocation.db_type` must be set to `ip2location_lite` or `ip2location` to use an IP2Location database"
                    );
                }
            }
            GeoDbType::Ip2LocationLite | GeoDbType::Ip2Location => {
                let code = geo.ip2location_db_code.as_ref();
                let valid = match geo.db_type {
                    GeoDbType::Ip2LocationLite => ["DB1LITEMMDB", "DB11LITEMMDB"],
                    GeoDbType::Ip2Location => ["DB1MMDB", "DB11MMDB"],
                    GeoDbType::Maxmind => unreachable!(),
                };
                if !valid.contains(&code) {
                    panic!(
                        "Invalid `geolocation.ip2location_db_code` '{code}' for `db_type` '{}': must be `{}` or `{}`",
                        geo.db_type.as_str(),
                        valid[0],
                        valid[1]
                    );
                }
            }
        }
    }

    fn validate_ldap(&self) {
        if self.ldap.plain_text && !self.server.proxy_mode {
            panic!("ldap.plain_text requires server.proxy_mode, TLS must be terminated by a proxy");
        }
    }

    /// `user_registration.danger_reg_acc_init_immediate` sets the password of a new account in the
    /// registration form itself, so Rauthy hands out control over that mailbox address without ever
    /// having proven control over it. The only defense is that the address space is fully
    /// controlled, which is what these values provide, so this rejects anything that is not the
    /// hardened set. `pow.difficulty` is validated in `validate()` for every configuration.
    fn validate_reg_acc_init_immediate(&self) {
        if !self.user_registration.danger_reg_acc_init_immediate {
            return;
        }

        let mut missing = Vec::new();
        if !self.user_registration.enable {
            missing.push("`user_registration.enable = true`");
        }
        if self.user_registration.domain_restriction.is_empty() {
            missing.push("`user_registration.domain_restriction = '<your domain>'`");
        }
        if !self.user_registration.reject_plus_subaddressing {
            missing.push("`user_registration.reject_plus_subaddressing = true`");
        }
        if self.user_registration.reserved_names.is_empty() {
            missing.push("`user_registration.reserved_names` must not be empty");
        }
        if !self.user_values.self_service_email_change_deny {
            missing.push("`user_values.self_service_email_change_deny = true`");
        }
        if self.user_registration.allow_open_redirect {
            missing.push("`user_registration.allow_open_redirect = false`");
        }

        if !missing.is_empty() {
            panic!(
                "`user_registration.danger_reg_acc_init_immediate` is only allowed with all of these:\n{}",
                missing.join("\n")
            );
        }
    }

    /// Only enforced for an enabled feature and an explicitly set `default_scopes`.
    fn validate_ephemeral_clients(&self) {
        let eph = &self.ephemeral_clients;
        let Some(default_scopes) = eph.default_scopes.as_ref() else {
            return;
        };
        if !eph.enable {
            return;
        }

        assert!(
            default_scopes.iter().any(|s| s == "openid"),
            "`ephemeral_clients.default_scopes` must contain `openid` - ephemeral clients are \
            OIDC clients and always need an ID token"
        );
        for scope in default_scopes {
            assert!(
                eph.allowed_scopes.contains(scope),
                "`ephemeral_clients.default_scopes` contains '{scope}', which is not part of \
                `ephemeral_clients.allowed_scopes` - every default scope must also be allowed"
            );
        }
    }
}

#[derive(Debug)]
pub struct VarsDev {
    pub dev_mode: bool,
    pub dpop_http: bool,
    pub insecure_cookie: bool,
    pub provider_callback_url: Option<String>,
}

#[derive(Debug)]
pub struct VarsAccess {
    pub userinfo_strict: bool,
    pub danger_disable_introspect_auth: bool,
    pub rfc_8252_enable: bool,
    pub disable_refresh_token_nbf: bool,
    pub sec_header_block: bool,
    pub session_validate_ip: bool,
    pub password_reset_cookie_binding: bool,
    pub peer_ip_header_name: Option<String>,
    pub cookie_mode: CookieMode,
    pub cookie_set_path: bool,
    pub client_credentials_map_sub: bool,
    pub token_len_limit: u32,
    pub pqc_signatures_enabled: bool,
    pub token_revoke_on_logout: bool,
    pub token_revoke_device_tokens: bool,
    pub whoami_headers: bool,
    pub admin_button_hide: bool,
    pub password_reset_link_always: bool,
    pub redirect_root_to_account: bool,
    pub admin: VarsAccessAdmin,
}

fn parse_country_code_set(values: &[String], parent: &str) -> ahash::HashSet<[char; 2]> {
    values
        .iter()
        .map(|value| {
            country_code_from_alpha_2(value).unwrap_or_else(|| {
                panic!("Cannot parse {parent} entry '{value}': expected two ASCII letters")
            })
        })
        .collect()
}

#[derive(Debug)]
pub struct VarsAccessAdmin {
    pub cidr_allowlist: CidrLookup,
    pub country_allowlist: ahash::HashSet<[char; 2]>,
    pub country_block_unknown: bool,
}

#[derive(Debug)]
pub struct VarsClientsDashboard {
    pub disable: bool,
    pub session_guard: bool,
    pub root_redirect: bool,
}

#[derive(Debug)]
pub struct VarsAuthHeaders {
    pub enable: bool,
    pub enable_pref_username: bool,
    pub percent_encode: bool,
    pub user: Cow<'static, str>,
    pub roles: Cow<'static, str>,
    pub groups: Cow<'static, str>,
    pub email: Cow<'static, str>,
    pub email_verified: Cow<'static, str>,
    pub family_name: Cow<'static, str>,
    pub given_name: Cow<'static, str>,
    pub mfa: Cow<'static, str>,
    pub preferred_username: Cow<'static, str>,
}

#[derive(Debug)]
pub struct VarsBackchannelLogout {
    pub retry_count: u16,
    pub danger_allow_http: bool,
    pub danger_allow_insecure: bool,
    pub token_lifetime: Duration,
    pub allow_clock_skew: Duration,
    pub allowed_token_lifetime: Duration,
}

#[derive(Debug)]
pub struct VarsBootstrap {
    pub admin_email: String,
    pub password_plain: Option<String>,
    pub password_argon2id: Option<String>,
    pub api_key: Option<String>,
    pub api_key_secret: Option<String>,
    pub bootstrap_dir: Cow<'static, str>,
    pub generated_secrets_file: Cow<'static, str>,
    pub generated_secrets_ttl: Duration,
    pub reconcile: bool,
}

#[derive(Debug)]
pub struct VarsConsent {
    pub enable: bool,
    /// At least 1s.
    pub content_cache_ttl: Duration,
    /// `[[consent.sources]]` registry, keyed by `resource`.
    pub sources: BTreeMap<String, VarsConsentSource>,
}

impl VarsConsent {
    /// The registry entry for `resource`, if any.
    #[must_use]
    pub fn source_for(&self, resource: &str) -> Option<&VarsConsentSource> {
        self.sources.get(resource)
    }

    /// `true` if `client` is ephemeral and must request a `resource` but `resource` is `None`:
    /// `consent.enable` is set and `[[consent.sources]]` is not empty.
    #[must_use]
    pub fn missing_required_resource(&self, client: &Client, resource: Option<&str>) -> bool {
        self.enable && !self.sources.is_empty() && client.is_ephemeral() && resource.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarsConsentSource {
    pub resource: String,
    pub source: ConsentSource,
    pub name: String,
}

impl VarsConsentSource {
    pub fn new(resource: String, source: &str, name: String) -> Result<Self, String> {
        // RFC 8707 §2: absolute URI without a fragment. Matched verbatim against the request
        // `resource`, so it must also pass the same `RE_RESOURCE` validation.
        match reqwest::Url::parse(&resource) {
            Ok(url) if url.fragment().is_none() && RE_RESOURCE.is_match(&resource) => {}
            _ => {
                return Err(format!(
                    "`resource` '{resource}' must be an absolute URI without a fragment, \
                    matching `{}`",
                    RE_RESOURCE.as_str()
                ));
            }
        }
        let source = ConsentSource::parse(source)
            .map_err(|err| format!("`source` for '{resource}': {err}"))?;
        if name.trim().is_empty() {
            return Err(format!("`name` for '{resource}' must not be empty"));
        }

        Ok(Self {
            resource,
            source,
            name,
        })
    }
}

#[derive(Debug)]
pub struct VarsCredStuff {
    /// The detector only ever does something with this enabled: it counts login attempts with a
    /// password per IP and blacklists an IP that exceeds `blacklist_threshold` of them.
    pub enable: bool,
    pub blacklist_duration: Duration,
    pub blacklist_threshold: u32,
    pub scan_window: Duration,
}

#[derive(Debug)]
pub struct VarsDatabase {
    pub hiqlite: bool,
    pub health_check_delay: Duration,

    pub pg_host: Option<String>,
    pub pg_user: Option<String>,
    pub pg_port: u16,
    pub pg_password: Option<String>,
    pub pg_db_name: Cow<'static, str>,
    pub pg_tls: config::SslMode,
    pub pg_tls_no_verify: bool,
    pub pg_tls_root_ca: Option<String>,
    pub pg_max_conn: u16,

    pub migrate_pg_host: Option<String>,
    pub migrate_pg_port: u16,
    pub migrate_pg_user: Option<String>,
    pub migrate_pg_password: Option<String>,
    pub migrate_pg_db_name: Cow<'static, str>,

    pub sched_user_exp: Duration,
    pub sched_user_exp_delete: Option<Duration>,
}

#[derive(Debug)]
pub struct VarsDeviceGrant {
    pub code_lifetime: Duration,
    pub user_code_length: u32,
    pub rate_limit: Option<Duration>,
    pub poll_interval: Duration,
    pub refresh_token_lifetime: Duration,
}

#[derive(Debug)]
pub struct VarsDpop {
    pub force_nonce: bool,
    pub nonce_exp: Duration,
}

#[derive(Debug)]
pub struct VarsDynamicClients {
    pub enable: bool,
    pub allowed_scopes: Vec<Cow<'static, str>>,
    pub default_scopes: Vec<Cow<'static, str>>,
    pub reg_token: Option<String>,
    pub default_token_lifetime: Duration,
    pub secret_auto_rotate: bool,
    pub cleanup_interval: Duration,
    pub cleanup_threshold: Duration,
    pub cleanup_inactive_threshold: Option<Duration>,
    pub rate_limit_reg: Duration,
    /// RFC 8707 allow-list for dynamic clients, which cannot declare `allowed_resources`
    /// themselves. Resolved from the live config on every request, never stored with the
    /// client. Empty by default, which keeps deny-by-default.
    pub allowed_resources: Vec<String>,
    /// Signs the access and id tokens of a dynamic client whose registration requested no
    /// algorithm.
    pub default_token_alg: JwkKeyPairAlg,
}

#[derive(Debug)]
pub struct VarsEmail {
    pub rauthy_admin_email: Option<String>,
    pub sub_prefix: Cow<'static, str>,
    pub smtp_url: Option<String>,
    pub smtp_port: Option<u16>,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<String>,
    pub smtp_from: Cow<'static, str>,
    pub smtp_tls_mode: EmailTlsMode,
    pub connect_retries: u16,
    pub jobs: VarsEmailJobs,
    pub smtp_conn_mode: SmtpConnMode,
    pub xoauth_url: Option<String>,
    pub xoauth_client_id: Option<String>,
    pub xoauth_client_secret: Option<String>,
    pub xoauth_scope: Option<String>,
    pub microsoft_graph_uri: Option<String>,
    pub root_ca: Option<String>,
    pub tz_fmt: VarsEmailTzFmt,
    pub password_exp: Duration,
}

#[derive(Debug, PartialEq)]
pub enum EmailTlsMode {
    Tls,
    StartTls,
    DangerInsecure,
}

impl Display for EmailTlsMode {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            EmailTlsMode::Tls => f.write_str("TLS"),
            EmailTlsMode::StartTls => f.write_str("STARTTLS"),
            EmailTlsMode::DangerInsecure => f.write_str("DANGER-INSECURE (Unencrypted)"),
        }
    }
}

#[derive(Debug)]
pub struct VarsEmailJobs {
    pub orphaned_pickup: Duration,
    pub scheduler_interval: Duration,
    pub batch_size: u16,
    pub batch_delay: Duration,
}

#[derive(Debug)]
pub struct VarsEmailTzFmt {
    pub cs: Cow<'static, str>,
    pub de: Cow<'static, str>,
    pub en: Cow<'static, str>,
    pub es: Cow<'static, str>,
    pub fr: Cow<'static, str>,
    pub it: Cow<'static, str>,
    pub ja: Cow<'static, str>,
    pub ko: Cow<'static, str>,
    pub nl: Cow<'static, str>,
    pub no: Cow<'static, str>,
    pub pl: Cow<'static, str>,
    pub pt: Cow<'static, str>,
    pub ru: Cow<'static, str>,
    pub uk: Cow<'static, str>,
    pub zhhans: Cow<'static, str>,
    pub tz_fallback: Cow<'static, str>,
}

impl VarsEmailTzFmt {
    #[must_use]
    pub fn format(&self, lang: Language) -> &str {
        match lang {
            Language::Cs => &self.cs,
            Language::De => &self.de,
            Language::En => &self.en,
            Language::Es => &self.es,
            Language::Fr => &self.fr,
            Language::It => &self.it,
            Language::Ja => &self.ja,
            Language::Ko => &self.ko,
            Language::Nb => &self.no,
            Language::Nl => &self.nl,
            Language::Pl => &self.pl,
            Language::Pt => &self.pt,
            Language::Ru => &self.ru,
            Language::Uk => &self.uk,
            Language::ZhHans => &self.zhhans,
        }
    }

    /// # Panics
    ///
    /// If `tz_fallback` is not a known time zone, or a format has an unknown specifier. Rendering a
    /// timestamp in an email relies on both.
    fn validate(&self) {
        let Some(tz) = find_time_zone(&self.tz_fallback) else {
            panic!(
                "Invalid time zone for `email.tz_fmt.tz_fallback` '{}'",
                self.tz_fallback
            );
        };
        let now = Timestamp::now().to_zoned_datetime(tz);

        for lang in Language::as_iter() {
            let fmt = self.format(lang);
            if let Err(err) = strtime::format(fmt, &now) {
                panic!("Invalid time format in `email.tz_fmt` for {lang:?} '{fmt}': {err}");
            }
        }
    }
}

#[derive(Debug)]
pub struct VarsEncryption {
    pub key_active: String,
    pub keys: Vec<String>,
}

/// The local parts that are reserved when `[user_registration].reserved_names` is not set.
///
/// RFC 2142 defines `allowance`, `abuse`, `help`, `hostmaster`, `postmaster`, `privacy`, `usenet`,
/// and team addresses like `webmaster` / `ftp`. Mail daemons and system accounts are included
/// because a self-registration for one of them claims a mailbox that is almost never owned by a
/// real user.
fn default_reserved_names() -> Vec<String> {
    [
        "abuse",
        "admin",
        "administrator",
        "daemon",
        "ftp",
        "hostmaster",
        "mailnull",
        "mailer-daemon",
        "noc",
        "no-reply",
        "noreply",
        "null",
        "operator",
        "postmaster",
        "proxy",
        "root",
        "security",
        "support",
        "uucp",
        "usenet",
        "webmaster",
        "www",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect()
}

/// `ephemeral_clients.max_document_bytes` must leave room for a minimal CIMD document.
pub fn validate_max_document_bytes(v: u32) -> Result<(), String> {
    if v < 1024 {
        Err(format!(
            "ephemeral_clients.max_document_bytes must be >= 1024, got {v}"
        ))
    } else {
        Ok(())
    }
}

/// `sec min hour day_of_month month day_of_week [year]`, or a plain 5-field expression without the
/// seconds. Day-of-week numbers follow standard cron: `0` and `7` are Sunday, `1` is Monday. If
/// both day fields are restricted, a match in either one is enough.
pub fn parse_cron(v: &str) -> Result<Cron, CronError> {
    CronParser::builder()
        .seconds(Seconds::Optional)
        .year(Year::Optional)
        .build()
        .parse(v)
}

/// Schedulers `.unwrap()` the parsed cron and its next occurrence inside a spawned task, where a
/// panic would only be logged and silently stop the job - so reject such values at startup.
pub fn validate_cron(key: &str, v: &str) {
    let schedule =
        parse_cron(v).unwrap_or_else(|err| panic!("Invalid cron expression for `{key}`: {err}"));
    if let Err(err) = schedule.find_next_occurrence(&ZonedDateTime::now(), false) {
        panic!("`{key}` has no future occurrence: {v}: {err}");
    }
}

#[derive(Debug)]
pub struct VarsEphemeralClients {
    pub enable: bool,
    pub enable_web_id: bool,
    pub enable_solid_aud: bool,
    pub force_mfa: bool,
    pub allowed_flows: Vec<Cow<'static, str>>,
    pub allowed_scopes: Vec<Cow<'static, str>>,
    /// Scopes always granted to an ephemeral client, regardless of the request.
    /// `None` (unset or empty) means `allowed_scopes`. A set list must contain `openid` and
    /// be a subset of `allowed_scopes`.
    pub default_scopes: Option<Vec<Cow<'static, str>>>,
    pub cache_lifetime: Duration,
    /// RFC 8707: when an ephemeral client document declares no `allowed_resources`,
    /// a requested `resource` is rejected by default. Setting this to `true` lets such
    /// clients request any resource, which can be an easy privilege-escalation vector;
    /// only enable it if you fully understand the implications and have a good reason.
    /// Default deny.
    pub danger_allow_unvalidated_resource: bool,
    /// A dynamic client registration is always rejected when it advertises a grant type
    /// Rauthy does not support. Some spec-valid CIMD clients (e.g. claude.ai) advertise
    /// an unsupported grant (`urn:ietf:params:oauth:grant-type:jwt-bearer`) in their
    /// metadata document without ever using it. Setting this to `true` lets an ephemeral
    /// (CIMD) client document through by sanitizing — stripping — the unsupported grant
    /// types, rather than rejecting the whole document. This applies ONLY to ephemeral
    /// clients; dynamic client registration (DCR) and admin-managed clients keep rejecting
    /// unknown grant types. Default reject.
    pub ignore_unknown_auth_flows: bool,
    /// RFC 8707 allow-list applied when an ephemeral client document declares no
    /// `allowed_resources` of its own. Keeps deny-by-default while letting an operator
    /// permit specific resources without `danger_allow_unvalidated_resource`.
    pub allowed_resources: Vec<String>,
    /// The maximum size in bytes of a remote ephemeral client document.
    /// Larger documents will be rejected.
    pub max_document_bytes: u32,
    /// Ephemeral client URLs that resolve to loopback, private, link-local or otherwise
    /// non-public addresses are rejected by default to prevent SSRF into internal services.
    /// Only set this to `true` for local development with a metadata server on a private address.
    /// Ephemeral lookups follow redirects only to https and never use system proxies.
    pub danger_allow_private_addresses: bool,
}

#[derive(Debug)]
pub struct VarsEvents {
    pub email: Option<String>,

    pub matrix_user_id: Option<String>,
    pub matrix_room_id: Option<String>,
    pub matrix_access_token: Option<String>,
    pub matrix_user_password: Option<String>,
    pub matrix_server_url: Cow<'static, str>,
    pub matrix_root_ca_path: Option<String>,
    pub matrix_danger_disable_tls_validation: bool,
    pub matrix_error_no_panic: bool,

    pub slack_webhook: Option<String>,

    pub notify_level_email: EventLevel,
    pub notify_level_matrix: EventLevel,
    pub notify_level_slack: EventLevel,
    pub persist_level: EventLevel,
    pub cleanup_threshold: Duration,
    pub generate_token_issued: bool,

    pub level_new_user: EventLevel,
    pub level_user_email_change: EventLevel,
    pub level_user_password_reset: EventLevel,
    pub level_rauthy_admin: EventLevel,
    pub level_rauthy_version: EventLevel,
    pub level_jwks_rotate: EventLevel,
    pub level_secrets_migrated: EventLevel,
    pub level_rauthy_start: EventLevel,
    pub level_rauthy_healthy: EventLevel,
    pub level_rauthy_unhealthy: EventLevel,
    pub level_ip_blacklisted: EventLevel,
    pub level_cred_stuff: EventLevel,
    pub level_backchannel_logout_failed: EventLevel,
    pub level_force_logout: EventLevel,
    pub level_user_login_revoke: EventLevel,
    pub level_consent_granted: EventLevel,
    pub level_consent_revoked: EventLevel,
    pub level_scim_task_failed: EventLevel,
    pub level_email_send_error: EventLevel,
    pub level_suspicious_request: EventLevel,
    pub level_new_login_location: EventLevel,
    pub level_token_issued: EventLevel,
    pub level_ldap_login: EventLevel,
    pub level_group_created: EventLevel,
    pub level_group_updated: EventLevel,
    pub level_group_deleted: EventLevel,
    pub level_role_created: EventLevel,
    pub level_role_updated: EventLevel,
    pub level_role_deleted: EventLevel,
    pub level_user_groups_changed: EventLevel,
    pub level_user_roles_changed: EventLevel,
    pub level_user_deleted: EventLevel,

    pub level_failed_logins_25: EventLevel,
    pub level_failed_logins_20: EventLevel,
    pub level_failed_logins_15: EventLevel,
    pub level_failed_logins_10: EventLevel,
    pub level_failed_logins_7: EventLevel,
    pub level_failed_login: EventLevel,

    pub disable_app_version_check: bool,
}

#[derive(Debug)]
pub struct ConfigVarsFedCM {
    pub experimental_enable: bool,
    pub session_lifetime: u32,
    pub session_timeout: u32,
}

#[derive(Debug)]
pub struct ConfigVarsGeo {
    pub block_is_whitelist: Option<bool>,
    pub block_unknown: bool,
    pub country_header: Option<String>,
    pub country_list: ahash::HashSet<[char; 2]>,
    pub maxmind_account_id: Option<String>,
    pub maxmind_license_key: Option<String>,
    pub maxmind_db_dir: Cow<'static, str>,
    pub maxmind_db_type: Cow<'static, str>,
    pub maxmind_update_cron: Cow<'static, str>,
    pub db_type: GeoDbType,
    pub ip2location_db_path: Option<String>,
    pub ip2location_db_dir: Cow<'static, str>,
    pub ip2location_db_code: Cow<'static, str>,
    pub ip2location_download_token: Option<String>,
    pub ip2location_update_cron: Cow<'static, str>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GeoDbType {
    #[default]
    Maxmind,
    Ip2LocationLite,
    Ip2Location,
}

impl GeoDbType {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Maxmind => "maxmind",
            Self::Ip2LocationLite => "ip2location_lite",
            Self::Ip2Location => "ip2location",
        }
    }
}

impl FromStr for GeoDbType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "maxmind" => Ok(Self::Maxmind),
            "ip2location_lite" => Ok(Self::Ip2LocationLite),
            "ip2location" => Ok(Self::Ip2Location),
            _ => Err(format!(
                "Invalid value for geolocation.db_type: '{s}' - expected one of: maxmind,                 ip2location_lite, ip2location"
            )),
        }
    }
}

#[derive(Debug)]
pub struct VarsHashing {
    pub argon2_m_cost: u32,
    pub argon2_t_cost: u32,
    pub argon2_p_cost: u32,
    pub max_hash_threads: u32,
    pub hash_await_warn_time: Duration,
}

#[derive(Debug)]
pub struct VarsHttpClient {
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    pub min_tls: Cow<'static, str>,
    pub idle_timeout: Duration,
    pub danger_unencrypted: bool,
    pub danger_insecure: bool,
    pub root_ca_bundle: Option<String>,
}

#[derive(Debug)]
pub struct VarsI18n {
    pub filter_lang_common: Vec<Cow<'static, str>>,
    pub filter_lang_admin: Vec<Cow<'static, str>>,
}

#[derive(Debug)]
pub struct VarsIdJag {
    /// `[[id_jag.audiences]]` registry, keyed by `audience`.
    pub audiences: BTreeMap<String, VarsIdJagAudience>,
}

#[derive(Debug)]
pub struct VarsIdJagAudience {
    pub alg: JwkKeyPairAlg,
    pub clients: Vec<String>,
    pub resources: Vec<String>,
    pub scopes: Vec<String>,
}

#[derive(Debug)]
pub struct VarsLifetimes {
    pub refresh_nbf_skew_duration: Duration,
    pub refresh_nbf_skew_percent: u8,
    pub refresh_token_grace_time: Duration,
    pub refresh_token_lifetime: Duration,
    pub session_lifetime: Duration,
    pub session_renew_mfa: bool,
    pub session_timeout: Duration,
    pub magic_link_pwd_reset: Duration,
    pub magic_link_pwd_first: Duration,
    pub jwk_autorotate_cron: Cow<'static, str>,
}

impl VarsLifetimes {
    /// The `nbf` of a refresh token issued at `iat` with an access token of `access_lifetime`: the
    /// earlier of the access token's `exp` minus `refresh_nbf_skew_duration`, and
    /// `iat + refresh_nbf_skew_percent` of `access_lifetime`. Each rule covers a different kind of
    /// client: the duration the ones that refresh a fixed time before expiry, the percentage the
    /// ones that refresh at a fraction of the window. The percentage wins from an `access_lifetime`
    /// of 500 s on; below it the duration moves `nbf` to, or before, `iat`, which makes the refresh
    /// token valid at its own issuance.
    #[must_use]
    pub fn refresh_token_nbf(&self, iat: Timestamp, access_lifetime: Duration) -> Timestamp {
        let from_access_exp = iat.add(access_lifetime).sub(self.refresh_nbf_skew_duration);
        let from_iat = iat.add(Duration::from_secs(
            access_lifetime.as_secs() * u64::from(self.refresh_nbf_skew_percent) / 100,
        ));
        from_access_exp.min(from_iat)
    }
}

#[derive(Debug)]
pub struct VarsLogging {
    pub level: Cow<'static, str>,
    pub level_database: Cow<'static, str>,
    pub level_access: Cow<'static, str>,
    pub log_file: Option<PathBuf>,
    pub log_file_cleanup: Cow<'static, str>,
    pub log_file_keep_for: Duration,
    pub log_file_archive_after: Option<Duration>,
    pub log_fmt: Cow<'static, str>,
}

#[derive(Debug)]
pub struct VarsMatrix {
    pub msc3861_enable: bool,
}

#[derive(Debug)]
pub struct VarsMetrics {
    pub bearer_token: Option<String>,
    pub basic_auth: Option<String>,
}

#[derive(Debug)]
pub struct VarsMfa {
    pub admin_force_mfa: bool,
    pub optional_select_mfa: bool,
    pub admin_passkey_only: bool,
}

#[derive(Debug)]
pub struct VarsOtp {
    pub enable: bool,
    pub length: u8,
    pub exp: Duration,
    pub renew_exp: Duration,
    pub digest_len_default: u16,
    pub email: VarsOtpEmail,
    pub time: VarsOtpTime,
}

#[derive(Debug)]
pub struct VarsOtpEmail {
    pub enable: bool,
}

#[derive(Debug)]
pub struct VarsOtpTime {
    pub enable: bool,
}

#[derive(Debug)]
pub struct VarsLdap {
    pub enable: bool,
    pub listen_address: String,
    pub port: u16,
    /// Always lowercase.
    pub base_dn: String,
    /// `None` reuses the `[tls]` certificate.
    pub cert_path: Option<String>,
    pub key_path: Option<String>,
    /// Serves plain LDAP without TLS, only allowed with `server.proxy_mode`.
    pub plain_text: bool,
    /// Skips the per-IP brute-force checks for user binds, the per-user counter still applies.
    pub disable_ip_brute_force_protection: bool,
    /// Open connections at most, further ones wait until one is closed.
    pub max_connections: u32,
}

#[derive(Debug)]
pub struct VarsPam {
    pub remote_password_len: u8,
    pub remote_password_ttl: Duration,
    pub authorized_keys: VarsPamAuthorizedKeys,
}

#[derive(Debug)]
pub struct VarsPamAuthorizedKeys {
    pub authorized_keys_enable: bool,
    pub auth_required: bool,
    pub blacklist_used_keys: bool,
    pub blacklist_cleanup_threshold: Duration,
    pub include_comments: bool,
    pub forced_key_expiry: Duration,
}

#[derive(Debug)]
pub struct VarsPow {
    pub difficulty: u8,
    pub exp: Duration,
}

#[derive(Debug)]
pub struct VarsSsf {
    pub enable: bool,
    pub session_events: bool,
    pub sweep_interval: Duration,
    pub retry_interval: Duration,
}

#[derive(Debug)]
pub struct VarsScim {
    pub sync_delete_groups: bool,
    pub sync_delete_users: bool,
    pub retry_count: u16,
}

#[derive(Debug)]
pub struct VarsServer {
    pub listen_address: Cow<'static, str>,
    pub port_http: u16,
    pub port_https: u16,
    pub scheme: Cow<'static, str>,
    pub uds_permissions: UdsPermissions,
    pub pub_url: String,
    pub http_workers: u16,
    pub proxy_mode: bool,
    pub trusted_proxies: Vec<String>,
    pub additional_allowed_origin_schemes: Vec<String>,
    pub swagger_ui_enable: bool,
    pub swagger_ui_public: bool,
    pub see_keep_alive: Duration,
    pub ssp_threshold: u16,
    pub instance_label: Option<String>,
}

#[derive(Debug)]
pub struct VarsSponsor {
    pub email_reminder_disable: bool,
}

#[derive(Debug)]
pub struct VarsSuspiciousRequests {
    pub blacklist: Duration,
    pub log: bool,
    pub cidr_allowlist: CidrLookup,
}

#[derive(Debug)]
pub struct VarsTemplates {
    pub password_new: VarsTemplatesLanguages,
    pub password_reset: VarsTemplatesLanguages,
    pub email_registered_already: VarsTemplatesLanguages,
    pub email_otp: VarsTemplatesLanguages,
}

#[derive(Debug)]
pub struct VarsTemplatesLanguages {
    pub cs: VarsTemplate,
    pub de: VarsTemplate,
    pub en: VarsTemplate,
    pub es: VarsTemplate,
    pub fr: VarsTemplate,
    pub it: VarsTemplate,
    pub ja: VarsTemplate,
    pub ko: VarsTemplate,
    pub nb: VarsTemplate,
    pub nl: VarsTemplate,
    pub pl: VarsTemplate,
    pub pt: VarsTemplate,
    pub ru: VarsTemplate,
    pub uk: VarsTemplate,
    pub zhhans: VarsTemplate,
}

#[derive(Debug, Clone)]
pub struct VarsTemplate {
    pub subject: Cow<'static, str>,
    pub header: Cow<'static, str>,
    pub text: Option<String>,
    pub click_link: Option<Cow<'static, str>>,
    pub validity: Option<Cow<'static, str>>,
    pub expires: Option<Cow<'static, str>>,
    pub button: Option<Cow<'static, str>>,
    pub footer: Option<String>,
    pub button_text_request_new: Option<Cow<'static, str>>,
}

#[derive(Debug)]
pub struct VarsTls {
    pub cert_path: Option<String>,
    pub key_path: Option<String>,
    pub generate_self_signed: bool,
    pub poll_watch_interval: Option<Duration>,
}

#[derive(Debug)]
pub struct VarsToS {
    pub accept_timeout: Duration,
}

#[derive(Debug)]
pub struct VarsUserDelete {
    pub enable_self_delete: bool,
}

#[derive(Debug)]
pub struct VarsUserPictures {
    pub storage_type: Cow<'static, str>,
    pub path: Cow<'static, str>,
    pub s3_url: Option<String>,
    pub bucket: Option<String>,
    pub region: Option<String>,
    pub s3_key: Option<String>,
    pub s3_secret: Option<String>,
    pub s3_path_style: bool,
    pub upload_limit_mb: u16,
    pub public: bool,
}

#[derive(Debug)]
pub struct VarsUserRegistration {
    pub enable: bool,
    pub domain_restriction: HashSet<String, ahash::RandomState>,
    pub domain_blacklist: Vec<String>,
    pub allow_open_redirect: bool,
    pub post_reset_redirect_uri: Option<String>,
    pub reject_plus_subaddressing: bool,
    pub reserved_names: Vec<String>,
    pub danger_reg_acc_init_immediate: bool,
}

impl VarsUserRegistration {
    pub fn validate_email_domain(&self, email: &str) -> Result<(), Error> {
        if self.domain_restriction.is_empty() && self.domain_blacklist.is_empty() {
            return Ok(());
        }

        let Some((_, domain)) = email.rsplit_once('@') else {
            return Err(Error::bad_request("Invalid E-Mail address"));
        };

        if !self.domain_restriction.is_empty() {
            if !self
                .domain_restriction
                .iter()
                .any(|restricted| domain.eq_ignore_ascii_case(restricted))
            {
                let mut domains: Vec<&str> =
                    self.domain_restriction.iter().map(String::as_str).collect();
                domains.sort_unstable();
                let restricted = domains
                    .iter()
                    .map(|d| format!("@{d}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Error::bad_request(format!(
                    "Domains are restricted to '{restricted}'"
                )));
            }
        } else if self
            .domain_blacklist
            .iter()
            .any(|blacklisted| domain.eq_ignore_ascii_case(blacklisted))
        {
            return Err(Error::bad_request("Domain is blacklisted"));
        }

        Ok(())
    }

    pub fn validate_email_name(&self, email: &str) -> Result<(), Error> {
        if !self.reject_plus_subaddressing && self.reserved_names.is_empty() {
            return Ok(());
        }

        let Some((local, _)) = email.split_once('@') else {
            return Err(Error::bad_request("Invalid E-Mail address"));
        };

        if self.reject_plus_subaddressing && local.contains('+') {
            return Err(Error::bad_request(
                "Subaddressed E-Mail addresses are not allowed",
            ));
        }

        let local = local.to_lowercase();
        for reserved in &self.reserved_names {
            if local == *reserved {
                return Err(Error::not_accepted(format!(
                    "The E-Mail address '{local}' is reserved"
                )));
            }
        }

        Ok(())
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VarsUserValuesConfig {
    pub given_name: UserValueConfigValue,
    pub family_name: UserValueConfigValue,
    pub birthdate: UserValueConfigValue,
    pub street: UserValueConfigValue,
    pub zip: UserValueConfigValue,
    pub city: UserValueConfigValue,
    pub country: UserValueConfigValue,
    pub phone: UserValueConfigValue,
    pub tz: UserValueConfigValue,
    pub revalidate_during_login: bool,
    pub name_order_reverse: bool,
    pub password_reset_redirect_timeout: u16,
    pub self_service_email_change_deny: bool,
    pub preferred_username: VarsUserPreferredUsername,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct VarsUserPreferredUsername {
    pub preferred_username: UserValueConfigValue,
    pub immutable: bool,
    pub blacklist: Vec<Cow<'static, str>>,
    // The Rust regex will not be saved here, but as a dedicated static
    // value instead, so it can easily be used with the `validator` crate
    // in macros.
    // pub regex_rust: String,
    pub pattern_html: Cow<'static, str>,
    pub pattern_hint: Option<String>,
    pub email_fallback: bool,
}

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum UserValueConfigValue {
    Required,
    Optional,
    Hidden,
}

impl From<&str> for UserValueConfigValue {
    fn from(s: &str) -> Self {
        match s {
            "required" => Self::Required,
            "optional" => Self::Optional,
            "hidden" => Self::Hidden,
            _ => panic!("Invalid value for `UserValueConfig` in `user_values`: {s}"),
        }
    }
}

#[derive(Debug)]
pub struct VarsWebauthn {
    pub rp_id: String,
    pub rp_origin: String,
    pub rp_name: Cow<'static, str>,
    pub req_exp: Duration,
    pub data_exp: Duration,
    pub renew_exp: Duration,
    pub force_uv: bool,
    pub no_password_exp: bool,
    pub optimistic_attestation: bool,
    pub force_passkey_cert_level: Option<MdsCertLevel>,
    pub force_passkey_protection: Option<KeyProtectionMask>,
    pub force_passkey_attachment: Option<AttachmentHintMask>,
    /// Never empty and without duplicates. The first one is the default in the UI.
    pub passkey_reg_type: Vec<PasskeyRegType>,
}

impl VarsWebauthn {
    #[must_use]
    pub fn is_passkey_reg_type_allowed(&self, resident_key: bool) -> bool {
        let typ = if resident_key {
            PasskeyRegType::ResidentKey
        } else {
            PasskeyRegType::Default
        };
        self.passkey_reg_type.contains(&typ)
    }

    /// The allowed values, space-separated, in the configured order.
    pub fn passkey_reg_type_str(&self) -> String {
        self.passkey_reg_type
            .iter()
            .map(PasskeyRegType::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PasskeyRegType {
    Default,
    ResidentKey,
}

impl PasskeyRegType {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::ResidentKey => "resident_key",
        }
    }
}

impl FromStr for PasskeyRegType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "default" => Ok(Self::Default),
            "resident_key" => Ok(Self::ResidentKey),
            _ => Err(format!(
                "Invalid value for webauthn.passkey_reg_type: '{s}' - expected one of: default, \
                resident_key"
            )),
        }
    }
}

#[derive(Debug)]
pub struct VarsAtproto {
    pub enable: bool,
    pub auto_onboarding: bool,
}

#[derive(Debug)]
pub struct VarsAuthProviders {
    /// Answers an `/oidc/authorize` with an `idp_hint` from the backend, without the login page.
    pub server_side_hint: bool,
}

pub fn check_table_empty(table: &toml::Table, tbl_name: &str) {
    if !table.is_empty() {
        panic!("Unknown data in section: '{tbl_name}': {table:#?}");
    }
}

/// Parses the space-separated `webauthn.passkey_reg_type`. Panics on an empty value, an unknown
/// type, or a duplicate.
fn parse_passkey_reg_type(input: &str) -> Vec<PasskeyRegType> {
    let mut res = Vec::with_capacity(2);
    for v in input.split_whitespace() {
        let typ = v
            .parse::<PasskeyRegType>()
            .unwrap_or_else(|err| panic!("{err}"));
        if res.contains(&typ) {
            panic!("Duplicate value in webauthn.passkey_reg_type: '{v}'");
        }
        res.push(typ);
    }
    if res.is_empty() {
        panic!("webauthn.passkey_reg_type must contain at least one of: default, resident_key");
    }
    res
}

/// Parses the given input into a type-safe `Duration`. The input can have the following suffixes:
/// - s -> seconds
/// - m -> minutes
/// - h -> hours
/// - d -> days
/// - w -> weeks
/// - y -> years
///
/// When calling `.as_secs()` later on, it is guaranteed to be safe to downcast to an `i64`.
fn parse_duration(input: &str) -> Option<Duration> {
    if input.is_empty() {
        return None;
    }
    let (value, unit) = input.split_at(input.len() - 1);

    let mul = match unit {
        "s" | "S" => 1,
        "m" | "M" => 60,
        "h" | "H" => 60 * 60,
        "d" | "D" => 60 * 60 * 24,
        "w" | "W" => 60 * 60 * 24 * 7,
        "y" | "Y" => 60 * 60 * 24 * 365,
        _ => panic!("Invalid unit for Duration value, must be one of: s, m, h, d, w, y"),
    };

    value
        .trim()
        // we only want positive values
        .parse::<u32>()
        .ok()
        // i64 casting here is necessary to guarantee safety when we downcast later on
        // for cache TTL and so on.
        .map(|v| Duration::from_secs(i64::from(v).saturating_mul(mul) as u64))
}

fn t_bool(map: &mut toml::Table, parent: &str, key: &str, env_var: &str) -> Option<bool> {
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(v) = env::var(env_var)
    {
        match v.parse::<bool>() {
            Ok(b) => return Some(b),
            Err(err) => panic!("{}: {}", err_env(env_var, "bool"), err),
        }
    }

    let Value::Boolean(b) = value? else {
        panic!("{}", err_t(key, parent, "bool"));
    };
    Some(b)
}

/// When calling `.as_secs()` later on, it is guaranteed to be safe to downcast to an `i64`.
fn t_duration(map: &mut toml::Table, parent: &str, key: &str, env_var: &str) -> Option<Duration> {
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(v) = env::var(env_var)
    {
        match parse_duration(&v) {
            None => {
                panic!(
                    "{}",
                    err_env(
                        env_var,
                        "Duration (Integer as seconds, or e.g. '60s', '10h', ...)"
                    )
                );
            }
            Some(d) => return Some(d),
        }
    }

    match value? {
        Value::String(s) => match parse_duration(&s) {
            None => {
                panic!(
                    "{}",
                    err_t(
                        env_var,
                        parent,
                        "Duration (Integer as seconds, or e.g. '60s', '10h', ...)"
                    )
                )
            }
            Some(d) => Some(d),
        },
        Value::Integer(i) => {
            if i < 0 {
                None
            } else {
                Some(Duration::from_secs(i as u64))
            }
        }
        _ => panic!(
            "{}",
            err_t(
                env_var,
                parent,
                "Duration (Integer as seconds, or e.g. '60s', '10h', ...)"
            )
        ),
    }
}

fn t_i64(map: &mut toml::Table, parent: &str, key: &str, env_var: &str) -> Option<i64> {
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(v) = env::var(env_var)
    {
        match v.parse::<i64>() {
            Ok(i) => return Some(i),
            Err(err) => panic!("{}: {}", err_env(env_var, "Integer"), err),
        }
    }

    let Value::Integer(i) = value? else {
        panic!("{}", err_t(key, parent, "Integer"));
    };
    Some(i)
}

fn t_u32(map: &mut toml::Table, parent: &str, key: &str, env_overwrite: &str) -> Option<u32> {
    if let Some(v) = t_i64(map, parent, key, env_overwrite) {
        if v < 0 || v > i64::from(u32::MAX) {
            panic!("{}", err_t(key, parent, "u32"));
        }
        Some(v as u32)
    } else {
        None
    }
}
fn t_u16(map: &mut toml::Table, parent: &str, key: &str, env_overwrite: &str) -> Option<u16> {
    if let Some(v) = t_i64(map, parent, key, env_overwrite) {
        if v < 0 || v > i64::from(u16::MAX) {
            panic!("{}", err_t(key, parent, "u16"));
        }
        Some(v as u16)
    } else {
        None
    }
}
fn t_u8(map: &mut toml::Table, parent: &str, key: &str, env_overwrite: &str) -> Option<u8> {
    if let Some(v) = t_i64(map, parent, key, env_overwrite) {
        if v < 0 || v > i64::from(u8::MAX) {
            panic!("{}", err_t(key, parent, "u16"));
        }
        Some(v as u8)
    } else {
        None
    }
}

pub fn t_str(map: &mut toml::Table, parent: &str, key: &str, env_var: &str) -> Option<String> {
    // Always remove the key from the map so that is_empty check's don't fail when an env
    // var overwrites.
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(v) = env::var(env_var)
    {
        return Some(v);
    }
    let Value::String(s) = value? else {
        panic!("{}", err_t(key, parent, "String"));
    };
    Some(s)
}

pub fn t_str_vec(
    map: &mut toml::Table,
    parent: &str,
    key: &str,
    env_var: &str,
) -> Option<Vec<String>> {
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(arr) = env::var(env_var)
    {
        return Some(
            arr.lines()
                .filter_map(|l| {
                    let trimmed = l.trim().to_string();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                })
                .collect(),
        );
    }

    let Value::Array(arr) = value? else {
        panic!("{}", err_t(key, parent, "Array of Strings"));
    };
    let mut res = Vec::with_capacity(arr.len());
    for value in arr {
        let Value::String(s) = value else {
            panic!("{}", err_t(key, parent, "String"));
        };
        res.push(s);
    }
    Some(res)
}

/// Accepts a single string or an array of strings. The env override holds newline-separated
/// values, consistent with `t_str_vec`.
fn t_str_or_vec(
    map: &mut toml::Table,
    parent: &str,
    key: &str,
    env_var: &str,
) -> Option<Vec<String>> {
    let value = map.remove(key);

    if !env_var.is_empty()
        && let Ok(v) = env::var(env_var)
    {
        return Some(
            v.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect(),
        );
    }

    match value? {
        Value::String(s) => Some(vec![s]),
        Value::Array(arr) => {
            let mut res = Vec::with_capacity(arr.len());
            for value in arr {
                let Value::String(s) = value else {
                    panic!("{}", err_t(key, parent, "String"));
                };
                res.push(s);
            }
            Some(res)
        }
        _ => panic!("{}", err_t(key, parent, "String or Array of Strings")),
    }
}

pub fn t_table(map: &mut toml::Table, key: &str) -> toml::Table {
    match map.remove(key) {
        None => toml::Table::default(),
        Some(Value::Table(t)) => t,
        Some(_) => {
            panic!("Expected type `Table` for {key}")
        }
    }
}

#[inline]
fn err_env(var_name: &str, typ: &str) -> String {
    format!("Cannot parse {var_name} as `{typ}`")
}

/// Trims each scope and drops blank entries.
fn trimmed_scopes(scopes: Vec<String>) -> Vec<Cow<'static, str>> {
    scopes
        .into_iter()
        .filter_map(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() == s.len() {
                Some(Cow::Owned(s))
            } else {
                Some(Cow::Owned(trimmed.to_string()))
            }
        })
        .collect()
}

#[inline]
#[must_use]
pub fn err_t(key: &str, parent: &str, typ: &str) -> String {
    let sep = if parent.is_empty() { "" } else { "." };
    format!("Expected type `{typ}` for {parent}{sep}{key}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::clients::tests::redirect_test_client;
    use pretty_assertions::assert_eq;

    #[test]
    fn italian_email_overrides_keep_localized_defaults() -> Result<(), toml::de::Error> {
        let mut vars = Vars::default();
        let mut table: toml::Table = toml::from_str(
            r#"
            [email.tz_fmt]
            it = "%d-%m-%Y %T"

            [[templates]]
            lang = "it"
            typ = "password_new"
            subject = "Crea la tua password"

            [[templates]]
            lang = "it"
            typ = "password_reset"
            subject = "Cambia la tua password"
            "#,
        )?;
        vars.parse_email(&mut table, &mut RauthySecrets::default());
        vars.parse_templates(&mut table);

        assert_eq!(vars.email.tz_fmt.it, "%d-%m-%Y %T");
        assert_eq!(vars.email.tz_fmt.en, "%m/%d/%Y %T (%Z)");
        assert_eq!(
            vars.templates.password_new.it.subject,
            "Crea la tua password"
        );
        assert_eq!(
            vars.templates.password_new.it.button.as_deref(),
            Some("Imposta password")
        );
        assert_eq!(
            vars.templates.password_reset.it.subject,
            "Cambia la tua password"
        );
        assert_eq!(
            vars.templates
                .password_reset
                .it
                .button_text_request_new
                .as_deref(),
            Some("Richiedi un nuovo link"),
        );
        assert_eq!(vars.templates.password_new.en.subject, "New Password");

        Ok(())
    }

    #[test]
    fn consent_enable() {
        let mut vars = Vars::default();
        vars.parse_consent(&mut toml::Table::new());
        assert!(!vars.consent.enable);

        let mut table: toml::Table = toml::from_str("[consent]\nenable = true").unwrap();
        vars.parse_consent(&mut table);
        assert!(vars.consent.enable);
    }

    #[test]
    fn access_admin_cidr_allowlist() {
        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[access.admin]\ncidr_allowlist = ['192.168.1.0/24', '2001:db8::/32']")
                .unwrap();
        vars.parse_access(&mut table);

        assert!(
            vars.access
                .admin
                .cidr_allowlist
                .contains("192.168.1.1".parse().unwrap()),
            "{:?}",
            vars.access.admin.cidr_allowlist
        );
        assert!(
            vars.access
                .admin
                .cidr_allowlist
                .contains("2001:db8::1".parse().unwrap())
        );
        assert!(
            !vars
                .access
                .admin
                .cidr_allowlist
                .contains("192.168.2.1".parse().unwrap())
        );
        assert!(table.is_empty());
    }

    #[test]
    fn access_admin_country_allowlist() {
        let mut vars = Vars::default();
        let mut table: toml::Table = toml::from_str(
            "[access.admin]\ncountry_allowlist = ['de', 'FR']\ncountry_block_unknown = true",
        )
        .unwrap();
        vars.parse_access(&mut table);

        assert!(vars.access.admin.country_allowlist.contains(&['D', 'E']));
        assert!(vars.access.admin.country_allowlist.contains(&['F', 'R']));
        assert!(!vars.access.admin.country_allowlist.contains(&['U', 'S']));
        assert!(vars.access.admin.country_block_unknown);
        assert!(table.is_empty());
    }

    #[test]
    fn geo_country_list_uses_uppercase_hash_set() {
        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[geolocation]\ncountry_list_type = 'whitelist'\ncountry_list = ['de']")
                .unwrap();
        vars.parse_geo(&mut table, &mut RauthySecrets::default());

        assert!(vars.geo.country_list.contains(&['D', 'E']));
        assert!(!vars.geo.country_list.contains(&['U', 'S']));
        assert!(table.is_empty());
    }

    #[test]
    fn suspicious_requests_cidr_allowlist() {
        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[suspicious_requests]\ncidr_allowlist = ['192.168.1.0/24']").unwrap();
        vars.parse_suspicious_requests(&mut table);

        assert!(
            vars.suspicious_requests
                .cidr_allowlist
                .contains("192.168.1.1".parse().unwrap())
        );
        assert!(
            !vars
                .suspicious_requests
                .cidr_allowlist
                .contains("192.168.2.1".parse().unwrap())
        );
        assert!(table.is_empty());
    }

    fn parse_consent(toml_src: &str) -> Vars {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        vars.parse_consent(&mut table);
        vars
    }

    #[test]
    fn consent_sources() {
        let vars = parse_consent("[consent]\nenable = true");
        assert_eq!(vars.consent.content_cache_ttl, Duration::from_hours(1));
        assert!(vars.consent.sources.is_empty());
        let ephemeral = redirect_test_client("https://cimd.example.com/client", "");
        let static_client = redirect_test_client("app", "");
        assert!(!vars.consent.missing_required_resource(&ephemeral, None));

        let vars = parse_consent(
            r"
[consent]
enable = true
content_cache_ttl = 600

[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
name = 'Example API'

[[consent.sources]]
resource = 'urn:example:data'
source = 'https://consent.example.com/data'
name = 'Data'
",
        );
        assert_eq!(vars.consent.content_cache_ttl, Duration::from_mins(10));
        assert_eq!(
            vars.consent.sources.values().cloned().collect::<Vec<_>>(),
            vec![
                VarsConsentSource {
                    resource: "https://api.example.com".to_string(),
                    source: ConsentSource::Local,
                    name: "Example API".to_string(),
                },
                VarsConsentSource {
                    resource: "urn:example:data".to_string(),
                    source: ConsentSource::Remote(
                        reqwest::Url::parse("https://consent.example.com/data").unwrap()
                    ),
                    name: "Data".to_string(),
                },
            ]
        );
        assert_eq!(
            vars.consent.source_for("urn:example:data").unwrap().name,
            "Data"
        );
        assert!(
            vars.consent
                .source_for("https://other.example.com")
                .is_none()
        );
        assert!(vars.consent.missing_required_resource(&ephemeral, None));
        assert!(
            !vars
                .consent
                .missing_required_resource(&ephemeral, Some("urn:example:data"))
        );
        assert!(!vars.consent.missing_required_resource(&static_client, None));

        // without `consent.enable` no `resource` is required
        let vars = parse_consent(
            r"
[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
name = 'Example API'
",
        );
        assert!(!vars.consent.missing_required_resource(&ephemeral, None));
    }

    #[test]
    fn consent_source_entry_validation() {
        let entry = |resource: &str, source: &str, name: &str| {
            VarsConsentSource::new(resource.to_string(), source, name.to_string())
        };
        assert!(entry("https://api.example.com", "local", "API").is_ok());

        // resource: absolute URI, no fragment
        assert!(entry("api.example.com", "local", "API").is_err());
        assert!(entry("/api", "local", "API").is_err());
        assert!(entry("https://api.example.com/#x", "local", "API").is_err());
        // source: `local` or https URL
        assert!(entry("https://api.example.com", "remote", "API").is_err());
        assert!(
            entry(
                "https://api.example.com",
                "http://consent.example.com",
                "API"
            )
            .is_err()
        );
        // resource: must also match `RE_RESOURCE`, like the request `resource`
        assert!(entry("https://api.example.com/a b", "local", "API").is_err());
        assert!(entry("https://api.example.com/ä", "local", "API").is_err());
        assert!(entry("https://api.example.com/[x]", "local", "API").is_err());
        // source: no `lang` query key, Rauthy appends it
        assert!(
            entry(
                "https://api.example.com",
                "https://consent.example.com/api?lang=en",
                "API"
            )
            .is_err()
        );
        assert!(
            entry(
                "https://api.example.com",
                "https://consent.example.com/api?v=1",
                "API"
            )
            .is_ok()
        );
        // name: non-empty
        assert!(entry("https://api.example.com", "local", " ").is_err());
    }

    #[test]
    #[should_panic(expected = "duplicate `resource` 'https://api.example.com'")]
    fn consent_sources_duplicate_panics() {
        parse_consent(
            r"
[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
name = 'A'

[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
name = 'B'
",
        );
    }

    #[test]
    fn consent_content_cache_ttl_duration() {
        for (value, secs) in [("90", 90), ("'90s'", 90), ("'15m'", 900), ("'2h'", 7200)] {
            let vars = parse_consent(&format!("[consent]\ncontent_cache_ttl = {value}"));
            assert_eq!(
                vars.consent.content_cache_ttl,
                Duration::from_secs(secs),
                "{value}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "`consent.content_cache_ttl` must be at least 1s")]
    fn consent_content_cache_ttl_zero_panics() {
        parse_consent("[consent]\ncontent_cache_ttl = 0");
    }

    #[test]
    #[should_panic(expected = "`consent.content_cache_ttl` must be at least 1s")]
    fn consent_content_cache_ttl_zero_duration_panics() {
        parse_consent("[consent]\ncontent_cache_ttl = '0m'");
    }

    #[test]
    #[should_panic(expected = "`name` is mandatory")]
    fn consent_sources_missing_name_panics() {
        parse_consent(
            r"
[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
",
        );
    }

    #[test]
    #[should_panic(expected = "Unknown data in section: 'consent.sources'")]
    fn consent_sources_unknown_key_panics() {
        parse_consent(
            r"
[[consent.sources]]
resource = 'https://api.example.com'
source = 'local'
name = 'A'
url = 'https://consent.example.com'
",
        );
    }

    #[test]
    fn used_after_db_init_defaults_are_valid() {
        Vars::default().validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "`database.sched_user_exp` must be greater than 0")]
    fn used_after_db_init_sched_user_exp_zero() {
        let mut vars = Vars::default();
        vars.database.sched_user_exp = Duration::ZERO;
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "Invalid `email.smtp_from`")]
    fn used_after_db_init_invalid_smtp_from() {
        let mut vars = Vars::default();
        vars.email.smtp_from = "Rauthy <rauthy@>".into();
        vars.validate_used_after_db_init();
    }

    fn smtp_vars() -> Vars {
        let mut vars = Vars::default();
        vars.email.smtp_url = Some("smtp.example.com".into());
        vars.email.smtp_username = Some("rauthy".into());
        vars.email.smtp_password = Some("secret".into());
        vars
    }

    #[test]
    fn used_after_db_init_valid_smtp() {
        smtp_vars().validate_used_after_db_init();

        let mut vars = smtp_vars();
        vars.email.smtp_username = None;
        vars.email.smtp_tls_mode = EmailTlsMode::DangerInsecure;
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "`email.smtp_url` is set but `email.smtp_username` is not")]
    fn used_after_db_init_smtp_without_username() {
        let mut vars = smtp_vars();
        vars.email.smtp_username = None;
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "`email.smtp_url` is set but `email.smtp_password` is not")]
    fn used_after_db_init_smtp_without_password() {
        let mut vars = smtp_vars();
        vars.email.smtp_password = None;
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "Invalid `email.root_ca`")]
    fn used_after_db_init_invalid_smtp_root_ca() {
        let mut vars = smtp_vars();
        vars.email.root_ca = Some("not a certificate".into());
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "Invalid `email.root_ca`")]
    fn used_after_db_init_malformed_smtp_root_ca() {
        let mut vars = smtp_vars();
        vars.email.root_ca =
            Some("-----BEGIN CERTIFICATE-----\nnot base64 !\n-----END CERTIFICATE-----\n".into());
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "Invalid time zone for `email.tz_fmt.tz_fallback`")]
    fn used_after_db_init_invalid_tz() {
        let mut vars = Vars::default();
        vars.email.tz_fmt.tz_fallback = "Europe/Nowhere".into();
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "Invalid time format in `email.tz_fmt` for De '%d.%m.%Y %v'")]
    fn used_after_db_init_invalid_tz_fmt() {
        let mut vars = Vars::default();
        vars.email.tz_fmt.de = "%d.%m.%Y %v".into();
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "`events.matrix_room_id` is not")]
    fn used_after_db_init_matrix_missing_room() {
        let mut vars = Vars::default();
        vars.events.matrix_user_id = Some("@rauthy:example.com".into());
        vars.events.matrix_access_token = Some("token".into());
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "neither `events.matrix_access_token`")]
    fn used_after_db_init_matrix_missing_credentials() {
        let mut vars = Vars::default();
        vars.events.matrix_user_id = Some("@rauthy:example.com".into());
        vars.events.matrix_room_id = Some("!room:example.com".into());
        vars.validate_used_after_db_init();
    }

    #[test]
    #[should_panic(expected = "`user_pictures.bucket` is not set")]
    fn used_after_db_init_s3_missing_bucket() {
        let mut vars = Vars::default();
        vars.user_pictures.storage_type = "s3".into();
        vars.user_pictures.s3_url = Some("https://s3.example.com".into());
        vars.validate_used_after_db_init();
    }

    #[test]
    fn consent_event_levels() {
        let mut vars = Vars::default();
        assert_eq!(vars.events.level_consent_granted, EventLevel::Notice);
        assert_eq!(vars.events.level_consent_revoked, EventLevel::Notice);

        let mut table: toml::Table = toml::from_str(
            "[events]\nlevel_consent_granted = 'info'\nlevel_consent_revoked = 'critical'",
        )
        .unwrap();
        vars.parse_events(&mut table, &mut RauthySecrets::default());
        assert_eq!(vars.events.level_consent_granted, EventLevel::Info);
        assert_eq!(vars.events.level_consent_revoked, EventLevel::Critical);
    }

    #[test]
    fn group_and_role_event_levels() {
        let mut vars = Vars::default();
        assert_eq!(vars.events.level_group_created, EventLevel::Info);
        assert_eq!(vars.events.level_user_deleted, EventLevel::Info);

        let mut table: toml::Table = toml::from_str(
            "[events]\nlevel_group_created = 'notice'\nlevel_role_deleted = 'warning'\n\
             level_user_roles_changed = 'critical'\nlevel_user_deleted = 'notice'",
        )
        .unwrap();
        vars.parse_events(&mut table, &mut RauthySecrets::default());
        assert_eq!(vars.events.level_group_created, EventLevel::Notice);
        assert_eq!(vars.events.level_group_updated, EventLevel::Info);
        assert_eq!(vars.events.level_role_deleted, EventLevel::Warning);
        assert_eq!(vars.events.level_user_roles_changed, EventLevel::Critical);
        assert_eq!(vars.events.level_user_deleted, EventLevel::Notice);
    }

    #[test]
    fn user_registration_allow_open_redirect() {
        let mut vars = Vars::default();
        assert!(!vars.user_registration.allow_open_redirect);

        let mut table: toml::Table =
            toml::from_str("[user_registration]\nallow_open_redirect = true").unwrap();
        vars.parse_user_registration(&mut table);
        assert!(vars.user_registration.allow_open_redirect);
    }

    #[test]
    fn user_values_self_service_email_change_deny() {
        let mut vars = Vars::default();
        assert!(!vars.user_values.self_service_email_change_deny);

        let mut table: toml::Table =
            toml::from_str("[user_values]\nself_service_email_change_deny = true").unwrap();
        vars.parse_user_values(&mut table);
        assert!(vars.user_values.self_service_email_change_deny);
    }

    #[test]
    fn user_registration_validate_email_domain() {
        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[user_registration]\ndomain_restriction = 'my-domain.com'").unwrap();
        vars.parse_user_registration(&mut table);

        vars.user_registration
            .validate_email_domain("me@my-domain.com")
            .expect("inside the restricted domain");
        let err = vars
            .user_registration
            .validate_email_domain("me@other.tld")
            .expect_err("outside the restricted domain");
        assert!(err.message.contains("@my-domain.com"), "{err:?}");

        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[user_registration]\ndomain_blacklist = ['spam.tld']").unwrap();
        vars.parse_user_registration(&mut table);

        vars.user_registration
            .validate_email_domain("me@ok.tld")
            .expect("not blacklisted");
        vars.user_registration
            .validate_email_domain("me@spam.tld")
            .expect_err("blacklisted domain");

        // no restriction and no blacklist: anything passes
        let vars = Vars::default();
        vars.user_registration
            .validate_email_domain("me@anywhere.tld")
            .expect("no domain rules configured");
    }

    #[test]
    fn user_registration_validate_email_domain_with_a_list() {
        let mut vars = Vars::default();
        let mut table: toml::Table = toml::from_str(
            "[user_registration]\ndomain_restriction = ['my-domain.com', 'other.tld']",
        )
        .unwrap();
        vars.parse_user_registration(&mut table);

        vars.user_registration
            .validate_email_domain("me@my-domain.com")
            .expect("first restricted domain");
        vars.user_registration
            .validate_email_domain("me@OTHER.TLD")
            .expect("second restricted domain, case-insensitive");
        let err = vars
            .user_registration
            .validate_email_domain("me@evil.tld")
            .expect_err("outside both domains");
        assert!(err.message.contains("@my-domain.com"), "{err:?}");
        assert!(err.message.contains("@other.tld"), "{err:?}");

        // an empty list restricts nothing
        let mut vars = Vars::default();
        let mut table: toml::Table =
            toml::from_str("[user_registration]\ndomain_restriction = []").unwrap();
        vars.parse_user_registration(&mut table);
        vars.user_registration
            .validate_email_domain("me@anywhere.tld")
            .expect("empty list restricts nothing");
    }

    #[test]
    #[should_panic(expected = "Array of Strings")]
    fn test_t_str_vec_rejects_string() {
        let mut table: toml::Table = toml::from_str("domain_blacklist = 'x'").unwrap();
        t_str_vec(&mut table, "user_registration", "domain_blacklist", "");
    }

    #[test]
    fn ldap() {
        let mut vars = Vars::default();
        vars.parse_ldap(&mut toml::Table::new());
        assert!(!vars.ldap.enable);
        assert_eq!(vars.ldap.port, 6360);
        assert!(vars.ldap.cert_path.is_none());
        assert!(!vars.ldap.disable_ip_brute_force_protection);
        assert_eq!(vars.ldap.max_connections, 1000);

        let mut table: toml::Table = toml::from_str(
            "[ldap]\nenable = true\nport = 636\nbase_dn = 'DC=Example,DC=com'\ncert_path = 'c'\nkey_path = 'k'\nplain_text = true\ndisable_ip_brute_force_protection = true\nmax_connections = 10",
        )
        .unwrap();
        vars.parse_ldap(&mut table);
        assert!(vars.ldap.enable);
        assert_eq!(vars.ldap.port, 636);
        assert_eq!(vars.ldap.base_dn, "dc=example,dc=com");
        assert_eq!(vars.ldap.cert_path.as_deref(), Some("c"));
        assert!(vars.ldap.plain_text);
        assert!(vars.ldap.disable_ip_brute_force_protection);
        assert_eq!(vars.ldap.max_connections, 10);
    }

    #[test]
    #[should_panic(expected = "requires server.proxy_mode")]
    fn ldap_plain_text_without_proxy_mode() {
        let mut vars = Vars::default();
        vars.ldap.plain_text = true;
        vars.server.proxy_mode = true;
        vars.validate_ldap();
        vars.server.proxy_mode = false;
        vars.validate_ldap();
    }

    #[test]
    #[should_panic(expected = "not a valid DN")]
    fn ldap_invalid_base_dn() {
        let mut table: toml::Table = toml::from_str("[ldap]\nbase_dn = 'rauthy.local'").unwrap();
        Vars::default().parse_ldap(&mut table);
    }

    #[test]
    fn test_parse_duration() {
        assert_eq!(parse_duration("1s").unwrap(), Duration::from_secs(1));
        assert_eq!(parse_duration("2s").unwrap(), Duration::from_secs(2));
        assert_eq!(parse_duration("1m").unwrap(), Duration::from_mins(1));
        assert_eq!(parse_duration("2m").unwrap(), Duration::from_mins(2));
        assert_eq!(parse_duration("1h").unwrap(), Duration::from_hours(1));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_hours(2));
        assert_eq!(parse_duration("1d").unwrap(), Duration::from_hours(24));
        assert_eq!(parse_duration("2d").unwrap(), Duration::from_hours(2 * 24));
        assert_eq!(parse_duration("1w").unwrap(), Duration::from_hours(7 * 24));
        assert_eq!(parse_duration("2w").unwrap(), Duration::from_hours(14 * 24));
        assert_eq!(
            parse_duration("1y").unwrap(),
            Duration::from_hours(365 * 24)
        );
        assert_eq!(
            parse_duration("2y").unwrap(),
            Duration::from_hours(2 * 365 * 24)
        );
    }

    #[test]
    fn test_parse_passkey_reg_type() {
        assert_eq!(
            parse_passkey_reg_type("default resident_key"),
            vec![PasskeyRegType::Default, PasskeyRegType::ResidentKey]
        );
        assert_eq!(
            parse_passkey_reg_type(" resident_key  default "),
            vec![PasskeyRegType::ResidentKey, PasskeyRegType::Default]
        );
        assert_eq!(
            parse_passkey_reg_type("default"),
            vec![PasskeyRegType::Default]
        );
    }

    #[test]
    #[should_panic(expected = "at least one")]
    fn test_parse_passkey_reg_type_empty() {
        parse_passkey_reg_type("  ");
    }

    #[test]
    #[should_panic(expected = "Duplicate")]
    fn test_parse_passkey_reg_type_duplicate() {
        parse_passkey_reg_type("default default");
    }

    #[test]
    #[should_panic(expected = "expected one of")]
    fn test_parse_passkey_reg_type_unknown() {
        parse_passkey_reg_type("default resident");
    }

    #[test]
    fn test_passkey_reg_type_allowed() {
        let mut vars = Vars::default();
        assert!(vars.webauthn.is_passkey_reg_type_allowed(false));
        assert!(vars.webauthn.is_passkey_reg_type_allowed(true));
        assert_eq!(vars.webauthn.passkey_reg_type_str(), "default resident_key");

        vars.webauthn.passkey_reg_type = vec![PasskeyRegType::Default];
        assert!(vars.webauthn.is_passkey_reg_type_allowed(false));
        assert!(!vars.webauthn.is_passkey_reg_type_allowed(true));
    }

    fn parse_geo_cfg(toml_src: &str) -> Vars {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        let mut secrets = RauthySecrets::default();
        vars.parse_geo(&mut table, &mut secrets);
        vars
    }

    #[test]
    fn geo_db_type_defaults_to_maxmind() {
        let vars = parse_geo_cfg("[geolocation]\n");
        assert_eq!(vars.geo.db_type, GeoDbType::Maxmind);
        vars.validate_geo();
    }

    #[test]
    fn geo_db_type_parses_all_variants() {
        let vars = parse_geo_cfg("[geolocation]\ndb_type = 'maxmind'\n");
        assert_eq!(vars.geo.db_type, GeoDbType::Maxmind);
        vars.validate_geo();

        let vars = parse_geo_cfg("[geolocation]\ndb_type = 'ip2location_lite'\n");
        assert_eq!(vars.geo.db_type, GeoDbType::Ip2LocationLite);
        assert_eq!(vars.geo.ip2location_db_code.as_ref(), "DB1LITEMMDB");
        vars.validate_geo();

        let vars = parse_geo_cfg("[geolocation]\ndb_type = 'ip2location'\n");
        assert_eq!(vars.geo.db_type, GeoDbType::Ip2Location);
        assert_eq!(vars.geo.ip2location_db_code.as_ref(), "DB1MMDB");
        vars.validate_geo();
    }

    #[test]
    #[should_panic(expected = "Invalid value for geolocation.db_type")]
    fn geo_db_type_rejects_unknown_value() {
        parse_geo_cfg("[geolocation]\ndb_type = 'unknown'\n");
    }

    #[test]
    #[should_panic(expected = "must be set to `ip2location_lite` or `ip2location`")]
    fn geo_validate_rejects_ip2location_path_with_default_db_type() {
        let vars = parse_geo_cfg(
            "[geolocation]\nip2location_db_path = 'data/IP2LOCATION-LITE-DB1.MMDB'\n",
        );
        vars.validate_geo();
    }

    #[test]
    #[should_panic(expected = "Invalid `geolocation.ip2location_db_code`")]
    fn geo_validate_rejects_mismatched_ip2location_db_code() {
        let vars = parse_geo_cfg(
            "[geolocation]\ndb_type = 'ip2location_lite'\nip2location_db_code = 'DB1MMDB'\n",
        );
        vars.validate_geo();
    }

    fn parse_eph(toml_src: &str) -> Vars {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        vars.parse_ephemeral_clients(&mut table);
        vars
    }

    fn cows(v: &[&str]) -> Vec<Cow<'static, str>> {
        v.iter().map(|s| Cow::Owned(s.to_string())).collect()
    }

    #[test]
    fn ephemeral_default_scopes_fall_back_to_allowed_when_absent() {
        let vars = parse_eph(
            r"
[ephemeral_clients]
allowed_scopes = ['openid', 'profile', 'email']
",
        );
        assert_eq!(
            vars.ephemeral_clients.allowed_scopes,
            cows(&["openid", "profile", "email"])
        );
        assert_eq!(vars.ephemeral_clients.default_scopes, None);
    }

    #[test]
    fn ephemeral_default_scopes_empty_falls_back_to_allowed() {
        let vars = parse_eph(
            r"
[ephemeral_clients]
allowed_scopes = ['openid', 'profile']
default_scopes = []
",
        );
        assert_eq!(vars.ephemeral_clients.default_scopes, None);

        // all-blank entries count as empty as well
        let vars = parse_eph(
            r"
[ephemeral_clients]
allowed_scopes = ['openid', 'profile']
default_scopes = ['', '  ']
",
        );
        assert_eq!(vars.ephemeral_clients.default_scopes, None);
    }

    #[test]
    fn ephemeral_default_scopes_explicit_value_is_kept() {
        let vars = parse_eph(
            r"
[ephemeral_clients]
allowed_scopes = ['openid', 'profile', 'email']
default_scopes = ['openid', ' email ']
",
        );
        assert_eq!(
            vars.ephemeral_clients.default_scopes,
            Some(cows(&["openid", "email"]))
        );
    }

    #[test]
    fn ephemeral_allowed_scopes_are_trimmed() {
        let vars = parse_eph(
            r"
[ephemeral_clients]
enable = true
allowed_scopes = ['openid', ' email ', '  ']
default_scopes = ['openid', 'email']
",
        );
        assert_eq!(
            vars.ephemeral_clients.allowed_scopes,
            cows(&["openid", "email"])
        );
        vars.validate_ephemeral_clients();
    }

    #[test]
    fn validate_ephemeral_default_scopes_fallback_without_openid_is_accepted() {
        let vars = parse_eph(
            r"
[ephemeral_clients]
enable = true
allowed_scopes = ['profile', 'email']
",
        );
        assert_eq!(vars.ephemeral_clients.default_scopes, None);
        vars.validate_ephemeral_clients();

        let vars = parse_eph(
            r"
[ephemeral_clients]
enable = true
allowed_scopes = []
default_scopes = []
",
        );
        vars.validate_ephemeral_clients();
    }

    #[test]
    #[should_panic(expected = "must contain `openid`")]
    fn validate_ephemeral_default_scopes_explicit_without_openid_panics() {
        parse_eph(
            r"
[ephemeral_clients]
enable = true
allowed_scopes = ['openid', 'profile', 'email']
default_scopes = ['profile']
",
        )
        .validate_ephemeral_clients();
    }

    fn eph_vars(enable: bool, allowed: &[&str], default: &[&str]) -> Vars {
        let mut vars = Vars::default();
        vars.ephemeral_clients.enable = enable;
        vars.ephemeral_clients.allowed_scopes = cows(allowed);
        vars.ephemeral_clients.default_scopes = Some(cows(default));
        vars
    }

    #[test]
    fn validate_ephemeral_default_scopes_accepts_openid_subset() {
        eph_vars(true, &["openid", "profile", "email"], &["openid"]).validate_ephemeral_clients();
        eph_vars(true, &["openid", "profile", "email"], &["openid", "email"])
            .validate_ephemeral_clients();
    }

    #[test]
    #[should_panic(expected = "must contain `openid`")]
    fn validate_ephemeral_default_scopes_rejects_missing_openid() {
        eph_vars(true, &["openid", "profile"], &["profile"]).validate_ephemeral_clients();
    }

    #[test]
    #[should_panic(expected = "which is not part of `ephemeral_clients.allowed_scopes`")]
    fn validate_ephemeral_default_scopes_rejects_subset_violation() {
        eph_vars(true, &["openid", "profile"], &["openid", "groups"]).validate_ephemeral_clients();
    }

    #[test]
    fn validate_ephemeral_default_scopes_is_skipped_when_disabled() {
        eph_vars(false, &["openid"], &["groups"]).validate_ephemeral_clients();
        eph_vars(false, &["openid"], &[]).validate_ephemeral_clients();
    }

    #[test]
    fn validate_cron_accepts_valid_schedule() {
        validate_cron("lifetimes.jwk_autorotate_cron", "0 30 3 1 * * *");
    }

    #[test]
    #[should_panic(expected = "Invalid cron expression for `lifetimes.jwk_autorotate_cron`")]
    fn validate_cron_rejects_unparsable_schedule() {
        validate_cron("lifetimes.jwk_autorotate_cron", "30 3 1 *");
    }

    #[test]
    fn parse_cron_is_strict() {
        for expr in ["0 0/15 * * * * *", "0 0 3 * * Monday *"] {
            assert!(parse_cron(expr).is_err(), "{expr}");
        }
    }

    #[test]
    fn parse_cron_next_occurrence() {
        // Tuesday
        let now: ZonedDateTime = "2026-12-22T10:00:00+00:00[UTC]".parse().unwrap();

        for (expr, expected) in [
            ("0 30 3 1 * * *", "2027-01-01T03:30:00+00:00[UTC]"),
            ("0 30 3 1 * *", "2027-01-01T03:30:00+00:00[UTC]"),
            ("30 3 1 * *", "2027-01-01T03:30:00+00:00[UTC]"),
            ("0 0 5 * * * *", "2026-12-23T05:00:00+00:00[UTC]"),
            ("0 0 3 1 * * 2028", "2028-01-01T03:00:00+00:00[UTC]"),
            ("0 5-59/20 * * * * *", "2026-12-22T10:05:00+00:00[UTC]"),
            // either day field may match, unless the weekday is marked with a `+`
            ("0 0 3 1-7 * Sun *", "2026-12-27T03:00:00+00:00[UTC]"),
            ("0 0 3 1-7 * +Sun *", "2027-01-03T03:00:00+00:00[UTC]"),
            // standard cron weekday numbers
            ("0 0 3 * * Mon *", "2026-12-28T03:00:00+00:00[UTC]"),
            ("0 0 3 * * 1 *", "2026-12-28T03:00:00+00:00[UTC]"),
            ("0 0 3 * * 0 *", "2026-12-27T03:00:00+00:00[UTC]"),
            ("0 0 3 * * 7 *", "2026-12-27T03:00:00+00:00[UTC]"),
        ] {
            let next = parse_cron(expr)
                .unwrap()
                .find_next_occurrence(&now, false)
                .unwrap();
            assert_eq!(next.to_string(), expected, "{expr}");
        }
    }

    #[test]
    #[should_panic(expected = "`geo.maxmind_update_cron` has no future occurrence")]
    fn validate_cron_rejects_exhausted_schedule() {
        // valid syntax, but the year is in the past -> never fires again
        validate_cron("geo.maxmind_update_cron", "0 30 3 1 * * 2020");
    }

    #[test]
    fn validate_accepts_pow_difficulty_inside_spow_range() {
        let mut vars = vars_minimally_valid();
        vars.pow.difficulty = POW_DIFFICULTY_MIN;
        vars.validate();
        vars.pow.difficulty = POW_DIFFICULTY_MAX;
        vars.validate();
    }

    #[test]
    #[should_panic(expected = "`pow.difficulty` must be within 10..=99, it is: 5")]
    fn validate_rejects_pow_difficulty_below_spow_range() {
        let mut vars = vars_minimally_valid();
        vars.pow.difficulty = 5;
        vars.validate();
    }

    #[test]
    #[should_panic(expected = "`pow.difficulty` must be within 10..=99, it is: 100")]
    fn validate_rejects_pow_difficulty_above_spow_range() {
        let mut vars = vars_minimally_valid();
        vars.pow.difficulty = 100;
        vars.validate();
    }

    #[test]
    fn validate_accepts_proxy_mode_on_unix_socket_without_trusted_proxies() {
        let mut vars = vars_minimally_valid();
        vars.server.proxy_mode = true;
        vars.server.scheme = "unix_http".into();
        vars.validate();
        vars.server.scheme = "unix_https".into();
        vars.validate();
    }

    #[test]
    #[should_panic(expected = "`server.proxy_mode` is set but `server.trusted_proxies` is empty")]
    fn validate_rejects_proxy_mode_on_tcp_without_trusted_proxies() {
        let mut vars = vars_minimally_valid();
        vars.server.proxy_mode = true;
        vars.server.scheme = "http_https".into();
        vars.validate();
    }

    #[test]
    fn lifetimes_parse_the_refresh_nbf_skews() -> Result<(), toml::de::Error> {
        let mut vars = Vars::default();
        let mut table: toml::Table = toml::from_str(
            r"
            [lifetimes]
            refresh_nbf_skew_duration = '150s'
            refresh_nbf_skew_percent = 70
            ",
        )?;
        vars.parse_lifetimes(&mut table);

        assert_eq!(
            vars.lifetimes.refresh_nbf_skew_duration,
            Duration::from_secs(150)
        );
        assert_eq!(vars.lifetimes.refresh_nbf_skew_percent, 70);
        // both keys were consumed, and a name the parser does not know would still be here
        assert!(
            table.is_empty(),
            "root table after `parse_lifetimes`: {table:?}"
        );
        Ok(())
    }

    #[test]
    #[should_panic(
        expected = "`lifetimes.refresh_nbf_skew_percent` must be within 1..=100, it is: 0"
    )]
    fn validate_rejects_refresh_nbf_skew_percent_below_one() {
        let mut vars = vars_minimally_valid();
        vars.lifetimes.refresh_nbf_skew_percent = 0;
        vars.validate();
    }

    #[test]
    fn refresh_token_nbf_is_the_earlier_skew() {
        let mut lifetimes = Vars::default().lifetimes;
        lifetimes.refresh_nbf_skew_duration = Duration::from_secs(150);
        lifetimes.refresh_nbf_skew_percent = 70;
        let iat = Timestamp::from_second(1_700_000_000).expect("a valid timestamp");

        // `access_token_lifetime` -> the `nbf` distance from `iat`: the percentage wins above
        // 500 s, the duration below it, and below a lifetime of 150 s the `nbf` ends up before
        // the issuance, which makes the refresh token valid at once
        for (lifetime, offset) in [
            (86_400_u64, 60_480_i64),
            (3_600, 2_520),
            (900, 630),
            (500, 350),
            (300, 150),
            (180, 30),
            (60, -90),
            (10, -140),
        ] {
            let nbf = lifetimes.refresh_token_nbf(iat, Duration::from_secs(lifetime));
            assert_eq!(
                nbf.as_second() - iat.as_second(),
                offset,
                "lifetime {lifetime}"
            );
        }
    }

    #[test]
    fn refresh_token_nbf_grows_with_the_lifetime() {
        let mut lifetimes = Vars::default().lifetimes;
        lifetimes.refresh_nbf_skew_duration = Duration::from_secs(150);
        lifetimes.refresh_nbf_skew_percent = 70;
        let iat = Timestamp::from_second(1_700_000_000).expect("a valid timestamp");

        let mut prev = -1_000_000_i64;
        for lifetime in 10_u64..=86_400 {
            let nbf = lifetimes.refresh_token_nbf(iat, Duration::from_secs(lifetime));
            let offset = nbf.as_second() - iat.as_second();
            assert!(
                offset <= i64::try_from(lifetime).expect("lifetime in range"),
                "the refresh token must become valid before its access token expires: {lifetime}"
            );
            assert!(offset >= prev, "nbf must not move backwards: {lifetime}");
            prev = offset;
        }
    }

    #[test]
    #[should_panic(
        expected = "`lifetimes.refresh_nbf_skew_percent` must be within 1..=100, it is: 101"
    )]
    fn validate_rejects_refresh_nbf_skew_percent_above_one_hundred() {
        let mut vars = vars_minimally_valid();
        vars.lifetimes.refresh_nbf_skew_percent = 101;
        vars.validate();
    }

    #[test]
    fn user_registration_reserved_names_and_subaddressing() {
        let mut vars = Vars::default();
        assert!(!vars.user_registration.reject_plus_subaddressing);
        assert!(
            vars.user_registration
                .reserved_names
                .iter()
                .any(|i| i == "postmaster")
        );

        let mut table: toml::Table = toml::from_str(
            "[user_registration]\nreject_plus_subaddressing = true\nreserved_names = ['CEO', 'root']",
        )
        .unwrap();
        vars.parse_user_registration(&mut table);
        assert!(vars.user_registration.reject_plus_subaddressing);
        assert_eq!(
            vars.user_registration.reserved_names,
            vec!["ceo".to_string(), "root".to_string()]
        );
    }

    #[test]
    fn user_registration_danger_reg_acc_init_immediate() {
        let mut vars = Vars::default();
        assert!(!vars.user_registration.danger_reg_acc_init_immediate);

        let mut table: toml::Table =
            toml::from_str("[user_registration]\ndanger_reg_acc_init_immediate = true").unwrap();
        vars.parse_user_registration(&mut table);
        assert!(vars.user_registration.danger_reg_acc_init_immediate);
    }

    #[test]
    fn user_registration_validate_email_name() {
        let mut vars = Vars::default();
        vars.user_registration.reserved_names = vec!["postmaster".to_string()];

        assert!(
            vars.user_registration
                .validate_email_name("PostMaster@mail.example")
                .is_err()
        );
        assert!(
            vars.user_registration
                .validate_email_name("postmaster@mail.example")
                .is_err()
        );
        assert!(
            vars.user_registration
                .validate_email_name("postmaster.news@mail.example")
                .is_ok()
        );
        assert!(
            vars.user_registration
                .validate_email_name("ceo+news@mail.example")
                .is_ok()
        );

        vars.user_registration.reject_plus_subaddressing = true;
        let err = vars
            .user_registration
            .validate_email_name("ceo+news@mail.example")
            .expect_err("must be rejected");
        assert!(err.message.contains("Subaddressed"));
    }

    /// A `Vars` that passes every startup check of `validate()`, to test one check at a time.
    fn vars_minimally_valid() -> Vars {
        let mut vars = Vars::default();
        vars.encryption.key_active = "0".to_string();
        vars.encryption.keys = vec!["0-test-key".to_string()];
        vars.server.pub_url = "localhost:8081".to_string();
        vars.webauthn.rp_id = "localhost".to_string();
        vars.webauthn.rp_origin = "http://localhost:8081".to_string();
        vars
    }

    /// The full hardened set `danger_reg_acc_init_immediate` requires on top of
    /// `vars_minimally_valid()`.
    fn vars_hardened_acc_init_immediate() -> Vars {
        let mut vars = vars_minimally_valid();
        vars.user_registration.danger_reg_acc_init_immediate = true;
        vars.user_registration.enable = true;
        vars.user_registration.domain_restriction = ["localhost".to_string()].into_iter().collect();
        vars.user_registration.reject_plus_subaddressing = true;
        vars.user_values.self_service_email_change_deny = true;
        vars
    }

    #[test]
    #[should_panic(expected = "danger_reg_acc_init_immediate` is only allowed with all of these")]
    fn validate_reg_acc_init_immediate_lists_the_hardened_requirements() {
        let mut vars = vars_minimally_valid();
        vars.user_registration.danger_reg_acc_init_immediate = true;
        vars.validate();
    }

    #[test]
    fn validate_reg_acc_init_immediate_accepts_the_hardened_config() {
        vars_hardened_acc_init_immediate().validate();
    }

    fn parse_user_reg(toml_src: &str) -> VarsUserRegistration {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        vars.parse_user_registration(&mut table);
        vars.user_registration
    }

    #[test]
    fn validate_email_domain_matches_the_domain_part_exactly() {
        let reg = parse_user_reg("[user_registration]\ndomain_restriction = 'example.com'");
        assert!(reg.validate_email_domain("me@example.com").is_ok());
        assert!(reg.validate_email_domain("me@EXAMPLE.com").is_ok());
        assert!(reg.validate_email_domain("me@exAMPLE.com").is_ok());

        // a plain `ends_with` accepted all of these, and each one is a domain under control of
        // someone else than the restricted one
        for evil in [
            "me@evil-example.com",
            "me@example.com.evil.tld",
            "me@sub.example.com",
            "meexample.com",
            "me@sub.example.com.evil.tld",
        ] {
            assert!(reg.validate_email_domain(evil).is_err(), "accepted {evil}");
        }
    }

    #[test]
    fn validate_email_domain_blacklist_is_exact_and_case_insensitive() {
        let reg = parse_user_reg("[user_registration]\ndomain_blacklist = [ 'spam.tld' ]");
        assert!(reg.validate_email_domain("me@spam.tld").is_err());
        assert!(reg.validate_email_domain("me@SPAM.TLD").is_err());
        assert!(reg.validate_email_domain("me@SpAm.TlD").is_err());
        // not a domain match anymore: this is a different, non blacklisted domain
        assert!(reg.validate_email_domain("me@evil-spam.tld").is_ok());
        assert!(reg.validate_email_domain("me@ham.tld").is_ok());
    }

    #[test]
    fn validate_email_name_is_exact_and_case_insensitive() {
        let reg = parse_user_reg(
            "[user_registration]\nreserved_names = [ 'ceo' ]\nreject_plus_subaddressing = true",
        );
        assert!(reg.validate_email_name("ceo@mail.example").is_err());
        assert!(reg.validate_email_name("CEO@mail.example").is_err());
        assert!(reg.validate_email_name("CeO@mail.example").is_err());
        assert!(reg.validate_email_name("ceo+news@mail.example").is_err());
        assert!(reg.validate_email_name("ceO.news@mail.example").is_ok());

        let reg = parse_user_reg("[user_registration]\nreject_plus_subaddressing = false");
        assert!(reg.validate_email_name("ceo+news@mail.example").is_ok());
    }

    fn parse_dyn_clients(toml_src: &str) -> Vars {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        vars.parse_dynamic_clients(&mut table, &mut RauthySecrets::default());
        vars
    }

    #[test]
    fn dyn_client_default_token_alg() {
        let vars = parse_dyn_clients("[dynamic_clients]\nenable = true");
        assert_eq!(vars.dynamic_clients.default_token_alg, JwkKeyPairAlg::EdDSA);

        let vars = parse_dyn_clients("[dynamic_clients]\ndefault_token_alg = 'RS256'");
        assert_eq!(vars.dynamic_clients.default_token_alg, JwkKeyPairAlg::RS256);
    }

    #[test]
    #[should_panic(expected = "ML-DSA-87 is validated only")]
    fn dyn_client_default_token_alg_rejects_the_validation_only_ml_dsa_87() {
        parse_dyn_clients("[dynamic_clients]\ndefault_token_alg = 'ML-DSA-87'");
    }

    #[test]
    #[should_panic(expected = "enable `access.pqc_signatures_enabled` first")]
    fn dyn_client_default_token_alg_needs_pqc_enabled() {
        parse_dyn_clients("[dynamic_clients]\ndefault_token_alg = 'ML-DSA-44'");
    }

    fn parse_id_jag(toml_src: &str) -> Vars {
        let mut table: toml::Table = toml::from_str(toml_src).unwrap();
        let mut vars = Vars::default();
        vars.parse_id_jag(&mut table);
        vars
    }

    #[test]
    fn id_jag_alg_defaults_to_rs256() {
        let vars = parse_id_jag(
            r"
[[id_jag.audiences]]
audience = 'https://rs.example.com'
clients = ['rauthy']
",
        );
        assert_eq!(
            vars.id_jag.audiences["https://rs.example.com"].alg,
            JwkKeyPairAlg::RS256
        );
    }

    #[test]
    #[should_panic(expected = "ML-DSA-87 is validated only")]
    fn id_jag_alg_rejects_the_validation_only_ml_dsa_87() {
        parse_id_jag(
            r"
[[id_jag.audiences]]
audience = 'https://rs.example.com'
clients = ['rauthy']
alg = 'ML-DSA-87'
",
        );
    }

    #[test]
    #[should_panic(expected = "ML-DSA-65 signing is disabled")]
    fn id_jag_alg_ml_dsa_needs_pqc_signatures_enabled() {
        // `Vars::default()` has `access.pqc_signatures_enabled = false`, which is exactly the
        // state that generates no `ML-DSA` keys to sign an ID-JAG with.
        parse_id_jag(
            r"
[[id_jag.audiences]]
audience = 'https://rs.example.com'
clients = ['rauthy']
alg = 'ML-DSA-65'
",
        );
    }

    #[test]
    fn uds_permissions_default_and_parse() {
        let mut vars = Vars::default();
        assert_eq!(vars.server.uds_permissions, UdsPermissions::Public);

        let mut table: toml::Table = toml::from_str("[server]\nuds_permissions = 'owner'").unwrap();
        vars.parse_server(&mut table);
        assert_eq!(vars.server.uds_permissions, UdsPermissions::Owner);
    }

    #[test]
    fn ssf_session_events_default_and_parse() {
        let mut vars = Vars::default();
        assert!(!vars.ssf.session_events);

        let mut table: toml::Table = toml::from_str("[ssf]\nsession_events = true").unwrap();
        vars.parse_ssf(&mut table);
        assert!(vars.ssf.session_events);
    }
}
