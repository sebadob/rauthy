use crate::database::{Cache, DB};
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_api_types::tos::{ToSLatestResponse, ToSResponse};
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};

static CACHE_IDX: &str = "tos_latest";

#[derive(Debug, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct ToS {
    pub ts: i64,
    pub author: String,
    pub is_html: bool,
    pub opt_until: Option<i64>,
    pub content: String,
}

impl ToS {
    pub async fn create(
        author: String,
        is_html: bool,
        opt_until: Option<i64>,
        content: String,
    ) -> Result<(), ErrorResponse> {
        let ts = Timestamp::now().as_second();

        let sql = sql!(
            r"
INSERT INTO tos (ts, author, is_html, opt_until, content)
VALUES ($1, $2, $3, $4, $5)"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(ts, &author, is_html, opt_until, &content))
                .await?;
        } else {
            DB::pg_execute(sql, &[&ts, &author, &is_html, &opt_until, &content]).await?;
        }

        let slf = Self {
            ts,
            author,
            is_html,
            opt_until,
            content,
        };
        DB::hql()
            .put(Cache::ToS, CACHE_IDX, &Some(&slf), None)
            .await?;

        Ok(())
    }

    pub async fn find(ts: i64) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(ToS, "SELECT * FROM tos WHERE ts = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(ts)).await?
        } else {
            DB::pg_query_one(sql, &[&ts]).await?
        };
        Ok(res)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(ToS, "SELECT * FROM tos");
        let res: Vec<Self> = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 0).await?
        };

        Ok(res)
    }

    pub async fn find_latest() -> Result<Option<Self>, ErrorResponse> {
        if let Some(slf) = DB::hql().get(Cache::ToS, CACHE_IDX).await? {
            return Ok(slf);
        }

        let sql = sql_map!(ToS, "SELECT * FROM tos ORDER BY ts DESC LIMIT 1");
        let slf: Option<Self> = if is_hiqlite() {
            DB::hql().query_map_optional(sql, params!()).await?
        } else {
            DB::pg_query_opt(sql, &[]).await?
        };

        DB::hql().put(Cache::ToS, CACHE_IDX, &slf, None).await?;

        Ok(slf)
    }
}

impl From<ToS> for ToSResponse {
    fn from(tos: ToS) -> Self {
        Self {
            ts: tos.ts,
            author: tos.author,
            is_html: tos.is_html,
            opt_until: tos.opt_until,
            content: tos.content,
        }
    }
}

impl From<ToS> for ToSLatestResponse {
    fn from(tos: ToS) -> Self {
        Self {
            ts: tos.ts,
            is_html: tos.is_html,
            opt_until: tos.opt_until,
            content: tos.content,
        }
    }
}
