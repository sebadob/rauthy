use crate::database::{Cache, DB};
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_common::constants::IDX_FAILED_SCIM_TASK_COUNT;
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::ErrorResponse;
use std::fmt::{Display, Formatter};
use std::str::FromStr;

#[derive(Debug, Clone)]
pub enum ScimAction {
    // user_id
    UserCreateUpdate(String),
    UserDelete(String),
    // created ts of the last successful user for bigger syncs
    UsersSync(i64),
    // group_id
    GroupCreateUpdate(String),
    GroupDelete(String),
    GroupsSync,
    Unknown,
}

impl FromStr for ScimAction {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = if s.starts_with("uc_") {
            let (_, uid) = s.split_once('_').unwrap();
            Self::UserCreateUpdate(uid.to_string())
        } else if s.starts_with("ud_") {
            let (_, uid) = s.split_once('_').unwrap();
            Self::UserDelete(uid.to_string())
        } else if s.starts_with("us_") {
            let (_, ts_str) = s.split_once('_').unwrap();
            let ts = ts_str.parse::<i64>().unwrap_or_default();
            Self::UsersSync(ts)
        } else if s.starts_with("gc_") {
            let (_, gid) = s.split_once('_').unwrap();
            Self::GroupCreateUpdate(gid.to_string())
        } else if s.starts_with("gd_") {
            let (_, gid) = s.split_once('_').unwrap();
            Self::GroupDelete(gid.to_string())
        } else if s.starts_with("gs_") {
            Self::GroupsSync
        } else {
            Self::Unknown
        };

        Ok(slf)
    }
}

impl Display for ScimAction {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ScimAction::UserCreateUpdate(uid) => write!(f, "uc_{uid}"),
            ScimAction::UserDelete(uid) => write!(f, "ud_{uid}"),
            ScimAction::UsersSync(created_ts) => write!(f, "us_{created_ts}"),
            ScimAction::GroupCreateUpdate(gid) => write!(f, "gc_{gid}"),
            ScimAction::GroupDelete(gid) => write!(f, "gd_{gid}"),
            ScimAction::GroupsSync => write!(f, "gs_"),
            ScimAction::Unknown => write!(f, "unknown"),
        }
    }
}

#[derive(Debug, FromRow, FromPgRow)]
pub struct FailedScimTask {
    // pub action: ScimAction,
    pub client_id: String,
    #[column(parse)]
    pub action: ScimAction,
    pub retry_count: i32,
}

impl FailedScimTask {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client
            .counter_get(Cache::App, IDX_FAILED_SCIM_TASK_COUNT)
            .await?
        {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT(*) AS count FROM failed_scim_tasks");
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
            .counter_set(Cache::App, IDX_FAILED_SCIM_TASK_COUNT, count)
            .await?;

        Ok(count)
    }

    pub async fn upsert(action: &ScimAction, client_id: &str) -> Result<(), ErrorResponse> {
        let sql = sql!(
            r"
INSERT INTO failed_scim_tasks (client_id, action, retry_count)
VALUES ($1, $2, 0)
ON CONFLICT (client_id, action)
DO UPDATE SET retry_count = retry_count + 1"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(client_id, action.to_string()))
                .await?;
        } else {
            DB::pg_execute(sql, &[&client_id, &action.to_string()]).await?;
        }

        Ok(())
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(FailedScimTask, "SELECT * FROM failed_scim_tasks");

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 0).await?
        };

        Ok(res)
    }

    pub async fn delete(&self) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM failed_scim_tasks WHERE client_id = $1 AND action = $2");
        let action = self.action.to_string();

        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(&self.client_id, action))
                .await?;
        } else {
            DB::pg_execute(sql, &[&self.client_id, &action]).await?;
        }

        Ok(())
    }
}
