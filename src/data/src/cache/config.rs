//! The cache backend config: which backend is used, and its settings.
//!
//! `rauthy_config` only reads `cache.backend` and hands it, with the `[cache]` table, to
//! [`parse_config`]. Each backend owns its config: a type implementing [`BackendConfig`], next to
//! the backend, which it parses from its own `[cache.<name>]` section in `parse_config(section)`.
//! The backends built are `BUILT` in `cache/mod.rs`; each defines its name as `NAME` itself.
//!
//! Config, startup and shutdown run once, so they use `dyn` and boxed futures. The cache calls
//! themselves go through the `CacheClient` enum without either.

use super::{BUILT, CacheClient};
use crate::rauthy_config::Vars;
use futures_util::future::BoxFuture;
use rauthy_error::ErrorResponse;
use std::fmt::Debug;
use tracing::warn;

/// The backend used when `cache.backend` is not set: hiqlite, if built. Without it,
/// `cache.backend` must be set.
#[cfg(feature = "cache_be_hiqlite")]
const DEFAULT_BACKEND: Option<&str> = Some(super::be::hiqlite::NAME);
#[cfg(not(feature = "cache_be_hiqlite"))]
const DEFAULT_BACKEND: Option<&str> = None;

/// Parses a backend's `[cache.<name>]` section (empty if not given). Panics on invalid values
/// or unknown keys, like the rest of the config.
pub(crate) type ParseFn = fn(toml::Table) -> Box<dyn BackendConfig>;

/// A backend's config, parsed from its `[cache.<name>]` section.
pub trait BackendConfig: Debug + Send + Sync {
    /// The `cache.backend` value.
    fn name(&self) -> &'static str;

    /// Whether several Rauthy nodes share this cache, without hiqlite (with hiqlite, it follows
    /// from its `nodes`). A node that is not part of an HA cluster is always the primary node.
    fn ha_cluster(&self) -> bool {
        true
    }

    /// Whether this node is the primary node of an HA cluster, without hiqlite (with hiqlite,
    /// it is node 1): the one node that runs the one-time work on startup. Only asked if
    /// [`ha_cluster`](Self::ha_cluster) is `true`, so a backend that can be HA decides it from its
    /// own config.
    fn primary_node(&self, _vars: &Vars) -> bool {
        false
    }

    /// Whether hiqlite must be started for it.
    fn needs_hiqlite(&self) -> bool {
        false
    }

    /// Checks that need other parts of the config.
    fn validate(&self, _vars: &Vars) {}

    /// Starts the backend.
    fn start<'a>(
        &'a self,
        ctx: &'a StartCtx<'a>,
    ) -> BoxFuture<'a, Result<CacheClient, ErrorResponse>>;
}

/// What the backends get at startup from outside their own config.
pub struct StartCtx<'a> {
    /// The data dir: `cluster.data_dir` with hiqlite, `cache.data_dir` without.
    pub data_dir: &'a str,
}

/// The parse function of the backend `name`, if built.
fn find(name: &str) -> Option<ParseFn> {
    BUILT
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, parse)| *parse)
}

/// The names of the backends built, for messages.
fn built_names() -> String {
    BUILT.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
}

/// The config before `cache.backend` is parsed: the default backend. In a build without it, a
/// placeholder that fails when used, like parsing the config without `cache.backend` would.
#[must_use]
pub fn default_config() -> Box<dyn BackendConfig> {
    match DEFAULT_BACKEND.and_then(find) {
        Some(parse) => parse(toml::Table::new()),
        None => Box::new(Unset),
    }
}

/// Parses `cache.backend` (`name`, the default backend if `None`) and the backend's
/// `[cache.<name>]` section from `cache`, the `[cache]` table. All tables in `[cache]` are
/// backend sections and are taken out of it; those of other backends, built or not, are ignored
/// with a warning.
pub(crate) fn parse_config(name: Option<&str>, cache: &mut toml::Table) -> Box<dyn BackendConfig> {
    let Some(name) = name.or(DEFAULT_BACKEND) else {
        panic!(
            "`cache.backend` must be set, this build has: {}",
            built_names()
        );
    };
    let Some(parse) = find(name) else {
        panic!(
            "`cache.backend = {name}` is not in this build, which has: {}. A backend is built \
            with the feature `cache_be_<name>`.",
            built_names()
        );
    };

    let sections = cache
        .iter()
        .filter(|(_, v)| v.is_table())
        .map(|(k, _)| k.clone())
        .collect::<Vec<_>>();
    let mut section = toml::Table::new();
    for key in sections {
        let s = crate::rauthy_config::t_table(cache, &key);
        if key == name {
            section = s;
        } else if !s.is_empty() {
            warn!("`[cache.{key}]` is only used with `cache.backend = {key}` - ignoring it");
        }
    }
    parse(section)
}

/// See [`default_config`].
#[derive(Debug)]
struct Unset;

impl BackendConfig for Unset {
    fn name(&self) -> &'static str {
        "unset"
    }

    fn start<'a>(
        &'a self,
        _ctx: &'a StartCtx<'a>,
    ) -> BoxFuture<'a, Result<CacheClient, ErrorResponse>> {
        panic!(
            "`cache.backend` must be set, this build has: {}",
            built_names()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, src: &str) -> (Box<dyn BackendConfig>, toml::Table) {
        let mut cache: toml::Table = toml::from_str(src).unwrap();
        let config = parse_config(Some(name), &mut cache);
        (config, cache)
    }

    /// The panic message of `f`.
    fn panic_msg(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let err = std::panic::catch_unwind(f).expect_err("must panic");
        err.downcast_ref::<String>()
            .cloned()
            .or_else(|| err.downcast_ref::<&str>().map(ToString::to_string))
            .unwrap_or_default()
    }

    /// A `[<name>]` section of `[cache]` for every backend built except `selected`, and one of a
    /// backend not built. The content does not matter: the sections of other backends are only
    /// removed.
    #[cfg(feature = "cache_be_hiqlite")]
    fn other_backend_sections(selected: &str) -> String {
        BUILT
            .iter()
            .map(|(n, _)| *n)
            .chain(["memcached"])
            .filter(|n| *n != selected)
            .flat_map(|n| ["\n[", n, "]\nsome_key = 1\n"])
            .collect()
    }

    #[cfg(feature = "cache_be_hiqlite")]
    #[test]
    fn hiqlite_ignores_the_config_of_other_backends() {
        let name = super::super::be::hiqlite::NAME;
        let src = format!("data_dir = 'x'\n{}", other_backend_sections(name));
        let (config, cache) = parse(name, &src);
        assert_eq!(config.name(), name);
        assert!(config.needs_hiqlite());
        // the backend sections are taken out of `[cache]`
        assert_eq!(cache.keys().collect::<Vec<_>>(), ["data_dir"]);
    }

    #[cfg(feature = "cache_be_hiqlite")]
    #[test]
    fn default_is_hiqlite() {
        let config = default_config();
        assert_eq!(config.name(), super::super::be::hiqlite::NAME);
        assert!(config.needs_hiqlite());
    }

    #[cfg(not(feature = "cache_be_hiqlite"))]
    #[test]
    fn backend_must_be_set_without_hiqlite() {
        let msg = panic_msg(|| {
            let mut cache = toml::Table::new();
            parse_config(None, &mut cache);
        });
        assert_eq!(
            msg,
            format!(
                "`cache.backend` must be set, this build has: {}",
                built_names()
            )
        );
    }

    #[test]
    fn backend_not_built_lists_those_built() {
        let msg = panic_msg(|| {
            parse("memcached", "");
        });
        assert!(
            msg.starts_with(&format!(
                "`cache.backend = memcached` is not in this build, which has: {}.",
                built_names()
            )),
            "{msg}"
        );
    }
}
