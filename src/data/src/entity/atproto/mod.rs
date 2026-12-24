// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::database::{Cache, DB};
use crate::entity::atproto::resolver::Did;
use crate::entity::auth_providers::{AuthProvider, AuthProviderType};
use crate::rauthy_config::RauthyConfig;
use rauthy_api_types::atproto::{CallbackParams, OAuthClientMetadata, TokenSet};
use rauthy_api_types::auth_providers::ProviderRequest;
use rauthy_common::constants::{CACHE_TTL_AUTH_PROVIDER_CALLBACK, PROVIDER_ATPROTO};
use rauthy_common::utils::{base64_url_no_pad_encode, get_rand};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::Url;
use serde::{Deserialize, Serialize};
pub use session::{find_session, get_session};
use tracing::info;

mod dns;
mod dpop;
mod resolver;
mod server_agent;
mod session;

/// The ATProto OAuth client. Stateless: every login carries its own DPoP key and state.
pub struct Client;

/// What is cached under the authorization state of one login until the callback arrives.
#[derive(Serialize, Deserialize)]
struct AuthorizeState {
    iss: String,
    /// The PKCS#8 DER of the login's P-256 DPoP key pair.
    dpop_key: Vec<u8>,
    /// The PKCE code verifier (RFC 7636 § 4.1).
    verifier: String,
    /// The DID bound to the session when the flow started with an account identifier. The token's
    /// `sub` must match it, so a server cannot authenticate an arbitrary account. `None` when the
    /// flow started with a server hostname, see the ATProto OAuth Identity Authentication rules.
    #[serde(default)]
    expected_did: Option<String>,
}

impl Client {
    /// The public client metadata document served at `/atproto/client_metadata`.
    #[must_use]
    pub fn client_metadata() -> OAuthClientMetadata {
        let config = RauthyConfig::get();
        let redirect_uris = vec![config.provider_callback_uri.clone()];
        let scope = server_agent::SCOPES.join(" ");

        #[cfg(debug_assertions)]
        let client_id = if config.vars.dev.dev_mode {
            let mut url = Url::parse("http://localhost").expect("valid localhost URL");
            url.query_pairs_mut().extend_pairs(
                redirect_uris
                    .iter()
                    .map(|uri| ("redirect_uri", uri.as_str())),
            );
            url.query_pairs_mut().append_pair("scope", &scope);
            url.to_string()
        } else {
            format!(
                "{}/auth/v1/atproto/client_metadata",
                config.pub_url_with_scheme
            )
        };
        #[cfg(not(debug_assertions))]
        let client_id = format!(
            "{}/auth/v1/atproto/client_metadata",
            config.pub_url_with_scheme
        );

        OAuthClientMetadata {
            client_id,
            redirect_uris,
            scope,
            response_types: vec!["code".to_string()],
            grant_types: vec!["authorization_code".to_string()],
            token_endpoint_auth_method: "none".to_string(),
            dpop_bound_access_tokens: true,
        }
    }

    /// Creates, updates, or deletes the ATProto auth provider row to match the config.
    pub async fn init_provider() -> Result<(), ErrorResponse> {
        info!("Initializing ATProto provider");

        let config = RauthyConfig::get();

        let payload = ProviderRequest {
            name: "ATProto".to_owned(),
            typ: AuthProviderType::Custom.into(),
            enabled: true,
            issuer: PROVIDER_ATPROTO.to_string(),
            authorization_endpoint: String::new(),
            token_endpoint: String::new(),
            userinfo_endpoint: None,
            jwks_endpoint: None,
            use_pkce: true,
            client_secret_basic: false,
            client_secret_post: false,
            auto_onboarding: config.vars.atproto.auto_onboarding,
            // The ATProto email comes from a user-hosted document, so it can never be trusted
            // for auto-linking an existing account.
            auto_link: false,
            hide_login: false,
            client_id: "rauthy".to_owned(),
            client_secret: None,
            apple: None,
            scope: String::new(),
            admin_claim_path: None,
            admin_claim_value: None,
            mfa_claim_path: None,
            mfa_claim_value: None,
            claim_mappings: None,
        };

        match AuthProvider::find_by_iss(payload.issuer.clone()).await {
            Ok(provider) if !config.vars.atproto.enable => {
                AuthProvider::delete(&provider.id).await?;
            }
            Ok(mut provider) if config.vars.atproto.enable => {
                // `auto_onboarding` comes from the config, so an existing row has to follow config
                // changes on restart instead of keeping whatever it was created with. `auto_link`
                // is always denied for ATProto, also on rows an older config created with it on.
                if provider.auto_onboarding != config.vars.atproto.auto_onboarding
                    || provider.auto_link
                {
                    provider.auto_onboarding = config.vars.atproto.auto_onboarding;
                    provider.auto_link = false;
                    provider.save().await?;
                }
            }
            Err(_) if config.vars.atproto.enable => {
                AuthProvider::create(payload).await?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Starts the authorization: resolves the identifier, pushes the authorization request,
    /// and returns the URL the user has to be redirected to. `state` is the single-use
    /// callback id that the authorization server echoes back with the code.
    ///
    /// # Errors
    ///
    /// For an unresolvable identifier, a server that cannot do DPoP with ES256 or requires PAR
    /// without offering it, or a failed PAR request.
    pub async fn authorize(input: &str, state: &str) -> Result<String, ErrorResponse> {
        let (metadata, identity) = resolver::resolve(input).await?;
        if let Some(algs) = &metadata.dpop_signing_alg_values_supported
            && !algs.iter().any(|alg| alg == "ES256")
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "authorization server does not support ES256 for DPoP",
            ));
        }

        let dpop_key = dpop::generate_key()?;
        // RFC 7636 § 4.1 allows 43 to 128 unreserved chars, so 48 alphanumeric chars are in range
        let verifier = get_rand(48);
        let code_challenge = base64_url_no_pad_encode(rauthy_common::sha256!(verifier.as_bytes()));

        let client_metadata = Client::client_metadata();
        let request_uri = server_agent::pushed_authorization_request(
            &metadata,
            &dpop_key,
            server_agent::ParRequest {
                client_id: &client_metadata.client_id,
                redirect_uri: &RauthyConfig::get().provider_callback_uri,
                state,
                code_challenge: &code_challenge,
                login_hint: identity.is_some().then_some(input),
            },
        )
        .await?;

        let expected_did = identity.as_ref().map(|(did, _)| did.to_string());

        DB::hql()
            .put(
                Cache::Atproto,
                state,
                &AuthorizeState {
                    iss: metadata.issuer.clone(),
                    dpop_key,
                    verifier,
                    expected_did,
                },
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;

        let mut url = Url::parse(&metadata.authorization_endpoint).map_err(|_| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!(
                    "invalid authorization endpoint: {}",
                    metadata.authorization_endpoint
                ),
            )
        })?;
        url.query_pairs_mut()
            .append_pair("client_id", &client_metadata.client_id)
            .append_pair("request_uri", &request_uri);
        Ok(url.to_string())
    }

    /// Completes the callback: looks up and removes the authorization state, exchanges the
    /// code, verifies the token issuer, and caches the session. Returns the user's DID.
    ///
    /// `callback_id` is the id of the session completing the callback; the `state` must match
    /// it, so a state from a different login cannot be replayed here.
    ///
    /// # Errors
    ///
    /// For a state that does not belong to the callback session, an unknown or replayed state,
    /// an issuer mismatch, a missing `sub`, or a failed token exchange.
    pub async fn callback(params: CallbackParams, callback_id: &str) -> Result<Did, ErrorResponse> {
        // The state must belong to the session completing the callback, so a state from a
        // different login cannot be replayed here. Checked before the state is removed, so a
        // rejected cross-session attempt does not consume the legitimate session's state.
        if !constant_time_eq::constant_time_eq(params.state.as_bytes(), callback_id.as_bytes()) {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "callback state mismatch for ATProto",
            ));
        }

        // Reading and removing in one atomic step prevents a replayed callback from reusing the
        // state, with no lookup-then-delete race in between
        let state: AuthorizeState = DB::hql()
            .get_remove(Cache::Atproto, params.state.as_str())
            .await?
            .ok_or_else(|| {
                ErrorResponse::new(ErrorResponseType::BadRequest, "unknown authorization state")
            })?;

        let metadata = resolver::authorization_server_metadata(&state.iss).await?;
        // https://datatracker.ietf.org/doc/html/rfc9207#section-2.4
        if let Some(iss) = params.iss {
            if iss != metadata.issuer {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("issuer mismatch: expected {}, got {iss}", metadata.issuer),
                ));
            }
        } else if metadata.authorization_response_iss_parameter_supported == Some(true) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "missing `iss` parameter",
            ));
        }

        let token_response = server_agent::exchange_code(
            &metadata,
            &state.dpop_key,
            &params.state,
            server_agent::TokenRequest {
                client_id: &Client::client_metadata().client_id,
                redirect_uri: &RauthyConfig::get().provider_callback_uri,
                code: &params.code,
                code_verifier: &state.verifier,
            },
        )
        .await?;

        let sub = token_response.sub.ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "missing `sub` in token response",
            )
        })?;
        let did = Did::new(&sub)?;
        // When the flow started with an account identifier, the `sub` must be the DID that was
        // resolved and bound to the session, so a server cannot authenticate an arbitrary account.
        if let Some(expected) = &state.expected_did
            && expected.as_str() != did.as_ref()
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("token `sub` does not match the resolved DID: {sub} != {expected}"),
            ));
        }
        // The token response must be verified before its `sub` can be trusted.
        let aud = resolver::verify_sub_issuer(&did, &metadata.issuer).await?;

        session::store_session(
            &did,
            &session::Session {
                dpop_key: state.dpop_key,
                token_set: TokenSet {
                    iss: metadata.issuer,
                    sub,
                    aud,
                    access_token: token_response.access_token,
                },
            },
        )
        .await?;

        Ok(did)
    }
}
