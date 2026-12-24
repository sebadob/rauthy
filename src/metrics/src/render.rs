use crate::registry::{
    AuthFlow, BlacklistReason, CSRF_REJECTED, CumulativeHistogram, HttpMethod, IP_BLACKLISTED,
    LOGIN_COMPLETE, LOGIN_FAILED, LOGIN_SUCCESS, LoginCounters, LoginMethod, ORIGIN_CLASS,
    OriginClass, PASSWORD_HASH_AWAIT_WARN, PASSWORD_HASH_DURATION, PASSWORD_HASHED,
    PASSWORD_INVALID, PASSWORD_VERIFIED, POW_SERVED, POW_SOLVE_DURATION, POW_SOLVED, RATE_LIMITED,
    ROUTES, SUSPICIOUS_REQUESTS, StatusClass, StatusCode, TOKENS_ISSUED, TOKENS_REVOKED, TokenFlow,
    client_metrics_label,
};
use std::fmt::Write;
use std::sync::atomic::Ordering;

/// Static build info labels attached to the scrape output.
pub struct BuildInfo<'a> {
    pub version: &'a str,
    pub instance_label: Option<&'a str>,
}

/// DB-backed and runtime gauges collected at scrape time. A failing data source fails the whole
/// scrape instead of silently omitting series. The failure gauges render one series per static
/// client, plus one summed placeholder series each for dynamic and ephemeral clients.
#[derive(Default)]
pub struct Gauges {
    pub users: i64,
    pub clients: i64,
    pub groups: i64,
    pub roles: i64,
    pub scopes: i64,
    pub devices: i64,
    pub pam_hosts: i64,
    pub pam_groups: i64,
    pub pam_users: i64,
    pub failed_scim_tasks: Vec<(String, i64)>,
    pub failed_backchannel_logouts: Vec<(String, i64)>,
    pub blacklisted_ips: i64,
    pub active_sessions: i64,
    pub magic_links_expired_unused: i64,
    pub magic_links_used: i64,
    /// `None` while TLS is off or the certificate is unreadable, which is absence rather than a
    /// failing data source.
    pub tls_cert_expiry_timestamp_seconds: Option<i64>,
    pub db_healthy: i64,
    pub cache_healthy: i64,
}

/// Renders the full Prometheus text exposition. Zero-valued counter series and empty histogram
/// families are suppressed to keep the output compact, while gauges render whenever present.
#[must_use]
pub fn render(gauges: &Gauges, info: &BuildInfo<'_>) -> String {
    let mut s = String::with_capacity(8192);
    write_reqs(&mut s);
    write_responses(&mut s);
    write_origin(&mut s);
    write_password_counters(&mut s);
    write_security_counters(&mut s);
    let _ = writeln!(s);
    write_gauges(&mut s, gauges);
    write_build_info(&mut s, info);
    let _ = writeln!(s);
    write_histograms(&mut s);
    s
}

fn write_reqs(s: &mut String) {
    let any = HttpMethod::ALL
        .iter()
        .any(|m| ROUTES.requests[*m as usize].load(Ordering::Relaxed) > 0);
    if !any {
        return;
    }
    for m in HttpMethod::ALL {
        let v = ROUTES.requests[m as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "requests{{method=\"{}\"}} {v}", m.as_str());
        }
    }
}

fn write_responses(s: &mut String) {
    for class in StatusClass::ALL {
        for c in StatusCode::ALL {
            let v = ROUTES.codes[c as usize].load(Ordering::Relaxed);
            if v > 0 && c.class() == class {
                let _ = writeln!(s, "responses{{code=\"{}\"}} {v}", c.as_str());
            }
        }
        let v = ROUTES.classes[class as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "responses{{class=\"{}\"}} {v}", class.as_str());
        }
    }
}

fn write_origin(s: &mut String) {
    let any = OriginClass::ALL
        .iter()
        .any(|c| ORIGIN_CLASS[*c as usize].load(Ordering::Relaxed) > 0);
    if !any {
        return;
    }
    for c in OriginClass::ALL {
        let v = ORIGIN_CLASS[c as usize].load(Ordering::Relaxed);
        if v > 0 {
            let _ = writeln!(s, "requests_origin{{origin=\"{}\"}} {v}", c.as_str());
        }
    }
}

/// `le` labels for one histogram in milliseconds: every edge converted from µs plus the final
/// `+Inf`.
fn le_labels_ms<const N: usize>(hist: &CumulativeHistogram<N>) -> Vec<String> {
    let mut labels: Vec<String> = hist
        .edges
        .iter()
        .map(|us| format!("{}", *us as f64 / 1_000.0))
        .collect();
    labels.push(String::from("+Inf"));
    labels
}

fn write_password_counters(s: &mut String) {
    let hashed = PASSWORD_HASHED.load(Ordering::Relaxed);
    let verified = PASSWORD_VERIFIED.load(Ordering::Relaxed);
    if hashed > 0 || verified > 0 {
        let _ = writeln!(s, "pwd_hashed {hashed}");
        let _ = writeln!(s, "pwd_verified {verified}");
    }
    let invalid = PASSWORD_INVALID.load(Ordering::Relaxed);
    if invalid > 0 {
        let _ = writeln!(s, "pwd_invalid {invalid}");
    }
    let await_warn = PASSWORD_HASH_AWAIT_WARN.load(Ordering::Relaxed);
    if await_warn > 0 {
        let _ = writeln!(s, "pwd_hash_await_warn {await_warn}");
    }
}

fn write_histograms(s: &mut String) {
    write_latency_ms(s, "req_latency_ms", &ROUTES.normal);
    write_latency_ms(s, "req_latency_hashing_ms", &ROUTES.hashing);
    write_global_histogram(s, "pwd_hash_dur_ms", &PASSWORD_HASH_DURATION);
    write_global_histogram(s, "pow_solve_dur_ms", &POW_SOLVE_DURATION);
}

/// Writes bucket lines and sum in milliseconds for a latency family collected in µs.
fn write_latency_ms<const N: usize>(s: &mut String, family: &str, hist: &CumulativeHistogram<N>) {
    if hist.count.load(Ordering::Relaxed) == 0 {
        return;
    }
    let labels = le_labels_ms(hist);
    for (i, le) in labels.iter().enumerate() {
        let v = if i + 1 == labels.len() {
            hist.inf.load(Ordering::Relaxed)
        } else {
            hist.buckets[i].load(Ordering::Relaxed)
        };
        let _ = writeln!(s, "{family}{{le=\"{le}\"}} {v}");
    }
    let sum = hist.sum.load(Ordering::Relaxed) as f64 / 1_000.0;
    let _ = writeln!(s, "{family}_sum {sum:.3}");
}

fn write_global_histogram<const N: usize>(
    s: &mut String,
    family: &str,
    hist: &CumulativeHistogram<N>,
) {
    if hist.count.load(Ordering::Relaxed) == 0 {
        return;
    }
    // Bucket labels and sum keep the histogram's native unit, which is milliseconds here.
    let mut labels: Vec<String> = hist.edges.iter().map(ToString::to_string).collect();
    labels.push(String::from("+Inf"));
    for (i, le) in labels.iter().enumerate() {
        let v = if i + 1 == labels.len() {
            hist.inf.load(Ordering::Relaxed)
        } else {
            hist.buckets[i].load(Ordering::Relaxed)
        };
        let _ = writeln!(s, "{family}{{le=\"{le}\"}} {v}");
    }
    let sum = hist.sum.load(Ordering::Relaxed);
    let _ = writeln!(s, "{family}_sum {sum}");
}

fn write_security_counters(s: &mut String) {
    let login_failed = LOGIN_FAILED.load(Ordering::Relaxed);
    if login_failed > 0 {
        let _ = writeln!(s, "login_failed {login_failed}");
    }

    write_login_counters(s, "login_success", &LOGIN_SUCCESS);
    write_login_counters(s, "login_complete", &LOGIN_COMPLETE);

    let any_tokens = TokenFlow::ALL
        .iter()
        .any(|f| TOKENS_ISSUED[*f as usize].load(Ordering::Relaxed) > 0);
    if any_tokens {
        for f in TokenFlow::ALL {
            let v = TOKENS_ISSUED[f as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "tokens_issued{{grant_type=\"{}\"}} {v}", f.as_str());
            }
        }
    }

    let revoked = TOKENS_REVOKED.load(Ordering::Relaxed);
    if revoked > 0 {
        let _ = writeln!(s, "tokens_revoked {revoked}");
    }

    let suspicious = SUSPICIOUS_REQUESTS.load(Ordering::Relaxed);
    if suspicious > 0 {
        let _ = writeln!(s, "suspicious_requests {suspicious}");
    }

    let any_blacklist = BlacklistReason::ALL
        .iter()
        .any(|r| IP_BLACKLISTED[*r as usize].load(Ordering::Relaxed) > 0);
    if any_blacklist {
        for r in BlacklistReason::ALL {
            let v = IP_BLACKLISTED[r as usize].load(Ordering::Relaxed);
            if v > 0 {
                let _ = writeln!(s, "ip_blacklisted{{reason=\"{}\"}} {v}", r.as_str());
            }
        }
    }

    let rate_limited = RATE_LIMITED.load(Ordering::Relaxed);
    if rate_limited > 0 {
        let _ = writeln!(s, "rate_limited {rate_limited}");
    }

    let csrf = CSRF_REJECTED.load(Ordering::Relaxed);
    if csrf > 0 {
        let _ = writeln!(s, "csrf_rejected {csrf}");
    }

    let pow_served = POW_SERVED.load(Ordering::Relaxed);
    let pow_solved = POW_SOLVED.load(Ordering::Relaxed);
    if pow_served > 0 || pow_solved > 0 {
        let _ = writeln!(s, "pow_served {pow_served}");
        let _ = writeln!(s, "pow_solved {pow_solved}");
    }
}

fn write_gauges(s: &mut String, gauges: &Gauges) {
    write_gauge(s, "users", gauges.users);
    write_gauge(s, "clients", gauges.clients);
    write_gauge(s, "groups", gauges.groups);
    write_gauge(s, "roles", gauges.roles);
    write_gauge(s, "scopes", gauges.scopes);
    write_gauge(s, "devices", gauges.devices);
    write_gauge(s, "pam_hosts", gauges.pam_hosts);
    write_gauge(s, "pam_groups", gauges.pam_groups);
    write_gauge(s, "pam_users", gauges.pam_users);
    write_client_gauge(s, "failed_scim_tasks", &gauges.failed_scim_tasks);
    write_client_gauge(
        s,
        "failed_backchannel_logouts",
        &gauges.failed_backchannel_logouts,
    );
    write_gauge(s, "blacklisted_ips", gauges.blacklisted_ips);
    write_gauge(s, "active_sessions", gauges.active_sessions);
    write_gauge(
        s,
        "magic_links_expired_unused",
        gauges.magic_links_expired_unused,
    );
    write_gauge(s, "magic_links_used", gauges.magic_links_used);
    if let Some(expiry) = gauges.tls_cert_expiry_timestamp_seconds {
        write_gauge(s, "tls_cert_expiry_timestamp_seconds", expiry);
    }
    write_gauge(s, "db_healthy", gauges.db_healthy);
    write_gauge(s, "cache_healthy", gauges.cache_healthy);
}

fn write_gauge(s: &mut String, name: &str, value: i64) {
    let _ = writeln!(s, "{name} {value}");
}

/// Writes one series per method for the authorization code flow, and one series per flow without
/// method for the others, because those flows only ever record a single method.
fn write_login_counters(s: &mut String, name: &str, counters: &LoginCounters) {
    for flow in AuthFlow::ALL {
        if flow == AuthFlow::AuthorizationCode {
            for method in LoginMethod::ALL {
                let idx = method as usize * AuthFlow::COUNT + flow as usize;
                let v = counters.cells[idx].load(Ordering::Relaxed);
                if v > 0 {
                    let _ = writeln!(
                        s,
                        "{name}{{method=\"{}\",grant_type=\"{}\"}} {v}",
                        method.as_str(),
                        flow.as_str()
                    );
                }
            }
        } else {
            let v: u64 = LoginMethod::ALL
                .iter()
                .map(|m| {
                    let idx = *m as usize * AuthFlow::COUNT + flow as usize;
                    counters.cells[idx].load(Ordering::Relaxed)
                })
                .sum();
            if v > 0 {
                let _ = writeln!(s, "{name}{{grant_type=\"{}\"}} {v}", flow.as_str());
            }
        }
    }
}

/// Writes one series per static client inside the loop, and collects the dynamic and ephemeral
/// counts into their placeholder series after it, so the rows iterate only once.
fn write_client_gauge(s: &mut String, name: &str, rows: &[(String, i64)]) {
    let mut dynamic_total = 0;
    let mut ephemeral_total = 0;
    for (client_id, count) in rows {
        match client_metrics_label(client_id) {
            "$dynamic" => dynamic_total += count,
            "$ephemeral" => ephemeral_total += count,
            client_id => {
                let _ = writeln!(s, "{name}{{client_id=\"{client_id}\"}} {count}");
            }
        }
    }
    if dynamic_total > 0 {
        let _ = writeln!(s, "{name}{{client_id=\"$dynamic\"}} {dynamic_total}");
    }
    if ephemeral_total > 0 {
        let _ = writeln!(s, "{name}{{client_id=\"$ephemeral\"}} {ephemeral_total}");
    }
}

fn write_build_info(s: &mut String, info: &BuildInfo<'_>) {
    match info.instance_label {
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
            version: "1.2.3",
            instance_label: Some("my-instance"),
        };
        let out = render(&Gauges::default(), &with);
        assert!(out.contains("build_info{version=\"1.2.3\",instance_label=\"my-instance\"} 1"));

        let without = BuildInfo {
            version: "1.2.3",
            instance_label: None,
        };
        let out = render(&Gauges::default(), &without);
        assert!(out.contains("build_info{version=\"1.2.3\"} 1"));
    }

    #[test]
    fn gauges_always_render_and_tls_only_when_present() {
        let out = render(&Gauges::default(), &empty_info());
        assert!(out.contains("\nusers 0"));
        assert!(!out.contains("tls_cert_expiry_timestamp_seconds"));

        let gauges = Gauges {
            users: 42,
            tls_cert_expiry_timestamp_seconds: Some(123),
            ..Gauges::default()
        };
        let out = render(&gauges, &empty_info());
        assert!(out.contains("users 42"));
        assert!(out.contains("tls_cert_expiry_timestamp_seconds 123"));
    }

    #[test]
    fn client_gauge_writes_static_rows_and_sums_placeholders() {
        let mut s = String::new();
        let rows = vec![
            ("static-client".to_owned(), 2),
            ("dyn$abc".to_owned(), 3),
            ("dyn$def".to_owned(), 4),
            ("https://example.com/cb".to_owned(), 5),
        ];
        write_client_gauge(&mut s, "failed_scim_tasks", &rows);
        assert!(s.contains("failed_scim_tasks{client_id=\"static-client\"} 2"));
        assert!(s.contains("failed_scim_tasks{client_id=\"$dynamic\"} 7"));
        assert!(s.contains("failed_scim_tasks{client_id=\"$ephemeral\"} 5"));
        assert!(!s.contains("dyn$"));
    }

    #[test]
    fn zero_counter_families_are_suppressed() {
        let out = render(&Gauges::default(), &empty_info());
        assert!(!out.contains("requests"));
        assert!(!out.contains("login_failed"));
    }

    #[test]
    fn le_labels_ms_derive_from_edges_and_end_with_inf() {
        let hist = CumulativeHistogram::new([500, 1_000_000]);
        assert_eq!(le_labels_ms(&hist), vec!["0.5", "1000", "+Inf"]);
    }

    fn empty_info() -> BuildInfo<'static> {
        BuildInfo {
            version: "0.0.0",
            instance_label: None,
        }
    }
}
