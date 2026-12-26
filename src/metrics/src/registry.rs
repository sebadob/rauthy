use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};
use tls_hot_reload::CertifiedKeyMetadata;
use url::Url;

/// Metadata handle of the currently configured main-server TLS certificate, set once during TLS
/// setup and read at scrape time so the cert expiry gauge always reflects hot reloads and renewals.
pub static TLS_CERT_METADATA: OnceLock<CertifiedKeyMetadata> = OnceLock::new();

/// Metadata handle of the LDAP server's dedicated TLS certificate, set once during TLS setup and
/// read at scrape time so the expiry gauge always reflects hot reloads and renewals.
pub static TLS_CERT_LDAP_METADATA: OnceLock<CertifiedKeyMetadata> = OnceLock::new();

/// Route metrics for all tracked routes.
pub static ROUTES: LazyLock<RouteMetrics> = LazyLock::new(Default::default);

/// Requests per declared origin relationship.
pub static ORIGIN_CLASS: LazyLock<[AtomicU64; OriginClass::COUNT]> =
    LazyLock::new(|| [const { AtomicU64::new(0) }; OriginClass::COUNT]);

/// Number of successful password hashings.
pub static PASSWORD_HASHED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of successful password verifications.
pub static PASSWORD_VERIFIED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of invalid passwords after a hash comparison, so wrong-password attempts are counted.
pub static PASSWORD_INVALID: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of times a hash permit await crossed the configured warn threshold.
pub static PASSWORD_HASH_AWAIT_WARN: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Cumulative password hashing duration.
pub static PASSWORD_HASH_DURATION: LazyLock<CumulativeHistogram<HASH_DURATION_BUCKETS>> =
    LazyLock::new(|| CumulativeHistogram::new(HASH_DURATION_EDGES));

/// Number of failed logins from password-based flows and LDAP binds.
pub static LOGIN_FAILED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Login counters as one fixed atomic array, so recording never locks or allocates.
pub struct LoginCounters {
    /// Row-major cells indexed by `method * AuthFlow::COUNT + flow`.
    pub(crate) cells: [AtomicU64; LoginMethod::COUNT * AuthFlow::COUNT],
}

impl LoginCounters {
    /// Increments the cell of one method/flow pair.
    #[inline]
    pub fn fetch_add(&self, method: LoginMethod, flow: AuthFlow) {
        let idx = method as usize * AuthFlow::COUNT + flow as usize;
        self.cells[idx].fetch_add(1, Ordering::Relaxed);
    }
}

/// Successful logins per method and auth flow.
pub static LOGIN_SUCCESS: LoginCounters = LoginCounters {
    cells: [const { AtomicU64::new(0) }; LoginMethod::COUNT * AuthFlow::COUNT],
};

/// Logins that completed the full ceremony per method and auth flow.
pub static LOGIN_COMPLETE: LoginCounters = LoginCounters {
    cells: [const { AtomicU64::new(0) }; LoginMethod::COUNT * AuthFlow::COUNT],
};

/// Issued tokens per token flow.
pub static TOKENS_ISSUED: LazyLock<[AtomicU64; TokenFlow::COUNT]> =
    LazyLock::new(|| [const { AtomicU64::new(0) }; TokenFlow::COUNT]);

/// Number of revoked tokens.
pub static TOKENS_REVOKED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of suspicious requests caught by the catch-all scan patterns.
pub static SUSPICIOUS_REQUESTS: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Blacklisted source addresses per rejection reason.
pub static IP_BLACKLISTED: LazyLock<[AtomicU64; BlacklistReason::COUNT]> =
    LazyLock::new(|| [const { AtomicU64::new(0) }; BlacklistReason::COUNT]);

/// Number of requests rejected by the device authorization IP rate limit.
pub static RATE_LIMITED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of requests rejected by CSRF protection.
pub static CSRF_REJECTED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of proof-of-work challenges served.
pub static POW_SERVED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Number of proof-of-work challenges solved.
pub static POW_SOLVED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Bucket edges for client-side PoW solve duration in ms, covering 250ms up to 1s.
pub const POW_SOLVE_EDGES: [u64; 4] = [250, 500, 750, 1_000];

/// Cumulative client-side PoW solve duration, recorded from the optional request field.
pub static POW_SOLVE_DURATION: LazyLock<CumulativeHistogram<4>> =
    LazyLock::new(|| CumulativeHistogram::new(POW_SOLVE_EDGES));

/// Latency bucket edges for normal endpoints in µs, covering 500µs up to 10ms.
pub const LATENCY_EDGES_NORMAL: [u64; 5] = [500, 1_000, 2_000, 5_000, 10_000];

/// Latency bucket edges for hash-capable endpoints in µs, covering 100ms up to 5s.
pub const LATENCY_EDGES_HASHING: [u64; 5] = [100_000, 500_000, 1_000_000, 2_000_000, 5_000_000];

/// Bucket count for the password hash duration histogram, one edge each plus the `+Inf` bucket.
pub const HASH_DURATION_BUCKETS: usize = 4;

/// Hash duration edges in ms, covering 500ms up to 1.5s. The default argon2 config (m=131072,
/// t=4, p=8) lands a hash around 100ms to 500ms, so the edges leave headroom for slow hardware.
pub const HASH_DURATION_EDGES: [u64; HASH_DURATION_BUCKETS] = [500, 750, 1_000, 1_500];

/// Cumulative latency histogram following the Dorn pattern. A sample counts into every bucket at
/// or above its size plus the `+Inf` bucket exactly once, so no sample is ever lost and floats
/// never touch the hot path.
#[derive(Debug)]
pub struct CumulativeHistogram<const N: usize> {
    pub(crate) edges: [u64; N],
    pub(crate) buckets: [AtomicU64; N],
    pub(crate) inf: AtomicU64,
    pub(crate) sum: AtomicU64,
    pub(crate) count: AtomicU64,
}

impl<const N: usize> CumulativeHistogram<N> {
    #[must_use]
    pub fn new(edges: [u64; N]) -> Self {
        Self {
            edges,
            buckets: [const { AtomicU64::new(0) }; N],
            inf: AtomicU64::new(0),
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }

    pub fn record(&self, sample: u64) {
        for (i, edge) in self.edges.iter().enumerate() {
            if sample <= *edge {
                self.buckets[i].fetch_add(1, Ordering::Relaxed);
            }
        }
        self.inf.fetch_add(1, Ordering::Relaxed);
        self.sum.fetch_add(sample, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

/// Which latency histogram family records a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatencyFamily {
    Normal,
    Hashing,
}

/// Metric state of all tracked routes.
#[derive(Debug)]
pub struct RouteMetrics {
    /// Request counts per HTTP method.
    pub requests: [AtomicU64; HttpMethod::COUNT],
    /// Response counts for the individually tracked status codes.
    pub codes: [AtomicU64; StatusCode::COUNT],
    /// Response counts per status class.
    pub classes: [AtomicU64; StatusClass::COUNT],
    /// Latency of endpoints that cannot trigger a password hash.
    pub normal: CumulativeHistogram<5>,
    /// Latency of endpoints that can trigger a password hash.
    pub hashing: CumulativeHistogram<5>,
}

impl Default for RouteMetrics {
    fn default() -> Self {
        Self {
            requests: [const { AtomicU64::new(0) }; HttpMethod::COUNT],
            codes: [const { AtomicU64::new(0) }; StatusCode::COUNT],
            classes: [const { AtomicU64::new(0) }; StatusClass::COUNT],
            normal: CumulativeHistogram::new(LATENCY_EDGES_NORMAL),
            hashing: CumulativeHistogram::new(LATENCY_EDGES_HASHING),
        }
    }
}

impl RouteMetrics {
    #[inline]
    pub fn record(&self, method: HttpMethod, status: u16, latency_us: u64, family: LatencyFamily) {
        self.requests[method as usize].fetch_add(1, Ordering::Relaxed);
        self.classes[StatusClass::from_status(status) as usize].fetch_add(1, Ordering::Relaxed);
        if let Some(code) = StatusCode::from_status(status) {
            self.codes[code as usize].fetch_add(1, Ordering::Relaxed);
        }
        match family {
            LatencyFamily::Normal => self.normal.record(latency_us),
            LatencyFamily::Hashing => self.hashing.record(latency_us),
        }
    }
}

/// HTTP method as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Other,
}

impl HttpMethod {
    pub const COUNT: usize = 7;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Get,
        Self::Post,
        Self::Put,
        Self::Patch,
        Self::Delete,
        Self::Head,
        Self::Other,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Patch => "patch",
            Self::Delete => "delete",
            Self::Head => "head",
            Self::Other => "other",
        }
    }
}

/// Response status codes as bounded label values, tracking the codes that matter for security
/// and error spikes without unbounded series growth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusCode {
    C400,
    C401,
    C403,
    C404,
    C405,
    C500,
    C502,
    C503,
    C504,
}

impl StatusCode {
    pub const COUNT: usize = 9;
    pub const ALL: [Self; Self::COUNT] = [
        Self::C400,
        Self::C401,
        Self::C403,
        Self::C404,
        Self::C405,
        Self::C500,
        Self::C502,
        Self::C503,
        Self::C504,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::C400 => "400",
            Self::C401 => "401",
            Self::C403 => "403",
            Self::C404 => "404",
            Self::C405 => "405",
            Self::C500 => "500",
            Self::C502 => "502",
            Self::C503 => "503",
            Self::C504 => "504",
        }
    }

    /// The tracked code for a response status, `None` when the code is only covered by its class.
    #[must_use]
    pub fn from_status(code: u16) -> Option<Self> {
        match code {
            400 => Some(Self::C400),
            401 => Some(Self::C401),
            403 => Some(Self::C403),
            404 => Some(Self::C404),
            405 => Some(Self::C405),
            500 => Some(Self::C500),
            502 => Some(Self::C502),
            503 => Some(Self::C503),
            504 => Some(Self::C504),
            _ => None,
        }
    }

    /// The status class this tracked code belongs to.
    #[must_use]
    pub fn class(&self) -> StatusClass {
        match self {
            Self::C400 | Self::C401 | Self::C403 | Self::C404 | Self::C405 => StatusClass::C4xx,
            Self::C500 | Self::C502 | Self::C503 | Self::C504 => StatusClass::C5xx,
        }
    }
}

/// Response status class as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusClass {
    C2xx,
    C3xx,
    C4xx,
    C5xx,
}

impl StatusClass {
    pub const COUNT: usize = 4;
    pub const ALL: [Self; Self::COUNT] = [Self::C2xx, Self::C3xx, Self::C4xx, Self::C5xx];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::C2xx => "2xx",
            Self::C3xx => "3xx",
            Self::C4xx => "4xx",
            Self::C5xx => "5xx",
        }
    }

    /// The class for a response status, where everything outside 2xx to 4xx counts as 5xx.
    #[must_use]
    pub fn from_status(code: u16) -> Self {
        match code {
            200..=299 => Self::C2xx,
            300..=399 => Self::C3xx,
            400..=499 => Self::C4xx,
            _ => Self::C5xx,
        }
    }
}

/// Declared origin relationship of a request as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginClass {
    SameOrigin,
    SameSite,
    CrossSite,
    None,
}

impl OriginClass {
    pub const COUNT: usize = 4;
    pub const ALL: [Self; Self::COUNT] = [
        Self::SameOrigin,
        Self::SameSite,
        Self::CrossSite,
        Self::None,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SameOrigin => "same_origin",
            Self::SameSite => "same_site",
            Self::CrossSite => "cross_site",
            Self::None => "none",
        }
    }
}

/// Login method as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoginMethod {
    Password,
    Webauthn,
    Otp,
    Provider,
    Ldap,
}

impl LoginMethod {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Password,
        Self::Webauthn,
        Self::Otp,
        Self::Provider,
        Self::Ldap,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Webauthn => "webauthn",
            Self::Otp => "otp",
            Self::Provider => "provider",
            Self::Ldap => "ldap",
        }
    }
}

/// The authentication flow that produced a login, as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFlow {
    AuthorizationCode,
    Password,
    PamUser,
    PamService,
}

impl AuthFlow {
    pub const COUNT: usize = 4;
    pub const ALL: [Self; Self::COUNT] = [
        Self::AuthorizationCode,
        Self::Password,
        Self::PamUser,
        Self::PamService,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::Password => "password",
            Self::PamUser => "pam-user",
            Self::PamService => "pam-service",
        }
    }
}

/// The bounded metrics label for a client id: static clients keep their id, while dynamic and
/// ephemeral clients collapse into placeholders so no unbounded value ever becomes a label.
#[must_use]
pub fn client_metrics_label(id: &str) -> &str {
    if id.starts_with("dyn$") {
        "$dynamic"
    } else if Url::from_str(id).is_ok() {
        "$ephemeral"
    } else {
        id
    }
}

/// OIDC token flow as a bounded label value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenFlow {
    AuthorizationCode,
    Refresh,
    ClientCredentials,
    Password,
    DeviceCode,
    TokenExchange,
}

impl TokenFlow {
    pub const COUNT: usize = 6;
    pub const ALL: [Self; Self::COUNT] = [
        Self::AuthorizationCode,
        Self::Refresh,
        Self::ClientCredentials,
        Self::Password,
        Self::DeviceCode,
        Self::TokenExchange,
    ];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::Refresh => "refresh",
            Self::ClientCredentials => "client_credentials",
            Self::Password => "password",
            Self::DeviceCode => "device_code",
            Self::TokenExchange => "token_exchange",
        }
    }
}

/// Reason an IP was rejected by the blacklist middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlacklistReason {
    Blacklisted,
    GeoBlock,
}

impl BlacklistReason {
    pub const COUNT: usize = 2;
    pub const ALL: [Self; Self::COUNT] = [Self::Blacklisted, Self::GeoBlock];

    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Blacklisted => "blacklisted",
            Self::GeoBlock => "geo_block",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_is_cumulative_and_counts_inf_exactly_once() {
        let hist = CumulativeHistogram::new([10, 20, 30]);
        hist.record(5);
        hist.record(10);
        hist.record(25);
        hist.record(100);

        assert_eq!(
            hist.buckets[0].load(Ordering::Relaxed),
            2,
            "5 and 10 are <= 10"
        );
        assert_eq!(
            hist.buckets[1].load(Ordering::Relaxed),
            2,
            "5 and 10 are <= 20"
        );
        assert_eq!(
            hist.buckets[2].load(Ordering::Relaxed),
            3,
            "5, 10, 25 are <= 30"
        );
        assert_eq!(
            hist.inf.load(Ordering::Relaxed),
            4,
            "every sample lands in +Inf once"
        );
        assert_eq!(hist.sum.load(Ordering::Relaxed), 140);
        assert_eq!(hist.count.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn histogram_edge_is_inclusive() {
        let hist = CumulativeHistogram::new([100]);
        hist.record(100);
        assert_eq!(
            hist.buckets[0].load(Ordering::Relaxed),
            1,
            "us <= edge counts the bucket"
        );
    }

    #[test]
    fn group_state_records_into_the_matching_family() {
        let state = RouteMetrics::default();
        state.record(HttpMethod::Post, 200, 1_500, LatencyFamily::Normal);
        state.record(HttpMethod::Get, 401, 10, LatencyFamily::Normal);
        state.record(HttpMethod::Get, 404, 200_000, LatencyFamily::Hashing);

        assert_eq!(
            state.requests[HttpMethod::Post as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.requests[HttpMethod::Get as usize].load(Ordering::Relaxed),
            2
        );
        assert_eq!(
            state.codes[StatusCode::C401 as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.codes[StatusCode::C404 as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.classes[StatusClass::C4xx as usize].load(Ordering::Relaxed),
            2
        );
        assert_eq!(state.normal.count.load(Ordering::Relaxed), 2);
        assert_eq!(state.hashing.count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn status_mappings() {
        assert_eq!(StatusCode::from_status(401), Some(StatusCode::C401));
        assert_eq!(StatusCode::from_status(504), Some(StatusCode::C504));
        assert_eq!(StatusCode::from_status(200), None);
        assert_eq!(StatusCode::from_status(418), None);
        assert_eq!(StatusClass::from_status(200), StatusClass::C2xx);
        assert_eq!(StatusClass::from_status(302), StatusClass::C3xx);
        assert_eq!(StatusClass::from_status(418), StatusClass::C4xx);
        assert_eq!(StatusClass::from_status(500), StatusClass::C5xx);
        assert_eq!(StatusClass::from_status(100), StatusClass::C5xx);
        assert_eq!(StatusCode::C401.class(), StatusClass::C4xx);
        assert_eq!(StatusCode::C504.class(), StatusClass::C5xx);
    }
}
