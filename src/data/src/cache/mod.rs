//! The key/value cache: [`Cache`], its variants are the caches.
//!
//! Values are encoded with bincode in its `legacy()` config, the same encoding hiqlite uses for
//! its own typed API, so both stay compatible with existing data.

use crate::database::DB;
use bytes::Bytes;
use futures_util::future::{Either, ready};
use futures_util::{FutureExt, TryFutureExt};
use hiqlite::macros::CacheVariants;
use rauthy_common::constants::CACHE_INVALIDATION_DELAY;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::sleep;

/// The key/value cache, shared by all nodes, with an entry per variant and key.
///
/// The calls return the futures of the underlying client, without an async layer of their own.
/// Values are encoded before the returned future, so they need not be `Send` or `Sync`.
///
/// Cache Index for the `hiqlite` cache layer
///
/// CAUTION: DO NOT change the order when adding new entries to now have false-positive
/// during updates for already existing environments. Caches are not indexed via String / Name,
/// but via u32 internally.
#[derive(Debug, Clone, Copy, CacheVariants)]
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

impl Cache {
    pub fn get<V>(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        Self::get_bytes(cache, key).map(|r| r.and_then(decode_opt))
    }

    /// `ttl` in seconds from now. `None` keeps the value until it is deleted or evicted.
    pub fn put<V>(
        cache: Cache,
        key: impl Into<String> + Send,
        value: &V,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send
    where
        V: Serialize + ?Sized,
    {
        match encode(value) {
            Ok(bytes) => Either::Left(Self::put_bytes(cache, key, bytes, ttl)),
            Err(err) => Either::Right(ready(Err(err))),
        }
    }

    /// Gets and removes a value atomically.
    pub fn get_remove<V>(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<Option<V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned,
    {
        Self::get_remove_bytes(cache, key).map(|r| r.and_then(decode_opt))
    }

    pub fn get_bytes(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        DB::hql()
            .get_bytes(cache, key)
            .map_ok(|v| v.map(Bytes::from))
            .map_err(ErrorResponse::from)
    }

    pub fn put_bytes(
        cache: Cache,
        key: impl Into<String> + Send,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql()
            .put_bytes(cache, key, value, ttl)
            .map_err(ErrorResponse::from)
    }

    /// Gets and removes a value atomically.
    pub fn get_remove_bytes(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<Option<Bytes>, ErrorResponse>> + Send {
        DB::hql()
            .get_remove_bytes(cache, key)
            .map_ok(|v| v.map(Bytes::from))
            .map_err(ErrorResponse::from)
    }

    pub fn delete(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql().delete(cache, key).map_err(ErrorResponse::from)
    }

    pub fn counter_get(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send {
        DB::hql()
            .counter_get(cache, key)
            .map_err(ErrorResponse::from)
    }

    /// Adds `value` to the counter and returns the new value.
    pub fn counter_add(
        cache: Cache,
        key: impl Into<String> + Send,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send {
        DB::hql()
            .counter_add(cache, key, value)
            .map_err(ErrorResponse::from)
    }

    pub fn counter_del(
        cache: Cache,
        key: impl Into<String> + Send,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql()
            .counter_del(cache, key)
            .map_err(ErrorResponse::from)
    }

    /// Clears all values of `cache`. Its counters stay, e.g. the failed-login counters in
    /// [`Cache::IpBlacklist`].
    pub fn clear_cache(cache: Cache) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql().clear_cache(cache).map_err(ErrorResponse::from)
    }

    /// Clears all values and counters of every cache.
    pub fn clear_cache_all() -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql().clear_cache_all().map_err(ErrorResponse::from)
    }

    pub fn is_healthy_cache() -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql().is_healthy_cache().map_err(ErrorResponse::from)
    }

    /// All values of `cache` (not its counters), decoded as `V`. A copy frozen in time:
    /// entries that expire later are still in it.
    pub fn get_snapshot<V>(
        cache: Cache,
    ) -> impl Future<Output = Result<BTreeMap<String, V>, ErrorResponse>> + Send
    where
        V: DeserializeOwned + Send,
    {
        DB::hql().get_snapshot(cache).map_err(ErrorResponse::from)
    }

    /// Publishes `payload` to all nodes, including this one.
    pub fn notify<P>(payload: &P) -> impl Future<Output = Result<(), ErrorResponse>> + Send
    where
        P: Serialize + Sync,
    {
        DB::hql().notify(payload).map_err(ErrorResponse::from)
    }

    /// Waits for the next payload published via [`Cache::notify`], decoded as `T`.
    pub fn listen<T>() -> impl Future<Output = Result<T, ErrorResponse>> + Send
    where
        T: DeserializeOwned + Send,
    {
        DB::hql().listen().map_err(ErrorResponse::from)
    }

    /// `true` if this node is the current leader, which runs the leader-only scheduled jobs.
    #[inline]
    #[must_use]
    pub fn is_leader() -> bool {
        DB::hql().is_leader_cache()
    }

    /// Waits until this node is in sync with the cluster.
    pub fn wait_for_cluster_sync_timeout(
        timeout: Duration,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        DB::hql()
            .wait_for_cluster_sync_timeout(timeout)
            .map_err(ErrorResponse::from)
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

#[cfg(test)]
mod tests {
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
