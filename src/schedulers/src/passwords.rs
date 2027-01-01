use hiqlite::macros::params;
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_data::database::DB;
use rauthy_data::email::password_reset_info::send_pwd_reset_info;
use rauthy_data::entity::users::User;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::Error;
use std::ops::{Add, Sub};
use std::time::Duration;
use tokio::time;
use tracing::{debug, error, info};

/// Checks soon expiring passwords and notifies the user accordingly.
/// Runs once every night at 04:30.
pub async fn password_expiry_checker() {
    time::sleep(Duration::from_secs(5)).await;
    let mut interval = time::interval(Duration::from_hours(4));

    loop {
        interval.tick().await;

        if !DB::hql().is_leader_cache() {
            debug!(
                "Running HA mode without being the leader - skipping password_expiry_checker scheduler"
            );
            continue;
        }

        debug!("Running password_expiry_checker scheduler");

        if let Err(err) = execute().await {
            error!("Error running password_expiry_checker scheduler: {:?}", err);
        }
    }
}

async fn execute() -> Result<(), Error> {
    let now = Timestamp::now();

    let past = now
        .sub(RauthyConfig::get().vars.email.password_exp)
        .as_second();
    let fut = now
        .add(RauthyConfig::get().vars.email.password_exp)
        .as_second();

    // This query also needs to look into the past just in case we missed
    // a cleanup for `pwd_exp_mails` somewhere.
    let sql = r"
SELECT id, email, given_name, family_name, password, roles, groups, enabled, email_verified,
password_expires, created_at, last_login, last_failed_login, failed_login_attempts, language,
webauthn_user_id, user_expires, picture_id
FROM users
WHERE password_expires <= $1 AND NOT EXISTS (
    SELECT 1 FROM pwd_exp_mails WHERE user_id = id AND mail_sent_ts > $2
)";

    let expiring_users: Result<Vec<User>, Error> = if is_hiqlite() {
        DB::hql()
            .query_as(sql, params!(fut, past))
            .await
            .map_err(Error::from)
    } else {
        DB::pg_query(sql, &[&fut, &past], 0).await
    };

    match expiring_users {
        Ok(users_to_notify) => {
            if !users_to_notify.is_empty() {
                info!("Users about to expire: {:?}", users_to_notify);
                for user in users_to_notify {
                    send_pwd_reset_info(user).await;
                }
            }
        }

        Err(err) => {
            error!("password_expiry_checker error: {}", err.message);
        }
    }

    Ok(())
}
