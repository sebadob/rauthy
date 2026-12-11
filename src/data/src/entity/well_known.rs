use crate::database::{Cache, DB};
use crate::entity::scopes::Scope;
use crate::rauthy_config::RauthyConfig;
use rauthy_api_types::oidc::{GrantType, TokenType};
use rauthy_common::constants::CACHE_TTL_APP;
use rauthy_common::language::Language;
use rauthy_error::ErrorResponse;
use serde::Serialize;
use utoipa::ToSchema;

/// The struct for the `.well-known` endpoint for automatic OIDC discovery.
///
/// An update on this struct needs an update in `src/bin/tests/handler_generic.rs` as well.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct WellKnown {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub backchannel_logout_supported: bool,
    pub backchannel_logout_session_supported: bool,
    pub device_authorization_endpoint: String,
    pub token_endpoint: String,
    pub introspection_endpoint: String,
    pub revocation_endpoint: String,
    pub userinfo_endpoint: String,
    pub end_session_endpoint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration_endpoint: Option<String>,
    pub jwks_uri: String,
    pub grant_types_supported: [&'static str; 6],
    pub response_types_supported: [&'static str; 1],
    pub subject_types_supported: [&'static str; 1],
    pub id_token_signing_alg_values_supported: Vec<&'static str>,
    pub token_endpoint_auth_methods_supported: [&'static str; 3],
    pub token_endpoint_auth_signing_alg_values_supported: Vec<&'static str>,
    pub claims_supported: [&'static str; 12],
    pub claim_types_supported: [&'static str; 3],
    pub scopes_supported: Vec<String>,
    pub code_challenge_methods_supported: [&'static str; 2],
    pub dpop_signing_alg_values_supported: Vec<&'static str>,
    pub service_documentation: &'static str,
    pub ui_locales_supported: Vec<&'static str>,
    pub claims_parameter_supported: bool,
    /// RFC 9207
    pub authorization_response_iss_parameter_supported: bool,
    /// SEP-991 / draft-jonesmichael-oauth-cimd. Signals that this AS accepts
    /// clients identified by a Client ID Metadata Document URL (Rauthy already
    /// implements this via `ephemeral_from_url`). ChatGPT's custom-connector UI
    /// greys out the CIMD option until the AS discovery doc carries this flag.
    pub client_id_metadata_document_supported: bool,
    /// draft-ietf-oauth-identity-assertion-authz-grant §7.1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_chaining_requested_token_types_supported: Option<[&'static str; 1]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_jag_signing_alg_values_supported: Option<Vec<&'static str>>,
}

// Versioned, because the cached document is shared across the cluster and its contents change
// with releases: after an upgrade, the new version builds its own document instead of serving
// the one cached by the previous version. This does not cover a rollback to a version whose
// entry is still cached, or `rebuild()`, which only refreshes the current version's entry, so
// other versions may serve a stale document until it expires after `CACHE_TTL_APP`.
static IDX: &str = concat!(".well-known-", env!("CARGO_PKG_VERSION"));

impl WellKnown {
    pub async fn json() -> Result<String, ErrorResponse> {
        let client = DB::hql();
        if let Some(slf) = client.get(Cache::App, IDX).await? {
            return Ok(slf);
        }

        let scopes = Scope::find_all()
            .await?
            .into_iter()
            .map(|s| s.name)
            .collect::<Vec<String>>();
        let slf = Self::new(scopes);
        let json = serde_json::to_string(&slf)?;

        client.put(Cache::App, IDX, &json, CACHE_TTL_APP).await?;

        Ok(json)
    }

    /// Rebuilds the WellKnown, serializes it as json and updates it inside the cache.
    /// Should be called after any update on the Scopes.
    pub async fn rebuild() -> Result<(), ErrorResponse> {
        let scopes = Scope::find_all()
            .await?
            .into_iter()
            .map(|s| s.name)
            .collect::<Vec<String>>();
        let slf = Self::new(scopes);
        let json = serde_json::to_string(&slf)?;

        DB::hql().put(Cache::App, IDX, &json, CACHE_TTL_APP).await?;

        Ok(())
    }
}

impl WellKnown {
    #[must_use]
    pub fn new(scopes_supported: Vec<String>) -> Self {
        let issuer = &RauthyConfig::get().issuer;

        let authorization_endpoint = format!("{issuer}oidc/authorize");
        let device_authorization_endpoint = format!("{issuer}oidc/device");
        let token_endpoint = format!("{issuer}oidc/token");
        let introspection_endpoint = format!("{issuer}oidc/introspect");
        let revocation_endpoint = format!("{issuer}oidc/token/revoke");
        let userinfo_endpoint = format!("{issuer}oidc/userinfo");
        let registration_endpoint = RauthyConfig::get()
            .vars
            .dynamic_clients
            .enable
            .then_some(format!("{issuer}clients_dyn"));
        let end_session_endpoint = format!("{issuer}oidc/logout");
        let jwks_uri = format!("{issuer}oidc/certs");

        // Filter all available languages
        let langs = &RauthyConfig::get().vars.i18n.filter_lang_common;
        let id_jag = !RauthyConfig::get().vars.id_jag.audiences.is_empty();
        let ui_locales_supported = Language::all_available()
            .into_iter()
            .filter(|l| langs.iter().any(|f| l.starts_with(&f.as_ref()[..2])))
            .collect::<Vec<&str>>();

        WellKnown {
            issuer: String::from(issuer),
            authorization_endpoint,
            backchannel_logout_supported: true,
            backchannel_logout_session_supported: true,
            device_authorization_endpoint,
            token_endpoint,
            introspection_endpoint,
            revocation_endpoint,
            userinfo_endpoint,
            end_session_endpoint,
            registration_endpoint,
            jwks_uri,
            grant_types_supported: [
                GrantType::AuthorizationCode.as_str(),
                GrantType::ClientCredentials.as_str(),
                GrantType::Password.as_str(),
                GrantType::RefreshToken.as_str(),
                GrantType::DeviceCode.as_str(),
                GrantType::TokenExchange.as_str(),
            ],
            response_types_supported: ["code"],
            subject_types_supported: ["public"],
            id_token_signing_alg_values_supported: Self::signing_algs(),
            // `none`: public clients, including ephemeral (CIMD) clients, authenticate at the
            // token endpoint with PKCE only.
            token_endpoint_auth_methods_supported: [
                "client_secret_post",
                "client_secret_basic",
                "none",
            ],
            token_endpoint_auth_signing_alg_values_supported: Self::signing_algs(),
            claims_supported: [
                "iss",
                "azp",
                "amr",
                "sub",
                "preferred_username",
                "email",
                "email_verified",
                "given_name",
                "family_name",
                "roles",
                "groups",
                "custom",
            ],
            claim_types_supported: ["normal", "aggregated", "distributed"],
            scopes_supported,
            code_challenge_methods_supported: ["plain", "S256"],
            dpop_signing_alg_values_supported: Self::signing_algs(),
            service_documentation: "https://sebadob.github.io/rauthy/",
            ui_locales_supported,
            claims_parameter_supported: true,
            authorization_response_iss_parameter_supported: true,
            client_id_metadata_document_supported: RauthyConfig::get()
                .vars
                .ephemeral_clients
                .enable,
            identity_chaining_requested_token_types_supported: id_jag
                .then_some([TokenType::IdJag.as_str()]),
            id_jag_signing_alg_values_supported: id_jag.then_some(Self::signing_algs()),
        }
    }

    /// The signing algorithms this AS signs tokens with, in the order it publishes them. `ML-DSA`
    /// is only listed while `access.pqc_signatures_enabled` generates its keys, because RFC 9964
    /// puts the resulting `AKP` keys into the very same `jwks_uri` these lists describe.
    fn signing_algs() -> Vec<&'static str> {
        let mut algs = vec!["RS256", "RS384", "RS512", "EdDSA", "Ed25519"];
        if RauthyConfig::get().vars.access.pqc_signatures_enabled {
            algs.extend_from_slice(&["ML-DSA-44", "ML-DSA-65"]);
        }
        algs
    }
}
