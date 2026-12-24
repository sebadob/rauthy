use crate::database::{Cache, DB};
use crate::entity::pam::authorized_keys::AuthorizedKey;
use crate::entity::pam::groups::{PamGroup, PamGroupType};
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::pam::{PamGroupUserLink, PamSshAuthKeyResponse, PamUserResponse};
use rauthy_common::constants::IDX_PAM_USER_COUNT;
use rauthy_common::is_hiqlite;
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct PamUser {
    pub id: u32,
    pub name: String,
    pub gid: u32,
    pub email: String,
    pub shell: String,
    pub home_dir: Option<String>,
}

impl From<tokio_postgres::Row> for PamUser {
    fn from(row: tokio_postgres::Row) -> Self {
        Self {
            id: row.get::<_, i64>("id") as u32,
            name: row.get("name"),
            gid: row.get::<_, i64>("gid") as u32,
            email: row.get("email"),
            shell: row.get("shell"),
            home_dir: row.get("home_dir"),
        }
    }
}

impl PamUser {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client.counter_get(Cache::App, IDX_PAM_USER_COUNT).await? {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT(*) AS count FROM pam_users");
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
            .counter_set(Cache::App, IDX_PAM_USER_COUNT, count)
            .await?;

        Ok(count)
    }

    pub async fn insert(username: String, email: String) -> Result<Self, ErrorResponse> {
        let group = PamGroup::insert(username, PamGroupType::User).await?;

        let sql_user = sql_map!(
            PamUser,
            r"
INSERT INTO pam_users (name, gid, email, shell)
VALUES ($1, $2, $3, '/bin/bash')
RETURNING *
"
        );
        let sql_rel = sql!(
            r"
INSERT INTO pam_rel_groups_users (gid, uid, wheel)
VALUES ($1, $2, false)
"
        );

        let slf = if is_hiqlite() {
            let slf: Self = DB::hql()
                .execute_returning_map_one(sql_user, params!(group.name, group.id, email))
                .await?;
            DB::hql()
                .execute(sql_rel, params!(group.id, slf.id))
                .await?;

            slf
        } else {
            let slf: Self =
                DB::pg_query_one(sql_user, &[&group.name, &i64::from(group.id), &email]).await?;

            DB::pg_execute(sql_rel, &[&i64::from(group.id), &i64::from(slf.id)]).await?;

            slf
        };

        Ok(slf)
    }

    pub async fn find_by_name(username: String) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(PamUser, "SELECT * FROM pam_users WHERE name = $1");

        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(username)).await?
        } else {
            DB::pg_query_one(sql, &[&username]).await?
        };

        Ok(slf)
    }

    pub async fn find_by_id(id: u32) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(PamUser, "SELECT * FROM pam_users WHERE id = $1");

        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&i64::from(id)]).await?
        };

        Ok(slf)
    }

    pub async fn find_by_user_id(user_id: String) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(
            PamUser,
            r"
SELECT * FROM pam_users WHERE email = (
    SELECT email FROM users WHERE id = $1
)
"
        );

        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(user_id)).await?
        } else {
            DB::pg_query_one(sql, &[&user_id]).await?
        };

        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(PamUser, "SELECT * FROM pam_users");

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 8).await?
        };

        Ok(res)
    }

    pub async fn find_emails_unlinked() -> Result<Vec<String>, ErrorResponse> {
        let sql = sql!(
            r"
SELECT u.email AS email FROM users u
LEFT JOIN pam_users pu ON u.email = pu.email
WHERE pu.id IS NULL
"
        );

        let emails: Vec<String> = if is_hiqlite() {
            DB::hql()
                .query_raw(sql, params!())
                .await?
                .into_iter()
                .map(|mut r| r.get("email"))
                .collect::<Vec<_>>()
        } else {
            DB::pg_query_rows(sql, &[], 16)
                .await?
                .into_iter()
                .map(|r| r.get("email"))
                .collect::<Vec<_>>()
        };

        Ok(emails)
    }

    pub async fn update_shell_home_dir(
        uid: u32,
        shell: String,
        home_dir: Option<String>,
    ) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE pam_users SET shell = $1, home_dir = $2 WHERE id = $3");

        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(shell, home_dir, uid))
                .await?;
        } else {
            DB::pg_execute(sql, &[&shell, &home_dir, &i64::from(uid)]).await?;
        }

        Ok(())
    }

    pub async fn update_groups(
        uid: u32,
        groups: Vec<PamGroupUserLink>,
    ) -> Result<(), ErrorResponse> {
        let sql_remove = sql!("DELETE FROM pam_rel_groups_users WHERE uid = $1");
        let sql_insert = sql!(
            r"
INSERT INTO pam_rel_groups_users (gid, uid, wheel)
VALUES ($1, $2, $3)
"
        );

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(1 + groups.len());

            txn.push((sql_remove, params!(uid)));
            for group in groups {
                debug_assert_eq!(uid, group.uid);
                txn.push((sql_insert, params!(group.gid, uid, group.wheel)));
            }

            DB::hql().txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            DB::pg_txn_append(&txn, sql_remove, &[&i64::from(uid)]).await?;
            for group in groups {
                debug_assert_eq!(uid, group.uid);
                DB::pg_txn_append(
                    &txn,
                    sql_insert,
                    &[&i64::from(group.gid), &i64::from(uid), &group.wheel],
                )
                .await?;
            }

            txn.commit().await?;
        }

        Ok(())
    }

    /// Deletes this user and the linked user group.
    pub async fn delete(self) -> Result<(), ErrorResponse> {
        let sql_user = sql!("DELETE FROM pam_users WHERE id = $1");
        let sql_group = sql!("DELETE FROM pam_groups WHERE name = $1 AND typ = $2");

        if is_hiqlite() {
            DB::hql()
                .txn([
                    (sql_user, params!(self.id)),
                    (sql_group, params!(self.name, PamGroupType::User.as_str())),
                ])
                .await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            DB::pg_txn_append(&txn, sql_user, &[&i64::from(self.id)]).await?;
            DB::pg_txn_append(&txn, sql_group, &[&self.name, &PamGroupType::User.as_str()]).await?;

            txn.commit().await?;
        }

        Ok(())
    }
}

impl PamUser {
    #[must_use]
    pub fn build_response(self, authorized_keys: Option<Vec<AuthorizedKey>>) -> PamUserResponse {
        let home_dir = self.home_dir();

        PamUserResponse {
            id: self.id,
            name: self.name,
            gid: self.gid,
            email: self.email,
            shell: self.shell,
            home_dir,
            authorized_keys: authorized_keys.map(|keys| {
                keys.into_iter()
                    .map(PamSshAuthKeyResponse::from)
                    .collect::<Vec<_>>()
            }),
        }
    }

    #[must_use]
    pub fn home_dir(&self) -> String {
        self.home_dir
            .clone()
            .unwrap_or_else(|| format!("/home/{}", self.name))
    }
}
