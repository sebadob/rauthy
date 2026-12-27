use crate::database::DB;
use crate::events::event::{Event, EventLevel, EventType};
use crate::rauthy_config::RauthyConfig;
use chrono::Utc;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::new_store_id;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

pub const MAX_STREAM_SLOT: i64 = 62;

#[derive(Debug, Deserialize)]
pub struct SsfStreamNew {
    pub client_id: String,
    pub push_uri: String,
    pub is_push: bool,
    pub credentials: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct SsfStream {
    pub client_id: String,
    pub slot: i64,
    pub created_at: i64,
    pub push_uri: String,
    pub is_push: bool,
    pub credentials: String,
}

impl SsfStream {
    pub async fn create(input: SsfStreamNew, slot: Option<i64>) -> Result<Self, ErrorResponse> {
        // Serialize slot allocation per client to avoid TOCTOU races between
        // find_free_slot and the INSERT.
        let lock_key = format!("ssf-stream-create:{}", input.client_id);
        let _lock = DB::hql().lock(lock_key).await?;

        let slot = match slot {
            Some(slot) => {
                Self::validate_slot(slot)?;
                slot
            }
            None => Self::find_free_slot(&input.client_id).await?,
        };
        let slf = Self {
            client_id: input.client_id,
            slot,
            created_at: Utc::now().timestamp(),
            push_uri: input.push_uri,
            is_push: input.is_push,
            credentials: input.credentials,
        };
        let sql = sql!(
            r"
INSERT INTO ssf_streams (client_id, slot, created_at, push_uri, is_push, credentials)
VALUES ($1, $2, $3, $4, $5, $6)"
        );
        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        &slf.client_id,
                        slf.slot,
                        slf.created_at,
                        &slf.push_uri,
                        slf.is_push,
                        &slf.credentials
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &slf.client_id,
                    &slf.slot,
                    &slf.created_at,
                    &slf.push_uri,
                    &slf.is_push,
                    &slf.credentials,
                ],
            )
            .await?;
        }

        Self::notify_streams_changed(&slf.client_id).await?;
        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfStream,
            "SELECT * FROM ssf_streams ORDER BY client_id, slot"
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
            SsfStream,
            "SELECT * FROM ssf_streams WHERE client_id = $1 ORDER BY slot"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(client_id)).await?
        } else {
            DB::pg_query(sql, &[&client_id], 16).await?
        };
        Ok(res)
    }

    pub async fn find_by_slot(client_id: &str, slot: i64) -> Result<Option<Self>, ErrorResponse> {
        Self::validate_slot(slot)?;
        let sql = sql_map!(
            SsfStream,
            "SELECT * FROM ssf_streams WHERE client_id = $1 AND slot = $2"
        );
        let res = if is_hiqlite() {
            DB::hql()
                .query_map_optional(sql, params!(client_id, slot))
                .await?
        } else {
            DB::pg_query_opt(sql, &[&client_id, &slot]).await?
        };
        Ok(res)
    }

    pub async fn delete(client_id: &str, slot: i64) -> Result<(), ErrorResponse> {
        let bit = Self::bit(slot)?;
        let update_sql = sql!(
            r"
UPDATE ssf_events
SET expected_mask = expected_mask & ~CAST($1 AS BIGINT),
    ack_mask = ack_mask & ~CAST($1 AS BIGINT)
WHERE client_id = $2
  AND EXISTS (
      SELECT 1
      FROM ssf_streams
      WHERE ssf_streams.client_id = $2
        AND ssf_streams.slot = $3
  )"
        );
        let delete_sql = sql!("DELETE FROM ssf_streams WHERE client_id = $1 AND slot = $2");

        if is_hiqlite() {
            for res in DB::hql()
                .txn([
                    (update_sql, params!(bit, client_id, slot)),
                    (delete_sql, params!(client_id, slot)),
                ])
                .await?
            {
                res?;
            }
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;
            let lock_sql =
                "SELECT slot FROM ssf_streams WHERE client_id = $1 AND slot = $2 FOR UPDATE";
            let lock_stmt = txn.prepare_cached(lock_sql).await?;
            txn.query(&lock_stmt, &[&client_id, &slot]).await?;
            DB::pg_txn_append(&txn, update_sql, &[&bit, &client_id, &slot]).await?;
            DB::pg_txn_append(&txn, delete_sql, &[&client_id, &slot]).await?;
            txn.commit().await?;
        }

        Self::notify_streams_changed(client_id).await?;
        Ok(())
    }

    async fn find_free_slot(client_id: &str) -> Result<i64, ErrorResponse> {
        let streams = Self::find_for_client(client_id).await?;
        for slot in 0..=MAX_STREAM_SLOT {
            if !streams.iter().any(|stream| stream.slot == slot) {
                return Ok(slot);
            }
        }
        Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("no free SSF stream slot for client {client_id}"),
        ))
    }

    fn validate_slot(slot: i64) -> Result<(), ErrorResponse> {
        if !(0..=MAX_STREAM_SLOT).contains(&slot) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("SSF stream slot must be between 0 and {MAX_STREAM_SLOT}, got {slot}"),
            ));
        }
        Ok(())
    }

    fn bit(slot: i64) -> Result<i64, ErrorResponse> {
        Self::validate_slot(slot)?;
        Ok(1_i64 << slot)
    }

    async fn notify_streams_changed(client_id: &str) -> Result<(), ErrorResponse> {
        if !RauthyConfig::get().vars.ssf.enable {
            return Ok(());
        }
        // Send an Event with a special type via Hiqlite notify so all actors
        // in the cluster reconcile immediately. The listener keeps the `Event`
        // type (bincode-compatible), so old Raft log entries replay without
        // issues. The cluster_listener routes ClientSsfUpdate events to the
        // SSF actor instead of the regular event router.
        let event = Event {
            id: new_store_id(),
            timestamp: Utc::now().timestamp(),
            level: EventLevel::Info,
            typ: EventType::ClientSsfUpdate,
            ip: None,
            data: None,
            text: Some(client_id.to_string()),
        };
        DB::hql().notify(&event).await?;
        Ok(())
    }
}
