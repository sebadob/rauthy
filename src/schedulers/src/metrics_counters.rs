use hiqlite::macros::{params, sql};
use rauthy_common::constants::{
    IDX_CLIENT_COUNT, IDX_DEVICE_COUNT, IDX_FAILED_BACKCHANNEL_LOGOUT_COUNT,
    IDX_FAILED_SCIM_TASK_COUNT, IDX_GROUP_COUNT, IDX_PAM_GROUP_COUNT, IDX_PAM_HOST_COUNT,
    IDX_PAM_USER_COUNT, IDX_ROLE_COUNT, IDX_SCOPE_COUNT, IDX_USER_COUNT,
};
use rauthy_common::is_hiqlite;
use rauthy_data::database::{Cache, DB};
use std::time::Duration;
use tokio::time;
use tracing::{debug, error};

// Runs one COUNT and resets the matching distributed counter to it, logging rather than failing,
// so a single broken table cannot stop the reconciliation of the rest.
macro_rules! reconcile_counter {
    ($key:expr, $sql:expr) => {{
        let count: Option<i64> = if is_hiqlite() {
            match DB::hql().query_raw($sql, params!()).await {
                Ok(mut rows) => Some(rows.remove(0).get("count")),
                Err(err) => {
                    error!(?err, "COUNT during metrics counter reconciliation");
                    None
                }
            }
        } else {
            match DB::pg_query_rows($sql, &[], 1).await {
                Ok(mut rows) => Some(rows.remove(0).get("count")),
                Err(err) => {
                    error!(?err, "COUNT during metrics counter reconciliation");
                    None
                }
            }
        };
        if let Some(count) = count {
            if let Err(err) = DB::hql().counter_set(Cache::App, $key, count).await {
                error!(?err, "reconciling metrics counter");
            }
        }
    }};
}

/// Resets every `/metrics` entity counter to a fresh COUNT once per minute. The counters are kept
/// fresh by increments on insert and decrements on delete, but a missed event or a batch cleanup
/// would let them drift, which this bounds.
pub async fn reconcile_metrics_counters() {
    let mut interval = tokio::time::interval(Duration::from_secs(60));

    loop {
        interval.tick().await;

        if !DB::hql().is_leader_cache() {
            debug!(
                "Running HA mode without being the leader - skipping reconcile_metrics_counters scheduler"
            );
            continue;
        }

        debug!("Running reconcile_metrics_counters scheduler");

        reconcile_counter!(IDX_USER_COUNT, sql!("SELECT COUNT(*) AS count FROM users"));
        reconcile_counter!(
            IDX_CLIENT_COUNT,
            sql!("SELECT COUNT(*) AS count FROM clients")
        );
        reconcile_counter!(
            IDX_GROUP_COUNT,
            sql!("SELECT COUNT(*) AS count FROM groups")
        );
        reconcile_counter!(IDX_ROLE_COUNT, sql!("SELECT COUNT(*) AS count FROM roles"));
        reconcile_counter!(
            IDX_SCOPE_COUNT,
            sql!("SELECT COUNT(*) AS count FROM scopes")
        );
        reconcile_counter!(
            IDX_DEVICE_COUNT,
            sql!("SELECT COUNT(*) AS count FROM devices")
        );
        reconcile_counter!(
            IDX_PAM_HOST_COUNT,
            sql!("SELECT COUNT(*) AS count FROM pam_hosts")
        );
        reconcile_counter!(
            IDX_PAM_GROUP_COUNT,
            sql!("SELECT COUNT(*) AS count FROM pam_groups")
        );
        reconcile_counter!(
            IDX_PAM_USER_COUNT,
            sql!("SELECT COUNT(*) AS count FROM pam_users")
        );
        reconcile_counter!(
            IDX_FAILED_SCIM_TASK_COUNT,
            sql!("SELECT COUNT(*) AS count FROM failed_scim_tasks")
        );
        reconcile_counter!(
            IDX_FAILED_BACKCHANNEL_LOGOUT_COUNT,
            sql!("SELECT COUNT(*) AS count FROM failed_backchannel_logouts")
        );

        // For some reason, the interval could `.tick()` multiple times,
        // if it finished too quickly.
        time::sleep(Duration::from_secs(3)).await;
    }
}
