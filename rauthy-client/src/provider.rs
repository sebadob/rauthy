use crate::oidc_config::{ClaimMapping, RauthyConfig};
use crate::rauthy_error::RauthyError;
use crate::{DangerAcceptInvalidCerts, RauthyHttpsOnly, VERSION};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

pub(crate) static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
pub(crate) static OIDC_CONFIG: OnceLock<OidcProviderConfig> = OnceLock::new();

#[cfg(feature = "scim")]
pub(crate) static SCIM_TOKEN: OnceLock<String> = OnceLock::new();

#[derive(Debug)]
pub(crate) struct OidcProviderConfig {
    pub auth_url_base: String,
    pub client_id: String,
    pub email_verified: bool,
    pub provider: OidcProvider,
    pub redirect_uri: String,
    pub secret: Option<String>,
    pub admin_claim: ClaimMapping,
    pub user_claim: ClaimMapping,
    pub allowed_audiences: HashSet<String>,
    pub allowed_issuers: HashSet<String>,
}

impl OidcProviderConfig {
    #[allow(clippy::too_many_arguments)]
    async fn build_from_values(
        redirect_uri: String,
        iss: String,
        scope: &[u8],
        client_id: String,
        allowed_audiences: HashSet<String>,
        email_verified: bool,
        secret: Option<String>,
        admin_claim: ClaimMapping,
        user_claim: ClaimMapping,
    ) -> Result<Self, RauthyError> {
        let append = if iss.ends_with('/') {
            ".well-known/openid-configuration"
        } else {
            "/.well-known/openid-configuration"
        };
        let oidc_config_url = format!("{iss}{append}");
        let provider = OidcProvider::fetch(&oidc_config_url).await?;

        let auth_endpoint = &provider.authorization_endpoint;
        let client_id_encoded = percent_encoding::percent_encode(
            client_id.as_bytes(),
            percent_encoding::NON_ALPHANUMERIC,
        );
        let redirect_uri_encoded = percent_encoding::percent_encode(
            redirect_uri.as_bytes(),
            percent_encoding::NON_ALPHANUMERIC,
        );
        let scope = percent_encoding::percent_encode(scope, percent_encoding::NON_ALPHANUMERIC);

        let auth_url_base = format!(
            "{auth_endpoint}?client_id={client_id_encoded}&redirect_uri={redirect_uri_encoded}&\
            response_type=code&code_challenge_method=S256&scope={scope}"
        );

        // We want to provide backwards compatibility to older Rauthy versions for some time, while
        // also making it possible to do a migration to the new format without having an
        // interruption in service.
        //
        // TODO remove the non-/ issuer with v0.14+ and mention the breaking change in the changelog
        let mut allowed_issuers = HashSet::with_capacity(2);
        if iss.ends_with('/') {
            allowed_issuers.insert(iss.trim_end_matches('/').to_string());
        } else {
            allowed_issuers.insert(format!("{iss}/"));
        }
        allowed_issuers.insert(iss);

        Ok(Self {
            auth_url_base,
            client_id,
            email_verified,
            provider,
            redirect_uri,
            secret,
            admin_claim,
            user_claim,
            allowed_audiences,
            allowed_issuers,
        })
    }
}

/// The configured Rauthy OIDC Provider
#[derive(Debug, Serialize, Deserialize)]
pub struct OidcProvider {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub device_authorization_endpoint: String,
    pub token_endpoint: String,
    pub introspection_endpoint: String,
    pub userinfo_endpoint: String,
    pub end_session_endpoint: String,
    pub jwks_uri: String,
    // pub registration_endpoint: String,
    // pub check_session_iframe: String,
    pub grant_types_supported: Vec<String>,
    pub response_types_supported: Vec<String>,
    pub id_token_signing_alg_values_supported: Vec<Algorithm>,
    pub token_endpoint_auth_signing_alg_values_supported: Vec<Algorithm>,
    pub claims_supported: Vec<String>,
    pub scopes_supported: Vec<String>,
    pub code_challenge_methods_supported: Vec<Challenge>,
}

impl OidcProvider {
    #[inline]
    pub(crate) fn config<'a>() -> Result<&'a OidcProviderConfig, RauthyError> {
        match OIDC_CONFIG.get() {
            None => Err(RauthyError::Init("OidcProvider has not been initialized")),
            Some(c) => Ok(c),
        }
    }

    async fn fetch(oidc_config_endpoint: &str) -> Result<Self, RauthyError> {
        let mut slf = Self::client()
            .get(oidc_config_endpoint)
            .send()
            .await?
            .json::<Self>()
            .await?;

        // An IdP that advertises algorithms or challenge methods this client cannot use is not a
        // reason to fail the whole discovery, so they are simply dropped.
        for algs in [
            &mut slf.id_token_signing_alg_values_supported,
            &mut slf.token_endpoint_auth_signing_alg_values_supported,
        ] {
            algs.retain(|alg| *alg != Algorithm::Unknown);
        }
        slf.code_challenge_methods_supported
            .retain(|c| *c != Challenge::Unknown);

        Ok(slf)
    }

    pub async fn setup_from_config(
        config: RauthyConfig,
        redirect_uri: String,
    ) -> Result<(), RauthyError> {
        #[cfg(feature = "scim")]
        SCIM_TOKEN.set(config.scim_token).map_err(|_| {
            RauthyError::Init(
                "OidcProvider::setup_from_config() must only be called once at startup",
            )
        })?;

        let mut issuer = config.iss;

        if !issuer.ends_with('/') {
            issuer.push('/');
        }

        let scope = config.scope.join(" ");
        let config = OidcProviderConfig::build_from_values(
            redirect_uri,
            issuer,
            scope.as_bytes(),
            config.client_id,
            config.allowed_audiences,
            config.email_verified,
            config.secret,
            config.admin_claim,
            config.user_claim,
        )
        .await?;

        OIDC_CONFIG.set(config).unwrap();

        Ok(())
    }

    pub fn init_client(
        root_certificate: Option<reqwest::Certificate>,
        https_only: RauthyHttpsOnly,
        danger_accept_invalid_certs: DangerAcceptInvalidCerts,
    ) -> Result<(), RauthyError> {
        let mut c = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(10))
            .https_only(https_only.bool())
            .danger_accept_invalid_certs(danger_accept_invalid_certs.bool())
            .user_agent(format!("Rauthy OIDC Client v{VERSION}"))
            .brotli(true);

        if let Some(root) = root_certificate {
            c = c.add_root_certificate(root);
        }

        HTTP_CLIENT
            .set(c.build().unwrap())
            .map_err(|_| RauthyError::Init("OidcProvider::init_client must only be called once"))?;

        Ok(())
    }

    #[inline]
    pub(crate) fn client<'a>() -> &'a reqwest::Client {
        HTTP_CLIENT.get().expect(
            "OIDC Client has not been initialized - run OidcProvider::init_client() at startup",
        )
    }
}

/// Rauthy-supported token algorithms.
///
/// `#[serde(other)]` on [`Self::Unknown`] is what keeps a discovery document that advertises an
/// algorithm this build does not know from failing the whole `OidcProvider::init`. It needs no
/// `#[non_exhaustive]`, the catch-all variant is the runtime part of that.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Algorithm {
    RS256,
    RS384,
    RS512,
    EdDSA,
    Ed25519,
    #[serde(other)]
    Unknown,
}

/// Rauthy-supported PKCE challenges, with the same catch-all as [`Algorithm`].
#[allow(non_camel_case_types)]
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Challenge {
    plain,
    S256,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A discovery document with values from a newer Rauthy, or from another IdP, must not fail
    /// the whole config.
    #[test]
    fn unknown_discovery_values_are_catch_all_variants() {
        let json = r#"{
            "issuer": "https://idp.example.com/auth/v1/",
            "authorization_endpoint": "https://idp.example.com/auth/v1/oidc/authorize",
            "device_authorization_endpoint": "https://idp.example.com/auth/v1/device",
            "token_endpoint": "https://idp.example.com/auth/v1/oidc/token",
            "introspection_endpoint": "https://idp.example.com/auth/v1/oidc/introspect",
            "userinfo_endpoint": "https://idp.example.com/auth/v1/oidc/userinfo",
            "end_session_endpoint": "https://idp.example.com/auth/v1/oidc/logout",
            "jwks_uri": "https://idp.example.com/auth/v1/oidc/certs",
            "grant_types_supported": ["authorization_code", "client_credentials"],
            "response_types_supported": ["code"],
            "id_token_signing_alg_values_supported": ["RS256", "EdDSA", "ML-DSA-44", "ML-DSA-65"],
            "token_endpoint_auth_signing_alg_values_supported": ["RS256", "EdDSA", "ML-DSA-44"],
            "claims_supported": ["sub", "email"],
            "scopes_supported": ["openid", "email"],
            "code_challenge_methods_supported": ["S256", "custom"]
        }"#;

        let cfg = serde_json::from_str::<OidcProvider>(json).expect("a discovery document");
        assert_eq!(
            cfg.id_token_signing_alg_values_supported,
            vec![
                Algorithm::RS256,
                Algorithm::EdDSA,
                Algorithm::Unknown,
                Algorithm::Unknown
            ],
            "unknown algs are kept as the catch-all variant"
        );
        assert_eq!(
            cfg.code_challenge_methods_supported,
            vec![Challenge::S256, Challenge::Unknown],
            "unknown challenge methods are kept as the catch-all variant"
        );
    }
}
