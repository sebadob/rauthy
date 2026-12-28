use crate::database::DB;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_api_types::users::UserFederationResponse;
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

static SQL_INSERT: &str = r"
INSERT INTO user_federations (user_id, auth_provider_id, federation_uid, created_at)
VALUES ($1, $2, $3, $4)";

/// The link between a local user and its account at an upstream auth provider. A user can have one
/// for each provider.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct UserFederation {
    pub user_id: String,
    pub auth_provider_id: String,
    pub federation_uid: String,
    pub created_at: i64,
}

impl UserFederation {
    #[must_use]
    pub fn new(user_id: String, auth_provider_id: String, federation_uid: String) -> Self {
        Self {
            user_id,
            auth_provider_id,
            federation_uid,
            created_at: Timestamp::now().as_second(),
        }
    }

    pub async fn insert(self) -> Result<(), ErrorResponse> {
        let res = if is_hiqlite() {
            let mut txn = Vec::with_capacity(1);
            self.insert_txn_append(&mut txn);
            let (sql, params) = txn.remove(0);
            DB::hql()
                .execute(sql, params)
                .await
                .map_err(ErrorResponse::from)
        } else {
            DB::pg_execute(
                SQL_INSERT,
                &[
                    &self.user_id,
                    &self.auth_provider_id,
                    &self.federation_uid,
                    &self.created_at,
                ],
            )
            .await
        };

        res.map(|_| ()).map_err(|err| {
            if err.message.to_lowercase().contains("unique") {
                ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "this upstream account is already linked",
                )
            } else {
                err
            }
        })
    }

    pub fn insert_txn_append(self, txn: &mut Vec<(&str, Params)>) {
        txn.push((
            SQL_INSERT,
            params!(
                self.user_id,
                self.auth_provider_id,
                self.federation_uid,
                self.created_at
            ),
        ));
    }

    pub async fn insert_txn(
        &self,
        txn: &deadpool_postgres::Transaction<'_>,
    ) -> Result<(), ErrorResponse> {
        DB::pg_txn_append(
            txn,
            SQL_INSERT,
            &[
                &self.user_id,
                &self.auth_provider_id,
                &self.federation_uid,
                &self.created_at,
            ],
        )
        .await?;
        Ok(())
    }

    /// Oldest link first
    pub async fn find_for_user(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            UserFederation,
            r"
SELECT * FROM user_federations
WHERE user_id = $1
ORDER BY created_at ASC, auth_provider_id ASC"
        );

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 1).await?
        };
        Ok(res)
    }

    pub async fn exists_for_user(user_id: &str) -> Result<bool, ErrorResponse> {
        let sql = sql!("SELECT 1 FROM user_federations WHERE user_id = $1 LIMIT 1");
        let exists = if is_hiqlite() {
            !DB::hql().query_raw(sql, params!(user_id)).await?.is_empty()
        } else {
            !DB::pg_query_rows(sql, &[&user_id], 1).await?.is_empty()
        };
        Ok(exists)
    }

    pub async fn delete(user_id: &str, auth_provider_id: &str) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM user_federations WHERE user_id = $1 AND auth_provider_id = $2");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(user_id, auth_provider_id))
                .await?;
        } else {
            DB::pg_execute(sql, &[&user_id, &auth_provider_id]).await?;
        }
        Ok(())
    }
}

impl From<UserFederation> for UserFederationResponse {
    fn from(value: UserFederation) -> Self {
        Self {
            auth_provider_id: value.auth_provider_id,
            federation_uid: value.federation_uid,
            created_at: value.created_at,
        }
    }
}
