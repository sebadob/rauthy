//! The key/value cache: [`Cache`], the API for all callers, and the caches in it,
//! [`Cache`].
//!
//! [`Cache`] only has associated functions, so neither a client nor a trait has to be imported:
//!
//! - the typed API (`get`, `put`, `get_remove`), which encodes values with bincode in its
//!   `legacy()` config, the same encoding hiqlite uses for its own typed API, so both stay
//!   compatible with existing data,
//! - [`Cached`] values (`get_cached`), the same bytes read in place: decoded borrowing from the
//!   backend's buffer, without allocating an owned value,
//! - the bytes and counter API with generic keys,
//! - everything else forwarded to the backend selected at startup, see "Backends" below.
//!
//! Backends implement two traits, the contract `Cache` dispatches to:
//!
//! - [`KVCache`]: key / value storage and counters, per [`Cache`], with raw byte values and
//!   concrete key types.
//! - [`ClusterBus`]: the event bus and leadership. Payloads are generic, like with hiqlite, and
//!   each backend keeps its own wire format for them.
//!
//! The generic methods are `get_snapshot`, `notify` and `listen`.
//!
//! [`CacheBackend`] combines both. `Cache` forwards each of their methods by an associated
//! function of the same name, which calls it on the backend selected at startup via `dispatch!`.
//! A new trait method needs its forwarding function next to the trait.
//!
//! The traits return `impl Future + Send` instead of boxed futures, so a call allocates nothing
//! and the dispatch can be inlined. Implementations use `async fn`, or return the future of the
//! client they wrap. The price: the traits are not dyn-compatible, so [`CacheClient`], the
//! backend selected at startup, knows its backends at compile time, see "Backends" below.
//!
//! The backend traits only need to be imported to implement a backend or to call one directly,
//! e.g. in its tests.
//!
//! # Backends
//!
//! A backend is one file, `cache/be/<name>.rs`, built with the feature `cache_be_<name>`, and one
//! entry in each list of the "Backends" block below. `<name>` is also its `cache.backend` value
//! and its `[cache.<name>]` section.
//!
//! [`CacheClient`] is an enum of the backends built, and `dispatch!` matches and awaits the call
//! in an `async` block, one layer (about 80 bytes in the caller's future), no allocation.
//!
//! A backend that must be shut down cleanly registers its shutdown with
//! [`shutdown::register()`](crate::shutdown::register) when it starts.
//!
//! # Adding a backend
//!
//! 1. `cache/be/<name>.rs` with
//!    - `pub(crate) const NAME: &str = "<name>";`, the only place of its name,
//!    - `pub struct Backend`, implementing [`KVCache`] and [`ClusterBus`],
//!    - its config, implementing [`BackendConfig`], whose `start` returns
//!      `CacheClient::<Name>(backend)`,
//!    - `pub(crate) fn parse_config(section: toml::Table) -> Box<dyn BackendConfig>`, which parses
//!      its `[cache.<name>]` section.
//! 2. Its entry in each of the five lists in the "Backends" block below: `mod be`, `CacheClient`,
//!    `dispatch!`, `BUILT` and the `compile_error!` condition.
//! 3. The feature `cache_be_<name>` in `src/data/Cargo.toml`, with the backend's dependencies,
//!    forwarded in `src/bin/Cargo.toml`.
//! 4. Its own docs page under "High Availability" in the book, with its `[cache.<name>]` config.

mod config;

use bytes::Bytes;
pub(crate) use config::parse_config;
pub use config::{BackendConfig, StartCtx, default_config};
use futures_util::future::{Either, ready};
use futures_util::{FutureExt, TryFutureExt};
use hiqlite::macros::CacheVariants;
use rauthy_common::constants::CACHE_INVALIDATION_DELAY;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time::sleep;

// Backends: each has one entry in each of the five lists below, see "Adding a backend" above.

#[rustfmt::skip]
#[cfg(not(any(
    feature = "cache_be_hiqlite",
)))]
compile_error!("Rauthy needs a cache backend, enable at least one `cache_be_<name>` feature");

pub mod be {
    use super::*;

    #[cfg(feature = "cache_be_hiqlite")]
    pub mod hiqlite;
}

/// The cache backend selected at startup, called through `Cache`. Not boxed: there is only one,
/// in a static.
#[allow(clippy::large_enum_variant, reason = "only one, in a static")]
pub enum CacheClient {
    #[cfg(feature = "cache_be_hiqlite")]
    Hiqlite(be::hiqlite::Backend),
}

/// `dispatch!(|b| b.method(args))` calls `method` on the backend selected at startup
/// ([`backend()`]), with `b` bound to it, and returns a future for its result: the future `Cache`
/// returns. It matches and awaits in an `async` block, so the arms may return different futures.
/// The backend is looked up on the call, not on the first poll. `dispatch!(sync, |b| ..)` matches
/// without the block, for the methods without a future.
macro_rules! dispatch {
    (sync, |$b:ident| $call:expr) => {
        dispatch!(@on backend(), |$b| $call)
    };
    (|$b:ident| $call:expr) => {{
        let client = backend();
        async move { dispatch!(@on client, |$b| $call.await) }
    }};
    (@on $client:expr, |$b:ident| $call:expr) => {
        match $client {
            #[cfg(feature = "cache_be_hiqlite")]
            CacheClient::Hiqlite($b) => $call,
        }
    };
}

/// For reference, unused: `dispatch!` without the `async` block, returning the backend's future
/// as it is, so a call costs what calling the backend directly costs. It only compiles with
/// exactly one backend built, the match arms must have one type.
#[allow(unused_macros)]
macro_rules! dispatch_single {
    (|$b:ident| $call:expr) => {
        dispatch!(sync, |$b| $call)
    };
}

/// The backends built: their `cache.backend` name and the function that parses their
/// `[cache.<name>]` section.
const BUILT: &[(&str, config::ParseFn)] = &[
    #[cfg(feature = "cache_be_hiqlite")]
    (be::hiqlite::NAME, be::hiqlite::parse_config),
];

/// The key/value cache, shared by all nodes, with an entry per variant and key. Its
/// functions call the backend selected at startup.
///
/// Cache Index for the `hiqlite` cache layer
///
/// CAUTION: DO NOT change the order when adding new entries to now have false-positive
/// during updates for already existing environments. Caches are not indexed via String / Name,
/// but via u32 internally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, CacheVariants)]
pub enum Cache {
    Atproto,
    App,
    AuthCode,
    DeviceCode,
    AuthProviderCallback,
    ClientDynamic,
    ClientEphemeral,
    ClientSecret,
    DPoPNonce,
    JwksRemote,
    ThemeTs,
    Html,
    IpBlacklist,
    IpRateLimit,
    Session,
    PoW,
    User,
    Webauthn,
    PAM,
    ToS,
    EmailRateLimit,
    CredStuffDetect,
    OneTimePassword,
    ConsentContent,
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

/// Keys up to this length are joined on the stack by [`CacheKey::key_str`].
pub const KEY_INLINE: usize = 128;

/// A cache key: one or more string parts, joined without a separator. Each backend builds from
/// the parts the key it needs, without an intermediate `String`:
///
/// - `&str`, `&String`, `String`, `Cow<str>`: a key in one piece,
/// - tuples of 2 to 8 `AsRef<str>` parts: a composite key, e.g. a prefix and an id. A key function
///   returns its parts instead of a `format!`ed `String`; where an owned key is needed (e.g. for
///   [`Cache::delete_delayed`]), it calls [`CacheKey::into_string`].
pub trait CacheKey: Send + Sync {
    /// Calls `f` with each part, in order.
    fn parts(&self, f: &mut impl FnMut(&str));

    /// The length of the joined key in bytes.
    fn key_len(&self) -> usize {
        let mut len = 0;
        self.parts(&mut |p| len += p.len());
        len
    }

    /// The key as one owned `String`: an owned key moves, parts are joined into one allocation
    /// of the exact size.
    fn into_string(self) -> String
    where
        Self: Sized,
    {
        let mut out = String::with_capacity(self.key_len());
        self.parts(&mut |p| out.push_str(p));
        out
    }

    /// The key as one `&str`: a key in one piece is borrowed, parts are joined on the stack
    /// (on the heap beyond [`KEY_INLINE`] bytes).
    fn key_str(&self) -> KeyStr<'_> {
        let len = self.key_len();
        if len > KEY_INLINE {
            let mut out = String::with_capacity(len);
            self.parts(&mut |p| out.push_str(p));
            return KeyStr::Heap(out);
        }
        let mut buf = [0u8; KEY_INLINE];
        let mut at = 0;
        self.parts(&mut |p| {
            buf[at..at + p.len()].copy_from_slice(p.as_bytes());
            at += p.len();
        });
        KeyStr::Inline { buf, len }
    }
}

/// A joined [`CacheKey`], see [`CacheKey::key_str`].
pub enum KeyStr<'a> {
    Borrowed(&'a str),
    Inline { buf: [u8; KEY_INLINE], len: usize },
    Heap(String),
}

impl KeyStr<'_> {
    /// The key.
    ///
    /// # Panics
    ///
    /// Never: the inline bytes are whole `str` parts, joined.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Borrowed(s) => s,
            Self::Inline { buf, len } => {
                std::str::from_utf8(&buf[..*len]).expect("joined from whole str parts")
            }
            Self::Heap(s) => s,
        }
    }
}

impl CacheKey for str {
    fn parts(&self, f: &mut impl FnMut(&str)) {
        f(self);
    }

    fn key_len(&self) -> usize {
        self.len()
    }

    fn key_str(&self) -> KeyStr<'_> {
        KeyStr::Borrowed(self)
    }
}

impl CacheKey for String {
    fn parts(&self, f: &mut impl FnMut(&str)) {
        f(self);
    }

    fn key_len(&self) -> usize {
        self.len()
    }

    fn into_string(self) -> String {
        self
    }

    fn key_str(&self) -> KeyStr<'_> {
        KeyStr::Borrowed(self)
    }
}

impl CacheKey for Cow<'_, str> {
    fn parts(&self, f: &mut impl FnMut(&str)) {
        f(self);
    }

    fn key_len(&self) -> usize {
        self.len()
    }

    fn into_string(self) -> String {
        self.into_owned()
    }

    fn key_str(&self) -> KeyStr<'_> {
        KeyStr::Borrowed(self)
    }
}

impl<T: CacheKey + ?Sized> CacheKey for &T {
    fn parts(&self, f: &mut impl FnMut(&str)) {
        (**self).parts(f);
    }

    fn key_len(&self) -> usize {
        (**self).key_len()
    }

    fn key_str(&self) -> KeyStr<'_> {
        (**self).key_str()
    }
}

/// `CacheKey` for tuples of `AsRef<str>` parts.
macro_rules! tuple_keys {
    ($(($($part:ident),+))+) => {
        $(
            impl<$($part: AsRef<str> + Send + Sync),+> CacheKey for ($($part,)+) {
                #[allow(non_snake_case, reason = "the parts are named after their types")]
                fn parts(&self, f: &mut impl FnMut(&str)) {
                    let ($($part,)+) = self;
                    $(f($part.as_ref());)+
                }
            }
        )+
    };
}

tuple_keys! {
    (A, B)
    (A, B, C)
    (A, B, C, D)
    (A, B, C, D, E)
    (A, B, C, D, E, F)
    (A, B, C, D, E, F, G)
    (A, B, C, D, E, F, G, H)
}

/// The bound for values a backend decodes: [`KVCache::get_snapshot`], [`ClusterBus::listen`].
/// `Send`, since a backend may hold decoded values across awaits.
pub trait DecodeValue: DeserializeOwned + Send {}

impl<T: DeserializeOwned + Send> DecodeValue for T {}

/// The bound for values a backend encodes: [`ClusterBus::notify`]. `Sync`, since the payload is
/// borrowed across awaits.
pub trait EncodeValue: Serialize + Sync {}

impl<T: Serialize + Sync> EncodeValue for T {}

/// Key / value storage with raw byte values. Methods that take a key are prefixed with `raw_`.
/// [`Cache`] provides them under the usual names with typed values.
///
/// Keys are handed over as a [`CacheKey`], borrowed or in parts as the caller has them: a
/// backend builds from it exactly what it needs. Hiqlite needs an owned `String`
/// ([`CacheKey::into_string`]: an owned key moves, anything else is joined into one
/// allocation), vkv a `&str` ([`CacheKey::key_str`]: joined on the stack), redis its prefixed
/// key ([`CacheKey::parts`]).
pub trait KVCache: Send + Sync {
    /// `Bytes`, so a backend can hand out its stored value without copying it.
    fn raw_get<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send;

    /// `ttl` in seconds from now. `None` keeps the value until it is deleted or evicted.
    fn raw_put<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    /// Gets and removes a value atomically.
    fn raw_get_remove<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send;

    fn raw_delete<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    fn raw_counter_get<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send;

    /// Adds `value` to the counter and returns the new value.
    fn raw_counter_add<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send;

    fn raw_counter_del<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    /// Clears all values of `cache`. Its counters stay, like with hiqlite's `clear_cache`,
    /// e.g. the failed-login counters in [`Cache::IpBlacklist`].
    fn clear_cache(&self, cache: Cache) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    /// Clears all values and counters of every cache.
    fn clear_cache_all(&self) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    fn is_healthy_cache(&self) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    /// All values of `cache` (not its counters), decoded as `V`. A copy frozen in time:
    /// entries that expire later are still in it.
    ///
    /// Generic, since hiqlite only offers a typed snapshot.
    fn get_snapshot<V: DecodeValue>(
        &self,
        cache: Cache,
    ) -> impl Future<Output = Result<BTreeMap<String, V>, ErrorResponse>> + Send;
}

/// [`KVCache`] on the backend selected at startup. The `raw_` functions are crate-private: callers
/// use the typed API below.
impl Cache {
    pub(crate) fn raw_get<K: CacheKey>(
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        dispatch!(|b| b.raw_get(cache, key))
    }

    pub(crate) fn raw_put<K: CacheKey>(
        cache: Cache,
        key: K,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.raw_put(cache, key, value, ttl))
    }

    pub(crate) fn raw_get_remove<K: CacheKey>(
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        dispatch!(|b| b.raw_get_remove(cache, key))
    }

    pub(crate) fn raw_delete<K: CacheKey>(
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.raw_delete(cache, key))
    }

    pub(crate) fn raw_counter_get<K: CacheKey>(
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send {
        dispatch!(|b| b.raw_counter_get(cache, key))
    }

    pub(crate) fn raw_counter_add<K: CacheKey>(
        cache: Cache,
        key: K,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send {
        dispatch!(|b| b.raw_counter_add(cache, key, value))
    }

    pub(crate) fn raw_counter_del<K: CacheKey>(
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.raw_counter_del(cache, key))
    }

    /// Clears all values of `cache`. Its counters stay, like with hiqlite's `clear_cache`,
    /// e.g. the failed-login counters in [`Cache::IpBlacklist`].
    pub fn clear_cache(cache: Cache) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.clear_cache(cache))
    }

    /// Clears all values and counters of every cache.
    pub fn clear_cache_all() -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.clear_cache_all())
    }

    pub fn is_healthy_cache() -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.is_healthy_cache())
    }

    /// All values of `cache` (not its counters), decoded as `V`, see [`KVCache::get_snapshot`].
    pub fn get_snapshot<V: DecodeValue>(
        cache: Cache,
    ) -> impl Future<Output = Result<BTreeMap<String, V>, ErrorResponse>> + Send {
        dispatch!(|b| b.get_snapshot(cache))
    }
}

/// The backend selected at startup.
static BACKEND: OnceLock<CacheClient> = OnceLock::new();

/// Sets the backend selected at startup. Only the first call sets it.
pub(crate) fn set_backend(backend: CacheClient) {
    let _ = BACKEND.set(backend);
}

/// `true` once the backend is set.
pub(crate) fn is_backend_set() -> bool {
    BACKEND.get().is_some()
}

/// The backend selected at startup.
fn backend() -> &'static CacheClient {
    BACKEND.get().expect("DB::init() must be called at startup")
}

/// The typed API on top of the `raw_` functions. Values are encoded before the returned future,
/// so they need not be `Send` or `Sync`. Keys are a [`CacheKey`]: `&str` or `&String` where the
/// key is still needed afterwards, an owned `String` where it is not, or the parts of a composite
/// key, e.g. `(IDX_USERS, "_", id)`, so that no `format!` is needed. Nothing is copied here; see
/// [`KVCache`] for what each backend does with the key.
impl Cache {
    pub fn get<V>(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        Self::raw_get(cache, key).map(|r| r.and_then(decode_opt))
    }

    /// `ttl` in seconds from now. `None` keeps the value until it is deleted or evicted.
    pub fn put<V>(
        cache: Cache,
        key: impl CacheKey,
        value: &V,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send
    where
        V: Serialize + ?Sized,
    {
        match encode(value) {
            Ok(bytes) => Either::Left(Self::raw_put(cache, key, bytes, ttl)),
            Err(err) => Either::Right(ready(Err(err))),
        }
    }

    /// Gets and removes a value atomically.
    pub fn get_remove<V>(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        Self::raw_get_remove(cache, key).map(|r| r.and_then(decode_opt))
    }

    /// The value under `key`, read in place: see [`Cached`]. Decoding happens on
    /// [`Cached::view`].
    pub fn get_cached<T>(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<Cached<T>>, ErrorResponse>> + Send
    where
        T: CacheView,
    {
        Self::raw_get(cache, key).map_ok(|v| v.map(Cached::new))
    }

    pub fn get_bytes(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        Self::raw_get(cache, key)
    }

    pub fn put_bytes(
        cache: Cache,
        key: impl CacheKey,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        Self::raw_put(cache, key, value, ttl)
    }

    pub fn get_remove_bytes(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        Self::raw_get_remove(cache, key)
    }

    pub fn delete(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        Self::raw_delete(cache, key)
    }

    pub fn counter_get(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send {
        Self::raw_counter_get(cache, key)
    }

    /// Adds `value` to the counter and returns the new value.
    pub fn counter_add(
        cache: Cache,
        key: impl CacheKey,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send {
        Self::raw_counter_add(cache, key, value)
    }

    pub fn counter_del(
        cache: Cache,
        key: impl CacheKey,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        Self::raw_counter_del(cache, key)
    }

    /// Deletes cache entries after a database write.
    ///
    /// Sleeps [`CACHE_INVALIDATION_DELAY`] before it deletes: a concurrent fill reads the
    /// database and only then puts its snapshot, and that put can land after this write has
    /// invalidated. The delay orders these deletes after the put of any fill that read before
    /// the write, which is what removes that stale snapshot.
    ///
    /// `(Cache, None)` wipes that entire cache, for writes that cannot name every affected
    /// key. One call sleeps once, which keeps the delay at one [`CACHE_INVALIDATION_DELAY`]
    /// per request.
    pub async fn delete_delayed<K, E>(entries: E) -> Result<(), ErrorResponse>
    where
        K: Into<String>,
        E: IntoIterator<Item = (Cache, Option<K>)>,
    {
        sleep(CACHE_INVALIDATION_DELAY).await;

        for (cache, key) in entries {
            match key {
                Some(key) => Cache::delete(cache, key.into()).await?,
                None => Cache::clear_cache(cache).await?,
            }
        }
        Ok(())
    }
}

/// The cluster-wide event bus and leadership.
pub trait ClusterBus: Send + Sync {
    /// Publishes `payload` to all nodes, including this one.
    fn notify<P: EncodeValue>(
        &self,
        payload: &P,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send;

    /// Waits for the next payload published via [`ClusterBus::notify`], decoded as `T`.
    fn listen<T: DecodeValue>(&self) -> impl Future<Output = Result<T, ErrorResponse>> + Send;

    /// `true` if this node is the current leader, which runs the leader-only scheduled jobs.
    fn is_leader(&self) -> bool;

    /// Waits until this node is in sync with the cluster. A no-op for backends without a
    /// local replica.
    fn wait_for_cluster_sync_timeout(
        &self,
        _timeout: Duration,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        async { Ok(()) }
    }
}

/// [`ClusterBus`] on the backend selected at startup, defaults included, so a backend's override
/// is always called.
impl Cache {
    /// Publishes `payload` to all nodes, including this one.
    pub fn notify<P: EncodeValue>(
        payload: &P,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.notify(payload))
    }

    /// Waits for the next payload published via [`Cache::notify`], decoded as `T`.
    pub fn listen<T: DecodeValue>() -> impl Future<Output = Result<T, ErrorResponse>> + Send {
        dispatch!(|b| b.listen())
    }

    /// `true` if this node is the current leader, which runs the leader-only scheduled jobs.
    #[must_use]
    pub fn is_leader() -> bool {
        dispatch!(sync, |b| b.is_leader())
    }

    /// Waits until this node is in sync with the cluster.
    pub fn wait_for_cluster_sync_timeout(
        timeout: Duration,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        dispatch!(|b| b.wait_for_cluster_sync_timeout(timeout))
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

fn decode_opt<V: DeserializeOwned>(bytes: Option<Bytes>) -> Result<Option<V>, ErrorResponse> {
    bytes.map(|b| decode(&b)).transpose()
}

/// Decodes a cache value borrowing from `bytes`: strings point into them, nothing is allocated.
fn decode_borrowed<'a, V: Deserialize<'a>>(bytes: &'a [u8]) -> Result<V, ErrorResponse> {
    bincode_next::serde::borrow_decode_from_slice(bytes, bincode_next::config::legacy())
        .map(|(value, _)| value)
        .map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Database,
                format!("Decoding a cache value: {err}"),
            )
        })
}

/// A type that can be read from the cache in place. `Ref` is a view of it with the same serde
/// layout, field for field, with `&str` where `Self` has `String` (serde encodes both alike). So
/// a value written by [`CacheClient::put`] reads as a `Ref`, and a [`Cached::encode`]d one reads
/// as `Self`: the stored bytes and keys stay the same.
pub trait CacheView: Serialize {
    type Ref<'a>: Deserialize<'a>;
}

/// A cache value kept as the bytes the backend handed out (vkv: the stored value itself, hiqlite:
/// its copy). [`Cached::view`] decodes them in place, unlike [`Cache::get`], which
/// allocates every string of an owned value.
pub struct Cached<T> {
    bytes: Bytes,
    _value: PhantomData<fn() -> T>,
}

impl<T: CacheView> Cached<T> {
    fn new(bytes: Bytes) -> Self {
        Self {
            bytes,
            _value: PhantomData,
        }
    }

    /// Encodes `value` the way [`CacheClient::put`] does, e.g. to cache it after a database
    /// lookup and read it like a cached one.
    pub fn encode(value: &T) -> Result<Self, ErrorResponse> {
        Ok(Self::new(Bytes::from(encode(value)?)))
    }

    /// The value, decoded borrowing from the bytes: no allocation. Each call decodes again, in
    /// time linear in the number of fields, so keep the view while it is needed.
    pub fn view(&self) -> Result<T::Ref<'_>, ErrorResponse> {
        decode_borrowed(&self.bytes)
    }

    /// The encoded value, e.g. for [`CacheClient::put_bytes`].
    pub fn bytes(&self) -> &Bytes {
        &self.bytes
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::Cache;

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

    #[test]
    fn cache_key_parts_join_without_copies_where_possible() {
        use super::{CacheKey, KEY_INLINE, KeyStr};
        use std::borrow::Cow;

        let id = String::from("u-1");
        let key = ("users_", "_", id.as_str());
        assert_eq!(key.key_len(), 10);
        assert_eq!(key.into_string(), "users__u-1");
        assert!(matches!(key.key_str(), KeyStr::Inline { .. }));
        assert_eq!(key.key_str().as_str(), "users__u-1");

        // a key in one piece is borrowed, an owned one moves
        assert!(matches!("plain".key_str(), KeyStr::Borrowed("plain")));
        assert!(matches!(id.key_str(), KeyStr::Borrowed("u-1")));
        let ptr = id.as_ptr();
        let moved = id.into_string();
        assert_eq!(moved.as_ptr(), ptr, "moved, not copied");
        assert_eq!(Cow::Borrowed("c").into_string(), "c");

        // beyond the inline buffer: on the heap, same key
        let long = "x".repeat(KEY_INLINE);
        let key = ("p:", long.as_str());
        assert!(matches!(key.key_str(), KeyStr::Heap(_)));
        assert_eq!(key.key_str().as_str(), format!("p:{long}"));

        // multi-byte parts stay whole
        assert_eq!(("grüße/", "ü").key_str().as_str(), "grüße/ü");
    }

    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Owned {
        name: String,
        alias: Option<String>,
        none: Option<String>,
        n: i64,
    }

    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Ref<'a> {
        name: &'a str,
        #[serde(borrow)]
        alias: Option<&'a str>,
        #[serde(borrow)]
        none: Option<&'a str>,
        n: i64,
    }

    impl super::CacheView for Owned {
        type Ref<'a> = Ref<'a>;
    }

    /// A view reads what the typed API wrote, borrowing its strings from the cached bytes, and
    /// encodes to the same bytes.
    #[test]
    fn cached_view_reads_typed_values_in_place() {
        let owned = Owned {
            name: "ada".to_string(),
            alias: Some("countess".to_string()),
            none: None,
            n: -7,
        };
        let bytes = super::encode(&owned).unwrap();
        let cached = super::Cached::<Owned>::new(bytes::Bytes::from(bytes.clone()));
        let view = cached.view().unwrap();
        assert_eq!(
            view,
            Ref {
                name: "ada",
                alias: Some("countess"),
                none: None,
                n: -7
            }
        );
        let range = cached.bytes().as_ptr_range();
        assert!(range.contains(&view.name.as_ptr()), "borrowed, not copied");
        assert_eq!(super::encode(&view).unwrap(), bytes);
        assert_eq!(
            super::Cached::encode(&owned).unwrap().bytes().as_ref(),
            bytes
        );

        let cut = super::Cached::<Owned>::new(bytes::Bytes::from(bytes[..9].to_vec()));
        assert!(cut.view().is_err());
    }
}
