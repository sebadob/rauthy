use crate::database::{Cache, DB};
use chrono::{DateTime, Utc};
use rauthy_common::constants::{CACHE_TTL_METRICS, IDX_IP_BLACKLIST_COUNT};
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Add;
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize)]
pub struct IpBlacklist {
    pub ip: String,
    pub exp: DateTime<Utc>,
}

impl IpBlacklist {
    pub async fn put(ip: String, ttl: Duration) -> Result<(), ErrorResponse> {
        let exp = Utc::now().add(ttl);
        let slf = Self {
            ip: ip.clone(),
            exp,
        };

        // make sure to reset TTL properly
        DB::hql().delete(Cache::IpBlacklist, ip.clone()).await?;
        DB::hql()
            .put(Cache::IpBlacklist, ip, &slf, Some(ttl.as_secs() as i64))
            .await?;

        Ok(())
    }

    pub async fn get(ip: String) -> Result<Option<Self>, ErrorResponse> {
        Ok(DB::hql().get(Cache::IpBlacklist, ip).await?)
    }

    pub async fn get_all() -> Result<BTreeMap<String, Self>, ErrorResponse> {
        Ok(DB::hql().get_snapshot(Cache::IpBlacklist).await?)
    }

    /// Number of blacklisted IPs, cached on a short TTL so a scrape does not deserialize the
    /// whole map on every request.
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();
        if let Some(count) = client.get(Cache::App, IDX_IP_BLACKLIST_COUNT).await? {
            return Ok(count);
        }
        let all: BTreeMap<String, Self> = DB::hql().get_snapshot(Cache::IpBlacklist).await?;
        let count = all.len() as i64;
        client
            .put(
                Cache::App,
                IDX_IP_BLACKLIST_COUNT,
                &count,
                CACHE_TTL_METRICS,
            )
            .await?;
        Ok(count)
    }

    pub async fn delete(ip: String) -> Result<(), ErrorResponse> {
        DB::hql().delete(Cache::IpBlacklist, ip).await?;
        Ok(())
    }
}
