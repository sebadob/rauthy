use crate::database::{Cache, DB};
use crate::email::email_change_confirm::send_email_confirm_change;
use crate::email::email_change_info::send_email_change_info_new;
use crate::email::password_reset::send_pwd_reset;
use crate::entity::continuation_token::ContinuationToken;
use crate::entity::groups::Group;
use crate::entity::magic_links::{MagicLink, MagicLinkUsage};
use crate::entity::one_time_password::OneTimePassword;
use crate::entity::pam::users::PamUser;
use crate::entity::password::{PasswordPolicy, RecentPasswordsEntity};
use crate::entity::pictures::UserPicture;
use crate::entity::pwd_exp_mails::PasswordExpMail;
use crate::entity::refresh_tokens::{PgDeletedJtis, RefreshToken};
use crate::entity::refresh_tokens_devices::RefreshTokenDevice;
use crate::entity::roles::Role;
use crate::entity::sessions::Session;
use crate::entity::theme::ThemeCssFull;
use crate::entity::tos::ToS;
use crate::entity::tos_user_accept::ToSUserAccept;
use crate::entity::users_values::UserValues;
use crate::entity::webauthn::auth_req::WebauthnServiceReq;
use crate::entity::webauthn::passkey::PasskeyEntity;
use crate::events::event::Event;
use crate::html::templates::{HtmlTemplate, UserEmailChangeConfirmHtml};
use crate::rauthy_config::RauthyConfig;
use crate::{MfaMethod, MfaMethods};
use actix_web::HttpRequest;
use argon2::PasswordHash;
use core::str::Split;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_api_types::PatchOp;
use rauthy_api_types::generic::SearchParamsIdx;
use rauthy_api_types::users::{
    ActiveOtp, NewUserRegistrationRequest, NewUserRequest, OtpKind, UpdateUserRequest,
    UpdateUserSelfRequest, UserAccountTypeResponse, UserResponse, UserResponseSimple,
    UserValuesRequest, UserValuesResponse,
};
use rauthy_common::constants::{
    CACHE_TTL_USER, IDX_USER_COUNT, IDX_USERS, RAUTHY_ADMIN_GROUP_PREFIX, RAUTHY_ADMIN_ROLE,
};
use rauthy_common::is_hiqlite;
use rauthy_common::language::Language;
use rauthy_common::password_hasher::{compare_passwords, hash_password};
use rauthy_common::time_zones::find_time_zone;
use rauthy_common::utils::{csv_remove, csv_rename, new_store_id, real_ip_from_req};
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::PASSWORD_INVALID;
use serde::{Deserialize, Serialize};
use std::cmp::max;
use std::collections::BTreeSet;
use std::default::Default;
use std::fmt::{Debug, Formatter};
use std::mem;
use std::ops::Add;
use std::sync::atomic::Ordering;
use std::time::Duration;
use time::OffsetDateTime;
use tracing::{debug, error, trace};

/// A statement of the Postgres transaction of [`User::delete`], each binding the user id as `$1`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PgDeleteStep {
    /// A table that references the user. The refresh token deletes return the
    /// `access_token_jti` of their rows.
    Rows(&'static str),
    /// The user row, returning its `picture_id`
    User,
    /// Revokes the access tokens of the deleted refresh tokens
    RevokeAccessTokens,
    /// Revokes every access token issued to the user
    RevokeUserAccessTokens,
}

/// The statements of the Postgres transaction of [`User::delete`], in order. The user row
/// cascades into the consents and refresh tokens of the user, in the order of the foreign key
/// triggers. A consent revoke (`UserConsent::revoke`) and `Client::delete` take these tables in
/// another order: consents, device refresh tokens, legacy refresh tokens, the other refresh
/// tokens, then `issued_tokens`. Run at the same time, each could wait for a row the other one
/// holds, and Postgres would abort one of them as a deadlock. So they are deleted in that order
/// first, then the user row, and `issued_tokens` last.
///
/// The access tokens of the deleted refresh tokens are revoked in the same transaction. A
/// discard of one of these refresh tokens that runs at the same time and finds its row deleted
/// leaves the access token to this transaction.
///
/// A refresh rotation can still commit its replacement refresh token, device refresh token
/// included, after the token deletes and before the user row is deleted: its foreign key check
/// only takes a `KEY SHARE` lock on the user row. The cascade of the user row then removes it
/// without returning its access token. Its access token was committed before it, so the last
/// statement revokes every access token of the user by `user_id`. A refresh that comes later
/// fails its foreign key check, so its access token is never handed out. The user row is not
/// locked first instead: a device refresh token insert holds a `KEY SHARE` lock on its device
/// while it waits for the user row, and the cascade of the user row into that device would then
/// deadlock with it.
pub(crate) const PG_DELETE_STEPS: [PgDeleteStep; 7] = [
    PgDeleteStep::Rows("DELETE FROM user_consents WHERE user_id = $1"),
    PgDeleteStep::Rows(
        "DELETE FROM refresh_tokens_devices WHERE user_id = $1 RETURNING access_token_jti",
    ),
    PgDeleteStep::Rows(
        "DELETE FROM refresh_tokens WHERE user_id = $1 AND client_id IS NULL \
        RETURNING access_token_jti",
    ),
    PgDeleteStep::Rows("DELETE FROM refresh_tokens WHERE user_id = $1 RETURNING access_token_jti"),
    PgDeleteStep::User,
    PgDeleteStep::RevokeAccessTokens,
    PgDeleteStep::RevokeUserAccessTokens,
];

/// Whether the hiqlite delete of a user removed the user, when its transaction failed (`res` is
/// `Err`) or deleted no user row (`Ok(0)`). Either can come from a transaction that committed
/// while its result was lost, or from a re-run of a committed one. `found` tells whether the read
/// before the delete saw the user, and `gone` is the answer of a read on the leader after it: a
/// user that was there before and is gone after was deleted by this call. A user that was gone
/// before was not, so its original error, or `Ok(false)` for no user row, stands.
fn hql_delete_recovered(
    res: Result<usize, ErrorResponse>,
    found: bool,
    gone: bool,
) -> Result<bool, ErrorResponse> {
    if found && gone {
        return Ok(true);
    }
    res.map(|rows| rows > 0)
}

/// The state of the Postgres transaction of [`User::delete`]
#[derive(Debug, Default)]
pub(crate) struct PgDelete {
    jtis: PgDeletedJtis,
    /// `Some` with the `picture_id` of the user row once [`PgDeleteStep::User`] deleted it
    pub(crate) deleted: Option<Option<String>>,
}

impl PgDelete {
    pub(crate) async fn step(
        &mut self,
        txn: &deadpool_postgres::Transaction<'_>,
        step: PgDeleteStep,
        user_id: &str,
    ) -> Result<(), ErrorResponse> {
        match step {
            PgDeleteStep::Rows(sql) => self.jtis.delete(txn, sql, &[&user_id]).await?,
            PgDeleteStep::User => {
                self.deleted = txn
                    .query_opt(
                        "DELETE FROM users WHERE id = $1 RETURNING picture_id",
                        &[&user_id],
                    )
                    .await?
                    .map(|row| row.get::<_, Option<String>>(0));
            }
            PgDeleteStep::RevokeAccessTokens => self.jtis.revoke(txn).await?,
            PgDeleteStep::RevokeUserAccessTokens => {
                txn.execute(
                    "UPDATE issued_tokens SET revoked = true WHERE user_id = $1",
                    &[&user_id],
                )
                .await?;
            }
        }
        Ok(())
    }
}

/// Updates all membership rows in one statement inside a group or role transaction.
pub(crate) const SQL_UPDATE_MEMBERSHIPS_HQL: &str = r"
UPDATE users AS u
SET roles = v.roles,
    groups = v.groups
FROM (
    SELECT value->>'id' AS id,
           value->>'roles' AS roles,
           value->>'groups' AS groups
    FROM json_each($1)
) AS v
WHERE u.id = v.id";

/// Postgres equivalent of [`SQL_UPDATE_MEMBERSHIPS_HQL`]. The text cast keeps the parameter
/// compatible with a Rust `String` before Postgres parses it as JSONB.
pub(crate) const SQL_UPDATE_MEMBERSHIPS_PG: &str = r"
UPDATE users AS u
SET roles = v.roles,
    groups = v.groups
FROM jsonb_to_recordset($1::text::jsonb) AS v(id text, roles text, groups text)
WHERE u.id = v.id";

static SQL_SAVE: &str = r"
UPDATE USERS SET
email = $1, given_name = $2, family_name = $3, password = $4, roles = $5, groups = $6, enabled = $7,
email_verified = $8, password_expires = $9, last_login = $10, last_failed_login = $11,
failed_login_attempts = $12, language = $13, webauthn_user_id = $14, user_expires = $15,
auth_provider_id = $16, federation_uid = $17
WHERE id = $18";

/// Returns `true` for normal Rauthy admins and for group admins.
pub(crate) fn is_any_admin_role(role: &str) -> bool {
    role == RAUTHY_ADMIN_ROLE || role.starts_with(RAUTHY_ADMIN_GROUP_PREFIX)
}

/// Drops the sessions and refresh tokens of the disabled user `id`.
async fn drop_tokens_of_disabled(id: &str) -> Result<(), ErrorResponse> {
    Session::invalidate_for_user(id).await?;
    RefreshToken::invalidate_for_user(id).await?;
    // TODO trigger backchannel logout and SCIM updates as well?
    //  -> compare with old value beforehand somehow, probably in calling fn before updates
    Ok(())
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub enum AccountType {
    // New -> neither password nor a passkey has been set yet
    New,
    Password,
    Passkey,
    Federated,
    /// Federated + Local Password
    FederatedPassword,
    /// Federated + Local Passkey
    FederatedPasskey,
}

impl From<AccountType> for UserAccountTypeResponse {
    fn from(value: AccountType) -> Self {
        match value {
            AccountType::New => Self::New,
            AccountType::Password => Self::Password,
            AccountType::Passkey => Self::Passkey,
            AccountType::Federated => Self::Federated,
            AccountType::FederatedPasskey => Self::FederatedPasskey,
            AccountType::FederatedPassword => Self::FederatedPassword,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[must_use]
pub(crate) enum SaveOutcome {
    Saved,
    EmailAlreadyInUse,
}

#[derive(Clone, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct User {
    pub id: String,
    pub email: String,
    pub given_name: String,
    pub family_name: Option<String>,
    pub password: Option<String>,
    pub roles: String,
    pub groups: Option<String>,
    pub enabled: bool,
    pub email_verified: bool,
    pub password_expires: Option<i64>,
    pub created_at: i64,
    pub last_login: Option<i64>,
    pub last_failed_login: Option<i64>,
    pub failed_login_attempts: Option<i64>,
    #[column(from_string)]
    pub language: Language,
    pub webauthn_user_id: Option<String>,
    pub user_expires: Option<i64>,
    pub auth_provider_id: Option<String>,
    pub federation_uid: Option<String>,
    /// Updated only by [`Self::set_picture_id`]: [`Self::save`] does not write it.
    pub picture_id: Option<String>,
}

/// Controls whether membership mutations return before and after snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipChangeTracking {
    Disabled,
    Enabled,
}

impl MembershipChangeTracking {
    #[must_use]
    pub(crate) fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// The membership fields needed to compare a user before and after a mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMembership {
    pub id: String,
    pub roles: Vec<String>,
    pub groups: Vec<String>,
    pub is_admin: bool,
}

impl From<&User> for UserMembership {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.clone(),
            roles: user.get_roles(),
            groups: user.get_groups(),
            is_admin: user.is_admin(),
        }
    }
}

/// Owned membership data from both sides of a user mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMembershipChange {
    pub previous: UserMembership,
    pub current: UserMembership,
}

/// Only the membership columns needed by the batch update, never the complete user row.
#[derive(Serialize)]
pub(crate) struct UserMembershipUpdate {
    id: String,
    roles: String,
    groups: Option<String>,
}

impl From<User> for UserMembershipUpdate {
    fn from(user: User) -> Self {
        Self {
            id: user.id,
            roles: user.roles,
            groups: user.groups,
        }
    }
}

pub(crate) fn membership_updates_json(
    updates: &[UserMembershipUpdate],
) -> Result<Option<String>, ErrorResponse> {
    if updates.is_empty() {
        Ok(None)
    } else {
        Ok(Some(serde_json::to_string(updates)?))
    }
}

impl Debug for User {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "User {{ id: {}, email: {}, given_name: {}, family_name: {:?}, password: <hidden>, \
        roles: {}, groups: {:?}, enabled: {}, email_verified: {}, password_expires: {:?}, \
        created_at: {}, last_login: {:?}, last_failed_login: {:?}, failed_login_attempts: {:?}, \
        language: {}, webauthn_user_id: {:?}, user_expires: {:?}, auth_provider_id: {:?}, \
        federation_uid: {:?}, picture_id: {:?} }}",
            self.id,
            self.email,
            self.given_name,
            self.family_name,
            self.roles,
            self.groups,
            self.enabled,
            self.email_verified,
            self.password_expires,
            self.created_at,
            self.last_login,
            self.last_failed_login,
            self.failed_login_attempts,
            self.language,
            self.webauthn_user_id,
            self.user_expires,
            self.auth_provider_id,
            self.federation_uid,
            self.picture_id,
        )
    }
}

// CRUD
// Keyset cursors over a composite key: `created_at` alone (seconds) is not unique, so a
// plain comparison on it skips users at batch boundaries (same reasoning as `find_paginated`).
const SQL_FIND_BATCH: &str = r"
SELECT * FROM users
WHERE (created_at, email) > ($1, $2)
ORDER BY created_at ASC, email ASC
LIMIT $3";

const SQL_FIND_FOR_SCIM_SYNC: &str = r"
SELECT u.id AS user_id, email, email_verified, given_name, family_name, roles, groups, enabled,
    created_at, language, picture_id, birthdate, phone, street, zip, city, country,
    preferred_username, tz
FROM users u
LEFT JOIN users_values uv ON u.id = uv.id
WHERE (u.created_at, u.id) > ($1, $2)
ORDER BY u.created_at ASC, u.id ASC
LIMIT $3";

impl User {
    pub async fn invalidate_cache(user_id: &str, email: &str) -> Result<(), ErrorResponse> {
        DB::cache_delete_delayed([
            (Cache::User, Some(format!("{IDX_USERS}_{user_id}"))),
            (Cache::User, Some(format!("{IDX_USERS}_{email}"))),
        ])
        .await
    }

    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();

        if let Some(count) = client.counter_get(Cache::App, IDX_USER_COUNT).await? {
            return Ok(count);
        }

        let sql = sql!("SELECT COUNT (*) AS count FROM users");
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
            .counter_set(Cache::App, IDX_USER_COUNT, count)
            .await?;

        Ok(count)
    }

    // `counter_add` starts from the delta on a missing key, so `count` initializes the counter
    // from the database first. Counter errors only log, the reconcile scheduler bounds drift.
    async fn count_inc() {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the user count");
        }
        if let Err(err) = DB::hql().counter_add(Cache::App, IDX_USER_COUNT, 1).await {
            error!(?err, "Error incrementing the user count");
        }
    }

    pub async fn count_dec() {
        if let Err(err) = Self::count().await {
            error!(?err, "Error initializing the user count");
        }
        if let Err(err) = DB::hql().counter_add(Cache::App, IDX_USER_COUNT, -1).await {
            error!(?err, "Error decrementing the user count");
        }
    }

    pub async fn create(
        new_user: User,
        post_reset_redirect_uri: Option<String>,
        user_tz: Option<&str>,
    ) -> Result<Self, ErrorResponse> {
        let slf = Self::insert(new_user).await?;

        // The Magic Link is the only mechanism that grants control over an E-Mail address, so it is
        // only created for an account which has no password yet and is not initialized.
        if slf.password.is_some() {
            return Ok(slf);
        }

        let magic_link = MagicLink::create(
            slf.id.clone(),
            RauthyConfig::get().vars.lifetimes.magic_link_pwd_first,
            MagicLinkUsage::NewUser(post_reset_redirect_uri),
        )
        .await?;
        send_pwd_reset(&magic_link, &slf, user_tz).await;

        Ok(slf)
    }

    pub async fn create_federated(new_user: User) -> Result<Self, ErrorResponse> {
        Self::insert(new_user).await
    }

    pub async fn create_from_new(mut new_user_req: NewUserRequest) -> Result<User, ErrorResponse> {
        // The UserValuesValidator is intentionally not used on this path (see post_users), but a
        // broken tz would otherwise be stored as-is, so validate the format here.
        if let Some(tz) = &new_user_req.tz
            && find_time_zone(tz).is_none()
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'tz' cannot be parsed",
            ));
        }

        // pre-uniqueness check for better UX and error handling; the DB unique index on
        // `users_values.preferred_username` is the authoritative guard (see UserValues::insert).
        if let Some(preferred_username) = &new_user_req.preferred_username {
            UserValues::validate_preferred_username_free(preferred_username.clone()).await?;
        }

        // neither value is read by `from_new_user_req()`, so both can be moved out directly
        let tz = mem::take(&mut new_user_req.tz);
        let preferred_username = mem::take(&mut new_user_req.preferred_username);
        let new_user = User::from_new_user_req(new_user_req).await?;
        let user = User::create(new_user, None, tz.as_deref()).await?;

        // UTC is the implicit default and is not persisted into the user values.
        let store_tz = if tz.as_deref() != Some("UTC") && tz.as_deref() != Some("Etc/UTC") {
            tz
        } else {
            None
        };
        if store_tz.is_some() || preferred_username.is_some() {
            UserValues::insert(
                user.id.clone(),
                UserValuesRequest {
                    tz: store_tz,
                    ..Default::default()
                },
                preferred_username,
            )
            .await?;
        }

        Ok(user)
    }

    /// Inserts a user from the open registration endpoint into the database.
    ///
    /// `init_pwd` is the decision of the `[user_registration]` config, made in the handler, never
    /// the request. With it set, the account is created directly from that password:
    /// `email_verified` is minted and no Magic Link is created, which means no delivery to that
    /// address ever proves control over it. Without it, the Magic Link is the only mechanism that
    /// activates the account.
    pub async fn create_from_reg(
        req_data: NewUserRegistrationRequest,
        language: Language,
        init_pwd: Option<String>,
    ) -> Result<User, ErrorResponse> {
        // pre-uniqueness checks for better UX and error handling
        User::validate_email_free(req_data.email.clone()).await?;
        if let Some(preferred_username) = &req_data.preferred_username {
            UserValues::validate_preferred_username_free(preferred_username.clone()).await?;
        }

        let mut new_user = Self {
            email: req_data.email.to_lowercase(),
            given_name: req_data.given_name.unwrap_or_default(),
            family_name: req_data.family_name,
            language,
            ..Default::default()
        };

        // Will be the case if `danger_reg_acc_init_immediate = true` -> immediate acc init
        if let Some(pwd) = init_pwd {
            let rules = PasswordPolicy::find().await?;
            Self::validate_password_policy(&pwd, &rules)?;

            let hash = hash_password(pwd).await?;
            let password_expires = rules.valid_days.map(|d| {
                OffsetDateTime::now_utc()
                    .add(::time::Duration::days(i64::from(d)))
                    .unix_timestamp()
            });

            new_user.email_verified = true;
            new_user.password = Some(hash);
            new_user.password_expires = password_expires;
        }

        let user = User::create(
            new_user,
            req_data.redirect_uri,
            req_data
                .user_values
                .as_ref()
                .and_then(|uv| uv.tz.as_deref()),
        )
        .await?;

        if let Some(pwd) = &user.password {
            RecentPasswordsEntity::create(&user.id, pwd.clone()).await?;
        }

        if let Some(uv) = req_data.user_values {
            UserValues::insert(user.id.clone(), uv, req_data.preferred_username).await?;
        }

        Ok(user)
    }

    pub async fn delete(&self) -> Result<(), ErrorResponse> {
        // We are cleaning up PAM data manually instead of using FKs because
        // of a chicken-and-egg problem in some cases.
        if let Ok(user) = PamUser::find_by_user_id(self.id.clone()).await {
            user.delete().await?;
        }

        Session::delete_for_user(&self.id).await?;

        // The stored `picture_id`, not the one of `self`, which may be an older copy. Postgres
        // takes it from the deleted row (RETURNING), hiqlite from a read just before the delete.
        let deleted: Option<Option<String>> = if is_hiqlite() {
            // A picture changed after this read is left behind as an orphan.
            // No `Row` may live past this statement: it is not `Send`.
            let (found, picture_id): (bool, Option<String>) = match DB::hql()
                .query_raw(
                    sql!("SELECT picture_id FROM users WHERE id = $1"),
                    params!(&self.id),
                )
                .await?
                .pop()
            {
                Some(mut row) => (true, row.get("picture_id")),
                None => (false, None),
            };
            // Revokes the access tokens of the user and of its refresh tokens before the cascade
            // of the user row deletes those.
            let res = DB::hql()
                .txn([
                    (
                        sql!(
                            r"
UPDATE issued_tokens SET revoked = true
WHERE user_id = $1
   OR jti IN (
       SELECT access_token_jti FROM refresh_tokens WHERE user_id = $1
       UNION
       SELECT access_token_jti FROM refresh_tokens_devices WHERE user_id = $1
   )"
                        ),
                        params!(&self.id),
                    ),
                    (sql!("DELETE FROM users WHERE id = $1"), params!(&self.id)),
                ])
                .await
                .map_err(ErrorResponse::from)
                .and_then(|res| {
                    res.into_iter()
                        .try_fold(0, |_, rows| rows.map_err(ErrorResponse::from))
                });
            let user_deleted = match res {
                Ok(rows) if rows > 0 => true,
                // A user gone before this call was not deleted by it: another delete got there
                // first. Only for a user that was there, a read on the leader tells whether the
                // failed or empty delete removed it.
                res => {
                    let gone = found
                        && match DB::hql()
                            .query_consistent(
                                sql!("SELECT 1 FROM users WHERE id = $1"),
                                params!(&self.id),
                                hiqlite::ReadPolicy::LeaseRead,
                            )
                            .await
                        {
                            Ok(rows) => rows.is_empty(),
                            Err(err) => {
                                error!(
                                    user_id = self.id,
                                    ?err,
                                    "Error checking whether a failed delete removed the user"
                                );
                                false
                            }
                        };
                    hql_delete_recovered(res, found, gone)?
                }
            };
            user_deleted.then_some(picture_id)
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl
                .build_transaction()
                .isolation_level(tokio_postgres::IsolationLevel::ReadCommitted)
                .start()
                .await?;
            let mut delete = PgDelete::default();
            for step in PG_DELETE_STEPS {
                delete.step(&txn, step, &self.id).await?;
            }
            if delete.deleted.is_some() {
                txn.commit().await?;
            }
            delete.deleted
        };
        // Another delete of the same user got there first and did the rest. A `User::save` of
        // an older copy may have put the user back into the cache after that delete cleared it,
        // so clear it again.
        let Some(picture_id) = deleted else {
            if let Err(err) = Self::invalidate_cache(&self.id, &self.email).await {
                error!(
                    user_id = self.id,
                    ?err,
                    "Error clearing the cache of a user deleted by another delete"
                );
            }
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "user does not exist",
            ));
        };

        // The user is gone, so the delete succeeded. What follows only cleans up after it, and
        // a failure is logged, so that the caller still runs its own follow-up work.
        if let Err(err) = Self::invalidate_cache(&self.id, &self.email).await {
            error!(
                user_id = self.id,
                ?err,
                "Error clearing the cache of a deleted user"
            );
        }
        Self::count_dec().await;

        // Unit tests with `init_test_hiqlite` do not initialize `RauthyConfig`.
        if RauthyConfig::try_get().is_some() {
            let _ = Event::user_deleted(self.email.clone()).send().await;
        }

        // Only once the user is gone: a failed delete keeps the user with its picture. The
        // picture is not referenced anymore, so a failure here leaves an orphan, not an error.
        if let Some(picture_id) = picture_id {
            match UserPicture::delete_with_data(picture_id.clone()).await {
                Ok(()) => {}
                Err(err) if err.error == ErrorResponseType::NotFound => {
                    debug!(
                        picture_id,
                        user_id = self.id,
                        "The picture of a deleted user was already removed"
                    );
                }
                Err(err) => {
                    error!(
                        picture_id,
                        user_id = self.id,
                        ?err,
                        "Error deleting the picture of a deleted user"
                    );
                }
            }
        }

        Ok(())
    }

    pub async fn exists(id: String) -> Result<(), ErrorResponse> {
        let idx = format!("{IDX_USERS}_{id}");

        let opt: Option<Self> = DB::hql().get(Cache::User, idx).await?;
        if opt.is_some() {
            return Ok(());
        }

        let sql = sql!("SELECT 1 FROM users WHERE id = $1");
        let user_exists = if is_hiqlite() {
            DB::hql().query_raw(sql, params!(id)).await?.is_empty()
        } else {
            DB::pg_query_rows(sql, &[&id], 1).await?.is_empty()
        };

        if !user_exists {
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "user does not exist",
            ));
        }

        Ok(())
    }

    pub async fn find(id: String) -> Result<Self, ErrorResponse> {
        let idx = format!("{IDX_USERS}_{id}");
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::User, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(User, "SELECT * FROM users WHERE id = $1");
        let slf: Self = if is_hiqlite() {
            client.query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        client.put(Cache::User, idx, &slf, CACHE_TTL_USER).await?;
        Ok(slf)
    }

    pub async fn find_by_email(email: String) -> Result<User, ErrorResponse> {
        let email = email.to_lowercase();

        let idx = format!("{IDX_USERS}_{email}");
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::User, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(User, "SELECT * FROM users WHERE email = $1");
        let slf = if is_hiqlite() {
            client.query_map_one(sql, params!(email)).await?
        } else {
            DB::pg_query_one(sql, &[&email]).await?
        };

        client.put(Cache::User, idx, &slf, CACHE_TTL_USER).await?;
        Ok(slf)
    }

    pub async fn find_by_federation(
        auth_provider_id: &str,
        federation_uid: &str,
    ) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(
            User,
            r"
SELECT * FROM users WHERE auth_provider_id = $1 AND federation_uid = $2"
        );

        let slf = if is_hiqlite() {
            DB::hql()
                .query_map_one(sql, params!(auth_provider_id, federation_uid))
                .await?
        } else {
            DB::pg_query_one(sql, &[&auth_provider_id, &federation_uid]).await?
        };

        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(User, "SELECT * FROM users ORDER BY created_at ASC");
        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            // for big instances, fetching the count from the cache upfront is a speed improvement
            // because we only need a single memory allocation for the internal `Vec<_>`
            let count = Self::count().await?;
            DB::pg_query(sql, &[], count as usize).await?
        };

        Ok(res)
    }

    pub async fn find_all_simple() -> Result<Vec<UserResponseSimple>, ErrorResponse> {
        let sql = sql_map!(
            UserResponseSimple,
            r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
ORDER BY created_at ASC"
        );

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            // for big instances, fetching the count from the cache upfront is a speed improvement
            // because we only need a single memory allocation for the internal `Vec<_>`
            let count = Self::count().await?;
            DB::pg_query(sql, &[], count as usize).await?
        };

        Ok(res)
    }

    pub async fn find_batch(
        after_email: &str,
        from_created_at: i64,
        batch_size: u16,
    ) -> Result<Vec<Self>, ErrorResponse> {
        let batch_size = i64::from(batch_size);
        let res = if is_hiqlite() {
            DB::hql()
                .query_map(
                    SQL_FIND_BATCH,
                    params!(from_created_at, after_email, batch_size),
                )
                .await?
        } else {
            DB::pg_query(
                SQL_FIND_BATCH,
                &[&from_created_at, &after_email, &batch_size],
                batch_size as usize,
            )
            .await?
        };

        Ok(res)
    }

    /// This is a very expensive query using `LIKE`, use only when necessary.
    pub async fn find_with_group(group_name: &str) -> Result<Vec<Self>, ErrorResponse> {
        let like = format!("%{group_name}%");
        let sql = sql_map!(User, "SELECT * FROM users WHERE groups LIKE $1");

        let mut res: Vec<Self> = if is_hiqlite() {
            DB::hql().query_map(sql, params!(like)).await?
        } else {
            DB::pg_query(sql, &[&like], 0).await?
        };
        // LIKE matches substrings - keep only real members
        res.retain(|u| u.groups_iter().any(|g| g == group_name));

        Ok(res)
    }

    /// This is a very expensive query using `LIKE`, use only when necessary.
    pub async fn find_with_role(role_name: &str) -> Result<Vec<Self>, ErrorResponse> {
        let like = format!("%{role_name}%");
        let sql = sql_map!(User, "SELECT * FROM users WHERE roles LIKE $1");

        let mut res: Vec<Self> = if is_hiqlite() {
            DB::hql().query_map(sql, params!(like)).await?
        } else {
            DB::pg_query(sql, &[&like], 0).await?
        };
        // LIKE matches substrings - keep only real members
        res.retain(|u| u.roles_iter().any(|r| r == role_name));

        Ok(res)
    }

    pub async fn find_expired() -> Result<Vec<Self>, ErrorResponse> {
        let now = Timestamp::now()
            .add(jiff::SignedDuration::from_secs(10))
            .as_second();
        let sql = sql_map!(User, "SELECT * FROM users WHERE user_expires < $1");

        let res = if is_hiqlite() {
            DB::hql().query_map(sql, params!(now)).await?
        } else {
            let count = Self::count().await? as usize;
            DB::pg_query(sql, &[&now], count).await?
        };

        Ok(res)
    }

    pub async fn find_for_fed_cm_validated(user_id: String) -> Result<Self, ErrorResponse> {
        // We will stick to the WWW-Authenticate header for now and use duplicated code from
        // some OAuth2 api for now until the spec has settled on an error behavior.
        debug!("Looking up FedCM user_id {user_id}");
        let slf = Self::find(user_id).await.map_err(|_| {
            debug!("FedCM user not found");
            ErrorResponse::new(
                ErrorResponseType::WWWAuthenticate("user-not-found".to_string()),
                "The user has not been found",
            )
        })?;

        // reject the request if user has been disabled, even when the token is still valid
        if !slf.enabled || slf.check_expired().is_err() {
            debug!("FedCM user is disabled");
            return Err(ErrorResponse::new(
                ErrorResponseType::WWWAuthenticate("user-disabled".to_string()),
                "The user has been disabled",
            ));
        }

        Ok(slf)
    }

    #[tracing::instrument]
    pub async fn find_paginated(
        continuation_token: Option<ContinuationToken>,
        page_size: i64,
        offset: i64,
        backwards: bool,
    ) -> Result<(Vec<UserResponseSimple>, Option<ContinuationToken>), ErrorResponse> {
        let size_hint = page_size as usize;

        let res = if let Some(token) = continuation_token {
            // Keyset pagination over the composite key (created_at, id): `created_at` alone is
            // not unique, so without the `id` tie-breaker, rows with an equal `created_at`
            // would be duplicated or skipped across pages.
            if backwards {
                let sql = sql_map!(
                    UserResponseSimple,
                    r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
WHERE (created_at, id) < ($1, $2)
ORDER BY created_at DESC, id DESC
LIMIT $3
OFFSET $4"
                );

                let mut res: Vec<UserResponseSimple> = if is_hiqlite() {
                    DB::hql()
                        .query_map(sql, params!(token.ts, token.id, page_size, offset))
                        .await?
                } else {
                    DB::pg_query(sql, &[&token.ts, &token.id, &page_size, &offset], size_hint)
                        .await?
                };
                res.reverse();
                res
            } else {
                let sql = sql_map!(
                    UserResponseSimple,
                    r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
WHERE (created_at, id) > ($1, $2)
ORDER BY created_at ASC, id ASC
LIMIT $3
OFFSET $4"
                );

                if is_hiqlite() {
                    DB::hql()
                        .query_map(sql, params!(token.ts, token.id, page_size, offset))
                        .await?
                } else {
                    DB::pg_query(sql, &[&token.ts, &token.id, &page_size, &offset], size_hint)
                        .await?
                }
            }
        } else if backwards {
            // backwards without any continuation token will simply
            // serve the last elements without any other conditions
            let sql = sql_map!(
                UserResponseSimple,
                r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
ORDER BY created_at DESC, id DESC
LIMIT $1
OFFSET $2"
            );

            let mut res = if is_hiqlite() {
                DB::hql().query_map(sql, params!(page_size, offset)).await?
            } else {
                DB::pg_query(sql, &[&page_size, &offset], size_hint).await?
            };
            res.reverse();
            res
        } else {
            let sql = sql_map!(
                UserResponseSimple,
                r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
ORDER BY created_at ASC, id ASC
LIMIT $1
OFFSET $2"
            );

            if is_hiqlite() {
                DB::hql().query_map(sql, params!(page_size, offset)).await?
            } else {
                DB::pg_query(sql, &[&page_size, &offset], size_hint).await?
            }
        };

        let token = res
            .last()
            .map(|entry| ContinuationToken::new(entry.id.clone(), entry.created_at));

        Ok((res, token))
    }

    pub async fn insert(new_user: User) -> Result<Self, ErrorResponse> {
        let lang = new_user.language.as_str();
        let sql = sql!(
            r"
INSERT INTO users
(id, email, given_name, family_name, password, roles, groups, enabled, email_verified,
password_expires, created_at, last_login, language, user_expires, auth_provider_id,
federation_uid, picture_id)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        &new_user.id,
                        &new_user.email,
                        &new_user.given_name,
                        &new_user.family_name,
                        &new_user.password,
                        &new_user.roles,
                        &new_user.groups,
                        new_user.enabled,
                        new_user.email_verified,
                        new_user.password_expires,
                        new_user.created_at,
                        new_user.last_login,
                        lang,
                        new_user.user_expires,
                        &new_user.auth_provider_id,
                        &new_user.federation_uid,
                        &new_user.picture_id
                    ),
                )
                .await
                .map_err(|err| {
                    let err = ErrorResponse::from(err);
                    if err.message.contains("UNIQUE") {
                        ErrorResponse::new(
                            ErrorResponseType::NotAccepted,
                            "UNIQUE constraint on: 'email'",
                        )
                    } else {
                        err
                    }
                })?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &new_user.id,
                    &new_user.email,
                    &new_user.given_name,
                    &new_user.family_name,
                    &new_user.password,
                    &new_user.roles,
                    &new_user.groups,
                    &new_user.enabled,
                    &new_user.email_verified,
                    &new_user.password_expires,
                    &new_user.created_at,
                    &new_user.last_login,
                    &lang,
                    &new_user.user_expires,
                    &new_user.auth_provider_id,
                    &new_user.federation_uid,
                    &new_user.picture_id,
                ],
            )
            .await
            .map_err(|err| {
                if err.message.contains("UNIQUE") {
                    ErrorResponse::new(
                        ErrorResponseType::NotAccepted,
                        "UNIQUE constraint on: 'email'",
                    )
                } else {
                    err
                }
            })?;
        }

        Self::count_inc().await;
        new_user.emit_membership_changes("", None).await;

        Ok(new_user)
    }

    /// Caution: Results will only contain values necessary for SCIM syncs.
    pub async fn find_for_scim_sync(
        last_created_ts: i64,
        last_user_id: &str,
        limit: u16,
    ) -> Result<Vec<(Self, UserValues)>, ErrorResponse> {
        let mut res = Vec::with_capacity(limit as usize);

        if is_hiqlite() {
            let rows = DB::hql()
                .query_raw(
                    SQL_FIND_FOR_SCIM_SYNC,
                    params!(last_created_ts, last_user_id, limit),
                )
                .await?;
            for mut row in rows {
                let user = Self {
                    id: row.get("user_id"),
                    email: row.get("email"),
                    given_name: row.get("given_name"),
                    family_name: row.get("family_name"),
                    password: None,
                    roles: row.get("roles"),
                    groups: row.get("groups"),
                    enabled: row.get("enabled"),
                    email_verified: row.get("email_verified"),
                    password_expires: None,
                    created_at: row.get("created_at"),
                    last_login: None,
                    last_failed_login: None,
                    failed_login_attempts: None,
                    language: Language::from(row.get::<String>("language")),
                    webauthn_user_id: None,
                    user_expires: None,
                    auth_provider_id: None,
                    federation_uid: None,
                    picture_id: row.get("picture_id"),
                };
                let values = UserValues {
                    id: user.id.clone(),
                    birthdate: row.get("birthdate"),
                    phone: row.get("phone"),
                    street: row.get("street"),
                    zip: row.get("zip"),
                    city: row.get("city"),
                    country: row.get("country"),
                    preferred_username: row.get("preferred_username"),
                    tz: row.get("tz"),
                };
                res.push((user, values));
            }
        } else {
            let rows = DB::pg_query_rows(
                SQL_FIND_FOR_SCIM_SYNC,
                &[&last_created_ts, &last_user_id, &i32::from(limit)],
                limit as usize,
            )
            .await?;
            for row in rows {
                let user = Self {
                    id: row.get("user_id"),
                    email: row.get("email"),
                    given_name: row.get("given_name"),
                    family_name: row.get("family_name"),
                    password: None,
                    roles: row.get("roles"),
                    groups: row.get("groups"),
                    enabled: row.get("enabled"),
                    email_verified: row.get("email_verified"),
                    password_expires: None,
                    created_at: row.get("created_at"),
                    last_login: None,
                    last_failed_login: None,
                    failed_login_attempts: None,
                    language: Language::from(row.get::<_, String>("language")),
                    webauthn_user_id: None,
                    user_expires: None,
                    auth_provider_id: None,
                    federation_uid: None,
                    picture_id: row.get("picture_id"),
                };
                let values = UserValues {
                    id: user.id.clone(),
                    birthdate: row.get("birthdate"),
                    phone: row.get("phone"),
                    street: row.get("street"),
                    zip: row.get("zip"),
                    city: row.get("city"),
                    country: row.get("country"),
                    preferred_username: row.get("preferred_username"),
                    tz: row.get("tz"),
                };
                res.push((user, values));
            }
        }

        Ok(res)
    }

    pub async fn provider_unlink(user_id: String) -> Result<Self, ErrorResponse> {
        // we need to find the user first and validate that it has been set up properly
        // to work without a provider
        let mut slf = Self::find(user_id).await?;
        if slf.password.is_none() && !slf.has_webauthn_enabled() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "You must have at least a password or passkey set up before you can \
                remove a provider link",
            ));
        }

        slf.auth_provider_id = None;
        slf.federation_uid = None;
        slf.save(None).await?;

        Ok(slf)
    }

    /// Appends multiple necessary transaction queries to update a user to the given `Vec<_>`.
    ///
    /// CAUTION:
    /// You MUST clear the updated users from the cache after a successful txn commit!
    /// Either clear the whole `Cache::User` cache or use `User::invalidate_cache()`.
    ///
    /// CAUTION:
    /// DO NOT use this function to update a user's `email` or `enabled` state, as this would
    /// need additional cache cleanup and E-Mail handling!
    pub fn save_txn_append(self, txn: &mut Vec<(&str, Params)>) {
        txn.push((
            SQL_SAVE,
            params!(
                self.email,
                self.given_name,
                self.family_name,
                self.password,
                self.roles,
                self.groups,
                self.enabled,
                self.email_verified,
                self.password_expires,
                self.last_login,
                self.last_failed_login,
                self.failed_login_attempts,
                self.language.as_str().to_string(),
                self.webauthn_user_id,
                self.user_expires,
                self.auth_provider_id,
                self.federation_uid,
                self.id
            ),
        ));
    }

    /// CAUTION:
    /// You MUST clear the updated users from the cache after a successful txn commit!
    /// Either clear the whole `Cache::User` cache or use `User::invalidate_cache()`.
    ///
    /// CAUTION:
    /// DO NOT use this function to update a user's `email` or `enabled` state!
    pub async fn save_txn(
        &self,
        txn: &deadpool_postgres::Transaction<'_>,
    ) -> Result<(), ErrorResponse> {
        let lang = self.language.as_str();

        DB::pg_txn_append(
            txn,
            SQL_SAVE,
            &[
                &self.email,
                &self.given_name,
                &self.family_name,
                &self.password,
                &self.roles,
                &self.groups,
                &self.enabled,
                &self.email_verified,
                &self.password_expires,
                &self.last_login,
                &self.last_failed_login,
                &self.failed_login_attempts,
                &lang,
                &self.webauthn_user_id,
                &self.user_expires,
                &self.auth_provider_id,
                &self.federation_uid,
                &self.id,
            ],
        )
        .await?;

        Ok(())
    }

    /// Writes every column of this copy but `id`, `created_at` and `picture_id`, which only
    /// [`Self::set_picture_id`] updates, then drops the cached user, also under `old_email`.
    pub async fn save(&self, old_email: Option<String>) -> Result<(), ErrorResponse> {
        match self.save_checked(old_email).await? {
            SaveOutcome::Saved => Ok(()),
            SaveOutcome::EmailAlreadyInUse => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "E-Mail is already in use",
            )),
        }
    }

    pub(crate) async fn save_checked(
        &self,
        old_email: Option<String>,
    ) -> Result<SaveOutcome, ErrorResponse> {
        if old_email.is_some() {
            match Self::find_by_email(self.email.clone()).await {
                Ok(existing) if existing.id != self.id => {
                    return Ok(SaveOutcome::EmailAlreadyInUse);
                }
                Ok(_) => {}
                Err(err) if err.error == ErrorResponseType::NotFound => {}
                Err(err) => return Err(err),
            }
        }

        let lang = self.language.as_str();
        let client = DB::hql();

        if is_hiqlite() {
            client
                .execute(
                    SQL_SAVE,
                    params!(
                        &self.email,
                        &self.given_name,
                        &self.family_name,
                        &self.password,
                        &self.roles,
                        &self.groups,
                        self.enabled,
                        self.email_verified,
                        self.password_expires,
                        self.last_login,
                        self.last_failed_login,
                        self.failed_login_attempts,
                        lang,
                        &self.webauthn_user_id,
                        self.user_expires,
                        &self.auth_provider_id,
                        &self.federation_uid,
                        &self.id
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                SQL_SAVE,
                &[
                    &self.email,
                    &self.given_name,
                    &self.family_name,
                    &self.password,
                    &self.roles,
                    &self.groups,
                    &self.enabled,
                    &self.email_verified,
                    &self.password_expires,
                    &self.last_login,
                    &self.last_failed_login,
                    &self.failed_login_attempts,
                    &lang,
                    &self.webauthn_user_id,
                    &self.user_expires,
                    &self.auth_provider_id,
                    &self.federation_uid,
                    &self.id,
                ],
            )
            .await?;
        }

        if !self.enabled {
            drop_tokens_of_disabled(&self.id).await?;
        }

        // `self` may be a copy read before a concurrent change of a column this save does not
        // write, like `picture_id`: drop the cached user instead of caching this copy
        self.invalidate_cache_also(old_email.as_deref()).await?;

        Ok(SaveOutcome::Saved)
    }

    /// Writes only the columns a user may change without an admin: the names, the language, and
    /// the password with its expiry, from this copy. A concurrent admin change of `enabled`,
    /// roles, groups, or of anything else this does not write, survives this save.
    pub async fn save_self_service(&self) -> Result<(), ErrorResponse> {
        let sql = sql!(
            r"
UPDATE users
SET given_name = $1, family_name = $2, language = $3, password = $4, password_expires = $5
WHERE id = $6
RETURNING email"
        );

        let lang = self.language.as_str();
        let stored_email: Option<String> = if is_hiqlite() {
            DB::hql()
                .execute_returning(
                    sql,
                    params!(
                        &self.given_name,
                        &self.family_name,
                        lang,
                        &self.password,
                        &self.password_expires,
                        &self.id
                    ),
                )
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| row.get("email"))
        } else {
            DB::pg_query_rows(
                sql,
                &[
                    &self.given_name,
                    &self.family_name,
                    &lang,
                    &self.password,
                    &self.password_expires,
                    &self.id,
                ],
                1,
            )
            .await?
            .first()
            .map(|row| row.get("email"))
        };

        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// Sets the `picture_id` of this user alone, in the database and in this copy, then drops
    /// the cached user, under the email of this copy and under the stored one, if a concurrent
    /// update changed it. A full-row [`Self::save`] never writes `picture_id`: it works on a copy
    /// that may predate a concurrent picture change.
    pub async fn set_picture_id(&mut self, picture_id: Option<&str>) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE users SET picture_id = $1 WHERE id = $2 RETURNING email");

        let stored_email: Option<String> = if is_hiqlite() {
            DB::hql()
                .execute_returning(sql, params!(picture_id.map(String::from), &self.id))
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| row.get("email"))
        } else {
            DB::pg_query_rows(sql, &[&picture_id, &self.id], 1)
                .await?
                .first()
                .map(|row| row.get("email"))
        };

        self.picture_id = picture_id.map(String::from);
        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// Saves a successful login: sets `last_login` to now and clears the failed login columns,
    /// in this copy and in the database. It writes no other column.
    /// Unlike [`Self::save`], it does not write back the other columns of this copy, which a
    /// login may have read long before, e.g. before it spent its time on the password hash, so
    /// a concurrent change of the user (a picture upload, an admin update) is kept. The cached
    /// user is dropped under the email of this copy, and under the stored one, if a concurrent
    /// update changed it.
    pub async fn save_login_success(&mut self) -> Result<(), ErrorResponse> {
        self.last_login = Some(Timestamp::now().as_second());
        self.last_failed_login = None;
        self.failed_login_attempts = None;

        let sql = sql!(
            r"
UPDATE users SET last_login = $1, last_failed_login = NULL, failed_login_attempts = NULL
WHERE id = $2
RETURNING email"
        );

        let stored_email: Option<String> = if is_hiqlite() {
            DB::hql()
                .execute_returning(sql, params!(self.last_login, &self.id))
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| row.get("email"))
        } else {
            DB::pg_query_rows(sql, &[&self.last_login, &self.id], 1)
                .await?
                .first()
                .map(|row| row.get("email"))
        };

        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// [`Self::save_login_success`] for a login that rehashed the password with upgraded
    /// Argon2ID params: in the same single update, it also replaces the stored password with
    /// `new_hash`, in the database only, and only while the stored hash is still the one this
    /// copy holds, the one the login validated: a password changed meanwhile is kept. This copy
    /// keeps the validated hash.
    pub async fn save_login_success_with_rehash(
        &mut self,
        new_hash: &str,
    ) -> Result<(), ErrorResponse> {
        self.last_login = Some(Timestamp::now().as_second());
        self.last_failed_login = None;
        self.failed_login_attempts = None;

        // SQLite numbers `$n` in the order of first appearance, so they appear in order
        let sql = sql!(
            r"
UPDATE users SET last_login = $1, last_failed_login = NULL, failed_login_attempts = NULL,
password = CASE WHEN password = $2 THEN $3 ELSE password END
WHERE id = $4
RETURNING email"
        );

        let stored_email: Option<String> = if is_hiqlite() {
            DB::hql()
                .execute_returning(
                    sql,
                    params!(self.last_login, &self.password, new_hash, &self.id),
                )
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| row.get("email"))
        } else {
            DB::pg_query_rows(
                sql,
                &[&self.last_login, &self.password, &new_hash, &self.id],
                1,
            )
            .await?
            .first()
            .map(|row| row.get("email"))
        };

        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// Saves a failed login: sets `last_failed_login` to now and increments
    /// `failed_login_attempts` in the database, then sets both in this copy, the counter to the
    /// stored one. Like [`Self::save_login_success`], it writes no other column, and the counter
    /// counts every failed login, also those that run at the same time. For a user deleted
    /// meanwhile, the counter of this copy is incremented instead.
    pub async fn save_login_failure(&mut self) -> Result<(), ErrorResponse> {
        self.last_failed_login = Some(Timestamp::now().as_second());

        let sql = sql!(
            r"
UPDATE users SET last_failed_login = $1,
failed_login_attempts = COALESCE(failed_login_attempts, 0) + 1
WHERE id = $2
RETURNING email, failed_login_attempts"
        );

        let stored: Option<(String, i64)> = if is_hiqlite() {
            DB::hql()
                .execute_returning(sql, params!(self.last_failed_login, &self.id))
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| (row.get("email"), row.get("failed_login_attempts")))
        } else {
            DB::pg_query_rows(sql, &[&self.last_failed_login, &self.id], 1)
                .await?
                .first()
                .map(|row| (row.get("email"), row.get("failed_login_attempts")))
        };

        let (stored_email, attempts) = match stored {
            Some((email, attempts)) => (Some(email), attempts),
            None => (None, self.failed_login_attempts.unwrap_or_default() + 1),
        };
        self.failed_login_attempts = Some(attempts);

        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// Saves a password reset: writes the `password` and `password_expires` that
    /// [`Self::apply_password_rules`] set in this copy, and sets `email_verified` while the
    /// stored email is still the one of this copy, the one the reset was sent to; this copy
    /// takes the stored `email_verified`. Unlike [`Self::save`], it does not write back the
    /// other columns of this copy, which the reset read before it spent its time on the password
    /// hash, so a concurrent change of the user (an admin update, a failed login) is kept. The
    /// cached user is dropped under the email of this copy, and under the stored one, if a
    /// concurrent update changed it. Like [`Self::save`], it drops the sessions and refresh
    /// tokens of a user the stored row has disabled.
    pub async fn save_password_reset(&mut self) -> Result<(), ErrorResponse> {
        /// The columns the reset returns from the stored row.
        struct StoredReset {
            email: String,
            email_verified: bool,
            enabled: bool,
        }

        // the reset proves the email it was sent to, `$3`: `email_verified` is set only while
        // the stored email is still that one
        let sql = sql!(
            r"
UPDATE users SET password = $1, password_expires = $2,
email_verified = CASE WHEN email = $3 THEN true ELSE email_verified END
WHERE id = $4
RETURNING email, email_verified, enabled"
        );

        let stored: Option<StoredReset> = if is_hiqlite() {
            DB::hql()
                .execute_returning(
                    sql,
                    params!(&self.password, self.password_expires, &self.email, &self.id),
                )
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| StoredReset {
                    email: row.get("email"),
                    email_verified: row.get("email_verified"),
                    enabled: row.get("enabled"),
                })
        } else {
            DB::pg_query_rows(
                sql,
                &[
                    &self.password,
                    &self.password_expires,
                    &self.email,
                    &self.id,
                ],
                1,
            )
            .await?
            .first()
            .map(|row| StoredReset {
                email: row.get("email"),
                email_verified: row.get("email_verified"),
                enabled: row.get("enabled"),
            })
        };

        let stored_email = match stored {
            Some(stored) => {
                self.email_verified = stored.email_verified;
                if !stored.enabled {
                    // like `save` does for a disabled user, judged by the stored row, which a
                    // concurrent update may have disabled
                    drop_tokens_of_disabled(&self.id).await?;
                }
                Some(stored.email)
            }
            None => None,
        };
        self.invalidate_cache_also(stored_email.as_deref()).await
    }

    /// Drops the cached user under its id and the email of this copy, and under `other_email`
    /// too, if it differs: the email before a change, or the stored one a write returned, which
    /// a concurrent update may have changed.
    async fn invalidate_cache_also(&self, other_email: Option<&str>) -> Result<(), ErrorResponse> {
        let id = self.id.as_str();
        let email = self.email.as_str();
        let mut keys: Vec<String> =
            vec![format!("{IDX_USERS}_{id}"), format!("{IDX_USERS}_{email}")];
        if let Some(other) = other_email.filter(|other| *other != email) {
            keys.push(format!("{IDX_USERS}_{other}"));
        }

        DB::cache_delete_delayed(keys.into_iter().map(|key| (Cache::User, Some(key)))).await
    }

    /// Caution: Uses regex / LIKE on the database -> very costly query
    pub async fn search(
        idx: &SearchParamsIdx,
        q: &str,
        limit: i64,
    ) -> Result<Vec<UserResponseSimple>, ErrorResponse> {
        let q = format!("%{q}%");
        let size_hint = max(limit, 1) as usize;
        // SQLite has no `ILIKE` and its `LIKE` is case-insensitive for ASCII already
        let like = if is_hiqlite() { "LIKE" } else { "ILIKE" };

        let res = match idx {
            SearchParamsIdx::Id | SearchParamsIdx::UserId => {
                let sql = format!(
                    r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
WHERE id {like} $1
ORDER BY created_at ASC
LIMIT $2"
                );

                if is_hiqlite() {
                    DB::hql().query_map(sql, params!(q, limit)).await?
                } else {
                    DB::pg_query(&sql, &[&q, &limit], size_hint).await?
                }
            }
            SearchParamsIdx::Email => {
                let sql = format!(
                    r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
WHERE email {like} $1
ORDER BY created_at ASC
LIMIT $2"
                );

                if is_hiqlite() {
                    DB::hql().query_map(sql, params!(q, limit)).await?
                } else {
                    DB::pg_query(&sql, &[&q, &limit], size_hint).await?
                }
            }
            SearchParamsIdx::Name => {
                let sql = format!(
                    r"
SELECT id, email, given_name, family_name, created_at, last_login, picture_id
FROM users
WHERE given_name {like} $1 OR family_name {like} $1
ORDER BY created_at ASC
LIMIT $2"
                );

                if is_hiqlite() {
                    DB::hql().query_map(sql, params!(q, limit)).await?
                } else {
                    DB::pg_query(&sql, &[&q, &limit], size_hint).await?
                }
            }
            SearchParamsIdx::Username => {
                // `preferred_username` lives in the `users_values` table
                let sql = format!(
                    r"
SELECT u.id, u.email, u.given_name, u.family_name, u.created_at, u.last_login, u.picture_id
FROM users u
INNER JOIN users_values uv ON u.id = uv.id
WHERE uv.preferred_username {like} $1
ORDER BY u.created_at ASC
LIMIT $2"
                );

                if is_hiqlite() {
                    DB::hql().query_map(sql, params!(q, limit)).await?
                } else {
                    DB::pg_query(&sql, &[&q, &limit], size_hint).await?
                }
            }
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "supported search idx for users: id / user_id, email, name, username",
                ));
            }
        };

        Ok(res)
    }

    /// Sets the `email_verified` flag. The stored email is returned and the cached user is
    /// dropped under id and email, because the flag is minted into ID tokens from that cache.
    pub async fn set_email_verified(
        user_id: String,
        email_verified: bool,
    ) -> Result<(), ErrorResponse> {
        let sql = sql!("UPDATE users SET email_verified = $1 WHERE id = $2 RETURNING email");
        let email: Option<String> = if is_hiqlite() {
            DB::hql()
                .execute_returning(sql, params!(email_verified, &user_id))
                .await?
                .into_iter()
                .next()
                .transpose()?
                .map(|mut row| row.get("email"))
        } else {
            DB::pg_query_rows(sql, &[&email_verified, &user_id], 1)
                .await?
                .first()
                .map(|row| row.get("email"))
        };

        if let Some(email) = email {
            Self::invalidate_cache(&user_id, &email).await?;
        }

        Ok(())
    }

    /// Builds an `UpdateUserRequest` solely from data inside the DB. This data can then be used
    /// for `PatchOp`s. Build `UpdateUserRequest` to be able to re-use all other existing
    /// functionality and checks.
    ///
    /// Returns `(UpdateUserRequest, preferred_username)`
    pub async fn upd_req_from_db(
        user_id: String,
    ) -> Result<(UpdateUserRequest, Option<String>), ErrorResponse> {
        let u = Self::find(user_id).await?;

        let roles = u.get_roles();
        let groups = Some(u.get_groups());
        let language = Some(u.language);

        let (user_values, preferred_username) = if let Some(uv) = UserValues::find(&u.id).await? {
            (
                Some(UserValuesRequest {
                    birthdate: uv.birthdate,
                    phone: uv.phone,
                    street: uv.street,
                    zip: uv.zip,
                    city: uv.city,
                    country: uv.country,
                    tz: uv.tz,
                }),
                uv.preferred_username,
            )
        } else {
            (None, None)
        };

        Ok((
            UpdateUserRequest {
                email: u.email,
                given_name: if u.given_name.is_empty() {
                    None
                } else {
                    Some(u.given_name)
                },
                family_name: u.family_name,
                language,
                // Must be None here to avoid triggering the "new password set" logic for each user
                // update. This req is being used for `PatchOp`s and if the PatchOp contains a
                // `password`, it will be updated later on.
                password: None,
                roles,
                groups,
                enabled: u.enabled,
                email_verified: u.email_verified,
                user_expires: u.user_expires,
                user_values,
            },
            preferred_username,
        ))
    }

    /// Returns `(UpdateUserRequest, preferred_username)`
    pub async fn patch(
        user_id: String,
        payload: PatchOp,
    ) -> Result<(UpdateUserRequest, Option<String>), ErrorResponse> {
        let (mut upd_req, preferred_username) = User::upd_req_from_db(user_id).await?;
        let mut uv = upd_req.user_values.unwrap_or_default();

        for put in payload.put {
            match put.key.as_str() {
                "email" => upd_req.email = put.value.as_str().unwrap_or_default().to_string(),
                "password" => {
                    upd_req.password = Some(put.value.as_str().unwrap_or_default().to_string());
                }
                "given_name" => upd_req.given_name = put.value.as_str().map(String::from),
                "family_name" => upd_req.family_name = put.value.as_str().map(String::from),
                "language" => {
                    let lang = Language::from(put.value.as_str().unwrap_or_default());
                    upd_req.language = Some(lang);
                }
                "roles" => {
                    upd_req.roles = put.value.as_array().map_or_default(|arr| {
                        arr.iter()
                            .map(|v| v.as_str().unwrap_or_default().to_string())
                            .collect()
                    });
                }
                "groups" => {
                    upd_req.groups = Some(put.value.as_array().map_or_default(|arr| {
                        arr.iter()
                            .map(|v| v.as_str().unwrap_or_default().to_string())
                            .collect()
                    }));
                }
                "enabled" => upd_req.enabled = put.value.as_bool().unwrap_or(true),
                "email_verified" => upd_req.email_verified = put.value.as_bool().unwrap_or(true),
                "user_expires" => upd_req.user_expires = put.value.as_i64(),
                key => {
                    if let Some(key) = key.strip_prefix("user_values.") {
                        match key {
                            "birthdate" => uv.birthdate = put.value.as_str().map(String::from),
                            "phone" => uv.phone = put.value.as_str().map(String::from),
                            "street" => uv.street = put.value.as_str().map(String::from),
                            "zip" => uv.zip = put.value.as_str().map(String::from),

                            "city" => uv.city = put.value.as_str().map(String::from),
                            "country" => uv.country = put.value.as_str().map(String::from),
                            "tz" => uv.tz = put.value.as_str().map(String::from),
                            v => {
                                return Err(ErrorResponse::new(
                                    ErrorResponseType::BadRequest,
                                    format!("Invalid patch op put value for user: user_values.{v}"),
                                ));
                            }
                        }
                    } else {
                        return Err(ErrorResponse::new(
                            ErrorResponseType::BadRequest,
                            format!("Invalid patch op put value for user: {key}"),
                        ));
                    }
                }
            }
        }

        for key in payload.del {
            match key.as_str() {
                "given_name" => upd_req.given_name = None,
                "family_name" => upd_req.family_name = None,
                "language" => upd_req.language = None,
                "roles" => upd_req.roles = Vec::default(),
                "groups" => upd_req.groups = None,
                "user_expires" => upd_req.user_expires = None,
                "user_values" => uv = UserValuesRequest::default(),
                key => {
                    if let Some(key) = key.strip_prefix("user_values.") {
                        match key {
                            "birthdate" => uv.birthdate = None,
                            "phone" => uv.phone = None,
                            "street" => uv.street = None,
                            "zip" => uv.zip = None,
                            "city" => uv.city = None,
                            "country" => uv.country = None,
                            "tz" => uv.tz = None,
                            v => {
                                return Err(ErrorResponse::new(
                                    ErrorResponseType::BadRequest,
                                    format!("Invalid patch op del value for user: user_values.{v}"),
                                ));
                            }
                        }
                    } else {
                        return Err(ErrorResponse::new(
                            ErrorResponseType::BadRequest,
                            format!("Invalid patch op del value for user: {key}"),
                        ));
                    }
                }
            }
        }

        if uv != UserValuesRequest::default() {
            upd_req.user_values = Some(uv);
        } else {
            upd_req.user_values = None;
        }

        Ok((upd_req, preferred_username))
    }

    pub(crate) async fn emit_membership_changes(&self, old_roles: &str, old_groups: Option<&str>) {
        // Provider reconciliation sorts names, while sanitization follows database order.
        fn members(csv: &str) -> BTreeSet<&str> {
            csv.split(',').filter(|name| !name.is_empty()).collect()
        }

        if RauthyConfig::try_get().is_none() {
            return;
        }

        let old_g = old_groups.unwrap_or_default();
        let new_g = self.groups.as_deref().unwrap_or_default();
        if old_g != new_g && members(old_g) != members(new_g) {
            let _ = Event::user_groups_changed(&self.email, old_groups, self.groups.as_deref())
                .send()
                .await;
        }

        if old_roles != self.roles && members(old_roles) != members(&self.roles) {
            let _ = Event::user_roles_changed(&self.email, old_roles, &self.roles)
                .send()
                .await;
        }
    }

    pub async fn update(
        id: String,
        mut upd_user: UpdateUserRequest,
        user: Option<User>,
        preferred_username: Option<String>,
        is_self_update: bool,
        password_reset_by: Option<&str>,
    ) -> Result<(User, Option<UserValues>, bool), ErrorResponse> {
        let mut user = match user {
            None => User::find(id).await?,
            Some(user) => user,
        };
        upd_user.email = upd_user.email.to_lowercase();
        let old_email = if user.email != upd_user.email {
            Some(user.email.clone())
        } else {
            None
        };

        // The email of a federated user is owned by its auth provider and synced from the
        // upstream claim on every login, so any local change would be silently reverted by
        // the next login and can lock the account out of both logins.
        if user.federation_uid.is_some() && old_email.is_some() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot change the E-Mail address of a federated user, it is managed by the \
                 auth provider",
            ));
        }

        user.email = upd_user.email;
        user.given_name = upd_user.given_name.unwrap_or_default();
        user.family_name = upd_user.family_name;

        if let Some(lang) = upd_user.language {
            user.language = lang;
        }

        if let Some(password) = &upd_user.password {
            user.apply_password_rules(password).await?;
        }

        let is_admin_before_update = user.is_admin();
        // Keep the old role list to compare after sanitization removes invalid roles.
        let old_roles = user.roles.clone();
        let old_groups = user.groups.clone();
        user.roles = Role::sanitize(upd_user.roles).await?;
        let is_admin_role_removed = old_roles.split(',').any(|role| {
            is_any_admin_role(role) && !user.roles_iter().any(|new_role| new_role == role)
        });
        user.groups = Group::sanitize(upd_user.groups).await?;

        user.enabled = upd_user.enabled;
        user.email_verified = upd_user.email_verified;
        user.user_expires = upd_user.user_expires;

        // Revoke before saving so a failed save cannot commit a role change with live credentials.
        if is_admin_role_removed {
            RefreshTokenDevice::invalidate_with_refresh_tokens_for_user(&user.id, true).await?;
            Session::delete_for_user(&user.id).await?;
        }

        user.save(old_email.clone()).await?;
        user.emit_membership_changes(&old_roles, old_groups.as_deref())
            .await;

        if upd_user.password.is_some() && !is_self_update {
            let actor = password_reset_by.unwrap_or("admin");
            RauthyConfig::get()
                .tx_events
                .send_async(Event::user_password_reset(
                    format!("Reset done by {actor} for user {}", user.email),
                    None,
                ))
                .await
                .unwrap();
        }

        if let Some(old_email) = old_email.as_ref() {
            // if the user was saved successfully and the email was changed, invalidate all existing
            // sessions with the old address and send out notifications to the users addresses
            Session::invalidate_for_user(&user.id).await?;

            // send out confirmation E-Mails to both addresses
            send_email_confirm_change(&user, &user.email, &user.email, true).await;
            send_email_confirm_change(&user, old_email, &user.email, true).await;

            let event_text = format!("Change by admin: {old_email} -> {}", user.email);
            RauthyConfig::get()
                .tx_events
                .send_async(Event::user_email_change(event_text, None))
                .await
                .unwrap();
        }

        let is_new_admin = !is_admin_before_update && user.is_admin();

        // finally, update the custom users values
        let user_values = if let Some(values) = upd_user.user_values {
            UserValues::upsert(user.id.clone(), values).await?
        } else if let Some(preferred_username) = preferred_username {
            UserValues::upsert(user.id.clone(), UserValuesRequest::default()).await?;
            Some(UserValues {
                id: user.id.clone(),
                preferred_username: Some(preferred_username),
                ..Default::default()
            })
        } else {
            UserValues::delete(user.id.clone()).await?;
            None
        };

        // make sure to clean up exp email reminders after a password update
        if upd_user.password.is_some() {
            PasswordExpMail::delete(user.id.clone()).await?;
        }

        Ok((user, user_values, is_new_admin))
    }

    pub async fn update_language(&self) -> Result<(), ErrorResponse> {
        let lang = self.language.as_str();
        let sql = sql!("UPDATE users SET language = $1 WHERE id = $2");

        if is_hiqlite() {
            DB::hql().execute(sql, params!(lang, &self.id)).await?;
        } else {
            DB::pg_execute(sql, &[&lang, &self.id]).await?;
        }

        Ok(())
    }

    /// Updates a user from himself. This is needed for the account page to make each user able to
    /// update its own data.
    pub async fn update_self_req(
        id: String,
        upd_user: UpdateUserSelfRequest,
    ) -> Result<(User, Option<UserValues>, bool), ErrorResponse> {
        let mut user = User::find(id.clone()).await?;

        let email_updated = if let Some(email) = upd_user.email.map(|email| email.to_lowercase()) {
            // if the email should be updated, we do not do it directly -> send out confirmation
            // email to old AND new address
            if email != user.email {
                // the request-side gate of the federated email lock in `User::update`, so no
                // useless confirmation mail is sent out for an account the provider owns
                if user.federation_uid.is_some() {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "Cannot change the E-Mail address of a federated user, it is managed \
                         by the auth provider",
                    ));
                }

                // the gate for a self-service change, and `confirm_email_address` refuses to apply
                // such a link, so a config change mid-flight stays without effect
                if RauthyConfig::get()
                    .vars
                    .user_values
                    .self_service_email_change_deny
                {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "Self-service E-Mail change is denied by the configuration",
                    ));
                }

                // the registration domain and name rules must not be left through the account page
                let reg = &RauthyConfig::get().vars.user_registration;
                reg.validate_email_domain(&email)?;
                reg.validate_email_name(&email)?;

                // invalidate possibly other existing MagicLinks of the same type
                MagicLink::invalidate_all_email_change(&user.id).await?;

                let ml = MagicLink::create(
                    user.id.clone(),
                    Duration::from_hours(1),
                    MagicLinkUsage::EmailChange(email.clone()),
                )
                .await?;

                send_email_change_info_new(
                    &ml,
                    &user,
                    upd_user.user_values.as_ref().and_then(|v| v.tz.as_deref()),
                    email,
                )
                .await;

                true
            } else {
                false
            }
        } else {
            false
        };

        let mut password = None;
        if let Some(pwd_new) = upd_user.password_new {
            if let Some(pwd_curr) = upd_user.password_current {
                user.validate_password(pwd_curr).await?;
            } else if let Some(mfa_code) = upd_user.mfa_code {
                let svc_req = WebauthnServiceReq::find_remove(mfa_code).await?;
                if svc_req.user_id != user.id {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::Forbidden,
                        "User ID does not match",
                    ));
                }
            } else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "Cannot set a new password without the current one",
                ));
            }
            password = Some(pwd_new);
        }

        // only the columns a user may set without an admin are written below, so a concurrent
        // admin change of `enabled`, roles or groups survives this update
        user.given_name = upd_user.given_name.unwrap_or_default();
        user.family_name = upd_user.family_name;
        if let Some(lang) = upd_user.language {
            user.language = lang;
        }
        if let Some(pwd) = &password {
            user.apply_password_rules(pwd).await?;
        }
        user.save_self_service().await?;

        let preferred_username = UserValues::find_preferred_username(&id).await?;
        let user_values = if let Some(values) = upd_user.user_values {
            UserValues::upsert(user.id.clone(), values).await?
        } else if let Some(preferred_username) = preferred_username {
            UserValues::upsert(user.id.clone(), UserValuesRequest::default()).await?;
            Some(UserValues {
                id: user.id.clone(),
                preferred_username: Some(preferred_username),
                ..Default::default()
            })
        } else {
            UserValues::delete(user.id.clone()).await?;
            None
        };

        // make sure to clean up exp email reminders after a password update
        if password.is_some() {
            PasswordExpMail::delete(user.id.clone()).await?;
        }

        Ok((user, user_values, email_updated))
    }

    /// Converts a user account from as password account type to passkey only with all necessary
    /// checks included.
    pub async fn convert_to_passkey(id: String) -> Result<(), ErrorResponse> {
        let mut user = User::find(id.clone()).await?;

        if user.account_type() != AccountType::Password {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Only AccountType::Password can be converted",
            ));
        }

        if !user.has_webauthn_enabled() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Account type conversion can only happen with at least one active Passkey",
            ));
        }

        let pks = PasskeyEntity::find_for_user_with_uv(&user.id).await?;
        if pks.is_empty() {
            return Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Could not find any passkeys with active User Verification".to_string(),
            ));
        }

        user.password = None;
        user.password_expires = None;

        user.save(None).await?;
        Ok(())
    }

    pub async fn validate_email_free(email: String) -> Result<(), ErrorResponse> {
        let sql = sql!("SELECT 1 FROM users WHERE email = $1");

        // emails are stored lowercased (see from_new_user_req / create_from_reg), so the
        // pre-check must compare against the normalized form as well
        let email = email.to_lowercase();

        let is_free = if is_hiqlite() {
            DB::hql().query_raw_one(sql, params!(email)).await.is_err()
        } else {
            DB::pg_query_one_row(sql, &[&email]).await.is_err()
        };

        if is_free {
            Ok(())
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::NotAccepted,
                "UNIQUE constraint on: 'email'",
            ))
        }
    }
}

impl User {
    #[inline]
    #[must_use]
    pub fn account_type(&self) -> AccountType {
        if self.federation_uid.is_some() {
            if self.password.is_some() {
                AccountType::FederatedPassword
            } else if self.has_webauthn_enabled() {
                AccountType::FederatedPasskey
            } else {
                AccountType::Federated
            }
        } else if self.password.is_some() {
            AccountType::Password
        } else if self.has_webauthn_enabled() {
            AccountType::Passkey
        } else {
            AccountType::New
        }
    }

    pub async fn apply_password_rules(&mut self, plain_pwd: &str) -> Result<(), ErrorResponse> {
        let rules = PasswordPolicy::find().await?;
        Self::validate_password_policy(plain_pwd, &rules)?;

        let new_hash = hash_password(plain_pwd.to_string()).await?;
        let mut new_recent = Vec::new();

        if let Some(recent_req) = rules.not_recently_used {
            match RecentPasswordsEntity::find(&self.id).await {
                Ok(mut most_recent) => {
                    // keep only `recent_req - 1` old passwords, the new hash makes `recent_req`
                    // stored in total
                    let mut compared = 0;
                    for old_hash in most_recent.passwords.split('\n') {
                        if compare_passwords(plain_pwd.to_string(), old_hash.to_string()).await? {
                            return Err(ErrorResponse::new(
                                ErrorResponseType::BadRequest,
                                format!(
                                    "The new password must not be one of the last {recent_req} used \
                                    passwords"
                                ),
                            ));
                        }

                        compared += 1;
                        if compared == recent_req {
                            break;
                        }

                        new_recent.push(old_hash);
                    }

                    most_recent.passwords = format!("{new_hash}\n{}", new_recent.join("\n"));
                    most_recent.save().await?;
                }

                Err(_) => {
                    RecentPasswordsEntity::create(&self.id, new_hash.clone()).await?;
                }
            }
        }

        if RauthyConfig::get().vars.webauthn.no_password_exp && self.has_webauthn_enabled() {
            self.password_expires = None;
        } else {
            let password_expires = rules.valid_days.map(|d| {
                OffsetDateTime::now_utc()
                    .add(::time::Duration::days(i64::from(d)))
                    .unix_timestamp()
            });
            self.password_expires = password_expires;
        }

        self.password = Some(new_hash);

        Ok(())
    }

    fn validate_password_policy(
        plain_pwd: &str,
        rules: &PasswordPolicy,
    ) -> Result<(), ErrorResponse> {
        if plain_pwd.len() < rules.length_min as usize {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Minimum password length is {}", rules.length_min),
            ));
        }
        if plain_pwd.len() > rules.length_max as usize {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Maximum password length is {}", rules.length_max),
            ));
        }

        let mut count_lower = 0;
        let mut count_upper = 0;
        let mut count_digit = 0;
        let mut count_special = 0;

        plain_pwd.chars().for_each(|c| {
            if c.is_lowercase() {
                count_lower += 1;
            } else if c.is_uppercase() {
                count_upper += 1;
            } else if c.is_ascii_digit() {
                count_digit += 1;
            } else if !c.is_alphanumeric() {
                count_special += 1;
            }
        });

        let lower_req = rules.include_lower_case.unwrap_or(0);
        if lower_req > count_lower {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!(
                    "New password does not include the minimum lower character count: {lower_req}"
                ),
            ));
        }

        let upper_req = rules.include_upper_case.unwrap_or(0);
        if upper_req > count_upper {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!(
                    "New password does not include the minimum upper character count: {upper_req}"
                ),
            ));
        }

        let digit_req = rules.include_digits.unwrap_or(0);
        if digit_req > count_digit {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("New password does not include the minimum digit count: {digit_req}"),
            ));
        }

        let special_req = rules.include_special.unwrap_or(0);
        if special_req > count_special {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!(
                    "New password does not include the minimum special character count: {special_req}"
                ),
            ));
        }

        Ok(())
    }

    #[inline]
    pub fn check_enabled(&self) -> Result<(), ErrorResponse> {
        if !self.enabled {
            trace!("The user is not enabled");
            return Err(ErrorResponse::new(
                ErrorResponseType::Disabled,
                "User is not enabled",
            ));
        }
        Ok(())
    }

    #[inline]
    pub fn check_expired(&self) -> Result<(), ErrorResponse> {
        if let Some(ts) = self.user_expires
            && Timestamp::now().as_second() > ts
        {
            trace!("User has expired");
            return Err(ErrorResponse::new(
                ErrorResponseType::Disabled,
                "User has expired",
            ));
        }
        Ok(())
    }

    pub async fn confirm_email_address(
        req: HttpRequest,
        user_id: String,
        confirm_id: String,
    ) -> Result<String, ErrorResponse> {
        let ml = MagicLink::find(&confirm_id).await?;
        ml.validate(&user_id, &req, false)?;

        let usage = MagicLinkUsage::try_from(&ml.usage)?;
        let new_email = match usage {
            MagicLinkUsage::NewUser(_) | MagicLinkUsage::PasswordReset(_) => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "The Magic Link is not meant to be used to confirm an E-Mail address",
                ));
            }
            MagicLinkUsage::EmailChange(email) => email,
        };

        let vars = &RauthyConfig::get().vars;
        if vars.user_values.self_service_email_change_deny {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Self-service E-Mail change is denied by the configuration",
            ));
        }
        vars.user_registration.validate_email_domain(&new_email)?;
        vars.user_registration.validate_email_name(&new_email)?;

        let mut user = Self::find(user_id).await?;

        // A link created while the account was still local, or before the lock existed, must
        // not overwrite the address the auth provider owns and syncs on every login.
        if user.federation_uid.is_some() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot change the E-Mail address of a federated user, it is managed by the \
                 auth provider",
            ));
        }

        // Atomically claim the link before changing the email address, so two concurrent
        // requests cannot both confirm the same link.
        ml.claim().await?;

        // save data
        let old_email = user.email;
        user.email = new_email;
        user.email_verified = true;
        user.save(Some(old_email.clone())).await?;

        // finally, invalidate all existing sessions with the old email
        Session::invalidate_for_user(&user.id).await?;

        // send out confirmation E-Mails to both addresses
        send_email_confirm_change(&user, &user.email, &user.email, false).await;
        send_email_confirm_change(&user, &old_email, &user.email, false).await;

        let event_text = format!("{old_email} -> {}", user.email);
        let ip = real_ip_from_req(&req).ok();
        RauthyConfig::get()
            .tx_events
            .send_async(Event::user_email_change(event_text, ip))
            .await
            .unwrap();

        // build response HTML
        let lang = Language::try_from(&req).unwrap_or_default();
        let html = UserEmailChangeConfirmHtml::build(
            &lang,
            ThemeCssFull::find_theme_ts_rauthy().await?,
            &[
                HtmlTemplate::EmailOld(old_email),
                HtmlTemplate::EmailNew(user.email),
            ],
        );

        Ok(html)
    }

    pub fn delete_group(&mut self, group: &str) {
        if let Some(groups) = &self.groups {
            self.groups = Some(csv_remove(groups, group)).filter(|g| !g.is_empty());
        }
    }

    pub fn delete_role(&mut self, role: &str) {
        self.roles = csv_remove(&self.roles, role);
    }

    pub fn rename_group(&mut self, old: &str, new: &str) {
        self.groups = self.groups.as_deref().map(|g| csv_rename(g, old, new));
    }

    pub fn rename_role(&mut self, old: &str, new: &str) {
        self.roles = csv_rename(&self.roles, old, new);
    }

    #[must_use]
    pub fn email_recipient_name(&self) -> String {
        if let Some(n) = &self.family_name {
            format!("{} {n}", self.given_name)
        } else {
            self.given_name.clone()
        }
    }

    /// The `name` claim for the `id_token` and `/userinfo`. With
    /// `user_values.name_order_reverse`, the family name comes first.
    #[must_use]
    pub fn full_name(&self) -> String {
        let mut parts = [
            self.given_name.as_str(),
            self.family_name.as_deref().unwrap_or_default(),
        ];
        if RauthyConfig::get().vars.user_values.name_order_reverse {
            parts.reverse();
        }
        parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub async fn from_new_user_req(new_user: NewUserRequest) -> Result<Self, ErrorResponse> {
        let roles = Role::sanitize(new_user.roles).await?;
        let groups = Group::sanitize(new_user.groups).await?;

        let user = Self {
            email: new_user.email.to_lowercase(),
            email_verified: false,
            given_name: new_user.given_name.unwrap_or_default(),
            family_name: new_user.family_name,
            language: new_user.language,
            roles,
            groups,
            user_expires: new_user.user_expires,
            ..Default::default()
        };

        Ok(user)
    }

    #[inline]
    pub fn get_groups(&self) -> Vec<String> {
        if let Some(groups) = &self.groups {
            groups.split(',').map(String::from).collect::<Vec<_>>()
        } else {
            Vec::default()
        }
    }

    #[inline]
    #[must_use]
    pub fn groups_iter(&self) -> Split<'_, char> {
        self.groups.as_deref().unwrap_or_default().split(',')
    }

    #[inline]
    #[must_use]
    pub fn get_roles(&self) -> Vec<String> {
        let mut res = Vec::new();
        if !self.roles.is_empty() {
            self.roles
                .split(',')
                .for_each(|r| res.push(r.trim().to_owned()));
        }
        res
    }

    #[inline]
    #[must_use]
    pub fn roles_iter(&self) -> Split<'_, char> {
        self.roles.as_str().split(',')
    }

    pub async fn get_otp_kind(&self) -> Result<Vec<ActiveOtp>, ErrorResponse> {
        Ok(OneTimePassword::find_for_user(&self.id)
            .await?
            .into_iter()
            .map(|f| ActiveOtp {
                otp_id: f.id,
                otp_kind: f.kind,
            })
            .collect())
    }

    pub async fn has_otp_of_kind_enabled(&self, kind: &OtpKind) -> bool {
        OneTimePassword::find_active_kind_for_user(kind, &self.id)
            .await
            .is_ok()
    }

    #[inline(always)]
    pub async fn has_otp_enabled(&self) -> bool {
        OneTimePassword::find_active_for_user(&self.id)
            .await
            .is_ok_and(|f| !f.is_empty())
    }

    #[inline(always)]
    #[must_use]
    pub fn has_webauthn_enabled(&self) -> bool {
        self.webauthn_user_id.is_some()
    }

    /// The second factors this user may complete a login with. Webauthn overrides OTP, unless the
    /// user is allowed to select the MFA method.
    pub async fn allowed_mfa_methods(&self) -> MfaMethods {
        let config = RauthyConfig::get();
        let allow_select_mfa = !(self.is_admin() && config.vars.mfa.admin_passkey_only)
            && config.vars.mfa.optional_select_mfa;

        let mut mfa_methods = MfaMethods::empty();
        if self.has_webauthn_enabled() {
            mfa_methods |= MfaMethod::Webauthn;
        }
        if (allow_select_mfa || mfa_methods.is_empty()) && self.has_otp_enabled().await {
            mfa_methods |= MfaMethod::Otp;
        }
        mfa_methods
    }

    pub fn into_response(self, user_values: Option<UserValues>) -> UserResponse {
        let roles = self.get_roles();
        let groups = if self.groups.is_some() {
            Some(self.get_groups())
        } else {
            None
        };
        let account_type = UserAccountTypeResponse::from(self.account_type());

        UserResponse {
            id: self.id,
            email: self.email,
            given_name: if self.given_name.is_empty() {
                None
            } else {
                Some(self.given_name)
            },
            family_name: self.family_name,
            language: self.language,
            roles,
            groups,
            enabled: self.enabled,
            email_verified: self.email_verified,
            password_expires: self.password_expires,
            created_at: self.created_at,
            last_login: self.last_login,
            last_failed_login: self.last_failed_login,
            failed_login_attempts: self.failed_login_attempts,
            user_expires: self.user_expires,
            account_type,
            webauthn_user_id: self.webauthn_user_id,
            user_values: user_values.map_or_default(UserValuesResponse::from),
            auth_provider_id: self.auth_provider_id,
            federation_uid: self.federation_uid,
            picture_id: self.picture_id,
        }
    }

    pub fn is_argon2_uptodate(&self, params: &argon2::Params) -> Result<bool, ErrorResponse> {
        if self.password.is_none() {
            error!(
                user_id = self.id,
                "Trying to validate argon2 params with not set password"
            );
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "Cannot validate argon2 param - password is not set",
            ));
        }
        let hash = PasswordHash::new(self.password.as_ref().unwrap())
            .expect("Could not build Hash from password string");
        let curr_params =
            argon2::Params::try_from(&hash).expect("Could not extract params from hash");

        Ok(curr_params.m_cost() == params.m_cost()
            && curr_params.t_cost() == params.t_cost()
            && curr_params.p_cost() == params.p_cost())
    }

    #[inline]
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.roles_iter().any(|r| r == RAUTHY_ADMIN_ROLE)
    }

    /// Returns `true` if the passwords match and `false` if they don't.
    /// It only returns an Err(ErrorResponse) in case of a hash parsing issue or corrupted data.
    async fn match_passwords(&self, plain: String) -> Result<bool, ErrorResponse> {
        if self.password.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The password to validate is not set yet",
            ));
        }
        let hash = self.password.as_ref().unwrap().to_owned();
        let is_match = compare_passwords(plain, hash).await?;
        if !is_match {
            PASSWORD_INVALID.fetch_add(1, Ordering::Relaxed);
        }
        Ok(is_match)
    }

    /// Checks if this user needs to accept a updated ToS
    #[inline(always)]
    pub async fn needs_tos_update(&self) -> Result<bool, ErrorResponse> {
        let needs_update = if let Some(latest) = ToS::find_latest().await.expect("TosLatest") {
            if let Some(accepted) = ToSUserAccept::find_latest(self.id.clone())
                .await
                .expect("TosUserAccept")
            {
                accepted.tos_ts != latest.ts
            } else {
                true
            }
        } else {
            false
        };

        debug!(needs_update, "User needs to accept updated ToS");
        Ok(needs_update)
    }

    #[must_use]
    pub fn picture_uri(&self) -> Option<String> {
        self.picture_id.as_ref().map(|pic_id| {
            format!(
                "{}/auth/v1/users/{}/picture/{pic_id}",
                RauthyConfig::get().pub_url_with_scheme,
                self.id,
            )
        })
    }

    pub fn push_group(&mut self, group: &str) {
        if let Some(groups) = &self.groups {
            self.groups = Some(format!("{groups},{group}"));
        } else {
            self.groups = Some(group.to_string());
        }
    }

    pub fn push_role(&mut self, role: &str) {
        if !self.roles.is_empty() {
            self.roles = format!("{},{role}", self.roles);
        } else {
            role.clone_into(&mut self.roles);
        }
    }

    pub async fn request_password_reset(
        &self,
        redirect_uri: Option<String>,
    ) -> Result<(), ErrorResponse> {
        // deny for passkey only accounts
        if self.account_type() == AccountType::Passkey {
            return Ok(());
        }

        // if any active magic links already exist - delete them and only ever have 1 active.
        MagicLink::delete_all_pwd_reset_for_user(self.id.clone()).await?;

        let usage = if self.password.is_none() && !self.has_webauthn_enabled() {
            MagicLinkUsage::NewUser(redirect_uri)
        } else {
            MagicLinkUsage::PasswordReset(redirect_uri)
        };
        let new_ml = MagicLink::create(
            self.id.clone(),
            RauthyConfig::get().vars.lifetimes.magic_link_pwd_reset,
            usage,
        )
        .await?;

        let values = UserValues::find(&self.id).await?;
        let tz = values.as_ref().and_then(|uv| uv.tz.as_deref());

        send_pwd_reset(&new_ml, self, tz).await;

        Ok(())
    }

    pub async fn validate_password(&self, plain_password: String) -> Result<(), ErrorResponse> {
        if self.password.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::PasswordExpired,
                "No password set",
            ));
        }

        if let Some(exp) = self.password_expires
            && exp < Timestamp::now().as_second()
        {
            if !self.enabled {
                return Err(ErrorResponse::new(
                    ErrorResponseType::PasswordExpired,
                    "The password has expired",
                ));
            }

            // If the given password does match, send out a reset link to set a new one.
            return if self.match_passwords(plain_password.clone()).await? {
                // Sending a new magic link without rate-limiting may seem bad at first, but the
                // user has to be in a specific state AND the currently set password must be known.
                // This means there is no real way for an attacker that knows a users' email that
                // also has an expired password to trigger email spam.
                let magic_link = MagicLink::create(
                    self.id.clone(),
                    RauthyConfig::get().vars.lifetimes.magic_link_pwd_reset,
                    MagicLinkUsage::PasswordReset(None),
                )
                .await?;

                let values = UserValues::find(&self.id).await?;
                let tz = values.as_ref().and_then(|uv| uv.tz.as_deref());

                send_pwd_reset(&magic_link, self, tz).await;

                Err(ErrorResponse::new(
                    ErrorResponseType::PasswordRefresh,
                    "The password has expired. A reset E-Mail was sent.",
                ))
            } else {
                Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Invalid user credentials",
                ))
            };
        }

        if self.match_passwords(plain_password).await? {
            Ok(())
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid user credentials",
            ))
        }
    }
}

impl Default for User {
    fn default() -> Self {
        Self {
            id: new_store_id(),
            email: String::default(),
            given_name: String::default(),
            family_name: None,
            password: None,
            roles: String::default(),
            groups: None,
            enabled: true,
            email_verified: false,
            password_expires: None,
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            last_login: None,
            last_failed_login: None,
            failed_login_attempts: None,
            language: Language::En,
            webauthn_user_id: None,
            user_expires: None,
            auth_provider_id: None,
            federation_uid: None,
            picture_id: None,
        }
    }
}

impl From<User> for UserResponseSimple {
    fn from(u: User) -> Self {
        Self {
            id: u.id,
            email: u.email,
            given_name: if u.given_name.is_empty() {
                None
            } else {
                Some(u.given_name)
            },
            family_name: u.family_name,
            created_at: u.created_at,
            last_login: u.last_login,
            picture_id: u.picture_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::sessions::{Session, SessionState};
    use pretty_assertions::assert_eq;
    use std::ops::Sub;

    #[test]
    fn test_session_impl() {
        let mut user = User {
            id: "123".to_string(),
            email: "admin@localhost".to_string(),
            given_name: "Admin".to_string(),
            family_name: Some("Rauthy".to_string()),
            password: Some("SoSafeNOTHash".to_string()),
            roles: "rauthy_admin,admin".to_string(),
            groups: Some("admin,user".to_string()),
            enabled: true,
            email_verified: true,
            password_expires: Some(OffsetDateTime::now_utc().unix_timestamp()),
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            last_login: None,
            last_failed_login: None,
            failed_login_attempts: None,
            language: Language::En,
            webauthn_user_id: None,
            user_expires: Some(
                OffsetDateTime::now_utc()
                    .sub(::time::Duration::seconds(2))
                    .unix_timestamp(),
            ),
            auth_provider_id: None,
            federation_uid: None,
            picture_id: None,
        };
        let session = Session::try_new(&user, 1, None);
        assert!(session.is_err());

        user.user_expires = None;
        let session = Session::try_new(&user, 1, None).unwrap();

        assert_eq!(session.is_valid(10, None, "/auth/v1/oidc/authorize"), true);
        // sessions are validated with second accuracy
        std::thread::sleep(core::time::Duration::from_secs(2));
        assert_eq!(session.is_valid(10, None, "/auth/v1/oidc/authorize"), false);

        // new sessions should always be in state 1 -> initializing
        assert_eq!(session.state, SessionState::Init);

        assert!(!session.csrf_token.is_empty());

        assert_eq!(session.groups_as_vec(), Ok(vec!["admin", "user"]));
        assert_eq!(
            session.roles_as_vec(),
            Ok(vec![RAUTHY_ADMIN_ROLE.to_string(), "admin".to_string()])
        );
    }

    fn check_password_expired(user: &User) -> Result<(), ErrorResponse> {
        if let Some(exp) = user.password_expires
            && exp < Timestamp::now().as_second()
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::PasswordExpired,
                "The password has expired",
            ));
        }
        Ok(())
    }

    #[test]
    fn test_user_impl() -> Result<(), ErrorResponse> {
        let mut user = User {
            id: "123".to_string(),
            email: "admin@localhost".to_string(),
            given_name: "Admin".to_string(),
            family_name: Some("Rauthy".to_string()),
            password: Some("$argon2id$v=19$m=16384,t=3,p=2$l8F0ar1wSQsce+OdPgYbhg$I2XrvC/XRW+22eI2ptBg5GQp3SHjgSQXsfstuTZne1I".to_string()),
            roles: "rauthy_admin,admin".to_string(),
            groups: Some("admin,user".to_string()),
            enabled: false,
            email_verified: true,
            password_expires: None,
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            last_login: None,
            last_failed_login: None,
            failed_login_attempts: None,
            language: Language::En,
            webauthn_user_id: None,
            user_expires: None,
            auth_provider_id: None,
            federation_uid: None,
            picture_id: None,
        };

        // enabled
        assert!(user.check_enabled().is_err());
        user.enabled = true;
        assert!(user.check_enabled().is_ok());

        // password expiry
        assert!(check_password_expired(&user).is_ok());
        user.password_expires = Some(OffsetDateTime::now_utc().unix_timestamp() + 1);
        assert!(check_password_expired(&user).is_ok());
        // password expiry is validated with second accuracy
        std::thread::sleep(core::time::Duration::from_secs(2));
        assert!(check_password_expired(&user).is_err());

        // groups
        assert_eq!(
            user.get_groups(),
            vec!["admin".to_string(), "user".to_string()]
        );
        user.push_group("test123");
        user.push_group("end");
        assert_eq!(
            user.get_groups(),
            vec![
                "admin".to_string(),
                "user".to_string(),
                "test123".to_string(),
                "end".to_string(),
            ]
        );
        user.delete_group("user");
        assert_eq!(
            user.get_groups(),
            vec![
                "admin".to_string(),
                "test123".to_string(),
                "end".to_string(),
            ]
        );
        assert_eq!(user.groups, Some("admin,test123,end".to_string()));
        user.delete_group("end");
        assert_eq!(user.groups, Some("admin,test123".to_string()));
        user.delete_group("admin");
        assert_eq!(user.groups, Some("test123".to_string()));

        // roles
        assert_eq!(
            user.get_roles(),
            vec![RAUTHY_ADMIN_ROLE.to_string(), "admin".to_string()]
        );
        user.push_role("super_admin");
        user.push_role("end");
        assert_eq!(
            user.get_roles(),
            vec![
                RAUTHY_ADMIN_ROLE.to_string(),
                "admin".to_string(),
                "super_admin".to_string(),
                "end".to_string(),
            ]
        );
        user.delete_role("admin");
        assert_eq!(
            user.get_roles(),
            vec![
                RAUTHY_ADMIN_ROLE.to_string(),
                "super_admin".to_string(),
                "end".to_string(),
            ]
        );
        assert_eq!(user.roles, "rauthy_admin,super_admin,end");
        user.delete_role("end");
        assert_eq!(user.roles, "rauthy_admin,super_admin");
        user.delete_role(RAUTHY_ADMIN_ROLE);
        assert_eq!(user.roles, "super_admin");

        // argon2 params
        // defaults: argon2_m_cost = 16384, argon2_t_cost = 3, argon2_p_cost = 2
        let mut wrapped_params = argon2::Params::new(16384, 3, 2, None)?;
        let res = user.is_argon2_uptodate(&wrapped_params)?;
        assert_eq!(res, true);

        wrapped_params = argon2::Params::new(8192, 3, 2, None)?;
        let res = user.is_argon2_uptodate(&wrapped_params)?;
        assert_eq!(res, false);

        wrapped_params = argon2::Params::new(16384, 4, 2, None)?;
        let res = user.is_argon2_uptodate(&wrapped_params)?;
        assert_eq!(res, false);

        wrapped_params = argon2::Params::new(16384, 3, 5, None)?;
        let res = user.is_argon2_uptodate(&wrapped_params)?;
        assert_eq!(res, false);

        Ok(())
    }

    /// Serializes the tests on the shared hiqlite node, which share the user count
    static HQL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A user inserted into the test hiqlite node, with the email `{id}@example.com`
    async fn hql_insert_user(id: &str, picture_id: Option<&str>) -> User {
        User::insert(User {
            id: id.to_string(),
            email: format!("{id}@example.com"),
            given_name: id.to_string(),
            roles: "user".to_string(),
            picture_id: picture_id.map(String::from),
            ..Default::default()
        })
        .await
        .unwrap()
    }

    async fn hql_cached(idx: String) -> Option<User> {
        DB::hql().get(Cache::User, idx).await.unwrap()
    }

    async fn hql_picture_ids() -> Vec<String> {
        DB::hql()
            .query_raw("SELECT id FROM pictures ORDER BY id", params!())
            .await
            .unwrap()
            .into_iter()
            .map(|mut row| row.get("id"))
            .collect()
    }

    /// A hiqlite delete whose transaction committed but whose result was lost, or whose re-run
    /// deleted no row, counts as done once the leader no longer has the user, if the user was
    /// there before it. While the user is still there, or was gone before, the original error or
    /// NotFound stands.
    #[test]
    fn test_hql_delete_recovered() {
        let lost = || ErrorResponse::new(ErrorResponseType::Connection, "lost");

        assert!(hql_delete_recovered(Err(lost()), true, true).unwrap());
        assert!(hql_delete_recovered(Ok(0), true, true).unwrap());

        let err = hql_delete_recovered(Err(lost()), true, false).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
        assert!(!hql_delete_recovered(Ok(0), true, false).unwrap());

        // A user that was gone before the delete was not deleted by it, whatever the leader says.
        let err = hql_delete_recovered(Err(lost()), false, true).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
        assert!(!hql_delete_recovered(Ok(0), false, true).unwrap());
    }

    /// A delete through a stale copy of a user another delete already removed returns NotFound
    /// and leaves the user count alone, but still clears the cache entries a concurrent
    /// `User::save` may have put back.
    #[tokio::test]
    async fn test_delete_twice_hiqlite() {
        let _lock = HQL_LOCK.lock().await;
        crate::database::init_test_hiqlite();
        let user = hql_insert_user("del_twice", None).await;
        let stale = user.clone();
        user.delete().await.unwrap();
        let count = User::count().await.unwrap();

        let idx_id = format!("{IDX_USERS}_{}", user.id);
        let idx_email = format!("{IDX_USERS}_{}", user.email);
        for idx in [&idx_id, &idx_email] {
            DB::hql()
                .put(Cache::User, idx.clone(), &stale, CACHE_TTL_USER)
                .await
                .unwrap();
        }

        let err = stale.delete().await.unwrap_err();
        assert_eq!(err.error, ErrorResponseType::NotFound);
        assert_eq!(User::count().await.unwrap(), count);
        assert!(hql_cached(idx_id).await.is_none());
        assert!(hql_cached(idx_email).await.is_none());
    }

    /// The picture removed with a user is the one of the deleted row, not the one of a stale
    /// copy, and it is gone once the delete returned.
    #[tokio::test]
    async fn test_delete_removes_stored_picture_hiqlite() {
        let _lock = HQL_LOCK.lock().await;
        crate::database::init_test_hiqlite();
        for id in ["del_pic_old", "del_pic_new"] {
            DB::hql()
                .execute(
                    "INSERT INTO pictures (id, content_type, storage, data) \
                    VALUES ($1, 'image/png', 'db', NULL)",
                    params!(id),
                )
                .await
                .unwrap();
        }
        let user = hql_insert_user("del_pic", Some("del_pic_new")).await;
        let mut stale = user.clone();
        stale.picture_id = Some("del_pic_old".to_string());

        stale.delete().await.unwrap();

        let pictures = hql_picture_ids().await;
        assert!(pictures.iter().any(|i| i == "del_pic_old"), "{pictures:?}");
        assert!(!pictures.iter().any(|i| i == "del_pic_new"), "{pictures:?}");
    }

    /// Inserts for the user `{user_id}` an access token `{user_id}_at`, a refresh token
    /// `{user_id}_rt` and a device refresh token `{user_id}_rtd`, whose access tokens are
    /// `{user_id}_rt_at` and `{user_id}_rtd_at`.
    async fn hql_insert_tokens(user_id: &str) {
        let (at, rt_at, rtd_at) = (
            format!("{user_id}_at"),
            format!("{user_id}_rt_at"),
            format!("{user_id}_rtd_at"),
        );
        DB::hql()
            .txn([
                (
                    "INSERT INTO issued_tokens (jti, user_id, exp) \
                    VALUES ($1, $2, 2), ($3, NULL, 2), ($4, NULL, 2)",
                    params!(at, user_id, rt_at.clone(), rtd_at.clone()),
                ),
                (
                    "INSERT INTO refresh_tokens (id, user_id, nbf, exp, access_token_jti) \
                    VALUES ($1, $2, 1, 2, $3)",
                    params!(format!("{user_id}_rt"), user_id, rt_at),
                ),
                (
                    "INSERT INTO devices (id, client_id, user_id, created, access_exp, peer_ip, name) \
                    VALUES ($1, 'rauthy', $2, 1, 2, '127.0.0.1', 'dev')",
                    params!(format!("{user_id}_dev"), user_id),
                ),
                (
                    "INSERT INTO refresh_tokens_devices \
                    (id, device_id, user_id, nbf, exp, access_token_jti) \
                    VALUES ($1, $2, $3, 1, 2, $4)",
                    params!(
                        format!("{user_id}_rtd"),
                        format!("{user_id}_dev"),
                        user_id,
                        rtd_at
                    ),
                ),
            ])
            .await
            .unwrap()
            .into_iter()
            .for_each(|res| {
                res.unwrap();
            });
    }

    /// The ids of the refresh tokens and device refresh tokens of the user
    async fn hql_refresh_token_ids(user_id: &str) -> Vec<String> {
        DB::hql()
            .query_raw(
                "SELECT id FROM refresh_tokens WHERE user_id = $1 \
                UNION ALL SELECT id FROM refresh_tokens_devices WHERE user_id = $1",
                params!(user_id),
            )
            .await
            .unwrap()
            .into_iter()
            .map(|mut row| row.get("id"))
            .collect()
    }

    async fn hql_revoked(jti: &str) -> bool {
        let mut rows = DB::hql()
            .query_raw(
                "SELECT revoked FROM issued_tokens WHERE jti = $1",
                params!(jti),
            )
            .await
            .unwrap();
        let revoked: Option<i64> = rows.pop().unwrap().get("revoked");
        revoked == Some(1)
    }

    /// The delete revokes every access token of the user, and the access tokens of its refresh
    /// tokens, which the cascade of the user row removes, in the same transaction.
    #[tokio::test]
    async fn test_delete_revokes_access_tokens_hiqlite() {
        let _lock = HQL_LOCK.lock().await;
        crate::database::init_test_hiqlite();
        let user = hql_insert_user("del_revoke", None).await;
        hql_insert_user("del_revoke_other", None).await;
        DB::hql()
            .txn([
                (
                    "INSERT INTO issued_tokens (jti, user_id, exp) \
                    VALUES ('del_revoke_at', 'del_revoke', 2), \
                    ('del_revoke_rt_at', NULL, 2), \
                    ('del_revoke_rt_client_at', NULL, 2), \
                    ('del_revoke_rtd_at', NULL, 2)",
                    params!(),
                ),
                (
                    "INSERT INTO refresh_tokens \
                    (id, user_id, nbf, exp, access_token_jti, client_id) \
                    VALUES ('del_revoke_rt', 'del_revoke', 1, 2, 'del_revoke_rt_at', NULL), \
                    ('del_revoke_rt_client', 'del_revoke', 1, 2, \
                    'del_revoke_rt_client_at', 'rauthy')",
                    params!(),
                ),
                (
                    "INSERT INTO devices (id, client_id, user_id, created, access_exp, peer_ip, name) \
                    VALUES ('del_revoke_dev', 'rauthy', 'del_revoke', 1, 2, '127.0.0.1', 'dev')",
                    params!(),
                ),
                (
                    "INSERT INTO refresh_tokens_devices \
                    (id, device_id, user_id, nbf, exp, access_token_jti) \
                    VALUES ('del_revoke_rtd', 'del_revoke_dev', 'del_revoke', 1, 2, \
                    'del_revoke_rtd_at')",
                    params!(),
                ),
            ])
            .await
            .unwrap()
            .into_iter()
            .for_each(|res| {
                res.unwrap();
            });

        // tokens of another user, whose access tokens have no `user_id`, as for refresh tokens
        hql_insert_tokens("del_revoke_other").await;

        user.delete().await.unwrap();

        assert!(hql_revoked("del_revoke_at").await);
        assert!(hql_revoked("del_revoke_rt_at").await);
        assert!(hql_revoked("del_revoke_rt_client_at").await);
        assert!(hql_revoked("del_revoke_rtd_at").await);
        assert!(!hql_revoked("del_revoke_other_at").await);
        assert!(!hql_revoked("del_revoke_other_rt_at").await);
        assert!(!hql_revoked("del_revoke_other_rtd_at").await);
        let mut other_rts = hql_refresh_token_ids("del_revoke_other").await;
        other_rts.sort();
        assert_eq!(
            other_rts,
            vec!["del_revoke_other_rt", "del_revoke_other_rtd"]
        );
        let rts = DB::hql()
            .query_raw(
                "SELECT id FROM refresh_tokens WHERE user_id = 'del_revoke' \
                UNION ALL SELECT id FROM refresh_tokens_devices WHERE user_id = 'del_revoke'",
                params!(),
            )
            .await
            .unwrap();
        assert!(rts.is_empty());
    }

    /// Pages through all users with the real batch SQL on an in-memory SQLite, the way
    /// `EmailJob::task_execute` and `ClientScim::sync_users_exec` advance their cursors.
    #[test]
    fn test_batch_cursors_reach_every_user() {
        let conn = hiqlite::rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r"
CREATE TABLE users (id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, email_verified INT,
    given_name TEXT, family_name TEXT, roles TEXT, groups TEXT, enabled INT,
    created_at INT NOT NULL, language TEXT, picture_id TEXT);
CREATE TABLE users_values (id TEXT PRIMARY KEY, birthdate TEXT, phone TEXT, street TEXT,
    zip TEXT, city TEXT, country TEXT, preferred_username TEXT, tz TEXT);
INSERT INTO users (id, email, created_at) VALUES
    ('a', 'anna@x', 100), ('b', 'zoe@x', 200), ('c', 'bob@x', 300),
    ('d', 'carl@x', 400), ('e', 'zack@x', 500);
",
        )
        .unwrap();

        // email job: cursor is (created_at, email) of the last user in the batch
        let mut cursor = (0i64, String::new());
        let mut reached = Vec::new();
        loop {
            let rows: Vec<(i64, String)> = conn
                .prepare(SQL_FIND_BATCH)
                .unwrap()
                .query_map(hiqlite::rusqlite::params![cursor.0, cursor.1, 2], |r| {
                    Ok((r.get("created_at")?, r.get("email")?))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            if rows.is_empty() {
                break;
            }
            cursor = rows.last().unwrap().clone();
            reached.extend(rows.into_iter().map(|(_, email)| email));
        }
        assert_eq!(reached, ["anna@x", "zoe@x", "bob@x", "carl@x", "zack@x"]);

        // SCIM sync: several users created in the same second, cursor is the last synced user
        conn.execute_batch(
            "DELETE FROM users; INSERT INTO users (id, email, created_at) VALUES
    ('a', 'a@x', 100), ('b', 'b@x', 100), ('c', 'c@x', 100), ('d', 'd@x', 200);",
        )
        .unwrap();
        let mut cursor = (0i64, String::new());
        let mut reached = Vec::new();
        loop {
            let rows: Vec<(i64, String)> = conn
                .prepare(SQL_FIND_FOR_SCIM_SYNC)
                .unwrap()
                .query_map(hiqlite::rusqlite::params![cursor.0, cursor.1, 2], |r| {
                    Ok((r.get("created_at")?, r.get("user_id")?))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            if rows.is_empty() {
                break;
            }
            cursor = rows.last().unwrap().clone();
            reached.extend(rows.into_iter().map(|(_, id)| id));
        }
        assert_eq!(reached, ["a", "b", "c", "d"]);
    }
}
