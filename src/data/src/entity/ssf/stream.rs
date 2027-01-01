use crate::database::DB;
use crate::events::event::{Event, EventLevel, EventType};
use cryptr::{EncKeys, EncValue};
use hiqlite::macros::{SqlShape, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_common::utils::new_store_id;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

/// The slot is always 0 since each client has at most one SSF stream.
pub const SINGLE_STREAM_SLOT: i64 = 0;

#[derive(Deserialize)]
pub struct SsfStreamNew {
    pub client_id: String,
    pub push_uri: String,
    pub is_push: bool,
    pub credentials: String,
}

#[derive(Clone, Serialize, Deserialize, SqlShape)]
pub struct SsfStream {
    pub client_id: String,
    pub slot: i64,
    pub created_at: i64,
    pub push_uri: String,
    pub is_push: bool,
    /// Admin client responses include the decrypted value deliberately. Actor and DEV state do
    /// not.
    #[serde(default, skip_serializing)]
    pub credentials: String,
}

impl std::fmt::Debug for SsfStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SsfStream")
            .field("client_id", &self.client_id)
            .field("slot", &self.slot)
            .field("created_at", &self.created_at)
            .field("push_uri", &self.push_uri)
            .field("is_push", &self.is_push)
            .field("credentials", &"<hidden>")
            .finish()
    }
}

impl From<&mut hiqlite::Row<'_>> for SsfStream {
    fn from(row: &mut hiqlite::Row) -> Self {
        let credentials = Self::decrypt_credentials(row.get("credentials"))
            .expect("Column ssf_streams.credentials corrupted");
        Self {
            client_id: row.get("client_id"),
            slot: row.get("slot"),
            created_at: row.get("created_at"),
            push_uri: row.get("push_uri"),
            is_push: row.get("is_push"),
            credentials,
        }
    }
}

impl From<tokio_postgres::Row> for SsfStream {
    fn from(row: tokio_postgres::Row) -> Self {
        let credentials = Self::decrypt_credentials(row.get("credentials"))
            .expect("Column ssf_streams.credentials corrupted");
        Self {
            client_id: row.get("client_id"),
            slot: row.get("slot"),
            created_at: row.get("created_at"),
            push_uri: row.get("push_uri"),
            is_push: row.get("is_push"),
            credentials,
        }
    }
}

impl SsfStream {
    /// Creates a new SSF stream for a client. Fails if a stream already exists.
    pub async fn create(input: SsfStreamNew) -> Result<Self, ErrorResponse> {
        // Serialize creation per client to avoid TOCTOU races.
        let lock_key = format!("ssf-stream-write:{}", input.client_id);
        let _lock = DB::hql().lock(lock_key).await?;

        // Fail if a stream already exists for this client
        if Self::find_for_client(&input.client_id).await?.is_some() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("SSF stream already exists for client {}", input.client_id),
            ));
        }

        let credentials_encrypted = encrypt_credentials(
            input.credentials.as_bytes(),
            &EncKeys::get_static().enc_key_active,
        )?;
        let slf = Self {
            client_id: input.client_id,
            slot: SINGLE_STREAM_SLOT,
            created_at: Timestamp::now().as_second(),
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
                        credentials_encrypted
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
                    &credentials_encrypted,
                ],
            )
            .await?;
        }

        Self::notify_streams_changed(&slf.client_id).await?;
        Ok(slf)
    }

    /// Creates or updates the single SSF stream for a client.
    pub async fn upsert(input: SsfStreamNew) -> Result<Self, ErrorResponse> {
        let key_id = &EncKeys::get_static().enc_key_active;
        Self::upsert_with_key_id(input, key_id).await
    }

    /// Creates or updates the single SSF stream using a specific encryption key.
    pub async fn upsert_with_key_id(
        input: SsfStreamNew,
        key_id: &str,
    ) -> Result<Self, ErrorResponse> {
        let lock_key = format!("ssf-stream-write:{}", input.client_id);
        let _lock = DB::hql().lock(lock_key).await?;

        let credentials_encrypted = encrypt_credentials(input.credentials.as_bytes(), key_id)?;
        let slf = Self {
            client_id: input.client_id,
            slot: SINGLE_STREAM_SLOT,
            created_at: Timestamp::now().as_second(),
            push_uri: input.push_uri,
            is_push: input.is_push,
            credentials: input.credentials,
        };
        let sql = sql!(
            r"
INSERT INTO ssf_streams (client_id, slot, created_at, push_uri, is_push, credentials)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (client_id) DO UPDATE SET
    slot = EXCLUDED.slot,
    push_uri = EXCLUDED.push_uri,
    is_push = EXCLUDED.is_push,
    credentials = EXCLUDED.credentials
RETURNING *"
        );
        let slf: Self = if is_hiqlite() {
            DB::hql()
                .execute_returning_map_one(
                    sql,
                    params!(
                        &slf.client_id,
                        slf.slot,
                        slf.created_at,
                        &slf.push_uri,
                        slf.is_push,
                        credentials_encrypted
                    ),
                )
                .await?
        } else {
            DB::pg_query_one(
                sql,
                &[
                    &slf.client_id,
                    &slf.slot,
                    &slf.created_at,
                    &slf.push_uri,
                    &slf.is_push,
                    &credentials_encrypted,
                ],
            )
            .await?
        };

        Self::notify_streams_changed(&slf.client_id).await?;
        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(SsfStream, "SELECT * FROM ssf_streams ORDER BY client_id");
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 16).await?
        };
        Ok(res)
    }

    /// Returns the single SSF stream for a client, or `None` if none exists.
    pub async fn find_for_client(client_id: &str) -> Result<Option<Self>, ErrorResponse> {
        let sql = sql_map!(
            SsfStream,
            "SELECT * FROM ssf_streams WHERE client_id = $1 LIMIT 1"
        );
        let res = if is_hiqlite() {
            DB::hql()
                .query_map_optional(sql, params!(client_id))
                .await?
        } else {
            DB::pg_query_opt(sql, &[&client_id]).await?
        };
        Ok(res)
    }

    pub fn decrypt_credentials(encrypted: Vec<u8>) -> Result<String, ErrorResponse> {
        let bytes = EncValue::try_from(encrypted)?.decrypt()?;
        Ok(String::from_utf8_lossy(bytes.as_ref()).to_string())
    }

    /// Deletes the SSF stream for a client.
    pub async fn delete(client_id: &str) -> Result<(), ErrorResponse> {
        let lock_key = format!("ssf-stream-write:{client_id}");
        let _lock = DB::hql().lock(lock_key).await?;
        let bit = 1_i64 << SINGLE_STREAM_SLOT;
        let update_sql = sql!(
            r"
UPDATE ssf_events
SET expected_mask = expected_mask & ~CAST($1 AS BIGINT),
    ack_mask = ack_mask & ~CAST($1 AS BIGINT),
    delivery_status = 2,
    next_attempt_at = 0,
    last_error = COALESCE(last_error, 'SSF stream removed')
WHERE client_id = $2
  AND delivery_status = 0"
        );
        let delete_sql = sql!("DELETE FROM ssf_streams WHERE client_id = $1");

        if is_hiqlite() {
            for res in DB::hql()
                .txn([
                    (update_sql, params!(bit, client_id)),
                    (delete_sql, params!(client_id)),
                ])
                .await?
            {
                res?;
            }
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;
            DB::pg_txn_append(&txn, update_sql, &[&bit, &client_id]).await?;
            DB::pg_txn_append(&txn, delete_sql, &[&client_id]).await?;
            txn.commit().await?;
        }

        Self::notify_streams_changed(client_id).await?;
        Ok(())
    }

    async fn notify_streams_changed(client_id: &str) -> Result<(), ErrorResponse> {
        // Notify all cluster nodes so their SSF actors reconcile immediately.
        // ClientSsfUpdate is a transient sync signal and is not persisted as an audit event.
        let event = Event {
            id: new_store_id(),
            timestamp: Timestamp::now().as_second(),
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

fn encrypt_credentials(credentials: &[u8], key_id: &str) -> Result<Vec<u8>, ErrorResponse> {
    Ok(
        EncValue::encrypt_with_key_id(credentials, key_id.to_string())?
            .into_bytes()
            .to_vec(),
    )
}

#[cfg(test)]
mod tests {
    use super::encrypt_credentials;
    use crate::{TEST_ENC_KEY_ID, TEST_ENC_KEY_ID_ACTIVE, init_test_enc_keys};
    use cryptr::{EncKeys, EncValue};
    use rauthy_error::ErrorResponse;

    #[test]
    fn encrypt_credentials_uses_requested_key() -> Result<(), ErrorResponse> {
        init_test_enc_keys();
        assert_eq!(EncKeys::get_static().enc_key_active, TEST_ENC_KEY_ID_ACTIVE);

        let encrypted = encrypt_credentials(b"secret", TEST_ENC_KEY_ID)?;
        let value = EncValue::try_from(encrypted)?;
        assert_eq!(value.header.enc_key_id, TEST_ENC_KEY_ID);
        assert_eq!(
            value.decrypt()?.as_ref(),
            b"secret",
            "credentials must survive re-encryption"
        );
        Ok(())
    }
}
