use hiqlite::macros::params;
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_data::database::DB;
use std::ops::Sub;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error};

/// Cleans up fully expired devices. These need to do a full re-authentication anyway.
/// All devices that are expired for at least 1 day will be removed.
pub async fn devices_cleanup() {
    let mut interval = tokio::time::interval(Duration::from_hours(24));

    loop {
        interval.tick().await;

        if !DB::hql().is_leader_cache() {
            debug!("Running HA mode without being the leader - skipping devices_cleanup scheduler");
            continue;
        }

        debug!("Running devices_cleanup scheduler");

        let threshold = Timestamp::now()
            .sub(jiff::SignedDuration::from_hours(24))
            .as_second();
        let sql = r"
DELETE FROM devices
WHERE access_exp < $1
AND (refresh_exp IS NULL OR refresh_exp < $1)";

        if is_hiqlite() {
            let res = DB::hql().execute(sql, params!(threshold)).await;
            match res {
                Ok(rows_affected) => {
                    debug!("Cleaned up {rows_affected} expired devices");
                }
                Err(err) => {
                    error!(?err, "devices_cleanup");
                }
            }
        } else {
            let res = DB::pg_execute(sql, &[&threshold]).await;
            match res {
                Ok(rows_affected) => {
                    debug!("Cleaned up {rows_affected} expired devices");
                }
                Err(err) => {
                    error!(?err, "devices_cleanup");
                }
            }
        }

        // For some reason, the interval could `.tick()` multiple times,
        // if it finished too quickly.
        time::sleep(Duration::from_secs(3)).await;
    }
}
