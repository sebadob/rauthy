//! The `Session` entity and the MFA assurance of a session.
//!
//! `Session::is_mfa` means: a second factor has completed on this exact session, for this exact
//! session's principal. It is only ever written together with an [`MfaAssurance`] —
//! [`Session::set_authenticated`] at the end of a login, [`Session::set_mfa`] when a ceremony
//! completes outside of it — and it is read via [`Session::is_mfa_completed`]. `NoFactor` resets
//! it, `Ceremony` and `Provider` set it, `SamePrincipal` keeps what the session has earned.
//! Lifetime and state rules live in [`Session::is_valid`] and [`Session::set_authenticated`].

use crate::api_cookie::ApiCookie;
use crate::cache::{Cache, CacheView, Cached};
use crate::database::DB;
use crate::entity::continuation_token::ContinuationToken;
use crate::entity::users::User;
use crate::rauthy_config::RauthyConfig;
use actix_web::cookie::SameSite;
use actix_web::http::header::{HeaderName, HeaderValue};
use actix_web::{HttpRequest, cookie, web};
use chrono::Utc;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::generic::SearchParamsIdx;
use rauthy_common::constants::{
    CACHE_TTL_SESSION, COOKIE_SESSION, COOKIE_SESSION_FED_CM, CSRF_HEADER,
};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::get_rand;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::max;
use std::fmt::{Debug, Formatter};
use std::net::IpAddr;
use std::ops::Add;
use std::str::FromStr;
use std::time::Duration;
use tracing::{debug, trace, warn};

#[derive(Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct Session {
    pub id: String,
    pub csrf_token: String,
    pub user_id: Option<String>,
    pub roles: Option<String>,
    pub groups: Option<String>,
    /// A second factor has completed on this exact session, for this exact principal. Only
    /// [`Session::set_mfa`] and the `MfaAssurance` of a [`Session::set_authenticated`] ever write
    /// it, read it via [`Session::is_mfa_completed`].
    pub is_mfa: bool,
    #[column(parse)]
    pub state: SessionState,
    pub exp: i64,
    pub last_seen: i64,
    pub remote_ip: Option<String>,
}

/// A [`Session`] read in place from the cache ([`Session::find_cached`]): the same fields, the
/// strings borrowed from the cached bytes. Encoded exactly like a `Session`.
#[derive(Serialize, Deserialize)]
pub struct SessionRef<'a> {
    pub id: &'a str,
    pub csrf_token: &'a str,
    #[serde(borrow)]
    pub user_id: Option<&'a str>,
    #[serde(borrow)]
    pub roles: Option<&'a str>,
    #[serde(borrow)]
    pub groups: Option<&'a str>,
    pub is_mfa: bool,
    pub state: SessionState,
    pub exp: i64,
    pub last_seen: i64,
    #[serde(borrow)]
    pub remote_ip: Option<&'a str>,
}

impl CacheView for Session {
    type Ref<'a> = SessionRef<'a>;
}

impl Debug for Session {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.view().fmt(f)
    }
}

impl Debug for SessionRef<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Session {{ id: {}(...), csrf_token: {}(...), user_id: {:?}, roles: {:?}, groups: {:?}, \
        is_mfa: {}, state: {}, exp: {}, last_seen: {}, remote_ip: {:?} }}",
            &self.id[..5],
            &self.csrf_token[..5],
            self.user_id,
            self.roles,
            self.groups,
            self.is_mfa,
            self.state.as_str(),
            self.exp,
            self.last_seen,
            self.remote_ip
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Init,
    Auth,
    LoggedOut,
    Unknown,
}

impl FromStr for SessionState {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let res = match s {
            "init" => SessionState::Init,
            "auth" => SessionState::Auth,
            "logged_out" => SessionState::LoggedOut,
            _ => SessionState::Unknown,
        };
        Ok(res)
    }
}

impl From<rauthy_api_types::sessions::SessionState> for SessionState {
    fn from(value: rauthy_api_types::sessions::SessionState) -> Self {
        match value {
            rauthy_api_types::sessions::SessionState::Init => Self::Init,
            rauthy_api_types::sessions::SessionState::Auth => Self::Auth,
            rauthy_api_types::sessions::SessionState::LoggedOut => Self::LoggedOut,
            rauthy_api_types::sessions::SessionState::Unknown => Self::Unknown,
        }
    }
}

impl From<SessionState> for rauthy_api_types::sessions::SessionState {
    fn from(value: SessionState) -> Self {
        match value {
            SessionState::Init => Self::Init,
            SessionState::Auth => Self::Auth,
            SessionState::LoggedOut => Self::LoggedOut,
            SessionState::Unknown => Self::Unknown,
        }
    }
}

impl SessionState {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            SessionState::Init => "init",
            SessionState::Auth => "auth",
            SessionState::LoggedOut => "logged_out",
            SessionState::Unknown => "unknown",
        }
    }
}

/// The provenance of the `is_mfa` flag that gets written when a session is authenticated.
///
/// `Session::is_mfa` means: a second factor has completed on this exact session, for this exact
/// session's principal. Only `Ceremony` and `Provider` ever set it, and `SamePrincipal` carries
/// over an assurance that the session has already earned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MfaAssurance {
    /// No second factor was involved: the flag is reset to `false`, always.
    NoFactor,
    /// An OTP / Webauthn / passkey ceremony completed on this session.
    Ceremony,
    /// A trusted upstream IdP asserted MFA for this login (`ProviderMfaLogin::Yes`).
    Provider,
    /// Re-authentication of the session's own principal: keep the current value.
    SamePrincipal,
}

impl MfaAssurance {
    fn apply_to(self, current: bool) -> bool {
        match self {
            MfaAssurance::NoFactor => false,
            MfaAssurance::Ceremony | MfaAssurance::Provider => true,
            MfaAssurance::SamePrincipal => current,
        }
    }
}

// CRUD
impl Session {
    pub async fn delete(self) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM sessions WHERE id = $1");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(&self.id)).await?;
        } else {
            DB::pg_execute(sql, &[&self.id]).await?;
        }

        Cache::delete_delayed([(Cache::Session, Some(self.id))]).await?;

        Ok(())
    }

    pub async fn delete_by_user(user_id: &str) -> Result<(), ErrorResponse> {
        let sql = sql!("DELETE FROM sessions WHERE user_id = $1 RETURNING id");
        let sids: Vec<String> = if is_hiqlite() {
            let rows = DB::hql().execute_returning(sql, params!(user_id)).await?;

            let mut ids = Vec::with_capacity(rows.len());
            for row in rows {
                ids.push(row?.get("id"));
            }
            ids
        } else {
            let rows = DB::pg_query_rows(sql, &[&user_id], 2).await?;
            let mut ids = Vec::with_capacity(rows.len());
            for row in rows {
                ids.push(row.get::<_, String>("id"));
            }
            ids
        };

        Cache::delete_delayed(sids.into_iter().map(|id| (Cache::Session, Some(id)))).await?;

        Ok(())
    }

    pub async fn find(id: String) -> Result<Self, ErrorResponse> {
        if let Some(slf) = Cache::get(Cache::Session, &id).await? {
            return Ok(slf);
        }

        let slf = Self::find_db(id).await?;
        Cache::put(Cache::Session, &slf.id, &slf, CACHE_TTL_SESSION).await?;

        Ok(slf)
    }

    /// [`Session::find`], read in place: check the session on [`Cached::view`] before
    /// [`SessionRef::to_session`] allocates an owned one.
    pub async fn find_cached(id: String) -> Result<Cached<Self>, ErrorResponse> {
        if let Some(cached) = Cache::get_cached(Cache::Session, &id).await? {
            return Ok(cached);
        }

        let slf = Self::find_db(id).await?;
        let cached = Cached::encode(&slf)?;
        Cache::put_bytes(
            Cache::Session,
            slf.id,
            cached.bytes().to_vec(),
            CACHE_TTL_SESSION,
        )
        .await?;

        Ok(cached)
    }

    /// Takes the id owned: Hiqlite's parameters take it over, an unknown session id costs no copy.
    async fn find_db(id: String) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(Session, "SELECT * FROM sessions WHERE id = $1");
        if is_hiqlite() {
            Ok(DB::hql().query_map_one(sql, params!(id)).await?)
        } else {
            DB::pg_query_one(sql, &[&id]).await
        }
    }

    // not cached -> only used in the admin ui and can get very big
    pub async fn find_all(state: SessionState) -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(
            Session,
            "SELECT * FROM sessions WHERE state = $1 ORDER BY exp DESC"
        );
        let sessions = if is_hiqlite() {
            DB::hql().query_map(sql, params!(state.as_str())).await?
        } else {
            DB::pg_query(sql, &[&state.as_str()], 4).await?
        };
        Ok(sessions)
    }

    pub async fn find_paginated(
        continuation_token: Option<ContinuationToken>,
        page_size: i64,
        offset: i64,
        backwards: bool,
        state: SessionState,
    ) -> Result<(Vec<Self>, Option<ContinuationToken>), ErrorResponse> {
        let state = state.as_str();

        // Allowing this unused assignment here makes the type conflicts
        // from sqlx later easier to handle.
        #[allow(unused_assignments)]
        let mut res = None;
        let mut latest_ts = 0;
        let size_hint = page_size as usize;

        if let Some(token) = continuation_token {
            if backwards {
                let sql = sql_map!(
                    Session,
                    r"
SELECT *
FROM sessions
WHERE exp >= $1 AND id != $2 AND state = $3
ORDER BY exp ASC
LIMIT $4
OFFSET $5"
                );

                let mut rows: Vec<Self> = if is_hiqlite() {
                    DB::hql()
                        .query_map(sql, params!(token.ts, token.id, state, page_size, offset))
                        .await?
                } else {
                    DB::pg_query(
                        sql,
                        &[&token.ts, &token.id, &state, &page_size, &offset],
                        size_hint,
                    )
                    .await?
                };

                rows.reverse();
                if let Some(s) = rows.last() {
                    latest_ts = s.exp;
                }
                res = Some(rows);
            } else {
                let sql = sql_map!(
                    Session,
                    r"
SELECT *
FROM sessions
WHERE exp <= $1 AND id != $2 AND state = $3
ORDER BY exp DESC
LIMIT $4
OFFSET $5"
                );

                let rows: Vec<Self> = if is_hiqlite() {
                    DB::hql()
                        .query_map(sql, params!(token.ts, token.id, state, page_size, offset))
                        .await?
                } else {
                    DB::pg_query(
                        sql,
                        &[&token.ts, &token.id, &state, &page_size, &offset],
                        size_hint,
                    )
                    .await?
                };

                if let Some(s) = rows.last() {
                    latest_ts = s.exp;
                }
                res = Some(rows);
            }
        } else if backwards {
            // backwards without any continuation token will simply
            // serve the last elements without any other conditions
            let sql = sql_map!(
                Session,
                r"
SELECT *
FROM sessions
WHERE state = $1
ORDER BY exp ASC
LIMIT $2
OFFSET $3"
            );

            let mut rows: Vec<Self> = if is_hiqlite() {
                DB::hql()
                    .query_map(sql, params!(state, page_size, offset))
                    .await?
            } else {
                DB::pg_query(sql, &[&state, &page_size, &offset], size_hint).await?
            };

            rows.reverse();
            if let Some(s) = rows.last() {
                latest_ts = s.exp;
            }
            res = Some(rows);
        } else {
            let sql = sql_map!(
                Session,
                r"
SELECT *
FROM sessions
WHERE state = $1
ORDER BY exp DESC
LIMIT $2
OFFSET $3"
            );

            let rows: Vec<Self> = if is_hiqlite() {
                DB::hql()
                    .query_map(sql, params!(state, page_size, offset))
                    .await?
            } else {
                DB::pg_query(sql, &[&state, &page_size, &offset], size_hint).await?
            };

            if let Some(s) = rows.last() {
                latest_ts = s.exp;
            }
            res = Some(rows);
        }

        let res = res
            .expect("sessions paginated should always be at least an empty Vec<_> at this point");
        let token = res
            .last()
            .map(|entry| ContinuationToken::new(entry.id.clone(), latest_ts));

        Ok((res, token))
    }

    /// Invalidates all sessions by setting the expiry to `now()`
    pub async fn invalidate_all() -> Result<(), ErrorResponse> {
        let now = Utc::now().timestamp() - 1;
        let sql = sql!("UPDATE sessions SET exp = $1 WHERE exp > $1");

        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(now)).await?
        } else {
            DB::pg_execute(sql, &[&now]).await?
        };
        // at least the session used to invalidate all will always exist
        debug_assert!(rows_affected > 0);

        Cache::delete_delayed([(Cache::Session, None::<String>)]).await?;

        Ok(())
    }

    /// Returns `Vec<SessionId>`
    pub async fn invalidate_for_user(uid: &str) -> Result<Vec<String>, ErrorResponse> {
        let sql = sql!("DELETE FROM sessions WHERE user_id = $1 RETURNING id");
        let sids: Vec<String> = if is_hiqlite() {
            let rows = DB::hql().execute_returning(sql, params!(uid)).await?;

            let mut ids = Vec::with_capacity(rows.len());
            for row in rows {
                ids.push(row?.get("id"));
            }
            ids
        } else {
            let rows = DB::pg_query_rows(sql, &[&uid], 1).await?;
            let mut ids = Vec::with_capacity(rows.len());
            for row in rows {
                ids.push(row.get("id"));
            }
            ids
        };

        let mut cache_keys: Vec<String> = Vec::with_capacity(sids.len());
        for sid in &sids {
            cache_keys.push(sid.clone());
        }
        Cache::delete_delayed(
            cache_keys
                .into_iter()
                .map(|key| (Cache::Session, Some(key))),
        )
        .await?;

        Ok(sids)
    }

    /// Inserts or updates a live session; expired sessions are rejected.
    pub async fn upsert(&self) -> Result<(), ErrorResponse> {
        let now = Utc::now().timestamp();
        if self.exp <= now {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Session has expired",
            ));
        }

        let sql = sql!(
            r"
INSERT INTO
sessions (id, csrf_token, user_id, roles, groups, is_mfa, state, exp, last_seen, remote_ip)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
ON CONFLICT(id) DO UPDATE
SET user_id = $3, roles = $4, groups = $5, is_mfa = $6, state = $7, exp = $8, last_seen = $9,
    remote_ip = $10
WHERE sessions.exp > $11"
        );

        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        &self.id,
                        &self.csrf_token,
                        &self.user_id,
                        &self.roles,
                        &self.groups,
                        self.is_mfa,
                        self.state.as_str(),
                        self.exp,
                        self.last_seen,
                        &self.remote_ip,
                        now
                    ),
                )
                .await?
        } else {
            DB::pg_execute(
                sql,
                &[
                    &self.id,
                    &self.csrf_token,
                    &self.user_id,
                    &self.roles,
                    &self.groups,
                    &self.is_mfa,
                    &self.state.as_str(),
                    &self.exp,
                    &self.last_seen,
                    &self.remote_ip,
                    &now,
                ],
            )
            .await?
        };

        if rows_affected == 0 {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Session has expired",
            ));
        }

        Cache::put(Cache::Session, self.id.clone(), self, CACHE_TTL_SESSION).await?;

        Ok(())
    }

    /// Refreshes `last_seen` without inserting or resurrecting a session.
    pub async fn touch_last_seen(&mut self) -> Result<(), ErrorResponse> {
        let now = Utc::now().timestamp();
        let sql = sql!("UPDATE sessions SET last_seen = $1 WHERE id = $2 AND exp > $1");

        let rows_affected = if is_hiqlite() {
            DB::hql().execute(sql, params!(now, &self.id)).await?
        } else {
            DB::pg_execute(sql, &[&now, &self.id]).await?
        };

        if rows_affected == 1 {
            self.last_seen = now;
            Cache::put(Cache::Session, self.id.clone(), self, CACHE_TTL_SESSION).await?;
        }

        Ok(())
    }

    /// Caution: Uses regex / LIKE on the database -> very costly query
    pub async fn search(
        idx: &SearchParamsIdx,
        q: &str,
        limit: i64,
    ) -> Result<Vec<Self>, ErrorResponse> {
        let q = format!("%{q}%");

        let size_hint = max(limit as usize, 1);
        // SQLite has no `ILIKE` and its `LIKE` is case-insensitive for ASCII already
        let like = if is_hiqlite() { "LIKE" } else { "ILIKE" };

        let sql = match idx {
            SearchParamsIdx::UserId => {
                format!("SELECT * FROM sessions WHERE user_id {like} $1 ORDER BY exp DESC LIMIT $2")
            }
            SearchParamsIdx::Id | SearchParamsIdx::SessionId => {
                format!("SELECT * FROM sessions WHERE id {like} $1 ORDER BY exp DESC LIMIT $2")
            }
            SearchParamsIdx::Ip => {
                format!(
                    "SELECT * FROM sessions WHERE remote_ip {like} $1 ORDER BY exp DESC LIMIT $2"
                )
            }
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "supported search idx for users: id / session_id, user_id, ip",
                ));
            }
        };

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(q, limit)).await?
        } else {
            DB::pg_query(&sql, &[&q, &limit], size_hint).await?
        };

        Ok(res)
    }

    #[inline]
    pub async fn set_authenticated(
        &mut self,
        user: &User,
        assurance: MfaAssurance,
    ) -> Result<(), ErrorResponse> {
        let now = Utc::now().timestamp();
        // An expired session must never be resurrected
        if self.exp <= now {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Session has expired",
            ));
        }
        // A logged-out session must never be resurrected
        if self.state == SessionState::LoggedOut {
            return Err(ErrorResponse::new(
                ErrorResponseType::SessionExpired,
                "Session has been logged out",
            ));
        }
        self.last_seen = now;
        self.state = SessionState::Auth;
        self.validate_user_expiry(user)?;
        self.user_id = Some(user.id.clone());
        self.roles = Some(user.roles.clone());
        self.groups.clone_from(&user.groups);
        self.is_mfa = assurance.apply_to(self.is_mfa);

        // This function MUST NOT use `self.upsert()`, because it might insert
        // a new session during a race-condition.
        let sql = sql!(
            r"
UPDATE sessions
SET last_seen = $1, state = $2, user_id = $3, roles = $4, groups = $5, is_mfa = $6
WHERE id = $7 AND exp > $8 AND (state = $9 OR state = $10)"
        );

        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        self.last_seen,
                        self.state.as_str(),
                        &self.user_id,
                        &self.roles,
                        &self.groups,
                        self.is_mfa,
                        &self.id,
                        self.last_seen,
                        SessionState::Init.as_str(),
                        SessionState::Auth.as_str()
                    ),
                )
                .await?
        } else {
            DB::pg_execute(
                sql,
                &[
                    &self.last_seen,
                    &self.state.as_str(),
                    &self.user_id,
                    &self.roles,
                    &self.groups,
                    &self.is_mfa,
                    &self.id,
                    &self.last_seen,
                    &SessionState::Init.as_str(),
                    &SessionState::Auth.as_str(),
                ],
            )
            .await?
        };

        if rows_affected == 0 {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Session has expired, was logged-out, or removed",
            ));
        }

        Cache::put(Cache::Session, self.id.clone(), self, CACHE_TTL_SESSION).await?;

        Ok(())
    }
}

impl Session {
    /// exp_in will be the time in seconds when the session will expire
    #[must_use]
    pub fn new(exp_in: Duration, remote_ip: Option<IpAddr>) -> Self {
        let id = get_rand(32);
        let csrf_token = get_rand(32);
        let now = Utc::now();

        Self {
            id,
            csrf_token,
            user_id: None,
            roles: None,
            groups: None,
            is_mfa: false, // cannot be known during creation
            state: SessionState::Init,
            exp: now.add(exp_in).timestamp(),
            last_seen: now.timestamp(),
            remote_ip: remote_ip.map(|ip| ip.to_string()),
        }
    }

    /// exp_in will be the time in seconds when the session will expire
    pub fn try_new(
        user: &User,
        exp_in: u32,
        remote_ip: Option<String>,
    ) -> Result<Self, ErrorResponse> {
        let id = get_rand(32);
        let csrf_token = get_rand(32);
        let user_id = Some(user.id.clone());
        let roles = Some(user.roles.clone());
        let groups = user.groups.clone();

        let now = Utc::now();

        // make sure to check the max session lifetime for expiring users
        let exp = if let Some(ts) = user.user_expires {
            if now.timestamp() > ts {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "User has expired",
                ));
            }
            let target = now
                .add(chrono::Duration::seconds(i64::from(exp_in)))
                .timestamp();
            if ts < target { ts } else { target }
        } else {
            now.add(chrono::Duration::seconds(i64::from(exp_in)))
                .timestamp()
        };

        Ok(Self {
            id,
            csrf_token,
            user_id,
            roles,
            groups,
            is_mfa: false, // cannot be known during creation
            state: SessionState::Init,
            exp,
            last_seen: now.timestamp(),
            remote_ip,
        })
    }

    #[must_use]
    pub fn client_cookie(&self) -> cookie::Cookie<'_> {
        let max_age = self.exp - Utc::now().timestamp();
        ApiCookie::build(COOKIE_SESSION, Cow::from(&self.id), max_age)
    }

    #[must_use]
    pub fn client_cookie_fed_cm(&self) -> cookie::Cookie<'_> {
        ApiCookie::build_with_same_site(
            COOKIE_SESSION_FED_CM,
            Cow::from(&self.id),
            i64::from(RauthyConfig::get().vars.fedcm.session_lifetime),
            SameSite::None,
        )
    }

    pub fn extract_from_req(
        session_req: web::ReqData<Option<Session>>,
    ) -> Result<Session, ErrorResponse> {
        if session_req.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Session cookie is missing",
            ));
        }
        Ok(session_req.into_inner().unwrap())
    }

    /// Extracts the session from an `Option<Session>` coming from an HttpRequest, validates the
    /// CSRF token from the Header and then returns the Session.
    pub fn extract_validate_csrf(
        session_req: web::ReqData<Option<Session>>,
        req: &HttpRequest,
    ) -> Result<Session, ErrorResponse> {
        let s = Session::extract_from_req(session_req)?;
        s.validate_csrf(req)?;
        Ok(s)
    }

    #[must_use]
    pub fn get_csrf_header(token: &str) -> (HeaderName, HeaderValue) {
        (
            HeaderName::from_str(CSRF_HEADER).unwrap(),
            HeaderValue::from_str(token).unwrap(),
        )
    }

    pub async fn invalidate(self) -> Result<(), ErrorResponse> {
        let now = Utc::now().timestamp() - 1;
        let state = SessionState::LoggedOut.as_str().to_string();

        let sql = sql!("UPDATE sessions SET exp = $1, state = $2 WHERE id = $3");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(now, state, &self.id))
                .await?;
        } else {
            DB::pg_execute(sql, &[&now, &state, &self.id]).await?;
        }

        Cache::delete_delayed([(Cache::Session, Some(self.id))]).await?;

        Ok(())
    }

    #[inline(always)]
    pub fn state(&self) -> Result<SessionState, ErrorResponse> {
        SessionState::from_str(self.state.as_str())
            .map_err(|_| ErrorResponse::new(ErrorResponseType::Internal, "invalid SessionState"))
    }

    /// Checks expiry, timeout, state, and the optional remote IP: see [`SessionRef::is_valid`].
    #[must_use]
    pub fn is_valid(
        &self,
        session_timeout: i64,
        remote_ip: Option<IpAddr>,
        req_path: &str,
    ) -> bool {
        self.view().is_valid(session_timeout, remote_ip, req_path)
    }

    /// The session as a [`SessionRef`], borrowing its strings: no allocation.
    #[must_use]
    pub fn view(&self) -> SessionRef<'_> {
        SessionRef {
            id: &self.id,
            csrf_token: &self.csrf_token,
            user_id: self.user_id.as_deref(),
            roles: self.roles.as_deref(),
            groups: self.groups.as_deref(),
            is_mfa: self.is_mfa,
            state: self.state.clone(),
            exp: self.exp,
            last_seen: self.last_seen,
            remote_ip: self.remote_ip.as_deref(),
        }
    }
}

impl SessionRef<'_> {
    /// The owned session: allocates its strings.
    #[must_use]
    pub fn to_session(&self) -> Session {
        Session {
            id: self.id.to_string(),
            csrf_token: self.csrf_token.to_string(),
            user_id: self.user_id.map(str::to_string),
            roles: self.roles.map(str::to_string),
            groups: self.groups.map(str::to_string),
            is_mfa: self.is_mfa,
            state: self.state.clone(),
            exp: self.exp,
            last_seen: self.last_seen,
            remote_ip: self.remote_ip.map(str::to_string),
        }
    }

    #[inline(always)]
    pub fn state(&self) -> Result<SessionState, ErrorResponse> {
        SessionState::from_str(self.state.as_str())
            .map_err(|_| ErrorResponse::new(ErrorResponseType::Internal, "invalid SessionState"))
    }

    /// Checks expiry, timeout, state, and the optional remote IP.
    pub fn is_valid(
        &self,
        session_timeout: i64,
        remote_ip: Option<IpAddr>,
        req_path: &str,
    ) -> bool {
        let now = Utc::now().timestamp();
        if self.exp < now {
            return false;
        }
        if self.last_seen < now - session_timeout {
            return false;
        }

        let state = match self.state() {
            Ok(s) => s,
            Err(err) => {
                debug!("{}", err.message);
                return false;
            }
        };

        // Init sessions are valid only on the explicit login endpoints.
        // `/auth/v1/keep_alive` is the login page's idle ticker and belongs to that group.
        let init_allowed = match state {
            SessionState::Auth => true,
            SessionState::Init => {
                #[cfg(debug_assertions)]
                let exceptions = [
                    "/auth/v1/oidc/authorize",
                    "/auth/v1/dev/authorize",
                    "/auth/v1/oidc/callback",
                    "/auth/v1/oidc/token",
                    "/auth/v1/keep_alive",
                    "/auth/v1/providers/login",
                    "/auth/v1/providers/callback",
                    "/auth/v1/dev/providers_callback",
                    "/auth/v1/users/otp_start",
                    "/auth/v1/users/otp_finish",
                    "/auth/v1/users/webauthn_start",
                    "/auth/v1/users/webauthn_finish",
                    "/auth/v1/tos/accept",
                    "/auth/v1/tos/deny",
                ];
                #[cfg(not(debug_assertions))]
                let exceptions = [
                    "/auth/v1/atproto/client_metadata",
                    "/auth/v1/oidc/authorize",
                    "/auth/v1/oidc/callback",
                    "/auth/v1/oidc/token",
                    "/auth/v1/keep_alive",
                    "/auth/v1/providers/login",
                    "/auth/v1/providers/callback",
                    "/auth/v1/users/otp_start",
                    "/auth/v1/users/otp_finish",
                    "/auth/v1/users/webauthn_start",
                    "/auth/v1/users/webauthn_finish",
                    "/auth/v1/tos/accept",
                    "/auth/v1/tos/deny",
                ];
                let allowed = exceptions.contains(&req_path);
                if !allowed {
                    trace!(
                        "Session in Init state used on invalid path: {:?} -> {}",
                        self, req_path
                    );
                }
                allowed
            }
            _ => false,
        };

        if let Some(remote_ip) = remote_ip {
            let session_ip = self.remote_ip.and_then(|ip| IpAddr::from_str(ip).ok());
            if Some(remote_ip) != session_ip {
                warn!(
                    session_id = self.id,
                    ?session_ip,
                    ?remote_ip,
                    "Invalid access for session",
                );
                return false;
            }
        }

        init_allowed
    }

    #[inline(always)]
    pub fn validate_csrf(&self, req: &HttpRequest) -> Result<(), ErrorResponse> {
        let csrf = get_header_value(req, CSRF_HEADER);
        if csrf.is_err() {
            return Err(ErrorResponse::new(
                ErrorResponseType::CSRFTokenError,
                "CSRF Token not present in HTTP Header",
            ));
        }
        if constant_time_eq::constant_time_eq(self.csrf_token.as_bytes(), csrf?.as_bytes()) {
            return Ok(());
        }

        Err(ErrorResponse::new(
            ErrorResponseType::CSRFTokenError,
            "CSRF Token is not correct",
        ))
    }
}

impl Session {
    pub fn groups_as_vec(&self) -> Result<Vec<&str>, ErrorResponse> {
        if self.groups.is_none() {
            return Ok(Vec::default());
        }
        let mut res = Vec::new();
        self.groups
            .as_ref()
            .unwrap()
            .split(',')
            .map(str::trim)
            .for_each(|g| res.push(g));
        Ok(res)
    }

    pub fn roles_as_vec(&self) -> Result<Vec<String>, ErrorResponse> {
        if self.roles.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                format!("User '{}' is not assigned to any roles", self.id),
            ));
        }
        Ok(self
            .roles
            .as_ref()
            .unwrap()
            .split(',')
            .map(ToString::to_string)
            .collect())
    }

    #[inline]
    pub async fn set_mfa(&mut self, assurance: MfaAssurance) -> Result<(), ErrorResponse> {
        self.is_mfa = assurance.apply_to(self.is_mfa);
        self.upsert().await
    }

    /// True when a second factor has completed on this session for its current principal.
    #[inline]
    #[must_use]
    pub fn is_mfa_completed(&self) -> bool {
        self.is_mfa
    }

    #[inline(always)]
    pub fn validate_csrf(&self, req: &HttpRequest) -> Result<(), ErrorResponse> {
        self.view().validate_csrf(req)
    }

    pub fn validate_user_expiry(&mut self, user: &User) -> Result<(), ErrorResponse> {
        if let Some(ts) = user.user_expires {
            if Utc::now().timestamp() > ts {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "User has expired",
                ));
            } else if ts < self.exp {
                self.exp = ts;
            }
        }

        Ok(())
    }
}

pub fn get_header_value<'a>(
    req: &'a HttpRequest,
    val: &'a str,
) -> Result<&'a HeaderValue, ErrorResponse> {
    let res = req.headers().get(val).ok_or_else(|| {
        ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("Missing header value '{val}'"),
        )
    })?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use crate::entity::sessions::{Session, SessionState};
    use actix_web::test::TestRequest;
    use rauthy_common::constants::CSRF_HEADER;
    use std::net::IpAddr;
    use std::str::FromStr;
    use std::time::Duration;

    /// The cache reads sessions in place as `SessionRef`: both must encode to the same bytes, so
    /// a session cached by `put` reads as a view and the other way round.
    #[test]
    fn session_ref_has_the_session_layout() {
        use crate::cache::Cached;

        let mut s = Session::new(Duration::from_hours(1), None);
        s.user_id = Some("user-1".to_string());
        s.roles = Some("admin,user".to_string());
        s.remote_ip = Some("10.0.0.1".to_string());

        let cached = Cached::encode(&s).unwrap();
        let view = cached.view().unwrap();
        assert_eq!(view.id, s.id);
        assert_eq!(view.csrf_token, s.csrf_token);
        assert_eq!(view.user_id, Some("user-1"));
        assert_eq!(view.groups, None);
        assert_eq!(view.state, s.state);
        assert_eq!(view.remote_ip, Some("10.0.0.1"));
        assert_eq!(
            Cached::<Session>::encode(&view.to_session())
                .unwrap()
                .bytes(),
            cached.bytes(),
            "the owned copy encodes to the same bytes"
        );
        assert!(
            cached.bytes().as_ptr_range().contains(&view.id.as_ptr()),
            "read in place"
        );
        assert_eq!(format!("{s:?}"), format!("{view:?}"));
    }

    #[test]
    fn test_validate_csrf() {
        let s = Session::new(Duration::from_hours(1), None);

        let ok = TestRequest::default()
            .insert_header((CSRF_HEADER, s.csrf_token.clone()))
            .to_http_request();
        assert!(s.validate_csrf(&ok).is_ok());

        let wrong = TestRequest::default()
            .insert_header((CSRF_HEADER, "wrong-token"))
            .to_http_request();
        assert!(s.validate_csrf(&wrong).is_err());

        let missing = TestRequest::default().to_http_request();
        assert!(s.validate_csrf(&missing).is_err());
    }

    #[test]
    fn test_session_validation() {
        let mut s = Session::new(Duration::from_hours(1), None);

        let path_exep_1 = "/auth/v1/oidc/authorize";
        let path_exep_2 = "/auth/v1/oidc/token";

        assert!(s.is_valid(600, None, path_exep_1));
        assert!(s.is_valid(600, None, path_exep_2));

        let ip = IpAddr::from_str("192.168.1.100").unwrap();
        s.remote_ip = Some(ip.to_string());
        assert!(s.is_valid(600, Some(ip), path_exep_1));
        assert!(s.is_valid(600, Some(ip), path_exep_2));

        assert!(!s.is_valid(600, Some(ip), "/"));

        s.state = SessionState::Auth;
        assert!(s.is_valid(600, Some(ip), "/"));
    }

    #[test]
    fn test_init_session_needs_exception_path_without_ip_validation() {
        let s = Session::new(Duration::from_hours(1), None);
        assert!(!s.is_valid(600, None, "/"));
        assert!(!s.is_valid(600, None, "/auth/v1/users"));

        assert!(s.is_valid(600, None, "/auth/v1/oidc/authorize"));
        assert!(s.is_valid(600, None, "/auth/v1/oidc/token"));

        let mut a = Session::new(Duration::from_hours(1), None);
        a.state = SessionState::Auth;
        assert!(a.is_valid(600, None, "/"));

        let mut l = Session::new(Duration::from_hours(1), None);
        l.state = SessionState::LoggedOut;
        assert!(!l.is_valid(600, None, "/"));
        let mut u = Session::new(Duration::from_hours(1), None);
        u.state = SessionState::Unknown;
        assert!(!u.is_valid(600, None, "/"));
    }
}
