//! Thin wrapper making the hiqlite cache a [`CacheBackend`](super::CacheBackend). Errors map via
//! rauthy-error's `From<hiqlite::Error>`.

use super::{
    BackendConfig, CacheClient, CacheKey, ClusterBus, DecodeValue, EncodeValue, KVCache, StartCtx,
};
use crate::cache::Cache;
use crate::database::DB;
use crate::rauthy_config::check_table_empty;
use futures_util::TryFutureExt;
use futures_util::future::BoxFuture;
use rauthy_error::ErrorResponse;
use std::collections::BTreeMap;
use std::time::Duration;

/// `cache.backend = "hiqlite"`, also the name of its `[cache.hiqlite]` section and its feature
/// `cache_be_hiqlite`.
pub(crate) const NAME: &str = "hiqlite";

/// Hiqlite has no settings of its own here: its config is `[cluster]` itself, parsed together
/// with the database. `[cache.hiqlite]` must be empty.
#[expect(
    clippy::needless_pass_by_value,
    reason = "the signature of every backend's `parse_config`"
)]
pub(crate) fn parse_config(section: toml::Table) -> Box<dyn BackendConfig> {
    check_table_empty(&section, "cache.hiqlite");
    Box::new(HiqliteConfig)
}

#[derive(Debug)]
struct HiqliteConfig;

impl BackendConfig for HiqliteConfig {
    fn name(&self) -> &'static str {
        NAME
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
            Ok(CacheClient::Hiqlite(Backend(DB::hql())))
        })
    }
}

/// The hiqlite cache. The client is shared with the hiqlite database, see `DB::hql()`.
pub struct Backend(pub(crate) &'static hiqlite::Client);

impl KVCache for Backend {
    fn raw_get<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<bytes::Bytes>, ErrorResponse>> + Send {
        self.0
            .get_bytes(cache, key.into_string())
            .map_ok(|v| v.map(bytes::Bytes::from))
            .map_err(ErrorResponse::from)
    }

    fn raw_put<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
        value: Vec<u8>,
        ttl: Option<i64>,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.0
            .put_bytes(cache, key.into_string(), value, ttl)
            .map_err(ErrorResponse::from)
    }

    fn raw_get_remove<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<bytes::Bytes>, ErrorResponse>> + Send {
        self.0
            .get_remove_bytes(cache, key.into_string())
            .map_ok(|v| v.map(bytes::Bytes::from))
            .map_err(ErrorResponse::from)
    }

    fn raw_delete<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.0
            .delete(cache, key.into_string())
            .map_err(ErrorResponse::from)
    }

    fn raw_counter_get<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<Option<i64>, ErrorResponse>> + Send {
        self.0
            .counter_get(cache, key.into_string())
            .map_err(ErrorResponse::from)
    }

    fn raw_counter_add<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
        value: i64,
    ) -> impl Future<Output = Result<i64, ErrorResponse>> + Send {
        self.0
            .counter_add(cache, key.into_string(), value)
            .map_err(ErrorResponse::from)
    }

    fn raw_counter_del<K: CacheKey>(
        &self,
        cache: Cache,
        key: K,
    ) -> impl Future<Output = Result<(), ErrorResponse>> + Send {
        self.0
            .counter_del(cache, key.into_string())
            .map_err(ErrorResponse::from)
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
impl ClusterBus for Backend {
    async fn notify<P: EncodeValue>(&self, payload: &P) -> Result<(), ErrorResponse> {
        Ok(self.0.notify(payload).await?)
    }

    async fn listen<T: DecodeValue>(&self) -> Result<T, ErrorResponse> {
        Ok(self.0.listen::<T>().await?)
    }

    fn is_leader(&self) -> bool {
        self.0.is_leader_cache()
    }

    async fn wait_for_cluster_sync_timeout(&self, timeout: Duration) -> Result<(), ErrorResponse> {
        Ok(self.0.wait_for_cluster_sync_timeout(timeout).await?)
    }
}
