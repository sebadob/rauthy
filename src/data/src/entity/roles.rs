use crate::database::{Cache, DB};
use crate::entity::refresh_tokens_devices::RefreshTokenDevice;
use crate::entity::sessions::Session;
use crate::entity::users::{
    MembershipChangeTracking, SQL_UPDATE_MEMBERSHIPS_HQL, SQL_UPDATE_MEMBERSHIPS_PG, User,
    UserMembership, UserMembershipChange, UserMembershipUpdate, is_any_admin_role,
    membership_updates_json,
};
use crate::events::event::Event;
use deadpool_postgres::GenericClient;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::roles::{RoleRequest, RoleResponse};
use rauthy_common::constants::{CACHE_TTL_APP, IDX_ROLES, RAUTHY_ADMIN_ROLE};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{new_store_id, non_empty};
use rauthy_derive::FromPgRow;
use rauthy_error::Error;
use serde::{Deserialize, Serialize};
use tokio::task;
use tracing::error;
use utoipa::ToSchema;

/// Bounds each background revocation batch to keep database work incremental.
const ADMIN_INVALIDATION_BATCH_SIZE: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow, ToSchema)]
pub struct Role {
    pub id: String,
    pub name: String,
    // We don't want to store `serde_json::Value` directly, because it might produce a
    // `Bincode: Serde(AnyNotSupported)`
    pub meta: Option<Vec<u8>>,
}

/// A role update and the membership changes it caused.
#[derive(Debug)]
pub struct RoleUpdate {
    pub role: Role,
    pub membership_changes: Vec<UserMembershipChange>,
}

// CRUD
impl Role {
    pub async fn count() -> Result<i64, Error> {
        let client = DB::hql();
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
        Ok(count)
    }

    pub async fn create(mut role_req: RoleRequest) -> Result<Self, Error> {
        role_req.role = non_empty(&role_req.role)?.to_string();
        Self::deny_admin(&role_req.role)?;

        for role in Role::find_all().await? {
            if role.name == role_req.role {
                return Err(Error::bad_request("Role already exists"));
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

        let _ = Event::role_created(new_role.name.clone()).send().await;
        Ok(new_role)
    }

    pub async fn delete(
        id: &str,
        tracking: MembershipChangeTracking,
    ) -> Result<Vec<UserMembershipChange>, Error> {
        let role = Role::find(id).await?;

        Self::deny_admin(&role.name)?;

        let users = User::find_with_role(&role.name).await?;
        let should_track = tracking.is_enabled();
        let mut membership_changes = if should_track {
            Vec::with_capacity(users.len())
        } else {
            Vec::new()
        };
        let session_user_ids = if is_any_admin_role(&role.name) {
            users.iter().map(|user| user.id.clone()).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut membership_updates = Vec::with_capacity(users.len());

        for mut user in users {
            let previous = should_track.then(|| UserMembership::from(&user));
            user.delete_role(&role.name);
            if let Some(previous) = previous {
                let current = UserMembership::from(&user);
                membership_changes.push(UserMembershipChange { previous, current });
            }
            membership_updates.push(UserMembershipUpdate::from(user));
        }

        let membership_count = membership_updates.len();
        let membership_json = membership_updates_json(&membership_updates)?;
        let sql = sql!("DELETE FROM roles WHERE id = $1");
        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(2);

            if let Some(json) = membership_json {
                txn.push((sql!(SQL_UPDATE_MEMBERSHIPS_HQL), params!(json)));
            }
            txn.push((sql, params!(role.id.clone())));

            let mut results = DB::hql().txn(txn).await?.into_iter();
            if membership_count > 0 {
                let rows_affected = results.next().expect("membership batch result missing")?;
                debug_assert_eq!(rows_affected, membership_count);
            }
            let rows_affected = results.next().expect("role delete result missing")?;
            debug_assert_eq!(rows_affected, 1);
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            if let Some(json) = membership_json {
                DB::pg_txn_append(&txn, SQL_UPDATE_MEMBERSHIPS_PG, &[&json]).await?;
            }
            DB::pg_txn_append(&txn, sql, &[&id]).await?;

            txn.commit().await?;
        }

        spawn_admin_invalidation(session_user_ids);

        DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES)), (Cache::User, None)]).await?;

        let _ = Event::role_deleted(role.name).send().await;
        Ok(membership_changes)
    }

    pub async fn find(id: &str) -> Result<Self, Error> {
        let sql = sql_map!(Role, "SELECT * FROM roles WHERE id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        Ok(res)
    }

    pub async fn find_all() -> Result<Vec<Self>, Error> {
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
        tracking: MembershipChangeTracking,
    ) -> Result<RoleUpdate, Error> {
        let new_name = non_empty(&new_name)?.to_string();
        Self::deny_admin(&new_name)?;

        let role = Role::find(&id).await?;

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
            let _ = Event::role_updated(&role.name, &new_role.name).send().await;
            return Ok(RoleUpdate {
                role: new_role,
                membership_changes: Vec::new(),
            });
        }

        let users = User::find_with_role(&role.name).await?;
        let should_track = tracking.is_enabled();
        let mut membership_changes = if should_track {
            Vec::with_capacity(users.len())
        } else {
            Vec::new()
        };
        let session_user_ids = if is_any_admin_role(&role.name) {
            users.iter().map(|user| user.id.clone()).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut membership_updates = Vec::with_capacity(users.len());

        for mut user in users {
            let previous = should_track.then(|| UserMembership::from(&user));
            user.rename_role(&role.name, &new_role.name);
            if let Some(previous) = previous {
                let current = UserMembership::from(&user);
                membership_changes.push(UserMembershipChange { previous, current });
            }
            membership_updates.push(UserMembershipUpdate::from(user));
        }

        let membership_count = membership_updates.len();
        let membership_json = membership_updates_json(&membership_updates)?;
        let sql = sql!("UPDATE roles SET name = $1, meta = $2 WHERE id = $3");
        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(2);

            if let Some(json) = membership_json {
                txn.push((sql!(SQL_UPDATE_MEMBERSHIPS_HQL), params!(json)));
            }
            txn.push((
                sql,
                params!(
                    new_role.name.clone(),
                    new_role.meta.clone(),
                    new_role.id.clone()
                ),
            ));

            let mut results = DB::hql().txn(txn).await?.into_iter();
            if membership_count > 0 {
                let rows_affected = results.next().expect("membership batch result missing")?;
                debug_assert_eq!(rows_affected, membership_count);
            }
            let rows_affected = results.next().expect("role update result missing")?;
            debug_assert_eq!(rows_affected, 1);
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            if let Some(json) = membership_json {
                DB::pg_txn_append(&txn, SQL_UPDATE_MEMBERSHIPS_PG, &[&json]).await?;
            }
            DB::pg_txn_append(&txn, sql, &[&new_role.name, &new_role.meta, &new_role.id]).await?;

            txn.commit().await?;
        }

        spawn_admin_invalidation(session_user_ids);

        DB::cache_delete_delayed([(Cache::App, Some(IDX_ROLES)), (Cache::User, None)]).await?;

        let _ = Event::role_updated(&role.name, &new_role.name).send().await;
        Ok(RoleUpdate {
            role: new_role,
            membership_changes,
        })
    }
}

impl Role {
    pub fn deny_admin(role: &str) -> Result<(), Error> {
        if role == RAUTHY_ADMIN_ROLE {
            Err(Error::bad_request(
                "The 'rauthy_admin' role is forbidden - internal use only",
            ))
        } else {
            Ok(())
        }
    }

    pub async fn sanitize(rls: Vec<String>) -> Result<String, Error> {
        let requested = rls
            .iter()
            .filter_map(|role| non_empty(role).ok())
            .collect::<ahash::HashSet<_>>();
        let mut res = String::with_capacity(rls.len());
        Role::find_all().await?.into_iter().for_each(|r| {
            if requested.contains(r.name.as_str()) {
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

fn spawn_admin_invalidation(user_ids: Vec<String>) {
    if user_ids.is_empty() {
        return;
    }

    task::spawn(async move {
        for batch in user_ids.chunks(ADMIN_INVALIDATION_BATCH_SIZE) {
            for user_id in batch {
                if let Err(err) =
                    RefreshTokenDevice::invalidate_with_refresh_tokens_for_user(user_id, true).await
                {
                    error!(
                        ?err,
                        user_id = %user_id,
                        "Could not invalidate refresh tokens after admin role change"
                    );
                }

                if let Err(err) = Session::delete_for_user(user_id).await {
                    error!(
                        ?err,
                        user_id = %user_id,
                        "Could not invalidate sessions after admin role change"
                    );
                }
            }
        }
    });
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
