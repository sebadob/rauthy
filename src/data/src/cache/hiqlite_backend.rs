//! Thin wrapper making the hiqlite cache a [`CacheBackend`](super::CacheBackend). Errors map via
//! rauthy-error's `From<hiqlite::Error>`.

use super::{BackendConfig, CacheClient, ClusterBus, DecodeValue, EncodeValue, KVCache, StartCtx};
use crate::database::{Cache, DB};
use crate::rauthy_config::check_table_empty;
use futures_util::future::BoxFuture;
use rauthy_error::ErrorResponse;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Duration;

/// Hiqlite has no settings of its own here: its config is `[cluster]` itself, parsed together
/// with the database. `[cluster.hiqlite]` must be empty.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the signature of every backend's `parse_config`"
)]
pub(crate) fn parse_config(section: toml::Table) -> Box<dyn BackendConfig> {
    check_table_empty(&section, "cluster.hiqlite");
    Box::new(HiqliteConfig)
}

#[derive(Debug)]
struct HiqliteConfig;

impl BackendConfig for HiqliteConfig {
    fn name(&self) -> &'static str {
        "hiqlite"
    }

    fn needs_hiqlite(&self) -> bool {
        true
    }

    fn start<'a>(
        &'a self,
        _ctx: &'a StartCtx<'a>,
    ) -> BoxFuture<'a, Result<CacheClient, ErrorResponse>> {
        Box::pin(async move {
            tracing::info!("Using Hiqlite cache backend");
            Ok(CacheClient::Hiqlite(Box::new(HiqliteCache(DB::hql()))))
        })
    }
}

/// The hiqlite cache. The client is shared with the hiqlite database, see `DB::hql()`.
pub struct HiqliteCache(pub(crate) &'static hiqlite::Client);

impl KVCache for HiqliteCache {
    async fn raw_get(&self, cache: Cache, key: String) -> Result<Option<Vec<u8>>, ErrorResponse> {
        Ok(self.0.get_bytes(cache, key).await?)
    }

    async fn raw_put(
        &self,
        cache: Cache,
        key: Cow<'static, str>,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> Result<(), ErrorResponse> {
        Ok(self.0.put_bytes(cache, key, value, ttl).await?)
    }

    async fn raw_get_remove(
        &self,
        cache: Cache,
        key: Cow<'static, str>,
    ) -> Result<Option<Vec<u8>>, ErrorResponse> {
        Ok(self.0.get_remove_bytes(cache, key).await?)
    }

    async fn raw_delete(&self, cache: Cache, key: Cow<'static, str>) -> Result<(), ErrorResponse> {
        Ok(self.0.delete(cache, key).await?)
    }

    async fn raw_counter_get(
        &self,
        cache: Cache,
        key: Cow<'static, str>,
    ) -> Result<Option<i64>, ErrorResponse> {
        Ok(self.0.counter_get(cache, key).await?)
    }

    async fn raw_counter_add(
        &self,
        cache: Cache,
        key: Cow<'static, str>,
        value: i64,
    ) -> Result<i64, ErrorResponse> {
        Ok(self.0.counter_add(cache, key, value).await?)
    }

    async fn raw_counter_del(
        &self,
        cache: Cache,
        key: Cow<'static, str>,
    ) -> Result<(), ErrorResponse> {
        Ok(self.0.counter_del(cache, key).await?)
    }

    async fn clear_cache(&self, cache: Cache) -> Result<(), ErrorResponse> {
        Ok(self.0.clear_cache(cache).await?)
    }

    async fn clear_cache_all(&self) -> Result<(), ErrorResponse> {
        Ok(self.0.clear_cache_all().await?)
    }

    async fn is_healthy_cache(&self) -> Result<(), ErrorResponse> {
        Ok(self.0.is_healthy_cache().await?)
    }

    async fn get_snapshot<V: DecodeValue>(
        &self,
        cache: Cache,
    ) -> Result<BTreeMap<String, V>, ErrorResponse> {
        Ok(self.0.get_snapshot(cache).await?)
    }
}

/// Payloads use hiqlite's own encoding (bincode), unchanged on the wire.
impl ClusterBus for HiqliteCache {
    async fn notify<P: EncodeValue>(&self, payload: &P) -> Result<(), ErrorResponse> {
        Ok(self.0.notify(payload).await?)
    }

    async fn listen<T: DecodeValue>(&self) -> Result<T, ErrorResponse> {
        Ok(self.0.listen::<T>().await?)
    }

    fn is_leader(&self) -> impl Future<Output = bool> + Send {
        std::future::ready(self.0.is_leader_cache())
    }

    // `release_leader`: the default no-op, hiqlite hands over leadership as part of its shutdown.

    async fn wait_for_cluster_sync_timeout(&self, timeout: Duration) -> Result<(), ErrorResponse> {
        Ok(self.0.wait_for_cluster_sync_timeout(timeout).await?)
    }
}
