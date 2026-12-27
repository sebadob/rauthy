//! Sign in with Apple differs from a plain OIDC provider:
//!
//! - The client secret is an ES256 JWT, signed with the `.p8` key of the Apple developer account.
//! - The authorization response arrives as a cross-site `form_post` without any session cookie. It
//!   is stored for the login it belongs to, and the browser gets an opaque ticket for it.
//! - There is no PKCE and no userinfo endpoint, so the `id_token` is fully validated.
//! - The name of the user is only sent by the browser, and only with the first consent.

use crate::acr::Acr;
use crate::database::{Cache, DB};
use crate::entity::auth_providers::custom_data::{AppleCustomData, ProviderCustomDataInner};
use crate::entity::auth_providers::{
    AuthProvider, AuthProviderCallback, AuthProviderIdClaims, AuthProviderTokenSet,
    NewFederatedUserCreated, OidcCodeRequestParams,
};
use crate::entity::jwk::{JWKSPublicKey, JwkKeyPairAlg, RemoteJwks};
use crate::entity::users::User;
use crate::rauthy_config::RauthyConfig;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use jiff::Timestamp;
use rauthy_api_types::auth_providers::{ProviderAppleRequest, ProviderCallbackRequest};
use rauthy_common::constants::{APPLICATION_JSON, CACHE_TTL_AUTH_PROVIDER_CALLBACK};
use rauthy_common::http_client;
use rauthy_common::utils::{base64_url_no_pad_decode, base64_url_no_pad_encode};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::header::ACCEPT;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::pki_types::pem::PemObject;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use tracing::error;

const ISSUER: &str = "https://appleid.apple.com";
/// Apple allows up to 6 months, but each token request signs its own secret.
const CLIENT_SECRET_LIFETIME_SECS: i64 = 300;

const IDX_OPEN: &str = "apple_open_";
const IDX_POST: &str = "apple_post_";

/// The accepted `form_post` response of a login, waiting for the callback page. No `Debug`,
/// because the `code` is a credential.
#[derive(Serialize, Deserialize)]
pub struct AppleFormPost {
    /// What the browser gets instead of the `code`.
    pub ticket: String,
    pub code: String,
    pub nonce: String,
    pub given_name: Option<String>,
    pub family_name: Option<String>,
}

impl AppleFormPost {
    /// Lets the login with this callback id accept exactly one `form_post`.
    pub async fn expect(callback_id: &str, nonce: &str) -> Result<(), ErrorResponse> {
        DB::hql()
            .put(
                Cache::AuthProviderCallback,
                format!("{IDX_OPEN}{callback_id}"),
                &nonce,
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;
        Ok(())
    }

    /// Returns the nonce only for the first response of a login that is waiting for one.
    pub async fn accept(callback_id: &str) -> Result<Option<String>, ErrorResponse> {
        let nonce = DB::hql()
            .get_remove(
                Cache::AuthProviderCallback,
                format!("{IDX_OPEN}{callback_id}"),
            )
            .await?;
        Ok(nonce)
    }

    pub async fn save(&self, callback_id: &str) -> Result<(), ErrorResponse> {
        DB::hql()
            .put(
                Cache::AuthProviderCallback,
                format!("{IDX_POST}{callback_id}"),
                self,
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;
        Ok(())
    }

    async fn find_remove(callback_id: &str) -> Result<Option<Self>, ErrorResponse> {
        let slf = DB::hql()
            .get_remove(
                Cache::AuthProviderCallback,
                format!("{IDX_POST}{callback_id}"),
            )
            .await?;
        Ok(slf)
    }
}

#[derive(Serialize)]
struct ClientSecretHeader<'a> {
    alg: &'static str,
    kid: &'a str,
}

#[derive(Serialize)]
struct ClientSecretClaims<'a> {
    iss: &'a str,
    iat: i64,
    exp: i64,
    aud: &'static str,
    sub: &'a str,
}

#[derive(Deserialize)]
struct IdTokenHeader {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
struct IdTokenClaims {
    iss: String,
    aud: String,
    exp: i64,
    sub: String,
    nonce: Option<String>,
    email: Option<String>,
    /// Apple documents a boolean or the strings `"true"` / `"false"`.
    email_verified: Option<Value>,
}

impl AuthProvider {
    /// `None` for any other type of provider.
    pub(super) fn apple_data(&self) -> Result<Option<AppleCustomData>, ErrorResponse> {
        self.custom_data
            .as_deref()
            .map(|bytes| {
                let ProviderCustomDataInner::Apple(data) =
                    ProviderCustomDataInner::from_bytes(bytes)?;
                Ok(data)
            })
            .transpose()
    }

    /// Applies the Apple credentials of an admin request. `current` is the stored provider of an
    /// update, whose private key is kept if the request has none.
    pub(super) fn apply_apple(
        &mut self,
        apple: ProviderAppleRequest,
        current: Option<&Self>,
    ) -> Result<(), ErrorResponse> {
        self.secret = if let Some(pem) = apple.private_key {
            apple_signing_key(&pem)?;
            Self::secret_encrypted(Some(pem.as_str()))?
        } else if let Some(current) = current
            && current
                .apple_data()?
                .is_some_and(|data| data.key_id == apple.key_id)
        {
            current.secret.clone()
        } else {
            None
        };
        if self.secret.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "A new Apple Key ID needs its private key",
            ));
        }
        let data = ProviderCustomDataInner::Apple(AppleCustomData {
            team_id: apple.team_id,
            key_id: apple.key_id,
        });
        self.custom_data = Some(data.to_bytes()?);

        self.client_secret_post = true;
        self.client_secret_basic = false;
        self.use_pkce = false;

        // Only debug builds in dev mode keep the issuer of the request, for a local mock.
        #[cfg(debug_assertions)]
        let is_mock = RauthyConfig::get().vars.dev.dev_mode;
        #[cfg(not(debug_assertions))]
        let is_mock = false;
        if !is_mock {
            self.issuer = ISSUER.to_string();
        }

        Ok(())
    }

    /// Sets the endpoints that Apple currently publishes in its OpenID configuration.
    pub async fn load_apple_endpoints(&mut self) -> Result<(), ErrorResponse> {
        let config = Self::find_well_known(&self.issuer).await?;
        if config.issuer != self.issuer {
            return Err(ErrorResponse::new(
                ErrorResponseType::Connection,
                "The OpenID configuration of Apple has another issuer",
            ));
        }
        self.authorization_endpoint = config.authorization_endpoint;
        self.token_endpoint = config.token_endpoint;
        self.jwks_endpoint = Some(config.jwks_uri);
        Ok(())
    }

    /// The Return URL for the `form_post`, a sibling of the callback page.
    #[must_use]
    pub fn apple_redirect_uri() -> String {
        let callback_uri = &RauthyConfig::get().provider_callback_uri;
        format!("{}form_post", callback_uri.trim_end_matches("callback"))
    }

    fn apple_client_secret(&self) -> Result<String, ErrorResponse> {
        let pem = Self::secret_cleartext(&self.secret)?.unwrap_or_default();
        let key = apple_signing_key(&pem)?;
        let Some(data) = self.apple_data()? else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "The Apple provider has no Team ID and Key ID",
            ));
        };

        let iat = Timestamp::now().as_second();
        let header = ClientSecretHeader {
            alg: "ES256",
            kid: &data.key_id,
        };
        let claims = ClientSecretClaims {
            iss: &data.team_id,
            iat,
            exp: iat + CLIENT_SECRET_LIFETIME_SECS,
            aud: ISSUER,
            sub: &self.client_id,
        };
        let header = base64_url_no_pad_encode(&serde_json::to_vec(&header)?);
        let claims = base64_url_no_pad_encode(&serde_json::to_vec(&claims)?);
        let input = format!("{header}.{claims}");
        let signature = key
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "Signing the Apple client secret failed",
                )
            })?;

        let signature = base64_url_no_pad_encode(signature.as_ref());

        Ok(format!("{input}.{signature}"))
    }

    async fn validate_apple_id_token(
        &self,
        id_token: &str,
        nonce: &str,
    ) -> Result<(IdTokenClaims, Vec<u8>), ErrorResponse> {
        let invalid = |reason: &str| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Invalid Apple id_token: {reason}"),
            )
        };

        let mut parts = id_token.split('.');
        let header = base64_url_no_pad_decode(parts.next().unwrap_or_default())?;
        let header = serde_json::from_slice::<IdTokenHeader>(&header)?;
        let claims_bytes = base64_url_no_pad_decode(parts.next().unwrap_or_default())?;

        let jwk = JWKSPublicKey::fetch_remote(&RemoteJwks::try_from(self)?, &header.kid).await?;
        if header.alg != "RS256" || jwk.alg != Some(JwkKeyPairAlg::RS256) {
            return Err(invalid("alg"));
        }
        jwk.validate_token_signature(id_token, &mut Vec::with_capacity(256))?;

        let claims = serde_json::from_slice::<IdTokenClaims>(&claims_bytes)?;
        if claims.iss != self.issuer {
            return Err(invalid("iss"));
        }
        if claims.aud != self.client_id {
            return Err(invalid("aud"));
        }
        if claims.exp <= Timestamp::now().as_second() {
            return Err(invalid("exp"));
        }
        if claims.nonce.as_deref() != Some(nonce) {
            return Err(invalid("nonce"));
        }
        if claims.sub.is_empty() {
            return Err(invalid("sub"));
        }

        Ok((claims, claims_bytes))
    }
}

/// Parses a `.p8` key. The error never contains any part of it.
fn apple_signing_key(pem: &str) -> Result<EcdsaKeyPair, ErrorResponse> {
    PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes())
        .ok()
        .and_then(|der| {
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.secret_pkcs8_der()).ok()
        })
        .ok_or_else(|| {
            ErrorResponse::new(ErrorResponseType::BadRequest, "Invalid Apple private key")
        })
}

impl AuthProviderCallback {
    pub async fn extract_user_apple(
        &self,
        provider: &AuthProvider,
        payload: &ProviderCallbackRequest,
    ) -> Result<(User, Option<Acr>, NewFederatedUserCreated), ErrorResponse> {
        let post = AppleFormPost::find_remove(&self.callback_id)
            .await?
            .filter(|post| {
                constant_time_eq::constant_time_eq(post.ticket.as_bytes(), payload.code.as_bytes())
            })
            .ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "No Apple response for this login",
                )
            })?;

        let res = http_client()
            .post(&provider.token_endpoint)
            .header(ACCEPT, APPLICATION_JSON)
            .form(&OidcCodeRequestParams {
                client_id: &provider.client_id,
                client_secret: Some(provider.apple_client_secret()?),
                code: &post.code,
                code_verifier: None,
                grant_type: "authorization_code",
                redirect_uri: &AuthProvider::apple_redirect_uri(),
            })
            .send()
            .await?;
        let status = res.status();
        let tokens = res.json::<AuthProviderTokenSet>().await?;
        let Some(id_token) = tokens.id_token.filter(|_| status.is_success()) else {
            let error = tokens.error.unwrap_or_default();
            let err = format!("Apple token request failed with HTTP {status}: {error}");
            error!("{err}");
            return Err(ErrorResponse::new(ErrorResponseType::Internal, err));
        };

        let (claims, claims_bytes) = provider
            .validate_apple_id_token(&id_token, &post.nonce)
            .await?;
        AuthProviderIdClaims {
            sub: Some(Value::String(claims.sub)),
            email: claims
                .email
                .filter(|email| !email.is_empty())
                .map(Cow::Owned),
            email_verified: claims
                .email_verified
                .map(|v| v == Value::Bool(true) || v == "true"),
            // Sent by the browser and unsigned, so never part of the claims for mapping rules
            given_name: post.given_name.map(Cow::Owned),
            family_name: post.family_name.map(Cow::Owned),
            json_bytes: Some(&claims_bytes),
            // Apple does not emit an `amr` claim according to their ID token documentation, so
            // the federated assurance derivation has nothing to work with and stays `None`
            ..Default::default()
        }
        .validate_update_user(provider, self.link.as_ref())
        .await
    }
}
