use hiqlite::macros::params;
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_data::database::DB;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use tokio::time;
use tracing::{debug, error};

/// Pending events older than seven days are dropped before terminal cleanup.
const EVENT_RETENTION_SECS: i64 = 7 * 24 * 60 * 60;

pub async fn ssf_cleanup() {
    let mut interval = time::interval(RauthyConfig::get().vars.ssf.sweep_interval);
    loop {
        interval.tick().await;
        if !DB::hql().is_leader_cache() {
            debug!("Running HA mode without being the leader - skipping SSF cleanup scheduler");
            continue;
        }

        let retention_cutoff = Timestamp::now()
            .as_second()
            .saturating_sub(EVENT_RETENTION_SECS);
        let expire_sql = "UPDATE ssf_events \
                          SET delivery_status = 2, next_attempt_at = 0, \
                              last_error = 'SSF event retention expired' \
                          WHERE delivery_status = 0 AND created_at < $1";
        let res = if is_hiqlite() {
            DB::hql()
                .execute(expire_sql, params!(retention_cutoff))
                .await
                .map_err(ErrorResponse::from)
        } else {
            DB::pg_execute(expire_sql, &[&retention_cutoff]).await
        };
        if let Err(err) = res {
            error!(?err, "SSF event retention update");
        }

        let sql = "DELETE FROM ssf_events WHERE delivery_status = 2 OR \
                   (delivery_status = 1 AND \
                    (ack_mask & expected_mask) = expected_mask)";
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
                debug!(rows_affected, "Deleted terminal SSF events");
            }
            Err(err) => error!(?err, "SSF event cleanup"),
        }
    }
}
