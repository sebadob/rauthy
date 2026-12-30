// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::rauthy_config::{RauthyConfig, Vars};
use cidr::{Ipv4Cidr, Ipv6Cidr};
use rauthy_common::constants::{APPLICATION_JSON, RAUTHY_VERSION};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::ACCEPT;
use reqwest::{Certificate, Url, tls};
use std::cmp::min;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::sync::Semaphore;
use tracing::{debug, error, warn};

/// Parses the configured minimum TLS version and the custom Root CA bundle.
fn tls_config(vars: &Vars) -> (tls::Version, Vec<Certificate>) {
    let tls_version = match vars.http_client.min_tls.as_ref() {
        "1.3" => tls::Version::TLS_1_3,
        "1.2" => tls::Version::TLS_1_2,
        "1.1" => {
            warn!(
                r"
    You are allowing TLS 1.1 for the global HTTP client.
    Only do this, if you know what you are doing!
    "
            );
            tls::Version::TLS_1_1
        }
        "1.0" => {
            warn!(
                r"
    You are allowing TLS 1.0 for the global HTTP client.
    Only do this, if you know what you are doing!
    "
            );
            tls::Version::TLS_1_0
        }
        _ => panic!("Invalid value for HTTP_MIN_TLS, allowed: '1.3', '1.2', '1.1', '1.0'"),
    };

    let certs = match vars.http_client.root_ca_bundle.as_ref() {
        Some(bundle) => {
            let certs = Certificate::from_pem_bundle(bundle.trim().as_bytes())
                .expect("Cannot parse given HTTP_CUST_ROOT_CA_BUNDLE");
            debug!(
                "Adding {} custom Root CA certificates to HTTP Client",
                certs.len()
            );
            certs
        }
        None => Vec::new(),
    };

    (tls_version, certs)
}

/// How far the global HTTP client is weakened by the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TlsPolicy {
    /// Only HTTPS requests are allowed.
    https_only: bool,
    /// Invalid certificates are accepted.
    insecure: bool,
}

impl TlsPolicy {
    /// TLS only, invalid certificates are never accepted.
    const STRICT: TlsPolicy = TlsPolicy {
        https_only: true,
        insecure: false,
    };

    fn from_vars(vars: &Vars) -> Self {
        // the dev mode weakens the client in debug builds only
        let dev_mode = cfg!(debug_assertions) && vars.dev.dev_mode;
        TlsPolicy {
            https_only: !(vars.http_client.danger_unencrypted || dev_mode),
            insecure: vars.http_client.danger_insecure || dev_mode,
        }
    }
}

/// `reqwest::ClientBuilder` with the globally configured timeouts, TLS settings and Root CA
/// bundle. Base for the global HTTP client and the ephemeral client fetcher. The TLS config
/// is parsed on each call, so nothing is kept around once the clients are built.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let vars = &RauthyConfig::get().vars;
    client_builder(vars, TlsPolicy::from_vars(vars))
}

/// No redirect sends a `Referer`, because the URL it would carry may hold a secret in its query.
fn client_builder(vars: &Vars, policy: TlsPolicy) -> reqwest::ClientBuilder {
    let (tls_version, certs) = tls_config(vars);

    let mut builder = reqwest::Client::builder()
        .connect_timeout(vars.http_client.connect_timeout)
        .timeout(vars.http_client.request_timeout)
        .pool_idle_timeout(vars.http_client.idle_timeout)
        .min_tls_version(tls_version)
        .user_agent(format!("Rauthy Client v{RAUTHY_VERSION}"))
        .referer(false)
        .https_only(policy.https_only)
        .danger_accept_invalid_certs(policy.insecure)
        .use_rustls_tls();

    for cert in certs {
        builder = builder.add_root_certificate(cert);
    }

    builder
}

/// Builds the TLS only client from `vars`, regardless of `http_client.danger_unencrypted`,
/// `http_client.danger_insecure` and the dev mode.
///
/// # Panics
///
/// If `http_client.min_tls` is invalid or `http_client.root_ca_bundle` is not parseable PEM.
fn build_tls_only_client(vars: &Vars) -> Result<reqwest::Client, ErrorResponse> {
    client_builder(vars, TlsPolicy::STRICT)
        .build()
        .map_err(|err| {
            error!(?err, "building the TLS only HTTP client");
            ErrorResponse::new(
                ErrorResponseType::Connection,
                "Cannot build the TLS only HTTP client",
            )
        })
}

/// An HTTP client that is always TLS only and never accepts invalid certificates. For requests
/// where a weakened global client would hand out access, like the JWKS of trusted issuers.
///
/// This is the global client itself, unless the config weakens that one. Only then a separate
/// client is built on first use.
///
/// # Errors
///
/// If the separate client cannot be built, for example with an unusable root CA certificate.
///
/// # Panics
///
/// If `http_client.min_tls` is invalid or `http_client.root_ca_bundle` is not parseable PEM, or
/// if the global client is needed and not initialized yet.
pub fn tls_only_http_client() -> Result<&'static reqwest::Client, ErrorResponse> {
    static CLIENT: LazyLock<Result<reqwest::Client, ErrorResponse>> =
        LazyLock::new(|| build_tls_only_client(&RauthyConfig::get().vars));

    if TlsPolicy::from_vars(&RauthyConfig::get().vars) == TlsPolicy::STRICT {
        return Ok(rauthy_common::http_client());
    }
    CLIENT.as_ref().map_err(Clone::clone)
}

/// Fetcher for documents from external URLs (ephemeral / CIMD clients, consent sources):
/// redirects only to https, no proxies, bounded concurrency. Non-public addresses are rejected in
/// the resolver and for IP literals, also on redirect targets, unless [`AddrPolicy::allow_private`]
/// is set: for ephemeral clients only with `ephemeral_clients.danger_allow_private_addresses`, for
/// a consent source only when it is on a non-public address itself.
pub(crate) struct GuardedFetcher {
    guarded: GuardedClient,
    /// Only for consent sources: the client for a source on a non-public address, which may
    /// redirect to other non-public addresses.
    internal: Option<GuardedClient>,
    semaphore: Semaphore,
    dns_timeout: Duration,
}

/// A client whose redirect policy and resolver check every address with its [`AddrPolicy`].
struct GuardedClient {
    client: reqwest::Client,
    policy: AddrPolicy,
}

/// The address policy of a [`GuardedClient`], shared by its redirect policy and resolver.
#[derive(Debug, Clone, Copy)]
struct AddrPolicy {
    /// Allows non-public addresses.
    allow_private: bool,
    /// Names the kind of document in logs and error messages.
    label: &'static str,
}

/// Maximum number of concurrent fetches of user-provided URLs.
const FETCH_PERMITS: usize = 16;
/// How long a fetch waits for a free permit before it is rejected.
const FETCH_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
/// Maximum number of redirects followed for a single fetch.
const MAX_REDIRECTS: usize = 5;
/// Upper bound for the body buffer allocated up front, before any byte arrived.
const PREALLOC_LIMIT: usize = 64 * 1024;

/// `label` of the [`GuardedFetcher`] for ephemeral client documents.
pub(crate) const LABEL_EPHEMERAL: &str = "ephemeral client";
/// `label` of the [`GuardedFetcher`] for consent source documents.
pub(crate) const LABEL_CONSENT: &str = "consent source";

/// Maximum number of concurrent consent source fetches. Separate from the ephemeral client
/// fetcher, so a slow consent source cannot starve CIMD client resolution and vice versa.
const CONSENT_FETCH_PERMITS: usize = 8;
/// Request timeout of a consent source fetch. A login waits for it, so it is short.
pub(crate) const CONSENT_FETCH_TIMEOUT: Duration = Duration::from_secs(3);

/// Forced at startup via [`init_ephemeral_fetcher`] so a bad config fails the boot.
static EPHEMERAL_FETCHER: LazyLock<GuardedFetcher> = LazyLock::new(|| {
    GuardedFetcher::from_vars(&RauthyConfig::get().vars)
        .expect("Cannot build HTTP client for ephemeral client lookups")
});

/// Forced at startup via [`init_consent_fetcher`] so a bad config fails the boot.
static CONSENT_FETCHER: LazyLock<GuardedFetcher> = LazyLock::new(|| {
    GuardedFetcher::consent_from_vars(&RauthyConfig::get().vars)
        .expect("Cannot build HTTP client for consent source lookups")
});

/// Initializes the global ephemeral fetcher. Called at startup when ephemeral clients are
/// enabled, so a bad TLS / resolver config fails the boot instead of the first lookup.
pub fn init_ephemeral_fetcher() {
    LazyLock::force(&EPHEMERAL_FETCHER);
    LazyLock::force(&FORBIDDEN);
}

/// Initializes the TLS only HTTP client, which is the global one unless the config weakens that,
/// so a bad TLS config fails the boot instead of the first request. Not called at startup yet:
/// there is no trusted issuer config to call it for.
///
/// # Panics
///
/// If the client cannot be built, or if the global client is the one used and not initialized yet.
pub fn init_tls_only_http_client() {
    tls_only_http_client().expect("Cannot build the TLS only HTTP client");
}

/// Initializes the global consent source fetcher. Called at startup when consent is
/// enabled, so a bad TLS / resolver config fails the boot instead of the first login.
pub fn init_consent_fetcher() {
    LazyLock::force(&CONSENT_FETCHER);
    LazyLock::force(&FORBIDDEN);
}

impl GuardedFetcher {
    /// Builds the fetcher from [`http_client_builder`] and the ephemeral client config.
    pub(crate) fn from_vars(vars: &Vars) -> reqwest::Result<Self> {
        Self::ephemeral_with(http_client_builder(), vars)
    }

    /// [`Self::from_vars`] with the given `builder`.
    fn ephemeral_with(builder: reqwest::ClientBuilder, vars: &Vars) -> reqwest::Result<Self> {
        let policy = AddrPolicy {
            allow_private: vars.ephemeral_clients.danger_allow_private_addresses,
            label: LABEL_EPHEMERAL,
        };
        let dns_timeout = vars.http_client.connect_timeout;
        Ok(Self {
            guarded: GuardedClient::build(builder, policy, dns_timeout)?,
            internal: None,
            semaphore: Semaphore::new(FETCH_PERMITS),
            dns_timeout,
        })
    }

    /// Builds the consent source fetcher from [`http_client_builder`] with the short
    /// [`CONSENT_FETCH_TIMEOUT`]. A consent source is configured by an admin, often for a consent
    /// service on an internal address, so a source on a non-public address may be fetched and
    /// may redirect to another one. A source on a public address must not redirect to a
    /// non-public one.
    pub(crate) fn consent_from_vars(vars: &Vars) -> reqwest::Result<Self> {
        Self::consent_with(http_client_builder, vars)
    }

    /// [`Self::consent_from_vars`] with the given `builder`.
    fn consent_with(
        builder: impl Fn() -> reqwest::ClientBuilder,
        vars: &Vars,
    ) -> reqwest::Result<Self> {
        let connect_timeout = min(vars.http_client.connect_timeout, CONSENT_FETCH_TIMEOUT);
        let client = |allow_private| {
            GuardedClient::build(
                builder()
                    .connect_timeout(connect_timeout)
                    .timeout(CONSENT_FETCH_TIMEOUT),
                AddrPolicy {
                    allow_private,
                    label: LABEL_CONSENT,
                },
                connect_timeout,
            )
        };
        Ok(Self {
            guarded: client(false)?,
            internal: Some(client(true)?),
            semaphore: Semaphore::new(CONSENT_FETCH_PERMITS),
            dns_timeout: connect_timeout,
        })
    }

    /// Same as [`Self::from_vars`] with an injected `ClientBuilder` (no config file needed).
    #[cfg(test)]
    pub(crate) fn for_tests(
        allow_private: bool,
        builder: reqwest::ClientBuilder,
    ) -> reqwest::Result<Self> {
        Self::for_tests_labeled(allow_private, builder, LABEL_EPHEMERAL)
    }

    /// Same as [`Self::for_tests`] with the given `label`.
    #[cfg(test)]
    pub(crate) fn for_tests_labeled(
        allow_private: bool,
        builder: reqwest::ClientBuilder,
        label: &'static str,
    ) -> reqwest::Result<Self> {
        let dns_timeout = Duration::from_secs(5);
        let policy = AddrPolicy {
            allow_private,
            label,
        };
        Ok(Self {
            guarded: GuardedClient::build(builder, policy, dns_timeout)?,
            internal: None,
            semaphore: Semaphore::new(FETCH_PERMITS),
            dns_timeout,
        })
    }

    /// The client for `url`: the one that allows non-public addresses for a consent source whose
    /// host is an IP literal of a non-public address or resolves to non-public addresses only,
    /// else the guarded one.
    async fn client_for(&self, url: &Url) -> &GuardedClient {
        let Some(internal) = &self.internal else {
            return &self.guarded;
        };
        let is_internal = match (host_literal(url), url.domain()) {
            (Some(literal), _) => is_forbidden_addr(literal),
            (None, Some(domain)) => {
                let lookup = tokio::net::lookup_host((domain, 0));
                match tokio::time::timeout(self.dns_timeout, lookup).await {
                    Ok(Ok(addrs)) => {
                        let mut addrs = addrs.peekable();
                        addrs.peek().is_some() && addrs.all(|addr| is_forbidden_addr(addr.ip()))
                    }
                    _ => false,
                }
            }
            (None, None) => false,
        };
        if is_internal { internal } else { &self.guarded }
    }

    /// Fetches a document from a user-provided URL, at most `max_size` bytes.
    /// Upstream 5xx maps to `Connection`; upstream 4xx, transport and policy failures (DNS,
    /// timeout, refused address or redirect) map to `BadRequest`.
    pub(crate) async fn fetch_bounded(
        &self,
        url: Url,
        max_size: usize,
    ) -> Result<Vec<u8>, ErrorResponse> {
        let guarded = self.client_for(&url).await;
        let label = guarded.policy.label;
        guarded.policy.check_literal_host(&url)?;

        let too_many = || {
            warn!("Too many concurrent {label} lookups, rejecting {url}");
            ErrorResponse::new(
                ErrorResponseType::ServiceUnavailable(jiff::Timestamp::now().as_second() + 1),
                format!("too many concurrent {label} lookups"),
            )
        };
        let Ok(Ok(_permit)) =
            tokio::time::timeout(FETCH_ACQUIRE_TIMEOUT, self.semaphore.acquire()).await
        else {
            return Err(too_many());
        };

        let res = guarded
            .client
            .get(url)
            .header(ACCEPT, APPLICATION_JSON)
            .send()
            .await
            .map_err(|err| {
                warn!("Cannot fetch {label} document: {err:?}");
                ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("cannot fetch {label} document"),
                )
            })?;

        // the final URL after redirects, used for logging only
        let url = res.url().clone();
        // a redirect without a usable `Location` is returned as-is
        if res.status().is_redirection() {
            warn!(
                "{label} URL {url} answered with a redirect ({}) that was not followed",
                res.status()
            );
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("cannot fetch {label} document"),
            ));
        }
        let status = res.status();
        if !status.is_success() {
            warn!("Cannot fetch {label} document from {url}: status {status}");
            return Err(if status.is_client_error() {
                ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("{label} document not available"),
                )
            } else {
                ErrorResponse::new(
                    ErrorResponseType::Connection,
                    format!("cannot fetch {label} document"),
                )
            });
        }

        res.body_collect(url.as_str(), max_size, label).await
    }
}

impl GuardedClient {
    fn build(
        builder: reqwest::ClientBuilder,
        policy: AddrPolicy,
        dns_timeout: Duration,
    ) -> reqwest::Result<Self> {
        let label = policy.label;
        let client = builder
            .redirect(reqwest::redirect::Policy::custom(
                move |attempt| match policy.check_redirect(attempt.url(), attempt.previous().len())
                {
                    Ok(()) => attempt.follow(),
                    Err(reason) => {
                        warn!("Refusing {label} redirect to {}: {reason}", attempt.url());
                        attempt.error(reason)
                    }
                },
            ))
            .no_proxy()
            .referer(false)
            .dns_resolver(GuardedResolver {
                policy,
                timeout: dns_timeout,
            })
            .build()?;
        Ok(Self { client, policy })
    }
}

/// The address of an IP-literal host, `None` for a name or without a host.
fn host_literal(url: &Url) -> Option<IpAddr> {
    let host = url.host_str()?;
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .parse()
        .ok()
}

/// Fetches a document from a user-provided URL via the global [`GuardedFetcher`].
pub(crate) async fn fetch_bounded(url: Url, max_size: usize) -> Result<Vec<u8>, ErrorResponse> {
    EPHEMERAL_FETCHER.fetch_bounded(url, max_size).await
}

/// Bounded body reads of HTTP responses.
pub(crate) trait ReqwestResponseExt {
    /// Reads the body of the response, at most `max_bytes` bytes. `url` is used for logging only.
    /// `label` names the kind of document in logs and error messages.
    ///
    /// # Errors
    ///
    /// `BadRequest` if the body is larger than `max_bytes` or cannot be read.
    async fn body_collect(
        self,
        url: &str,
        max_bytes: usize,
        label: &str,
    ) -> Result<Vec<u8>, ErrorResponse>;
}

impl ReqwestResponseExt for reqwest::Response {
    async fn body_collect(
        mut self,
        url: &str,
        max_bytes: usize,
        label: &str,
    ) -> Result<Vec<u8>, ErrorResponse> {
        let too_large = || {
            warn!("{label} document from {url} exceeds {max_bytes} bytes");
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("{label} document exceeds {max_bytes} bytes"),
            )
        };
        if self
            .content_length()
            .is_some_and(|len| len > max_bytes as u64)
        {
            return Err(too_large());
        }

        // never trust a server-controlled `Content-Length` for more than a small pre-allocation
        let mut bytes = Vec::with_capacity(min(
            self.content_length().unwrap_or(4096) as usize,
            min(max_bytes, PREALLOC_LIMIT),
        ));
        while let Some(chunk) = self.chunk().await.map_err(|err| {
            warn!("Cannot read {label} document from {url}: {err:?}");
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("cannot read {label} document"),
            )
        })? {
            if bytes.len() + chunk.len() > max_bytes {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }

        Ok(bytes)
    }
}

/// The global [`GuardedFetcher`] for consent sources.
pub(crate) fn consent_fetcher() -> &'static GuardedFetcher {
    &CONSENT_FETCHER
}

/// Resolver that drops forbidden addresses unless the policy allows private ones. reqwest
/// connects to exactly these addresses, so there is no rebinding window between check and
/// connect. IP literals never reach the resolver; see [`AddrPolicy::check_literal_host`].
struct GuardedResolver {
    policy: AddrPolicy,
    timeout: Duration,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy;
        let timeout = self.timeout;
        let host = name.as_str().to_string();

        Box::pin(async move {
            let addrs = tokio::time::timeout(timeout, tokio::net::lookup_host((host.as_str(), 0)))
                .await
                .map_err(|_| format!("DNS lookup for {host} timed out"))??;

            let allowed = policy.filter_resolved(&host, addrs)?;
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// Forbidden IPv4 ranges: "this" network, private, CGNAT, loopback, link-local, IETF protocol
/// assignments, documentation, deprecated 6to4 relay anycast, benchmarking, multicast,
/// reserved (incl. broadcast).
const FORBIDDEN_V4: [&str; 15] = [
    "0.0.0.0/8",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.0.0.0/24",
    "192.0.2.0/24",
    "192.88.99.0/24",
    "192.168.0.0/16",
    "198.18.0.0/15",
    "198.51.100.0/24",
    "203.0.113.0/24",
    "224.0.0.0/4",
    "240.0.0.0/4",
];

/// Forbidden IPv6 ranges: unspecified, loopback, multicast, link-local, unique local,
/// site-local (deprecated), discard-only, Teredo, benchmarking, ORCHID, documentation and
/// local-use NAT64 (the IPv4 position is translator-chosen, so the whole prefix).
const FORBIDDEN_V6: [&str; 12] = [
    "::/128",
    "::1/128",
    "ff00::/8",
    "fe80::/10",
    "fc00::/7",
    "fec0::/10",
    "100::/64",
    "2001::/32",
    "2001:2::/48",
    "2001:10::/28",
    "2001:db8::/32",
    "64:ff9b:1::/48",
];

/// Prefixes embedding an IPv4 address in the last 32 bits: NAT64 and SIIT.
const EMBEDDED_V4_LOW: [&str; 2] = ["64:ff9b::/96", "::ffff:0:0:0/96"];
/// 6to4: the IPv4 address sits in bits 16..48.
const SIX_TO_FOUR: &str = "2002::/16";

struct ForbiddenRanges {
    v4: Vec<Ipv4Cidr>,
    v6: Vec<Ipv6Cidr>,
    embedded_v4_low: Vec<Ipv6Cidr>,
    six_to_four: Ipv6Cidr,
}

static FORBIDDEN: LazyLock<ForbiddenRanges> = LazyLock::new(|| {
    let v6 = |range: &str| Ipv6Cidr::from_str(range).expect("valid IPv6 CIDR");
    ForbiddenRanges {
        v4: FORBIDDEN_V4
            .iter()
            .map(|range| Ipv4Cidr::from_str(range).expect("valid IPv4 CIDR"))
            .collect(),
        v6: FORBIDDEN_V6.iter().map(|range| v6(range)).collect(),
        embedded_v4_low: EMBEDDED_V4_LOW.iter().map(|range| v6(range)).collect(),
        six_to_four: v6(SIX_TO_FOUR),
    }
});

/// `true` if the address must never be contacted when fetching user-provided URLs: see
/// [`FORBIDDEN_V4`] and [`FORBIDDEN_V6`]. An IPv4 address embedded in IPv6 (mapped
/// `::ffff:x`, compatible `::x`, SIIT `::ffff:0:x`, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`)
/// is checked as IPv4.
pub(crate) fn is_forbidden_addr(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => is_forbidden_v6(&v6),
    }
}

fn is_forbidden_v4(addr: Ipv4Addr) -> bool {
    FORBIDDEN.v4.iter().any(|cidr| cidr.contains(&addr))
}

fn is_forbidden_v6(addr: &Ipv6Addr) -> bool {
    if FORBIDDEN.v6.iter().any(|cidr| cidr.contains(addr)) {
        return true;
    }

    let seg = addr.segments();
    let embedded_v4 = if FORBIDDEN
        .embedded_v4_low
        .iter()
        .any(|cidr| cidr.contains(addr))
    {
        Some(Ipv4Addr::from(
            (u32::from(seg[6]) << 16) | u32::from(seg[7]),
        ))
    } else if FORBIDDEN.six_to_four.contains(addr) {
        Some(Ipv4Addr::from(
            (u32::from(seg[1]) << 16) | u32::from(seg[2]),
        ))
    } else {
        // IPv4-mapped (::ffff:a.b.c.d) and IPv4-compatible (::a.b.c.d)
        addr.to_ipv4()
    };
    embedded_v4.is_some_and(is_forbidden_v4)
}

impl AddrPolicy {
    /// Keeps only the addresses a lookup may connect to. Errors if none is left.
    fn filter_resolved(
        self,
        host: &str,
        addrs: impl Iterator<Item = SocketAddr>,
    ) -> Result<Vec<SocketAddr>, String> {
        let label = self.label;
        let mut rejected = false;
        let allowed = addrs
            .filter(|addr| {
                if !self.allow_private && is_forbidden_addr(addr.ip()) {
                    warn!("Refusing {label} lookup: {host} resolves to {addr}");
                    rejected = true;
                    false
                } else {
                    true
                }
            })
            .collect::<Vec<SocketAddr>>();

        if allowed.is_empty() {
            return Err(if rejected {
                format!("{host} resolves to non-public addresses only")
            } else {
                format!("{host} did not resolve to any address")
            });
        }
        Ok(allowed)
    }

    /// Decides whether a redirect is followed: only to https, at most [`MAX_REDIRECTS`] hops,
    /// and the IP-literal check applies to the target as well. IP literals never reach the
    /// resolver, so without it a redirect to e.g. `https://169.254.169.254/` would bypass the
    /// address filter. Names are still checked by the resolver.
    fn check_redirect(self, url: &Url, previous: usize) -> Result<(), &'static str> {
        // `previous` includes the initial URL, so the Nth redirect is checked with
        // `previous == N`
        if previous > MAX_REDIRECTS {
            return Err("too many redirects");
        }
        if url.scheme() != "https" {
            return Err("refusing to follow a redirect off https");
        }
        if self.check_literal_host(url).is_err() {
            return Err("refusing to follow a redirect to a non-public address");
        }
        Ok(())
    }

    /// Rejects IP-literal hosts pointing to a non-public address; names are checked by the
    /// resolver.
    fn check_literal_host(self, url: &Url) -> Result<(), ErrorResponse> {
        let label = self.label;
        let literal = match host_literal(url) {
            Some(addr) => addr,
            None if url.domain().is_some() => return Ok(()),
            None => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("{label} URL has no host"),
                ));
            }
        };

        if !self.allow_private && is_forbidden_addr(literal) {
            warn!("Refusing {label} lookup from {url}: non-public address");
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("{label} URL points to a non-public address"),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rauthy_config::{Vars, validate_max_document_bytes};
    use actix_web::ResponseError;
    use actix_web::http::StatusCode;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn policy(allow_private: bool) -> AddrPolicy {
        AddrPolicy {
            allow_private,
            label: LABEL_EPHEMERAL,
        }
    }

    #[test]
    fn test_forbidden_addrs() {
        for s in [
            "127.0.0.1",
            "127.1.2.3",
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "febf::1",
            "fc00::1",
            "fd12:3456::1",
            "fec0::1",
            "ff02::1",
            "100::1",
            "2001::1",
            "2001:2::1",
            "2001:10::1",
            "2001:1f::1",
            "2001:db8::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:7f00:1",
            "::10.0.0.1",
            "::ffff:0:7f00:1",
            "::ffff:0:a9fe:a9fe",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
            "64:ff9b:1::a9fe:a9fe",
            "64:ff9b:1:0a00:0:1:808:808",
            "64:ff9b:1::808:808",
            "2002:7f00:1::",
            "2002:a00:1::",
        ] {
            assert!(is_forbidden_addr(ip(s)), "{s} should be rejected");
        }
    }

    #[test]
    fn test_allowed_addrs() {
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.255.255",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "198.17.255.255",
            "198.20.0.1",
            "fe00::1",
            "fbff::1",
            "100:0:0:1::1",
            "101::1",
            "2001:1::1",
            "2001:2:1::1",
            "2001:3::1",
            "2001:20::1",
            "2001:db9::1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "::ffff:0:808:808",
            "64:ff9b::808:808",
            "2002:808:808::",
        ] {
            assert!(!is_forbidden_addr(ip(s)), "{s} should be allowed");
        }
    }

    #[test]
    fn test_config_defaults() {
        let vars = Vars::default();
        assert!(!vars.ephemeral_clients.danger_allow_private_addresses);
        assert_eq!(vars.ephemeral_clients.max_document_bytes, 65536);
    }

    #[test]
    fn test_validate_max_document_bytes() {
        assert!(validate_max_document_bytes(1023).is_err());
        assert!(validate_max_document_bytes(1024).is_ok());
        assert!(validate_max_document_bytes(65536).is_ok());
    }

    fn assert_err(
        res: Result<Vec<u8>, ErrorResponse>,
        expected: &ErrorResponseType,
    ) -> ErrorResponse {
        match res {
            Err(err) => {
                assert_eq!(&err.error, expected, "{err:?}");
                err
            }
            Ok(body) => panic!("expected {expected:?}, got {} bytes", body.len()),
        }
    }

    fn assert_bad_request(res: Result<Vec<u8>, ErrorResponse>) -> ErrorResponse {
        assert_err(res, &ErrorResponseType::BadRequest)
    }

    #[test]
    fn test_check_literal_host() {
        for s in [
            "http://127.0.0.1:1/x",
            "http://[::1]:1/x",
            "http://169.254.169.254/x",
            "http://10.0.0.1/x",
            "http://[64:ff9b::7f00:1]/x",
            "http://[64:ff9b:1::808:808]/x",
            "http://[::ffff:0:7f00:1]/x",
        ] {
            let url = Url::parse(s).unwrap();
            let err = policy(false).check_literal_host(&url).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{s}");
            policy(true)
                .check_literal_host(&url)
                .unwrap_or_else(|_| panic!("{s} with allow_private"));
        }
        for s in [
            "https://[2606:4700:4700::1111]/x",
            "https://1.1.1.1/x",
            "https://example.com/x",
        ] {
            let url = Url::parse(s).unwrap();
            policy(false)
                .check_literal_host(&url)
                .unwrap_or_else(|_| panic!("{s}"));
        }
    }

    #[test]
    fn test_filter_resolved() {
        let sock = |s: &str| SocketAddr::new(s.parse().unwrap(), 443);
        let public = [sock("93.184.216.34"), sock("2606:2800:220:1::1")];
        let private = [
            sock("127.0.0.1"),
            sock("10.0.0.1"),
            sock("169.254.169.254"),
            sock("::1"),
            sock("::ffff:10.0.0.1"),
            sock("fd00:ec2::254"),
        ];

        // a mixed answer keeps only the public addresses
        let mixed = private.iter().chain(public.iter()).copied();
        assert_eq!(
            policy(false)
                .filter_resolved("mixed.example", mixed)
                .unwrap(),
            public.to_vec()
        );

        // only non-public addresses
        let err = policy(false)
            .filter_resolved("private.example", private.iter().copied())
            .unwrap_err();
        assert!(err.contains("non-public addresses only"), "{err}");

        // nothing at all
        let err = policy(false)
            .filter_resolved("empty.example", std::iter::empty())
            .unwrap_err();
        assert!(err.contains("did not resolve"), "{err}");

        // `danger_allow_private_addresses` keeps everything
        let all = private.iter().chain(public.iter()).copied();
        assert_eq!(
            policy(true)
                .filter_resolved("mixed.example", all)
                .unwrap()
                .len(),
            private.len() + public.len()
        );
    }

    #[test]
    fn test_check_redirect() {
        let url = |s: &str| Url::parse(s).unwrap();

        // https to a public name or address is followed
        for s in [
            "https://example.com/client",
            "https://1.1.1.1/client",
            "https://[2606:4700:4700::1111]/client",
        ] {
            assert_eq!(policy(false).check_redirect(&url(s), 0), Ok(()), "{s}");
        }

        // off https is refused, also with allow_private
        for allow_private in [false, true] {
            assert!(
                policy(allow_private)
                    .check_redirect(&url("http://example.com/client"), 0)
                    .is_err()
            );
            assert!(
                policy(allow_private)
                    .check_redirect(&url("ftp://example.com/client"), 0)
                    .is_err()
            );
        }

        // private IP literals never reach the resolver, so the policy rejects them
        for s in [
            "https://127.0.0.1/client",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/client",
            "https://[::1]/client",
            "https://[::ffff:7f00:1]/client",
            "https://[64:ff9b::a9fe:a9fe]/client",
            "https://2130706433/client",
        ] {
            let err = policy(false).check_redirect(&url(s), 0).unwrap_err();
            assert!(err.contains("non-public"), "{s}: {err}");
            // allowed with `danger_allow_private_addresses`, same as the initial URL
            assert_eq!(policy(true).check_redirect(&url(s), 0), Ok(()), "{s}");
        }

        // hop limit
        let target = url("https://example.com/client");
        assert_eq!(policy(false).check_redirect(&target, MAX_REDIRECTS), Ok(()));
        assert_eq!(
            policy(false).check_redirect(&target, MAX_REDIRECTS + 1),
            Err("too many redirects")
        );
    }

    #[tokio::test]
    async fn test_fetch_bounded_redirect_without_location() {
        let mut routes = HashMap::new();
        routes.insert(
            "/no-location",
            response("302 Found", &[("Content-Length", "0")], b""),
        );
        let (port, hits_map) = spawn_server(routes).await;
        let url = Url::parse(&format!("http://127.0.0.1:{port}/no-location")).unwrap();

        // a 3xx reqwest cannot follow is returned as-is and must not count as a document
        let fetcher = test_fetcher(true);
        assert_bad_request(fetcher.fetch_bounded(url, 1024).await);
        assert_eq!(hits(&hits_map, "/no-location"), 1);
    }

    /// Plain http builder, no config file needed.
    fn test_builder(timeout: Duration) -> reqwest::ClientBuilder {
        reqwest::Client::builder().timeout(timeout)
    }

    fn test_fetcher(allow_private: bool) -> GuardedFetcher {
        GuardedFetcher::for_tests(allow_private, test_builder(Duration::from_secs(5))).unwrap()
    }

    type Hits = Arc<Mutex<HashMap<String, usize>>>;

    /// Route marker: the server reads the request and then never answers.
    const HANG: &[u8] = b"";

    /// Minimal HTTP/1.1 server: route -> raw response bytes. Returns port and hit counter.
    async fn spawn_server(routes: HashMap<&'static str, Vec<u8>>) -> (u16, Hits) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits: Hits = Arc::new(Mutex::new(HashMap::new()));
        let hits_srv = hits.clone();
        let routes = Arc::new(routes);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let hits_conn = hits_srv.clone();
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_string();
                    *hits_conn.lock().unwrap().entry(path.clone()).or_insert(0) += 1;

                    let res = routes.get(path.as_str()).cloned().unwrap_or_else(|| {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    });
                    if res == HANG {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    let _ = socket.write_all(&res).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        (port, hits)
    }

    fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        use std::fmt::Write;

        let mut res = format!("HTTP/1.1 {status}\r\n");
        for (k, v) in headers {
            let _ = write!(res, "{k}: {v}\r\n");
        }
        res.push_str("Connection: close\r\n\r\n");
        let mut bytes = res.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    fn with_len(status: &str, body: &[u8]) -> Vec<u8> {
        response(status, &[("Content-Length", &body.len().to_string())], body)
    }

    fn chunked(body: &[u8]) -> Vec<u8> {
        let mut encoded = Vec::new();
        for chunk in body.chunks(1000) {
            encoded.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            encoded.extend_from_slice(chunk);
            encoded.extend_from_slice(b"\r\n");
        }
        encoded.extend_from_slice(b"0\r\n\r\n");
        response("200 OK", &[("Transfer-Encoding", "chunked")], &encoded)
    }

    fn hits(hits: &Hits, path: &str) -> usize {
        hits.lock().unwrap().get(path).copied().unwrap_or(0)
    }

    fn total_hits(hits: &Hits) -> usize {
        hits.lock().unwrap().values().sum()
    }

    #[tokio::test]
    async fn test_fetch_bounded_rejects_literals_before_connect() {
        let mut routes = HashMap::new();
        routes.insert("/ok", with_len("200 OK", b"{}"));
        let (port, hits_map) = spawn_server(routes).await;

        let fetcher = test_fetcher(false);
        for host in [
            "127.0.0.1",
            "[::1]",
            "169.254.169.254",
            "10.0.0.1",
            // non-canonical IPv4 literals, normalized by the URL parser
            "2130706433",
            "0x7f000001",
            "0177.0.0.1",
            "127.1",
            // IPv4 embedded in IPv6
            "[::ffff:7f00:1]",
            "[0:0:0:0:0:ffff:169.254.169.254]",
            "[::ffff:0:7f00:1]",
            "[64:ff9b::7f00:1]",
            "[64:ff9b:1::808:808]",
        ] {
            let url = Url::parse(&format!("http://{host}:{port}/ok")).unwrap();
            assert!(
                fetcher.fetch_bounded(url, 1024).await.is_err(),
                "{host} should be rejected"
            );
        }
        assert_eq!(total_hits(&hits_map), 0);

        // the same literals pass with allow_private
        let fetcher = test_fetcher(true);
        let url = Url::parse(&format!("http://127.1:{port}/ok")).unwrap();
        fetcher.fetch_bounded(url, 1024).await.unwrap();
        assert_eq!(hits(&hits_map, "/ok"), 1);
    }

    #[tokio::test]
    async fn test_fetch_bounded_local_server() {
        let max = 4096usize;
        let exact = vec![b'a'; max];
        let large = vec![b'b'; max + 1];

        let mut routes = HashMap::new();
        routes.insert("/ok", with_len("200 OK", b"{\"hello\":\"world\"}"));
        routes.insert(
            "/redirect",
            response(
                "302 Found",
                &[("Location", "/target"), ("Content-Length", "0")],
                b"",
            ),
        );
        routes.insert("/target", with_len("200 OK", b"{}"));
        routes.insert("/large-len", with_len("200 OK", &large));
        routes.insert("/large-chunked", chunked(&large));
        routes.insert("/exact", with_len("200 OK", &exact));
        routes.insert("/not-found", with_len("404 Not Found", b"{}"));
        routes.insert(
            "/server-error",
            with_len("500 Internal Server Error", b"{}"),
        );
        // declares a huge body but sends 10 bytes: only the Content-Length pre-check can trip
        routes.insert(
            "/lying-len",
            response("200 OK", &[("Content-Length", "1000000")], b"0123456789"),
        );
        let (port, hits_map) = spawn_server(routes).await;

        let fetcher = test_fetcher(true);
        let url = |path: &str| Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();

        let body = fetcher.fetch_bounded(url("/ok"), max).await.unwrap();
        assert_eq!(body, b"{\"hello\":\"world\"}");

        // (b) a redirect off https is not followed
        assert_bad_request(fetcher.fetch_bounded(url("/redirect"), max).await);
        assert_eq!(hits(&hits_map, "/redirect"), 1);
        assert_eq!(hits(&hits_map, "/target"), 0);

        // (c) too large with Content-Length
        let err = assert_bad_request(fetcher.fetch_bounded(url("/large-len"), max).await);
        assert!(err.message.contains("exceeds"), "{err:?}");

        // (d) too large without Content-Length
        let err = assert_bad_request(fetcher.fetch_bounded(url("/large-chunked"), max).await);
        assert!(err.message.contains("exceeds"), "{err:?}");

        // (e) exactly max_size is accepted
        let body = fetcher.fetch_bounded(url("/exact"), max).await.unwrap();
        assert_eq!(body.len(), max);

        // (f) upstream 4xx -> BadRequest (400), upstream 5xx -> Connection (500)
        let err = assert_bad_request(fetcher.fetch_bounded(url("/not-found"), max).await);
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(err.message, "ephemeral client document not available");
        // the message names the kind of document
        let consent = GuardedFetcher::for_tests_labeled(
            true,
            test_builder(Duration::from_secs(5)),
            LABEL_CONSENT,
        )
        .unwrap();
        let err = assert_bad_request(consent.fetch_bounded(url("/not-found"), max).await);
        assert_eq!(err.message, "consent source document not available");
        let err = assert_err(
            fetcher.fetch_bounded(url("/server-error"), max).await,
            &ErrorResponseType::Connection,
        );
        assert_eq!(err.status_code(), StatusCode::INTERNAL_SERVER_ERROR);

        // (g) lying Content-Length
        let err = assert_bad_request(fetcher.fetch_bounded(url("/lying-len"), max).await);
        assert!(err.message.contains("exceeds"), "{err:?}");

        // (h) `localhost` resolves to loopback and is rejected by the resolver
        let fetcher = test_fetcher(false);
        let url = Url::parse(&format!("http://localhost:{port}/lh")).unwrap();
        assert_bad_request(fetcher.fetch_bounded(url, max).await);
        assert_eq!(hits(&hits_map, "/lh"), 0);
    }

    #[tokio::test]
    async fn test_fetch_bounded_ignores_proxy() {
        let mut origin_routes = HashMap::new();
        origin_routes.insert("/ok", with_len("200 OK", b"{}"));
        let (origin_port, origin_hits) = spawn_server(origin_routes).await;
        let (proxy_port, proxy_hits) = spawn_server(HashMap::new()).await;

        let builder = test_builder(Duration::from_secs(5))
            .proxy(reqwest::Proxy::all(format!("http://127.0.0.1:{proxy_port}")).unwrap());
        let fetcher = GuardedFetcher::for_tests(true, builder).unwrap();

        let url = Url::parse(&format!("http://127.0.0.1:{origin_port}/ok")).unwrap();
        fetcher.fetch_bounded(url, 1024).await.unwrap();
        assert_eq!(total_hits(&proxy_hits), 0);
        assert_eq!(hits(&origin_hits, "/ok"), 1);
    }

    /// Each fetcher has its own label and permits. The consent fetcher allows non-public
    /// addresses for a source on one, the ephemeral one only with
    /// `ephemeral_clients.danger_allow_private_addresses`.
    #[tokio::test]
    async fn test_fetchers_from_vars() {
        let mut routes = HashMap::new();
        routes.insert("/ok", with_len("200 OK", b"{}"));
        let (port, hits_map) = spawn_server(routes).await;
        let url = Url::parse(&format!("http://127.0.0.1:{port}/ok")).unwrap();
        let builder = || test_builder(Duration::from_secs(5));

        for ephemeral in [false, true] {
            let mut vars = Vars::default();
            vars.ephemeral_clients.danger_allow_private_addresses = ephemeral;

            let fetcher = GuardedFetcher::consent_with(builder, &vars).unwrap();
            assert!(!fetcher.guarded.policy.allow_private);
            assert!(fetcher.internal.as_ref().unwrap().policy.allow_private);
            assert_eq!(fetcher.guarded.policy.label, LABEL_CONSENT);
            assert_eq!(fetcher.semaphore.available_permits(), CONSENT_FETCH_PERMITS);
            assert!(
                fetcher.fetch_bounded(url.clone(), 1024).await.is_ok(),
                "consent fetcher, ephemeral allow_private: {ephemeral}"
            );

            let fetcher = GuardedFetcher::ephemeral_with(builder(), &vars).unwrap();
            assert_eq!(fetcher.guarded.policy.allow_private, ephemeral);
            assert!(fetcher.internal.is_none());
            assert_eq!(fetcher.guarded.policy.label, LABEL_EPHEMERAL);
            assert_eq!(fetcher.semaphore.available_permits(), FETCH_PERMITS);
            assert_eq!(
                fetcher.fetch_bounded(url.clone(), 1024).await.is_ok(),
                ephemeral,
                "ephemeral fetcher, allow_private: {ephemeral}"
            );
        }
        // both consent fetches and the allowed ephemeral one
        assert_eq!(hits(&hits_map, "/ok"), 3);
    }

    /// A consent source may itself be on a non-public address and redirect to another one, but a
    /// source on a public address must not redirect into the internal network.
    #[tokio::test]
    async fn test_consent_fetcher_redirect_from_public_source() {
        let mut routes = HashMap::new();
        routes.insert("/ok", with_len("200 OK", b"{}"));
        let (port, hits_map) = spawn_server(routes).await;
        let url = |s: &str| Url::parse(s).unwrap();
        let fetcher =
            GuardedFetcher::consent_with(|| test_builder(Duration::from_secs(5)), &Vars::default())
                .unwrap();

        // a source on a public address: a redirect to a non-public literal or name is refused
        for source in [
            "https://1.1.1.1/consent",
            "https://[2606:4700:4700::1111]/consent",
        ] {
            let policy = fetcher.client_for(&url(source)).await.policy;
            for target in [
                "https://127.0.0.1/consent",
                "https://10.0.0.1/consent",
                "https://169.254.169.254/latest/meta-data",
                "https://[::1]/consent",
            ] {
                assert!(
                    policy.check_redirect(&url(target), 1).is_err(),
                    "{source} -> {target}"
                );
            }
            let internal = [SocketAddr::new(ip("10.0.0.1"), 443)];
            assert!(
                policy
                    .filter_resolved("consent.internal", internal.into_iter())
                    .is_err(),
                "{source}"
            );
        }

        // a source on a non-public address is fetched, and may redirect to another one
        for host in ["127.0.0.1", "localhost"] {
            fetcher
                .fetch_bounded(url(&format!("http://{host}:{port}/ok")), 1024)
                .await
                .unwrap();
            let policy = fetcher
                .client_for(&url(&format!("https://{host}/consent")))
                .await
                .policy;
            assert_eq!(
                policy.check_redirect(&url("https://10.0.0.1/consent"), 1),
                Ok(()),
                "{host}"
            );
        }
        assert_eq!(hits(&hits_map, "/ok"), 2);
    }

    #[tokio::test]
    async fn test_fetch_bounded_concurrency_limit() {
        let mut routes = HashMap::new();
        routes.insert("/hang", HANG.to_vec());
        routes.insert("/ok", with_len("200 OK", b"{}"));
        let (port, hits_map) = spawn_server(routes).await;

        // must outlast FETCH_ACQUIRE_TIMEOUT so the permits stay held while the extra fetch waits
        let request_timeout = FETCH_ACQUIRE_TIMEOUT + Duration::from_secs(1);
        let fetcher =
            Arc::new(GuardedFetcher::for_tests(true, test_builder(request_timeout)).unwrap());
        let hang = Url::parse(&format!("http://127.0.0.1:{port}/hang")).unwrap();

        let mut tasks = Vec::new();
        for _ in 0..FETCH_PERMITS {
            let fetcher = fetcher.clone();
            let hang = hang.clone();
            tasks.push(tokio::spawn(async move {
                fetcher.fetch_bounded(hang, 1024).await
            }));
        }
        // wait until every permit is held
        while fetcher.semaphore.available_permits() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let url = Url::parse(&format!("http://127.0.0.1:{port}/ok")).unwrap();
        match fetcher.fetch_bounded(url.clone(), 1024).await {
            Err(err) => assert!(
                matches!(err.error, ErrorResponseType::ServiceUnavailable(_)),
                "{err:?}"
            ),
            Ok(_) => panic!("expected ServiceUnavailable"),
        }
        assert_eq!(hits(&hits_map, "/ok"), 0);

        // the hanging fetches end with a request timeout and free their permits
        for task in tasks {
            assert_bad_request(task.await.unwrap());
        }
        assert_eq!(hits(&hits_map, "/hang"), FETCH_PERMITS);
        fetcher.fetch_bounded(url, 1024).await.unwrap();
        assert_eq!(hits(&hits_map, "/ok"), 1);
    }

    /// Vars that allow plain HTTP and invalid certificates in every way.
    fn danger_vars() -> Vars {
        let mut vars = Vars::default();
        vars.http_client.danger_unencrypted = true;
        vars.http_client.danger_insecure = true;
        vars.dev.dev_mode = true;
        vars
    }

    #[test]
    fn test_tls_policy() {
        assert_eq!(TlsPolicy::from_vars(&Vars::default()), TlsPolicy::STRICT);

        let mut vars = Vars::default();
        vars.http_client.danger_unencrypted = true;
        assert_eq!(
            TlsPolicy::from_vars(&vars),
            TlsPolicy {
                https_only: false,
                insecure: false,
            }
        );

        let mut vars = Vars::default();
        vars.http_client.danger_insecure = true;
        assert_eq!(
            TlsPolicy::from_vars(&vars),
            TlsPolicy {
                https_only: true,
                insecure: true,
            }
        );

        let mut vars = Vars::default();
        vars.dev.dev_mode = true;
        let expected = if cfg!(debug_assertions) {
            TlsPolicy {
                https_only: false,
                insecure: true,
            }
        } else {
            TlsPolicy::STRICT
        };
        assert_eq!(TlsPolicy::from_vars(&vars), expected);
    }

    /// Serves one TLS handshake after the other with a fresh self-signed certificate and answers
    /// with a `200` echoing the request head, or a `302` to `/jwks` for paths under `/redirect`.
    /// Returns the port and the certificate as PEM.
    fn spawn_tls_server() -> (u16, String) {
        use rustls::crypto::aws_lc_rs::default_provider;
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

        let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key)
            .unwrap();
        let config = Arc::new(config);
        let pem = cert.cert.pem();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};

            for stream in listener.incoming().flatten() {
                let conn = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut buf) {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                if head.is_empty() {
                    continue;
                }
                let redirect = head.starts_with(b"GET /redirect");
                let res = if redirect {
                    b"HTTP/1.1 302 Found\r\nLocation: /jwks\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                } else {
                    let mut res = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        head.len()
                    )
                    .into_bytes();
                    res.extend_from_slice(&head);
                    res
                };
                let _ = tls.write_all(&res);
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });
        (port, pem)
    }

    #[test]
    fn test_tls_only_client_build_error_is_not_a_panic() {
        let mut vars = danger_vars();
        // valid PEM framing around bytes that are not a certificate
        vars.http_client.root_ca_bundle =
            Some("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".to_string());
        let err = build_tls_only_client(&vars).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
    }

    #[tokio::test]
    async fn test_tls_only_client_refuses_plain_http() {
        let (port, hits) = spawn_server(HashMap::from([(
            "/jwks",
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]))
        .await;
        let url = format!("http://127.0.0.1:{port}/jwks");

        // the same settings without `https_only` do reach the server
        let res = client_builder(
            &danger_vars(),
            TlsPolicy {
                https_only: false,
                insecure: false,
            },
        )
        .build()
        .unwrap()
        .get(&url)
        .send()
        .await
        .unwrap();
        assert!(res.status().is_success());
        assert_eq!(hits.lock().unwrap().len(), 1);

        let client = build_tls_only_client(&danger_vars()).unwrap();
        let err = client.get(&url).send().await.unwrap_err();
        assert!(err.is_builder(), "{err:?}");
        assert_eq!(hits.lock().unwrap().values().sum::<usize>(), 1);
    }

    #[tokio::test]
    async fn test_client_sends_no_referer() {
        let (port, pem) = spawn_tls_server();
        let mut vars = danger_vars();
        vars.http_client.root_ca_bundle = Some(pem);
        let client = client_builder(&vars, TlsPolicy::from_vars(&vars))
            .build()
            .unwrap();

        let res = client
            .get(format!("https://localhost:{port}/redirect?token=secret"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.url().path(), "/jwks");
        let head = res.text().await.unwrap().to_lowercase();
        assert!(head.starts_with("get /jwks"), "{head}");
        assert!(!head.contains("referer"), "{head}");
        assert!(!head.contains("secret"), "{head}");
    }

    #[tokio::test]
    async fn test_tls_only_client_rejects_untrusted_certificate() {
        let (port, pem) = spawn_tls_server();
        let url = format!("https://localhost:{port}/jwks");

        // the server works for a client that accepts any certificate
        let res = reqwest::Client::builder()
            .use_rustls_tls()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap()
            .get(&url)
            .send()
            .await
            .unwrap();
        assert!(res.status().is_success());

        let client = build_tls_only_client(&danger_vars()).unwrap();
        let err = client.get(&url).send().await.unwrap_err();
        assert!(err.is_connect(), "{err:?}");

        // the same server is trusted with its certificate as custom root CA
        let mut vars = danger_vars();
        vars.http_client.root_ca_bundle = Some(pem);
        let client = build_tls_only_client(&vars).unwrap();
        let res = client.get(&url).send().await.unwrap();
        assert!(res.status().is_success());
    }
}
