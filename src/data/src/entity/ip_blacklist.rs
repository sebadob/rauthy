use crate::database::{Cache, DB};
use jiff::Timestamp;
use rauthy_error::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Add;
use std::time::Duration;

#[derive(Debug, Serialize, Deserialize)]
pub struct IpBlacklist {
    pub ip: String,
    pub exp: Timestamp,
}

impl IpBlacklist {
    pub async fn put(ip: String, ttl: Duration) -> Result<(), Error> {
        let exp = Timestamp::now().add(ttl);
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

    pub async fn get(ip: String) -> Result<Option<Self>, Error> {
        Ok(DB::hql().get(Cache::IpBlacklist, ip).await?)
    }

    pub async fn get_all() -> Result<BTreeMap<String, Self>, Error> {
        Ok(DB::hql().get_snapshot(Cache::IpBlacklist).await?)
    }

    pub async fn count() -> Result<i64, Error> {
        Ok(DB::hql().cache_len(Cache::IpBlacklist).await? as i64)
    }

    pub async fn delete(ip: String) -> Result<(), Error> {
        DB::hql().delete(Cache::IpBlacklist, ip).await?;
        Ok(())
    }
}
