use super::stream::SINGLE_STREAM_SLOT;
use crate::database::DB;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SsfEventNew {
    pub client_id: String,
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
}

impl SsfEvent {
    pub async fn insert(input: SsfEventNew, expected_mask: i64) -> Result<Self, ErrorResponse> {
        let SsfEventNew {
            client_id,
            payload,
            jti,
        } = input;
        let jti = jti.unwrap_or_else(rauthy_common::utils::new_store_id);
        let created_at = chrono::Utc::now().timestamp();
        let ack_mask = 0_i64;
        let sql = sql!(
            r"
INSERT INTO ssf_events (jti, client_id, created_at, expected_mask, ack_mask, payload)
VALUES ($1, $2, $3, $4, $5, $6)
RETURNING *"
        );
        let slf: Self = if is_hiqlite() {
            DB::hql()
                .execute_returning_map_one(
                    sql,
                    params!(
                        &jti,
                        &client_id,
                        created_at,
                        expected_mask,
                        ack_mask,
                        &payload
                    ),
                )
                .await?
        } else {
            DB::pg_query_one(
                sql,
                &[
                    &jti,
                    &client_id,
                    &created_at,
                    &expected_mask,
                    &ack_mask,
                    &payload,
                ],
            )
            .await?
        };
        Ok(slf)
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

    /// Finds events that still have unacked bits, i.e. `(ack_mask & expected_mask) <>
    /// expected_mask`. Used by the actor's periodic reconcile to only process events that need
    /// attention.
    pub async fn find_unacked() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events WHERE (ack_mask & expected_mask) <> expected_mask \
             ORDER BY created_at, jti"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 16).await?
        };
        Ok(res)
    }

    /// Finds unacknowledged events for one client in creation order.
    pub async fn find_unacked_for_client(client_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfEvent,
            "SELECT * FROM ssf_events WHERE client_id = $1 \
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

    pub async fn ack_poll(jti: &str) -> Result<Self, ErrorResponse> {
        let slot = SINGLE_STREAM_SLOT;
        let bit = 1_i64 << slot;
        let sql = sql!(
            r"
UPDATE ssf_events
SET ack_mask = ack_mask | $1
WHERE jti = $2
  AND ($1 & expected_mask) = $1
  AND EXISTS (
      SELECT 1
      FROM ssf_streams
      WHERE ssf_streams.client_id = ssf_events.client_id
        AND ssf_streams.slot = $3
        AND NOT ssf_streams.is_push
  )
RETURNING *"
        );
        let slf = if is_hiqlite() {
            DB::hql()
                .execute_returning_map_one(sql, params!(bit, jti, slot))
                .await?
        } else {
            DB::pg_query_one(sql, &[&bit, &jti, &slot]).await?
        };
        Ok(slf)
    }

    pub async fn ack_push(jti: &str, push_mask: i64) -> Result<Self, ErrorResponse> {
        let sql = sql!(
            r"
UPDATE ssf_events
SET ack_mask = ack_mask | $1
WHERE jti = $2 AND ($1 & expected_mask) = $1
RETURNING *"
        );
        let slf = if is_hiqlite() {
            DB::hql()
                .execute_returning_map_one(sql, params!(push_mask, jti))
                .await?
        } else {
            DB::pg_query_one(sql, &[&push_mask, &jti]).await?
        };
        Ok(slf)
    }

    pub async fn is_fully_acked(jti: &str) -> Result<bool, ErrorResponse> {
        let sql = sql!(
            r"
SELECT CAST(CASE
    WHEN (ack_mask & expected_mask) = expected_mask THEN 1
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
WHERE client_id = $1 AND (ack_mask & expected_mask) = expected_mask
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
WHERE client_id = $1 AND (ack_mask & expected_mask) <> expected_mask"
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
