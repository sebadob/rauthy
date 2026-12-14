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

pub async fn user_login_states_cleanup() {
    let mut interval = tokio::time::interval(Duration::from_hours(8));

    loop {
        interval.tick().await;

        if !Cache::is_leader() {
            debug!(
                "Running HA mode without being the leader - skipping user_login_states_cleanup scheduler"
            );
            continue;
        }

        debug!("Running user_login_states_cleanup scheduler");

        // It makes no sense to keep login states around for longer than the maximum allowed
        // total lifetime for sessions. Adds 1 day of grace time already.
        // `timestamp` is stored in millis.
        let threshold = Utc::now()
            .sub(RauthyConfig::get().vars.lifetimes.session_lifetime)
            .sub(Duration::from_hours(24))
            .timestamp_millis();
        let sql = "DELETE FROM user_login_states WHERE timestamp < $1";

        if is_hiqlite() {
            if let Err(err) = DB::hql().execute(sql, params!(threshold)).await {
                error!(?err, "User Login State Cleanup");
            }
        } else if let Err(err) = DB::pg_execute(sql, &[&threshold]).await {
            error!(?err, "User Login State Cleanup");
        }

        // For some reason, the interval could `.tick()` multiple times,
        // if it finished too quickly.
        time::sleep(Duration::from_secs(3)).await;
    }
}
