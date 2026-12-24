use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};

/// Path of the currently configured main-server TLS certificate, set once during TLS setup and
/// read at scrape time so the cert expiry gauge always reflects hot reloads and renewals.
pub static TLS_CERT_PATH: OnceLock<PathBuf> = OnceLock::new();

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

/// Cumulative time requests spent waiting for a free hash permit.
pub static PASSWORD_HASH_QUEUE: LazyLock<CumulativeHistogram<HASH_DURATION_BUCKETS>> =
    LazyLock::new(|| CumulativeHistogram::new(HASH_DURATION_EDGES));

/// Number of failed logins from password-based flows and LDAP binds.
pub static LOGIN_FAILED: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(0));

/// Successful logins per login method.
pub static LOGIN_SUCCESS: LazyLock<[AtomicU64; LoginMethod::COUNT]> =
    LazyLock::new(|| [const { AtomicU64::new(0) }; LoginMethod::COUNT]);

/// Logins that completed the full ceremony per login method, after any optional second factor.
pub static LOGIN_COMPLETE: LazyLock<[AtomicU64; LoginMethod::COUNT]> =
    LazyLock::new(|| [const { AtomicU64::new(0) }; LoginMethod::COUNT]);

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

/// Latency bucket edges for normal endpoints in µs, covering 500µs up to 10ms.
pub const LATENCY_EDGES_NORMAL: [u64; 5] = [500, 1_000, 2_000, 5_000, 10_000];

/// Latency bucket edges for hash-capable endpoints in µs, covering 100ms up to 5s.
pub const LATENCY_EDGES_HASHING: [u64; 5] = [100_000, 500_000, 1_000_000, 2_000_000, 5_000_000];

/// Bucket count for the hash duration and queue histograms, one edge each plus the `+Inf` bucket.
pub const HASH_DURATION_BUCKETS: usize = 7;

/// Hash duration and queue wait edges in µs, covering 50ms up to 5s. The default argon2 config
/// (m=131072, t=4, p=8) lands a hash around 100ms to 500ms, so the edges leave headroom for slow
/// hardware and heavily queued hash permits.
pub const HASH_DURATION_EDGES: [u64; HASH_DURATION_BUCKETS] = [
    50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000, 5_000_000,
];

/// Cumulative latency histogram following the Dorn pattern. A sample counts into every bucket at
/// or above its size plus the `+Inf` bucket exactly once, so no sample is ever lost and floats
/// never touch the hot path.
#[derive(Debug)]
pub struct CumulativeHistogram<const N: usize> {
    pub(crate) edges_us: [u64; N],
    pub(crate) buckets: [AtomicU64; N],
    pub(crate) inf: AtomicU64,
    pub(crate) sum_us: AtomicU64,
    pub(crate) count: AtomicU64,
}

impl<const N: usize> CumulativeHistogram<N> {
    #[must_use]
    pub fn new(edges_us: [u64; N]) -> Self {
        Self {
            edges_us,
            buckets: [const { AtomicU64::new(0) }; N],
            inf: AtomicU64::new(0),
            sum_us: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }

    pub fn record(&self, us: u64) {
        for (i, edge) in self.edges_us.iter().enumerate() {
            if us <= *edge {
                self.buckets[i].fetch_add(1, Ordering::Relaxed);
            }
        }
        self.inf.fetch_add(1, Ordering::Relaxed);
        self.sum_us.fetch_add(us, Ordering::Relaxed);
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
    /// Response counts per status class.
    pub responses: [AtomicU64; StatusClass::COUNT],
    /// Latency of endpoints that cannot trigger a password hash.
    pub normal: CumulativeHistogram<5>,
    /// Latency of endpoints that can trigger a password hash.
    pub hashing: CumulativeHistogram<5>,
}

impl Default for RouteMetrics {
    fn default() -> Self {
        Self {
            requests: [const { AtomicU64::new(0) }; HttpMethod::COUNT],
            responses: [const { AtomicU64::new(0) }; StatusClass::COUNT],
            normal: CumulativeHistogram::new(LATENCY_EDGES_NORMAL),
            hashing: CumulativeHistogram::new(LATENCY_EDGES_HASHING),
        }
    }
}

impl RouteMetrics {
    #[inline]
    pub fn record(
        &self,
        method: HttpMethod,
        class: StatusClass,
        latency_us: u64,
        family: LatencyFamily,
    ) {
        self.requests[method as usize].fetch_add(1, Ordering::Relaxed);
        self.responses[class as usize].fetch_add(1, Ordering::Relaxed);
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        assert_eq!(hist.sum_us.load(Ordering::Relaxed), 140);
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
        state.record(
            HttpMethod::Post,
            StatusClass::C2xx,
            1_500,
            LatencyFamily::Normal,
        );
        state.record(
            HttpMethod::Get,
            StatusClass::C4xx,
            200_000,
            LatencyFamily::Hashing,
        );

        assert_eq!(
            state.requests[HttpMethod::Post as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.requests[HttpMethod::Get as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.responses[StatusClass::C2xx as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(
            state.responses[StatusClass::C4xx as usize].load(Ordering::Relaxed),
            1
        );
        assert_eq!(state.normal.count.load(Ordering::Relaxed), 1);
        assert_eq!(state.hashing.count.load(Ordering::Relaxed), 1);
    }
}
