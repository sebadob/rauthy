use crate::database::{Cache, DB};
use crate::entity::users::User;
use deadpool_postgres::GenericClient;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::roles::{RoleRequest, RoleResponse};
use rauthy_common::constants::{CACHE_TTL_APP, IDX_ROLE_COUNT, IDX_ROLES, RAUTHY_ADMIN_ROLE};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::new_store_id;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use tracing::error;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow, ToSchema)]
pub struct Role {
    pub id: String,
    pub name: String,
    // We don't want to store `serde_json::Value` directly, because it might produce a
    // `Bincode: Serde(AnyNotSupported)`
    pub meta: Option<Vec<u8>>,
}

// CRUD
impl Role {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client.counter_get(Cache::App, IDX_ROLE_COUNT).await? {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT(*) AS count FROM roles");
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
            .counter_set(Cache::App, IDX_ROLE_COUNT, count)
            .await?;

        Ok(count)
    }

    // `counter_add` starts from the delta on a missing key, so `count` initializes the counter
    // from the database first. Counter errors only log, the reconcile scheduler bounds drift.
    async fn count_inc() {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the role count");
        }
        if let Err(err) = DB::hql().counter_add(Cache::App, IDX_ROLE_COUNT, 1).await {
            error!(?err, "Error incrementing the role count");
        }
    }

    async fn count_dec() {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the role count");
        }
        if let Err(err) = DB::hql().counter_add(Cache::App, IDX_ROLE_COUNT, -1).await {
            error!(?err, "Error decrementing the role count");
        }
    }

    pub async fn create(role_req: RoleRequest) -> Result<Self, ErrorResponse> {
        Self::deny_admin(&role_req.role)?;

        for role in Role::find_all().await? {
            if role.name == role_req.role {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Role already exists",
                ));
            }
        }

        let new_role = Role {
            id: new_store_id(),
            name: role_req.role,
            meta: role_req
                .meta
                .and_then(|json| serde_json::to_vec(&json).ok()),
        };

        let sql = sql!("INSERT INTO roles (id, name, meta) VALUES ($1, $2, $3)");
        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        new_role.id.clone(),
                        new_role.name.clone(),
                        new_role.meta.clone()
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(sql, &[&new_role.id, &new_role.name, &new_role.meta]).await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES))]).await?;
        Self::count_inc().await;

        Ok(new_role)
    }

    pub async fn delete(id: &str) -> Result<(), ErrorResponse> {
        let role = Role::find(id).await?;

        Self::deny_admin(&role.name)?;

        let users = User::find_with_role(&role.name).await?;

        let sql = sql!("DELETE FROM roles WHERE id = $1");
        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(users.len() + 1);

            for mut user in users {
                user.delete_role(&role.name);
                user.save_txn_append(&mut txn);
            }

            txn.push((sql, params!(role.id.clone())));

            for res in DB::hql().txn(txn).await? {
                let rows_affected = res?;
                debug_assert_eq!(rows_affected, 1);
            }
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            for mut user in users {
                user.delete_role(&role.name);
                user.save_txn(&txn).await?;
            }
            DB::pg_txn_append(&txn, sql, &[&id]).await?;

            txn.commit().await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES)), (Cache::User, None)]).await?;
        Self::count_dec().await;

        Ok(())
    }

    pub async fn find(id: &str) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(Role, "SELECT * FROM roles WHERE id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        Ok(res)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let client = DB::hql();
        if let Some(slf) = client.get(Cache::App, IDX_ROLES).await? {
            return Ok(slf);
        }

        let sql = sql_map!(Role, "SELECT * FROM roles");
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 3).await?
        };

        client
            .put(Cache::App, IDX_ROLES, &res, CACHE_TTL_APP)
            .await?;

        Ok(res)
    }

    // Updates a role
    pub async fn update(
        id: String,
        new_name: String,
        meta: Option<serde_json::Value>,
    ) -> Result<Self, ErrorResponse> {
        Self::deny_admin(&new_name)?;

        let role = Role::find(&id).await?;
        let users = User::find_with_role(&role.name).await?;

        let new_role = Self {
            id: role.id.clone(),
            name: new_name,
            meta: meta.and_then(|json| serde_json::to_vec(&json).ok()),
        };

        if role.name == new_role.name {
            // This update is a lot simpler. We only need to update metadata and don't need to
            // care about anything else.
            let sql = sql!("UPDATE roles SET meta = $1 WHERE id = $2");
            if is_hiqlite() {
                DB::hql()
                    .execute(sql, params!(new_role.meta.clone(), new_role.id.clone()))
                    .await?;
            } else {
                DB::pg_execute(sql, &[&new_role.meta, &new_role.id]).await?;
            }

            DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES))]).await?;
            return Ok(new_role);
        }

        let sql = sql!("UPDATE roles SET name = $1, meta = $2 WHERE id = $3");
        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(users.len() + 1);

            for mut user in users {
                user.rename_role(&role.name, &new_role.name);
                user.save_txn_append(&mut txn);
            }

            txn.push((
                sql,
                params!(
                    new_role.name.clone(),
                    new_role.meta.clone(),
                    new_role.id.clone()
                ),
            ));

            for res in DB::hql().txn(txn).await? {
                let rows_affected = res?;
                debug_assert_eq!(rows_affected, 1);
            }
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            for mut user in users {
                user.rename_role(&role.name, &new_role.name);
                user.save_txn(&txn).await?;
            }
            DB::pg_txn_append(&txn, sql, &[&new_role.name, &new_role.meta, &new_role.id]).await?;

            txn.commit().await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES)), (Cache::User, None)]).await?;

        Ok(new_role)
    }
}

impl Role {
    pub fn deny_admin(role: &str) -> Result<(), ErrorResponse> {
        if role == RAUTHY_ADMIN_ROLE {
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The 'rauthy_admin' role is forbidden - internal use only",
            ))
        } else {
            Ok(())
        }
    }

    pub async fn sanitize(rls: Vec<String>) -> Result<String, ErrorResponse> {
        let mut res = String::with_capacity(rls.len());
        Role::find_all().await?.into_iter().for_each(|r| {
            if rls.contains(&r.name) {
                res.push_str(r.name.as_str());
                res.push(',');
            }
        });
        if !res.is_empty() {
            res.remove(res.len() - 1);
        }
        Ok(res)
    }

    #[must_use]
    pub fn value(&self) -> Option<serde_json::Value> {
        self.meta
            .as_ref()
            .map(|meta| serde_json::from_slice(meta).unwrap_or_default())
    }
}

impl From<Role> for RoleResponse {
    fn from(value: Role) -> Self {
        let meta = value.value();
        Self {
            id: value.id,
            name: value.name,
            meta,
        }
    }
}
