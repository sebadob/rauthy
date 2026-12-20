use regex::Regex;
use std::sync::{LazyLock, OnceLock};

pub static RE_ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9]+$").unwrap());
pub static RE_ALNUM_48: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9]{48}$").unwrap());
pub static RE_ALNUM_64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9]{64}$").unwrap());
pub static RE_API_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_/-]{2,24}$").unwrap());
pub static RE_APP_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9]{12}$").unwrap());
// The 10 characters Apple issues for a Team ID and for a Key ID
pub static RE_APPLE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9]{10}$").unwrap());
// An Apple Services ID is a reverse-domain identifier of letters, digits, `.` and `-`
pub static RE_APPLE_SERVICES_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9.\-]{1,128}$").unwrap());
// The `error` of an upstream authorization response, like `user_cancelled_authorize`
pub static RE_OAUTH_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z_]{1,64}$").unwrap());
pub static RE_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/]{2,32}$").unwrap());
pub static RE_ATTR_DESC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/\s]{0,128}$").unwrap());
pub static RE_BASE64: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9+/=]{4}$").unwrap());
pub static RE_BASE64_NO_PAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9+/=]+$").unwrap());
pub static RE_CODE_CHALLENGE_METHOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(plain|S256)$").unwrap());
pub static RE_CITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9À-ÿ-\p{Zs}]{0,48}$").unwrap());
pub static RE_CLIENT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%]{2,256}$").unwrap());
// Stricter pattern for manually managed (non-ephemeral) clients. Mirrors the admin UI's
// `PATTERN_CLIENT_ID_NEW`: alphanumeric plus `.`, `_`, `-`, so a client id can never be a URI.
// Ephemeral clients keep using `RE_CLIENT_ID`, which still allows full URI ids.
pub static RE_CLIENT_ID_STRICT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9._\-]{2,256}$").unwrap());
pub static RE_CLIENT_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{M}\p{N}\p{Zs}()._-]{2,128}$").unwrap());
pub static RE_CODE_CHALLENGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-._~]{43,128}$").unwrap());
pub static RE_CODE_VERIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-._~+/=]+$").unwrap());
pub static RE_CONTACT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9+.@/:-]{0,48}$").unwrap());
pub static RE_CSS_VALUE_LOOSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-,.#()%/\s]+$").unwrap());
pub static RE_DATE_STR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap());
pub static RE_LINUX_HOSTNAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9-.]*[a-zA-Z0-9]$").unwrap());
// slightly modified from the original: at least 2 characters and max 62 (we will apply a prefix)
pub static RE_LINUX_USERNAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_-]{1,61}$").unwrap());
pub static RE_ROLES_SCOPES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/,:*.]{2,64}$").unwrap());
pub static RE_GROUPS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/,:*\s]{2,64}$").unwrap());
pub static RE_KV_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-._~]{2,64}$").unwrap());
pub static RE_LOWERCASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-_/]{2,128}$").unwrap());
pub static RE_LOWERCASE_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-_/\p{Zs}]{2,128}$").unwrap());
pub static RE_MFA_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9]{48}$").unwrap());
pub static RE_ORIGIN: OnceLock<Regex> = OnceLock::new();
pub static RE_PHONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\+[0-9]{0,32}$").unwrap());
pub static RE_PREFERRED_USERNAME: OnceLock<Regex> = OnceLock::new();
pub static RE_SCOPE_SPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/:\p{Zs}*.]{0,512}$").unwrap());
// `RE_USER_NAME`'s characters plus everything that can appear in an email, an id, a username, a
// session id, or an IP
pub static RE_SEARCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{USER_NAME_CHARS},:/_&?=~#!$()*+@]+$")).unwrap());
pub static RE_STREET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9À-ÿ-.\p{Zs}]{0,48}$").unwrap());
pub static RE_URI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%@]+$").unwrap());
// An auth provider claim mapping path. A JSONPath needs `[`, `]`, `{`, `}`, `"`, space, `<`,
// `>`, `|` and `;`, none of which `RE_URI` allows, so a path has its own charset. It is never
// used as a URI, a redirect prefix, a header or a template — only by `rauthy_common::json_path`,
// which is the real validator: this regex only bounds charset and length so a megabyte-long path
// cannot be stored and evaluated on every federated login.
const JSON_PATH_CHARS: &str = r#"a-zA-Z0-9,.:/_\-&?=~#!$'()*+%@\[\]{}<>"|; "#;
pub static RE_JSON_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{JSON_PATH_CHARS}]{{1,256}}$")).unwrap());
// An auth provider claim mapping value. Needs `^` and `~` for the matcher sigils and
// whitespace, because a claim value is text to compare against, not a URI. The length bound
// covers `~regex:` values: a compiled `Regex` holds DFA memory.
pub static RE_CLAIM_VALUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9,.:/_\-&?=~#!$'()*+%@^ ]{1,128}$").unwrap());
// The local role / group name a claim mapping targets. Both name rules at once, so a role target
// and a group target share one field, minus the `,`: targets are written into the comma-separated
// `roles` / `groups` columns of a user. The type-specific rule and the target's existence are
// checked at config save.
pub static RE_ROLE_GROUP_TARGET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-_/:*.\s]{2,64}$").unwrap());
// A URI with a non-empty host part: optional scheme, then a host (optionally with a port), and
// only after that any `/` or `?` separator. Used for the client home URL (`client_uri`), the
// registration/password-reset URI check, and SCIM `base_uri`: unlike `RE_URI`, degenerate values
// such as `https://`, `/` or `javascript:alert(1)` cannot be stored, which would otherwise let
// arbitrary hosts pass the `redirect_uri` prefix validation (open redirect).
//
// `#` and `,` are rejected as well. For OAuth/OIDC redirect and post-logout redirect URIs (which
// additionally allow RFC 8252 §7.1 empty/absent-authority custom schemes), use
// `RE_CLIENT_REDIRECT_URI`.
pub static RE_CLIENT_URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:[a-zA-Z][a-zA-Z0-9+.\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\-&?=~!$'()*+%@]*)?$",
    )
    .unwrap()
});
// Like `RE_CLIENT_URI`, plus an RFC 8252 §7.1 reverse-DNS private-use custom-scheme branch with an
// empty authority (`scheme:///path`) or no authority (`scheme:/path`). Used only for redirect URIs
// and post-logout redirect URIs so `client_uri` / SCIM `base_uri` still require a host.
//
// In the custom-scheme branch, the first character after `:///` or `:/` excludes `/` so bare
// `scheme://`, `scheme://@evil`, and `scheme:////foo` are rejected. `#` and `,` are rejected as
// well: fragments are forbidden (RFC 6749 §3.1.2) and redirect URIs are stored comma-joined.
pub static RE_CLIENT_REDIRECT_URI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:[a-zA-Z][a-zA-Z0-9+.\-]*://)?[a-zA-Z0-9](?:[a-zA-Z0-9._\-]{0,253}[a-zA-Z0-9])?(?::[0-9]{1,5})?(?:[/?][a-zA-Z0-9.:/_\-&?=~!$'()*+%@]*)?|[a-zA-Z][a-zA-Z0-9+\-]*(?:\.[a-zA-Z0-9][a-zA-Z0-9+\-]*)+:(?:///|/)(?:[a-zA-Z0-9.:_\-&?=~!$'()*+%@][a-zA-Z0-9.:/_\-&?=~!$'()*+%@]*)?)$",
    )
    .unwrap()
});
// Like `RE_URI` but WITHOUT `#`, so a value cannot contain a fragment. Used for RFC 8707
// `resource` indicators, which MUST be an absolute URI without a fragment (RFC 8707 §2).
const RESOURCE_CHARS: &str = r"a-zA-Z0-9,.:/_\-&?=~!$'()*+%@";
pub static RE_RESOURCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{RESOURCE_CHARS}]+$")).unwrap());
// `RE_RESOURCE`, but also empty and at most 1024 characters (ASCII only, so 1024 bytes), for a
// filter where an empty value selects the entries without a resource.
pub static RE_RESOURCE_OR_EMPTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{RESOURCE_CHARS}]{{0,1024}}$")).unwrap());
// the characters a `given_name` / `family_name` may contain - the `-` is escaped so this can be
// embedded into any character class without creating a range
const USER_NAME_CHARS: &str = r"\p{L}\p{M}\p{N}\p{Zs}'.\-";
pub static RE_USER_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^[{USER_NAME_CHARS}]{{1,32}}$")).unwrap());
pub static RE_TOKEN_68: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9-._~+/]+=*$").unwrap());
pub static RE_TOKEN_ENDPOINT_AUTH_METHOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(client_secret_post|client_secret_basic|none)$").unwrap());

// The leading `@` of the handle form is optional. It is accepted for convenience (users often
// type handles like `@alice.bsky.social`) and stripped again before being passed to the atproto
// resolver, whose handle parser only accepts the bare domain form.
pub static RE_ATPROTO_HANDLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:did:[a-z]+:[a-zA-Z0-9._:%-]*[a-zA-Z0-9._-]|@?(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)$").unwrap()
});

// The handle-only domain syntax behind `RE_ATPROTO_HANDLE`, without the optional `@` and the DID
// alternative. The atproto resolver validates the bare form with it after the `@` was stripped.
pub static RE_ATPROTO_HANDLE_DOMAIN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?$").unwrap()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_re_client_name() {
        assert!(RE_CLIENT_NAME.is_match("My Client 123"));
        assert!(RE_CLIENT_NAME.is_match("()_-"));
        assert!(RE_CLIENT_NAME.is_match("クライアント"));

        assert!(!RE_CLIENT_NAME.is_match("\r"));
        assert!(!RE_CLIENT_NAME.is_match("\n"));
        assert!(!RE_CLIENT_NAME.is_match("<script>"));
        assert!(!RE_CLIENT_NAME.is_match("😉"));
    }

    #[test]
    fn test_re_user_name() {
        assert!(RE_USER_NAME.is_match("My Name 123"));
        assert!(RE_USER_NAME.is_match("äöü"));
        assert!(RE_USER_NAME.is_match("user-name"));
        assert!(RE_USER_NAME.is_match("クライアント"));
        assert!(RE_USER_NAME.is_match("Виктория Ефанова Дарья Перминова"));

        assert!(!RE_USER_NAME.is_match("\r"));
        assert!(!RE_USER_NAME.is_match("\n"));
        assert!(!RE_USER_NAME.is_match("<script>"));
        assert!(!RE_USER_NAME.is_match("😉"));
    }

    #[test]
    fn test_re_search() {
        assert!(RE_SEARCH.is_match("admin@localhost"));
        assert!(RE_SEARCH.is_match("user+tag@gmail.com"));
        // everything a `given_name` / `family_name` can be made of
        assert!(RE_SEARCH.is_match("André Gödel"));
        assert!(RE_SEARCH.is_match("My Name 123"));
        assert!(RE_SEARCH.is_match("クライアント"));
        assert!(RE_SEARCH.is_match("Виктория Ефанова"));

        assert!(RE_SEARCH.is_match("127.0.0.1"));
        assert!(RE_SEARCH.is_match("localhost:8081/callback"));

        // no LIKE wildcards, no markup, no multi-line
        assert!(!RE_SEARCH.is_match(""));
        assert!(!RE_SEARCH.is_match("%"));
        assert!(!RE_SEARCH.is_match("a%b"));
        assert!(!RE_SEARCH.is_match("<script>"));
        assert!(!RE_SEARCH.is_match("😉"));
        assert!(!RE_SEARCH.is_match("a\nb"));
    }

    #[test]
    fn test_re_client_uri() {
        assert!(RE_CLIENT_URI.is_match("https://app.example.com"));
        assert!(RE_CLIENT_URI.is_match("https://app.example.com/"));
        assert!(RE_CLIENT_URI.is_match("https://app.example.com/cb?x=1&y=2"));
        assert!(RE_CLIENT_URI.is_match("HTTPS://APP.EXAMPLE.COM/x"));
        assert!(RE_CLIENT_URI.is_match("app.example.com"));
        assert!(RE_CLIENT_URI.is_match("localhost:8081/callback"));
        assert!(RE_CLIENT_URI.is_match("127.0.0.1:8081"));
        // Deep-link / custom-scheme URIs with a host (e.g. Tauri desktop apps) must be accepted as
        // `client_uri`, while empty/absent-authority RFC 8252 schemes stay rejected here.
        assert!(RE_CLIENT_URI.is_match("tauri://my.app"));
        assert!(RE_CLIENT_URI.is_match("oc://android.opencloud.eu"));
        assert!(!RE_CLIENT_URI.is_match("app.immich:///oauth-callback"));
        assert!(!RE_CLIENT_URI.is_match("com.example.app:/oauth2redirect"));
        assert!(!RE_CLIENT_URI.is_match("com.example.app:/home"));

        // Degenerate values that would let arbitrary hosts pass the `redirect_uri` prefix
        // validation (open redirect), or that could be executed as a URL scheme (XSS).
        assert!(!RE_CLIENT_URI.is_match("https://"));
        assert!(!RE_CLIENT_URI.is_match("http://"));
        assert!(!RE_CLIENT_URI.is_match("/"));
        assert!(!RE_CLIENT_URI.is_match("//"));
        assert!(!RE_CLIENT_URI.is_match("?x=1"));
        assert!(!RE_CLIENT_URI.is_match("#f"));
        assert!(!RE_CLIENT_URI.is_match("javascript:alert(1)"));
        assert!(!RE_CLIENT_URI.is_match("javascript:alert(1)/"));
        assert!(!RE_CLIENT_URI.is_match("mailto:x@y"));

        // A fragment is not allowed (RFC 6749 §3.1.2), and a comma would split a URI in two,
        // since (post-logout) redirect URIs are stored comma-joined.
        assert!(!RE_CLIENT_URI.is_match("https://app.example.com/cb?x=1#f"));
        assert!(!RE_CLIENT_URI.is_match("https://app.example.com#f"));
        assert!(!RE_CLIENT_URI.is_match("https://app.example.com/#/cb"));
        assert!(!RE_CLIENT_URI.is_match("https://app.example.com/cb?x=,https://evil.example"));
        assert!(!RE_CLIENT_URI.is_match("https://app.example.com/a,b"));
    }

    #[test]
    fn test_re_client_redirect_uri() {
        let valid = [
            "https://app.example.com",
            "https://app.example.com/cb?x=1&y=2",
            "http://127.0.0.1/*",
            "tauri://my.app",
            "oc://android.opencloud.eu",
            "app.immich:///oauth-callback",
            "app.immich:///",
            "app.immich:///a/b?foo=bar",
            "app.immich:///*",
            "app.immich:///?foo=bar",
            "com.example.app:/oauth2redirect",
            "com.example.app:/oauth2redirect/example-provider",
            "com.example.app:/",
            "com.example.app:/?foo=bar",
            "com.googleusercontent.apps.123456-abc:/oauth2redirect",
            "APP.IMMICH:///oauth-callback",
        ];
        assert!(
            valid.iter().all(|uri| RE_CLIENT_REDIRECT_URI.is_match(uri)),
            "failed valid URI: {:?}",
            valid
                .iter()
                .find(|uri| !RE_CLIENT_REDIRECT_URI.is_match(uri))
        );

        let invalid = [
            "https://",
            "http://",
            "https:///foo",
            "http:///foo",
            "https:/foo",
            "http:/foo",
            "ws:///foo",
            "wss:///foo",
            "ftp:///foo",
            "/",
            "//",
            "?x=1",
            "#f",
            "javascript:alert(1)",
            "javascript:alert(1)/",
            "javascript:///alert(1)",
            "data:text/html,hi",
            "data:///foo",
            "file:///etc/passwd",
            "vbscript:msgbox(1)",
            "blob:https://example.com/uuid",
            "about:blank",
            "mailto:x@y",
            // Single-label schemes without a host, malformed reverse-DNS schemes, and degenerate
            // custom-scheme authorities/paths.
            "myapp:///cb",
            "myapp:/cb",
            "tauri:///cb",
            ".app.immich:///cb",
            "app.immich.:///cb",
            "app..immich:///cb",
            "1.immich:///cb",
            "app.-immich:///cb",
            "app.immich://",
            "app.immich://@evil",
            "app.immich://user@/cb",
            "app.immich://:8080/cb",
            "app.immich:////foo",
            "com.example.app:oauth2redirect",
            // Fragments and commas
            "https://app.example.com/cb?x=1#f",
            "https://app.example.com/cb?x=,https://evil.example",
            "app.immich:///oauth-callback#frag",
            "app.immich:///oauth-callback,evil",
            "com.example.app:/oauth2redirect#frag",
            "com.example.app:/oauth2redirect,evil",
        ];
        assert!(
            invalid
                .iter()
                .all(|uri| !RE_CLIENT_REDIRECT_URI.is_match(uri)),
            "unexpectedly matched invalid URI: {:?}",
            invalid
                .iter()
                .find(|uri| RE_CLIENT_REDIRECT_URI.is_match(uri))
        );
    }

    #[test]
    fn test_re_atproto_handle() {
        assert!(RE_ATPROTO_HANDLE.is_match("example.com"));
        assert!(RE_ATPROTO_HANDLE.is_match("@example.com"));
        assert!(RE_ATPROTO_HANDLE.is_match("did:plc:abc123"));
        assert!(RE_ATPROTO_HANDLE.is_match("did:web:example.com"));

        assert!(!RE_ATPROTO_HANDLE.is_match("alice@example.com"));
        assert!(!RE_ATPROTO_HANDLE.is_match("@@example.com"));
        assert!(!RE_ATPROTO_HANDLE.is_match("@did:plc:abc123"));
        assert!(!RE_ATPROTO_HANDLE.is_match("example..com"));
        assert!(!RE_ATPROTO_HANDLE.is_match("@example."));
    }
    #[test]
    fn test_claim_mapping_paths_and_values() {
        // Bracket-based paths must be storable.
        for path in [
            "$.groups",
            "$.groups.*",
            "$.groups[*]",
            "$.groups[0]",
            "$..['tgchat:admin']",
            "$['x-groups'][*]",
            "$.groups[-1]",
        ] {
            assert!(RE_JSON_PATH.is_match(path), "path: {path}");
        }
        // Only charset and length are bounded here: a filter expression such as
        // `$.groups[?match(@, "x")]` passes this regex and is rejected by `json_path` at config
        // save, which is the real path validator.
        for bad in [
            "",
            &"x".repeat(257),
            "$.groups\n",
            "$.groups\t",
            "$.groups\u{0}",
        ] {
            assert!(!RE_JSON_PATH.is_match(bad), "path: {bad}");
        }

        // Each matcher sigil must be storable.
        for value in [
            "engineering",
            "^tgchat:",
            "^^literal",
            "~tgchat:.*",
            "mfa code",
            "42",
        ] {
            assert!(RE_CLAIM_VALUE.is_match(value), "value: {value}");
        }
        for bad in ["", "a\nb", &"x".repeat(129), "$.groups[*]"] {
            assert!(!RE_CLAIM_VALUE.is_match(bad), "value: {bad}");
        }

        // `tgchat:admin` from the issue is a valid name for a role and for a group.
        assert!(RE_ROLE_GROUP_TARGET.is_match("tgchat:admin"));
        assert!(RE_ROLE_GROUP_TARGET.is_match("My Group 1"));
        for bad in ["x", &"x".repeat(65), "a;b", "a,b"] {
            assert!(!RE_ROLE_GROUP_TARGET.is_match(bad), "target: {bad}");
        }
    }
}
