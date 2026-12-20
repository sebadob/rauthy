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
pub static CONTENT_TYPE_WEBP: &str = "image/webp";
pub static HEADER_DPOP_NONCE: &str = "DPoP-Nonce";
pub static HEADER_ALLOW_ALL_ORIGINS: (&str, &str) = ("access-control-allow-origin", "*");
pub static HEADER_HTML: (&str, &str) = ("content-type", "text/html;charset=utf-8");
pub static HEADER_JSON: (&str, &str) = ("content-type", "application/json");
pub static HEADER_RETRY_NOT_BEFORE: &str = "x-retry-not-before";
pub static APPLICATION_JSON: &str = "application/json";
pub static APPLICATION_JSON_SCIM: &str = "application/scim+json";
pub static TEXT_TURTLE: &str = "text/turtle";
/// Every response body that was picked from the request's `Accept-Encoding`, also the
/// pre-compressed assets, themes, and HTML pages. `Vary` names request headers, and a
/// `Content-Encoding` of the response is not one of them (RFC 9110 § 12.5.5), so a cache which keys
/// on the wrong field serves the first stored variant to every client.
pub static VARY_ENCODING: &str = "Accept-Encoding";

/// Responses that select their body by the request locale via the `locale` cookie or the
/// `Accept-Language` header, without compression negotiation. Both headers decide which
/// representation a cache must store separately.
pub static VARY_LOCALE: &str = "Cookie, Accept-Language";

/// Locale-selected responses that additionally compress per `Accept-Encoding`, such as the
/// cached HTML pages. All three headers influence the selected representation.
pub static VARY_LOCALE_ENCODING: &str = "Accept-Encoding, Cookie, Accept-Language";

pub static TOKEN_API_KEY: &str = "API-Key";
pub static TOKEN_BEARER: &str = "Bearer";
pub static TOKEN_DPOP: &str = "DPoP";
pub static TOKEN_DPOP_NONCE: &str = "DPoP-nonce";
pub static COOKIE_SESSION: &str = "RauthySession";
pub static COOKIE_SESSION_FED_CM: &str = "RauthySessionFedCM";
pub static COOKIE_MFA: &str = "RauthyMfa";
pub static COOKIE_LOCALE: &str = "locale";
pub static COOKIE_UPSTREAM_CALLBACK: &str = "UpstreamAuthCallback";
pub static PROVIDER_ATPROTO: &str = "atproto";

/// The fixed endpoints of Sign in with Apple. An Apple provider is only ever saved with exactly
/// these, which is what its `id_token` validation relies on.
pub static APPLE_ISSUER: &str = "https://appleid.apple.com";
pub static APPLE_AUTHORIZATION_ENDPOINT: &str = "https://appleid.apple.com/auth/authorize";
pub static APPLE_TOKEN_ENDPOINT: &str = "https://appleid.apple.com/auth/token";
pub static APPLE_JWKS_ENDPOINT: &str = "https://appleid.apple.com/auth/keys";
/// The paths of the dev-only fake Apple below the public URL of this backend. They are only
/// accepted as the endpoints of an Apple provider in a debug build with dev mode enabled.
pub static APPLE_MOCK_PATH_ISSUER: &str = "/auth/v1/dev/apple";
pub static APPLE_MOCK_PATH_AUTHORIZE: &str = "/auth/v1/dev/apple/authorize";
pub static APPLE_MOCK_PATH_TOKEN: &str = "/auth/v1/dev/apple/token";
pub static APPLE_MOCK_PATH_KEYS: &str = "/auth/v1/dev/apple/keys";
pub static PWD_RESET_COOKIE: &str = "rauthy-pwd-reset";
pub static APP_ID_HEADER: &str = "mfa-app-id";
pub static CSRF_HEADER: &str = "x-csrf-token";
pub static PWD_CSRF_HEADER: &str = "x-pwd-csrf-token";

pub static PAM_WHEEL_ID: u32 = 100_000;
pub static PAM_WHEEL_NAME: &str = "wheel-rauthy";

pub static ARGON2ID_M_COST_MIN: u32 = 32768;
pub static ARGON2ID_T_COST_MIN: u32 = 1;
pub static API_KEY_LENGTH: usize = 64;
pub static DEVICE_KEY_LENGTH: u8 = 64;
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
pub static EVENTS_LATEST_LIMIT: u16 = 100;
pub const UPSTREAM_AUTH_CALLBACK_TIMEOUT_SECS: u16 = 300;
/// Length of the id of an upstream auth callback, which is also the `state` an upstream provider
/// gets. Random alphanumeric characters, so 32 of them carry about 190 bits.
pub const UPSTREAM_AUTH_CALLBACK_ID_LEN: usize = 32;
/// Lifetime in seconds of one signed Apple client secret. Apple accepts up to six months, but
/// the secret is signed for each token request and only has to outlive that request.
pub const APPLE_CLIENT_SECRET_LIFETIME_SECS: i64 = 300;
/// Upper bound in bytes for an Apple `.p8` key as PKCS#8 PEM. A P-256 key is about 240 bytes,
/// the limit only keeps arbitrary uploads out.
pub const APPLE_PRIVATE_KEY_MAX_LEN: usize = 1024;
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
/// The delay a database write waits before it invalidates the cache entries it changed. A
/// concurrent cache fill reads the database and only then puts its snapshot, and that put can
/// land after the write has invalidated. The delay orders the write's delete after the put of
/// any fill that read before the write, which is what removes that stale snapshot. A fill
/// slower than this keeps its stale entry until that key's TTL expires.
/// The delay avoids the need of locking for DB updates in many places.
pub const CACHE_INVALIDATION_DELAY: Duration = Duration::from_millis(50);

pub static IDX_APP_VERSION: &str = "rauthy_app_version";
pub static IDX_AUTH_PROVIDER: &str = "auth_provider_";
pub static IDX_AUTH_PROVIDER_LOGO: &str = "auth_provider_logo_";
pub static IDX_AUTH_PROVIDER_TEMPLATE: &str = "provider_json_tpl";
pub static IDX_CLIENTS: &str = "clients_";
pub static IDX_CLIENT_LOGO: &str = "client_logo_";
pub static IDX_GROUPS: &str = "groups_";
pub static IDX_JWK_KID: &str = "jwk_kid_";
pub static IDX_JWK_LATEST: &str = "jwk_latest_";
pub static IDX_JWKS: &str = "jkws_";
/// The prefix of every cached `GET /oidc/certs` body. The request flags and the encoding are
/// appended by `rauthy_data::entity::jwk`, and the `ETag` of the body is what a client validates.
pub static IDX_JWKS_CERTS: &str = "jwks_certs_";
pub static IDX_LOGIN_TIME: &str = "login_time_";
pub static IDX_MFA_MOD: &str = "mfa_mod_";
pub static IDX_PASSWORD_RULES: &str = "password_rules_";
pub static IDX_ROLES: &str = "roles_";
pub static IDX_SCOPES: &str = "scopes_";
pub static IDX_SESSIONS: &str = "sessions";
pub static IDX_SMTP_OAUTH_TOKEN: &str = "smtp_oauth_token";
pub static IDX_USERS: &str = "users_";
pub static IDX_USER_COUNT: &str = "users_count_total";
pub static IDX_USERS_VALUES: &str = "users_values_";
pub static IDX_USER_ATTR_CONFIG: &str = "user_attrs_";
pub static IDX_WEBAUTHN: &str = "webauthn_";
pub static IDX_WEBAUTHN_MDS_CA_LIST: &str = "webauthn_mds_ca_list";

pub static APP_START: LazyLock<DateTime<Utc>> = LazyLock::new(Utc::now);
pub static RAUTHY_ADMIN_ROLE: &str = "rauthy_admin";
/// Prefix for delegated group-admin roles, e.g. `rauthy_admin:my_group`.
/// A role with this prefix grants group-scoped user administration.
/// `rauthy_admin:<group>` is an exact group-name match, a trailing `*`
/// (`rauthy_admin:<prefix>*`) is a prefix glob, and `rauthy_admin:*` matches every
/// group (the user-super-admin). An exact `rauthy_admin` (no colon) remains the full admin.
pub static RAUTHY_ADMIN_GROUP_PREFIX: &str = "rauthy_admin:";

pub static DEV_MODE: OnceLock<bool> = OnceLock::new();

pub static DPOP_TOKEN_ENDPOINT: OnceLock<String> = OnceLock::new();
pub static PEER_IP_HEADER_NAME: OnceLock<Option<String>> = OnceLock::new();
pub static PROXY_MODE: OnceLock<bool> = OnceLock::new();

pub static TRUSTED_PROXIES: OnceLock<Vec<cidr::IpCidr>> = OnceLock::new();

pub const REFRESH_TOKEN_VALIDATION_LEN: usize = 49;
pub const SECRET_LEN_CLIENTS: usize = 64;
