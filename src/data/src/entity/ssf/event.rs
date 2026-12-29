use super::stream::{SINGLE_STREAM_SLOT, SsfStream};
use crate::database::DB;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub enum SsfActorMsg {
    Event {
        event: SsfEvent,
    },
    SyncStreams {
        client_id: String,
        ack: Option<flume::Sender<Result<Option<SsfStream>, ErrorResponse>>>,
    },
}

static SSF_ACTOR_TX: OnceLock<flume::Sender<SsfActorMsg>> = OnceLock::new();

/// Initializes the SSF actor channel during startup.
pub fn init_ssf_actor(tx: flume::Sender<SsfActorMsg>) {
    if SSF_ACTOR_TX.set(tx).is_err() {
        panic!("SSF actor channel was initialized twice");
    }
}

/// Returns whether the SSF actor channel was initialized during startup.
#[must_use]
pub fn is_ssf_actor_active() -> bool {
    SSF_ACTOR_TX.get().is_some()
}

pub(crate) async fn send_ssf_actor_msg(msg: SsfActorMsg) -> Result<(), ErrorResponse> {
    let tx = SSF_ACTOR_TX.get().ok_or_else(|| {
        ErrorResponse::new(ErrorResponseType::Disabled, "SSF actor is not active")
    })?;
    tx.send_async(msg).await.map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Cannot send local SSF trigger: {err}"),
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SsfDeliveryStatus {
    Pending,
    Delivered,
    Dropped,
}

impl SsfDeliveryStatus {
    #[must_use]
    pub fn value(self) -> i32 {
        match self {
            Self::Pending => 0,
            Self::Delivered => 1,
            Self::Dropped => 2,
        }
    }
}

impl From<i32> for SsfDeliveryStatus {
    fn from(value: i32) -> Self {
        match value {
            0 => Self::Pending,
            1 => Self::Delivered,
            2 => Self::Dropped,
            value => panic!("Invalid SSF delivery status in DB: {value}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsfDeliveryFailure {
    Retry { next_attempt_at: i64 },
    Drop,
}

#[derive(Debug, Deserialize)]
pub struct SsfEventNew {
    pub client_id: String,
    /// JSON serialization of the unsigned `rauthy_jwt::ssf::SsfSet` claims.
    pub payload: String,
    pub jti: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct SsfEvent {
    pub jti: String,
    pub client_id: String,
    pub created_at: i64,
    pub expected_mask: i64,
    pub ack_mask: i64,
    pub payload: String,
    pub set_token: Option<String>,
    pub delivery_attempts: i64,
    pub next_attempt_at: i64,
    pub last_error: Option<String>,
    #[column(from_i32)]
    pub delivery_status: SsfDeliveryStatus,
}

impl SsfEvent {
    /// Persists a finished SSF event and notifies the local actor.
    ///
    /// # Errors
    ///
    /// Returns an error when the actor is inactive, persistence fails, or notification fails.
    pub async fn emit(input: SsfEventNew, expected_mask: i64) -> Result<Self, ErrorResponse> {
        if !is_ssf_actor_active() {
            return Err(ErrorResponse::new(
                ErrorResponseType::Disabled,
                "SSF actor is not active",
            ));
        }
        let event = Self::insert(input, expected_mask).await?;
        send_ssf_actor_msg(SsfActorMsg::Event {
            event: event.clone(),
        })
        .await?;
        Ok(event)
    }

    pub async fn insert(input: SsfEventNew, expected_mask: i64) -> Result<Self, ErrorResponse> {
        let SsfEventNew {
            client_id,
            payload,
            jti,
        } = input;
        let jti = jti.unwrap_or_else(rauthy_common::utils::new_store_id);
        let created_at = Timestamp::now().as_second();
        let ack_mask = 0_i64;
        let delivery_status = if expected_mask == 0 {
            SsfDeliveryStatus::Dropped
        } else {
            SsfDeliveryStatus::Pending
        };
        let status = delivery_status.value();
        let sql = sql!(
            r"
INSERT INTO ssf_events (jti, client_id, created_at, expected_mask, ack_mask, payload, delivery_status)
VALUES ($1, $2, $3, $4, $5, $6, $7)"
        );
        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        &jti,
                        &client_id,
                        created_at,
                        expected_mask,
                        ack_mask,
                        &payload,
                        status
                    ),
                )
                .await?
        } else {
            DB::pg_execute(
                sql,
                &[
                    &jti,
                    &client_id,
                    &created_at,
                    &expected_mask,
                    &ack_mask,
                    &payload,
                    &status,
                ],
            )
            .await?
        };
        Self::find_after_update(&jti, rows_affected).await
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events ORDER BY created_at, jti"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 16).await?
        };
        Ok(res)
    }

    pub async fn find_for_client(client_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events WHERE client_id = $1 ORDER BY created_at, jti"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(client_id)).await?
        } else {
            DB::pg_query(sql, &[&client_id], 16).await?
        };
        Ok(res)
    }

    /// Finds pending events that still have unacknowledged delivery bits.
    pub async fn find_unacked() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events WHERE delivery_status = 0 \
             AND (ack_mask & expected_mask) <> expected_mask ORDER BY created_at, jti"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 16).await?
        };
        Ok(res)
    }

    /// Finds pending events for one client in creation order.
    pub async fn find_unacked_for_client(client_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events WHERE client_id = $1 AND delivery_status = 0 \
             AND (ack_mask & expected_mask) <> expected_mask ORDER BY created_at, jti"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(client_id)).await?
        } else {
            DB::pg_query(sql, &[&client_id], 16).await?
        };
        Ok(res)
    }

    pub async fn find_by_jti(jti: &str) -> Result<Option<Self>, ErrorResponse> {
        let sql = sql_map!(SsfEvent, "SELECT * FROM ssf_events WHERE jti = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_optional(sql, params!(jti)).await?
        } else {
            DB::pg_query_opt(sql, &[&jti]).await?
        };
        Ok(res)
    }

    /// Stores the signed SET once and returns the row with the winning token.
    pub async fn store_set_token(jti: &str, token: String) -> Result<Self, ErrorResponse> {
        let sql = sql!(
            r"
UPDATE ssf_events
SET set_token = COALESCE(set_token, $1)
WHERE jti = $2"
        );
        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(token, jti)).await?
        } else {
            DB::pg_execute(sql, &[&token, &jti]).await?
        };
        Self::find_after_update(jti, rows_affected).await
    }

    async fn find_after_update(jti: &str, rows_affected: usize) -> Result<Self, ErrorResponse> {
        if rows_affected == 0 {
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                format!("SSF event {jti} was not updated"),
            ));
        }
        Self::find_by_jti(jti).await?.ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::NotFound,
                format!("SSF event {jti} disappeared after update"),
            )
        })
    }

    pub async fn ack_poll(jti: &str) -> Result<Self, ErrorResponse> {
        let slot = SINGLE_STREAM_SLOT;
        let bit = 1_i64 << slot;
        let sql = sql!(
            r"
UPDATE ssf_events
SET ack_mask = ack_mask | $1,
    delivery_status = 1,
    next_attempt_at = 0,
    last_error = NULL
WHERE jti = $2
  AND ($1 & expected_mask) = $1
  AND delivery_status <> 2
  AND EXISTS (
      SELECT 1
      FROM ssf_streams
      WHERE ssf_streams.client_id = ssf_events.client_id
        AND ssf_streams.slot = $3
        AND NOT ssf_streams.is_push
  )"
        );
        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(bit, jti, slot)).await?
        } else {
            DB::pg_execute(sql, &[&bit, &jti, &slot]).await?
        };
        Self::find_after_update(jti, rows_affected).await
    }

    pub async fn ack_push(jti: &str, push_mask: i64) -> Result<Self, ErrorResponse> {
        let sql = sql!(
            r"
UPDATE ssf_events
SET ack_mask = ack_mask | $1,
    delivery_status = 1,
    next_attempt_at = 0,
    last_error = NULL
WHERE jti = $2
  AND ($1 & expected_mask) = $1
  AND delivery_status <> 2"
        );
        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(push_mask, jti)).await?
        } else {
            DB::pg_execute(sql, &[&push_mask, &jti]).await?
        };
        Self::find_after_update(jti, rows_affected).await
    }

    /// Records a failed attempt and either schedules a retry or drops the event.
    pub async fn record_delivery_failure(
        jti: &str,
        failure: SsfDeliveryFailure,
        error: String,
    ) -> Result<Self, ErrorResponse> {
        let (status, next_attempt_at) = match failure {
            SsfDeliveryFailure::Retry { next_attempt_at } => {
                (SsfDeliveryStatus::Pending, next_attempt_at)
            }
            SsfDeliveryFailure::Drop => (SsfDeliveryStatus::Dropped, 0),
        };
        let status = status.value();
        let sql = sql!(
            r"
UPDATE ssf_events
SET delivery_attempts = delivery_attempts + 1,
    next_attempt_at = $1,
    last_error = $2,
    delivery_status = $3
WHERE jti = $4
  AND delivery_status = 0"
        );
        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(next_attempt_at, error, status, jti))
                .await?
        } else {
            DB::pg_execute(sql, &[&next_attempt_at, &error, &status, &jti]).await?
        };
        Self::find_after_update(jti, rows_affected).await
    }

    pub async fn is_fully_acked(jti: &str) -> Result<bool, ErrorResponse> {
        let sql = sql!(
            r"
SELECT CAST(CASE
    WHEN delivery_status = 1
         AND (ack_mask & expected_mask) = expected_mask THEN 1
    ELSE 0
END AS BIGINT) AS fully_acked
FROM ssf_events
WHERE jti = $1"
        );
        let fully_acked: i64 = if is_hiqlite() {
            DB::hql()
                .query_raw_one(sql, params!(jti))
                .await?
                .get("fully_acked")
        } else {
            DB::pg_query_one_row(sql, &[&jti]).await?.get("fully_acked")
        };
        Ok(fully_acked == 1)
    }

    pub async fn sweep_for_client(
        client_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), ErrorResponse> {
        let delete_sql = sql!(
            r"
DELETE FROM ssf_events
WHERE client_id = $1 AND (
    delivery_status = 2 OR
    (delivery_status = 1 AND (ack_mask & expected_mask) = expected_mask)
)
RETURNING jti"
        );
        let deleted = if is_hiqlite() {
            let rows = DB::hql()
                .execute_returning(delete_sql, params!(client_id))
                .await?;
            let mut deleted = Vec::with_capacity(rows.len());
            for row in rows {
                deleted.push(row?.get("jti"));
            }
            deleted
        } else {
            DB::pg_query_rows(delete_sql, &[&client_id], 16)
                .await?
                .into_iter()
                .map(|row| row.get("jti"))
                .collect()
        };

        let remaining_sql = sql!(
            r"
SELECT jti
FROM ssf_events
WHERE client_id = $1 AND delivery_status = 0"
        );
        let remaining = if is_hiqlite() {
            let rows = DB::hql()
                .query_raw(remaining_sql, params!(client_id))
                .await?;
            let mut remaining = Vec::with_capacity(rows.len());
            for mut row in rows {
                remaining.push(row.get("jti"));
            }
            remaining
        } else {
            DB::pg_query_rows(remaining_sql, &[&client_id], 16)
                .await?
                .into_iter()
                .map(|row| row.get("jti"))
                .collect()
        };
        Ok((deleted, remaining))
    }
}
