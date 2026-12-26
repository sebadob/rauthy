use crate::database::{Cache, DB};
use crate::entity::auth_providers::ProviderMfaLogin;
use crate::entity::clients_dyn::ClientDyn;
use crate::entity::clients_scim::ClientScim;
use crate::entity::consent_sources::ConsentSource;
use crate::entity::jwk::JwkKeyPairAlg;
use crate::entity::logos::LogoRes;
use crate::entity::refresh_tokens::PgDeletedJtis;
use crate::entity::scopes::Scope;
use crate::entity::user_consents::SQL_CONSENT_DELETE_BY_CLIENT;
use crate::entity::users::User;
use crate::http_client::fetch_bounded;
use crate::rauthy_config::{RauthyConfig, VarsConsent, VarsEphemeralClients};
use actix_web::HttpRequest;
use actix_web::http::header;
use actix_web::http::header::{HeaderName, HeaderValue};
use chrono::Utc;
use cryptr::{EncKeys, EncValue, utils};
use deadpool_postgres::GenericClient;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use rauthy_api_types::clients::{
    ClientResponse, DynamicClientRequest, DynamicClientResponse, EphemeralClientRequest,
    NewClientRequest, ScimClientRequestResponse,
};
use rauthy_api_types::oidc::GrantType;
#[cfg(debug_assertions)]
use rauthy_common::constants::RAUTHY_VERSION;
use rauthy_common::constants::{
    CACHE_TTL_APP, CACHE_TTL_CLIENT_DASHBOARD, IDX_CLIENT_DASHBOARD, SECRET_LEN_CLIENTS,
};
use rauthy_common::is_hiqlite;
use rauthy_common::utils::{csv_remove, get_rand, real_ip_from_req};
use rauthy_common::validation::validate_redirect_uri;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::min;
use std::collections::HashSet;
use std::fmt::{Debug, Formatter, Write};
use std::net::IpAddr;
use std::str::FromStr;
use tracing::{debug, error, trace, warn};
use utoipa::ToSchema;
use validator::Validate;
use zeroize::Zeroize;

pub const SQL_INSERT: &str = r"
INSERT INTO clients (id, name, enabled, confidential, secret, secret_kid, redirect_uris,
post_logout_redirect_uris, allowed_origins, flows_enabled, access_token_alg, id_token_alg,
auth_code_lifetime, access_token_lifetime, scopes, default_scopes, challenge, force_mfa,
client_uri, contacts, backchannel_logout_uri, restrict_group_prefix, allowed_resources,
default_aud, created_micros, consent)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
$18, $19, $20, $21, $22, $23, $24, $25, $26)";

static SQL_SAVE: &str = r"
UPDATE clients
SET name = $1, enabled = $2, confidential = $3, secret = $4, secret_kid = $5, redirect_uris = $6,
    post_logout_redirect_uris = $7, allowed_origins = $8, flows_enabled = $9, access_token_alg = $10,
    id_token_alg = $11, auth_code_lifetime = $12, access_token_lifetime = $13, scopes = $14,
    default_scopes = $15, challenge = $16, force_mfa= $17, client_uri = $18, contacts = $19,
    backchannel_logout_uri = $20, restrict_group_prefix = $21, claims = $22,
    claims_at_root = $23, allowed_resources = $24, default_aud = $25, consent = $26,
    actor_same_client = $27
WHERE id = $28";

/// # OIDC Client
///
/// A few values here are saved as CSV Strings instead of having foreign keys and links to other
/// tables.
/// All deleting and modifying operations are a bit more expensive this way, but we gain a lot of
/// performance, when we do reads on clients, which we do most of the time.
///
/// `*_lifetime` values are meant to be in seconds.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize, FromRow, FromPgRow)]
pub struct Client {
    pub id: String,
    pub name: Option<String>,
    pub enabled: bool,
    pub confidential: bool,
    pub secret: Option<Vec<u8>>,
    pub secret_kid: Option<String>,
    pub redirect_uris: String,
    pub post_logout_redirect_uris: Option<String>,
    pub allowed_origins: Option<String>,
    pub flows_enabled: String,
    // Currently supported Algorithms: RS 256, 384, 512, EdDSA and ML-DSA-44 / 65
    pub access_token_alg: String,
    // Currently supported Algorithms: RS 256, 384, 512, EdDSA and ML-DSA-44 / 65
    pub id_token_alg: String,
    pub auth_code_lifetime: i32,
    pub access_token_lifetime: i32,
    pub scopes: String,
    pub default_scopes: String,
    pub challenge: Option<String>,
    pub force_mfa: bool,
    pub client_uri: Option<String>,
    pub contacts: Option<String>,
    pub backchannel_logout_uri: Option<String>,
    pub restrict_group_prefix: Option<String>,
    // Admin-defined custom claims, serialized JSON object. We don't store
    // `serde_json::Value` directly, because it might produce a
    // `Bincode: Serde(AnyNotSupported)`. Emitted into `client_credentials`
    // tokens; see `TokenSet::build_access_token`.
    pub claims: Option<Vec<u8>>,
    // When `true`, `claims` are emitted at the token root (flattened) instead of
    // nested under `custom`, guarded by `validate_no_reserved_collision()`.
    pub claims_at_root: bool,
    /// RFC 8707 allow-list of resource indicators this client may request (CSV).
    pub allowed_resources: Option<String>,
    /// Audiences always added to this client's tokens, independent of any request (CSV).
    pub default_aud: Option<String>,
    /// Creation time of this client, never changed afterward. Tells a client apart from a
    /// deleted one with the same `id`, everything issued to a client carries a copy of it.
    /// Micros, because a client may be deleted and recreated within the same second.
    /// `None` for clients created before this field existed.
    pub created_micros: Option<i64>,
    /// Consent source: `local` or an `https://` URL, at most 1024 bytes. A
    /// `[[consent.sources]]` entry for the requested `resource` takes precedence over this
    /// value. `None` or an invalid value falls back to `local`, see [`Client::consent_source`].
    #[serde(default)]
    pub consent: Option<String>,
    /// RFC 8693: an `actor_token` in a token exchange must have been issued to this client.
    #[serde(default)]
    pub actor_same_client: bool,
}

impl Debug for Client {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Client {{ id: {}, name: {:?}, endabled: {}, confidential: {}, secret: <hidden>, \
        redirect_uris: {}, post_logout_redirect_uris: {:?}, allowed_origins: {:?}, \
        flows_enabled: {}, access_token_alg: {}, id_token_alg: {}, auth_code_lifetime: {}, \
        access_token_lifetime: {}, scopes: {}, default_scopes: {}, challenge: {:?}, force_mfa: {}, \
        client_uri: {:?}, contacts: {:?}, backchannel_logout_uri: {:?}, restrict_group_prefix: {:?}, \
        claims: {:?}, claims_at_root: {}, allowed_resources: {:?}, default_aud: {:?}, \
        created_micros: {:?}, consent: {:?}, actor_same_client: {} }}",
            self.id,
            self.name,
            self.enabled,
            self.confidential,
            self.redirect_uris,
            self.post_logout_redirect_uris,
            self.allowed_origins,
            self.flows_enabled,
            self.access_token_alg,
            self.id_token_alg,
            self.auth_code_lifetime,
            self.access_token_lifetime,
            self.scopes,
            self.default_scopes,
            self.challenge,
            self.force_mfa,
            self.client_uri,
            self.contacts,
            self.backchannel_logout_uri,
            self.restrict_group_prefix,
            self.claims.as_deref().map(String::from_utf8_lossy),
            self.claims_at_root,
            self.allowed_resources,
            self.default_aud,
            self.created_micros,
            self.consent,
            self.actor_same_client,
        )
    }
}

// CRUD
impl Client {
    pub async fn count() -> Result<i64, ErrorResponse> {
        let client = DB::hql();
        let sql = sql!("SELECT COUNT(*) AS count FROM clients");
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

    #[inline]
    #[must_use]
    pub fn cache_idx(id: &str) -> String {
        format!("client_{id}")
    }

    // have less cloning
    pub async fn create(mut client_req: NewClientRequest) -> Result<Self, ErrorResponse> {
        let kid = if client_req.confidential {
            let (_cleartext, enc) = Self::generate_new_secret()?;
            client_req.secret = Some(enc);
            Some(EncKeys::get_static().enc_key_active.clone())
        } else {
            None
        };
        let mut client = Client::try_from(client_req)?;
        client.secret_kid = kid;
        client.created_micros = Some(Utc::now().timestamp_micros());

        if is_hiqlite() {
            DB::hql()
                .execute(
                    SQL_INSERT,
                    params!(
                        &client.id,
                        &client.name,
                        client.enabled,
                        client.confidential,
                        &client.secret,
                        &client.secret_kid,
                        &client.redirect_uris,
                        &client.post_logout_redirect_uris,
                        &client.allowed_origins,
                        &client.flows_enabled,
                        &client.access_token_alg,
                        &client.id_token_alg,
                        client.auth_code_lifetime,
                        client.access_token_lifetime,
                        &client.scopes,
                        &client.default_scopes,
                        &client.challenge,
                        client.force_mfa,
                        &client.client_uri,
                        &client.contacts,
                        &client.backchannel_logout_uri,
                        &client.restrict_group_prefix,
                        &client.allowed_resources,
                        &client.default_aud,
                        client.created_micros,
                        &client.consent
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                SQL_INSERT,
                &[
                    &client.id,
                    &client.name,
                    &client.enabled,
                    &client.confidential,
                    &client.secret,
                    &client.secret_kid,
                    &client.redirect_uris,
                    &client.post_logout_redirect_uris,
                    &client.allowed_origins,
                    &client.flows_enabled,
                    &client.access_token_alg,
                    &client.id_token_alg,
                    &client.auth_code_lifetime,
                    &client.access_token_lifetime,
                    &client.scopes,
                    &client.default_scopes,
                    &client.challenge,
                    &client.force_mfa,
                    &client.client_uri,
                    &client.contacts,
                    &client.backchannel_logout_uri,
                    &client.restrict_group_prefix,
                    &client.allowed_resources,
                    &client.default_aud,
                    &client.created_micros,
                    &client.consent,
                ],
            )
            .await?;
        }
        Self::delete_cache_for(&client.id).await?;

        Ok(client)
    }

    pub async fn create_dynamic(
        client_req: DynamicClientRequest,
        origin_header: Option<String>,
    ) -> Result<DynamicClientResponse, ErrorResponse> {
        let token_endpoint_auth_method = client_req
            .token_endpoint_auth_method
            .clone()
            .unwrap_or_else(|| "client_secret_basic".to_string());

        let mut client = Self::try_from_dyn_reg(client_req, origin_header)?;
        client.created_micros = Some(Utc::now().timestamp_micros());

        let created = Utc::now().timestamp();
        let (_secret_plain, registration_token) = Self::generate_new_secret()?;

        let sql_2 = sql!(
            r"
INSERT INTO
clients_dyn (id, created, registration_token, token_endpoint_auth_method)
VALUES ($1, $2, $3, $4)"
        );

        if is_hiqlite() {
            DB::hql()
                .txn([
                    (
                        SQL_INSERT,
                        params!(
                            &client.id,
                            &client.name,
                            client.enabled,
                            client.confidential,
                            &client.secret,
                            &client.secret_kid,
                            &client.redirect_uris,
                            &client.post_logout_redirect_uris,
                            &client.allowed_origins,
                            &client.flows_enabled,
                            &client.access_token_alg,
                            &client.id_token_alg,
                            client.auth_code_lifetime,
                            client.access_token_lifetime,
                            &client.scopes,
                            &client.default_scopes,
                            &client.challenge,
                            client.force_mfa,
                            &client.client_uri,
                            &client.contacts,
                            &client.backchannel_logout_uri,
                            &client.restrict_group_prefix,
                            &client.allowed_resources,
                            &client.default_aud,
                            client.created_micros,
                            &client.consent
                        ),
                    ),
                    (
                        sql_2,
                        params!(
                            client.id.clone(),
                            created,
                            registration_token.clone(),
                            token_endpoint_auth_method.clone()
                        ),
                    ),
                ])
                .await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            DB::pg_txn_append(
                &txn,
                SQL_INSERT,
                &[
                    &client.id,
                    &client.name,
                    &client.enabled,
                    &client.confidential,
                    &client.secret,
                    &client.secret_kid,
                    &client.redirect_uris,
                    &client.post_logout_redirect_uris,
                    &client.allowed_origins,
                    &client.flows_enabled,
                    &client.access_token_alg,
                    &client.id_token_alg,
                    &client.auth_code_lifetime,
                    &client.access_token_lifetime,
                    &client.scopes,
                    &client.default_scopes,
                    &client.challenge,
                    &client.force_mfa,
                    &client.client_uri,
                    &client.contacts,
                    &client.backchannel_logout_uri,
                    &client.restrict_group_prefix,
                    &client.allowed_resources,
                    &client.default_aud,
                    &client.created_micros,
                    &client.consent,
                ],
            )
            .await?;
            DB::pg_txn_append(
                &txn,
                sql_2,
                &[
                    &client.id,
                    &created,
                    &registration_token,
                    &token_endpoint_auth_method,
                ],
            )
            .await?;

            txn.commit().await?;
        }
        Self::delete_cache_for(&client.id).await?;

        let client_dyn = ClientDyn {
            id: client.id.clone(),
            created,
            last_used: None,
            registration_token,
            token_endpoint_auth_method,
        };

        client.into_dynamic_client_response(client_dyn, true)
    }

    /// Deletes the client with its refresh tokens and user consents, with `consent.enable` also
    /// all legacy refresh tokens (`client_id` NULL) of all users, and revokes the access tokens
    /// of the deleted refresh tokens.
    pub async fn delete(&self) -> Result<(), ErrorResponse> {
        #[cfg(debug_assertions)]
        if !RAUTHY_VERSION.starts_with("0.37.") && !RAUTHY_VERSION.starts_with("0.38.") {
            todo!(
                "Remove legacy refresh tokens (`client_id` NULL) as a whole: delete them with a \
                migration, then drop the cleanup in Client::delete() and their acceptance in \
                validate_and_refresh_token() and RefreshToken::is_for_client()"
            );
        }

        self.delete_cache().await?;

        let drop_legacy = RauthyConfig::get().vars.consent.enable;
        if is_hiqlite() {
            let stmts = hql_delete_statements(drop_legacy)
                .into_iter()
                .map(|(sql, binds_id)| {
                    if binds_id {
                        (sql, params!(self.id.as_str()))
                    } else {
                        (sql, params!())
                    }
                })
                .collect::<Vec<_>>();
            for res in DB::hql().txn(stmts).await? {
                res?;
            }
        } else {
            let mut cl = DB::pg().await?;
            // read committed, like `UserConsent::revoke`, whose lock order this follows
            let txn = cl
                .build_transaction()
                .isolation_level(tokio_postgres::IsolationLevel::ReadCommitted)
                .start()
                .await?;
            let mut jtis = PgDeletedJtis::default();
            for (sql, binds_id) in pg_delete_statements(drop_legacy) {
                if binds_id {
                    jtis.delete(&txn, sql, &[&self.id]).await?;
                } else {
                    jtis.delete(&txn, sql, &[]).await?;
                }
            }
            jtis.revoke(&txn).await?;
            txn.commit().await?;
        }

        self.delete_cached_secrets().await?;
        // `clients_dyn` cascades in the database
        let dyn_client = if self.is_dynamic() {
            Some((Cache::App, Some(ClientDyn::get_cache_entry(&self.id))))
        } else {
            None
        };
        DB::cache_delete_delayed(
            [
                (Cache::App, Some(Self::cache_idx(&self.id))),
                (Cache::App, Some(IDX_CLIENT_DASHBOARD.to_string())),
            ]
            .into_iter()
            .chain(dyn_client),
        )
        .await?;

        Ok(())
    }

    pub async fn delete_cache(&self) -> Result<(), ErrorResponse> {
        // The dashboard list is derived from client rows, so every per-client eviction drops it.
        DB::cache_delete_delayed([
            (Cache::App, Some(Self::cache_idx(&self.id))),
            (Cache::App, Some(IDX_CLIENT_DASHBOARD.to_string())),
        ])
        .await?;
        Ok(())
    }

    pub async fn delete_cache_for(id: &str) -> Result<(), ErrorResponse> {
        DB::cache_delete_delayed([
            (Cache::App, Some(Self::cache_idx(id))),
            (Cache::App, Some(IDX_CLIENT_DASHBOARD.to_string())),
        ])
        .await?;
        Ok(())
    }

    // Returns a client by id without its secret.
    pub async fn find(id: String) -> Result<Self, ErrorResponse> {
        if let Some(slf) = DB::hql().get(Cache::App, Self::cache_idx(&id)).await? {
            return Ok(slf);
        }

        let sql = sql_map!(Client, "SELECT * FROM clients WHERE id = $1");
        let slf: Self = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id)).await?
        } else {
            DB::pg_query_one(sql, &[&id]).await?
        };

        DB::hql()
            .put(Cache::App, Self::cache_idx(&slf.id), &slf, CACHE_TTL_APP)
            .await?;

        Ok(slf)
    }

    pub async fn find_all() -> Result<Vec<Self>, ErrorResponse> {
        let sql = sql_map!(Client, "SELECT * FROM clients");
        let clients = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 2).await?
        };

        Ok(clients)
    }

    /// Finds all clients that match an entry in `ids` and have a configured
    /// `backchannel_logout_uri`.
    pub async fn find_all_bcl(ids: &[&str]) -> Result<Vec<Self>, ErrorResponse> {
        // Unfortunately, we cannot build the `IN` value upfront and use prepared statements,
        // which is why we will filter on the client side for now.
        // The
        let sql = sql_map!(
            Client,
            "SELECT * FROM clients WHERE backchannel_logout_uri IS NOT NULL"
        );
        let clients = if is_hiqlite() {
            DB::hql().query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 0).await?
        }
        .into_iter()
        .filter(|c: &Self| ids.contains(&c.id.as_str()))
        .collect::<Vec<_>>();

        debug!(
            "Found {} clients with configured backchannel_logout_uri",
            clients.len()
        );

        Ok(clients)
    }

    /// Returns all registered `client_uri`s to be used during `USER_REG_OPEN_REDIRECT` checks.
    pub async fn find_all_client_uris() -> Result<Vec<String>, ErrorResponse> {
        let sql = sql!("SELECT client_uri FROM clients WHERE client_uri IS NOT NULL");
        let uris = if is_hiqlite() {
            DB::hql()
                .query_raw(sql, params!())
                .await?
                .into_iter()
                .map(|mut r| r.get::<String>("client_uri"))
                .collect::<Vec<_>>()
        } else {
            DB::pg_query_rows(sql, &[], 2)
                .await?
                .into_iter()
                .map(|r| r.get::<_, String>("client_uri"))
                .collect::<Vec<_>>()
        };

        Ok(uris)
    }

    /// Accepts either a pre-registered client_id or a URL as such.
    /// If allowed, it will dynamically build an ephemeral client and cache it, it the client_id
    /// is a URL. Otherwise, it will do a classic fetch from the database.
    /// This function should be used in places where we would possibly accept an ephemeral client.
    pub async fn find_maybe_ephemeral(id: String) -> Result<Self, ErrorResponse> {
        if !RauthyConfig::get().vars.ephemeral_clients.enable || Url::from_str(&id).is_err() {
            return Self::find(id).await;
        }

        if let Some(slf) = DB::hql().get(Cache::ClientEphemeral, id.clone()).await? {
            return Ok(slf);
        }

        let slf = Self::ephemeral_from_url(&id).await?;

        DB::hql()
            .put(
                Cache::ClientEphemeral,
                id,
                &slf,
                Some(
                    RauthyConfig::get()
                        .vars
                        .ephemeral_clients
                        .cache_lifetime
                        .as_secs() as i64,
                ),
            )
            .await?;

        Ok(slf)
    }

    /// This is an expensive query using `LIKE`, only use when necessary.
    pub async fn find_with_scope(scope_name: &str) -> Result<Vec<Self>, ErrorResponse> {
        let like = format!("%{scope_name}%");
        let sql = sql_map!(
            Client,
            r"
SELECT * FROM clients WHERE scopes LIKE $1 OR default_scopes LIKE $1"
        );

        let mut clients: Vec<Self> = if is_hiqlite() {
            DB::hql().query_map(sql, params!(like)).await?
        } else {
            DB::pg_query(sql, &[&like], 0).await?
        };
        // LIKE matches substrings - keep only real members
        clients.retain(|c| {
            c.scopes
                .split(',')
                .chain(c.default_scopes.split(','))
                .any(|s| s == scope_name)
        });

        Ok(clients)
    }

    pub fn save_txn_append(&self, txn: &mut Vec<(&str, Params)>) {
        let allowed_origins = self.allowed_origins.clone().filter(|o| !o.is_empty());
        let contacts = self.contacts.clone().filter(|c| !c.is_empty());
        let post_logout_redirect_uris = self
            .post_logout_redirect_uris
            .clone()
            .filter(|uris| !uris.is_empty());
        let backchannel_logout_uri = self
            .backchannel_logout_uri
            .clone()
            .filter(|uri| !uri.is_empty());
        let allowed_resources = self.allowed_resources.clone().filter(|r| !r.is_empty());
        let default_aud = self.default_aud.clone().filter(|a| !a.is_empty());

        txn.push((
            SQL_SAVE,
            params!(
                &self.name,
                self.enabled,
                self.confidential,
                &self.secret,
                &self.secret_kid,
                &self.redirect_uris,
                post_logout_redirect_uris,
                allowed_origins,
                &self.flows_enabled,
                &self.access_token_alg,
                &self.id_token_alg,
                self.auth_code_lifetime,
                self.access_token_lifetime,
                &self.scopes,
                &self.default_scopes,
                &self.challenge,
                self.force_mfa,
                &self.client_uri,
                contacts,
                backchannel_logout_uri,
                &self.restrict_group_prefix,
                &self.claims,
                self.claims_at_root,
                allowed_resources,
                default_aud,
                &self.consent,
                self.actor_same_client,
                &self.id
            ),
        ));
    }

    pub async fn save_txn(
        &self,
        txn: &deadpool_postgres::Transaction<'_>,
    ) -> Result<(), ErrorResponse> {
        let allowed_origins = self.allowed_origins.clone().filter(|o| !o.is_empty());
        let contacts = self.contacts.clone().filter(|c| !c.is_empty());
        let post_logout_redirect_uris = self
            .post_logout_redirect_uris
            .clone()
            .filter(|uris| !uris.is_empty());
        let backchannel_logout_uri = self
            .backchannel_logout_uri
            .clone()
            .filter(|uri| !uri.is_empty());
        let allowed_resources = self.allowed_resources.clone().filter(|r| !r.is_empty());
        let default_aud = self.default_aud.clone().filter(|a| !a.is_empty());

        DB::pg_txn_append(
            txn,
            SQL_SAVE,
            &[
                &self.name,
                &self.enabled,
                &self.confidential,
                &self.secret,
                &self.secret_kid,
                &self.redirect_uris,
                &post_logout_redirect_uris,
                &allowed_origins,
                &self.flows_enabled,
                &self.access_token_alg,
                &self.id_token_alg,
                &self.auth_code_lifetime,
                &self.access_token_lifetime,
                &self.scopes,
                &self.default_scopes,
                &self.challenge,
                &self.force_mfa,
                &self.client_uri,
                &contacts,
                &backchannel_logout_uri,
                &self.restrict_group_prefix,
                &self.claims,
                &self.claims_at_root,
                &allowed_resources,
                &default_aud,
                &self.consent,
                &self.actor_same_client,
                &self.id,
            ],
        )
        .await?;

        Ok(())
    }

    pub async fn save(&self) -> Result<(), ErrorResponse> {
        let allowed_origins = self.allowed_origins.clone().filter(|o| !o.is_empty());
        let contacts = self.contacts.clone().filter(|c| !c.is_empty());
        let post_logout_redirect_uris = self
            .post_logout_redirect_uris
            .clone()
            .filter(|uris| !uris.is_empty());
        let backchannel_logout_uri = self
            .backchannel_logout_uri
            .clone()
            .filter(|uri| !uri.is_empty());
        let allowed_resources = self.allowed_resources.clone().filter(|r| !r.is_empty());
        let default_aud = self.default_aud.clone().filter(|a| !a.is_empty());

        if is_hiqlite() {
            DB::hql()
                .execute(
                    SQL_SAVE,
                    params!(
                        self.name.clone(),
                        self.enabled,
                        self.confidential,
                        self.secret.clone(),
                        self.secret_kid.clone(),
                        self.redirect_uris.clone(),
                        post_logout_redirect_uris,
                        allowed_origins,
                        self.flows_enabled.clone(),
                        self.access_token_alg.clone(),
                        self.id_token_alg.clone(),
                        self.auth_code_lifetime,
                        self.access_token_lifetime,
                        self.scopes.clone(),
                        self.default_scopes.clone(),
                        self.challenge.clone(),
                        self.force_mfa,
                        self.client_uri.clone(),
                        contacts,
                        backchannel_logout_uri,
                        &self.restrict_group_prefix,
                        &self.claims,
                        self.claims_at_root,
                        allowed_resources,
                        default_aud,
                        &self.consent,
                        self.actor_same_client,
                        self.id.clone()
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                SQL_SAVE,
                &[
                    &self.name,
                    &self.enabled,
                    &self.confidential,
                    &self.secret,
                    &self.secret_kid,
                    &self.redirect_uris,
                    &post_logout_redirect_uris,
                    &allowed_origins,
                    &self.flows_enabled,
                    &self.access_token_alg,
                    &self.id_token_alg,
                    &self.auth_code_lifetime,
                    &self.access_token_lifetime,
                    &self.scopes,
                    &self.default_scopes,
                    &self.challenge,
                    &self.force_mfa,
                    &self.client_uri,
                    &contacts,
                    &backchannel_logout_uri,
                    &self.restrict_group_prefix,
                    &self.claims,
                    &self.claims_at_root,
                    &allowed_resources,
                    &default_aud,
                    &self.consent,
                    &self.actor_same_client,
                    &self.id,
                ],
            )
            .await?;
        }
        // `self` may be stale, e.g. from before a delete and recreate of the same id
        self.delete_cache().await?;

        Ok(())
    }

    /// Atomically migrates the encrypted secret to a new key, but only while the row still
    /// uses `old_kid`. Returns `true` when the update applied, `false` when the secret was
    /// changed concurrently (then the migration must not clobber it). Used by the encryption
    /// key migration (`service::encryption::migrate_encryption_alg`).
    pub async fn update_secret_migrated(
        &self,
        secret: Vec<u8>,
        new_kid: String,
        old_kid: &str,
    ) -> Result<bool, ErrorResponse> {
        let sql = sql!(
            r"
UPDATE clients
SET secret = $1, secret_kid = $2
WHERE id = $3 AND (secret_kid = $4 OR secret_kid IS NULL)"
        );

        let rows_affected = if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(secret, new_kid, self.id.clone(), old_kid))
                .await?
        } else {
            DB::pg_execute(sql, &[&secret, &new_kid, &self.id, &old_kid]).await?
        };

        Ok(rows_affected == 1)
    }

    pub async fn update_dynamic(
        client_req: DynamicClientRequest,
        mut client_dyn: ClientDyn,
    ) -> Result<DynamicClientResponse, ErrorResponse> {
        let token_endpoint_auth_method = client_req
            .token_endpoint_auth_method
            .clone()
            .unwrap_or_else(|| "client_secret_basic".to_string());

        let current = Self::find(client_dyn.id.clone()).await?;
        if !current.is_dynamic() {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Invalid request for non-dynamic client",
            ));
        }

        // RFC 7592 §2.2: a client without permission to update its record gets a 403.
        // An admin disabled this client, so its registration must not be modified anymore.
        if !current.enabled {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Client is disabled",
            ));
        }

        current.ensure_dyn_grant_types_allowed(&client_req.grant_types)?;

        let mut new_client = Self::try_from_dyn_reg(client_req, None)?;
        new_client.keep_admin_set_values(current);

        client_dyn.token_endpoint_auth_method = token_endpoint_auth_method;
        client_dyn.last_used = Some(Utc::now().timestamp());

        if RauthyConfig::get().vars.dynamic_clients.secret_auto_rotate {
            let (_secret_plain, registration_token) = Client::generate_new_secret()?;
            client_dyn.registration_token = registration_token;
        }

        let sql = sql!(
            r"
UPDATE clients_dyn
SET registration_token = $1, token_endpoint_auth_method = $2, last_used = $3
WHERE id = $4"
        );

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(2);
            new_client.save_txn_append(&mut txn);
            txn.push((
                sql,
                params!(
                    client_dyn.registration_token.clone(),
                    client_dyn.token_endpoint_auth_method.clone(),
                    client_dyn.last_used,
                    client_dyn.id.clone()
                ),
            ));

            DB::hql().txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            new_client.save_txn(&txn).await?;

            DB::pg_txn_append(
                &txn,
                sql,
                &[
                    &client_dyn.registration_token,
                    &client_dyn.token_endpoint_auth_method,
                    &client_dyn.last_used,
                    &client_dyn.id,
                ],
            )
            .await?;

            txn.commit().await?;
        }

        new_client.delete_cache().await?;
        let ttl = RauthyConfig::get()
            .vars
            .dynamic_clients
            .rate_limit_reg
            .as_secs() as i64;
        DB::hql()
            .put(
                Cache::ClientDynamic,
                ClientDyn::get_cache_entry(&client_dyn.id),
                &client_dyn,
                Some(ttl),
            )
            .await?;

        new_client.into_dynamic_client_response(
            client_dyn,
            RauthyConfig::get().vars.dynamic_clients.secret_auto_rotate,
        )
    }

    pub async fn cache_current_secret(
        &self,
        cache_current_hours: Option<u8>,
    ) -> Result<(), ErrorResponse> {
        if let Some(hours) = cache_current_hours
            && let Some(plain) = self.get_secret_cleartext()?
        {
            let ttl = i64::from(hours);
            // Remember the secret under the client id as well, so that `delete()` can remove it.
            // Otherwise, it would authenticate a client recreated with the same id.
            let idx = Self::cached_secrets_idx(&self.id);
            let now = Utc::now().timestamp();
            let (exp, mut secrets) = DB::hql()
                .get::<_, _, (i64, Vec<String>)>(Cache::ClientSecret, idx.clone())
                .await?
                .unwrap_or_default();
            let exp = exp.max(now + ttl);
            secrets.push(plain.clone());
            DB::hql()
                .put(Cache::ClientSecret, idx, &(exp, secrets), Some(exp - now))
                .await?;

            // The original idea was to save secrets hashed. However, since the secrets are used as
            // a key, the HashMap inside the `hiqlite` cache handler will take care of this for us,
            // to they could not be read from memory at runtime.
            DB::hql()
                .put_bytes(
                    Cache::ClientSecret,
                    plain,
                    self.id.as_bytes().to_vec(),
                    Some(ttl),
                )
                .await?;
        }
        Ok(())
    }

    /// Deletes all secrets cached for this client by `cache_current_secret()`.
    async fn delete_cached_secrets(&self) -> Result<(), ErrorResponse> {
        let idx = Self::cached_secrets_idx(&self.id);
        if let Some((_, secrets)) = DB::hql()
            .get::<_, _, (i64, Vec<String>)>(Cache::ClientSecret, idx.clone())
            .await?
        {
            for secret in secrets {
                DB::hql().delete(Cache::ClientSecret, secret).await?;
            }
            DB::hql().delete(Cache::ClientSecret, idx).await?;
        }
        Ok(())
    }

    /// Generated secrets are alphanumeric, so this key never collides with a cached secret.
    #[inline]
    fn cached_secrets_idx(id: &str) -> String {
        format!("client:{id}")
    }

    pub async fn validate_cached_secret(
        client_id: &str,
        secret: &str,
    ) -> Result<(), ErrorResponse> {
        match DB::hql().get_bytes(Cache::ClientSecret, secret).await? {
            None => {
                debug!("No cached secret found for client {client_id}");
                Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "client_secret does not exist or is invalid",
                ))
            }
            Some(bytes) => {
                if bytes == client_id.as_bytes() {
                    debug!("Matching cached client_secret for {client_id}");
                    Ok(())
                } else {
                    debug!("Found cached client_secret, but for a different client.");
                    Err(ErrorResponse::new(
                        ErrorResponseType::Unauthorized,
                        "client_secret does not exist or is invalid",
                    ))
                }
            }
        }
    }
}

impl Client {
    #[must_use]
    pub fn allow_refresh_token(&self) -> bool {
        self.is_flow_enabled(GrantType::RefreshToken)
    }

    pub fn delete_scope(&mut self, scope: &str) {
        self.scopes = csv_remove(&self.scopes, scope);
        self.default_scopes = csv_remove(&self.default_scopes, scope);
    }

    /// Generates a new random 64 character long client secret and returns the cleartext and
    /// encrypted version
    /// # Panics
    /// The decryption depends on correctly set up `ENC_KEYS` and `ENC_KEY_ACTIVE` environment
    /// variables and panics, if this is not the case.
    pub fn generate_new_secret() -> Result<(String, Vec<u8>), ErrorResponse> {
        // CAUTION: DO NOT change the length of the `client_secret` here.
        // If you need to at some point, make sure to update `Self::validate_secret()` as well,
        // because it expects exactly 64 chars long secrets.
        let rnd = utils::secure_random_alnum(SECRET_LEN_CLIENTS);
        debug_assert_eq!(rnd.len(), SECRET_LEN_CLIENTS);
        let enc = EncValue::encrypt(rnd.as_bytes())?.into_bytes().to_vec();
        Ok((rnd, enc))
    }

    #[inline(always)]
    pub fn get_access_token_alg(&self) -> Result<JwkKeyPairAlg, ErrorResponse> {
        JwkKeyPairAlg::from_str(self.access_token_alg.as_str())
    }

    #[inline]
    #[must_use]
    pub fn get_allowed_origins(&self) -> Option<Vec<String>> {
        if let Some(origins) = &self.allowed_origins {
            let mut res = Vec::with_capacity(1);
            for o in origins.split(',') {
                if !o.is_empty() {
                    res.push(o.to_string());
                }
            }
            Some(res)
        } else {
            None
        }
    }

    /// Borrowed, allocation-free view of the `allowed_resources` CSV (empties skipped).
    #[inline]
    pub fn allowed_resources_iter(&self) -> impl Iterator<Item = &str> {
        self.allowed_resources
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
    }

    /// Borrowed, allocation-free view of the `default_aud` CSV (empties skipped).
    #[inline]
    pub fn default_aud_iter(&self) -> impl Iterator<Item = &str> {
        self.default_aud
            .as_deref()
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
    }

    #[inline]
    pub fn get_allowed_resources(&self) -> Option<Vec<String>> {
        self.allowed_resources.as_ref()?;
        Some(self.allowed_resources_iter().map(String::from).collect())
    }

    #[inline]
    pub fn get_default_aud(&self) -> Option<Vec<String>> {
        self.default_aud.as_ref()?;
        Some(self.default_aud_iter().map(String::from).collect())
    }

    /// Validates an RFC 8707 `resource` request value against this client's policy: it
    /// must match one of the client's configured `allowed_resources`. The entries are
    /// matched verbatim, so an operator decides what a valid value looks like. Dynamic
    /// clients, and ephemeral clients whose document declares no allow-list of its own,
    /// are matched against `dynamic_clients.allowed_resources` /
    /// `ephemeral_clients.allowed_resources` instead, resolved from the live config and
    /// never stored with the client; ephemeral clients are otherwise only permitted when
    /// `ephemeral_clients.danger_allow_unvalidated_resource` is enabled. On any failure
    /// an `invalid_target` error (RFC 8707 §2) is returned.
    pub fn validate_resource_request(&self, resource: &str) -> Result<(), ErrorResponse> {
        if resource.is_empty() {
            return Err(ErrorResponse::new(
                ErrorResponseType::InvalidTarget,
                "`resource` must not be empty",
            ));
        }

        // A dynamic client is never allowed to set `allowed_resources` in the first place, so
        // it can never have a match below. The operator may allow-list specific resources for
        // dynamic clients via `dynamic_clients.allowed_resources`, which is resolved from the
        // live config on every request and never stored with the client. The list is empty by
        // default, which keeps rejecting these requests like before.
        if self.is_dynamic() {
            let allowed = &RauthyConfig::get().vars.dynamic_clients.allowed_resources;
            return if allowed.is_empty() {
                Err(ErrorResponse::new(
                    ErrorResponseType::InvalidTarget,
                    "dynamic clients must not request a `resource`",
                ))
            } else if allowed.iter().any(|r| r == resource) {
                Ok(())
            } else {
                Err(ErrorResponse::new(
                    ErrorResponseType::InvalidTarget,
                    "the requested `resource` is not allowed for this client",
                ))
            };
        }

        let mut allowed = self.allowed_resources_iter().peekable();
        if allowed.peek().is_some() {
            if allowed.any(|r| r == resource) {
                Ok(())
            } else {
                Err(ErrorResponse::new(
                    ErrorResponseType::InvalidTarget,
                    "the requested `resource` is not allowed for this client",
                ))
            }
        } else if self.is_ephemeral()
            // An ephemeral client document that declares its own `allowed_resources` has
            // matched above; for one that declares none the operator's
            // `ephemeral_clients.allowed_resources` is resolved from the live config the
            // same way, without the blunt `danger_allow_unvalidated_resource`.
            && (RauthyConfig::get()
                .vars
                .ephemeral_clients
                .allowed_resources
                .iter()
                .any(|r| r == resource)
                || RauthyConfig::get()
                    .vars
                    .ephemeral_clients
                    .danger_allow_unvalidated_resource)
        {
            Ok(())
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::InvalidTarget,
                "this client has no `allowed_resources` configured for the requested `resource`",
            ))
        }
    }

    /// ML-DSA keys are only generated when `access.pqc_signatures_enabled` is set. A client
    /// configured with a disabled algorithm would fail its key lookup with a `Not found`, so the
    /// combination is rejected where it is entered.
    pub fn validate_token_alg(
        alg: &rauthy_api_types::oidc::JwkKeyPairAlg,
    ) -> Result<(), ErrorResponse> {
        use rauthy_api_types::oidc::JwkKeyPairAlg;

        // Rauthy never generates an `ML-DSA-87` key set - it is accepted for the validation of
        // remote keys only - and no key set for it exists to sign with.
        if matches!(alg, JwkKeyPairAlg::MlDsa87) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("{alg} is validated only - Rauthy never signs with it"),
            ));
        }

        if matches!(alg, JwkKeyPairAlg::MlDsa44 | JwkKeyPairAlg::MlDsa65)
            && !RauthyConfig::get().vars.access.pqc_signatures_enabled
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("{alg} signing is disabled - enable `access.pqc_signatures_enabled` first"),
            ));
        }
        Ok(())
    }

    /// Validates a client `consent` value from the API. `None` means unset.
    pub fn validate_consent(consent: Option<String>) -> Result<Option<String>, ErrorResponse> {
        let Some(consent) = consent else {
            return Ok(None);
        };
        ConsentSource::parse(&consent).map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("invalid `consent`: {err}"),
            )
        })?;
        Ok(Some(consent))
    }

    /// The consent source for a login to this client with the optional RFC 8707 `resource`.
    /// `None` only without `consent.enable`. Precedence: `[[consent.sources]]` entry for the
    /// `resource`, the client's own `consent`, `Local`.
    #[must_use]
    pub fn consent_source(&self, resource: Option<&str>) -> Option<ConsentSource> {
        self.consent_source_with(resource, &RauthyConfig::get().vars.consent)
    }

    pub(crate) fn consent_source_with(
        &self,
        resource: Option<&str>,
        vars: &VarsConsent,
    ) -> Option<ConsentSource> {
        if !vars.enable {
            return None;
        }

        if let Some(entry) = resource.and_then(|r| vars.source_for(r)) {
            return Some(entry.source.clone());
        }

        match self.consent.as_deref().map(ConsentSource::parse) {
            Some(Ok(source)) => Some(source),
            Some(Err(err)) => {
                warn!(
                    "Invalid `consent` for client {}, using `local`: {err}",
                    self.id
                );
                Some(ConsentSource::Local)
            }
            None => Some(ConsentSource::Local),
        }
    }

    #[inline]
    #[must_use]
    pub fn get_challenges(&self) -> Option<Vec<String>> {
        self.challenge.as_ref()?;

        let mut res = Vec::new();
        self.challenge
            .as_ref()
            .unwrap()
            .split(',')
            .for_each(|c| res.push(c.trim().to_owned()));
        Some(res)
    }

    #[must_use]
    pub fn get_contacts(&self) -> Option<Vec<String>> {
        if let Some(contacts) = &self.contacts {
            let mut res = Vec::with_capacity(1);
            for c in contacts.split(',') {
                if !c.is_empty() {
                    res.push(c.to_string());
                }
            }
            Some(res)
        } else {
            None
        }
    }

    /// Decrypts the client secret (if it exists) and then returns it as clear text.
    #[inline]
    pub fn get_secret_cleartext(&self) -> Result<Option<String>, ErrorResponse> {
        if let Some(secret) = self.secret.as_ref() {
            let bytes = EncValue::try_from(secret.clone())?.decrypt()?;
            let cleartext = String::from_utf8_lossy(bytes.as_ref()).to_string();
            Ok(Some(cleartext))
        } else {
            Ok(None)
        }
    }

    /// The `default_scopes`, trimmed, without empty ones.
    pub fn default_scope_names(&self) -> impl Iterator<Item = &str> {
        self.default_scopes
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    #[inline]
    #[must_use]
    pub fn get_default_scopes(&self) -> Vec<String> {
        let mut res = Vec::new();
        self.default_scopes
            .split(',')
            .for_each(|s| res.push(s.trim().to_owned()));
        res
    }

    #[inline]
    pub fn get_id_token_alg(&self) -> Result<JwkKeyPairAlg, ErrorResponse> {
        JwkKeyPairAlg::from_str(self.id_token_alg.as_str())
    }

    /// The enabled flows for this client. Values are validated as [GrantType] on the way in, so
    /// anything unparsable here is corrupted data and gets skipped rather than failing the read.
    #[inline]
    #[must_use]
    pub fn get_flows(&self) -> Vec<GrantType> {
        self.flows_enabled
            .split(',')
            .filter_map(|f| {
                if let Ok(flow) = GrantType::from_str(f.trim()) {
                    Some(flow)
                } else {
                    warn!(
                        client_id = self.id,
                        flow = f,
                        "Skipping unknown `flows_enabled` entry"
                    );
                    None
                }
            })
            .collect()
    }

    #[inline]
    #[must_use]
    pub fn get_post_logout_uris(&self) -> Option<Vec<String>> {
        if let Some(uris) = &self.post_logout_redirect_uris {
            let mut res = Vec::with_capacity(1);
            for uri in uris.split(',') {
                if !uri.is_empty() {
                    res.push(uri.to_string());
                }
            }
            Some(res)
        } else {
            None
        }
    }

    #[inline]
    #[must_use]
    pub fn get_redirect_uris(&self) -> Vec<String> {
        if self.redirect_uris.is_empty() {
            Vec::default()
        } else {
            self.redirect_uris
                .split(',')
                .map(|i| i.trim().to_string())
                .collect()
        }
    }

    #[inline]
    #[must_use]
    pub fn get_scopes(&self) -> Vec<String> {
        let mut res = Vec::new();
        self.scopes
            .split(',')
            .for_each(|s| res.push(s.trim().to_owned()));
        res
    }

    #[inline]
    #[must_use]
    pub fn get_scope_as_str(&self) -> String {
        self.scopes.replace(',', " ")
    }

    #[inline]
    #[must_use]
    pub fn is_dynamic(&self) -> bool {
        self.id.starts_with("dyn$")
    }

    #[inline]
    #[must_use]
    pub fn is_ephemeral(&self) -> bool {
        // A non-dynamic client_id can never be a valid URL because of payload validation
        Url::from_str(&self.id).is_ok()
    }

    /// Sanitizes the current scopes and deletes everything, which does not exist in the `scopes`
    /// table in the database
    pub async fn sanitize_scopes(scps: Vec<String>) -> Result<String, ErrorResponse> {
        let mut res = String::with_capacity(scps.len());
        Scope::find_all().await?.into_iter().for_each(|s| {
            if scps.contains(&s.name) {
                res.push_str(s.name.as_str());
                res.push(',');
            }
        });
        // remove the last comma
        if !res.is_empty() {
            res.remove(res.len() - 1);
        }
        // check for 'openid', which should always be there
        if res.is_empty() {
            res = "openid".to_string();
        } else if !res.contains("openid") {
            res = format!("openid,{res}");
        }
        Ok(res)
    }

    /// Sanitizes the requested scopes on the authorization endpoint and matches them to the
    /// allowed scopes for this client.
    #[inline]
    #[must_use]
    pub fn sanitize_login_scopes(&self, scopes: Option<&[String]>) -> Vec<String> {
        let matrix_enabled = RauthyConfig::get().vars.matrix.msc3861_enable;
        self.sanitize_login_scopes_with(scopes, matrix_enabled)
    }

    /// Config-free core of [`Self::sanitize_login_scopes`]: default scopes first, then the
    /// requested scopes that are allowed for this client, deduplicated.
    fn sanitize_login_scopes_with(
        &self,
        scopes: Option<&[String]>,
        matrix_enabled: bool,
    ) -> Vec<String> {
        // Always add the configured default scopes
        let mut res = self
            .default_scope_names()
            .map(String::from)
            .collect::<Vec<_>>();

        let Some(scopes) = scopes else {
            return res;
        };
        res.reserve(scopes.len());

        let allowed = self.scopes.split(',').collect::<Vec<_>>();
        for s in scopes {
            if res.iter().any(|existing| existing == s) {
                continue;
            }

            if allowed
                .iter()
                .any(|allowed| Scope::matches(allowed, s, matrix_enabled))
            {
                res.push(s.clone());
            }
        }

        res
    }

    /// Returns an error if the client is not enabled.
    #[inline]
    pub fn validate_enabled(&self) -> Result<(), ErrorResponse> {
        if self.enabled {
            Ok(())
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "client is disabled",
            ))
        }
    }

    /// Validates the User's access to this client depending on the `force_mfa` setting.
    /// Do this check after a possible password hash to not leak information to unauthenticated
    /// users!
    ///
    /// The "rauthy" client is the exception for this check to makes logging into the account
    /// possible without MFA. The force MFA for the Rauthy admin UI is done in
    /// Principal::validate_admin_session() depending on the `ADMIN_FORCE_MFA` config variable.
    #[inline]
    pub async fn validate_mfa(
        &self,
        user: &User,
        provider_mfa_login: Option<ProviderMfaLogin>,
    ) -> Result<(), ErrorResponse> {
        let force_mfa = self.id != "rauthy" && self.force_mfa;
        let has_mfa = user.has_webauthn_enabled()
            || provider_mfa_login == Some(ProviderMfaLogin::Yes)
            || user.has_otp_enabled().await;

        if force_mfa && !has_mfa {
            trace!("MFA required for this client but the user has none");
            Err(ErrorResponse::new(
                ErrorResponseType::MfaRequired,
                "MFA is required for this client",
            ))
        } else {
            Ok(())
        }
    }

    // Validates the `Origin` HTTP Header from an incoming request and compares it to the
    // `allowed_origins`. If the Origin is an external one and allowed by the config, it returns
    // the correct `ACCESS_CONTROL_ALLOW_ORIGIN` header which can then be inserted into the
    // HttpResponse.
    #[inline]
    pub fn get_validated_origin_header(
        &self,
        req: &HttpRequest,
    ) -> Result<Option<(HeaderName, HeaderValue)>, ErrorResponse> {
        let pub_url_with_scheme = RauthyConfig::get().pub_url_with_scheme.as_str();
        let additional_allowed_origin_schemes = &*RauthyConfig::get()
            .vars
            .server
            .additional_allowed_origin_schemes;
        self.get_validated_origin_header_with(
            req,
            pub_url_with_scheme,
            additional_allowed_origin_schemes,
        )
    }

    fn get_validated_origin_header_with(
        &self,
        req: &HttpRequest,
        pub_url_with_scheme: &str,
        additional_allowed_origin_schemes: &[String],
    ) -> Result<Option<(HeaderName, HeaderValue)>, ErrorResponse> {
        let Some(origin) =
            extract_external_origin(req, pub_url_with_scheme, additional_allowed_origin_schemes)?
        else {
            return Ok(None);
        };

        let err_msg = || {
            debug!("Client request from invalid origin: {}", origin);
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Coming from an external Origin '{origin}' which is not allowed"),
            ))
        };

        if self.allowed_origins.is_none() {
            debug!("Request from external origin for client with no external origins allowed");
            return err_msg();
        }

        let has_any_match = self
            .allowed_origins
            .as_ref()
            .unwrap()
            .split(',')
            .any(|o| o == origin);
        if has_any_match {
            return Ok(Some((
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_str(origin)?,
            )));
        }

        debug!(
            "No match found for allowed origin - external origin: {origin} / allowed: {:?}",
            self.allowed_origins
        );
        err_msg()
    }

    #[inline]
    pub fn validate_redirect_uri(&self, redirect_uri: &str) -> Result<(), ErrorResponse> {
        self.validate_redirect_uri_with(
            redirect_uri,
            RauthyConfig::get().vars.access.rfc_8252_enable,
        )
    }

    /// `rfc_8252_enable` is only evaluated after the shape check has passed.
    #[inline]
    pub(crate) fn validate_redirect_uri_with(
        &self,
        redirect_uri: &str,
        rfc_8252_enable: bool,
    ) -> Result<(), ErrorResponse> {
        let req_url = validate_redirect_uri(redirect_uri, true, true)?;
        let req_host = req_url.host_str();
        let req_path_query = if let Some(q) = req_url.query() {
            format!("{}?{}", req_url.path(), q)
        } else {
            req_url.path().to_string()
        };

        let is_loopback = rfc_8252_enable
            && matches!(req_host, Some("localhost" | "127.0.0.1" | "[::1]" | "::1"));

        let mut path_query = String::with_capacity(32);

        for uri in self.get_redirect_uris() {
            // TODO in a future version, we should have a temp migration that actually deletes
            //  any stored, bad URLs. This check each time is only done to prevent stored URI
            //  issues. The check each time is a waste of resources.
            if uri.contains('#') {
                warn!(
                    "Found an insecure, stored redirect_uri for client {}: {} - you need to fix this",
                    self.id, uri
                );
                continue;
            }
            let Ok(url) = Url::parse(&uri) else {
                // this should never happen - validated during API updates
                continue;
            };
            if url.scheme() != req_url.scheme() {
                continue;
            }
            // Compare both `has_authority()` and `host_str()` so empty authority (`scheme:///path`,
            // where `url::Url::host_str()` is `None` in `url` 2.5) and absent authority
            // (`scheme:/path`) never cross-match each other.
            if url.has_authority() != req_url.has_authority() || url.host_str() != req_host {
                continue;
            }
            if !is_loopback && url.port() != req_url.port() {
                continue;
            }

            path_query.clear();
            if let Some(q) = url.query() {
                write!(path_query, "{}?{}", url.path(), q)?;
            } else {
                write!(path_query, "{}", url.path())?;
            }

            if is_wildcard_prefix_match(&path_query, &req_path_query)
                || path_query == req_path_query
            {
                return Ok(());
            }
        }

        debug!(
            "Invalid `redirect_uri`: {} / expected one of: {}",
            redirect_uri, self.redirect_uris
        );
        Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Invalid redirect uri",
        ))
    }

    #[inline]
    pub fn validate_post_logout_redirect_uri(
        &self,
        post_logout_redirect_uri: &str,
    ) -> Result<(), ErrorResponse> {
        let req_url = validate_redirect_uri(post_logout_redirect_uri, true, true)?;
        let req_host = req_url.host_str();

        for uri in self.get_post_logout_uris().iter().flatten() {
            // TODO in a future version, we should have a temp migration that actually deletes
            //  any stored, bad URLs. This check each time is only done to prevent stored URI
            //  issues. The check each time is a waste of resources.
            if uri.contains('#') {
                warn!(
                    "Found an insecure, stored post_logout_redirect_uri for client {}: {} - you need to fix this",
                    self.id, uri
                );
                continue;
            }
            let Ok(url) = Url::parse(uri) else {
                // this should never happen - validated during API updates
                continue;
            };
            if url.scheme() != req_url.scheme() || url.port() != req_url.port() {
                continue;
            }
            if url.has_authority() != req_url.has_authority() || url.host_str() != req_host {
                continue;
            }

            if is_wildcard_prefix_match(uri, post_logout_redirect_uri)
                || uri == post_logout_redirect_uri
            {
                return Ok(());
            }
        }

        debug!(
            "Invalid `post_logout_redirect_uri`: {} / expected one of: {:?}",
            post_logout_redirect_uri, self.post_logout_redirect_uris
        );
        Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Invalid post_logout_redirect_uri",
        ))
    }

    #[inline]
    pub fn validate_code_challenge(
        &self,
        code_challenge: &Option<String>,
        code_challenge_method: &Option<String>,
    ) -> Result<(), ErrorResponse> {
        if let Some(methods_allowed) = &self.challenge {
            if code_challenge.is_none() {
                trace!("'code_challenge' is missing");
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "'code_challenge' is missing",
                ));
            }

            let Some(method) = code_challenge_method else {
                trace!("'code_challenge_method' is missing");
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "'code_challenge_method' is missing",
                ));
            };

            if methods_allowed.contains(method) {
                Ok(())
            } else {
                trace!("given code_challenge_method is not allowed");
                Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("code_challenge_method '{method}' is not allowed"),
                ))
            }
        } else if code_challenge.is_some() || code_challenge_method.is_some() {
            // A dynamic client cannot say at registration time whether it is going to use
            // PKCE, which is why confidential dynamic clients have no `challenge` configured.
            // When such a client decides to send one anyway, it is accepted as an optional
            // addon instead of being rejected: the challenge is saved with the auth code and
            // the `code_verifier` is validated during the token exchange as usual. It is
            // still not required - a confidential dynamic client without a challenge keeps
            // working like before.
            if self.is_dynamic()
                && code_challenge.is_some()
                && code_challenge_method.as_deref() == Some("S256")
            {
                return Ok(());
            }

            trace!("'code_challenge' not enabled for this client");
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'code_challenge' not enabled for this client",
            ))
        } else {
            Ok(())
        }
    }

    #[inline]
    pub fn validate_challenge_method(
        &self,
        code_challenge_method: &str,
    ) -> Result<(), ErrorResponse> {
        if self.challenge.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'code_challenge' not allowed",
            ));
        }
        if code_challenge_method.is_empty()
            || !self
                .challenge
                .as_ref()
                .unwrap()
                .contains(code_challenge_method)
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("code_challenge_method '{code_challenge_method}' is not allowed"),
            ));
        }
        Ok(())
    }

    /// `true` if the given flow is listed in `flows_enabled`. Matches on whole CSV entries, so a
    /// flow name can never be satisfied by being a substring of a different one.
    #[inline]
    #[must_use]
    pub fn is_flow_enabled(&self, flow: GrantType) -> bool {
        self.flows_enabled
            .split(',')
            .any(|f| f.trim() == flow.as_str())
    }

    #[inline]
    pub fn validate_flow(&self, flow: GrantType) -> Result<(), ErrorResponse> {
        if !self.is_flow_enabled(flow) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("'{flow}' flow is not allowed for this client"),
            ));
        }
        Ok(())
    }

    #[inline]
    pub async fn validate_secret(
        &self,
        secret: String,
        req: &HttpRequest,
    ) -> Result<(), ErrorResponse> {
        let res = self.check_secret(secret).await;
        if res.is_err() {
            warn!(
                "Invalid login for client '{}' from '{}'",
                self.id,
                real_ip_from_req(req)?
            );
        }
        res
    }

    /// Validates the `client_secret` without logging, for callers without an `HttpRequest`.
    pub async fn check_secret(&self, mut secret: String) -> Result<(), ErrorResponse> {
        if !self.confidential {
            error!("Cannot validate 'client_secret' for public client");
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Cannot validate 'client_secret' for public client",
            ));
        }
        if secret.len() != SECRET_LEN_CLIENTS {
            error!("Invalid / too short secret given as `client_secret`");
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid 'client_secret'",
            ));
        }

        let secret_enc = self.secret.as_ref().ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("'{}' has no secret while being confidential", self.id),
            )
        })?;
        let cleartext = EncValue::try_from(secret_enc.clone())?.decrypt()?;

        // make sure this function is updated if the secret length ever changes
        debug_assert!(cleartext.len() >= SECRET_LEN_CLIENTS);

        let a = <&[u8; 64]>::try_from(cleartext.as_ref()).unwrap();
        let b = <&[u8; 64]>::try_from(secret.as_bytes()).unwrap();
        if constant_time_eq::constant_time_eq_64(a, b)
            || Client::validate_cached_secret(&self.id, &secret)
                .await
                .is_ok()
        {
            secret.zeroize();
            return Ok(());
        }

        Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "Invalid 'client_secret'",
        ))
    }

    #[inline]
    pub fn validate_user_groups(&self, user: &User) -> Result<(), ErrorResponse> {
        if let Some(prefix) = &self.restrict_group_prefix {
            if user.get_groups().iter().any(|g| g.starts_with(prefix)) {
                Ok(())
            } else {
                Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "You don't have access to this client, please contact your Administrator",
                ))
            }
        } else {
            Ok(())
        }
    }
}

// Do not skip serialization on `None` fields here. This is cached with bincode, which would fail
// deserialization if some fields were omitted.
/// The only client columns the landing-page dashboard needs: one row per enabled client with a
/// configured `client_uri`.
#[derive(Deserialize, Serialize, FromRow, FromPgRow, ToSchema)]
pub struct DashboardClient {
    pub id: String,
    pub name: Option<String>,
    pub client_uri: String,
    pub restrict_group_prefix: Option<String>,
    pub logo_updated: Option<i64>,
}

impl DashboardClient {
    /// Returns the cached dashboard client rows after dynamic client filtering.
    pub async fn find_all() -> Result<Vec<DashboardClient>, ErrorResponse> {
        if let Some(clients) = DB::hql()
            .get::<_, _, Vec<DashboardClient>>(Cache::App, IDX_CLIENT_DASHBOARD)
            .await?
        {
            return Ok(clients);
        }

        let sql = sql_map!(
            DashboardClient,
            r"
SELECT
    c.id,
    c.name,
    c.client_uri,
    c.restrict_group_prefix,
    COALESCE(l_small.updated, l_svg.updated) AS logo_updated
FROM clients AS c
LEFT JOIN client_logos AS l_small
    ON l_small.client_id = c.id AND l_small.res = $1
LEFT JOIN client_logos AS l_svg
    ON l_svg.client_id = c.id AND l_svg.res = $2
WHERE c.enabled = true
  AND c.client_uri IS NOT NULL
  AND c.id != 'rauthy'"
        );
        let small = LogoRes::Small.as_str();
        let svg = LogoRes::Svg.as_str();
        let mut clients: Vec<DashboardClient> = if is_hiqlite() {
            DB::hql().query_map(sql, params!(small, svg)).await?
        } else {
            DB::pg_query(sql, &[&small, &svg], 2).await?
        };

        // With an open DCR, any client could inject a URI into the page for every user, which must
        // be prevented, since this would be untrusted input, and an attack vector.
        if RauthyConfig::get().vars.dynamic_clients.reg_token.is_none() {
            clients.retain(|c| !c.id.starts_with("dyn$"));
        }

        DB::hql()
            .put(
                Cache::App,
                IDX_CLIENT_DASHBOARD,
                &clients,
                CACHE_TTL_CLIENT_DASHBOARD,
            )
            .await?;

        Ok(clients)
    }
}

/// The statements of [`Client::delete`] on Postgres in order, each with `true` if it binds the
/// client id as `$1`. `refresh_tokens.client_id` and `user_consents.client_id` have no FK. Legacy
/// refresh tokens (`client_id` NULL) cannot be attributed and would be accepted by a recreated
/// client with the same id, so with `drop_legacy` (`consent.enable`) all of them go.
///
/// The tables come in the order a consent revoke (`UserConsent::revoke`) takes their row locks:
/// user consents, device refresh tokens, legacy refresh tokens, refresh tokens of the client.
/// With the opposite order, a revoke and a delete of the same client running at the same time
/// could each wait for a row the other one holds, and Postgres would abort one of them as a
/// deadlock. The device refresh tokens are deleted explicitly for the same reason, instead of
/// with the cascade of the client delete at the end.
///
/// The refresh token deletes return the `access_token_jti` of their rows, which
/// [`PgDeletedJtis::revoke`] revokes after these statements, in the same transaction, like the
/// consent revoke does last. A discard of one of these refresh tokens that runs at the same time
/// and finds its row deleted leaves the access token to this transaction.
pub(crate) fn pg_delete_statements(drop_legacy: bool) -> Vec<(&'static str, bool)> {
    let mut stmts = vec![
        (SQL_CONSENT_DELETE_BY_CLIENT, true),
        (
            r"
DELETE FROM refresh_tokens_devices
WHERE device_id IN (SELECT id FROM devices WHERE client_id = $1)
RETURNING access_token_jti",
            true,
        ),
    ];
    if drop_legacy {
        stmts.push((
            "DELETE FROM refresh_tokens WHERE client_id IS NULL RETURNING access_token_jti",
            false,
        ));
    }
    stmts.push((
        "DELETE FROM refresh_tokens WHERE client_id = $1 RETURNING access_token_jti",
        true,
    ));
    stmts.push(("DELETE FROM clients WHERE id = $1", true));
    stmts
}

/// The statements of [`Client::delete`] on hiqlite: those of [`pg_delete_statements`], with the
/// access tokens of each refresh token table revoked right before it is deleted. hiqlite applies
/// the transaction as one raft log entry, so no other write sees a part of it.
pub(crate) fn hql_delete_statements(drop_legacy: bool) -> Vec<(&'static str, bool)> {
    // Each revoke runs before its delete, while the rows still name the access tokens.
    let mut stmts = vec![
        (SQL_CONSENT_DELETE_BY_CLIENT, true),
        (
            sql!(
                r"
UPDATE issued_tokens SET revoked = true
WHERE jti IN (
    SELECT access_token_jti FROM refresh_tokens_devices
    WHERE device_id IN (SELECT id FROM devices WHERE client_id = $1)
)"
            ),
            true,
        ),
        (
            sql!(
                r"
DELETE FROM refresh_tokens_devices
WHERE device_id IN (SELECT id FROM devices WHERE client_id = $1)"
            ),
            true,
        ),
    ];
    if drop_legacy {
        stmts.push((
            sql!(
                r"
UPDATE issued_tokens SET revoked = true
WHERE jti IN (SELECT access_token_jti FROM refresh_tokens WHERE client_id IS NULL)"
            ),
            false,
        ));
        stmts.push((
            sql!("DELETE FROM refresh_tokens WHERE client_id IS NULL"),
            false,
        ));
    }
    stmts.push((
        sql!(
            r"
UPDATE issued_tokens SET revoked = true
WHERE jti IN (SELECT access_token_jti FROM refresh_tokens WHERE client_id = $1)"
        ),
        true,
    ));
    stmts.push((
        sql!("DELETE FROM refresh_tokens WHERE client_id = $1"),
        true,
    ));
    stmts.push(("DELETE FROM clients WHERE id = $1", true));
    stmts
}

/// Validates a dynamic-client redirect URI.
/// Rejects backchannel callbacks for dynamic clients.
fn validate_no_backchannel_logout_uri(opt: Option<&str>) -> Result<(), ErrorResponse> {
    if opt.is_some() {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "`backchannel_logout_uri` is not supported for dynamic clients",
        ));
    }
    Ok(())
}

pub fn validate_dyn_client_redirect_uri(url: &str) -> Result<(), ErrorResponse> {
    let uri = validate_redirect_uri(url, false, true)?;
    let loopback = uri.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    });
    if uri.scheme() != "https" && !(uri.scheme() == "http" && loopback) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "`redirect_uris` must be https (http loopback allowed)",
        ));
    }
    Ok(())
}

/// Matches wildcard redirect URIs without crossing a host/path boundary.
///
/// A `#` is not a boundary: redirect URIs and post-logout redirect URIs with a fragment are
/// rejected by their shape check before they are matched.
#[inline]
#[must_use]
pub fn is_wildcard_prefix_match(registered: &str, requested: &str) -> bool {
    let Some(prefix) = registered.strip_suffix('*') else {
        return false;
    };
    match requested.strip_prefix(prefix) {
        None => false,
        Some(rest) => {
            rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('?')
                || prefix.ends_with('/')
                || prefix.ends_with('?')
        }
    }
}

impl Client {
    async fn ephemeral_from_url(value: &str) -> Result<Self, ErrorResponse> {
        let url = Url::parse(value).map_err(|err| {
            warn!("Invalid ephemeral client URL {value}: {err}");
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "invalid ephemeral client URL",
            )
        })?;
        let max_size = RauthyConfig::get()
            .vars
            .ephemeral_clients
            .max_document_bytes as usize;

        // SSRF-guarded fetch: no redirects, no proxies, non-public addresses rejected,
        // body size capped. The address policy lives in the global fetcher.
        let bytes = fetch_bounded(url, max_size).await?;

        let mut body = match serde_json::from_slice::<EphemeralClientRequest>(&bytes) {
            Ok(b) => b,
            Err(err) => {
                warn!("Cannot deserialize into EphemeralClientRequest from {value}: {err:?}");
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "invalid ephemeral client document",
                ));
            }
        };

        // A spec-valid CIMD document may advertise a grant type Rauthy does not support
        // (e.g. claude.ai lists `urn:ietf:params:oauth:grant-type:jwt-bearer` but never uses
        // it). Rejecting the whole document over an advertised-but-unused grant would block
        // an otherwise-valid client. When the operator opts in, sanitize the list - strip the
        // unsupported grant types - so validation passes; the flow set is derived from
        // `ephemeral_clients.allowed_flows` regardless. Off by default: unknown grant types
        // are rejected by `validate()` below, keeping the upfront error.
        if RauthyConfig::get()
            .vars
            .ephemeral_clients
            .ignore_unknown_auth_flows
            && let Some(grant_types) = body.grant_types.as_mut()
        {
            retain_supported_grant_types(grant_types);
        }

        body.validate()?;

        let slf = Self::try_from(body).map_err(|err| {
            let msg = format!(
                "Invalid ephemeral client document from {value}: {}",
                err.message
            );
            error!("{msg}");
            ErrorResponse::new(err.error, msg)
        })?;
        if slf.id != value {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!(
                    "Client id from remote document {} does not match the given URL {value}",
                    slf.id,
                ),
            ));
        }

        Ok(slf)
    }
}

impl Client {
    #[must_use]
    pub fn into_response(self, scim: Option<ClientScim>) -> ClientResponse {
        let redirect_uris = self.get_redirect_uris();
        let post_logout_redirect_uris = self.get_post_logout_uris();
        let allowed_origins = self.get_allowed_origins();
        let flows_enabled = self.get_flows();
        let scopes = self.get_scopes();
        let default_scopes = self.get_default_scopes();
        let challenges = self.get_challenges();
        let contacts = self.get_contacts();
        let claims = self
            .claims
            .as_deref()
            .and_then(|bytes| serde_json::from_slice(bytes).ok());
        let allowed_resources = self.get_allowed_resources();
        let default_aud = self.get_default_aud();

        let access_token_alg = JwkKeyPairAlg::from_str(&self.access_token_alg)
            .expect("internal JwkKeyPairAlg conversion to always succeed")
            .into();
        let id_token_alg = JwkKeyPairAlg::from_str(&self.id_token_alg)
            .expect("internal JwkKeyPairAlg conversion to always succeed")
            .into();

        ClientResponse {
            id: self.id,
            name: self.name,
            enabled: self.enabled,
            confidential: self.confidential,
            redirect_uris,
            post_logout_redirect_uris,
            allowed_origins,
            flows_enabled,
            access_token_alg,
            id_token_alg,
            auth_code_lifetime: self.auth_code_lifetime,
            access_token_lifetime: self.access_token_lifetime,
            scopes,
            default_scopes,
            challenges,
            force_mfa: self.force_mfa,
            client_uri: self.client_uri,
            contacts,
            backchannel_logout_uri: self.backchannel_logout_uri,
            restrict_group_prefix: self.restrict_group_prefix,
            claims,
            claims_at_root: self.claims_at_root,
            allowed_resources,
            default_aud,
            consent: self.consent,
            actor_same_client: self.actor_same_client,
            scim: scim.map(|scim| ScimClientRequestResponse {
                bearer_token: scim.bearer_token,
                base_uri: scim.base_uri,
                sync_groups: scim.sync_groups,
                group_sync_prefix: scim.group_sync_prefix,
            }),
        }
    }
}

impl TryFrom<EphemeralClientRequest> for Client {
    type Error = ErrorResponse;

    fn try_from(value: EphemeralClientRequest) -> Result<Self, Self::Error> {
        Self::try_from_ephemeral(value, &RauthyConfig::get().vars.ephemeral_clients)
    }
}

impl Client {
    /// Config-free core of `TryFrom<EphemeralClientRequest>`. `allowed_scopes` becomes the
    /// client's `scopes`, `default_scopes` its `default_scopes`.
    pub(crate) fn try_from_ephemeral(
        value: EphemeralClientRequest,
        vars: &VarsEphemeralClients,
    ) -> Result<Self, ErrorResponse> {
        // Both algorithms come from the fetched client document and decide which key signs this
        // client's tokens, so they run through the same gate as a stored client's.
        let access_token_alg = value.access_token_signed_response_alg.unwrap_or_default();
        let id_token_alg = value.id_token_signed_response_alg.unwrap_or_default();
        Self::validate_token_alg(&access_token_alg)?;
        Self::validate_token_alg(&id_token_alg)?;

        for uri in &value.redirect_uris {
            validate_redirect_uri(uri, false, true).map_err(|err| {
                ErrorResponse::new(
                    err.error,
                    format!("Invalid redirect_uri '{uri}': {}", err.message),
                )
            })?;
        }
        for uri in value.post_logout_redirect_uris.iter().flatten() {
            validate_redirect_uri(uri, false, true).map_err(|err| {
                ErrorResponse::new(
                    err.error,
                    format!("Invalid post_logout_redirect_uri '{uri}': {}", err.message),
                )
            })?;
        }

        let join = |v: &[Cow<'static, str>]| {
            v.iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(",")
        };
        let scopes = join(&vars.allowed_scopes);
        let default_scopes = join(
            vars.default_scopes
                .as_deref()
                .unwrap_or(&vars.allowed_scopes),
        );

        Ok(Self {
            id: value.client_id,
            name: value.client_name,
            enabled: true,
            confidential: false,
            secret: None,
            secret_kid: None,
            redirect_uris: value.redirect_uris.join(","),
            post_logout_redirect_uris: value.post_logout_redirect_uris.map(|uris| uris.join(",")),
            allowed_origins: None,
            flows_enabled: vars.allowed_flows.join(","),
            access_token_alg: access_token_alg.to_string(),
            id_token_alg: id_token_alg.to_string(),
            auth_code_lifetime: 60,
            access_token_lifetime: value.default_max_age.unwrap_or(1800),
            scopes,
            default_scopes,
            challenge: Some("S256".to_string()),
            force_mfa: vars.force_mfa,
            client_uri: value.client_uri,
            contacts: value.contacts.map(|c| c.join(",")),
            backchannel_logout_uri: None,
            restrict_group_prefix: None,
            claims: None,
            claims_at_root: false,
            allowed_resources: value.allowed_resources.map(|r| r.join(",")),
            default_aud: None,
            // never stored, so there is no row that could be deleted and recreated
            created_micros: None,
            consent: None,
            actor_same_client: false,
        })
    }
}

#[derive(Debug)]
pub struct NewClient {
    pub id: String,
    pub secret: Option<Vec<u8>>,
    pub name: Option<String>,
    pub confidential: bool,
    pub redirect_uris: String,
    pub post_logout_redirect_uris: Option<String>,
}

impl Default for Client {
    fn default() -> Self {
        Self {
            id: String::default(),
            name: None,
            enabled: true,
            confidential: false,
            secret: None,
            secret_kid: None,
            redirect_uris: String::default(),
            post_logout_redirect_uris: None,
            allowed_origins: None,
            flows_enabled: GrantType::AuthorizationCode.to_string(),
            access_token_alg: "EdDSA".to_string(),
            id_token_alg: "EdDSA".to_string(),
            auth_code_lifetime: 60,
            access_token_lifetime: 1800,
            scopes: "openid,email,profile,groups".to_string(),
            default_scopes: "openid".to_string(),
            challenge: Some("S256".to_string()),
            force_mfa: false,
            client_uri: None,
            contacts: None,
            backchannel_logout_uri: None,
            restrict_group_prefix: None,
            claims: None,
            claims_at_root: false,
            allowed_resources: None,
            default_aud: None,
            created_micros: None,
            consent: None,
            actor_same_client: false,
        }
    }
}

impl TryFrom<NewClientRequest> for Client {
    type Error = ErrorResponse;

    fn try_from(client: NewClientRequest) -> Result<Self, Self::Error> {
        let mut redirect_uris = String::with_capacity(24);
        for uri in client.redirect_uris {
            let trimmed = uri.trim();
            if !trimmed.is_empty() {
                validate_redirect_uri(trimmed, true, true)?;
                write!(redirect_uris, "{trimmed},")?;
            }
        }
        redirect_uris.pop();

        let post_logout_redirect_uris =
            if let Some(post_logout_redirect_uris) = client.post_logout_redirect_uris {
                let mut uris = String::with_capacity(24);
                for uri in post_logout_redirect_uris {
                    let trimmed = uri.trim();
                    if !trimmed.is_empty() {
                        validate_redirect_uri(trimmed, true, true)?;
                        write!(uris, "{trimmed},")?;
                    }
                }
                uris.pop();
                if uris.is_empty() { None } else { Some(uris) }
            } else {
                None
            };

        let consent = Self::validate_consent(client.consent)?;

        Ok(Self {
            id: client.id,
            secret: client.secret,
            name: client.name,
            confidential: client.confidential,
            redirect_uris,
            post_logout_redirect_uris,
            consent,
            ..Default::default()
        })
    }
}

impl Client {
    /// Called on `self` freshly built by `try_from_dyn_reg` for an RFC 7592 self-update: copies
    /// every value from `current` that the client must not change with its registration token.
    fn keep_admin_set_values(&mut self, current: Client) {
        // `challenge` is derived from `token_endpoint_auth_method`, but an admin may have
        // changed it. Keep the admin value unless the client switches between public and
        // confidential, where the derived value (`S256` for public, none for confidential)
        // applies.
        if self.confidential == current.confidential {
            self.challenge = current.challenge;
        }

        self.id = current.id;
        self.enabled = current.enabled;
        self.allowed_origins = current.allowed_origins;
        self.auth_code_lifetime = current.auth_code_lifetime;
        self.access_token_lifetime = current.access_token_lifetime;
        self.scopes = current.scopes;
        self.default_scopes = current.default_scopes;
        self.force_mfa = current.force_mfa;
        self.restrict_group_prefix = current.restrict_group_prefix;
        self.claims = current.claims;
        self.claims_at_root = current.claims_at_root;
        self.allowed_resources = current.allowed_resources;
        self.default_aud = current.default_aud;
        self.created_micros = current.created_micros;
        self.consent = current.consent;
        self.actor_same_client = current.actor_same_client;
    }

    /// RFC 7592 self-update: the client may keep or narrow its grant types, but not add one
    /// it does not have yet. The admin-set values (`default_aud`, `allowed_resources`, `claims`,
    /// ...) are kept on a self-update, so adding e.g. `client_credentials` would let the client
    /// mint tokens carrying them with a grant the admin never enabled for it.
    fn ensure_dyn_grant_types_allowed(&self, requested: &[GrantType]) -> Result<(), ErrorResponse> {
        let current = self.get_flows();
        let added = requested
            .iter()
            .filter(|g| !current.contains(g))
            .map(GrantType::as_str)
            .collect::<Vec<_>>();
        if added.is_empty() {
            Ok(())
        } else {
            Err(ErrorResponse::new(
                ErrorResponseType::InvalidClientMetadata,
                format!(
                    "`grant_types` must not add a grant type the client does not have: {}",
                    added.join(", ")
                ),
            ))
        }
    }

    /// RFC 7591 has no field for the algorithm a client's tokens are signed with, so most dynamic
    /// clients request none and get `dynamic_clients.default_token_alg`.
    fn dyn_token_alg(
        requested: Option<&rauthy_api_types::oidc::JwkKeyPairAlg>,
        default: JwkKeyPairAlg,
    ) -> String {
        requested.map_or_else(|| default.to_string(), ToString::to_string)
    }

    fn try_from_dyn_reg(
        req: DynamicClientRequest,
        origin_header: Option<String>,
    ) -> Result<Self, ErrorResponse> {
        let id = format!("dyn${}", get_rand(16));

        // The same gate as the admin API: an algorithm Rauthy does not generate would only fail at
        // the client's first token request, which is why registration rejects it.
        if let Some(alg) = req.token_endpoint_auth_signing_alg.as_ref() {
            Self::validate_token_alg(alg)?;
        }
        if let Some(alg) = req.id_token_signed_response_alg.as_ref() {
            Self::validate_token_alg(alg)?;
        }

        let confidential = req.token_endpoint_auth_method.as_deref() != Some("none");
        let (secret, secret_kid, _secret_plain) = if confidential {
            let (plain, enc) = Self::generate_new_secret()?;
            (
                Some(enc),
                Some(EncKeys::get_static().enc_key_active.clone()),
                Some(plain),
            )
        } else {
            (None, None, None)
        };

        let default_alg = RauthyConfig::get().vars.dynamic_clients.default_token_alg;
        let access_token_alg =
            Self::dyn_token_alg(req.token_endpoint_auth_signing_alg.as_ref(), default_alg);
        let id_token_alg =
            Self::dyn_token_alg(req.id_token_signed_response_alg.as_ref(), default_alg);
        let allowed_origins = origin_header.and_then(|_| {
            let origins = req
                .redirect_uris
                .iter()
                .filter_map(|uri| {
                    Url::parse(uri).ok().and_then(|url| {
                        let origin = url.origin().unicode_serialization();
                        if origin != "null" {
                            Some(origin.trim_end_matches('/').to_string())
                        } else {
                            None
                        }
                    })
                })
                .collect::<HashSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(",");

            (!origins.is_empty()).then_some(origins)
        });
        let scopes = RauthyConfig::get()
            .vars
            .dynamic_clients
            .allowed_scopes
            .join(",");
        let default_scopes = RauthyConfig::get()
            .vars
            .dynamic_clients
            .default_scopes
            .join(",");

        // Dynamic registration accepts only validated redirect URIs and no backchannel callback.
        validate_no_backchannel_logout_uri(req.backchannel_logout_uri.as_deref())?;

        let mut redirect_uris = Vec::with_capacity(req.redirect_uris.len());
        for uri in req.redirect_uris {
            validate_dyn_client_redirect_uri(&uri)?;
            redirect_uris.push(uri);
        }
        if redirect_uris.is_empty() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'redirect_uris' must not be empty",
            ));
        }

        let post_logout_redirect_uri = req.post_logout_redirect_uri.filter(|uri| !uri.is_empty());
        if let Some(uri) = &post_logout_redirect_uri {
            validate_dyn_client_redirect_uri(uri)?;
        }

        Ok(Self {
            id,
            name: req.client_name,
            enabled: true,
            confidential,
            secret,
            secret_kid,
            redirect_uris: redirect_uris.join(","),
            post_logout_redirect_uris: post_logout_redirect_uri,
            allowed_origins,
            flows_enabled: GrantType::csv(&req.grant_types),
            access_token_alg,
            id_token_alg,
            access_token_lifetime: min(
                RauthyConfig::get()
                    .vars
                    .dynamic_clients
                    .default_token_lifetime
                    .as_secs(),
                i32::MAX as u64,
            ) as i32,
            scopes,
            default_scopes,
            challenge: (!confidential).then_some("S256".to_string()),
            force_mfa: false,
            client_uri: req.client_uri,
            contacts: req.contacts.map(|c| c.join(",")).filter(|c| !c.is_empty()),
            ..Default::default()
        })
    }

    pub fn into_dynamic_client_response(
        self,
        client_dyn: ClientDyn,
        map_registration_client_uri: bool,
    ) -> Result<DynamicClientResponse, ErrorResponse> {
        let contacts = self.get_contacts();

        let redirect_uris = self.get_redirect_uris();
        let grant_types = self.get_flows();
        let post_logout_redirect_uri = self.get_post_logout_uris().map(|mut u| u.swap_remove(0));

        let client_secret = self.get_secret_cleartext()?;
        let (registration_access_token, registration_client_uri) = if map_registration_client_uri {
            (
                Some(client_dyn.registration_token_plain()?),
                Some(ClientDyn::registration_client_uri(&client_dyn.id)),
            )
        } else {
            (None, None)
        };

        Ok(DynamicClientResponse {
            client_id: self.id,
            client_name: self.name,
            client_uri: self.client_uri,
            contacts,
            client_secret,
            // TODO check if we can make sure that a client will renew the secret properly -> let it
            // expire then
            client_secret_expires_at: 0,
            redirect_uris,
            post_logout_redirect_uri,
            backchannel_logout_uri: self.backchannel_logout_uri,
            registration_access_token,
            registration_client_uri,
            grant_types,
            id_token_signed_response_alg: self.id_token_alg,
            token_endpoint_auth_method: client_dyn.token_endpoint_auth_method,
            token_endpoint_auth_signing_alg: self.access_token_alg,
        })
    }
}

#[inline]
fn extract_external_origin<'a>(
    req: &'a HttpRequest,
    pub_url_with_scheme: &'a str,
    additional_allowed_origin_schemes: &'a [String],
) -> Result<Option<&'a str>, ErrorResponse> {
    let opt = req.headers().get(header::ORIGIN);
    if opt.is_none() {
        return Ok(None);
    }
    let origin = opt.unwrap().to_str().unwrap_or("");
    debug!(origin, "Origin header found");

    // `Origin` will be present for same-origin requests other than `GET` / `HEAD`
    if origin == pub_url_with_scheme {
        return Ok(None);
    }

    let (scheme, _) = origin.split_once("://").unwrap_or((origin, ""));
    if scheme != "http" && scheme != "https" {
        let has_any_match = additional_allowed_origin_schemes
            .iter()
            .any(|allowed| allowed == scheme);
        if !has_any_match {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "invalid scheme for `Origin`",
            ));
        }
    }

    debug!(origin, "External origin");
    Ok(Some(origin))
}

/// Strips grant types Rauthy does not support from an ephemeral (CIMD) client document. Used
/// when `ephemeral_clients.ignore_unknown_auth_flows` is enabled so an operator can accept a
/// document that advertises an unsupported grant (e.g. claude.ai's
/// `urn:ietf:params:oauth:grant-type:jwt-bearer`) without enabling anything unsupported - the
/// effective flows still come from `ephemeral_clients.allowed_flows` (#1644).
pub(crate) fn retain_supported_grant_types(grant_types: &mut Vec<String>) {
    grant_types.retain(|g| GrantType::from_str(g).is_ok());
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rauthy_config::VarsConsentSource;
    use actix_web::http::header;
    use actix_web::test::TestRequest;

    #[test]
    fn test_validate_token_alg_rejects_mldsa87() {
        // Rauthy never generates an `ML-DSA-87` key set, so no client may be configured to sign
        // with it. This check runs before the `access.pqc_signatures_enabled` lookup.
        assert!(
            Client::validate_token_alg(&rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa87).is_err()
        );
        assert!(Client::validate_token_alg(&rauthy_api_types::oidc::JwkKeyPairAlg::EdDSA).is_ok());
    }

    #[test]
    fn test_validate_no_backchannel_logout_uri() {
        // the field is rejected entirely for dynamic clients (SSRF surface, see fork-todo.md)
        assert!(validate_no_backchannel_logout_uri(None).is_ok());
        assert!(
            validate_no_backchannel_logout_uri(Some("https://app.example.com/logout")).is_err()
        );
        assert!(validate_no_backchannel_logout_uri(Some("https://169.254.169.254/")).is_err());
        assert!(validate_no_backchannel_logout_uri(Some("http://127.0.0.1:8080/")).is_err());
    }

    #[test]
    fn test_validate_dyn_redirect_uri() {
        // https allowed
        assert!(validate_dyn_client_redirect_uri("https://app.example.com/cb").is_ok());
        // http loopback allowed (RFC 8252 native apps)
        assert!(validate_dyn_client_redirect_uri("http://127.0.0.1:52345/cb").is_ok());
        assert!(validate_dyn_client_redirect_uri("http://localhost:8080/cb").is_ok());
        // wildcards rejected
        assert!(validate_dyn_client_redirect_uri("https://*").is_err());
        assert!(validate_dyn_client_redirect_uri("https://app.example.com/*").is_err());
        // non-https and non-loopback http rejected (including RFC 8252 custom schemes for
        // unauthenticated DCR)
        assert!(validate_dyn_client_redirect_uri("http://app.example.com/cb").is_err());
        assert!(validate_dyn_client_redirect_uri("ftp://app.example.com/cb").is_err());
        assert!(validate_dyn_client_redirect_uri("app.immich:///oauth-callback").is_err());
        assert!(validate_dyn_client_redirect_uri("com.example.app:/oauth2redirect").is_err());
        // not a URI at all
        assert!(validate_dyn_client_redirect_uri("not a uri").is_err());
        assert!(validate_dyn_client_redirect_uri("").is_err());
    }
    use pretty_assertions::assert_eq;

    /// All hiqlite migrations, in order.
    fn sqlite_full_schema() -> hiqlite::rusqlite::Connection {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/hiqlite");
        let mut files = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .map(|p| {
                let name = p.file_name().unwrap().to_str().unwrap();
                let nr: u32 = name.split('_').next().unwrap().parse().unwrap();
                (nr, p)
            })
            .collect::<Vec<_>>();
        files.sort();

        let conn = hiqlite::rusqlite::Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for (_, path) in files {
            conn.execute_batch(&std::fs::read_to_string(path).unwrap())
                .unwrap();
        }
        conn
    }

    /// The hiqlite transaction of `Client::delete` against the full schema: a client recreated
    /// with the same id inherits neither the user consents nor the refresh tokens of the old one,
    /// and the access tokens of the deleted refresh tokens are revoked.
    #[test]
    fn delete_and_recreate_leaves_no_consent() {
        for drop_legacy in [false, true] {
            let mut conn = sqlite_full_schema();
            conn.execute_batch(
                r"
CREATE TEMP TABLE tu AS SELECT * FROM users LIMIT 1;
UPDATE tu SET id = 'u1', email = 'u1@example.com';
INSERT INTO users SELECT * FROM tu;
CREATE TEMP TABLE tc AS SELECT * FROM clients LIMIT 1;
UPDATE tc SET id = 'c1';
INSERT INTO clients SELECT * FROM tc;
UPDATE tc SET id = 'c2';
INSERT INTO clients SELECT * FROM tc;
INSERT INTO user_consents
    (user_id, client_id, resource, scopes, content_hash, created, updated, ip)
VALUES ('u1', 'c1', '', 'openid', 'h', 1, 1, '127.0.0.1'),
       ('u1', 'c1', 'https://api.example.com', 'openid', 'h', 1, 1, '127.0.0.1'),
       ('u1', 'c2', '', 'openid', 'h', 1, 1, '127.0.0.1');
INSERT INTO refresh_tokens (id, user_id, nbf, exp, access_token_jti, client_id)
VALUES ('rt_c1', 'u1', 1, 2, 'j_c1', 'c1'),
       ('rt_legacy', 'u1', 1, 2, 'j_legacy', NULL),
       ('rt_c2', 'u1', 1, 2, 'j_c2', 'c2');
INSERT INTO devices (id, client_id, user_id, created, access_exp, peer_ip, name)
VALUES ('d1', 'c1', 'u1', 1, 2, '127.0.0.1', 'd1'),
       ('d2', 'c2', 'u1', 1, 2, '127.0.0.1', 'd2');
INSERT INTO refresh_tokens_devices (id, device_id, user_id, nbf, exp, access_token_jti)
VALUES ('rtd_c1', 'd1', 'u1', 1, 2, 'j_d1'),
       ('rtd_c2', 'd2', 'u1', 1, 2, 'j_d2');
INSERT INTO issued_tokens (jti, user_id, exp)
VALUES ('j_c1', 'u1', 2), ('j_legacy', 'u1', 2), ('j_c2', 'u1', 2),
       ('j_d1', 'u1', 2), ('j_d2', 'u1', 2);
",
            )
            .unwrap();

            let txn = conn.transaction().unwrap();
            for (sql, binds_id) in hql_delete_statements(drop_legacy) {
                if binds_id {
                    txn.execute(sql, ["c1"]).unwrap();
                } else {
                    txn.execute(sql, []).unwrap();
                }
            }
            txn.commit().unwrap();
            conn.execute_batch("UPDATE tc SET id = 'c1'; INSERT INTO clients SELECT * FROM tc;")
                .unwrap();

            let ids = |sql: &str| -> Vec<String> {
                let mut stmt = conn.prepare(sql).unwrap();
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .unwrap()
                    .map(|r| r.unwrap())
                    .collect()
            };
            assert_eq!(
                ids("SELECT client_id FROM user_consents ORDER BY client_id"),
                vec!["c2".to_string()]
            );
            let mut expected_rt = vec!["rt_c2".to_string()];
            if !drop_legacy {
                expected_rt.push("rt_legacy".to_string());
            }
            assert_eq!(
                ids("SELECT id FROM refresh_tokens ORDER BY id"),
                expected_rt,
                "drop_legacy: {drop_legacy}"
            );
            assert_eq!(
                ids("SELECT id FROM clients WHERE id IN ('c1', 'c2') ORDER BY id"),
                vec!["c1".to_string(), "c2".to_string()]
            );
            assert_eq!(
                ids("SELECT id FROM refresh_tokens_devices ORDER BY id"),
                vec!["rtd_c2".to_string()]
            );
            // the access tokens of the deleted refresh tokens are revoked, the others are not
            let mut revoked = vec!["j_c1".to_string(), "j_d1".to_string()];
            if drop_legacy {
                revoked.push("j_legacy".to_string());
            }
            assert_eq!(
                ids("SELECT jti FROM issued_tokens WHERE revoked ORDER BY jti"),
                revoked,
                "drop_legacy: {drop_legacy}"
            );
        }
    }

    fn consent_vars(enable: bool) -> VarsConsent {
        VarsConsent {
            enable,
            content_cache_ttl: std::time::Duration::from_hours(1),
            sources: [
                VarsConsentSource::new(
                    "https://api.example.com".to_string(),
                    "https://consent.example.com/api",
                    "API".to_string(),
                )
                .unwrap(),
                VarsConsentSource::new(
                    "https://local.example.com".to_string(),
                    "local",
                    "Local".to_string(),
                )
                .unwrap(),
            ]
            .into_iter()
            .map(|s| (s.resource.clone(), s))
            .collect(),
        }
    }

    #[test]
    fn consent_source_precedence() {
        let remote = |url: &str| ConsentSource::Remote(reqwest::Url::parse(url).unwrap());
        let client = Client {
            id: "client".to_string(),
            consent: Some("https://consent.example.com/client".to_string()),
            ..Default::default()
        };
        let vars = consent_vars(true);

        // registry for the resource
        assert_eq!(
            client.consent_source_with(Some("https://api.example.com"), &vars),
            Some(remote("https://consent.example.com/api"))
        );
        assert_eq!(
            client.consent_source_with(Some("https://local.example.com"), &vars),
            Some(ConsentSource::Local)
        );
        // client column
        assert_eq!(
            client.consent_source_with(Some("https://other.example.com"), &vars),
            Some(remote("https://consent.example.com/client"))
        );
        assert_eq!(
            client.consent_source_with(None, &vars),
            Some(remote("https://consent.example.com/client"))
        );
        // default
        let client = Client::default();
        assert_eq!(
            client.consent_source_with(None, &vars),
            Some(ConsentSource::Local)
        );
        let client = Client {
            consent: Some("local".to_string()),
            ..Default::default()
        };
        assert_eq!(
            client.consent_source_with(Some("https://other.example.com"), &vars),
            Some(ConsentSource::Local)
        );
        // an invalid stored value falls back to `local`
        let client = Client {
            consent: Some("http://consent.example.com".to_string()),
            ..Default::default()
        };
        assert_eq!(
            client.consent_source_with(None, &vars),
            Some(ConsentSource::Local)
        );

        // disabled
        let vars = consent_vars(false);
        assert_eq!(
            client.consent_source_with(Some("https://api.example.com"), &vars),
            None
        );
        assert_eq!(Client::default().consent_source_with(None, &vars), None);
    }

    #[test]
    fn validate_client_consent() {
        assert_eq!(Client::validate_consent(None).unwrap(), None);
        Client::validate_consent(Some(String::new())).unwrap_err();
        assert_eq!(
            Client::validate_consent(Some("local".to_string())).unwrap(),
            Some("local".to_string())
        );
        assert_eq!(
            Client::validate_consent(Some("https://consent.example.com".to_string())).unwrap(),
            Some("https://consent.example.com".to_string())
        );
        let err =
            Client::validate_consent(Some("http://consent.example.com".to_string())).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::BadRequest);
        let err = Client::validate_consent(Some("https://consent.example.com?lang=en".to_string()))
            .unwrap_err();
        assert_eq!(err.error, ErrorResponseType::BadRequest);
        Client::validate_consent(Some("Local".to_string())).unwrap_err();

        // POST and PUT /clients validate `consent` only here: the error must not echo the URL
        for v in [
            "https://user:secret@consent.example.com/x",
            "https://secret@consent.example.com/x",
            "https://consent.example.com/x?token=secret&lang=en",
        ] {
            let err = Client::validate_consent(Some(v.to_string())).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest);
            assert!(!format!("{err:?}").contains("secret"), "{v}: {err:?}");
        }
    }

    #[test]
    fn retain_supported_grant_types_strips_unknown() {
        // #1644: an ephemeral/CIMD document advertising an unsupported grant (claude.ai's
        // jwt-bearer) is sanitized down to the grants Rauthy supports; would fail if the strip
        // were dropped or matched the wrong set.
        let mut advertised = vec![
            "authorization_code".to_string(),
            "refresh_token".to_string(),
            "urn:ietf:params:oauth:grant-type:jwt-bearer".to_string(),
        ];
        retain_supported_grant_types(&mut advertised);
        assert_eq!(
            advertised,
            vec![
                "authorization_code".to_string(),
                "refresh_token".to_string()
            ],
        );

        // an all-supported list is unchanged; an only-unknown list collapses to empty
        let mut supported = vec!["authorization_code".to_string()];
        retain_supported_grant_types(&mut supported);
        assert_eq!(supported, vec!["authorization_code".to_string()]);

        let mut only_unknown = vec!["urn:ietf:params:oauth:grant-type:jwt-bearer".to_string()];
        retain_supported_grant_types(&mut only_unknown);
        assert!(only_unknown.is_empty());
    }

    #[test]
    fn validate_code_challenge_optional_for_dynamic_clients() {
        // A confidential dynamic client registers without a `challenge`, but one it sends
        // on its own is accepted as an optional addon (S256 only) instead of being
        // rejected with "'code_challenge' not enabled for this client".
        let client = Client {
            id: "dyn$WdCH3aeUpM5NDF8fDBHTLTqLLLZ8gwWl".to_string(),
            confidential: true,
            challenge: None,
            ..Default::default()
        };

        let challenge = Some("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string());
        assert!(
            client
                .validate_code_challenge(&challenge, &Some("S256".to_string()))
                .is_ok()
        );
        // still not required
        assert!(client.validate_code_challenge(&None, &None).is_ok());
        // `plain` adds nothing for a confidential client and stays rejected, as does
        // a challenge without a method (which implies `plain`)
        assert!(
            client
                .validate_code_challenge(&challenge, &Some("plain".to_string()))
                .is_err()
        );
        assert!(client.validate_code_challenge(&challenge, &None).is_err());

        // any other client without a configured challenge keeps the strict behaviour
        let client = Client {
            id: "not_dynamic".to_string(),
            confidential: true,
            challenge: None,
            ..Default::default()
        };
        assert!(
            client
                .validate_code_challenge(&challenge, &Some("S256".to_string()))
                .is_err()
        );
    }

    #[test]
    fn test_wildcard_prefix_match() {
        // path-suffixed wildcards keep working
        assert!(is_wildcard_prefix_match(
            "https://app.example.com/callback*",
            "https://app.example.com/callback"
        ));
        assert!(is_wildcard_prefix_match(
            "https://app.example.com/callback*",
            "https://app.example.com/callback?state=x"
        ));
        assert!(is_wildcard_prefix_match(
            "https://app.example.com/callback*",
            "https://app.example.com/callback/deep"
        ));
        // bare-host wildcard must not match a different host
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com*",
            "https://app.example.com.evil.com"
        ));
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com*",
            "https://app.example.com.evil.com/cb"
        ));
        // but path continuation on the same host is fine
        assert!(is_wildcard_prefix_match(
            "https://app.example.com*",
            "https://app.example.com/cb"
        ));
        // a wildcard must only ever appear at the very end
        assert!(!is_wildcard_prefix_match(
            "https://example.com/*/cb",
            "https://example.com/a/cb"
        ));
        assert!(!is_wildcard_prefix_match(
            "https://example.com/*/cb",
            "https://example.com/cb"
        ));
        assert!(!is_wildcard_prefix_match(
            "https://example.com/*/cb",
            "https://example.com//cb"
        ));
        // a prefix that already ends at a boundary matches any continuation
        assert!(is_wildcard_prefix_match(
            "https://example.com/*",
            "https://example.com/app"
        ));
        assert!(is_wildcard_prefix_match(
            "https://example.com/*",
            "https://example.com/"
        ));
        // a registered base with a trailing slash matches continuations after it
        assert!(is_wildcard_prefix_match(
            "https://app.example.com/app/*",
            "https://app.example.com/app/foo"
        ));
        assert!(is_wildcard_prefix_match(
            "https://app.example.com/app/*",
            "https://app.example.com/app/"
        ));
        // but the bare base without the trailing slash is still not under `base/`
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com/app/*",
            "https://app.example.com/app"
        ));
        // non-boundary continuation is still rejected
        assert!(!is_wildcard_prefix_match(
            "https://example.com/cb*",
            "https://example.com/cbX"
        ));
        // non-wildcard registered URIs never match via the helper
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com/cb",
            "https://app.example.com/cb"
        ));
        assert!(!is_wildcard_prefix_match("no-star", "no-star"));
        // a `#` is no boundary, a URI with a fragment never gets here
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com/cb*",
            "https://app.example.com/cb#x"
        ));
        assert!(!is_wildcard_prefix_match(
            "https://app.example.com/#*",
            "https://app.example.com/#x"
        ));
    }

    #[test]
    fn test_client_impl() {
        let mut client = Client {
            id: "123".to_string(),
            name: Some("Client123".to_string()),
            enabled: true,
            confidential: false,
            secret: None,
            secret_kid: None,
            redirect_uris: String::new(),
            post_logout_redirect_uris: None,
            allowed_origins: Some(
                "http://localhost:8082,sample://localhost,tauri://localhost".to_string(),
            ),
            flows_enabled: "authorization_code,password".to_string(),
            access_token_alg: "EdDSA".to_string(),
            id_token_alg: "RS256".to_string(),
            auth_code_lifetime: 0,
            access_token_lifetime: 0,
            scopes: "openid,email,profile,groups".to_string(),
            default_scopes: "openid,email,profile,groups".to_string(),
            challenge: Some("S256,plain".to_string()),
            force_mfa: false,
            client_uri: Some("http://localhost:1337".to_string()),
            contacts: Some("batman@localhost.de,@alfred:matrix.org".to_string()),
            backchannel_logout_uri: None,
            restrict_group_prefix: None,
            claims: None,
            claims_at_root: false,
            allowed_resources: None,
            default_aud: None,
            created_micros: None,
            consent: None,
            actor_same_client: false,
        };

        assert_eq!(client.get_access_token_alg().unwrap(), JwkKeyPairAlg::EdDSA);
        assert_eq!(client.get_id_token_alg().unwrap(), JwkKeyPairAlg::RS256);

        assert_eq!(
            client.get_challenges(),
            Some(vec!["S256".to_string(), "plain".to_string()])
        );

        // scopes testing
        assert_eq!(
            client.get_scopes(),
            vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
                "groups".to_string()
            ]
        );
        assert_eq!(
            client.get_scope_as_str(),
            "openid email profile groups".to_string()
        );
        assert_eq!(
            client.get_default_scopes(),
            vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
                "groups".to_string()
            ]
        );
        // delete scope at the end
        client.delete_scope("groups");
        assert_eq!(
            client.get_scopes(),
            vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
            ]
        );
        assert_eq!(
            client.get_scope_as_str(),
            "openid email profile".to_string()
        );
        assert_eq!(
            client.get_default_scopes(),
            vec![
                "openid".to_string(),
                "email".to_string(),
                "profile".to_string(),
            ]
        );
        // delete scope in the middle
        client.delete_scope("email");
        assert_eq!(
            client.get_scopes(),
            vec!["openid".to_string(), "profile".to_string(),]
        );
        assert_eq!(client.get_scope_as_str(), "openid profile".to_string());
        assert_eq!(
            client.get_default_scopes(),
            vec!["openid".to_string(), "profile".to_string(),]
        );
        // delete scope in the beginning
        client.delete_scope("openid");
        assert_eq!(client.get_scopes(), vec!["profile".to_string(),]);
        assert_eq!(client.get_scope_as_str(), "profile".to_string());
        assert_eq!(client.get_default_scopes(), vec!["profile".to_string(),]);

        assert_eq!(client.validate_challenge_method("S256"), Ok(()));
        assert_eq!(client.validate_challenge_method("plain"), Ok(()));
        assert!(client.validate_challenge_method("blabla").is_err());
        assert!(client.validate_challenge_method("").is_err());

        assert_eq!(client.validate_flow(GrantType::AuthorizationCode), Ok(()));
        assert_eq!(client.validate_flow(GrantType::Password), Ok(()));
        assert!(client.validate_flow(GrantType::ClientCredentials).is_err());
        assert!(client.validate_flow(GrantType::DeviceCode).is_err());

        // contacts
        assert_eq!(
            client.get_contacts().expect("contacts to be set"),
            vec![
                "batman@localhost.de".to_string(),
                "@alfred:matrix.org".to_string(),
            ]
        );

        // validate origin
        let pub_url_scheme = "http://localhost:8081";
        let additional_themes = ["tauri".to_string()];
        let origin = "http://localhost:8081";

        // same origin first
        let req = TestRequest::default()
            .insert_header((header::ORIGIN, origin))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert!(res.is_ok());
        assert!(res.unwrap().is_none());

        // now other origins
        let req = TestRequest::default()
            .insert_header((header::ORIGIN, "http://localhost:8081"))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert!(res.is_ok());
        // same-origin
        assert!(res.unwrap().is_none());

        let req = TestRequest::default()
            .insert_header((header::ORIGIN, "http://localhost:8082"))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert!(res.is_ok());
        let header = res.unwrap().unwrap();
        assert_eq!(header.0, header::ACCESS_CONTROL_ALLOW_ORIGIN);
        assert_eq!(header.1, "http://localhost:8082");

        let req = TestRequest::default()
            .insert_header((header::ORIGIN, "http://localhost:8083"))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert!(res.is_err());

        let req = TestRequest::default()
            .insert_header((header::ORIGIN, "sample://localhost"))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert!(res.is_err());

        let req = TestRequest::default()
            .insert_header((header::ORIGIN, "tauri://localhost"))
            .to_http_request();
        let res = client.get_validated_origin_header_with(
            &req,
            pub_url_scheme,
            additional_themes.as_slice(),
        );
        assert_eq!(
            res.unwrap().unwrap().1.to_str().unwrap(),
            "tauri://localhost"
        );
    }

    // TODO: Currently out-commented because of issues with static RauthyConfig init missing
    //  in unit tests. Should be added into integration tests.
    // #[tokio::test]
    // async fn test_ephemeral_from_url() {
    //     let handle = serve_ephemeral_client();
    //
    //     // make sure the http server starts and keeps running
    //     tokio::time::sleep(Duration::from_millis(100)).await;
    //     assert!(!handle.is_finished());
    //
    //     // try to build up the whole client from the url
    //     let client_id = "http://127.0.0.1:10080/client";
    //     let client = Client::ephemeral_from_url(client_id).await.unwrap();
    //
    //     // only id assertion here, the rest has been validated above in
    // test_from_ephemeral_client()     assert_eq!(client.id.as_str(), "http://127.0.0.1:10080/client");
    // }
    //
    // fn serve_ephemeral_client() -> JoinHandle<()> {
    //     thread::spawn(move || {
    //         let actix_system = actix_web::rt::System::new();
    //         actix_system.block_on(async {
    //             HttpServer::new(|| {
    //                 App::new().route(
    //                     "/client",
    //                     web::get().to(|| async {
    //                         // Serves the example client response from the Solid OIDC primer
    //                         // https://solidproject.org/TR/oidc-primer
    //                         HttpResponse::Ok().content_type(APPLICATION_JSON).body(r#"{
    //                           "@context": [ "https://www.w3.org/ns/solid/oidc-context.jsonld" ],
    //
    //                           "client_id": "http://127.0.0.1:10080/client",
    //                           "client_name": "DecentPhotos",
    //                           "redirect_uris": [ "https://decentphotos.example/callback" ],
    //                           "post_logout_redirect_uris": [ "https://decentphotos.example/logout" ],
    //                           "client_uri": "https://decentphotos.example/",
    //                           "logo_uri": "https://decentphotos.example/logo.png",
    //                           "tos_uri": "https://decentphotos.example/tos.html",
    //                           "scope": "openid webid offline_access",
    //                           "grant_types": [ "refresh_token", "authorization_code" ],
    //                           "response_types": [ "code" ],
    //                           "default_max_age": 60,
    //                           "require_auth_time": true
    //                         }"#,
    //                         )
    //                     }),
    //                 )
    //             })
    //                 .bind(("127.0.0.1", 10080))
    //                 .expect("port 10080 to be free for testing")
    //                 .run()
    //                 .await
    //                 .expect("ephemeral client test http server to start")
    //         })
    //     })
    // }

    fn ephemeral_request(client_id: &str) -> EphemeralClientRequest {
        EphemeralClientRequest {
            client_id: client_id.to_string(),
            client_name: Some("Ephemeral Test".to_string()),
            client_uri: None,
            contacts: None,
            redirect_uris: vec!["https://example.com/cb".to_string()],
            post_logout_redirect_uris: None,
            grant_types: None,
            default_max_age: None,
            scope: None,
            require_auth_time: None,
            access_token_signed_response_alg: None,
            id_token_signed_response_alg: None,
            allowed_resources: None,
        }
    }

    fn ephemeral_vars(allowed: &[&str], default: &[&str]) -> VarsEphemeralClients {
        VarsEphemeralClients {
            enable: true,
            enable_web_id: false,
            enable_solid_aud: false,
            force_mfa: false,
            allowed_flows: vec!["authorization_code".into()],
            allowed_scopes: allowed.iter().map(|s| Cow::from(s.to_string())).collect(),
            default_scopes: Some(default.iter().map(|s| Cow::from(s.to_string())).collect()),
            cache_lifetime: std::time::Duration::from_hours(1),
            danger_allow_unvalidated_resource: false,
            ignore_unknown_auth_flows: false,
            allowed_resources: Vec::default(),
            max_document_bytes: 65536,
            danger_allow_private_addresses: false,
        }
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn test_dyn_token_alg() {
        use rauthy_api_types::oidc::JwkKeyPairAlg as ApiAlg;

        assert_eq!(Client::dyn_token_alg(None, JwkKeyPairAlg::RS256), "RS256");
        assert_eq!(
            Client::dyn_token_alg(Some(&ApiAlg::EdDSA), JwkKeyPairAlg::RS256),
            "EdDSA"
        );
        assert_eq!(
            Client::dyn_token_alg(Some(&ApiAlg::MlDsa65), JwkKeyPairAlg::EdDSA),
            "ML-DSA-65"
        );
    }

    #[test]
    fn test_ephemeral_client_token_alg_gate() {
        // A fetched client document picks the key that signs its tokens, and Rauthy never
        // generates an `ML-DSA-87` key set to sign with.
        let vars = ephemeral_vars(&["openid"], &["openid"]);

        let value = EphemeralClientRequest {
            access_token_signed_response_alg: Some(rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa87),
            ..ephemeral_request("https://cimd.example/client")
        };
        let err = Client::try_from_ephemeral(value, &vars)
            .expect_err("an `ML-DSA-87` ephemeral client must be rejected");
        assert!(err.message.contains("ML-DSA-87"), "{err:?}");

        let value = EphemeralClientRequest {
            id_token_signed_response_alg: Some(rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa87),
            ..ephemeral_request("https://cimd.example/client")
        };
        assert!(Client::try_from_ephemeral(value, &vars).is_err());

        let value = EphemeralClientRequest {
            access_token_signed_response_alg: Some(rauthy_api_types::oidc::JwkKeyPairAlg::RS256),
            id_token_signed_response_alg: Some(rauthy_api_types::oidc::JwkKeyPairAlg::RS256),
            ..ephemeral_request("https://cimd.example/client")
        };
        assert!(Client::try_from_ephemeral(value, &vars).is_ok());
    }

    #[test]
    fn test_ephemeral_client_scope_mapping() {
        let vars = ephemeral_vars(&["openid", "profile", "email"], &["openid"]);
        let client =
            Client::try_from_ephemeral(ephemeral_request("https://cimd.example/client"), &vars)
                .unwrap();

        assert_eq!(client.id, "https://cimd.example/client");
        assert_eq!(client.scopes, "openid,profile,email");
        assert_eq!(client.default_scopes, "openid");
        assert_eq!(client.flows_enabled, "authorization_code");

        let res = client.sanitize_login_scopes_with(Some(&strs(&["email"])), false);
        assert_eq!(res, strs(&["openid", "email"]));

        let res = client.sanitize_login_scopes_with(None, false);
        assert_eq!(res, strs(&["openid"]));

        // a scope outside `allowed_scopes` is silently dropped
        let res = client.sanitize_login_scopes_with(Some(&strs(&["groups", "profile"])), false);
        assert_eq!(res, strs(&["openid", "profile"]));
    }

    #[test]
    fn test_ephemeral_client_default_scopes_fallback_grants_all() {
        // unset `default_scopes` fall back to `allowed_scopes`
        let vars = VarsEphemeralClients {
            default_scopes: None,
            ..ephemeral_vars(&["openid", "profile", "email"], &[])
        };
        let client =
            Client::try_from_ephemeral(ephemeral_request("https://cimd.example/client"), &vars)
                .unwrap();
        assert_eq!(client.default_scopes, "openid,profile,email");

        let res = client.sanitize_login_scopes_with(Some(&strs(&["email"])), false);
        assert_eq!(res, strs(&["openid", "profile", "email"]));
    }

    #[test]
    fn test_ephemeral_client_skips_blank_scope_entries() {
        let vars = ephemeral_vars(&["openid", "", " ", "email"], &["openid", ""]);
        let client =
            Client::try_from_ephemeral(ephemeral_request("https://cimd.example/client"), &vars)
                .unwrap();
        assert_eq!(client.scopes, "openid,email");
        assert_eq!(client.default_scopes, "openid");
    }

    #[test]
    fn test_sanitize_login_scopes_dedupes_request() {
        let client = Client {
            scopes: "openid,profile,email".to_string(),
            default_scopes: "openid".to_string(),
            ..Default::default()
        };
        let res = client.sanitize_login_scopes_with(Some(&strs(&["email", "email"])), false);
        assert_eq!(res, strs(&["openid", "email"]));
    }

    #[test]
    fn test_default_scope_names_skip_blank_entries() {
        for (default_scopes, want) in [
            ("", strs(&[])),
            (" , ", strs(&[])),
            (" openid , ,email", strs(&["openid", "email"])),
            ("openid, ,email", strs(&["openid", "email"])),
        ] {
            let client = Client {
                scopes: "openid,email".to_string(),
                default_scopes: default_scopes.to_string(),
                ..Default::default()
            };
            let names = client.default_scope_names().map(String::from);
            assert_eq!(names.collect::<Vec<_>>(), want, "{default_scopes:?}");
            assert_eq!(
                client.sanitize_login_scopes_with(None, false),
                want,
                "{default_scopes:?}"
            );
        }
    }

    #[test]
    fn test_ephemeral_client_redirect_uri_shape() {
        for uri in [
            "https://app.example.com/#/callback",
            "https://app.example.com/cb?iss=https://attacker.example",
        ] {
            let req = EphemeralClientRequest {
                client_id: "https://app.example.com/client".to_string(),
                client_name: None,
                client_uri: None,
                contacts: None,
                redirect_uris: vec![uri.to_string()],
                post_logout_redirect_uris: None,
                grant_types: None,
                default_max_age: None,
                scope: None,
                require_auth_time: None,
                access_token_signed_response_alg: None,
                id_token_signed_response_alg: None,
                allowed_resources: None,
            };
            let err = Client::try_from_ephemeral(req, &ephemeral_vars(&["openid"], &["openid"]))
                .unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert!(err.message.contains(uri), "{uri}: {}", err.message);
        }
    }

    #[test]
    fn test_ephemeral_client_post_logout_redirect_uri_shape() {
        for uri in [
            "https://app.example.com/#/logout",
            "https://app.example.com/bye?state=x",
        ] {
            let req = EphemeralClientRequest {
                client_id: "https://app.example.com/client".to_string(),
                client_name: None,
                client_uri: None,
                contacts: None,
                redirect_uris: vec!["https://app.example.com/cb".to_string()],
                post_logout_redirect_uris: Some(vec![uri.to_string()]),
                grant_types: None,
                default_max_age: None,
                scope: None,
                require_auth_time: None,
                access_token_signed_response_alg: None,
                id_token_signed_response_alg: None,
                allowed_resources: None,
            };
            let err = Client::try_from_ephemeral(req, &ephemeral_vars(&["openid"], &["openid"]))
                .unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert!(
                err.message.contains("post_logout_redirect_uri"),
                "{uri}: {}",
                err.message
            );
            assert!(err.message.contains(uri), "{uri}: {}", err.message);
        }
    }

    #[test]
    fn test_validate_post_logout_redirect_uri() {
        let mut client = redirect_test_client("logout", "https://app.example.com/cb");
        assert!(
            client
                .validate_post_logout_redirect_uri("https://app.example.com/")
                .is_err()
        );

        client.post_logout_redirect_uris = Some(
            "https://app.example.com/bye,https://app.example.com/wild/*,https://app.example.com/#/legacy"
                .to_string(),
        );

        for uri in [
            "https://app.example.com/bye",
            "https://app.example.com/wild/",
            "https://app.example.com/wild/x?foo=bar",
            "https://app.example.com/wild/x?some=x",
        ] {
            assert!(
                client.validate_post_logout_redirect_uri(uri).is_ok(),
                "{uri}"
            );
        }

        // these pass the wildcard prefix match or match a URI stored before fragments were
        // rejected, and must be rejected by the shape check
        for uri in [
            "https://app.example.com/wild/x?state=x",
            "https://app.example.com/wild/x#/route",
            "https://app.example.com/wild/x?foo=bar#?state=x",
            "https://app.example.com/#/legacy",
        ] {
            let err = client.validate_post_logout_redirect_uri(uri).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert_ne!(err.message, "Invalid post_logout_redirect_uri", "{uri}");
        }

        for uri in [
            "https://app.example.com/other",
            "https://app.example.com/wildx",
            "https://app.example.com.evil.example/wild/",
        ] {
            let err = client.validate_post_logout_redirect_uri(uri).unwrap_err();
            assert_eq!(err.message, "Invalid post_logout_redirect_uri", "{uri}");
        }
    }

    pub(crate) fn redirect_test_client(id: &str, redirect_uris: &str) -> Client {
        Client {
            id: id.to_string(),
            name: None,
            enabled: true,
            confidential: false,
            secret: None,
            secret_kid: None,
            redirect_uris: redirect_uris.to_string(),
            post_logout_redirect_uris: None,
            allowed_origins: None,
            flows_enabled: "authorization_code".to_string(),
            access_token_alg: "EdDSA".to_string(),
            id_token_alg: "EdDSA".to_string(),
            auth_code_lifetime: 60,
            access_token_lifetime: 300,
            scopes: "openid".to_string(),
            default_scopes: "openid".to_string(),
            challenge: Some("S256".to_string()),
            force_mfa: false,
            client_uri: None,
            contacts: None,
            backchannel_logout_uri: None,
            restrict_group_prefix: None,
            claims: None,
            claims_at_root: false,
            allowed_resources: None,
            default_aud: None,
            created_micros: None,
            consent: None,
            actor_same_client: false,
        }
    }

    #[test]
    fn test_validate_redirect_uri_wildcard() {
        let client = redirect_test_client("wildcard", "https://app.example.com/*");

        for uri in [
            "https://app.example.com/cb",
            "https://app.example.com/cb?foo=bar",
            "https://app.example.com/cb?issuer=x",
        ] {
            assert!(
                client.validate_redirect_uri_with(uri, false).is_ok(),
                "{uri}"
            );
        }

        // these all pass the wildcard prefix match and must be rejected by the shape check
        for uri in [
            "https://app.example.com/cb?iss=https://attacker.example",
            "https://app.example.com/cb?code=x",
            "https://app.example.com/cb?state=x",
            "https://app.example.com/cb?code%5B%5D=x",
            "https://app.example.com/cb#/route",
            "https://app.example.com/cb#?iss=https://attacker.example",
        ] {
            let err = client.validate_redirect_uri_with(uri, false).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert_ne!(err.message, "Invalid redirect uri", "{uri}");
        }

        let err = client
            .validate_redirect_uri_with("https://other.example.com/cb", false)
            .unwrap_err();
        assert_eq!(err.message, "Invalid redirect uri");
    }

    #[test]
    fn test_validate_redirect_uri_rfc8252_custom_scheme() {
        let mut client = redirect_test_client(
            "immich",
            "app.immich:///oauth-callback,com.example.app:/oauth2redirect",
        );
        client.post_logout_redirect_uris =
            Some("app.immich:///logout,com.example.app:/bye*".to_string());

        // Exact matches work regardless of `rfc_8252_enable` (which only controls loopback ports)
        for uri in [
            "app.immich:///oauth-callback",
            "APP.IMMICH:///oauth-callback",
            "com.example.app:/oauth2redirect",
        ] {
            assert!(
                client.validate_redirect_uri_with(uri, false).is_ok(),
                "{uri}"
            );
            assert!(
                client.validate_redirect_uri_with(uri, true).is_ok(),
                "{uri}"
            );
        }

        // Empty authority (`:///`) vs absent authority (`:/`) vs non-empty host (`//host`) must
        // never cross-match each other.
        for uri in [
            "app.immich:/oauth-callback",
            "app.immich://oauth-callback",
            "com.example.app:///oauth2redirect",
            "com.example.app://oauth2redirect",
        ] {
            assert_eq!(
                client
                    .validate_redirect_uri_with(uri, true)
                    .unwrap_err()
                    .message,
                "Invalid redirect uri",
                "{uri}"
            );
        }

        // Wildcard matching, boundary checks, and shape enforcement on custom schemes
        let wc = redirect_test_client("native-wc", "app.immich:///*,com.example.app:/oauth*");
        for uri in [
            "app.immich:///oauth-callback",
            "app.immich:///",
            "com.example.app:/oauth/cb",
            "com.example.app:/oauth?x=1",
        ] {
            assert!(wc.validate_redirect_uri_with(uri, false).is_ok(), "{uri}");
        }
        for uri in ["com.example.app:/oauth2", "com.example.app:///oauth/cb"] {
            assert_eq!(
                wc.validate_redirect_uri_with(uri, false)
                    .unwrap_err()
                    .message,
                "Invalid redirect uri",
                "{uri}"
            );
        }
        for uri in [
            "app.immich:///cb?iss=https://evil.example",
            "com.example.app:/oauth/cb#frag",
        ] {
            let err = wc.validate_redirect_uri_with(uri, false).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert_ne!(err.message, "Invalid redirect uri", "{uri}");
        }

        // Post-logout matching, cross-authority rejection, and wildcard boundary
        for uri in ["app.immich:///logout", "com.example.app:/bye/done?foo=bar"] {
            assert!(
                client.validate_post_logout_redirect_uri(uri).is_ok(),
                "{uri}"
            );
        }
        for uri in [
            "app.immich:/logout",
            "com.example.app:///bye",
            "com.example.app:/bye2",
        ] {
            assert_eq!(
                client
                    .validate_post_logout_redirect_uri(uri)
                    .unwrap_err()
                    .message,
                "Invalid post_logout_redirect_uri",
                "{uri}"
            );
        }
    }

    #[test]
    fn test_client_try_from_and_ephemeral_rfc8252_custom_scheme() {
        let new_req = NewClientRequest {
            id: "immich_mobile".to_string(),
            secret: None,
            name: None,
            confidential: false,
            redirect_uris: vec![
                "app.immich:///oauth-callback".to_string(),
                "com.example.app:/oauth2redirect".to_string(),
            ],
            post_logout_redirect_uris: Some(vec!["app.immich:///logout".to_string()]),
            consent: None,
        };
        new_req.validate().unwrap();
        let client = Client::try_from(new_req).unwrap();
        assert!(
            client
                .validate_redirect_uri_with("app.immich:///oauth-callback", false)
                .is_ok()
        );
        assert!(
            client
                .validate_post_logout_redirect_uri("app.immich:///logout")
                .is_ok()
        );

        let eph_req = |redirect_uris: &[&str]| EphemeralClientRequest {
            client_id: "https://app.example.com/client".to_string(),
            client_name: None,
            client_uri: None,
            contacts: None,
            redirect_uris: redirect_uris.iter().copied().map(str::to_string).collect(),
            post_logout_redirect_uris: Some(vec!["com.example.app:/logout".to_string()]),
            grant_types: None,
            default_max_age: None,
            scope: None,
            require_auth_time: None,
            access_token_signed_response_alg: None,
            id_token_signed_response_alg: None,
            allowed_resources: None,
        };

        let valid_eph = eph_req(&[
            "app.immich:///oauth-callback",
            "com.example.app:/oauth2redirect",
        ]);
        valid_eph.validate().unwrap();
        assert!(
            Client::try_from_ephemeral(valid_eph, &ephemeral_vars(&["openid"], &["openid"]))
                .is_ok()
        );
        assert!(
            Client::try_from_ephemeral(
                eph_req(&["app.immich:///*"]),
                &ephemeral_vars(&["openid"], &["openid"])
            )
            .is_err()
        );
    }

    #[test]
    fn test_validate_redirect_uri_loopback() {
        let client = redirect_test_client("dyn$loopback", "http://127.0.0.1/cb");

        assert!(
            client
                .validate_redirect_uri_with("http://127.0.0.1:52345/cb", true)
                .is_ok()
        );
        // any-port matching is opt-in
        assert!(
            client
                .validate_redirect_uri_with("http://127.0.0.1:52345/cb", false)
                .is_err()
        );

        // the loopback match ignores the query, so only the shape check stops these
        for uri in [
            "http://127.0.0.1:52345/cb?iss=x",
            "http://127.0.0.1:52345/cb?code=x",
            "http://127.0.0.1:52345/cb#x",
            "http://127.0.0.1/cb#x",
        ] {
            let err = client.validate_redirect_uri_with(uri, true).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{uri}");
            assert_ne!(err.message, "Invalid redirect uri", "{uri}");
        }
    }

    #[test]
    fn test_validate_redirect_uri_loopback_wildcard() {
        let client = redirect_test_client("loopback_wc", "http://127.0.0.1/*");

        for uri in [
            "http://127.0.0.1:1337/cb",
            "http://127.0.0.1:52345/cb",
            "http://127.0.0.1:52345/deep/cb",
            "http://127.0.0.1",
            "http://127.0.0.1/",
        ] {
            client.validate_redirect_uri_with(uri, true).unwrap();
        }

        let client = redirect_test_client("loopback_wc", "http://127.0.0.1/sub/*");
        for uri in [
            "http://127.0.0.1:1337/cb",
            "http://127.0.0.1:52345/cb",
            "http://127.0.0.1:52345/deep/cb",
            "http://127.0.0.1",
            "http://127.0.0.1/",
        ] {
            assert!(client.validate_redirect_uri_with(uri, true).is_err());
        }

        let client = redirect_test_client("loopback_wc", "http://127.0.0.1/sub/*");
        for uri in [
            "http://127.0.0.1:1337/sub/cb",
            "http://127.0.0.1:52345/sub/subsub/cb",
        ] {
            client.validate_redirect_uri_with(uri, true).unwrap();
        }
    }

    #[test]
    fn test_delete_client_custom_scope() {
        let mut client = Client {
            scopes: "email,openid,profile,groups".to_string(),
            default_scopes: "email,openid,cust_scope".to_string(),
            ..Default::default()
        };

        client.delete_scope("profile");
        assert_eq!(&client.scopes, "email,openid,groups");
        assert_eq!(&client.default_scopes, "email,openid,cust_scope");

        client.delete_scope("cust_scope");
        assert_eq!(&client.scopes, "email,openid,groups");
        assert_eq!(&client.default_scopes, "email,openid");

        client.delete_scope("email");
        assert_eq!(&client.scopes, "openid,groups");
        assert_eq!(&client.default_scopes, "openid");

        client.delete_scope("groups");
        assert_eq!(&client.scopes, "openid");
        assert_eq!(&client.default_scopes, "openid");
    }

    #[test]
    fn test_delete_client_scope_substring() {
        let mut client = Client {
            scopes: "openid,profile,email,pro".to_string(),
            default_scopes: "openid,pro,profile".to_string(),
            ..Default::default()
        };

        client.delete_scope("pro");
        assert_eq!(&client.scopes, "openid,profile,email");
        assert_eq!(&client.default_scopes, "openid,profile");

        // not a member -> unchanged
        client.delete_scope("mail");
        assert_eq!(&client.scopes, "openid,profile,email");
    }

    /// The stored client as an admin left it: every admin-set / internal field differs from
    /// what `try_from_dyn_reg` would produce.
    fn dyn_client_admin_modified() -> Client {
        Client {
            id: "dyn$abc".to_string(),
            name: Some("old name".to_string()),
            enabled: false,
            confidential: false,
            secret: None,
            secret_kid: None,
            redirect_uris: "https://old.example.com/cb".to_string(),
            post_logout_redirect_uris: None,
            allowed_origins: Some("https://old.example.com".to_string()),
            flows_enabled: "authorization_code".to_string(),
            access_token_alg: "RS256".to_string(),
            id_token_alg: "RS256".to_string(),
            auth_code_lifetime: 17,
            access_token_lifetime: 42,
            scopes: "openid,custom".to_string(),
            default_scopes: "openid,custom".to_string(),
            challenge: Some("plain,S256".to_string()),
            force_mfa: true,
            client_uri: None,
            contacts: None,
            backchannel_logout_uri: None,
            restrict_group_prefix: Some("team:".to_string()),
            claims: Some(br#"{"tenant":"t1"}"#.to_vec()),
            claims_at_root: true,
            allowed_resources: Some("https://api.example.com".to_string()),
            default_aud: Some("https://aud.example.com".to_string()),
            created_micros: Some(1),
            consent: Some("https://consent.example.com/api".to_string()),
            actor_same_client: true,
        }
    }

    /// What `try_from_dyn_reg` produces for a self-update request: request metadata plus
    /// defaults for everything else.
    fn dyn_client_from_request(confidential: bool) -> Client {
        Client {
            id: "dyn$new".to_string(),
            name: Some("new name".to_string()),
            enabled: true,
            confidential,
            secret: confidential.then(|| b"new secret".to_vec()),
            secret_kid: confidential.then(|| "kid".to_string()),
            redirect_uris: "https://new.example.com/cb".to_string(),
            post_logout_redirect_uris: Some("https://new.example.com/logout".to_string()),
            allowed_origins: None,
            flows_enabled: "authorization_code,refresh_token".to_string(),
            access_token_alg: "EdDSA".to_string(),
            id_token_alg: "EdDSA".to_string(),
            client_uri: Some("https://new.example.com".to_string()),
            contacts: Some("admin@new.example.com".to_string()),
            backchannel_logout_uri: Some("https://new.example.com/bcl".to_string()),
            challenge: (!confidential).then(|| "S256".to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn keep_admin_set_values_on_dyn_update() {
        let current = dyn_client_admin_modified();
        let mut new_client = dyn_client_from_request(false);
        new_client.keep_admin_set_values(current.clone());

        // admin-set / internal values are kept
        assert_eq!(new_client.id, current.id);
        assert_eq!(new_client.enabled, current.enabled);
        assert_eq!(new_client.allowed_origins, current.allowed_origins);
        assert_eq!(new_client.auth_code_lifetime, current.auth_code_lifetime);
        assert_eq!(
            new_client.access_token_lifetime,
            current.access_token_lifetime
        );
        assert_eq!(new_client.scopes, current.scopes);
        assert_eq!(new_client.default_scopes, current.default_scopes);
        assert_eq!(new_client.force_mfa, current.force_mfa);
        assert_eq!(
            new_client.restrict_group_prefix,
            current.restrict_group_prefix
        );
        assert_eq!(new_client.claims, current.claims);
        assert_eq!(new_client.claims_at_root, current.claims_at_root);
        assert_eq!(new_client.allowed_resources, current.allowed_resources);
        assert_eq!(new_client.default_aud, current.default_aud);
        assert_eq!(new_client.created_micros, current.created_micros);
        assert_eq!(new_client.consent, current.consent);
        assert_eq!(new_client.actor_same_client, current.actor_same_client);
        // still public -> the admin's PKCE setting is kept
        assert_eq!(new_client.challenge, current.challenge);

        // the request metadata is applied
        let req = dyn_client_from_request(false);
        assert_eq!(new_client.name, req.name);
        assert_eq!(new_client.confidential, req.confidential);
        assert_eq!(new_client.secret, req.secret);
        assert_eq!(new_client.secret_kid, req.secret_kid);
        assert_eq!(new_client.redirect_uris, req.redirect_uris);
        assert_eq!(
            new_client.post_logout_redirect_uris,
            req.post_logout_redirect_uris
        );
        assert_eq!(new_client.flows_enabled, req.flows_enabled);
        assert_eq!(new_client.access_token_alg, req.access_token_alg);
        assert_eq!(new_client.id_token_alg, req.id_token_alg);
        assert_eq!(new_client.client_uri, req.client_uri);
        assert_eq!(new_client.contacts, req.contacts);
        assert_eq!(
            new_client.backchannel_logout_uri,
            req.backchannel_logout_uri
        );
    }

    #[test]
    fn dyn_update_cannot_add_grant_types() {
        use actix_web::ResponseError;

        let current = Client {
            flows_enabled: "authorization_code,refresh_token".to_string(),
            ..dyn_client_admin_modified()
        };

        // unchanged and narrowed grant types are allowed
        assert!(
            current
                .ensure_dyn_grant_types_allowed(&[
                    GrantType::AuthorizationCode,
                    GrantType::RefreshToken
                ])
                .is_ok()
        );
        assert!(
            current
                .ensure_dyn_grant_types_allowed(&[GrantType::AuthorizationCode])
                .is_ok()
        );

        // adding a grant type is rejected, also next to the existing ones
        for requested in [
            vec![GrantType::ClientCredentials],
            vec![GrantType::AuthorizationCode, GrantType::ClientCredentials],
            vec![GrantType::TokenExchange],
            vec![GrantType::DeviceCode],
            vec![GrantType::Password],
        ] {
            let err = current
                .ensure_dyn_grant_types_allowed(&requested)
                .unwrap_err();
            assert_eq!(err.error, ErrorResponseType::InvalidClientMetadata);
            assert_eq!(err.status_code(), actix_web::http::StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn keep_admin_set_values_on_dyn_update_auth_method_switch() {
        // public -> confidential: the derived challenge (none) applies, the rest is kept
        let current = dyn_client_admin_modified();
        let mut new_client = dyn_client_from_request(true);
        new_client.keep_admin_set_values(current.clone());
        assert!(new_client.confidential);
        assert_eq!(new_client.challenge, None);
        assert!(!new_client.enabled);
        assert_eq!(
            new_client.access_token_lifetime,
            current.access_token_lifetime
        );

        // confidential -> public: the derived challenge (S256) applies
        let current = Client {
            confidential: true,
            challenge: None,
            ..dyn_client_admin_modified()
        };
        let mut new_client = dyn_client_from_request(false);
        new_client.keep_admin_set_values(current);
        assert!(!new_client.confidential);
        assert_eq!(new_client.challenge.as_deref(), Some("S256"));
    }
}
