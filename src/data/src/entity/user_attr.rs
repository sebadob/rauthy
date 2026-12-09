use crate::cache::{Cache, CacheKey};
use crate::database::DB;
use crate::entity::scopes::Scope;
use crate::entity::users::User;
use deadpool_postgres::GenericClient;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::users::{
    UserAttrConfigRequest, UserAttrConfigTyp, UserAttrConfigValueResponse, UserAttrValueResponse,
    UserAttrValuesUpdateRequest,
};
use rauthy_common::constants::{CACHE_TTL_APP, CACHE_TTL_USER, IDX_SCOPES, IDX_USER_ATTR_CONFIG};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{csv_remove, csv_rename};
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

// Additional custom attributes for users. These can be set for every user and then mapped to a
// scope, to include them in JWT tokens.
#[derive(Clone, Debug, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct UserAttrConfigEntity {
    pub name: String,
    pub desc: Option<String>,
    pub default_value: Option<Vec<u8>>,
    #[column(parse)]
    pub typ: Option<UserAttrConfigTyp>,
    pub user_editable: bool,
}

// CRUD
impl UserAttrConfigEntity {
    #[inline(always)]
    fn cache_idx(name: &str) -> (&'static str, &'static str, &str) {
        (IDX_USER_ATTR_CONFIG, "_", name)
    }

    pub async fn create(new_attr: UserAttrConfigRequest) -> Result<Self, ErrorResponse> {
        if Self::find(new_attr.name.clone()).await.is_ok() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "User attribute config does already exist",
            ));
        }

        let typ = new_attr.typ.as_ref().map(UserAttrConfigTyp::as_str);
        let user_editable = new_attr.user_editable.unwrap_or(false);
        let default_value = if let Some(bytes) = &new_attr.default_value {
            Some(serde_json::to_vec(bytes)?)
        } else {
            None
        };

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql!(
                        r"
INSERT INTO user_attr_config (name, desc, default_value, typ, user_editable)
VALUES ($1, $2, $3, $4, $5)"
                    ),
                    params!(
                        &new_attr.name,
                        &new_attr.desc,
                        &default_value,
                        typ,
                        user_editable
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                r#"
INSERT INTO user_attr_config (name, "desc", default_value, typ, user_editable)
VALUES ($1, $2, $3, $4, $5)"#,
                &[
                    &new_attr.name,
                    &new_attr.desc,
                    &default_value,
                    &typ,
                    &user_editable,
                ],
            )
            .await?;
        }

        Cache::delete_delayed([(Cache::App, Some(Cow::from(IDX_USER_ATTR_CONFIG)))]).await?;

        Ok(Self {
            name: new_attr.name,
            desc: new_attr.desc,
            default_value,
            typ: new_attr.typ,
            user_editable: new_attr.user_editable.unwrap_or(false),
        })
    }

    pub async fn delete(name: String) -> Result<(), ErrorResponse> {
        // we do this empty check beforehand to avoid much more unnecessary work if it does not
        // exist anyway
        let slf = Self::find(name.clone()).await?;

        // delete all possible scope mappings
        let scopes = Scope::find_all().await?;
        let mut scope_updates = Vec::new();
        for s in scopes {
            let mut needs_update = false;

            let attr_include_access = if let Some(access) = s.attr_include_access {
                if access.contains(&name) {
                    needs_update = true;
                    let a = csv_remove(&access, &name);
                    if a.is_empty() { None } else { Some(a) }
                } else {
                    Some(access)
                }
            } else {
                None
            };

            let attr_include_id = if let Some(id) = s.attr_include_id {
                if id.contains(&name) {
                    needs_update = true;
                    let i = csv_remove(&id, &name);
                    if i.is_empty() { None } else { Some(i) }
                } else {
                    Some(id)
                }
            } else {
                None
            };

            if needs_update {
                scope_updates.push((s.id, attr_include_access, attr_include_id));
            }
        }

        let user_attr_cache_cleanup_keys;

        if is_hiqlite() {
            // we can't know the exact capacity upfront, the +8 just reserves some additional space
            let mut txn = Vec::with_capacity(scope_updates.len() + 8);

            for (id, attr_include_access, attr_include_id) in scope_updates {
                Scope::update_mapping_only_append(
                    &id,
                    attr_include_access,
                    attr_include_id,
                    &mut txn,
                );
            }

            user_attr_cache_cleanup_keys =
                UserAttrValueEntity::delete_all_by_key_append(&name, &mut txn).await?;

            txn.push((
                "DELETE FROM user_attr_config WHERE name  = $1",
                params!(name),
            ));

            DB::hql().txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            for (id, attr_include_access, attr_include_id) in scope_updates {
                Scope::update_mapping_only(&id, attr_include_access, attr_include_id, &txn).await?;
            }

            user_attr_cache_cleanup_keys =
                UserAttrValueEntity::delete_all_by_key(&name, &txn).await?;

            DB::pg_txn_append(
                &txn,
                "DELETE FROM user_attr_config WHERE name  = $1",
                &[&name],
            )
            .await?;

            txn.commit().await?;
        }

        // The entries this write invalidates: the list, this attr's own entry, the scope
        // mappings that referenced it, and every user that had a value for it.
        let user_value_keys = user_attr_cache_cleanup_keys
            .into_iter()
            .map(|key| (Cache::User, Some(Cow::from(key))));
        let cache_entries = [
            (Cache::App, Some(Cow::from(IDX_USER_ATTR_CONFIG))),
            (
                Cache::App,
                Some(Cow::from(Self::cache_idx(&slf.name).into_string())),
            ),
            (Cache::App, Some(Cow::from(IDX_SCOPES))),
        ]
        .into_iter()
        .chain(user_value_keys);
        Cache::delete_delayed(cache_entries).await?;

        Ok(())
    }

    pub async fn find(name: String) -> Result<Self, ErrorResponse> {
        if let Some(slf) = Cache::get(Cache::App, Self::cache_idx(&name)).await? {
            return Ok(slf);
        }

        let sql = sql_map!(
            UserAttrConfigEntity,
            "SELECT * FROM user_attr_config WHERE name = $1"
        );
        let slf: Self = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(name)).await?
        } else {
            DB::pg_query_one(sql, &[&name]).await?
        };

        Cache::put(Cache::App, Self::cache_idx(&slf.name), &slf, CACHE_TTL_APP).await?;

        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        if let Some(slf) = Cache::get(Cache::App, IDX_USER_ATTR_CONFIG).await? {
            return Ok(slf);
        }

        let sql = sql_map!(UserAttrConfigEntity, "SELECT * FROM user_attr_config");
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 0).await?
        };

        Cache::put(Cache::App, IDX_USER_ATTR_CONFIG, &res, CACHE_TTL_APP).await?;

        Ok(res)
    }

    #[inline]
    pub async fn find_all_user_editable() -> Result<Vec<Self>, ErrorResponse> {
        // Self::find_all() is always cached. Therefore,
        // it is not that huge of a waste, if we filter later.
        Ok(Self::find_all()
            .await?
            .into_iter()
            .filter(|c| c.user_editable)
            .collect::<Vec<_>>())
    }

    #[inline]
    pub async fn find_with_default_value() -> Result<Vec<Self>, ErrorResponse> {
        // Even though with naively fetch all of them first and filter later, the `Self::find_all()`
        // is cached locally and therefore very fast. The total amount of custom attributes will
        // be small anyway.
        Ok(Self::find_all()
            .await?
            .into_iter()
            .filter(|v| v.default_value.is_some())
            .collect())
    }

    pub async fn update(
        name: String,
        req_data: UserAttrConfigRequest,
    ) -> Result<Self, ErrorResponse> {
        let mut slf = Self::find(name.clone()).await?;

        slf.name.clone_from(&req_data.name);
        slf.desc.clone_from(&req_data.desc);
        slf.user_editable = req_data.user_editable.unwrap_or(false);
        slf.default_value = if let Some(v) = &req_data.default_value {
            Some(serde_json::to_vec(v)?)
        } else {
            None
        };

        let client = DB::hql();
        let mut scope_updates = Vec::new();

        // we only need to update pre-computed data in other places if the name changes
        let user_attr_ids_cleanup = if name != req_data.name {
            let sql = sql!("SELECT user_id FROM user_attr_values WHERE key = $1");

            let user_attr_cache_clear_idxs = if is_hiqlite() {
                client
                    .query_raw(sql, params!(&name))
                    .await?
                    .into_iter()
                    .map(|mut row| row.get::<String>("user_id"))
                    .collect::<Vec<_>>()
            } else {
                DB::pg_query_rows(sql, &[&name], 0)
                    .await?
                    .into_iter()
                    .map(|row| row.get::<_, String>("user_id"))
                    .collect::<Vec<_>>()
            };

            // update all possible scope mappings
            let scopes = Scope::find_all().await?;
            for scope in scopes {
                let mut needs_update = false;

                let attr_include_access = if let Some(access) = scope.attr_include_access {
                    if access.contains(&name) {
                        needs_update = true;
                        let a = csv_rename(&access, &name, &req_data.name);
                        Some(a)
                    } else {
                        Some(access)
                    }
                } else {
                    None
                };

                let attr_include_id = if let Some(id) = scope.attr_include_id {
                    if id.contains(&name) {
                        needs_update = true;
                        let i = csv_rename(&id, &name, &req_data.name);
                        Some(i)
                    } else {
                        Some(id)
                    }
                } else {
                    None
                };

                if needs_update {
                    scope_updates.push((scope.id, attr_include_access, attr_include_id));
                }
            }

            user_attr_cache_clear_idxs
        } else {
            Vec::default()
        };

        let typ = &slf.typ.as_ref().map(UserAttrConfigTyp::as_str);

        // The entries this write invalidates. `name` is the previous and `slf.name` the new
        // name, both can have a cached entry, and the scope cache holds the attr mappings.
        let old_idx = Some(Cow::from(Self::cache_idx(&name).into_string()));
        let new_idx = Some(Cow::from(Self::cache_idx(&slf.name).into_string()));
        let user_value_keys = user_attr_ids_cleanup.iter().map(|user_id| {
            (
                Cache::User,
                Some(Cow::from(
                    UserAttrValueEntity::cache_idx(user_id).into_string(),
                )),
            )
        });
        let cache_entries = [
            (Cache::App, Some(Cow::from(IDX_USER_ATTR_CONFIG))),
            (Cache::App, old_idx),
            (Cache::App, new_idx),
            (Cache::App, Some(Cow::from(IDX_SCOPES))),
        ]
        .into_iter()
        .chain(user_value_keys);

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(scope_updates.len() + 1);

            for (id, attr_include_access, attr_include_id) in scope_updates {
                Scope::update_mapping_only_append(
                    &id,
                    attr_include_access,
                    attr_include_id,
                    &mut txn,
                );
            }

            txn.push((
                r"
UPDATE user_attr_config
SET name  = $1, desc = $2, default_value = $3, typ = $4, user_editable = $5
WHERE name = $6",
                params!(
                    &slf.name,
                    &slf.desc,
                    &slf.default_value,
                    typ,
                    slf.user_editable,
                    name
                ),
            ));

            client.txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            for (id, attr_include_access, attr_include_id) in scope_updates {
                Scope::update_mapping_only(&id, attr_include_access, attr_include_id, &txn).await?;
            }

            DB::pg_txn_append(
                &txn,
                r#"
UPDATE user_attr_config
SET name  = $1, "desc" = $2, default_value = $3, typ = $4, user_editable = $5
WHERE name = $6"#,
                &[
                    &slf.name,
                    &slf.desc,
                    &slf.default_value,
                    typ,
                    &slf.user_editable,
                    &name,
                ],
            )
            .await?;

            txn.commit().await?;
        }

        Cache::delete_delayed(cache_entries).await?;

        Ok(slf)
    }
}

impl UserAttrConfigEntity {
    pub async fn find_all_as_set() -> Result<HashSet<String>, ErrorResponse> {
        let attrs = Self::find_all().await?;

        let mut set = HashSet::with_capacity(attrs.len());
        for a in attrs {
            set.insert(a.name);
        }

        Ok(set)
    }

    #[must_use]
    pub fn names_hash_set(mut slf: Vec<Self>) -> HashSet<String> {
        let mut res = HashSet::with_capacity(slf.len());
        slf.drain(..).for_each(|s| {
            res.insert(s.name);
        });
        res
    }
}

impl From<UserAttrConfigEntity> for UserAttrConfigValueResponse {
    fn from(value: UserAttrConfigEntity) -> Self {
        Self {
            name: value.name,
            desc: value.desc,
            default_value: value
                .default_value
                .map(|v| serde_json::from_slice(&v).unwrap_or_default()),
            typ: value.typ,
            user_editable: value.user_editable,
        }
    }
}

/// The value for a pre-defined UserAttrConfig with all `serde_json::Value` being valid values.
/// Important: There is no further input validation / restriction
#[derive(Clone, Debug, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct UserAttrValueEntity {
    pub user_id: String,
    pub key: String,
    pub value: Vec<u8>,
}

impl UserAttrValueEntity {
    pub async fn clear_cache(cache_idx: String) -> Result<(), ErrorResponse> {
        Cache::delete_delayed([(Cache::User, Some(Cow::from(cache_idx)))]).await?;
        Ok(())
    }

    /// You MUST invalidate the returned cache keys with
    /// `Cache::delete_delayed` after a successful txn commit!
    pub async fn delete_all_by_key(
        key: &str,
        txn: &deadpool_postgres::Transaction<'_>,
    ) -> Result<Vec<String>, ErrorResponse> {
        let cache_idxs = DB::pg_query_rows(
            "SELECT user_id FROM user_attr_values WHERE key = $1",
            &[&key],
            0,
        )
        .await?
        .into_iter()
        .map(|r| {
            let user_id: String = r.get("user_id");
            Self::cache_idx(&user_id).into_string()
        })
        .collect::<Vec<_>>();

        DB::pg_txn_append(txn, "DELETE FROM user_attr_values WHERE key = $1", &[&key]).await?;

        Ok(cache_idxs)
    }

    /// You MUST invalidate the returned cache keys with
    /// `Cache::delete_delayed` after a successful txn commit!
    pub async fn delete_all_by_key_append(
        key: &str,
        txn: &mut Vec<(&str, Params)>,
    ) -> Result<Vec<String>, ErrorResponse> {
        let cache_idxs = DB::hql()
            .query_raw(
                sql!("SELECT user_id FROM user_attr_values WHERE key = $1"),
                params!(key),
            )
            .await?
            .into_iter()
            .map(|mut row| Self::cache_idx(&row.get::<String>("user_id")).into_string())
            .collect::<Vec<_>>();

        txn.push((
            sql!("DELETE FROM user_attr_values WHERE key = $1"),
            params!(key),
        ));

        Ok(cache_idxs)
    }

    pub async fn find_for_user(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let idx = || Self::cache_idx(user_id);
        if let Some(slf) = Cache::get(Cache::User, idx()).await? {
            return Ok(slf);
        }

        let sql = sql_map!(
            UserAttrValueEntity,
            r"
SELECT * FROM user_attr_values WHERE user_id = $1"
        );

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 0).await?
        };

        Cache::put(Cache::User, idx(), &res, CACHE_TTL_USER).await?;

        Ok(res)
    }

    /// Finds all existing values for the user and expands the result with default values from
    /// config entities, if any exist.
    #[inline]
    pub async fn find_for_user_with_defaults(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let mut res = Self::find_for_user(user_id).await?;
        let defaults = UserAttrConfigEntity::find_with_default_value().await?;

        // The total amount of user attrs with default values is probably very low, which makes
        // a `Vec<_>` and iterating over all of them the better option compared to a HashMap.
        for default in defaults {
            if !res.iter().any(|v| v.key == default.name) {
                debug_assert!(default.default_value.is_some());
                if let Some(value) = default.default_value {
                    res.push(Self {
                        user_id: user_id.to_string(),
                        key: default.name,
                        value,
                    });
                }
            }
        }

        Ok(res)
    }

    #[inline]
    pub async fn find_key_value_by_scope(
        scopes: &str,
        user_id: String,
    ) -> Result<Option<HashMap<String, serde_json::Value>>, ErrorResponse> {
        let values = Self::find_for_user(&user_id).await?;
        if values.is_empty() {
            return Ok(None);
        }

        let scopes = Scope::find_all()
            .await?
            .into_iter()
            .filter_map(|s| {
                if Scope::is_custom(&s.name)
                    && scopes.contains(&s.name)
                    && s.attr_include_access.is_some()
                    || s.attr_include_id.is_some()
                {
                    let mut incl = s.attr_include_access.unwrap_or_default();
                    incl.push_str(&s.attr_include_id.unwrap_or_default());
                    Some(incl)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();

        let mut res = HashMap::with_capacity(values.len());
        for value in values {
            for scope in &scopes {
                if scope.contains(&value.key) {
                    if let Ok(json) = serde_json::from_slice(value.value.as_slice()) {
                        res.insert(value.key, json);
                    }
                    break;
                }
            }
        }

        if res.is_empty() {
            Ok(None)
        } else {
            Ok(Some(res))
        }
    }

    pub async fn upsert_for_user(
        user_id: &str,
        req_data: UserAttrValuesUpdateRequest,
    ) -> Result<Vec<Self>, ErrorResponse> {
        // Not necessary for the operation and correctness, but look up the user first and return
        // an error, if it does not exist at all, for a better user experience.
        User::exists(user_id.to_string()).await?;

        let delete_value = |value: &Value| {
            if let Some(s) = value.as_str() {
                s.is_empty() || value == &Value::Null
            } else {
                value == &Value::Null
            }
        };

        let client = DB::hql();

        let res = if is_hiqlite() {
            let mut txn = Vec::with_capacity(req_data.values.len());

            for value in req_data.values {
                if delete_value(&value.value) {
                    txn.push((
                        sql!(
                            r"
DELETE FROM user_attr_values WHERE user_id = $1 AND key = $2"
                        ),
                        params!(user_id, value.key),
                    ));
                } else {
                    let v = serde_json::to_vec(&value.value)?;
                    txn.push((
                        sql!(
                            r"
INSERT INTO user_attr_values (user_id, key, value)
VALUES ($1, $2, $3)
ON CONFLICT(user_id, key) DO UPDATE SET value = $3"
                        ),
                        params!(user_id, value.key, v),
                    ));
                }
            }

            client.txn(txn).await?;
            client
                .query_map(
                    sql_map!(
                        UserAttrValueEntity,
                        r"
SELECT * FROM user_attr_values WHERE user_id = $1"
                    ),
                    params!(user_id),
                )
                .await?
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            for value in req_data.values {
                if delete_value(&value.value) {
                    DB::pg_txn_append(
                        &txn,
                        "DELETE FROM user_attr_values WHERE user_id = $1 AND key = $2",
                        &[&user_id, &value.key],
                    )
                    .await?;
                } else {
                    let v = serde_json::to_vec(&value.value)?;
                    DB::pg_txn_append(
                        &txn,
                        r"
    INSERT INTO user_attr_values (user_id, key, value)
    VALUES ($1, $2, $3)
    ON CONFLICT(user_id, key) DO UPDATE SET value = $3",
                        &[&user_id, &value.key, &v],
                    )
                    .await?;
                }
            }

            txn.commit().await?;

            DB::pg_query(
                "SELECT * FROM user_attr_values WHERE user_id = $1",
                &[&user_id],
                0,
            )
            .await?
        };

        let idx = Self::cache_idx(user_id);
        Cache::put(Cache::User, idx, &res, CACHE_TTL_USER).await?;

        Ok(res)
    }
}

impl UserAttrValueEntity {
    #[inline]
    fn cache_idx(user_id: &str) -> (&'static str, &str) {
        (IDX_USER_ATTR_CONFIG, user_id)
    }
}

impl From<UserAttrValueEntity> for UserAttrValueResponse {
    fn from(value: UserAttrValueEntity) -> Self {
        let val = serde_json::from_slice(&value.value).unwrap();
        Self {
            key: value.key,
            value: val,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::init_test_hiqlite;
    use std::time::Duration;

    /// The keys in parts are the keys the `format!`s used to build: cached data stays valid.
    #[test]
    fn cache_keys_are_the_formatted_keys() {
        assert_eq!(
            UserAttrConfigEntity::cache_idx("age").into_string(),
            format!("{IDX_USER_ATTR_CONFIG}_age")
        );
        assert_eq!(
            UserAttrValueEntity::cache_idx("u-1").into_string(),
            format!("{IDX_USER_ATTR_CONFIG}u-1")
        );
    }

    // The user that `2_init_data.sql` seeds, needed for the `user_attr_values` FKs.
    const SEED_USER: &str = "m4PJ3TnyP32LA8hzY23deme3";
    // The time a racing fill sleeps before it puts its snapshot: inside the write's
    // `CACHE_INVALIDATION_DELAY`, which is exactly the window the delay must cover.
    const RACE_FILL_DELAY: Duration = Duration::from_millis(10);

    /// Serializes the tests on the shared hiqlite node, which share the user attr tables.
    static ATTR_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn req(name: &str) -> UserAttrConfigRequest {
        UserAttrConfigRequest {
            name: name.to_string(),
            desc: None,
            default_value: None,
            typ: None,
            user_editable: Some(true),
        }
    }

    /// The list cache the way `find_all` fills it: read the DB, then put the snapshot.
    async fn list_snapshot() -> Vec<UserAttrConfigEntity> {
        DB::hql()
            .query_as("SELECT * FROM user_attr_config", params!())
            .await
            .unwrap()
    }

    async fn cached_list() -> Option<Vec<UserAttrConfigEntity>> {
        DB::hql()
            .get(Cache::App, IDX_USER_ATTR_CONFIG)
            .await
            .unwrap()
    }

    async fn cached_attr(name: &str) -> Option<UserAttrConfigEntity> {
        DB::hql()
            .get(
                Cache::App,
                UserAttrConfigEntity::cache_idx(name).into_string(),
            )
            .await
            .unwrap()
    }

    /// A fill whose snapshot is put [`RACE_FILL_DELAY`] after the spawn, into the window of a
    /// write's invalidation delay.
    fn racing_list_fill(snapshot: Vec<UserAttrConfigEntity>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            tokio::time::sleep(RACE_FILL_DELAY).await;
            DB::hql()
                .put(Cache::App, IDX_USER_ATTR_CONFIG, &snapshot, CACHE_TTL_APP)
                .await
                .unwrap();
        })
    }

    /// The list a `find_all` filled before a `create` is gone once that `create` returned, and
    /// the created attr is served.
    #[tokio::test]
    async fn create_invalidates_a_stale_list_fill() {
        let _lock = ATTR_LOCK.lock().await;
        init_test_hiqlite();

        let stale = list_snapshot().await;
        let fill = racing_list_fill(stale);

        UserAttrConfigEntity::create(req("race_attr_create"))
            .await
            .unwrap();
        fill.await.unwrap();

        assert!(
            cached_list().await.is_none(),
            "the create must invalidate the list a racing fill put back"
        );
        let names = UserAttrConfigEntity::find_all()
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>();
        assert!(names.iter().any(|i| i == "race_attr_create"), "{names:?}");
    }

    /// The list a `find_all` filled before a `delete` is gone once that `delete` returned, and
    /// the deleted attr is not served.
    #[tokio::test]
    async fn delete_invalidates_a_stale_list_fill() {
        let _lock = ATTR_LOCK.lock().await;
        init_test_hiqlite();

        UserAttrConfigEntity::create(req("race_attr_delete"))
            .await
            .unwrap();

        let stale = list_snapshot().await;
        let fill = racing_list_fill(stale);

        UserAttrConfigEntity::delete("race_attr_delete".to_string())
            .await
            .unwrap();
        fill.await.unwrap();

        assert!(
            cached_list().await.is_none(),
            "the delete must invalidate the list a racing fill put back"
        );
        let names = UserAttrConfigEntity::find_all()
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect::<Vec<_>>();
        assert!(!names.iter().any(|i| i == "race_attr_delete"), "{names:?}");
    }

    /// A rename clears the cache entry of the previous name, which the row no longer has, and
    /// the new name is served.
    #[tokio::test]
    async fn rename_invalidates_the_old_attr_key() {
        let _lock = ATTR_LOCK.lock().await;
        init_test_hiqlite();

        UserAttrConfigEntity::create(req("race_attr_old"))
            .await
            .unwrap();
        // `find` is what fills the single entry of a name
        UserAttrConfigEntity::find("race_attr_old".to_string())
            .await
            .unwrap();
        assert!(cached_attr("race_attr_old").await.is_some());

        UserAttrConfigEntity::update(
            "race_attr_old".to_string(),
            UserAttrConfigRequest {
                name: "race_attr_new".to_string(),
                ..req("race_attr_new")
            },
        )
        .await
        .unwrap();

        assert!(
            cached_attr("race_attr_old").await.is_none(),
            "the entry of the previous name must be gone"
        );
        assert_eq!(
            "race_attr_new",
            UserAttrConfigEntity::find("race_attr_new".to_string())
                .await
                .unwrap()
                .name
        );
    }

    /// The values cached for a user are gone once the config of one of its keys was deleted,
    /// also when a fill put a pre-delete snapshot back.
    #[tokio::test]
    async fn delete_invalidates_a_stale_user_value_fill() {
        let _lock = ATTR_LOCK.lock().await;
        init_test_hiqlite();

        UserAttrConfigEntity::create(req("race_value_delete"))
            .await
            .unwrap();
        DB::hql()
            .execute(
                "INSERT INTO user_attr_values (user_id, key, value) VALUES ($1, $2, $3)",
                params!(SEED_USER, "race_value_delete", br#"{"v":1}"#.to_vec()),
            )
            .await
            .unwrap();

        let stale: Vec<UserAttrValueEntity> = DB::hql()
            .query_as(
                "SELECT * FROM user_attr_values WHERE user_id = $1",
                params!(SEED_USER),
            )
            .await
            .unwrap();
        let idx = UserAttrValueEntity::cache_idx(SEED_USER).into_string();
        let fill = tokio::spawn(async move {
            tokio::time::sleep(RACE_FILL_DELAY).await;
            DB::hql()
                .put(Cache::User, idx, &stale, CACHE_TTL_USER)
                .await
                .unwrap();
        });

        UserAttrConfigEntity::delete("race_value_delete".to_string())
            .await
            .unwrap();
        fill.await.unwrap();

        let keys = UserAttrValueEntity::find_for_user(SEED_USER)
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.key)
            .collect::<Vec<_>>();
        assert!(!keys.iter().any(|i| i == "race_value_delete"), "{keys:?}");
    }
}
