use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::env;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CookieMode {
    #[default]
    Host,
    Secure,
    DangerInsecure,
}

impl From<&str> for CookieMode {
    fn from(s: &str) -> Self {
        match s {
            "host" => Self::Host,
            "secure" => Self::Secure,
            "danger-insecure" => Self::DangerInsecure,
            v => {
                panic!("Cannot parse {v} as CookieMode");
            }
        }
    }
}

impl CookieMode {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            CookieMode::Host => "host",
            CookieMode::Secure => "secure",
            CookieMode::DangerInsecure => "danger-insecure",
        }
    }
}

pub static BUILD_TIME: LazyLock<DateTime<Utc>> = LazyLock::new(|| {
    DateTime::from_timestamp(env!("BUILD_TIME").parse::<i64>().unwrap(), 0).unwrap()
});

pub const RAUTHY_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The config file used when none is given explicitly. Only this one may be missing, which allows
/// a config via env vars only.
pub const DEFAULT_CONFIG_PATH: &str = "./config.toml";
pub const CONTENT_TYPE_WEBP: &str = "image/webp";
pub const HEADER_DPOP_NONCE: &str = "DPoP-Nonce";
pub const HEADER_ALLOW_ALL_ORIGINS: (&str, &str) = ("access-control-allow-origin", "*");
pub const HEADER_HTML: (&str, &str) = ("content-type", "text/html;charset=utf-8");
pub const HEADER_JSON: (&str, &str) = ("content-type", "application/json");
pub const HEADER_RETRY_NOT_BEFORE: &str = "x-retry-not-before";
pub const APPLICATION_JSON: &str = "application/json";
pub const APPLICATION_JSON_SCIM: &str = "application/scim+json";
pub const TEXT_TURTLE: &str = "text/turtle";
/// Every response body that was picked from the request's `Accept-Encoding`, also the
/// pre-compressed assets, themes, and HTML pages. `Vary` names request headers, and a
/// `Content-Encoding` of the response is not one of them (RFC 9110 § 12.5.5), so a cache which keys
/// on the wrong field serves the first stored variant to every client.
pub const VARY_ENCODING: &str = "Accept-Encoding";

/// Responses that select their body by the request locale via the `locale` cookie or the
/// `Accept-Language` header, without compression negotiation. Both headers decide which
/// representation a cache must store separately.
pub const VARY_LOCALE: &str = "Cookie, Accept-Language";

/// Locale-selected responses that additionally compress per `Accept-Encoding`, such as the
/// cached HTML pages. All three headers influence the selected representation.
pub const VARY_LOCALE_ENCODING: &str = "Accept-Encoding, Cookie, Accept-Language";

pub const TOKEN_API_KEY: &str = "API-Key";
pub const TOKEN_BEARER: &str = "Bearer";
pub const TOKEN_DPOP: &str = "DPoP";
pub const TOKEN_DPOP_NONCE: &str = "DPoP-nonce";
pub const COOKIE_SESSION: &str = "RauthySession";
pub const COOKIE_SESSION_FED_CM: &str = "RauthySessionFedCM";
pub const COOKIE_MFA: &str = "RauthyMfa";
pub const COOKIE_LOCALE: &str = "locale";
pub const COOKIE_UPSTREAM_CALLBACK: &str = "UpstreamAuthCallback";
pub const PROVIDER_ATPROTO: &str = "atproto";
pub const PWD_RESET_COOKIE: &str = "rauthy-pwd-reset";
pub const APP_ID_HEADER: &str = "mfa-app-id";
pub const CSRF_HEADER: &str = "x-csrf-token";
pub const PWD_CSRF_HEADER: &str = "x-pwd-csrf-token";

pub const PAM_WHEEL_ID: u32 = 100_000;
pub const PAM_WHEEL_NAME: &str = "wheel-rauthy";

pub const ARGON2ID_M_COST_MIN: u32 = 32768;
pub const ARGON2ID_T_COST_MIN: u32 = 1;
pub const API_KEY_LENGTH: usize = 64;
pub const DEVICE_KEY_LENGTH: u8 = 64;
/// Max serialized length of a client's custom `claims` JSON object.
pub const CLIENT_CLAIMS_MAX_LEN: usize = 1024;
/// Max number of claim mapping rules a single auth provider may have. It bounds the
/// size of the `claim_mappings` column and the compiled rule work of a federated login.
pub const CLAIM_MAPPINGS_MAX_RULES: usize = 32;
/// The leading char of a `claim_value` that selects a matcher instead of an exact compare:
/// `~` is a regex, `^` is a prefix, and a doubled `^^` types a literal `^`.
pub const CLAIM_VALUE_SIGIL_REGEX: char = '~';
pub const CLAIM_VALUE_SIGIL_PREFIX: char = '^';
/// Max length in bytes of a consent source URL.
pub const CONSENT_SOURCE_MAX_LEN: usize = 1024;
/// Hard maximum length in characters of a plain password accepted by any request.
pub const PASSWORD_MAX_LEN: u64 = 1024;
/// [`PASSWORD_MAX_LEN`] as [`i32`], which is the type the password policy stores its lengths in.
pub const PASSWORD_MAX_LEN_I32: i32 = PASSWORD_MAX_LEN as i32;
pub const EVENTS_LATEST_LIMIT: u16 = 100;
pub const UPSTREAM_AUTH_CALLBACK_TIMEOUT_SECS: u16 = 300;
pub const CACHE_TTL_APP: Option<i64> = Some(43200);
pub const CACHE_TTL_AUTH_PROVIDER_CALLBACK: Option<i64> =
    Some(UPSTREAM_AUTH_CALLBACK_TIMEOUT_SECS as i64);
pub const CACHE_TTL_SESSION: Option<i64> = Some(14400);
pub const CACHE_TTL_USER: Option<i64> = Some(600);
/// Cache TTL for ATProto lookups: DID documents, well-known metadata, DNS TXT records, and a
/// resolved identity. They change rarely, but a long TTL would delay picking up a moved PDS.
pub const CACHE_TTL_ATPROTO: Option<i64> = Some(900);
/// Negative cache TTL for a failed ATProto identity resolution, so a repeated invalid identifier
/// does not trigger a fresh DNS or directory lookup on every attempt. Kept short so a transient
/// network failure clears quickly instead of locking the identifier out for a minute.
pub const CACHE_TTL_ATPROTO_NEGATIVE: Option<i64> = Some(30);
/// Cache TTL for the `/metrics` values that are not backed by distributed counters: the issued
/// token active count, the active session count, the magic link counts, the blacklisted IP count,
/// and the TLS certificate expiry. Kept short so a scrape arriving within the TTL reuses one
/// cached value instead of firing a fresh COUNT or certificate re-read.
///
/// Metrics are usually scraped in 30 second intervals, and 29 means we will get fresh data for each
/// "proper" new scrape without overloading the DB with many queries each time for concurrent
/// requests for whatever reason.
pub const CACHE_TTL_METRICS: Option<i64> = Some(29);
/// The delay a database write waits before it invalidates the cache entries it changed. A
/// concurrent cache fill reads the database and only then puts its snapshot, and that put can
/// land after the write has invalidated. The delay orders the write's delete after the put of
/// any fill that read before the write, which is what removes that stale snapshot. A fill
/// slower than this keeps its stale entry until that key's TTL expires.
/// The delay avoids the need of locking for DB updates in many places.
pub const CACHE_INVALIDATION_DELAY: Duration = Duration::from_millis(50);

pub const IDX_APP_VERSION: &str = "rauthy_app_version";
pub const IDX_AUTH_PROVIDER: &str = "auth_provider_";
pub const IDX_AUTH_PROVIDER_LOGO: &str = "auth_provider_logo_";
pub const IDX_AUTH_PROVIDER_TEMPLATE: &str = "provider_json_tpl";
pub const IDX_CLIENTS: &str = "clients_";
pub const IDX_CLIENT_LOGO: &str = "client_logo_";
pub const IDX_GROUPS: &str = "groups_";
pub const IDX_JWK_KID: &str = "jwk_kid_";
pub const IDX_JWK_LATEST: &str = "jwk_latest_";
pub const IDX_JWKS: &str = "jkws_";
/// The prefix of every cached `GET /oidc/certs` body. The request flags and the encoding are
/// appended by `rauthy_data::entity::jwk`, and the `ETag` of the body is what a client validates.
pub const IDX_JWKS_CERTS: &str = "jwks_certs_";
pub const IDX_LOGIN_TIME: &str = "login_time_";
pub const IDX_MFA_MOD: &str = "mfa_mod_";
pub const IDX_PASSWORD_RULES: &str = "password_rules_";
pub const IDX_ROLES: &str = "roles_";
pub const IDX_SCOPES: &str = "scopes_";
pub const IDX_SESSIONS: &str = "sessions";
pub const IDX_SMTP_OAUTH_TOKEN: &str = "smtp_oauth_token";
pub const IDX_USERS: &str = "users_";
pub const IDX_USER_COUNT: &str = "users_count_total";
pub const IDX_CLIENT_COUNT: &str = "clients_count_total";
pub const IDX_GROUP_COUNT: &str = "groups_count_total";
pub const IDX_ROLE_COUNT: &str = "roles_count_total";
pub const IDX_SCOPE_COUNT: &str = "scopes_count_total";
pub const IDX_DEVICE_COUNT: &str = "devices_count_total";
pub const IDX_PAM_HOST_COUNT: &str = "pam_hosts_count_total";
pub const IDX_PAM_GROUP_COUNT: &str = "pam_groups_count_total";
pub const IDX_PAM_USER_COUNT: &str = "pam_users_count_total";
pub const IDX_FAILED_SCIM_TASK_COUNT: &str = "failed_scim_tasks_count_total";
pub const IDX_FAILED_BACKCHANNEL_LOGOUT_COUNT: &str = "failed_backchannel_logouts_count_total";
/// Cache key for the `/metrics` issued token active count, refreshed on a short TTL.
pub const IDX_ISSUED_TOKEN_ACTIVE_COUNT: &str = "issued_tokens_active_count";
/// Cache key for the `/metrics` count of expired, never-used magic links, which the cleanup
/// scheduler removes. Refreshed on a short TTL because the active-to-expired flip is time-based.
pub const IDX_MAGIC_LINK_EXPIRED_UNUSED_COUNT: &str = "magic_links_expired_unused_count";
/// Cache key for the `/metrics` count of used magic links. Refreshed on a short TTL.
pub const IDX_MAGIC_LINK_USED_COUNT: &str = "magic_links_used_count";
/// Cache key for the `/metrics` active session count. Refreshed on a short TTL because session
/// churn is high and the count only needs scrape freshness.
pub const IDX_SESSION_ACTIVE_COUNT: &str = "sessions_active_count";
/// Cache key for the `/metrics` blacklisted IP count. Refreshed on a short TTL so a scrape does
/// not deserialize the whole blacklist map on every request.
pub const IDX_IP_BLACKLIST_COUNT: &str = "ip_blacklist_count";

/// Cache key for the `/metrics` TLS certificate expiry timestamp.
pub const IDX_TLS_CERT_EXPIRY: &str = "tls_cert_expiry";

pub const IDX_USERS_VALUES: &str = "users_values_";
pub const IDX_USER_ATTR_CONFIG: &str = "user_attrs_";
pub const IDX_WEBAUTHN: &str = "webauthn_";
pub const IDX_WEBAUTHN_MDS_CA_LIST: &str = "webauthn_mds_ca_list";

pub static APP_START: LazyLock<DateTime<Utc>> = LazyLock::new(Utc::now);

/// Prefix for delegated group-admin roles, e.g. `rauthy_admin:my_group`.
/// A role with this prefix grants group-scoped user administration.
/// `rauthy_admin:<group>` is an exact group-name match, a trailing `*`
/// (`rauthy_admin:<prefix>*`) is a prefix glob, and `rauthy_admin:*` matches every
/// group (the user-super-admin). An exact `rauthy_admin` (no colon) remains the full admin.
pub const RAUTHY_ADMIN_GROUP_PREFIX: &str = "rauthy_admin:";
pub const RAUTHY_ADMIN_ROLE: &str = "rauthy_admin";

pub static DEV_MODE: OnceLock<bool> = OnceLock::new();

pub static DPOP_TOKEN_ENDPOINT: OnceLock<String> = OnceLock::new();
pub static PEER_IP_HEADER_NAME: OnceLock<Option<String>> = OnceLock::new();
pub static PROXY_MODE: OnceLock<bool> = OnceLock::new();

pub static TRUSTED_PROXIES: OnceLock<Vec<cidr::IpCidr>> = OnceLock::new();

pub const REFRESH_TOKEN_VALIDATION_LEN: usize = 49;
pub const SECRET_LEN_CLIENTS: usize = 64;
