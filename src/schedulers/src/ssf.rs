use hiqlite::macros::params;
use rauthy_common::is_hiqlite;
use rauthy_data::database::DB;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use tokio::time;
use tracing::{debug, error};

pub async fn ssf_cleanup() {
    let mut interval = time::interval(RauthyConfig::get().vars.ssf.sweep_interval);
    loop {
        interval.tick().await;
        if !RauthyConfig::get().vars.ssf.enable {
            continue;
        }
        if !DB::hql().is_leader_cache() {
            debug!("Running HA mode without being the leader - skipping SSF cleanup scheduler");
            continue;
        }

        let sql = "DELETE FROM ssf_events WHERE (ack_mask & expected_mask) = expected_mask";
        let res = if is_hiqlite() {
            DB::hql()
                .execute(sql, params!())
                .await
                .map_err(ErrorResponse::from)
        } else {
            DB::pg_execute(sql, &[]).await
        };
        match res {
            Ok(rows_affected) => {
                debug!(rows_affected, "Deleted fully-acked SSF events");
            }
            Err(err) => error!(?err, "SSF event cleanup"),
        }
    }
}
