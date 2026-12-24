use crate::sleep_schedule_next;
use rauthy_data::ipgeo::{ip2location, maxmind};
use rauthy_data::rauthy_config::RauthyConfig;
use std::str::FromStr;
use tracing::{error, info};

pub async fn update_ip_geo_db() {
    if ip2location::auto_update_enabled() {
        let schedule = cron::Schedule::from_str(
            RauthyConfig::get()
                .vars
                .geo
                .ip2location_update_cron
                .as_ref(),
        )
        .unwrap();
        loop {
            sleep_schedule_next(&schedule).await;

            if let Err(err) = ip2location::update_db().await {
                error!(?err, "Updating IP2Location IP Geo DB");
            }
        }
    }

    let geo = &RauthyConfig::get().vars.geo;
    // If an explicit `db_type` selects IP2Location, Maxmind is not used.
    let maxmind_selected = !matches!(
        geo.db_type.as_deref(),
        Some("ip2location_lite" | "ip2location")
    );
    if !maxmind_selected || geo.maxmind_account_id.is_none() || geo.maxmind_license_key.is_none() {
        info!("No MaxMind IpGeo DB configured - not starting Update Cron Scheduler");
        return;
    }

    let schedule =
        cron::Schedule::from_str(RauthyConfig::get().vars.geo.maxmind_update_cron.as_ref())
            .unwrap();
    loop {
        sleep_schedule_next(&schedule).await;

        if let Err(err) = maxmind::update_db().await {
            error!(?err, "Updating MaxMind IP Geo DB");
        }
    }
}
