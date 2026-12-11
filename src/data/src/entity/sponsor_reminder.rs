use crate::database::DB;
use crate::entity::config::ConfigEntity;
use hiqlite::macros::{params, sql, sql_map};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{deserialize, serialize};
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};
use tracing::error;

/// Records when the yearly sponsor reminder was last sent.
#[derive(Debug, Serialize, Deserialize)]
pub struct SponsorReminder {
    pub timestamp: i64,
}

impl SponsorReminder {
    /// Returns the unix timestamp of the last sent sponsor reminder (if any)
    pub async fn find() -> Option<i64> {
        let sql = sql_map!(
            ConfigEntity,
            "SELECT * FROM config WHERE id = 'sponsor_reminder'"
        );
        let config: Option<ConfigEntity> = if is_hiqlite() {
            DB::hql()
                .query_map_optional(sql, params!())
                .await
                .inspect_err(|err| error!(?err, "Reading the sponsor reminder failed"))
                .ok()
                .flatten()
        } else {
            DB::pg_query_opt(sql, &[])
                .await
                .inspect_err(|err| error!(?err, "Reading the sponsor reminder failed"))
                .ok()
                .flatten()
        };
        let config = config?;
        deserialize::<SponsorReminder>(&config.data)
            .inspect_err(|err| error!(?err, "Deserializing the sponsor reminder failed"))
            .ok()
            .map(|slf| slf.timestamp)
    }

    pub async fn upsert(timestamp: i64) -> Result<(), ErrorResponse> {
        let data = serialize(&Self { timestamp })?;

        let sql = sql!(
            r"
INSERT INTO config (id, data)
VALUES ('sponsor_reminder', $1)
ON CONFLICT(id)
DO UPDATE SET data = $1"
        );

        if is_hiqlite() {
            DB::hql().execute(sql, params!(data)).await?;
        } else {
            DB::pg_execute(sql, &[&data]).await?;
        }

        Ok(())
    }
}
