use crate::sleep_schedule_next;
use chrono::Utc;
use hiqlite::macros::params;
use rauthy_common::constants::{IDX_JWK_KID, IDX_JWKS};
use rauthy_common::is_hiqlite;
use rauthy_data::cache::Cache;
use rauthy_data::database::DB;
use rauthy_data::entity::jwk::{JWKS, Jwk};
use rauthy_data::rauthy_config::RauthyConfig;
use std::collections::HashSet;
use std::ops::Sub;
use std::str::FromStr;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error, info};

/// Auto-Rotates JWKS
pub async fn jwks_auto_rotate() {
    // sec min hour day_of_month month day_of_week year
    let schedule = {
        cron::Schedule::from_str(
            RauthyConfig::get()
                .vars
                .lifetimes
                .jwk_autorotate_cron
                .as_ref(),
        )
        .unwrap()
    };

    loop {
        sleep_schedule_next(&schedule).await;

        if !Cache::is_leader() {
            debug!(
                "Running HA mode without being the leader - skipping jwks_auto_rotate scheduler"
            );
            continue;
        }

        if let Err(err) = JWKS::rotate().await {
            error!("Error during JWKS auto-rotation: {}", err.message);
        }
    }
}

/// Cleans up old / expired JWKSs
pub async fn jwks_cleanup() {
    let mut interval = tokio::time::interval(Duration::from_hours(24));

    loop {
        interval.tick().await;

        if !Cache::is_leader() {
            debug!("Running HA mode without being the leader - skipping jwks_cleanup scheduler");
            continue;
        }

        debug!("Running jwks_cleanup scheduler");

        // clean up all JWKs older than 90 days
        let cleanup_threshold = Utc::now().sub(chrono::Duration::days(90)).timestamp();

        let sql = "SELECT * FROM jwks ORDER BY created_at DESC";
        let res: Result<Vec<Jwk>, String> = if is_hiqlite() {
            DB::hql()
                .query_as(sql, params!())
                .await
                .map_err(|err| err.to_string())
        } else {
            DB::pg_query(sql, &[], 8)
                .await
                .map_err(|err| err.message.to_string())
        };

        let jwks_all = match res {
            Ok(jwks) => jwks,
            Err(err) => {
                error!(?err, "running the jwks_cleanup");
                continue;
            }
        };

        // At this point, the latest / current one will always be the first for each key type.
        // Skip it and check the created timestamps for all following to be older than the max time
        // they could be needed (offline tokens) and delete them.
        let mut found = HashSet::with_capacity(4);
        let mut to_delete: HashSet<String> = HashSet::default();
        for jwk in jwks_all {
            let signature = jwk.signature.to_string();
            if found.contains(&signature) {
                // We already found the first JWK for the current key type -> check created
                // timestamp
                if jwk.created_at < cleanup_threshold {
                    to_delete.insert(jwk.kid);
                }
            } else {
                found.insert(signature);
            }
        }

        // finally, delete all expired JWKs
        let count = to_delete.len();
        let sql = "DELETE FROM jwks WHERE kid = $1";
        let mut deleted_kids: Vec<String> = Vec::with_capacity(count);
        for kid in to_delete {
            let cache_idx = format!("{IDX_JWK_KID}{kid}");

            if is_hiqlite() {
                if let Err(err) = DB::hql().execute(sql, params!(kid)).await {
                    error!(?err, "cannot clean up JWK in jwks_cleanup");
                    continue;
                }
            } else if let Err(err) = DB::pg_execute(sql, &[&kid]).await {
                error!(?err, "cannot clean up JWK in jwks_cleanup");
                continue;
            }

            deleted_kids.push(cache_idx);
        }

        let mut cache_entries: Vec<(Cache, Option<String>)> = deleted_kids
            .into_iter()
            .map(|cache_idx| (Cache::App, Some(cache_idx)))
            .collect();
        if count > 0 {
            // The cached public key set and every cached `/oidc/certs` body are built from every
            // row of the `jwks` table, so they change with these deletes.
            cache_entries.push((Cache::App, Some(IDX_JWKS.to_string())));
            cache_entries.extend(
                JWKS::certs_cache_keys()
                    .into_iter()
                    .map(|key| (Cache::App, Some(key))),
            );
        }
        if let Err(err) = Cache::delete_delayed(cache_entries).await {
            error!(?err, "deleting JWKs from cache");
        }
        if count > 0 {
            info!("Cleaned up old JWKs: {count}");
        }

        // For some reason, the interval could `.tick()` multiple times,
        // if it finished too quickly.
        time::sleep(Duration::from_secs(3)).await;
    }
}
