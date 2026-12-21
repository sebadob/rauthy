use chrono::Utc;
use hiqlite::macros::params;
use rauthy_common::is_hiqlite;
use rauthy_data::cache::Cache;
use rauthy_data::database::DB;
use rauthy_data::rauthy_config::RauthyConfig;
use std::ops::Sub;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error};

/// Cleans up all Events that exceed the configured EVENT_CLEANUP_THRESHOLD
pub async fn events_cleanup() {
    let mut interval = tokio::time::interval(Duration::from_hours(1));

    loop {
        interval.tick().await;

        if !Cache::is_leader() {
            debug!("Running HA mode without being the leader - skipping events_cleanup scheduler");
            continue;
        }

        debug!("Running events_cleanup scheduler");

        let threshold = Utc::now()
            .sub(RauthyConfig::get().vars.events.cleanup_threshold)
            .timestamp_millis();

        let sql = "DELETE FROM events WHERE timestamp < $1";
        if is_hiqlite() {
            let res = DB::hql().execute(sql, params!(threshold)).await;
            match res {
                Ok(rows_affected) => {
                    debug!("Cleaned up {rows_affected} expired events");
                }
                Err(err) => error!(?err, "Events cleanup"),
            }
        } else {
            let res = DB::pg_execute(sql, &[&threshold]).await;
            match res {
                Ok(rows_affected) => {
                    debug!("Cleaned up {rows_affected} expired events");
                }
                Err(err) => error!(?err, "Events cleanup"),
            }
        }

        // For some reason, the interval could `.tick()` multiple times,
        // if it finished too quickly.
        time::sleep(Duration::from_secs(3)).await;
    }
}
