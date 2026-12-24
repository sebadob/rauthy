use crate::database::{Cache, DB};
use chrono::Utc;
use cryptr::utils::secure_random_alnum;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_common::constants::{CACHE_TTL_METRICS, IDX_ISSUED_TOKEN_ACTIVE_COUNT};
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use tracing::debug;

#[derive(Debug, Clone, FromRow, FromPgRow)]
pub struct IssuedToken {
    pub jti: String,
    pub user_id: Option<String>,
    pub did: Option<String>,
    pub sid: Option<String>,
    pub exp: i64,
    pub revoked: Option<bool>,
}

impl IssuedToken {
    pub async fn find_active_count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client
            .get(Cache::App, IDX_ISSUED_TOKEN_ACTIVE_COUNT)
            .await?
        {
            return Ok(count);
        }

        let sql =
            sql!("SELECT COUNT(*) AS count FROM issued_tokens WHERE exp > $1 AND revoked IS NULL");
        let now = Utc::now().timestamp();
        let count: i64 = if is_hiqlite() {
            client
                .query_raw(sql, params!(now))
                .await?
                .remove(0)
                .get("count")
        } else {
            DB::pg_query_rows(sql, &[&now], 1)
                .await?
                .remove(0)
                .get("count")
        };

        client
            .put(
                Cache::App,
                IDX_ISSUED_TOKEN_ACTIVE_COUNT,
                &count,
                CACHE_TTL_METRICS,
            )
            .await?;

        Ok(count)
    }

    pub async fn cleanup_expired() -> Result<(), ErrorResponse> {
        let sql = "DELETE FROM issued_tokens WHERE exp < $1";
        // Only a 1s clock-skew margin: `validate_not_revoked` rejects tokens whose
        // row is gone, so deleting rows further before their expiry would reject
        // still-valid tokens (the old 60s margin did exactly that).
        let now = Utc::now().timestamp() - 1;

        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(now)).await?
        } else {
            DB::pg_execute(sql, &[&now]).await?
        };

        if rows_affected > 0 {
            debug!("Cleaned up {rows_affected} expired issued tokens");
        }

        Ok(())
    }

    pub async fn create(
        user_id: Option<&str>,
        did: Option<&str>,
        sid: Option<String>,
        exp: i64,
    ) -> Result<Self, ErrorResponse> {
        // Even though the chance is tiny, we want to handle PK
        // conflicts here to keep the `jti` somewhat small. Retry only on a unique
        // violation, recognized by the uppercase `UNIQUE` keyword in the error
        // message, so any other DB error is returned instead of being retried.
        loop {
            let slf = Self {
                jti: secure_random_alnum(12),
                user_id: user_id.map(String::from),
                did: did.map(String::from),
                sid: sid.clone(),
                exp,
                revoked: None,
            };
            match slf.insert().await {
                Ok(()) => return Ok(slf),
                Err(err) if err.message.contains("UNIQUE") => {
                    debug!("Conflicting `jti` generated - retrying");
                }
                Err(err) => return Err(err),
            }
        }
    }

    #[inline]
    async fn insert(&self) -> Result<(), ErrorResponse> {
        let sql = sql!(
            r"
INSERT INTO issued_tokens (jti, user_id, did, sid, exp)
VALUES ($1, $2, $3, $4, $5)
"
        );
        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(&self.jti, &self.user_id, &self.did, &self.sid, self.exp),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[&self.jti, &self.user_id, &self.did, &self.sid, &self.exp],
            )
            .await?;
        }

        Ok(())
    }

    pub async fn revoke(jti: String) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE issued_tokens SET revoked = $1 WHERE jti = $2");

        if is_hiqlite() {
            DB::hql().execute(sql, params!(true, jti)).await?;
        } else {
            DB::pg_execute(sql, &[&true, &jti]).await?;
        }

        Ok(())
    }

    pub async fn revoke_all() -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE issued_tokens SET revoked = $1");

        if is_hiqlite() {
            DB::hql().execute(sql, params!(true)).await?;
        } else {
            DB::pg_execute(sql, &[&true]).await?;
        }

        Ok(())
    }

    pub async fn revoke_for_device(did: &str) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE issued_tokens SET revoked = $1 WHERE did = $2");

        if is_hiqlite() {
            DB::hql().execute(sql, params!(true, did)).await?;
        } else {
            DB::pg_execute(sql, &[&true, &did]).await?;
        }

        Ok(())
    }

    pub async fn revoke_for_user(
        user_id: &str,
        include_device_tokens: bool,
    ) -> Result<(), ErrorResponse> {
        let sql = if include_device_tokens {
            sql!("UPDATE issued_tokens SET revoked = $1 WHERE user_id = $2")
        } else {
            sql!("UPDATE issued_tokens SET revoked = $1 WHERE user_id = $2 AND did IS NULL")
        };

        if is_hiqlite() {
            DB::hql().execute(sql, params!(true, user_id)).await?;
        } else {
            DB::pg_execute(sql, &[&true, &user_id]).await?;
        }

        Ok(())
    }

    pub async fn revoke_for_session(
        sid: &str,
        include_device_tokens: bool,
    ) -> Result<(), ErrorResponse> {
        let sql = if include_device_tokens {
            sql!("UPDATE issued_tokens SET revoked = $1 WHERE sid = $2")
        } else {
            sql!("UPDATE issued_tokens SET revoked = $1 WHERE sid = $2 AND did IS NULL")
        };

        if is_hiqlite() {
            DB::hql().execute(sql, params!(true, sid)).await?;
        } else {
            DB::pg_execute(sql, &[&true, &sid]).await?;
        }

        Ok(())
    }

    #[inline]
    pub async fn validate_not_revoked(jti: &str) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(IssuedToken, "SELECT * FROM issued_tokens WHERE jti = $1");

        let opt: Option<Self> = if is_hiqlite() {
            DB::hql().query_map_optional(sql, params!(jti)).await?
        } else {
            DB::pg_query_opt(sql, &[&jti]).await?
        };

        if let Some(slf) = opt {
            if slf.revoked != Some(true) {
                Ok(slf)
            } else {
                Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "token was revoked",
                ))
            }
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "token does not exist",
            ))
        }
    }
}
