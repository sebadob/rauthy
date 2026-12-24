use crate::registry::{
    BlacklistReason, CSRF_REJECTED, CumulativeHistogram, HttpMethod, IP_BLACKLISTED,
    LOGIN_COMPLETE, LOGIN_FAILED, LOGIN_SUCCESS, LoginMethod, ORIGIN_CLASS, OriginClass,
    PASSWORD_HASH_AWAIT_WARN, PASSWORD_HASH_DURATION, PASSWORD_HASH_QUEUE, PASSWORD_HASHED,
    PASSWORD_INVALID, PASSWORD_VERIFIED, POW_SERVED, POW_SOLVED, RATE_LIMITED, ROUTES,
    SUSPICIOUS_REQUESTS, StatusClass, TOKENS_ISSUED, TOKENS_REVOKED, TokenFlow,
};
use std::fmt::Write;
use std::sync::atomic::Ordering;

/// Static build info labels attached to the scrape output.
pub struct BuildInfo {
    pub version: String,
    pub instance_label: Option<String>,
}

/// DB-backed and runtime gauges collected at scrape time. `None` omits the series, which keeps the
/// output valid while a data source is temporarily unavailable.
#[derive(Default)]
pub struct Gauges {
    pub users: Option<i64>,
    pub clients: Option<i64>,
    pub groups: Option<i64>,
    pub roles: Option<i64>,
    pub scopes: Option<i64>,
    pub devices: Option<i64>,
    pub pam_hosts: Option<i64>,
    pub pam_groups: Option<i64>,
    pub pam_users: Option<i64>,
    pub failed_scim_tasks: Option<i64>,
    pub failed_backchannel_logouts: Option<i64>,
    pub blacklisted_ips: Option<i64>,
    pub active_sessions: Option<i64>,
    pub issued_tokens: Option<i64>,
    pub magic_links_expired_unused: Option<i64>,
    pub magic_links_used: Option<i64>,
    pub tls_cert_expiry_timestamp_seconds: Option<i64>,
    pub db_healthy: Option<i64>,
    pub cache_healthy: Option<i64>,
}

/// Renders the full Prometheus text exposition. Zero-valued counter series and empty histogram
/// families are suppressed to keep the output compact, while gauges render whenever present.
#[must_use]
pub fn render(gauges: &Gauges, info: &BuildInfo) -> String {
    let mut s = String::with_capacity(8192);
    write_requests_total(&mut s);
    write_responses_total(&mut s);
    write_origin_total(&mut s);
    write_global_histogram(
        &mut s,
        "request_latency_seconds",
        "Request latency in seconds.",
        &ROUTES.normal,
    );
    write_global_histogram(
        &mut s,
        "request_latency_hashing_seconds",
        "Request latency in seconds.",
        &ROUTES.hashing,
    );
    write_password_metrics(&mut s);
    write_security_counters(&mut s);
    write_gauges(&mut s, gauges);
    write_build_info(&mut s, info);
    s
}

fn write_requests_total(s: &mut String) {
    let any = HttpMethod::ALL
        .iter()
        .any(|m| ROUTES.requests[*m as usize].load(Ordering::Relaxed) > 0);
    if !any {
        return;
    }
    let _ = writeln!(s, "# HELP requests_total Requests per method.");
    let _ = writeln!(s, "# TYPE requests_total counter");
    for m in HttpMethod::ALL {
        let v = ROUTES.requests[m as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "requests_total{{method=\"{}\"}} {v}", m.as_str());
        }
    }
}

fn write_responses_total(s: &mut String) {
    let any = StatusClass::ALL
        .iter()
        .any(|c| ROUTES.responses[*c as usize].load(Ordering::Relaxed) > 0);
    if !any {
        return;
    }
    let _ = writeln!(s, "# HELP responses_total Responses per status class.");
    let _ = writeln!(s, "# TYPE responses_total counter");
    for c in StatusClass::ALL {
        let v = ROUTES.responses[c as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "responses_total{{status_class=\"{}\"}} {v}", c.as_str());
        }
    }
}

fn write_origin_total(s: &mut String) {
    let any = OriginClass::ALL
        .iter()
        .any(|c| ORIGIN_CLASS[*c as usize].load(Ordering::Relaxed) > 0);
    if !any {
        return;
    }
    let _ = writeln!(
        s,
        "# HELP requests_origin_total Requests per declared origin relationship."
    );
    let _ = writeln!(s, "# TYPE requests_origin_total counter");
    for c in OriginClass::ALL {
        let v = ORIGIN_CLASS[c as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "requests_origin_total{{origin=\"{}\"}} {v}", c.as_str());
        }
    }
}

/// `le` labels for one histogram: every edge converted from µs to seconds plus the final `+Inf`.
fn le_labels<const N: usize>(hist: &CumulativeHistogram<N>) -> Vec<String> {
    let mut labels: Vec<String> = hist
        .edges_us
        .iter()
        .map(|us| format!("{}", *us as f64 / 1_000_000.0))
        .collect();
    labels.push(String::from("+Inf"));
    labels
}

fn write_password_metrics(s: &mut String) {
    let hashed = PASSWORD_HASHED.load(Ordering::Relaxed);
    let verified = PASSWORD_VERIFIED.load(Ordering::Relaxed);
    if hashed > 0 || verified > 0 {
        let _ = writeln!(
            s,
            "# HELP password_hashed_total Successful password hashings."
        );
        let _ = writeln!(s, "# TYPE password_hashed_total counter");
        let _ = writeln!(s, "password_hashed_total {hashed}");
        let _ = writeln!(
            s,
            "# HELP password_verified_total Successful password verifications."
        );
        let _ = writeln!(s, "# TYPE password_verified_total counter");
        let _ = writeln!(s, "password_verified_total {verified}");
    }
    let invalid = PASSWORD_INVALID.load(Ordering::Relaxed);
    if invalid > 0 {
        let _ = writeln!(
            s,
            "# HELP password_invalid_total Invalid passwords after a hash comparison."
        );
        let _ = writeln!(s, "# TYPE password_invalid_total counter");
        let _ = writeln!(s, "password_invalid_total {invalid}");
    }
    let await_warn = PASSWORD_HASH_AWAIT_WARN.load(Ordering::Relaxed);
    if await_warn > 0 {
        let _ = writeln!(
            s,
            "# HELP password_hash_await_warn_total Password hash permit awaits over the warn threshold."
        );
        let _ = writeln!(s, "# TYPE password_hash_await_warn_total counter");
        let _ = writeln!(s, "password_hash_await_warn_total {await_warn}");
    }
    write_global_histogram(
        s,
        "password_hash_duration_seconds",
        "Password hashing duration in seconds.",
        &PASSWORD_HASH_DURATION,
    );
    write_global_histogram(
        s,
        "password_hash_queue_seconds",
        "Time spent waiting for a hash permit in seconds.",
        &PASSWORD_HASH_QUEUE,
    );
}

fn write_global_histogram<const N: usize>(
    s: &mut String,
    family: &str,
    help: &str,
    hist: &CumulativeHistogram<N>,
) {
    if hist.count.load(Ordering::Relaxed) == 0 {
        return;
    }
    let _ = writeln!(s, "# HELP {family} {help}");
    let _ = writeln!(s, "# TYPE {family} histogram");
    let labels = le_labels(hist);
    for (i, le) in labels.iter().enumerate() {
        let v = if i + 1 == labels.len() {
            hist.inf.load(Ordering::Relaxed)
        } else {
            hist.buckets[i].load(Ordering::Relaxed)
        };
        let _ = writeln!(s, "{family}_bucket{{le=\"{le}\"}} {v}");
    }
    let sum = hist.sum_us.load(Ordering::Relaxed) as f64 / 1_000_000.0;
    let _ = writeln!(s, "{family}_sum {sum:.6}");
    let _ = writeln!(s, "{family}_count {}", hist.count.load(Ordering::Relaxed));
}

fn write_security_counters(s: &mut String) {
    let login_failed = LOGIN_FAILED.load(Ordering::Relaxed);
    if login_failed > 0 {
        let _ = writeln!(
            s,
            "# HELP login_failed_total Failed password and LDAP logins."
        );
        let _ = writeln!(s, "# TYPE login_failed_total counter");
        let _ = writeln!(s, "login_failed_total {login_failed}");
    }

    let any_login_success = LoginMethod::ALL
        .iter()
        .any(|m| LOGIN_SUCCESS[*m as usize].load(Ordering::Relaxed) > 0);
    if any_login_success {
        let _ = writeln!(
            s,
            "# HELP login_success_total Successful logins per method."
        );
        let _ = writeln!(s, "# TYPE login_success_total counter");
        for m in LoginMethod::ALL {
            let v = LOGIN_SUCCESS[m as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "login_success_total{{method=\"{}\"}} {v}", m.as_str());
            }
        }
    }

    let any_login_complete = LoginMethod::ALL
        .iter()
        .any(|m| LOGIN_COMPLETE[*m as usize].load(Ordering::Relaxed) > 0);
    if any_login_complete {
        let _ = writeln!(
            s,
            "# HELP login_complete_total Completed logins per method."
        );
        let _ = writeln!(s, "# TYPE login_complete_total counter");
        for m in LoginMethod::ALL {
            let v = LOGIN_COMPLETE[m as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "login_complete_total{{method=\"{}\"}} {v}", m.as_str());
            }
        }
    }

    let any_tokens = TokenFlow::ALL
        .iter()
        .any(|f| TOKENS_ISSUED[*f as usize].load(Ordering::Relaxed) > 0);
    if any_tokens {
        let _ = writeln!(s, "# HELP tokens_issued_total Issued tokens per flow.");
        let _ = writeln!(s, "# TYPE tokens_issued_total counter");
        for f in TokenFlow::ALL {
            let v = TOKENS_ISSUED[f as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "tokens_issued_total{{flow=\"{}\"}} {v}", f.as_str());
            }
        }
    }

    let revoked = TOKENS_REVOKED.load(Ordering::Relaxed);
    if revoked > 0 {
        let _ = writeln!(s, "# HELP tokens_revoked_total Revoked tokens.");
        let _ = writeln!(s, "# TYPE tokens_revoked_total counter");
        let _ = writeln!(s, "tokens_revoked_total {revoked}");
    }

    let suspicious = SUSPICIOUS_REQUESTS.load(Ordering::Relaxed);
    if suspicious > 0 {
        let _ = writeln!(
            s,
            "# HELP suspicious_requests_total Requests caught by catch-all scan patterns."
        );
        let _ = writeln!(s, "# TYPE suspicious_requests_total counter");
        let _ = writeln!(s, "suspicious_requests_total {suspicious}");
    }

    let any_blacklist = BlacklistReason::ALL
        .iter()
        .any(|r| IP_BLACKLISTED[*r as usize].load(Ordering::Relaxed) > 0);
    if any_blacklist {
        let _ = writeln!(
            s,
            "# HELP ip_blacklisted_total Rejected requests per blacklist reason."
        );
        let _ = writeln!(s, "# TYPE ip_blacklisted_total counter");
        for r in BlacklistReason::ALL {
            let v = IP_BLACKLISTED[r as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "ip_blacklisted_total{{reason=\"{}\"}} {v}", r.as_str());
            }
        }
    }

    let rate_limited = RATE_LIMITED.load(Ordering::Relaxed);
    if rate_limited > 0 {
        let _ = writeln!(
            s,
            "# HELP rate_limited_total Requests rejected by the device authorization rate limit."
        );
        let _ = writeln!(s, "# TYPE rate_limited_total counter");
        let _ = writeln!(s, "rate_limited_total {rate_limited}");
    }

    let csrf = CSRF_REJECTED.load(Ordering::Relaxed);
    if csrf > 0 {
        let _ = writeln!(
            s,
            "# HELP csrf_rejected_total Requests rejected by CSRF protection."
        );
        let _ = writeln!(s, "# TYPE csrf_rejected_total counter");
        let _ = writeln!(s, "csrf_rejected_total {csrf}");
    }

    let pow_served = POW_SERVED.load(Ordering::Relaxed);
    let pow_solved = POW_SOLVED.load(Ordering::Relaxed);
    if pow_served > 0 || pow_solved > 0 {
        let _ = writeln!(
            s,
            "# HELP pow_served_total Proof-of-work challenges served."
        );
        let _ = writeln!(s, "# TYPE pow_served_total counter");
        let _ = writeln!(s, "pow_served_total {pow_served}");
        let _ = writeln!(
            s,
            "# HELP pow_solved_total Proof-of-work challenges solved."
        );
        let _ = writeln!(s, "# TYPE pow_solved_total counter");
        let _ = writeln!(s, "pow_solved_total {pow_solved}");
    }
}

fn write_gauges(s: &mut String, gauges: &Gauges) {
    write_gauge(s, "users", "Number of users.", gauges.users);
    write_gauge(s, "clients", "Number of clients.", gauges.clients);
    write_gauge(s, "groups", "Number of groups.", gauges.groups);
    write_gauge(s, "roles", "Number of roles.", gauges.roles);
    write_gauge(s, "scopes", "Number of scopes.", gauges.scopes);
    write_gauge(s, "devices", "Number of devices.", gauges.devices);
    write_gauge(s, "pam_hosts", "Number of PAM hosts.", gauges.pam_hosts);
    write_gauge(s, "pam_groups", "Number of PAM groups.", gauges.pam_groups);
    write_gauge(s, "pam_users", "Number of PAM users.", gauges.pam_users);
    write_gauge(
        s,
        "failed_scim_tasks",
        "Failed SCIM tasks awaiting retry.",
        gauges.failed_scim_tasks,
    );
    write_gauge(
        s,
        "failed_backchannel_logouts",
        "Failed backchannel logouts awaiting retry.",
        gauges.failed_backchannel_logouts,
    );
    write_gauge(
        s,
        "blacklisted_ips",
        "Currently blacklisted IP addresses.",
        gauges.blacklisted_ips,
    );
    write_gauge(
        s,
        "active_sessions",
        "Currently active sessions.",
        gauges.active_sessions,
    );
    write_gauge(
        s,
        "issued_tokens",
        "Currently valid issued tokens.",
        gauges.issued_tokens,
    );
    write_gauge(
        s,
        "magic_links_expired_unused",
        "Magic links expired and never used.",
        gauges.magic_links_expired_unused,
    );
    write_gauge(
        s,
        "magic_links_used",
        "Magic links consumed.",
        gauges.magic_links_used,
    );
    write_gauge(
        s,
        "tls_cert_expiry_timestamp_seconds",
        "TLS leaf certificate expiry as a Unix timestamp.",
        gauges.tls_cert_expiry_timestamp_seconds,
    );
    write_gauge(
        s,
        "db_healthy",
        "Database health as 1 for healthy and 0 for unhealthy.",
        gauges.db_healthy,
    );
    write_gauge(
        s,
        "cache_healthy",
        "Cache health as 1 for healthy and 0 for unhealthy.",
        gauges.cache_healthy,
    );
}

fn write_gauge(s: &mut String, name: &str, help: &str, value: Option<i64>) {
    if let Some(v) = value {
        let _ = writeln!(s, "# HELP {name} {help}");
        let _ = writeln!(s, "# TYPE {name} gauge");
        let _ = writeln!(s, "{name} {v}");
    }
}

fn write_build_info(s: &mut String, info: &BuildInfo) {
    let _ = writeln!(s, "# HELP build_info Static build information.");
    let _ = writeln!(s, "# TYPE build_info gauge");
    match &info.instance_label {
        Some(label) => {
            let _ = writeln!(
                s,
                "build_info{{version=\"{}\",instance_label=\"{}\"}} 1",
                info.version, label
            );
        }
        None => {
            let _ = writeln!(s, "build_info{{version=\"{}\"}} 1", info.version);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_info_renders_with_and_without_instance_label() {
        let with = BuildInfo {
            version: "1.2.3".to_string(),
            instance_label: Some("my-instance".to_string()),
        };
        let out = render(&Gauges::default(), &with);
        assert!(out.contains("build_info{version=\"1.2.3\",instance_label=\"my-instance\"} 1"));

        let without = BuildInfo {
            version: "1.2.3".to_string(),
            instance_label: None,
        };
        let out = render(&Gauges::default(), &without);
        assert!(out.contains("build_info{version=\"1.2.3\"} 1"));
    }

    #[test]
    fn gauges_render_only_when_present() {
        let mut gauges = Gauges::default();
        assert!(!render(&gauges, &empty_info()).contains("\nusers "));
        gauges.users = Some(42);
        assert!(render(&gauges, &empty_info()).contains("users 42"));
    }

    #[test]
    fn zero_counter_families_are_suppressed() {
        let out = render(&Gauges::default(), &empty_info());
        assert!(!out.contains("requests_total"));
        assert!(!out.contains("login_failed_total"));
    }

    #[test]
    fn le_labels_derive_from_edges_and_end_with_inf() {
        let hist = CumulativeHistogram::new([500, 1_000_000]);
        assert_eq!(le_labels(&hist), vec!["0.0005", "1", "+Inf"]);
    }

    fn empty_info() -> BuildInfo {
        BuildInfo {
            version: "0.0.0".to_string(),
            instance_label: None,
        }
    }
}
