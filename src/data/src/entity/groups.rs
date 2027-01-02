use crate::database::{Cache, DB};
use crate::entity::users::{
    MembershipChangeTracking, SQL_UPDATE_MEMBERSHIPS_HQL, SQL_UPDATE_MEMBERSHIPS_PG, User,
    UserMembership, UserMembershipChange, UserMembershipUpdate, membership_updates_json,
};
use crate::events::event::Event;
use deadpool_postgres::GenericClient;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::groups::{GroupRequest, GroupResponse};
use rauthy_common::constants::{CACHE_TTL_APP, IDX_GROUPS};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{new_store_id, non_empty};
use rauthy_derive::FromPgRow;
use rauthy_error::Error;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow, FromPgRow, ToSchema)]
pub struct Group {
    pub id: String,
    pub name: String,
    // We don't want to store `serde_json::Value` directly, because it might produce a
    // `Bincode: Serde(AnyNotSupported)`
    pub meta: Option<Vec<u8>>,
}

/// A group update and the membership changes it caused.
#[derive(Debug)]
pub struct GroupUpdate {
    pub group: Group,
    pub membership_changes: Vec<UserMembershipChange>,
}

// CRUD
impl Group {
    pub async fn count() -> Result<i64, Error> {
        let client = DB::hql();
        let sql = sql!("SELECT COUNT(*) AS count FROM groups");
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

    // Inserts a new group into the database
    pub async fn create(mut group_req: GroupRequest) -> Result<Self, Error> {
        group_req.group = non_empty(&group_req.group)?.to_string();
        for group in Group::find_all().await? {
            if group.name == group_req.group {
                return Err(Error::bad_request("Group already exists"));
            }
        }

        let new_group = Group {
            id: new_store_id(),
            name: group_req.group,
            meta: group_req
                .meta
                .and_then(|json| serde_json::to_vec(&json).ok()),
        };

        let sql = sql!("INSERT INTO groups (id, name, meta) VALUES ($1, $2, $3)");
        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        new_group.id.clone(),
                        new_group.name.clone(),
                        new_group.meta.clone()
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(sql, &[&new_group.id, &new_group.name, &new_group.meta]).await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_GROUPS))]).await?;

        let _ = Event::group_created(new_group.name.clone()).send().await;
        Ok(new_group)
    }

    // Deletes a group
    pub async fn delete(
        id: String,
        tracking: MembershipChangeTracking,
    ) -> Result<Vec<UserMembershipChange>, Error> {
        let group = Group::find(id).await?;
        let users = User::find_with_group(&group.name).await?;
        let should_track = tracking.is_enabled();
        let mut membership_changes = if should_track {
            Vec::with_capacity(users.len())
        } else {
            Vec::new()
        };
        let mut membership_updates = Vec::with_capacity(users.len());

        for mut user in users {
            let previous = should_track.then(|| UserMembership::from(&user));
            user.delete_group(&group.name);
            if let Some(previous) = previous {
                let current = UserMembership::from(&user);
                membership_changes.push(UserMembershipChange { previous, current });
            }
            membership_updates.push(UserMembershipUpdate::from(user));
        }

        let membership_count = membership_updates.len();
        let membership_json = membership_updates_json(&membership_updates)?;
        let sql = sql!("DELETE FROM groups WHERE id = $1");

        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(2);

            if let Some(json) = membership_json {
                txn.push((sql!(SQL_UPDATE_MEMBERSHIPS_HQL), params!(json)));
            }
            txn.push((sql, params!(group.id.clone())));

            let mut results = DB::hql().txn(txn).await?.into_iter();
            if membership_count > 0 {
                let rows_affected = results.next().expect("membership batch result missing")?;
                debug_assert_eq!(rows_affected, membership_count);
            }
            let rows_affected = results.next().expect("group delete result missing")?;
            debug_assert_eq!(rows_affected, 1);
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            if let Some(json) = membership_json {
                DB::pg_txn_append(&txn, SQL_UPDATE_MEMBERSHIPS_PG, &[&json]).await?;
            }
            DB::pg_txn_append(&txn, sql, &[&group.id]).await?;

            txn.commit().await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_GROUPS)), (Cache::User, None)]).await?;

        let _ = Event::group_deleted(group.name).send().await;
        Ok(membership_changes)
    }

    // Returns a single group by id
    pub async fn find(id: String) -> Result<Self, Error> {
        let sql = sql_map!(Group, "SELECT * FROM groups WHERE id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        Ok(res)
    }

    // Returns all existing groups
    pub async fn find_all() -> Result<Vec<Self>, Error> {
        let client = DB::hql();
        if let Some(slf) = client.get(Cache::App, IDX_GROUPS).await? {
            return Ok(slf);
        }

        let sql = sql_map!(Group, "SELECT * FROM groups");
        let res = if is_hiqlite() {
            client.query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 2).await?
        };

        client
            .put(Cache::App, IDX_GROUPS, &res, CACHE_TTL_APP)
            .await?;

        Ok(res)
    }

    // Updates a group
    pub async fn update(
        id: String,
        new_name: String,
        meta: Option<serde_json::Value>,
        tracking: MembershipChangeTracking,
    ) -> Result<GroupUpdate, Error> {
        let new_name = non_empty(&new_name)?.to_string();
        let client = DB::hql();
        let group = Group::find(id).await?;

        let new_group = Self {
            id: group.id,
            name: new_name,
            meta: meta.and_then(|json| serde_json::to_vec(&json).ok()),
        };

        if group.name == new_group.name {
            // This update is a lot simpler. We only need to update metadata and don't need to
            // care about anything else.
            let sql = sql!("UPDATE groups SET meta = $1 WHERE id = $2");
            if is_hiqlite() {
                client
                    .execute(sql, params!(new_group.meta.clone(), new_group.id.clone()))
                    .await?;
            } else {
                DB::pg_execute(sql, &[&new_group.meta, &new_group.id]).await?;
            }

            DB::cache_delete_delayed([(Cache::App, Some(IDX_GROUPS))]).await?;
            let _ = Event::group_updated(&group.name, &new_group.name)
                .send()
                .await;
            return Ok(GroupUpdate {
                group: new_group,
                membership_changes: Vec::new(),
            });
        }

        let users = User::find_with_group(&group.name).await?;
        let should_track = tracking.is_enabled();
        let mut membership_changes = if should_track {
            Vec::with_capacity(users.len())
        } else {
            Vec::new()
        };
        let mut membership_updates = Vec::with_capacity(users.len());

        for mut user in users {
            let previous = should_track.then(|| UserMembership::from(&user));
            user.rename_group(&group.name, &new_group.name);
            if let Some(previous) = previous {
                let current = UserMembership::from(&user);
                membership_changes.push(UserMembershipChange { previous, current });
            }
            membership_updates.push(UserMembershipUpdate::from(user));
        }

        let membership_count = membership_updates.len();
        let membership_json = membership_updates_json(&membership_updates)?;
        let sql = sql!("UPDATE groups SET name = $1, meta = $2 WHERE id = $3");
        if is_hiqlite() {
            let mut txn: Vec<(&str, Params)> = Vec::with_capacity(2);

            if let Some(json) = membership_json {
                txn.push((sql!(SQL_UPDATE_MEMBERSHIPS_HQL), params!(json)));
            }
            txn.push((
                sql,
                params!(
                    new_group.name.clone(),
                    new_group.meta.clone(),
                    new_group.id.clone()
                ),
            ));

            let mut results = DB::hql().txn(txn).await?.into_iter();
            if membership_count > 0 {
                let rows_affected = results.next().expect("membership batch result missing")?;
                debug_assert_eq!(rows_affected, membership_count);
            }
            let rows_affected = results.next().expect("group update result missing")?;
            debug_assert_eq!(rows_affected, 1);
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            if let Some(json) = membership_json {
                DB::pg_txn_append(&txn, SQL_UPDATE_MEMBERSHIPS_PG, &[&json]).await?;
            }
            DB::pg_txn_append(
                &txn,
                sql,
                &[&new_group.name, &new_group.meta, &new_group.id],
            )
            .await?;

            txn.commit().await?;
        }

        DB::cache_delete_delayed([(Cache::App, Some(IDX_GROUPS)), (Cache::User, None)]).await?;

        let _ = Event::group_updated(&group.name, &new_group.name)
            .send()
            .await;
        Ok(GroupUpdate {
            group: new_group,
            membership_changes,
        })
    }
}

impl Group {
    // Sanitizes any bad data from an API request for adding / modifying groups and silently
    // dismissed all bad data.
    pub async fn sanitize(groups_opt: Option<Vec<String>>) -> Result<Option<String>, Error> {
        let Some(groups) = groups_opt else {
            return Ok(None);
        };
        let requested = groups
            .iter()
            .filter_map(|group| non_empty(group).ok())
            .collect::<ahash::HashSet<_>>();
        let mut res = String::with_capacity(groups.len() * 8);
        Group::find_all().await?.into_iter().for_each(|g| {
            if requested.contains(g.name.as_str()) {
                res.push_str(g.name.as_str());
                res.push(',');
            }
        });

        if res.is_empty() {
            Ok(None)
        } else {
            res.pop();
            Ok(Some(res))
        }
    }

    #[must_use]
    pub fn value(&self) -> Option<serde_json::Value> {
        self.meta
            .as_ref()
            .map(|meta| serde_json::from_slice(meta).unwrap_or_default())
    }
}

impl From<Group> for GroupResponse {
    fn from(value: Group) -> Self {
        let meta = value.value();
        Self {
            id: value.id,
            name: value.name,
            meta,
        }
    }
}
