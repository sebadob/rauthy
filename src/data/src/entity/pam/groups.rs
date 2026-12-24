use crate::database::{Cache, DB};
use crate::entity::pam::hosts::PamHost;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::pam::{PamGroupMembersResponse, PamGroupResponse};
use rauthy_common::constants::IDX_PAM_GROUP_COUNT;
use rauthy_common::is_hiqlite;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PamGroupType {
    Immutable,
    Host,
    User,
    Generic,
    Local,
}

impl FromStr for PamGroupType {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = match s {
            "immutable" => Self::Immutable,
            "host" => Self::Host,
            "user" => Self::User,
            "local" => Self::Local,
            _ => Self::Generic,
        };

        Ok(slf)
    }
}

impl PamGroupType {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Immutable => "immutable",
            Self::Host => "host",
            Self::User => "user",
            Self::Generic => "generic",
            Self::Local => "local",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct PamGroup {
    pub id: u32,
    pub name: String,
    #[column(parse)]
    pub typ: PamGroupType,
}

impl From<tokio_postgres::Row> for PamGroup {
    fn from(row: tokio_postgres::Row) -> Self {
        Self {
            id: row.get::<_, i64>("id") as u32,
            name: row.get("name"),
            typ: row.get::<_, String>("typ").parse().unwrap(),
        }
    }
}

impl PamGroup {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client.counter_get(Cache::App, IDX_PAM_GROUP_COUNT).await? {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT(*) AS count FROM pam_groups");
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
            .counter_set(Cache::App, IDX_PAM_GROUP_COUNT, count)
            .await?;

        Ok(count)
    }

    pub async fn insert(name: String, typ: PamGroupType) -> Result<Self, ErrorResponse> {
        let sql = sql!(
            r"
INSERT INTO pam_groups (name, typ)
VALUES ($1, $2)
ON CONFLICT (name) DO NOTHING
RETURNING *
"
        );

        let slf: Self = if is_hiqlite() {
            DB::hql()
                .execute_returning_map_one(sql, params!(name, typ.as_str()))
                .await?
        } else {
            DB::pg_query_one(sql, &[&name, &typ.as_str()]).await?
        };

        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(PamGroup, "SELECT * FROM pam_groups");

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 8).await?
        };

        Ok(res)
    }

    pub async fn find_by_id(id: u32) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(PamGroup, "SELECT * FROM pam_groups WHERE id = $1");

        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&i64::from(id)]).await?
        };

        Ok(slf)
    }

    pub async fn find_by_name(name: String) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(PamGroup, "SELECT * FROM pam_groups WHERE name = $1");

        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(name)).await?
        } else {
            DB::pg_query_one(sql, &[&name]).await?
        };

        Ok(slf)
    }

    pub async fn delete(id: u32) -> Result<(), ErrorResponse> {
        let slf = Self::find_by_id(id).await?;

        if let Some(err) = match slf.typ {
            PamGroupType::Immutable => Some("Immutable groups cannot be deleted"),
            PamGroupType::Host => {
                // only allow deletion if no host is assigned to this group
                let count = PamHost::count_with_group(slf.id).await?;
                if count > 0 {
                    Some("Cannot delete group with assigned hosts")
                } else {
                    None
                }
            }
            PamGroupType::User => {
                Some("User groups are automatically managed and cannot be deleted")
            }
            PamGroupType::Generic | PamGroupType::Local => None,
        } {
            return Err(ErrorResponse::new(ErrorResponseType::BadRequest, err));
        }

        let sql = sql!("DELETE FROM pam_groups WHERE id = $1");

        if is_hiqlite() {
            DB::hql().execute(sql, params!(id)).await?
        } else {
            DB::pg_execute(sql, &[&i64::from(id)]).await?
        };

        Ok(())
    }
}

impl PamGroup {
    pub async fn build_members_response(self) -> Result<PamGroupMembersResponse, ErrorResponse> {
        let sql = sql!(
            r"
SELECT name FROM pam_rel_groups_users pu
JOIN pam_users u ON pu.uid = u.id
WHERE pu.gid = $1
"
        );

        let members = if is_hiqlite() {
            DB::hql()
                .query_raw(sql, params!(self.id))
                .await?
                .into_iter()
                .map(|mut r| r.get("name"))
                .collect::<Vec<String>>()
        } else {
            DB::pg_query_rows(sql, &[&i64::from(self.id)], 4)
                .await?
                .into_iter()
                .map(|r| r.get("name"))
                .collect::<Vec<String>>()
        };

        Ok(PamGroupMembersResponse {
            id: self.id,
            name: self.name,
            typ: self.typ.into(),
            members,
        })
    }
}

impl From<PamGroup> for PamGroupResponse {
    fn from(g: PamGroup) -> Self {
        Self {
            id: g.id,
            name: g.name,
            typ: g.typ.into(),
        }
    }
}

impl From<PamGroupType> for rauthy_api_types::pam::PamGroupType {
    fn from(value: PamGroupType) -> Self {
        match value {
            PamGroupType::Immutable => Self::Immutable,
            PamGroupType::Host => Self::Host,
            PamGroupType::User => Self::User,
            PamGroupType::Generic => Self::Generic,
            PamGroupType::Local => Self::Local,
        }
    }
}

impl From<rauthy_api_types::pam::PamGroupType> for PamGroupType {
    fn from(value: rauthy_api_types::pam::PamGroupType) -> Self {
        match value {
            rauthy_api_types::pam::PamGroupType::Immutable => Self::Immutable,
            rauthy_api_types::pam::PamGroupType::Host => Self::Host,
            rauthy_api_types::pam::PamGroupType::User => Self::User,
            rauthy_api_types::pam::PamGroupType::Generic => Self::Generic,
            rauthy_api_types::pam::PamGroupType::Local => Self::Local,
        }
    }
}
