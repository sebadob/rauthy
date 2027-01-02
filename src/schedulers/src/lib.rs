// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use jiff::ZonedDateTime;
use std::time::Duration;
use tokio::time;
use tracing::{error, info};
mod app_version;
mod authorized_keys;
mod backchannel_logout;
mod devices;
mod dyn_clients;
mod email_jobs;
mod events;
mod fido_mds;
mod ip_geo_db;
mod issued_tokens;
mod jwks;
mod magic_links;

mod passwords;
mod scim_tasks;
mod sessions;
mod sponsor;
pub mod ssf;
mod tokens;
mod user_login_states;
mod users;

/// Spawn all Rauthy schedulers and periodic tasks
pub fn spawn() {
    info!("Starting schedulers");

    tokio::spawn(authorized_keys::cleanup_authorized_keys());
    tokio::spawn(backchannel_logout::backchannel_logout_retry());
    tokio::spawn(scim_tasks::scim_task_retry());
    tokio::spawn(dyn_clients::dyn_client_cleanup());
    tokio::spawn(email_jobs::orphaned_email_jobs());
    tokio::spawn(events::events_cleanup());
    tokio::spawn(ip_geo_db::update_ip_geo_db());
    tokio::spawn(devices::devices_cleanup());
    tokio::spawn(magic_links::magic_link_cleanup());
    tokio::spawn(tokens::refresh_tokens_cleanup());
    tokio::spawn(user_login_states::user_login_states_cleanup());
    tokio::spawn(sessions::sessions_cleanup());
    tokio::spawn(jwks::jwks_auto_rotate());
    tokio::spawn(jwks::jwks_cleanup());
    tokio::spawn(passwords::password_expiry_checker());
    tokio::spawn(issued_tokens::cleanup_issued_tokens());
    tokio::spawn(users::user_expiry_checker());
    tokio::spawn(app_version::app_version_check());
    tokio::spawn(fido_mds::fido_mds_updater());
    tokio::spawn(sponsor::run_sponsor_reminder());
    tokio::spawn(ssf::ssf_cleanup());
}

/// sleeps until the next scheduled event
pub async fn sleep_schedule_next(schedule: &croner::Cron) {
    // this 10 sec sleep is done to prevent an overlap with the calculation in some cases
    time::sleep(Duration::from_secs(10)).await;

    // in the local time zone of the host
    let now = ZonedDateTime::now();
    let next = match schedule.find_next_occurrence(&now, false) {
        Ok(next) => next,
        Err(err) => {
            error!(
                schedule = schedule.as_str(),
                ?err,
                "cron schedule has no future occurrence - scheduler stops"
            );
            return std::future::pending().await;
        }
    };

    time::sleep(now.duration_until(&next).unsigned_abs()).await;
}
