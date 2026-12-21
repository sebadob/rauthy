use crate::cache::Cache;
use chrono::{DateTime, Utc};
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
        Cache::delete(Cache::IpBlacklist, ip.clone()).await?;
        Cache::put(Cache::IpBlacklist, ip, &slf, Some(ttl.as_secs() as i64)).await?;

        Ok(())
    }

    pub async fn get(ip: String) -> Result<Option<Self>, ErrorResponse> {
        Cache::get(Cache::IpBlacklist, ip).await
    }

    pub async fn get_all() -> Result<BTreeMap<String, Self>, ErrorResponse> {
        Cache::get_snapshot(Cache::IpBlacklist).await
    }

    pub async fn delete(ip: String) -> Result<(), ErrorResponse> {
        Cache::delete(Cache::IpBlacklist, ip).await?;
        Ok(())
    }
}
