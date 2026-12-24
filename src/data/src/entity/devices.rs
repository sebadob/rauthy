use crate::database::{Cache, DB};
use crate::entity::clients::Client;
use crate::rauthy_config::RauthyConfig;
use chrono::{DateTime, Utc};
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::users::DeviceResponse;
use rauthy_common::constants::{DEVICE_KEY_LENGTH, IDX_DEVICE_COUNT};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::get_rand;
use rauthy_derive::FromPgRow;
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};
use std::ops::{Add, Sub};
use tracing::{error, info};

/// The statements of [`DeviceEntity::delete_refresh_tokens`], in the order its diagram draws them:
/// [`DeviceEntity::update_exp`] may only move a device's expiries forward while that reset has not
/// run.
pub(crate) const SQL_DEVICE_DELETE_REFRESH_TOKENS: [&str; 2] = [
    "DELETE FROM refresh_tokens_devices WHERE device_id = $1",
    "UPDATE devices SET refresh_exp = null WHERE id = $1",
];

/// The statement of [`DeviceEntity::update_exp`], which moves a device's expiries forward. The
/// parameters are numbered in the order they appear, since SQLite binds `$N` by first appearance.
pub(crate) const SQL_DEVICE_UPDATE_EXP: &str = r"
UPDATE devices SET access_exp = $1, refresh_exp = $2
WHERE id = $3 AND refresh_exp IS NOT NULL";

#[derive(Debug, Deserialize, FromRow, FromPgRow)]
pub struct DeviceEntity {
    pub id: String,
    pub client_id: String,
    pub user_id: Option<String>,
    pub created: i64,
    pub access_exp: i64,
    pub refresh_exp: Option<i64>,
    pub peer_ip: String,
    pub name: String,
    /// `Client::created_micros` of `client_id` when the device was authorized.
    pub client_created_micros: Option<i64>,
}

impl DeviceEntity {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client.counter_get(Cache::App, IDX_DEVICE_COUNT).await? {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT(*) AS count FROM devices");
        let count: i64 = if is_hiqlite() {
            client
                .query_raw(sql, params!())
                .await?
                .remove(0)
                .get("count")
        } else {
            DB::pg_query_rows(sql, &[], 1).await?.remove(0).get("count")
        };

        client
            .counter_set(Cache::App, IDX_DEVICE_COUNT, count)
            .await?;

        Ok(count)
    }

    // `counter_add` starts from the delta on a missing key, so `count` initializes the counter
    // from the database first. Counter errors only log, the reconcile scheduler bounds drift.
    async fn count_inc() {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the device count");
        }
        if let Err(err) = DB::hql().counter_add(Cache::App, IDX_DEVICE_COUNT, 1).await {
            error!(?err, "Error incrementing the device count");
        }
    }

    async fn count_dec_batch(rows: i64) {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the device count");
        }
        if let Err(err) = DB::hql()
            .counter_add(Cache::App, IDX_DEVICE_COUNT, -rows)
            .await
        {
            error!(?err, "Error decrementing the device count");
        }
    }

    /// `false` if `client` was deleted and recreated since the device was authorized.
    #[must_use]
    pub fn is_for_client(&self, client: &Client) -> bool {
        self.client_id == client.id && self.client_created_micros == client.created_micros
    }

    /// The `access_exp` and `refresh_exp` of a device whose tokens are issued at `now` for
    /// `client`, on the initial grant and on each refresh. Each of them is the `exp` of the token
    /// issued at `now`: the refresh token's lifetime runs from the access token's `exp`.
    #[must_use]
    pub fn expiries(client: &Client, now: DateTime<Utc>) -> (i64, Option<i64>) {
        let access_exp = now.add(chrono::Duration::seconds(i64::from(
            client.access_token_lifetime,
        )));
        let refresh_exp = client.allow_refresh_token().then(|| {
            access_exp
                .add(RauthyConfig::get().vars.device_grant.refresh_token_lifetime)
                .timestamp()
        });
        (access_exp.timestamp(), refresh_exp)
    }

    pub async fn insert(self) -> Result<(), ErrorResponse> {
        let sql = sql!(
            r"
INSERT INTO devices
(id, client_id, user_id, created, access_exp, refresh_exp, peer_ip, name,
client_created_micros)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        self.id,
                        self.client_id,
                        self.user_id,
                        self.created,
                        self.access_exp,
                        self.refresh_exp,
                        self.peer_ip,
                        self.name,
                        self.client_created_micros
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &self.id,
                    &self.client_id,
                    &self.user_id,
                    &self.created,
                    &self.access_exp,
                    &self.refresh_exp,
                    &self.peer_ip,
                    &self.name,
                    &self.client_created_micros,
                ],
            )
            .await?;
        }

        Self::count_inc().await;

        Ok(())
    }

    pub async fn find(id: &str) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(DeviceEntity, "SELECT * FROM devices WHERE id = $1");
        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };
        Ok(slf)
    }

    pub async fn find_for_user(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(DeviceEntity, "SELECT * FROM devices WHERE user_id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 0).await?
        };
        Ok(res)
    }

    /// Deletes all devices where access and refresh token expirations are in the past
    pub async fn delete_expired() -> Result<(), ErrorResponse> {
        let exp = Utc::now()
            .sub(chrono::Duration::try_hours(1).unwrap())
            .timestamp();

        let sql = sql!(
            r"
DELETE FROM devices
WHERE access_exp < $1 AND (refresh_exp < $1 OR refresh_exp is null)"
        );

        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(exp)).await?
        } else {
            DB::pg_execute(sql, &[&exp]).await?
        };
        info!("Cleaned up {} expires devices", rows_affected);
        if rows_affected > 0 {
            Self::count_dec_batch(rows_affected as i64).await;
        }

        Ok(())
    }

    pub async fn invalidate(id: &str) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM devices WHERE id = $1");
        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(id)).await?
        } else {
            DB::pg_execute(sql, &[&id]).await?
        };
        if rows_affected > 0 {
            Self::count_dec_batch(rows_affected as i64).await;
        }

        // we don't need to manually clean up refresh_tokens because of FK cascades
        Ok(())
    }

    /// Revokes the refresh tokens of a device, in one transaction: the tokens first, the
    /// `refresh_exp` reset last. Wherever this revocation lands during a device refresh of the
    /// same device, the refresh ends without a usable token and the reset stays:
    ///
    /// ```text
    ///  device refresh (validate_and_refresh_token)        revocation commits ...
    ///  -------------------------------------------        ----------------------
    ///  RefreshTokenDevice::find_opt(source)
    ///          |                                          <- (A) here
    ///  DeviceEntity::update_exp ... AND refresh_exp IS NOT NULL
    ///          |  (A): refresh_exp is null -> 0 rows -> delete the source, stop;
    ///          |       no token is issued (a revocation still holding the row lock
    ///          |       counts as (A): Postgres re-checks the condition after the wait)
    ///          |                                          <- (B) here
    ///  TokenSet::from_user (inserts the replacement)
    ///          |                                          <- (C) here
    ///  RefreshTokenDevice::finish_rotation
    ///             (B)/(C): the source is gone -> discard the replacement, fail
    /// ```
    ///
    /// In (B) and (C) the expiry update already ran, so the reset is never overwritten.
    pub async fn delete_refresh_tokens(device_id: &str) -> Result<(), ErrorResponse> {
        let [sql_tokens, sql_reset] = SQL_DEVICE_DELETE_REFRESH_TOKENS;

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(2);
            txn.push((
                sql!("DELETE FROM refresh_tokens_devices WHERE device_id = $1"),
                params!(device_id),
            ));
            txn.push((
                sql!("UPDATE devices SET refresh_exp = null WHERE id = $1"),
                params!(device_id),
            ));

            for res in DB::hql().txn(txn).await? {
                res?;
            }
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            DB::pg_txn_append(&txn, sql_tokens, &[&device_id]).await?;
            DB::pg_txn_append(&txn, sql_reset, &[&device_id]).await?;
            txn.commit().await?;
        }

        Ok(())
    }

    /// Moves the expiries of a device forward on a refresh. Returns `false` if the device is gone
    /// or its refresh tokens have been revoked (`refresh_exp` reset), which it does not resurrect.
    pub async fn update_exp(
        device_id: &str,
        access_exp: i64,
        refresh_exp: Option<i64>,
    ) -> Result<bool, ErrorResponse> {
        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(
                    SQL_DEVICE_UPDATE_EXP,
                    params!(access_exp, refresh_exp, device_id),
                )
                .await?
        } else {
            DB::pg_execute(
                SQL_DEVICE_UPDATE_EXP,
                &[&access_exp, &refresh_exp, &device_id],
            )
            .await?
        };

        Ok(rows_affected > 0)
    }

    pub async fn update_name(
        device_id: &str,
        user_id: &str,
        name: &str,
    ) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE devices SET name = $1 WHERE id = $2 AND user_id = $3");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(name, device_id, user_id))
                .await?;
        } else {
            DB::pg_execute(sql, &[&name, &device_id, &user_id]).await?;
        }

        Ok(())
    }
}

impl From<DeviceEntity> for DeviceResponse {
    fn from(value: DeviceEntity) -> Self {
        Self {
            id: value.id,
            client_id: value.client_id,
            user_id: value.user_id,
            created: value.created,
            access_exp: value.access_exp,
            refresh_exp: value.refresh_exp,
            peer_ip: value.peer_ip,
            name: value.name,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceAuthCode {
    pub client_id: String,
    pub device_code: String,
    /// Will be Some(user_id) once a user has been validated the auth request
    pub verified_by: Option<String>,
    /// We need the additional `exp` here because a verification from a
    /// user will reset the lifetime, which means without the additional
    /// check here, it could be possible that a code lives longer than
    /// allowed.
    pub exp: DateTime<Utc>,
    pub last_poll: DateTime<Utc>,
    pub scopes: Option<String>,
    pub nonce: Option<String>,
    // TODO we should probably save it hashed, even though it is only very short-lived
    //  saved additionally here to have fewer cache requests during client polling
    // TODO 2 we should not store the secret at all, and instead favor the additional cache
    // lookups.  The reason is simply client secret rotation. We should only save the information
    // if the  linked client is confidential. If so, we lookup its secret and on mismatch, even try
    // the  fallback secret which is saved after a rotation. Only this way we can make graceful
    // secret  rotation possible even with lots of devices.
    pub client_secret: Option<String>,
    // The warning counter will increase if a client does not stick to
    // the given interval and gets 'slow_down' from us. If this happens
    // too many times, the IP will be blacklisted.1
    pub warnings: u8,
    pub client_created_micros: Option<i64>,
    /// RFC 8707 resource indicator validated at the device authorization request. It becomes
    /// part of the access token `aud`. After `client_created_micros` for the same reason.
    pub resource: Option<String>,
    /// The name the device gave itself at the device authorization request. It becomes the first
    /// `DeviceEntity::name`.
    pub device_name: Option<String>,
}

impl DeviceAuthCode {
    /// DeviceAuthCode's live inside the cache only
    pub async fn new(
        scopes: Option<String>,
        client_id: String,
        client_created_micros: Option<i64>,
        client_secret: Option<String>,
        nonce: Option<String>,
        resource: Option<String>,
        device_name: Option<String>,
    ) -> Result<Self, ErrorResponse> {
        let now = Utc::now();
        let ttl = RauthyConfig::get().vars.device_grant.code_lifetime;
        let exp = now.add(ttl);
        let slf = Self {
            client_id,
            client_created_micros,
            device_code: get_rand(DEVICE_KEY_LENGTH as usize),
            verified_by: None,
            exp,
            last_poll: now,
            scopes,
            nonce,
            client_secret,
            warnings: 0,
            resource,
            device_name,
        };

        DB::hql()
            .put(
                Cache::DeviceCode,
                slf.user_code().to_string(),
                &slf,
                Some(ttl.as_secs() as i64),
            )
            .await?;

        Ok(slf)
    }

    pub async fn find_by_device_code(device_code: &str) -> Result<Option<Self>, ErrorResponse> {
        let len = RauthyConfig::get().vars.device_grant.user_code_length as usize;
        match device_code.get(..len) {
            Some(key) => Self::find_pending(key.to_string()).await,
            None => Ok(None),
        }
    }

    pub async fn find(user_code: String) -> Result<Option<Self>, ErrorResponse> {
        let slf = DB::hql().get_remove(Cache::DeviceCode, user_code).await?;
        Self::validate_expiry(slf).await
    }

    pub async fn find_pending(user_code: String) -> Result<Option<Self>, ErrorResponse> {
        let slf = DB::hql().get(Cache::DeviceCode, user_code).await?;
        Self::validate_expiry(slf).await
    }

    async fn validate_expiry(slf: Option<Self>) -> Result<Option<Self>, ErrorResponse> {
        match slf {
            Some(slf) => {
                if slf.exp < Utc::now() {
                    slf.delete().await?;
                    Ok(None)
                } else {
                    Ok(Some(slf))
                }
            }
            None => Ok(None),
        }
    }

    pub async fn delete(&self) -> Result<(), ErrorResponse> {
        DB::hql()
            .delete(Cache::DeviceCode, self.user_code().to_string())
            .await?;
        Ok(())
    }

    pub async fn save(&self) -> Result<(), ErrorResponse> {
        let ttl = RauthyConfig::get()
            .vars
            .device_grant
            .code_lifetime
            .as_secs() as i64;
        DB::hql()
            .put(
                Cache::DeviceCode,
                self.user_code().to_string(),
                self,
                Some(ttl),
            )
            .await?;
        Ok(())
    }
}

impl DeviceAuthCode {
    /// `false` if `client` was deleted and recreated since the code was issued.
    #[inline]
    #[must_use]
    pub fn is_for_client(&self, client: &Client) -> bool {
        self.client_id == client.id && self.client_created_micros == client.created_micros
    }

    /// Validates the given `user_code`
    #[inline]
    #[must_use]
    pub fn user_code(&self) -> &str {
        let len = RauthyConfig::get().vars.device_grant.user_code_length as usize;
        &self.device_code[..len]
    }

    #[must_use]
    pub fn verification_uri(&self) -> String {
        format!("{}/auth/v1/device", RauthyConfig::get().pub_url_with_scheme)
    }

    #[must_use]
    pub fn verification_uri_complete(&self) -> String {
        format!(
            "{}/auth/v1/device?code={}",
            RauthyConfig::get().pub_url_with_scheme,
            self.user_code()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(id: &str, created_micros: Option<i64>) -> Client {
        Client {
            id: id.to_string(),
            created_micros,
            ..Default::default()
        }
    }

    #[test]
    fn test_device_code_is_for_client() {
        let now = Utc::now();
        let code = DeviceAuthCode {
            client_id: "client_1".to_string(),
            client_created_micros: Some(1),
            device_code: "code".to_string(),
            verified_by: Some("user_1".to_string()),
            exp: now,
            last_poll: now,
            scopes: None,
            nonce: None,
            client_secret: None,
            warnings: 0,
            resource: None,
            device_name: None,
        };

        assert!(code.is_for_client(&client("client_1", Some(1))));
        assert!(!code.is_for_client(&client("client_1", Some(2))));
        assert!(!code.is_for_client(&client("client_1", None)));
        assert!(!code.is_for_client(&client("client_2", Some(1))));
    }

    #[test]
    fn test_device_is_for_client() {
        let mut device: DeviceEntity = serde_json::from_value(serde_json::json!({
            "id": "dev_1",
            "client_id": "client_1",
            "user_id": "user_1",
            "created": 1,
            "access_exp": 2,
            "refresh_exp": 3,
            "peer_ip": "127.0.0.1",
            "name": "dev_1",
        }))
        .unwrap();
        assert_eq!(device.client_created_micros, None);
        assert!(device.is_for_client(&client("client_1", None)));
        assert!(!device.is_for_client(&client("client_1", Some(1))));

        device.client_created_micros = Some(1);
        assert!(device.is_for_client(&client("client_1", Some(1))));
        assert!(!device.is_for_client(&client("client_1", Some(2))));
        assert!(!device.is_for_client(&client("client_1", None)));
        assert!(!device.is_for_client(&client("client_2", Some(1))));
    }
}
