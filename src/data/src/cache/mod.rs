//! The cache and cluster abstraction.
//!
//! Callers only use [`CacheClient`], via `DB::cache()`. All of its methods are inherent, so no
//! trait has to be imported:
//!
//! - the typed API (`get`, `put`, `get_remove`), which encodes values with bincode in its
//!   `legacy()` config, the same encoding hiqlite uses for its own typed API, so both stay
//!   compatible with existing data,
//! - the bytes and counter API with generic keys,
//! - everything else forwarded to the backend selected at startup, with a `match`.
//!
//! Backends implement two traits, the contract `CacheClient` dispatches to:
//!
//! - [`KVCache`]: key / value storage and counters, per [`Cache`], with raw byte values and
//!   concrete key types.
//! - [`ClusterBus`]: the event bus and leadership. Payloads are generic, like with hiqlite, and
//!   each backend keeps its own wire format for them.
//!
//! The generic methods are `get_snapshot`, `notify` and `listen`.
//!
//! [`CacheBackend`] combines both. Both traits are declared through `cache_trait!`, which also
//! generates the forwarding methods on `CacheClient` from the same method list.
//!
//! The traits return `impl Future + Send` instead of boxed futures, so a call allocates nothing
//! and the dispatch can be inlined. Implementations simply use `async fn`. The price: the traits
//! are not dyn-compatible, so another backend (e.g. for tests) becomes another `CacheClient`
//! variant.
//!
//! The backend traits only need to be imported to implement a backend or to call one directly,
//! e.g. in its tests.
//!
//! # Adding a backend
//!
//! 1. `cache/xyz_backend.rs` with
//!    - `XyzCache`, implementing [`KVCache`] and [`ClusterBus`],
//!    - its config, implementing [`BackendConfig`], parsed from `[cluster.xyz]`,
//!    - `pub(crate) fn parse_config(section: toml::Table) -> Box<dyn BackendConfig>`.
//! 2. One line in `backends!` below.
//! 3. Its own docs page under "High Availability" in the book, with its `[cluster.xyz]` config.

mod config;

use crate::database::Cache;
pub(crate) use config::parse_config;
pub use config::{BackendConfig, StartCtx, default_config};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;

/// The one place a backend is registered: `"<name>" => Variant(module::CacheType),`. `<name>` is
/// the `database.cache_backend` value and its `[cluster.<name>]` section. An optional
/// `#[cfg(<predicate>)]` in front builds the backend only if the predicate holds, e.g. its feature.
/// Calls `$gen!` with the list.
macro_rules! backends {
    ($gen:ident!($($args:tt)*)) => {
        $gen! { ($($args)*)
            "hiqlite" => Hiqlite(hiqlite_backend::HiqliteCache),
        }
    };
}

/// Generates from [`backends!`]: the modules, [`CacheClient`] and [`registry`].
macro_rules! declare_backends {
    (
        ()
        $($(#[cfg($pred:meta)])? $name:literal => $variant:ident($module:ident::$cache:ident),)+
    ) => {
        $(
            $(#[cfg($pred)])?
            mod $module;
            $(#[cfg($pred)])?
            pub use $module::$cache;
        )+

        /// The cache backend selected at startup, and the cache API for all callers.
        pub enum CacheClient {
            $(
                $(#[cfg($pred)])?
                $variant(Box<$cache>),
            )+
        }

        /// All backends, also those missing from this build (without `parse`).
        pub(crate) fn registry() -> Vec<config::Registered> {
            let mut backends = Vec::new();
            $(
                $(#[cfg($pred)])?
                backends.push(config::Registered {
                    name: $name,
                    parse: Some($module::parse_config),
                });
                $(
                    #[cfg(not($pred))]
                    backends.push(config::Registered {
                        name: $name,
                        parse: None,
                    });
                )?
            )+
            backends
        }
    };
}

backends!(declare_backends!());

/// Forwards to the active backend. All backends implement the same traits, so one expression
/// serves every arm.
macro_rules! dispatch {
    ($self:ident, $b:ident => $call:expr) => {
        backends!(dispatch_arms!($self, $b, $call))
    };
}

/// The `match` of [`dispatch!`], one arm per backend from [`backends!`].
macro_rules! dispatch_arms {
    (
        ($self:ident, $b:ident, $call:expr)
        $($(#[cfg($pred:meta)])? $name:literal => $variant:ident($module:ident::$cache:ident),)+
    ) => {
        match $self {
            $(
                $(#[cfg($pred)])?
                CacheClient::$variant($b) => $call,
            )+
        }
    };
}

#[allow(
    dead_code,
    reason = "used by the key / value backends, unused with hiqlite alone"
)]
impl Cache {
    /// Stable 2-character code for the keys of the key / value backends, independent of the
    /// variant order and of hiqlite's `hiqlite_cache_index()`. Must be exactly 2 characters out of
    /// `[a-z0-9]` and unique per cache. The fixed length guarantees that no code is a prefix of
    /// another one, which the `SCAN` patterns rely on.
    pub(crate) fn str_key(self) -> &'static str {
        match self {
            Cache::Atproto => "at",
            Cache::App => "ap",
            Cache::AuthCode => "ac",
            Cache::DeviceCode => "dc",
            Cache::AuthProviderCallback => "pc",
            Cache::ClientDynamic => "cd",
            Cache::ClientEphemeral => "ce",
            Cache::ClientSecret => "cs",
            Cache::DPoPNonce => "dn",
            Cache::JwksRemote => "jr",
            Cache::ThemeTs => "tt",
            Cache::Html => "ht",
            Cache::IpBlacklist => "ib",
            Cache::IpRateLimit => "ir",
            Cache::Session => "se",
            Cache::PoW => "pw",
            Cache::User => "us",
            Cache::Webauthn => "wa",
            Cache::PAM => "pa",
            Cache::ToS => "ts",
            Cache::EmailRateLimit => "er",
            Cache::CredStuffDetect => "cr",
            Cache::OneTimePassword => "ot",
            Cache::ConsentContent => "co",
        }
    }
}

/// Every cache, e.g. for backends that walk all of them. `tests::all_contains_every_variant`
/// checks it against hiqlite's list.
#[allow(dead_code, reason = "used by backends that walk all caches")]
pub(crate) const ALL_CACHES: [Cache; 24] = [
    Cache::Atproto,
    Cache::App,
    Cache::AuthCode,
    Cache::DeviceCode,
    Cache::AuthProviderCallback,
    Cache::ClientDynamic,
    Cache::ClientEphemeral,
    Cache::ClientSecret,
    Cache::DPoPNonce,
    Cache::JwksRemote,
    Cache::ThemeTs,
    Cache::Html,
    Cache::IpBlacklist,
    Cache::IpRateLimit,
    Cache::Session,
    Cache::PoW,
    Cache::User,
    Cache::Webauthn,
    Cache::PAM,
    Cache::ToS,
    Cache::EmailRateLimit,
    Cache::CredStuffDetect,
    Cache::OneTimePassword,
    Cache::ConsentContent,
];

/// The bound for values a backend decodes: [`KVCache::get_snapshot`], [`ClusterBus::listen`].
/// A named trait because `cache_trait!` takes a single path per generic bound. `Send`, since a
/// backend may hold decoded values across awaits.
pub trait DecodeValue: DeserializeOwned + Send {}

impl<T: DeserializeOwned + Send> DecodeValue for T {}

/// The bound for values a backend encodes: [`ClusterBus::notify`]. `Sync`, since the payload is
/// borrowed across awaits.
pub trait EncodeValue: Serialize + Sync {}

impl<T: Serialize + Sync> EncodeValue for T {}

/// Declares a backend trait and the matching forwarding methods on [`CacheClient`] from one
/// method list, so a new method is written once and cannot be forgotten in the forwarding.
///
/// Each method is written like an `async fn` without `async`:
///
/// - `vis fn name(&self, arg: Ty, ..) -> Ret;` declares `fn name(&self, arg: Ty, ..) -> impl
///   Future<Output = Ret> + Send;` in the trait.
/// - `vis fn name(&self, arg: Ty, ..) -> Ret = expr;` does the same with `expr` as the default
///   result. The default cannot use `self` (macro hygiene), arguments it ignores are fine.
///
/// `vis` is the visibility of the inherent `async fn name` on `CacheClient`, which forwards to
/// the active backend, defaults included, so a backend's override is always called. The trait
/// method itself is public, like every trait method. Doc comments go to both.
///
/// Generic methods take one path per bound: `fn name<V: Bound>(&self, ..) -> Ret;`, combine
/// several bounds into a trait like [`DecodeValue`]. Arguments must be plain identifiers,
/// since they are passed on by name. The supertraits are fixed to `Send + Sync`.
macro_rules! cache_trait {
    (
        @decl [$($meta:tt)*] $name:ident [$($gen:ident: $bound:path),*]
        [$($arg:ident: $ty:ty),*] $ret:ty
    ) => {
        $($meta)*
        fn $name<$($gen: $bound),*>(&self $(, $arg: $ty)*) -> impl Future<Output = $ret> + Send;
    };
    (
        @decl [$($meta:tt)*] $name:ident [$($gen:ident: $bound:path),*]
        [$($arg:ident: $ty:ty),*] $ret:ty = $default:expr
    ) => {
        $($meta)*
        fn $name<$($gen: $bound),*>(&self $(, $arg: $ty)*) -> impl Future<Output = $ret> + Send {
            $(let _ = &$arg;)*
            async move { $default }
        }
    };

    (
        $(#[$trait_meta:meta])*
        $vis:vis trait $trait:ident: Send + Sync {
            $(
                $(#[$meta:meta])*
                $mvis:vis fn $name:ident $(<$($gen:ident: $bound:path),+>)?
                    (&self $(, $arg:ident: $ty:ty)* $(,)?) -> $ret:ty
                    $(= $default:expr)?;
            )*
        }
    ) => {
        $(#[$trait_meta])*
        $vis trait $trait: Send + Sync {
            $(
                cache_trait!(
                    @decl [$(#[$meta])*] $name [$($($gen: $bound),+)?] [$($arg: $ty),*] $ret
                    $(= $default)?
                );
            )*
        }

        impl CacheClient {
            $(
                $(#[$meta])*
                $mvis async fn $name $(<$($gen: $bound),+>)? (&self $(, $arg: $ty)*) -> $ret {
                    dispatch!(self, b => b.$name($($arg),*).await)
                }
            )*
        }
    };
}

cache_trait! {
    /// Key / value storage with raw byte values. Methods that take a key are prefixed with `raw_`
    /// and take a concrete key type. [`CacheClient`] provides them under the usual names with
    /// generic keys and typed values.
    pub trait KVCache: Send + Sync {
        pub(crate) fn raw_get(
            &self,
            cache: Cache,
            key: String,
        ) -> Result<Option<Vec<u8>>, ErrorResponse>;

        /// `ttl` in seconds from now. `None` keeps the value until it is deleted or evicted.
        pub(crate) fn raw_put(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
            value: Vec<u8>,
            ttl: Option<i64>,
        ) -> Result<(), ErrorResponse>;

        /// Gets and removes a value atomically.
        pub(crate) fn raw_get_remove(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
        ) -> Result<Option<Vec<u8>>, ErrorResponse>;

        pub(crate) fn raw_delete(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
        ) -> Result<(), ErrorResponse>;

        pub(crate) fn raw_counter_get(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
        ) -> Result<Option<i64>, ErrorResponse>;

        /// Adds `value` to the counter and returns the new value.
        pub(crate) fn raw_counter_add(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
            value: i64,
        ) -> Result<i64, ErrorResponse>;

        pub(crate) fn raw_counter_del(
            &self,
            cache: Cache,
            key: Cow<'static, str>,
        ) -> Result<(), ErrorResponse>;

        /// Clears all values of `cache`. Its counters stay, like with hiqlite's `clear_cache`,
        /// e.g. the failed-login counters in [`Cache::IpBlacklist`].
        pub fn clear_cache(&self, cache: Cache) -> Result<(), ErrorResponse>;

        /// Clears all values and counters of every cache.
        pub fn clear_cache_all(&self) -> Result<(), ErrorResponse>;

        pub fn is_healthy_cache(&self) -> Result<(), ErrorResponse>;

        /// All values of `cache` (not its counters), decoded as `V`. A copy frozen in time:
        /// entries that expire later are still in it.
        ///
        /// Generic, since hiqlite only offers a typed snapshot.
        pub fn get_snapshot<V: DecodeValue>(
            &self,
            cache: Cache,
        ) -> Result<BTreeMap<String, V>, ErrorResponse>;
    }
}

/// The typed and generic-key API on top of the `raw_` methods. Keys are converted and values
/// encoded before the returned future, so neither has to be `Send` or `Sync`.
impl CacheClient {
    pub fn get<V>(
        &self,
        cache: Cache,
        key: impl Into<String>,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        let key = key.into();
        async move { decode_opt(self.raw_get(cache, key).await?) }
    }

    /// `ttl` in seconds from now. `None` keeps the value until it is deleted or evicted.
    pub fn put<V>(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
        value: &V,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send
    where
        V: Serialize + ?Sized,
    {
        let key = key.into();
        let bytes = encode(value);
        async move { self.raw_put(cache, key, bytes?, ttl).await }
    }

    /// Gets and removes a value atomically.
    pub fn get_remove<V>(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        let key = key.into();
        async move { decode_opt(self.raw_get_remove(cache, key).await?) }
    }

    pub fn get_bytes(
        &self,
        cache: Cache,
        key: impl Into<String>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ErrorResponse>> + Send {
        self.raw_get(cache, key.into())
    }

    pub fn put_bytes(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.raw_put(cache, key.into(), value, ttl)
    }

    pub fn get_remove_bytes(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, ErrorResponse>> + Send {
        self.raw_get_remove(cache, key.into())
    }

    pub fn delete(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.raw_delete(cache, key.into())
    }

    pub fn counter_get(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send {
        self.raw_counter_get(cache, key.into())
    }

    /// Adds `value` to the counter and returns the new value.
    pub fn counter_add(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send {
        self.raw_counter_add(cache, key.into(), value)
    }

    pub fn counter_del(
        &self,
        cache: Cache,
        key: impl Into<Cow<'static, str>>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.raw_counter_del(cache, key.into())
    }
}

cache_trait! {
    /// The cluster-wide event bus and leadership.
    pub trait ClusterBus: Send + Sync {
        /// Publishes `payload` to all nodes, including this one.
        pub fn notify<P: EncodeValue>(&self, payload: &P) -> Result<(), ErrorResponse>;

        /// Waits for the next payload published via [`ClusterBus::notify`], decoded as `T`.
        pub fn listen<T: DecodeValue>(&self) -> Result<T, ErrorResponse>;

        /// `true` if this node is the current leader, which runs the leader-only scheduled jobs.
        pub fn is_leader(&self) -> bool;

        /// Gives up leadership on shutdown, so another node takes over right away.
        pub fn release_leader(&self) -> Result<(), ErrorResponse> = Ok(());

        /// Stops the backend on shutdown, after [`ClusterBus::release_leader`]. Hiqlite is shut
        /// down by `DB::shutdown()` instead, since it may be the database as well.
        pub fn shutdown(&self) -> Result<(), ErrorResponse> = Ok(());

        /// Waits until this node is in sync with the cluster. A no-op for backends without a
        /// local replica.
        pub fn wait_for_cluster_sync_timeout(
            &self,
            timeout: Duration,
        ) -> Result<(), ErrorResponse> = Ok(());
    }
}

/// A complete cache backend.
pub trait CacheBackend: KVCache + ClusterBus {}

impl<T: KVCache + ClusterBus> CacheBackend for T {}

/// Encodes a cache value. Same format as hiqlite's own typed API.
fn encode<V: Serialize + ?Sized>(value: &V) -> Result<Vec<u8>, ErrorResponse> {
    bincode_next::serde::encode_to_vec(value, bincode_next::config::legacy()).map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Encoding a cache value: {err}"),
        )
    })
}

/// Decodes a cache value written by [`encode`] or by hiqlite's own typed API.
fn decode<V: DeserializeOwned>(bytes: &[u8]) -> Result<V, ErrorResponse> {
    bincode_next::serde::decode_from_slice(bytes, bincode_next::config::legacy())
        .map(|(value, _)| value)
        .map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Database,
                format!("Decoding a cache value: {err}"),
            )
        })
}

fn decode_opt<V: DeserializeOwned>(bytes: Option<Vec<u8>>) -> Result<Option<V>, ErrorResponse> {
    bytes.map(|b| decode(&b)).transpose()
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::database::Cache;

    pub(crate) const ALL: [Cache; 24] = super::ALL_CACHES;

    /// Makes sure `ALL` contains every variant: hiqlite's derive lists all of them.
    #[test]
    fn all_contains_every_variant() {
        use hiqlite::CacheVariants;

        let names = Cache::hiqlite_cache_names();
        assert_eq!(ALL.len(), names.len());
        for (idx, cache) in ALL.iter().enumerate() {
            assert_eq!(names.index(idx), Some(&cache.hiqlite_cache_name()));
        }
    }

    #[test]
    fn str_keys_are_unique_and_well_formed() {
        use std::collections::HashSet;

        let mut seen = HashSet::new();
        for cache in ALL {
            let code = cache.str_key();
            assert_eq!(code.len(), 2, "{cache:?}: {code}");
            assert!(
                code.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
                "{cache:?}: {code}"
            );
            assert!(seen.insert(code), "duplicate str_key {code} for {cache:?}");
        }
    }

    /// The typed API must stay byte-compatible with hiqlite's own typed API (bincode, `legacy()`
    /// config: fixed-width little-endian integers, `u64` length prefixes), which existing on-disk
    /// cache data was written with. Pins the exact bytes, so a codec change cannot slip through.
    #[test]
    fn codec_is_bincode_legacy() {
        let bytes = super::encode(&("ab", 1u32)).unwrap();
        assert_eq!(bytes, [2, 0, 0, 0, 0, 0, 0, 0, b'a', b'b', 1, 0, 0, 0]);

        let back: (String, u32) = super::decode(&bytes).unwrap();
        assert_eq!(back, ("ab".to_string(), 1));

        assert!(super::decode::<(String, u32)>(&bytes[..9]).is_err());
    }
}
