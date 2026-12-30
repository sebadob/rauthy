use crate::api_cookie::ApiCookie;
use crate::database::DB;
use crate::rauthy_config::RauthyConfig;
use actix_web::HttpRequest;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_common::constants::{PWD_CSRF_HEADER, PWD_RESET_COOKIE};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{get_rand, real_ip_from_req};
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::{Debug, Display, Formatter};
use std::ops::Add;
use std::str::FromStr;
use std::time::Duration;
use time::OffsetDateTime;
use tracing::warn;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MagicLinkUsage {
    EmailChange(String),
    PasswordReset(Option<String>),
    NewUser(Option<String>),
}

impl TryFrom<&String> for MagicLinkUsage {
    type Error = ErrorResponse;

    fn try_from(value: &String) -> Result<Self, Self::Error> {
        Self::from_str(value.as_str())
    }
}

impl FromStr for MagicLinkUsage {
    type Err = ErrorResponse;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (ty, v) = value.split_once('$').unwrap_or((value, ""));
        let slf = match ty {
            "email_change" => MagicLinkUsage::EmailChange(v.to_string()),
            "new_user" => {
                if !v.is_empty() {
                    MagicLinkUsage::NewUser(Some(v.to_string()))
                } else {
                    MagicLinkUsage::NewUser(None)
                }
            }
            "password_reset" => {
                if !v.is_empty() {
                    MagicLinkUsage::PasswordReset(Some(v.to_string()))
                } else {
                    MagicLinkUsage::PasswordReset(None)
                }
            }
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Invalid string for MagicLinkUsage parsing",
                ));
            }
        };

        Ok(slf)
    }
}

impl Display for MagicLinkUsage {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        // For types with a value, `$` was chosen as the separating characters since it is URL safe.
        // It also makes splitting of the value quite easy.
        match self {
            MagicLinkUsage::EmailChange(email) => write!(f, "email_change${email}"),
            MagicLinkUsage::NewUser(redirect_uri) => {
                if let Some(uri) = redirect_uri {
                    write!(f, "new_user${uri}")
                } else {
                    write!(f, "new_user")
                }
            }
            MagicLinkUsage::PasswordReset(redirect_uri) => {
                if let Some(uri) = redirect_uri {
                    write!(f, "password_reset${uri}")
                } else {
                    write!(f, "password_reset")
                }
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct MagicLink {
    pub id: String,
    pub user_id: String,
    pub csrf_token: String,
    pub cookie: Option<String>,
    pub exp: i64,
    pub used: bool,
    pub usage: String,
}

impl Debug for MagicLink {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "MagicLink {{ id: {}(...), user_id: {}, csrf_token: {}(...), cookie: {:?}, exp: {}, \
            used: {}, usage: {} }}",
            &self.id[..5],
            self.user_id,
            &self.csrf_token[..5],
            self.cookie,
            self.exp,
            self.used,
            self.usage
        )
    }
}

// CRUD
impl MagicLink {
    pub async fn find_expired_unused_count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();
        let sql = sql!("SELECT COUNT(*) AS count FROM magic_links WHERE exp <= $1 AND used = $2");
        let now = Timestamp::now().as_second();
        let count: i64 = if is_hiqlite() {
            client
                .query_raw(sql, params!(now, false))
                .await?
                .remove(0)
                .get("count")
        } else {
            DB::pg_query_rows(sql, &[&now, &false], 1)
                .await?
                .remove(0)
                .get("count")
        };
        Ok(count)
    }

    pub async fn find_used_count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();
        let sql = sql!("SELECT COUNT(*) AS count FROM magic_links WHERE used = $1");
        let count: i64 = if is_hiqlite() {
            client
                .query_raw(sql, params!(true))
                .await?
                .remove(0)
                .get("count")
        } else {
            DB::pg_query_rows(sql, &[&true], 1)
                .await?
                .remove(0)
                .get("count")
        };
        Ok(count)
    }

    pub async fn create(
        user_id: String,
        lifetime: Duration,
        usage: MagicLinkUsage,
    ) -> Result<Self, ErrorResponse> {
        let id = get_rand(64);
        let exp = OffsetDateTime::now_utc().add(lifetime).unix_timestamp();
        let link = MagicLink {
            id,
            user_id,
            csrf_token: get_rand(48),
            cookie: None,
            exp,
            used: false,
            usage: usage.to_string(),
        };

        let sql = sql!(
            r"
INSERT INTO magic_links (id, user_id, csrf_token, exp, used, usage)
VALUES ($1, $2, $3, $4, $5, $6)"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        link.id.clone(),
                        link.user_id.clone(),
                        link.csrf_token.clone(),
                        link.exp,
                        false,
                        link.usage.clone()
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &link.id,
                    &link.user_id,
                    &link.csrf_token,
                    &link.exp,
                    &false,
                    &link.usage,
                ],
            )
            .await?;
        }

        Ok(link)
    }

    pub async fn delete_all_pwd_reset_for_user(user_id: String) -> Result<(), ErrorResponse> {
        let sql =
            sql!("DELETE FROM magic_links WHERE user_id = $1 AND usage LIKE 'password_reset%'");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(user_id)).await?;
        } else {
            DB::pg_execute(sql, &[&user_id]).await?;
        }

        Ok(())
    }

    pub async fn find(id: &str) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(MagicLink, "SELECT * FROM magic_links WHERE id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        Ok(res)
    }

    pub async fn find_by_user(user_id: String) -> Result<MagicLink, ErrorResponse> {
        let sql = sql_map!(MagicLink, "SELECT * FROM magic_links WHERE user_id = $1");
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(user_id)).await?
        } else {
            DB::pg_query_one(sql, &[&user_id]).await?
        };

        Ok(res)
    }

    /// The newest password reset link of a user. A reset link leaves the backend only via mail,
    /// so the id of a valid one exists nowhere else.
    ///
    /// Note: This is currently only used in integration tests.
    #[cfg(debug_assertions)]
    pub async fn find_pwd_reset_for_user(user_id: &str) -> Result<MagicLink, ErrorResponse> {
        let sql = sql_map!(
            MagicLink,
            r"
SELECT * FROM magic_links
WHERE user_id = $1 AND usage LIKE 'password_reset%'
ORDER BY exp DESC
LIMIT 1"
        );
        let res = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(user_id)).await?
        } else {
            DB::pg_query_one(sql, &[&user_id]).await?
        };

        Ok(res)
    }

    pub async fn invalidate_all_email_change(user_id: &str) -> Result<(), ErrorResponse> {
        let sql =
            sql!("DELETE FROM magic_links WHERE user_id = $1 AND usage LIKE 'email_change$%'");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(user_id)).await?;
        } else {
            DB::pg_execute(sql, &[&user_id]).await?;
        }

        Ok(())
    }

    pub async fn save(&self) -> Result<(), ErrorResponse> {
        // `used` is intentionally not updated here. It is only ever set by `claim`, which
        // guards the update with `WHERE used = false` to stay atomic against concurrent claims.
        // Writing a stale `used` value from this struct could resurrect an already claimed link.
        let sql = sql!("UPDATE magic_links SET cookie = $1, exp = $2 WHERE id = $3");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(&self.cookie, self.exp, &self.id))
                .await?;
        } else {
            DB::pg_execute(sql, &[&self.cookie, &self.exp, &self.id]).await?;
        }

        Ok(())
    }
}

impl MagicLink {
    /// Atomically claims the magic link by marking it as used and expired.
    pub async fn claim(&self) -> Result<(), ErrorResponse> {
        // The `used` guard makes the check-and-set a single statement, so two concurrent
        // requests cannot both claim the same link. Parameters must appear in numerical order
        // in the SQL: hiqlite binds `$N` parameters by position, and SQLite assigns positions
        // by order of appearance, not by the number in the name.
        let sql = sql!("UPDATE magic_links SET used = $1, exp = $2 WHERE id = $3 AND used = $4");
        // pre-date the exp as additional defense in-depth
        let exp = Timestamp::now().as_second() - 2;
        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(true, exp, &self.id, false))
                .await?
        } else {
            DB::pg_execute(sql, &[&true, &exp, &self.id, &false]).await?
        };

        if rows_affected == 0 {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The requested link has been used already",
            ));
        }

        Ok(())
    }

    pub fn validate(
        &self,
        user_id: &str,
        req: &HttpRequest,
        with_csrf: bool,
    ) -> Result<(), ErrorResponse> {
        // binding cookie
        if let Some(cookie_slf) = &self.cookie {
            let err = ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "The requested password reset link is already tied to another session",
            );

            let cookie_binding = RauthyConfig::get()
                .vars
                .access
                .password_reset_cookie_binding;
            if let Some(cookie) = ApiCookie::from_req(req, PWD_RESET_COOKIE) {
                // the extracted cookie from the request starts with 'rauthy-pwd-reset='
                let binding_matches = cookie.len() >= cookie_slf.len()
                    && constant_time_eq::constant_time_eq(
                        &cookie.as_bytes()[cookie.len() - cookie_slf.len()..],
                        cookie_slf.as_bytes(),
                    );
                if !binding_matches {
                    if cookie_binding {
                        return Err(err);
                    }
                    let ip = real_ip_from_req(req)?;
                    warn!(
                        ?ip,
                        "PASSWORD_RESET_COOKIE_BINDING disabled -> ignoring invalid binding \
                            cookie",
                    );
                }
            } else if cookie_binding {
                return Err(err);
            } else {
                let ip = real_ip_from_req(req)?;
                warn!(
                    ?ip,
                    "PASSWORD_RESET_COOKIE_BINDING disabled -> ignoring invalid binding cookie",
                );
            }
        }

        // csrf token
        if with_csrf {
            match req.headers().get(PWD_CSRF_HEADER) {
                None => {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::Unauthorized,
                        "CSRF Token is missing",
                    ));
                }
                Some(token) => {
                    if !constant_time_eq::constant_time_eq(
                        self.csrf_token.as_bytes(),
                        token.to_str().unwrap_or("").as_bytes(),
                    ) {
                        return Err(ErrorResponse::new(
                            ErrorResponseType::Unauthorized,
                            "Invalid CSRF Token",
                        ));
                    }
                }
            }
        }

        if self.user_id != user_id {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid User ID",
            ));
        }

        if self.exp < OffsetDateTime::now_utc().unix_timestamp() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "This link has expired already",
            ));
        }

        if self.used {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The requested link has been used already",
            ));
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdxMagicLinkPasswordUser {
    pub user_id: String,
    pub id: String,
}

impl IdxMagicLinkPasswordUser {
    #[must_use]
    pub fn from_magic_link(ml: &MagicLink) -> Self {
        Self {
            user_id: ml.user_id.clone(),
            id: ml.id.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::entity::magic_links::MagicLinkUsage;

    #[test]
    fn test_magic_link_usage_conversions() {
        let ml = MagicLinkUsage::NewUser(None);
        let s = ml.to_string();
        let ml_from = MagicLinkUsage::try_from(&s).unwrap();
        assert_eq!(ml, ml_from);

        let ml = MagicLinkUsage::NewUser(Some("custom.uri.com".to_string()));
        let s = ml.to_string();
        let ml_from = MagicLinkUsage::try_from(&s).unwrap();
        assert_eq!(ml, ml_from);

        let ml = MagicLinkUsage::PasswordReset(None);
        let s = ml.to_string();
        let ml_from = MagicLinkUsage::try_from(&s).unwrap();
        assert_eq!(ml, ml_from);

        let ml = MagicLinkUsage::PasswordReset(Some("custom.uri.com".to_string()));
        let s = ml.to_string();
        let ml_from = MagicLinkUsage::try_from(&s).unwrap();
        assert_eq!(ml, ml_from);

        let ml = MagicLinkUsage::EmailChange("admin@localhost".to_string());
        let s = ml.to_string();
        let ml_from = MagicLinkUsage::try_from(&s).unwrap();
        assert_eq!(ml, ml_from);
    }
}
