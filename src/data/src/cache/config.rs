//! The cache backend config: which backend is used, and its settings.
//!
//! `rauthy_config` only reads `database.cache_backend` and hands it to [`parse_config`]. Each
//! backend owns its config: a type implementing [`BackendConfig`], next to the backend, which it
//! parses from its own `[cluster.<name>]` section in `parse_config(section)`. The backends are
//! registered in `backends!` in `cache/mod.rs`, which generates [`registry`](super::registry).
//!
//! Config, startup and shutdown run once, so they use `dyn` and boxed futures. The cache calls
//! themselves go through the `CacheClient` enum without either.

use super::{CacheClient, registry};
use crate::rauthy_config::Vars;
use futures_util::future::BoxFuture;
use rauthy_error::ErrorResponse;
use std::fmt::Debug;
use tracing::warn;

/// The backend used when `database.cache_backend` is not set.
const DEFAULT_BACKEND: &str = "hiqlite";

/// Parses a backend's `[cluster.<name>]` section (empty if not given). Panics on invalid values
/// or unknown keys, like the rest of the config.
pub(crate) type ParseFn = fn(toml::Table) -> Box<dyn BackendConfig>;

/// A backend from `backends!`. `parse` is `None` if this build does not include it: its name
/// is known anyway, so its config is warned about instead of rejected as unknown.
pub(crate) struct Registered {
    pub name: &'static str,
    pub parse: Option<ParseFn>,
}

/// A backend's config, parsed from its `[cluster.<name>]` section.
pub trait BackendConfig: Debug + Send + Sync {
    /// The `database.cache_backend` value.
    fn name(&self) -> &'static str;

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
    /// `cluster.data_dir`
    pub data_dir: &'a str,
}

/// The config before `database.cache_backend` is parsed: the default backend.
pub fn default_config() -> Box<dyn BackendConfig> {
    let parse = registry()
        .into_iter()
        .find(|b| b.name == DEFAULT_BACKEND)
        .and_then(|b| b.parse)
        .expect("the default backend is always built");
    parse(toml::Table::new())
}

/// Parses `database.cache_backend` (`name`, the default backend if `None`) and the backend's
/// `[cluster.<name>]` section from `root`. The sections of all registered backends are taken out
/// of `[cluster]`, so hiqlite only gets its own keys. Those of the other backends are ignored
/// with a warning.
pub(crate) fn parse_config(name: Option<&str>, root: &mut toml::Table) -> Box<dyn BackendConfig> {
    let name = name.unwrap_or(DEFAULT_BACKEND);
    let backends = registry();
    let Some(backend) = backends.iter().find(|b| b.name == name) else {
        let names = backends.iter().map(|b| b.name).collect::<Vec<_>>();
        panic!(
            "`database.cache_backend` must be one of: {}",
            names.join(", ")
        );
    };
    let Some(parse) = backend.parse else {
        panic!(
            "`database.cache_backend = {name}` requires Rauthy to be built with the `{name}` \
            feature"
        );
    };

    let mut section = toml::Table::new();
    if let Some(cluster) = root.get_mut("cluster").and_then(toml::Value::as_table_mut) {
        for b in &backends {
            let s = crate::rauthy_config::t_table(cluster, b.name);
            if b.name == name {
                section = s;
            } else if !s.is_empty() {
                warn!(
                    "`[cluster.{}]` is only used with `database.cache_backend = {}` - ignoring it",
                    b.name, b.name
                );
            }
        }
    }
    parse(section)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(name: &str, src: &str) -> (Box<dyn BackendConfig>, toml::Table) {
        let mut root: toml::Table = toml::from_str(src).unwrap();
        let config = parse_config(Some(name), &mut root);
        (config, root)
    }

    /// The panic message of `f`.
    fn panic_msg(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let err = std::panic::catch_unwind(f).expect_err("must panic");
        err.downcast_ref::<String>()
            .cloned()
            .or_else(|| err.downcast_ref::<&str>().map(ToString::to_string))
            .unwrap_or_default()
    }

    /// A `[cluster.<name>]` section for every registered backend except `selected`, taken from
    /// the registry, so a new backend needs no change here. The content does not matter: the
    /// sections of other backends are only removed.
    fn other_backend_sections(selected: &str) -> String {
        registry()
            .iter()
            .filter(|b| b.name != selected)
            .flat_map(|b| ["\n[cluster.", b.name, "]\nsome_key = 1\n"])
            .collect()
    }

    #[test]
    fn hiqlite_ignores_the_config_of_other_backends() {
        let src = format!(
            "[cluster]\nnode_id = 1\n{}",
            other_backend_sections("hiqlite")
        );
        let (config, root) = parse("hiqlite", &src);
        assert_eq!(config.name(), "hiqlite");
        assert!(config.needs_hiqlite());
        // only hiqlite's own keys are left for it
        let cluster = root["cluster"].as_table().unwrap();
        assert_eq!(cluster.keys().collect::<Vec<_>>(), ["node_id"]);
    }

    #[test]
    fn default_is_hiqlite() {
        let config = default_config();
        assert_eq!(config.name(), "hiqlite");
        assert!(config.needs_hiqlite());
    }

    #[test]
    fn unknown_backend_lists_all_registered() {
        let names = registry()
            .iter()
            .map(|b| b.name)
            .collect::<Vec<_>>()
            .join(", ");
        assert_eq!(
            panic_msg(|| {
                parse("memcached", "");
            }),
            format!("`database.cache_backend` must be one of: {names}")
        );
    }

    /// Every registered backend that this build does not include.
    #[test]
    fn backend_missing_from_the_build() {
        for name in registry()
            .iter()
            .filter(|b| b.parse.is_none())
            .map(|b| b.name)
        {
            let msg = panic_msg(|| {
                parse(name, "");
            });
            assert!(
                msg.contains(&format!("built with the `{name}` feature")),
                "{name}: {msg}"
            );
        }
    }
}
