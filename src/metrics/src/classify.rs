use crate::registry::{HttpMethod, OriginClass};

/// Every tracked API route lives under this prefix, which is stripped once per lookup so the rule
/// tables stay short.
const API_PREFIX: &str = "/auth/v1/";

/// Tracked route prefixes with an optional method restriction, sorted ascending by prefix and
/// pairwise disjoint, so at most one rule can match a path and binary search finds it.
const ROUTE_RULES: &[(Option<HttpMethod>, &str)] = &[
    (None, "api_keys"),
    (None, "backup"),
    (None, "blacklist"),
    (None, "clients/"),
    (None, "clients_dyn"),
    (None, "email"),
    (None, "encryption/"),
    (None, "events"),
    (None, "groups"),
    (None, "kv"),
    (None, "oidc/"),
    (None, "pam/"),
    (Some(HttpMethod::Put), "password_policy"),
    (None, "pow"),
    (None, "providers"),
    (None, "roles"),
    (None, "scopes"),
    (None, "search"),
    (None, "sessions"),
    (None, "theme/"),
    (None, "users"),
];

/// Unique route-name suffixes that mark a POST route as hash capable. Ordered by expected hit
/// frequency, so the scan short-circuits on the common routes first.
const HASH_POST_NAMES: &[&str] = &["token", "authorize", "login", "register", "hash_times"];

/// Returns true when the route is tracked for route metrics. Only the tracked API surface is
/// recorded, static assets, frontend HTML pages, health probes, dev-only endpoints, static-data
/// endpoints, and any unmatched path are excluded, since suspicious scan traffic is covered by
/// its own counter.
#[must_use]
pub fn classify_route(method: HttpMethod, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(API_PREFIX) else {
        return false;
    };
    let idx = ROUTE_RULES.partition_point(|&(_, prefix)| prefix <= rest);
    if idx == 0 {
        return false;
    }
    let &(rule_method, prefix) = &ROUTE_RULES[idx - 1];
    rest.starts_with(prefix) && rule_method.is_none_or(|m| m == method)
}

/// Returns true when the endpoint can trigger a password hash, so its latency is recorded into the
/// dedicated hashing histogram instead of the normal one. The `{id}` segment is concrete at
/// runtime, so self-service password routes are detected by their trailing segment.
#[must_use]
pub fn is_hash_capable_path(method: HttpMethod, path: &str) -> bool {
    let Some(rest) = path.strip_prefix(API_PREFIX) else {
        return false;
    };
    match method {
        // Login submit and the password grant hash the submitted password, registration and admin
        // user creation set one, and the benchmark endpoint hashes on demand. The unique suffixes
        // identify the routes across the whole API surface, so no route prefix is needed.
        HttpMethod::Post => {
            HASH_POST_NAMES.iter().any(|name| rest.ends_with(name)) || rest == "users"
        }
        // Admin update, self update, and password reset all write a password below a concrete id.
        HttpMethod::Put => {
            let Some(rest) = rest.strip_prefix("users/") else {
                return false;
            };
            match rest.rsplit_once('/') {
                Some((stem, "self" | "reset")) => stem.parse::<i64>().is_ok(),
                _ => rest.parse::<i64>().is_ok(),
            }
        }
        _ => false,
    }
}

/// Classifies the declared origin relationship of a request. The `Sec-Fetch-Site` header is the
/// primary browser signal, and the `Origin` header compared against the own origin is the fallback
/// for clients that send no `Sec-Fetch-Site`. Requests without a usable signal are
/// [`OriginClass::None`].
#[must_use]
pub fn classify_origin(
    sec_fetch_site: Option<&str>,
    origin: Option<&str>,
    own_origin: &str,
) -> OriginClass {
    match sec_fetch_site {
        Some("same-origin") => return OriginClass::SameOrigin,
        Some("same-site") => return OriginClass::SameSite,
        Some("cross-site") => return OriginClass::CrossSite,
        _ => {}
    }
    if let Some(origin) = origin {
        return if origin == own_origin {
            OriginClass::SameOrigin
        } else {
            OriginClass::CrossSite
        };
    }
    OriginClass::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oidc_endpoints_are_tracked() {
        assert!(classify_route(HttpMethod::Post, "/auth/v1/oidc/token"));
        assert!(classify_route(HttpMethod::Post, "/auth/v1/clients_dyn"));
        assert!(classify_route(HttpMethod::Get, "/auth/v1/clients_dyn/abc"));
        assert!(classify_route(HttpMethod::Get, "/auth/v1/clients/abc"));
    }

    #[test]
    fn password_policy_is_put_only() {
        assert!(!classify_route(HttpMethod::Get, "/auth/v1/password_policy"));
        assert!(classify_route(HttpMethod::Put, "/auth/v1/password_policy"));
    }

    #[test]
    fn users_surface_is_tracked_whole() {
        for path in [
            "/auth/v1/users",
            "/auth/v1/users/register",
            "/auth/v1/users/42",
            "/auth/v1/users/42/self",
            "/auth/v1/users/42/devices",
            "/auth/v1/users/42/otp",
            "/auth/v1/users/42/webauthn/auth/start",
            "/auth/v1/users/42/attr/editable",
            "/auth/v1/users/otp_start",
            "/auth/v1/users/password_reset",
            "/auth/v1/users/picture_config",
        ] {
            assert!(
                classify_route(HttpMethod::Get, path),
                "path {path} should be tracked"
            );
        }
    }

    #[test]
    fn tracked_prefixes_cover_the_admin_surface() {
        for path in [
            "/auth/v1/api_keys",
            "/auth/v1/backup",
            "/auth/v1/blacklist",
            "/auth/v1/email",
            "/auth/v1/encryption/keys",
            "/auth/v1/events",
            "/auth/v1/groups",
            "/auth/v1/kv/ns",
            "/auth/v1/pam/hosts",
            "/auth/v1/pam/login",
            "/auth/v1/providers",
            "/auth/v1/pow",
            "/auth/v1/roles",
            "/auth/v1/scopes",
            "/auth/v1/search",
            "/auth/v1/sessions",
            "/auth/v1/theme/abc",
        ] {
            assert!(
                classify_route(HttpMethod::Get, path),
                "path {path} should be tracked"
            );
        }
    }

    #[test]
    fn untracked_routes_return_false() {
        // Health probes, metrics scrapes, instance metadata, dev-only endpoints, static-data
        // endpoints, frontend pages, and any unmatched path are excluded from route metrics.
        let paths = [
            "/auth/v1/health",
            "/auth/v1/ready",
            "/metrics",
            "/auth/v1/metrics",
            "/auth/v1/ping",
            "/auth/v1/version",
            "/auth/v1/keep_alive",
            "/auth/v1/instance_label",
            "/auth/v1/password_policy",
            "/.well-known/openid-configuration",
            "/auth/v1/.well-known/keys",
            "/auth/v1/fed_cm/",
            "/auth/v1/fedcm",
            "/fed_cm/",
            "/auth/v1/auth_check",
            "/auth/v1/auth_check_admin",
            "/dev/magic_link",
            "/xrpc/com.atproto.server.getSession",
            "/template/",
            "/auth/v1/account",
            "/auth/v1/tos",
            "/auth/v1/whoami",
            "/auth/v1/timezones",
            "/auth/v1/i18n",
            "/auth/v1/docs/openapi.json",
            "/auth/v1/login_time",
            "/auth/v1/update_language",
            "/admin",
            "/account",
            "/assets/app.js",
            "/auth/v1/unknown",
            "/some/random/scan",
        ];
        for path in paths {
            assert!(
                !classify_route(HttpMethod::Get, path),
                "path {path} should be untracked"
            );
        }
    }

    #[test]
    fn route_rules_are_sorted_and_disjoint() {
        for window in ROUTE_RULES.windows(2) {
            let (current, next) = (window[0].1, window[1].1);
            assert!(
                current < next,
                "route rules out of order: {current:?} before {next:?}"
            );
            assert!(
                !next.starts_with(current),
                "route prefixes overlap: {current:?} and {next:?}"
            );
        }
    }

    #[test]
    fn hash_capable_endpoints() {
        assert!(is_hash_capable_path(
            HttpMethod::Post,
            "/auth/v1/oidc/token"
        ));
        assert!(is_hash_capable_path(
            HttpMethod::Post,
            "/auth/v1/users/register"
        ));
        assert!(is_hash_capable_path(
            HttpMethod::Put,
            "/auth/v1/users/42/self"
        ));
        assert!(is_hash_capable_path(
            HttpMethod::Put,
            "/auth/v1/users/42/reset"
        ));
        assert!(is_hash_capable_path(HttpMethod::Put, "/auth/v1/users/42"));
        assert!(is_hash_capable_path(
            HttpMethod::Post,
            "/auth/v1/password_hash_times"
        ));
        assert!(!is_hash_capable_path(HttpMethod::Get, "/auth/v1/users/42"));
        assert!(!is_hash_capable_path(
            HttpMethod::Put,
            "/auth/v1/users/42/otp"
        ));
        assert!(!is_hash_capable_path(
            HttpMethod::Get,
            "/auth/v1/oidc/token"
        ));
        assert!(!is_hash_capable_path(
            HttpMethod::Post,
            "/auth/v1/pam/users"
        ));
        assert!(!is_hash_capable_path(
            HttpMethod::Post,
            "/auth/v1/pam/password"
        ));
        assert!(!is_hash_capable_path(
            HttpMethod::Put,
            "/auth/v1/pam/users/42"
        ));
        assert!(!is_hash_capable_path(
            HttpMethod::Put,
            "/auth/v1/users/42/self/preferred_username"
        ));
        assert!(is_hash_capable_path(HttpMethod::Post, "/auth/v1/pam/login"));
    }

    #[test]
    fn origin_class_prefers_sec_fetch_site() {
        assert_eq!(
            classify_origin(Some("same-origin"), None, "http://own"),
            OriginClass::SameOrigin
        );
        assert_eq!(
            classify_origin(Some("same-site"), None, "http://own"),
            OriginClass::SameSite
        );
        assert_eq!(
            classify_origin(Some("cross-site"), Some("http://own"), "http://own"),
            OriginClass::CrossSite
        );
    }

    #[test]
    fn origin_class_falls_back_to_origin_header() {
        assert_eq!(
            classify_origin(None, Some("http://own"), "http://own"),
            OriginClass::SameOrigin
        );
        assert_eq!(
            classify_origin(None, Some("http://evil"), "http://own"),
            OriginClass::CrossSite
        );
    }

    #[test]
    fn origin_class_none_without_usable_signal() {
        assert_eq!(classify_origin(None, None, "http://own"), OriginClass::None);
        assert_eq!(
            classify_origin(Some("none"), None, "http://own"),
            OriginClass::None
        );
    }
}
