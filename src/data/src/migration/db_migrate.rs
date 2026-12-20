use crate::database::DB;
use crate::entity::api_keys::ApiKeyEntity;
use crate::entity::auth_providers::AuthProvider;
use crate::entity::clients::Client;
use crate::entity::clients_dyn::ClientDyn;
use crate::entity::clients_scim::ClientScim;
use crate::entity::config::ConfigEntity;
use crate::entity::db_version::DbVersion;
use crate::entity::devices::DeviceEntity;
use crate::entity::email_jobs::{EmailContentType, EmailJob, EmailJobFilter, EmailJobStatus};
use crate::entity::failed_backchannel_logout::FailedBackchannelLogout;
use crate::entity::failed_scim_tasks::FailedScimTask;
use crate::entity::groups::Group;
use crate::entity::issued_tokens::IssuedToken;
use crate::entity::jwk::Jwk;
use crate::entity::kv::{KVAccess, KVNamespace, KVValue};
use crate::entity::login_locations::LoginLocation;
use crate::entity::logos::Logo;
use crate::entity::magic_links::MagicLink;
use crate::entity::one_time_password::OneTimePassword;
use crate::entity::pam::authorized_keys::AuthorizedKey;
use crate::entity::pam::groups::PamGroup;
use crate::entity::pam::hosts::PamHost;
use crate::entity::pam::users::PamUser;
use crate::entity::password::RecentPasswordsEntity;
use crate::entity::pictures::UserPicture;
use crate::entity::pwd_exp_mails::PasswordExpMail;
use crate::entity::refresh_tokens::RefreshToken;
use crate::entity::refresh_tokens_devices::RefreshTokenDevice;
use crate::entity::roles::Role;
use crate::entity::scopes::Scope;
use crate::entity::sessions::{Session, SessionState};
use crate::entity::theme::{ThemeCss, ThemeCssFull};
use crate::entity::tos::ToS;
use crate::entity::tos_user_accept::ToSUserAccept;
use crate::entity::user_attr::{UserAttrConfigEntity, UserAttrValueEntity};
use crate::entity::user_consents::UserConsent;
use crate::entity::user_login_states::UserLoginState;
use crate::entity::user_revoke::UserRevoke;
use crate::entity::users::User;
use crate::entity::users_values::UserValues;
use crate::entity::webauthn::passkey::PasskeyEntity;
use crate::entity::webids::WebId;
use crate::events::event::{Event, EventLevel, EventType};
use crate::fido_mds::mds_entry::MdsEntrySimple;
use crate::fido_mds::metadata::MdsMetadata;
use crate::migration::inserts;
use crate::rauthy_config::RauthyConfig;
use hiqlite::macros::params;
use itertools::Itertools;
use rauthy_common::constants::RAUTHY_VERSION;
use rauthy_common::utils::deserialize;
use rauthy_error::ErrorResponse;
use semver::Version;
use serde::Deserialize;
use std::fmt::Debug;
use std::str::FromStr;
use tracing::{debug, info};

fn query_sqlite<T>(
    conn: &hiqlite::rusqlite::Connection,
    query: &str,
) -> Result<Vec<T>, ErrorResponse>
where
    T: Debug + for<'a> Deserialize<'a>,
{
    let mut stmt = conn.prepare(query)?;
    let rows = stmt.query(())?;
    Ok(hiqlite::serde_rusqlite::from_rows(rows)
        .map(|r| match r {
            Ok(t) => t,
            Err(err) => {
                panic!("Error deserializing row from query\n{query}\n{err:?}");
            }
        })
        .collect::<Vec<_>>())
}

/// The masks and the cert level are stored as integers, which `serde_rusqlite` cannot hand to
/// their serde impls, so the row is mapped by hand like the `FromRow` derive does.
fn sqlite_fido_mds_entries(
    conn: &hiqlite::rusqlite::Connection,
) -> Result<Vec<MdsEntrySimple>, ErrorResponse> {
    let mut stmt = conn.prepare("SELECT * FROM fido_mds_entries")?;
    let entries = stmt
        .query_map([], |row| {
            Ok(MdsEntrySimple {
                aaguid: row.get("aaguid")?,
                description: row.get("description")?,
                key_protection: row.get::<_, i64>("key_protection")?.into(),
                attachment_hint: row.get::<_, i64>("attachment_hint")?.into(),
                attestation_types: row.get::<_, i64>("attestation_types")?.into(),
                cert_level: row.get::<_, i64>("cert_level")?.into(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(entries)
}

/// Migrates `MIGRATE_DB_FROM` to current database
///
/// Note: This uses `rusqlite` blocking calls, but we don't really care, since this function
/// will be executed at startup only once, before the API is even up and running. Blocking calls
/// here will make the code cleaner.
pub async fn migrate_from_sqlite(db_from: &str) -> Result<(), ErrorResponse> {
    info!("Starting migration to another DB");

    let url = db_from.strip_prefix("sqlite:").unwrap_or(db_from);
    let conn = hiqlite::rusqlite::Connection::open(url)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;

    // before doing anything, make sure that we are on the same feature version
    let mut res = DB::hql()
        .query_raw_one("SELECT data FROM config WHERE id = 'db_version'", params!())
        .await?;
    let bytes: Vec<u8> = res.get("data");
    let version = deserialize::<DbVersion>(&bytes)?.version;
    check_feature_version_migrate(&version);

    // CONFIG
    debug!("Migrating table: config");
    let before = query_sqlite::<ConfigEntity>(&conn, "SELECT * FROM config")?;
    inserts::config(before).await?;

    // API KEYS
    debug!("Migrating table: api_keys");
    let before = query_sqlite::<ApiKeyEntity>(&conn, "SELECT * FROM api_keys")?;
    inserts::api_keys(before).await?;

    // The users table has a FK to auth_providers - the order is important here!
    // AUTH PROVIDERS
    debug!("Migrating table: auth_providers");
    let before = query_sqlite::<AuthProvider>(&conn, "SELECT * FROM auth_providers")?;
    inserts::auth_providers(before).await?;

    // AUTH PROVIDER LOGOS
    debug!("Migrating table: auth_provider_logos");
    let before = query_sqlite::<Logo>(
        &conn,
        "SELECT auth_provider_id AS id, res, content_type, data, updated FROM auth_provider_logos",
    )?;
    inserts::auth_provider_logos(before).await?;

    // users has an FK to pictures
    // PICTURES
    debug!("Migrating table: pictures");
    let before = query_sqlite::<UserPicture>(&conn, "SELECT * FROM pictures")?;
    inserts::pictures(before).await?;

    // USERS
    debug!("Migrating table: users");
    let before = query_sqlite::<User>(&conn, "SELECT * FROM users")?;
    inserts::users(before).await?;

    // The FIDO MDS tables go before the passkeys: the target was already seeded with the
    // embedded dataset, and deleting its entries afterwards would null every migrated
    // `passkeys.aaguid` through `ON DELETE SET NULL`.
    // FIDO MDS METADATA
    debug!("Migrating table: fido_mds_metadata");
    let before = query_sqlite::<MdsMetadata>(&conn, "SELECT * FROM fido_mds_metadata")?;
    inserts::fido_mds_metadata(before).await?;

    // FIDO MDS CERTS
    debug!("Migrating table: fido_mds_certs");
    let mut stmt = conn.prepare("SELECT hash, cert_der FROM fido_mds_certs")?;
    let before: Vec<(Vec<u8>, Vec<u8>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::fido_mds_certs(before).await?;

    // FIDO MDS ENTRIES
    debug!("Migrating table: fido_mds_entries");
    let before = sqlite_fido_mds_entries(&conn)?;
    inserts::fido_mds_entries(before).await?;

    // FIDO MDS ENTRY CERTS
    debug!("Migrating table: fido_mds_entry_certs");
    let mut stmt = conn.prepare("SELECT aaguid, cert_hash FROM fido_mds_entry_certs")?;
    let before: Vec<(Vec<u8>, Vec<u8>)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::fido_mds_entry_certs(before).await?;

    // PASSKEYS
    debug!("Migrating table: passkeys");
    let before = query_sqlite::<PasskeyEntity>(&conn, "SELECT * FROM passkeys")?;
    inserts::passkeys(before).await?;

    // Do not change the order - tables below have FKs to clients
    // CLIENTS
    debug!("Migrating table: clients");
    let before = query_sqlite::<Client>(&conn, "SELECT * FROM clients")?;
    inserts::clients(before).await?;

    // CLIENTS DYN
    debug!("Migrating table: clients_dyn");
    let before = query_sqlite::<ClientDyn>(&conn, "SELECT * FROM clients_dyn")?;
    inserts::clients_dyn(before).await?;

    // CLIENT LOGOS
    debug!("Migrating table: client_logos");
    let before = query_sqlite::<Logo>(
        &conn,
        "SELECT client_id AS id, res, content_type, data, updated FROM client_logos",
    )?;
    inserts::client_logos(before).await?;

    // CLIENTS SCIM
    debug!("Migrating table: clients_scim");
    let mut stmt = conn.prepare("SELECT * FROM clients_scim")?;
    let before = stmt
        .query_map([], |row| {
            let bearer_token = ClientScim::decrypt_bearer_token(row.get("bearer_token")?)
                .expect("Column clients_scim.bearer_token corrupted");
            Ok(ClientScim {
                client_id: row.get("client_id")?,
                bearer_token,
                base_uri: row.get("base_endpoint")?,
                sync_groups: row.get("sync_groups")?,
                group_sync_prefix: row.get("group_sync_prefix")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::clients_scim(before).await?;

    // GROUPS
    debug!("Migrating table: groups");
    let before = query_sqlite::<Group>(&conn, "SELECT * FROM groups")?;
    inserts::groups(before).await?;

    // JWKS
    debug!("Migrating table: jwks");
    let before = query_sqlite::<Jwk>(&conn, "SELECT * FROM jwks")?;
    inserts::jwks(before).await?;

    // MAGIC LINKS
    debug!("Migrating table: magic_links");
    let before = query_sqlite::<MagicLink>(&conn, "SELECT * FROM magic_links")?;
    inserts::magic_links(before).await?;

    // ONE TIME PASSWORD
    debug!("Migrating table: one_time_password");
    let before = query_sqlite::<OneTimePassword>(&conn, "SELECT * FROM one_time_password")?;
    inserts::one_time_password(before).await?;

    // REFRESH TOKENS
    debug!("Migrating table: refresh_tokens");
    let before = query_sqlite::<RefreshToken>(&conn, "SELECT * FROM refresh_tokens")?;
    inserts::refresh_tokens(before).await?;

    // ROLES
    debug!("Migrating table: roles");
    let before = query_sqlite::<Role>(&conn, "SELECT * FROM roles")?;
    inserts::roles(before).await?;

    // SCOPES
    debug!("Migrating table: scopes");
    let before = query_sqlite::<Scope>(&conn, "SELECT * FROM scopes")?;
    inserts::scopes(before).await?;

    // EVENTS
    debug!("Migrating table: events");
    let mut stmt = conn.prepare("SELECT * FROM events")?;
    let before = stmt
        .query_map([], |row| {
            Ok(Event {
                id: row.get("id")?,
                timestamp: row.get("timestamp")?,
                level: EventLevel::from(row.get::<_, i64>("level")?),
                typ: EventType::from(row.get::<_, i64>("typ")?),
                ip: row.get("ip")?,
                data: row.get("data")?,
                text: row.get("text")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::events(before).await?;

    // USER ATTR CONFIG
    debug!("Migrating table: user_attr_config");
    let before = query_sqlite::<UserAttrConfigEntity>(&conn, "SELECT * FROM user_attr_config")?;
    inserts::user_attr_config(before).await?;

    // USER ATTR VALUES
    debug!("Migrating table: user_attr_values");
    let before = query_sqlite::<UserAttrValueEntity>(&conn, "SELECT * FROM user_attr_values")?;
    inserts::user_attr_values(before).await?;

    // USERS VALUES
    debug!("Migrating table: users_values");
    let before = query_sqlite::<UserValues>(&conn, "SELECT * FROM users_values")?;
    inserts::users_values(before).await?;

    // USER REVOKE
    debug!("Migrating table: user_revoke");
    let mut stmt = conn.prepare("SELECT * FROM user_revoke")?;
    let before = stmt
        .query_map([], |row| {
            Ok(UserRevoke {
                user_id: row.get("user_id")?,
                code: row.get("code")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::user_revoke(before).await?;

    // DEVICES
    debug!("Migrating table: devices");
    let before = query_sqlite::<DeviceEntity>(&conn, "SELECT * FROM devices")?;
    inserts::devices(before).await?;

    // REFRESH TOKENS DEVICES
    debug!("Migrating table: refresh_tokens_devices");
    let before = query_sqlite::<RefreshTokenDevice>(&conn, "SELECT * FROM refresh_tokens_devices")?;
    inserts::refresh_tokens_devices(before).await?;

    // SESSIONS
    debug!("Migrating table: sessions");
    let mut stmt = conn.prepare("SELECT * FROM sessions")?;
    let before = stmt
        .query_map([], |row| {
            let state = SessionState::from_str(&row.get::<_, String>("state")?)
                .unwrap_or(SessionState::Unknown);
            Ok(Session {
                id: row.get("id")?,
                csrf_token: row.get("csrf_token")?,
                user_id: row.get("user_id")?,
                roles: row.get("roles")?,
                groups: row.get("groups")?,
                is_mfa: row.get("is_mfa")?,
                state,
                exp: row.get("exp")?,
                last_seen: row.get("last_seen")?,
                remote_ip: row.get("remote_ip")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::sessions(before).await?;

    // USER LOGIN STATES
    debug!("Migrating table: user_login_states");
    let before = query_sqlite::<UserLoginState>(&conn, "SELECT * FROM user_login_states")?;
    inserts::user_login_states(before).await?;

    // LOGIN LOCATIONS
    debug!("Migrating table: login_locations");
    let mut stmt = conn.prepare("SELECT * FROM login_locations")?;
    let before = stmt
        .query_map([], |row| {
            Ok(LoginLocation {
                user_id: row.get("user_id")?,
                browser_id: row.get("browser_id")?,
                ip: row.get("ip")?,
                last_seen: row.get("last_seen")?,
                user_agent: row.get("user_agent")?,
                location: row.get("location")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::login_locations(before).await?;

    // FAILED BACKCHANNEL LOGOUTS
    debug!("Migrating table: failed_backchannel_logouts");
    let before =
        query_sqlite::<FailedBackchannelLogout>(&conn, "SELECT * FROM failed_backchannel_logouts")?;
    inserts::failed_backchannel_logouts(before).await?;

    // FAILED SCIM TASKS
    debug!("Migrating table: failed_scim_tasks");
    let mut stmt = conn.prepare("SELECT * FROM failed_scim_tasks")?;
    let before = stmt
        .query_map([], |row| {
            Ok(FailedScimTask {
                action: row.get::<_, String>("action")?.parse().unwrap(),
                client_id: row.get("client_id")?,
                retry_count: row.get::<_, i64>("retry_count")? as i32,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::failed_scim_tasks(before).await?;

    // RECENT PASSWORDS
    debug!("Migrating table: recent_passwords");
    let before = query_sqlite::<RecentPasswordsEntity>(&conn, "SELECT * FROM recent_passwords")?;
    inserts::recent_passwords(before).await?;

    // THEMES
    debug!("Migrating table: themes");
    let mut stmt = conn.prepare("SELECT * FROM themes")?;
    let before = stmt
        .query_map([], |row| {
            let version: i64 = row.get("version")?;
            let (light, dark) = if version == 1 {
                let light = ThemeCss::from(row.get::<_, Vec<u8>>("light")?.as_slice());
                let dark = ThemeCss::from(row.get::<_, Vec<u8>>("dark")?.as_slice());
                (light, dark)
            } else {
                (ThemeCss::default_light(), ThemeCss::default_dark())
            };

            Ok(ThemeCssFull {
                client_id: row.get("client_id")?,
                last_update: row.get("last_update")?,
                version,
                light,
                dark,
                border_radius: row.get("border_radius")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::themes(before).await?;

    // WEBIDS
    debug!("Migrating table: webids");
    let before = query_sqlite::<WebId>(&conn, "SELECT * FROM webids")?;
    inserts::webids(before).await?;

    // PAM GROUPS
    debug!("Migrating table: pam_groups");
    let mut stmt = conn.prepare("SELECT * FROM pam_groups")?;
    let before = stmt
        .query_map([], |row| {
            Ok(PamGroup {
                id: row.get::<_, i64>("id")? as u32,
                name: row.get("name")?,
                typ: row.get::<_, String>("typ")?.parse().unwrap(),
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_groups(before).await?;

    // PAM HOSTS
    debug!("Migrating table: pam_hosts");
    let mut stmt = conn.prepare("SELECT * FROM pam_hosts")?;
    let before = stmt
        .query_map([], |row| {
            Ok(PamHost {
                id: row.get("id")?,
                hostname: row.get("hostname")?,
                gid: row.get::<_, i64>("gid")? as u32,
                secret: row.get("secret")?,
                force_mfa: row.get("force_mfa")?,
                local_password_only: row.get("local_password_only")?,
                notes: row.get("notes")?,
                ips: Vec::default(),
                aliases: Vec::default(),
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_hosts(before).await?;

    // PAM HOSTS ALIASES
    debug!("Migrating table: pam_hosts_aliases");
    let mut stmt = conn.prepare("SELECT * FROM pam_hosts_aliases")?;
    let before = stmt
        .query_map([], |row| {
            let id: String = row.get("host_id")?;
            let alias: String = row.get("alias")?;
            Ok((id, alias))
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_hosts_aliases(before).await?;

    // PAM HOSTS IPS
    debug!("Migrating table: pam_hosts_ips");
    let mut stmt = conn.prepare("SELECT * FROM pam_hosts_ips")?;
    let before = stmt
        .query_map([], |row| {
            let id: String = row.get("host_id")?;
            let ip: String = row.get("ip")?;
            Ok((id, ip))
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_hosts_ips(before).await?;

    // PAM USERS
    debug!("Migrating table: pam_users");
    let mut stmt = conn.prepare("SELECT * FROM pam_users")?;
    let before = stmt
        .query_map([], |row| {
            Ok(PamUser {
                id: row.get::<_, i64>("id")? as u32,
                name: row.get("name")?,
                gid: row.get::<_, i64>("gid")? as u32,
                email: row.get("email")?,
                shell: row.get("shell")?,
                home_dir: row.get("home_dir")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_users(before).await?;

    // PAM REL GROUPS USERS
    debug!("Migrating table: pam_rel_groups_users");
    let mut stmt = conn.prepare("SELECT * FROM pam_rel_groups_users")?;
    let before = stmt
        .query_map([], |row| {
            let gid: i64 = row.get("gid")?;
            let uid: i64 = row.get("uid")?;
            let wheel: bool = row.get("wheel")?;
            Ok((gid, uid, wheel))
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::pam_rel_groups_users(before).await?;

    // TOS
    debug!("Migrating table: tos");
    let before = query_sqlite::<ToS>(&conn, "SELECT * FROM tos")?;
    inserts::tos(before).await?;

    // TOS USER ACCEPT
    debug!("Migrating table: tos_user_accept");
    let before = query_sqlite::<ToSUserAccept>(&conn, "SELECT * FROM tos_user_accept")?;
    inserts::tos_user_accept(before).await?;

    // EMAIL JOBS
    debug!("Migrating table: email_jobs");
    let mut stmt = conn.prepare("SELECT * FROM email_jobs")?;
    let before = stmt
        .query_map([], |row| {
            let status = EmailJobStatus::from(row.get::<_, i64>("status")?);
            let filter: EmailJobFilter = row.get::<_, String>("filter")?.parse().unwrap();
            let content_type: EmailContentType =
                row.get::<_, String>("content_type")?.parse().unwrap();

            Ok(EmailJob {
                id: row.get("id")?,
                scheduled: row.get("scheduled")?,
                status,
                updated: row.get("updated")?,
                last_user_ts: row.get("last_user_ts")?,
                filter,
                content_type,
                subject: row.get("subject")?,
                body: row.get("body")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::email_jobs(before).await?;

    // SSH AUTH KEYS
    debug!("Migrating table: ssh_auth_keys");
    let mut stmt = conn.prepare("SELECT * FROM ssh_auth_keys")?;
    let before = stmt
        .query_map([], |row| {
            Ok(AuthorizedKey {
                // type cast is safe because Rauthy controls the input
                pam_uid: row.get::<_, i64>("pam_uid")? as u32,
                ts_added: row.get("ts_added")?,
                expires: row.get("expires")?,
                typ: row.get("typ")?,
                data: row.get("data")?,
                comment: row.get("comment")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::ssh_auth_keys(before).await?;

    // SSH AUTH KEYS USED
    debug!("Migrating table: ssh_auth_keys_used");
    let mut stmt = conn.prepare("SELECT * FROM ssh_auth_keys_used")?;
    let before = stmt
        .query_map([], |row| {
            let used_key_hash = row.get::<_, String>("used_key_hash")?;
            let ts_added = row.get::<_, i64>("ts_added")?;
            Ok((used_key_hash, ts_added))
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::ssh_auth_keys_used(before).await?;

    // ISSUED TOKENS
    debug!("Migrating table: issued_tokens");
    let mut stmt = conn.prepare("SELECT * FROM issued_tokens")?;
    let before = stmt
        .query_map([], |row| {
            Ok(IssuedToken {
                jti: row.get("jti")?,
                user_id: row.get("user_id")?,
                did: row.get("did")?,
                sid: row.get("sid")?,
                exp: row.get("exp")?,
                revoked: row.get("revoked")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::issued_tokens(before).await?;

    // KV NS
    debug!("Migrating table: kv_ns");
    let mut stmt = conn.prepare("SELECT * FROM kv_ns")?;
    let before = stmt
        .query_map([], |row| {
            Ok(KVNamespace {
                ns: row.get("ns")?,
                public: row.get("public")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::kv_ns(before).await?;

    // KV ACCESS
    debug!("Migrating table: kv_access");
    let mut stmt = conn.prepare("SELECT * FROM kv_access")?;
    let before = stmt
        .query_map([], |row| {
            Ok(KVAccess {
                id: row.get("id")?,
                ns: row.get("ns")?,
                secret: row.get("secret")?,
                enabled: row.get("enabled")?,
                name: row.get("name")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::kv_access(before).await?;

    // KV VALUES
    debug!("Migrating table: kv_values");
    let mut stmt = conn.prepare("SELECT * FROM kv_values")?;
    let before = stmt
        .query_map([], |row| {
            Ok(KVValue {
                ns: row.get("ns")?,
                key: row.get("key")?,
                encrypted: row.get("encrypted")?,
                value: row.get("value")?,
            })
        })?
        .map(|r| r.unwrap())
        .collect_vec();
    inserts::kv_values(before).await?;

    // PWD EXP MAILS
    debug!("Migrating table: pwd_exp_mails");
    let before = query_sqlite::<PasswordExpMail>(&conn, "SELECT * FROM pwd_exp_mails")?;
    inserts::pwd_exp_mails(before).await?;

    // USER CONSENTS
    debug!("Migrating table: user_consents");
    let before = query_sqlite::<UserConsent>(&conn, "SELECT * FROM user_consents")?;
    inserts::user_consents(before).await?;

    Ok(())
}

pub async fn migrate_from_postgres() -> Result<(), ErrorResponse> {
    info!("Starting migration from Postgres to another DB");

    let vars = &RauthyConfig::get().vars.database;
    let host = vars
        .migrate_pg_host
        .as_ref()
        .expect("MIGRATE_PG_HOST is not set");
    let user = vars
        .migrate_pg_user
        .as_ref()
        .expect("MIGRATE_PG_USER is not set");
    let password = vars
        .migrate_pg_password
        .as_ref()
        .expect("MIGRATE_PG_PASSWORD is not set");
    let db_name = vars.migrate_pg_db_name.as_ref();
    let pool = DB::connect_postgres(host, vars.migrate_pg_port, user, password, db_name, 1).await?;
    let cl = pool.get().await?;

    // before doing anything, make sure that we are on the same feature version
    let mut rows: Vec<ConfigEntity> =
        DB::pg_query_map_with(&cl, "SELECT * FROM config WHERE id = 'db_version'", &[], 1).await?;
    if rows.is_empty() {
        panic!("The MIGRATE_DB_FROM database is empty or too old");
    }
    let bytes = rows.swap_remove(0).data;
    let version = deserialize::<DbVersion>(&bytes)?.version;
    check_feature_version_migrate(&version);

    // CONFIG
    debug!("Migrating table: config");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM config", &[], 1).await?;
    inserts::config(before).await?;

    // API KEYS
    debug!("Migrating table: api_keys");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM api_keys", &[], 0).await?;
    inserts::api_keys(before).await?;

    // The users table has a FK to auth_providers - the order is important here!
    // AUTH PROVIDERS
    debug!("Migrating table: auth_providers");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM auth_providers", &[], 0).await?;
    inserts::auth_providers(before).await?;

    // AUTH PROVIDER LOGOS
    debug!("Migrating table: auth_provider_logos");
    let before = DB::pg_query_map_with(
        &cl,
        "SELECT auth_provider_id AS id, res, content_type, data, updated FROM auth_provider_logos",
        &[],
        0,
    )
    .await?;
    inserts::auth_provider_logos(before).await?;

    // PICTURES
    debug!("Migrating table: pictures");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM pictures", &[], 0).await?;
    inserts::pictures(before).await?;

    // USERS
    debug!("Migrating table: users");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM users", &[], 2).await?;
    inserts::users(before).await?;

    // The FIDO MDS tables go before the passkeys: the target was already seeded with the
    // embedded dataset, and deleting its entries afterwards would null every migrated
    // `passkeys.aaguid` through `ON DELETE SET NULL`.
    // FIDO MDS METADATA
    debug!("Migrating table: fido_mds_metadata");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM fido_mds_metadata", &[], 0).await?;
    inserts::fido_mds_metadata(before).await?;

    // FIDO MDS CERTS
    debug!("Migrating table: fido_mds_certs");
    let before = DB::pg_query_rows_with(&cl, "SELECT hash, cert_der FROM fido_mds_certs", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let hash: Vec<u8> = row.get("hash");
            let cert_der: Vec<u8> = row.get("cert_der");
            (hash, cert_der)
        })
        .collect::<Vec<_>>();
    inserts::fido_mds_certs(before).await?;

    // FIDO MDS ENTRIES
    debug!("Migrating table: fido_mds_entries");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM fido_mds_entries", &[], 0).await?;
    inserts::fido_mds_entries(before).await?;

    // FIDO MDS ENTRY CERTS
    debug!("Migrating table: fido_mds_entry_certs");
    let before = DB::pg_query_rows_with(
        &cl,
        "SELECT aaguid, cert_hash FROM fido_mds_entry_certs",
        &[],
        0,
    )
    .await?
    .into_iter()
    .map(|row| {
        let aaguid: Vec<u8> = row.get("aaguid");
        let cert_hash: Vec<u8> = row.get("cert_hash");
        (aaguid, cert_hash)
    })
    .collect::<Vec<_>>();
    inserts::fido_mds_entry_certs(before).await?;

    // PASSKEYS
    debug!("Migrating table: passkeys");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM passkeys", &[], 0).await?;
    inserts::passkeys(before).await?;

    // Do not change the order - tables below have FKs to clients
    // CLIENTS
    debug!("Migrating table: clients");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM clients", &[], 2).await?;
    inserts::clients(before).await?;

    // CLIENTS DYN
    debug!("Migrating table: clients_dyn");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM clients_dyn", &[], 0).await?;
    inserts::clients_dyn(before).await?;

    // CLIENT LOGOS
    debug!("Migrating table: client_logos");
    let before = DB::pg_query_map_with(
        &cl,
        "SELECT client_id AS id, res, content_type, data, updated FROM client_logos",
        &[],
        0,
    )
    .await?;
    inserts::client_logos(before).await?;

    // CLIENTS SCIM
    debug!("Migrating table: clients_scim");
    let before = DB::pg_query_rows_with(&cl, "SELECT * FROM clients_scim", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let bearer_token =
                ClientScim::decrypt_bearer_token(row.get::<_, Vec<u8>>("bearer_token"))
                    .expect("Column clients_scim.bearer_token corrupted");
            ClientScim {
                client_id: row.get("client_id"),
                bearer_token,
                base_uri: row.get("base_endpoint"),
                sync_groups: row.get("sync_groups"),
                group_sync_prefix: row.get("group_sync_prefix"),
            }
        })
        .collect::<Vec<_>>();
    inserts::clients_scim(before).await?;

    // GROUPS
    debug!("Migrating table: groups");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM groups", &[], 4).await?;
    inserts::groups(before).await?;

    // JWKS
    debug!("Migrating table: jwks");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM jwks", &[], 8).await?;
    inserts::jwks(before).await?;

    // MAGIC LINKS
    debug!("Migrating table: magic_links");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM magic_links", &[], 0).await?;
    inserts::magic_links(before).await?;

    // ONE TIME PASSWORD
    debug!("Migrating table: one_time_password");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM one_time_password", &[], 0).await?;
    inserts::one_time_password(before).await?;

    // REFRESH TOKENS
    debug!("Migrating table: refresh_tokens");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM refresh_tokens", &[], 0).await?;
    inserts::refresh_tokens(before).await?;

    // ROLES
    debug!("Migrating table: roles");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM roles", &[], 6).await?;
    inserts::roles(before).await?;

    // SCOPES
    debug!("Migrating table: scopes");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM scopes", &[], 0).await?;
    inserts::scopes(before).await?;

    // EVENTS
    debug!("Migrating table: events");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM events", &[], 32).await?;
    inserts::events(before).await?;

    // USER ATTR CONFIG
    debug!("Migrating table: user_attr_config");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM user_attr_config", &[], 0).await?;
    inserts::user_attr_config(before).await?;

    // USER ATTR VALUES
    debug!("Migrating table: user_attr_values");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM user_attr_values", &[], 0).await?;
    inserts::user_attr_values(before).await?;

    // USERS VALUES
    debug!("Migrating table: users_values");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM users_values", &[], 0).await?;
    inserts::users_values(before).await?;

    // USER REVOKE
    debug!("Migrating table: user_revoke");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM user_revoke", &[], 0).await?;
    inserts::user_revoke(before).await?;

    // DEVICES
    debug!("Migrating table: devices");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM devices", &[], 0).await?;
    inserts::devices(before).await?;

    // REFRESH TOKENS DEVICES
    debug!("Migrating table: refresh_tokens_devices");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM refresh_tokens_devices", &[], 0).await?;
    inserts::refresh_tokens_devices(before).await?;

    // SESSIONS
    debug!("Migrating table: sessions");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM sessions", &[], 16).await?;
    inserts::sessions(before).await?;

    // USER LOGIN STATES
    debug!("Migrating table: user_login_states");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM user_login_states", &[], 0).await?;
    inserts::user_login_states(before).await?;

    // LOGIN LOCATIONS
    debug!("Migrating table: login_locations");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM login_locations", &[], 0).await?;
    inserts::login_locations(before).await?;

    // FAILED BACKCHANNEL LOGOUTS
    debug!("Migrating table: failed_backchannel_logouts");
    let before =
        DB::pg_query_map_with(&cl, "SELECT * FROM failed_backchannel_logouts", &[], 0).await?;
    inserts::failed_backchannel_logouts(before).await?;

    // FAILED SCIM TASKS
    debug!("Migrating table: failed_scim_tasks");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM failed_scim_tasks", &[], 0).await?;
    inserts::failed_scim_tasks(before).await?;

    // RECENT PASSWORDS
    debug!("Migrating table: recent_passwords");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM recent_passwords", &[], 0).await?;
    inserts::recent_passwords(before).await?;

    // THEMES
    debug!("Migrating table: themes");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM themes", &[], 0).await?;
    inserts::themes(before).await?;

    // WEBIDS
    debug!("Migrating table: webids");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM webids", &[], 0).await?;
    inserts::webids(before).await?;

    // PAM GROUPS
    debug!("Migrating table: pam_groups");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM pam_groups", &[], 0).await?;
    inserts::pam_groups(before).await?;

    // PAM HOSTS
    debug!("Migrating table: pam_hosts");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM pam_hosts", &[], 0).await?;
    inserts::pam_hosts(before).await?;

    // PAM HOSTS ALIASES
    debug!("Migrating table: pam_hosts_aliases");
    let before = DB::pg_query_rows_with(&cl, "SELECT * FROM pam_hosts_aliases", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let id: String = row.get("host_id");
            let alias: String = row.get("alias");
            (id, alias)
        })
        .collect::<Vec<_>>();
    inserts::pam_hosts_aliases(before).await?;

    // PAM HOSTS IPS
    debug!("Migrating table: pam_hosts_ips");
    let before = DB::pg_query_rows_with(&cl, "SELECT * FROM pam_hosts_ips", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let id: String = row.get("host_id");
            let ip: String = row.get("ip");
            (id, ip)
        })
        .collect::<Vec<_>>();
    inserts::pam_hosts_ips(before).await?;

    // PAM USERS
    debug!("Migrating table: pam_users");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM pam_users", &[], 0).await?;
    inserts::pam_users(before).await?;

    // PAM REL GROUPS USERS
    debug!("Migrating table: pam_rel_groups_users");
    let before = DB::pg_query_rows_with(&cl, "SELECT * FROM pam_rel_groups_users", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let gid: i64 = row.get("gid");
            let uid: i64 = row.get("uid");
            let wheel: bool = row.get("wheel");
            (gid, uid, wheel)
        })
        .collect::<Vec<_>>();
    inserts::pam_rel_groups_users(before).await?;

    // TOS
    debug!("Migrating table: tos");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM tos", &[], 0).await?;
    inserts::tos(before).await?;

    // TOS USER ACCEPT
    debug!("Migrating table: tos_user_accept");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM tos_user_accept", &[], 0).await?;
    inserts::tos_user_accept(before).await?;

    // EMAIL JOBS
    debug!("Migrating table: email_jobs");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM email_jobs", &[], 0).await?;
    inserts::email_jobs(before).await?;

    // SSH AUTH KEYS
    debug!("Migrating table: ssh_auth_keys");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM ssh_auth_keys", &[], 0).await?;
    inserts::ssh_auth_keys(before).await?;

    // SSH AUTH KEYS USED
    debug!("Migrating table: ssh_auth_keys_used");
    let before = DB::pg_query_rows_with(&cl, "SELECT * FROM ssh_auth_keys_used", &[], 0)
        .await?
        .into_iter()
        .map(|row| {
            let used_key_hash: String = row.get("used_key_hash");
            let ts_added: i64 = row.get("ts_added");
            (used_key_hash, ts_added)
        })
        .collect::<Vec<_>>();
    inserts::ssh_auth_keys_used(before).await?;

    // ISSUED TOKENS
    debug!("Migrating table: issued_tokens");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM issued_tokens", &[], 0).await?;
    inserts::issued_tokens(before).await?;

    // KV NS
    debug!("Migrating table: kv_ns");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM kv_ns", &[], 0).await?;
    inserts::kv_ns(before).await?;

    // KV ACCESS
    debug!("Migrating table: kv_access");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM kv_access", &[], 0).await?;
    inserts::kv_access(before).await?;

    // KV VALUES
    debug!("Migrating table: kv_values");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM kv_values", &[], 0).await?;
    inserts::kv_values(before).await?;

    // PWD EXP MAILS
    debug!("Migrating table: pwd_exp_mails");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM pwd_exp_mails", &[], 0).await?;
    inserts::pwd_exp_mails(before).await?;

    // USER CONSENTS
    debug!("Migrating table: user_consents");
    let before = DB::pg_query_map_with(&cl, "SELECT * FROM user_consents", &[], 0).await?;
    inserts::user_consents(before).await?;

    Ok(())
}

/// Makes sure that the given version matches the current app version in major and feature level.
/// Will panic if they don't match.
fn check_feature_version_migrate(version: &semver::Version) {
    let rauthy_version = Version::from_str(RAUTHY_VERSION).unwrap();

    if version.major != rauthy_version.major || version.minor != rauthy_version.minor {
        panic!(
            "MIGRATE_DB_FROM can only be used within the same major and minor version. \
            Only a difference in patch level is allowed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::auth_providers::AuthProviderType;
    use crate::fido_mds::masks::{AttachmentHint, KeyProtection, MdsCertLevel};

    /// #2093: a `hiqlite` to Postgres migration panicked on the first `fido_mds_entries` row.
    #[test]
    fn test_sqlite_fido_mds_entries() {
        let ddl = include_str!("../../../../migrations/hiqlite/35_fido_mds.sql")
            .split(';')
            .find(|stmt| {
                stmt.trim_start()
                    .starts_with("CREATE TABLE fido_mds_entries")
            })
            .unwrap();
        let conn = hiqlite::rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(ddl).unwrap();
        conn.execute(
            "INSERT INTO fido_mds_entries VALUES (?1, 'Test Key', 20, 2, 1, 4)",
            [vec![7u8; 16]],
        )
        .unwrap();

        let entries = sqlite_fido_mds_entries(&conn).unwrap();

        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.aaguid, vec![7u8; 16]);
        assert_eq!(entry.description, "Test Key");
        assert!(entry.key_protection.contains(KeyProtection::Hardware));
        assert!(entry.key_protection.contains(KeyProtection::SecureElement));
        assert!(!entry.key_protection.contains(KeyProtection::Software));
        assert!(entry.attachment_hint.contains(AttachmentHint::Internal));
        assert_eq!(entry.cert_level, MdsCertLevel::L2);
    }

    /// `MIGRATE_DB_FROM` reads every provider of a `hiqlite` database by column name, and a row
    /// it cannot read aborts the whole migration. An Apple provider and a provider without a
    /// userinfo endpoint (migrations 41 and 42) must both come through.
    #[test]
    fn test_sqlite_auth_providers_apple() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../migrations/hiqlite");
        let mut files = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        files.sort_by_key(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.split('_').next().unwrap().parse::<u32>().unwrap()
        });
        let conn = hiqlite::rusqlite::Connection::open_in_memory().unwrap();
        for file in files {
            conn.execute_batch(&std::fs::read_to_string(file).unwrap())
                .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO auth_providers (id, enabled, name, typ, issuer, authorization_endpoint, \
            token_endpoint, client_id, secret, scope, use_pkce, apple_team_id, apple_key_id) \
            VALUES ('apple', 1, 'Apple', 'apple', 'https://appleid.apple.com', \
            'https://appleid.apple.com/auth/authorize', 'https://appleid.apple.com/auth/token', \
            'com.example.web', x'0102', 'name+email', 0, 'TEAMID0001', 'KEYID00001'); \
            INSERT INTO auth_providers (id, enabled, name, typ, issuer, authorization_endpoint, \
            token_endpoint, client_id, scope, use_pkce, userinfo_endpoint) \
            VALUES ('oidc', 1, 'OIDC', 'oidc', 'https://idp.example', \
            'https://idp.example/authorize', 'https://idp.example/token', 'rauthy', 'openid', 1, \
            'https://idp.example/userinfo');",
        )
        .unwrap();

        let mut providers =
            query_sqlite::<AuthProvider>(&conn, "SELECT * FROM auth_providers").unwrap();
        providers.sort_by(|a, b| a.id.cmp(&b.id));

        assert_eq!(providers.len(), 2);
        let apple = &providers[0];
        assert_eq!(apple.typ, AuthProviderType::Apple);
        assert_eq!(apple.apple_team_id.as_deref(), Some("TEAMID0001"));
        assert_eq!(apple.apple_key_id.as_deref(), Some("KEYID00001"));
        assert_eq!(apple.secret.as_deref(), Some([1u8, 2].as_slice()));
        assert_eq!(apple.userinfo_endpoint, None);
        let oidc = &providers[1];
        assert_eq!(oidc.typ, AuthProviderType::OIDC);
        assert_eq!(
            oidc.userinfo_endpoint.as_deref(),
            Some("https://idp.example/userinfo")
        );
        assert_eq!(oidc.apple_team_id, None);
        assert_eq!(oidc.apple_key_id, None);
    }
}
