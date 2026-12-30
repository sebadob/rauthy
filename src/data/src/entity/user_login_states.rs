use crate::database::DB;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::ErrorResponse;
use serde::Deserialize;
use std::time::Duration;
use tracing::error;

#[derive(Debug, Deserialize, FromRow, FromPgRow)]
pub struct UserLoginState {
    // Unix Timestamp in Millis - used inside PK
    pub timestamp: i64,
    pub user_id: String,
    pub client_id: String,
    pub session_id: Option<String>,
}

/// CRUD
impl UserLoginState {
    /// For efficiency, we use *NOW* with ms precision as part of the DB key. In synthetic
    /// benchmarks, it's possible to produce a conflict during login when 2 clients log in at the
    /// exact same ms. This function retries 3 times and gives up after that.
    pub async fn insert(
        user_id: &str,
        client_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), ErrorResponse> {
        for i in 1..=3 {
            match Self::insert_exec(user_id, client_id, session_id).await {
                Ok(()) => break,
                Err(err) => {
                    error!(
                        "Error inserting UserLoginState into DB: {} - retrying",
                        err.message
                    );
                    tokio::time::sleep(Duration::from_millis(i * 3)).await;
                }
            }
        }
        Ok(())
    }

    async fn insert_exec(
        user_id: &str,
        client_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), ErrorResponse> {
        let now = Timestamp::now().as_millisecond();

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(session_id.as_ref().map_or(1, |_| 2));
            txn.push((
                r"
INSERT INTO user_login_states(timestamp, user_id, client_id)
SELECT $1, $2, $3
WHERE NOT EXISTS (
    SELECT 1 FROM user_login_states
    WHERE user_id = $2 AND client_id = $3 AND session_id IS NULL
)",
                params!(now - 1, user_id, client_id),
            ));
            if session_id.is_some() {
                txn.push((
                    r"
INSERT INTO user_login_states(timestamp, user_id, client_id, session_id)
SELECT $1, $2, $3, $4
WHERE NOT EXISTS (
    SELECT 1 FROM user_login_states
    WHERE user_id = $2 AND client_id = $3 AND session_id = $4
)",
                    params!(now, user_id, client_id, session_id),
                ));
            }

            DB::hql().txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            DB::pg_txn_append(
                &txn,
                r"
INSERT INTO user_login_states(timestamp, user_id, client_id)
SELECT $1, $2, $3
WHERE NOT EXISTS (
    SELECT 1 FROM user_login_states
    WHERE user_id = $2::VARCHAR AND client_id = $3::VARCHAR AND session_id IS NULL
)",
                &[&(now - 1), &user_id, &client_id],
            )
            .await?;
            DB::pg_txn_append(
                &txn,
                r"
INSERT INTO user_login_states(timestamp, user_id, client_id, session_id)
SELECT $1, $2, $3, $4
WHERE NOT EXISTS (
    SELECT 1 FROM user_login_states
    WHERE user_id = $2::VARCHAR AND client_id = $3::VARCHAR AND session_id = $4::VARCHAR
)",
                &[&(now), &user_id, &client_id, &session_id],
            )
            .await?;

            txn.commit().await?;
        }

        Ok(())
    }

    pub async fn find_all_without_session() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            UserLoginState,
            r"
SELECT * FROM user_login_states WHERE session_id IS NULL"
        );

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 2).await?
        };

        Ok(res)
    }

    pub async fn find_by_client_without_session(
        client_id: String,
    ) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            UserLoginState,
            r"
SELECT * FROM user_login_states WHERE client_id = $1 AND session_id IS NULL"
        );

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(client_id)).await?
        } else {
            DB::pg_query(sql, &[&client_id], 1).await?
        };

        Ok(res)
    }

    pub async fn find_by_user(user_id: String) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            UserLoginState,
            "SELECT * FROM user_login_states WHERE user_id = $1"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 2).await?
        };

        Ok(res)
    }

    pub async fn find_by_session(session_id: String) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            UserLoginState,
            "SELECT * FROM user_login_states WHERE session_id = $1"
        );
        let slf = if is_hiqlite() {
            DB::hql().query_map(sql, params!(session_id)).await?
        } else {
            DB::pg_query(sql, &[&session_id], 2).await?
        };

        Ok(slf)
    }

    pub async fn delete(self) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states WHERE timestamp = $1 AND user_id = $2");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(self.timestamp, self.user_id))
                .await?;
        } else {
            DB::pg_execute(sql, &[&self.timestamp, &self.user_id]).await?;
        }

        Ok(())
    }

    pub async fn delete_all() -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states");
        if is_hiqlite() {
            DB::hql().execute(sql, params!()).await?;
        } else {
            DB::pg_execute(sql, &[]).await?;
        }

        Ok(())
    }

    pub async fn delete_all_by_cid(cid: String) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states WHERE client_id = $1");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(cid)).await?;
        } else {
            DB::pg_execute(sql, &[&cid]).await?;
        }

        Ok(())
    }

    pub async fn delete_all_by_uid(uid: String) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states WHERE user_id = $1");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(uid)).await?;
        } else {
            DB::pg_execute(sql, &[&uid]).await?;
        }

        Ok(())
    }

    pub async fn delete_all_by_uid_cid(uid: &str, cid: &str) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states WHERE user_id = $1 AND client_id = $2");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(uid, cid)).await?;
        } else {
            DB::pg_execute(sql, &[&uid, &cid]).await?;
        }

        Ok(())
    }

    pub async fn delete_all_by_sid(sid: String) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_login_states WHERE session_id = $1");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(sid)).await?;
        } else {
            DB::pg_execute(sql, &[&sid]).await?;
        }

        Ok(())
    }
}
