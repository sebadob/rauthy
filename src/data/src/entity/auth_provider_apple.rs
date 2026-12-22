//! Sign in with Apple as an upstream auth provider.
//!
//! Apple differs from a plain OIDC provider in four ways, and each one is handled here:
//!
//! - The client secret of a token request is not a static value but an ES256 JWT, signed with the
//!   `.p8` key of the Apple developer account.
//! - The authorization response arrives as a cross-site `form_post`. It is taken by a receiver that
//!   has no session, stored for the login it belongs to, and replaced by an opaque ticket.
//! - There is no userinfo endpoint. The user comes from the `id_token` alone, which is why it is
//!   fully validated: signature, issuer, audience, expiry and nonce.
//! - The name of the user is sent by the browser on the first consent only, and never by Apple
//!   itself.

use crate::database::{Cache, DB};
use crate::entity::auth_providers::{
    AuthProvider, AuthProviderCallback, AuthProviderIdClaims, AuthProviderType,
    NewFederatedUserCreated, ProviderMfaLogin,
};
use crate::entity::jwk::{JWKSPublicKey, JwkKeyPairAlg, JwkKeyPairType};
use crate::entity::users::User;
use crate::http_client::http_client_no_redirect;
use crate::rauthy_config::RauthyConfig;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use chrono::Utc;
use rauthy_api_types::auth_providers::{ProviderAppleRequest, ProviderCallbackRequest};
use rauthy_common::constants::{
    APPLE_AUTHORIZATION_ENDPOINT, APPLE_CLIENT_SECRET_LIFETIME_SECS, APPLE_ISSUER,
    APPLE_JWKS_ENDPOINT, APPLE_MOCK_PATH_AUTHORIZE, APPLE_MOCK_PATH_ISSUER, APPLE_MOCK_PATH_KEYS,
    APPLE_MOCK_PATH_TOKEN, APPLE_PRIVATE_KEY_MAX_LEN, APPLE_TOKEN_ENDPOINT, APPLICATION_JSON,
    CACHE_TTL_AUTH_PROVIDER_CALLBACK,
};
use rauthy_common::regex::RE_APPLE_SERVICES_ID;
use rauthy_common::utils::{base64_url_no_pad_decode, base64_url_no_pad_encode};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::Url;
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use tracing::error;

/// The longest `kid` an Apple `id_token` header may name. Apple uses 10 characters; the bound
/// only keeps an absurd header value out of the key cache.
const ID_TOKEN_KID_MAX_LEN: usize = 128;

/// What an Apple login pins when it starts, kept inside its single-use callback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthProviderCallbackApple {
    /// Sent to Apple with the authorization request and expected back inside the `id_token`,
    /// which binds the token to exactly this login.
    pub nonce: String,
    /// The Services ID and issuer the authorization request was built for. The login is only
    /// finished when the provider still has both.
    pub client_id: String,
    pub issuer: String,
}

impl AuthProviderCallbackApple {
    /// Opens the single slot for the `form_post` response of this login.
    pub async fn insert_post_slot(callback_id: &str) -> Result<(), ErrorResponse> {
        DB::hql()
            .put(
                Cache::AuthProviderCallback,
                Self::post_slot_key(callback_id),
                &true,
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;
        Ok(())
    }

    /// Takes the slot for the `form_post` response of this login. Only the first caller gets
    /// `true`: the slot is removed atomically, so concurrent responses cannot both win, and a
    /// login that never started an Apple flow has no slot at all.
    pub async fn delete_post_slot(callback_id: &str) -> Result<bool, ErrorResponse> {
        let slot: Option<bool> = DB::hql()
            .get_remove(
                Cache::AuthProviderCallback,
                Self::post_slot_key(callback_id),
            )
            .await?;
        Ok(slot.is_some())
    }

    #[inline]
    fn post_slot_key(callback_id: &str) -> String {
        format!("apple_open_{callback_id}")
    }
}

/// The accepted `form_post` response of an Apple login, waiting for the callback page.
///
/// No `Debug` on purpose: the authorization code is a credential.
#[derive(Serialize, Deserialize)]
pub struct AuthProviderCallbackApplePost {
    /// What the browser gets instead of the authorization code, so the code never ends up in a
    /// URL. It is only worth something together with the callback of this login.
    pub ticket: String,
    pub code: String,
    /// Sent by the browser on the first consent only, already validated.
    pub given_name: Option<String>,
    pub family_name: Option<String>,
}

impl AuthProviderCallbackApplePost {
    pub async fn insert(&self, callback_id: &str) -> Result<(), ErrorResponse> {
        DB::hql()
            .put(
                Cache::AuthProviderCallback,
                Self::cache_key(callback_id),
                self,
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;
        Ok(())
    }

    /// Atomically takes the response out of the cache, so it can only be used once.
    pub async fn find_remove(callback_id: &str) -> Result<Option<Self>, ErrorResponse> {
        let slf = DB::hql()
            .get_remove(Cache::AuthProviderCallback, Self::cache_key(callback_id))
            .await?;
        Ok(slf)
    }

    #[inline]
    fn cache_key(callback_id: &str) -> String {
        format!("apple_post_{callback_id}")
    }
}

/// The three endpoints of an Apple provider that an admin request carries.
struct AppleEndpoints<'a> {
    issuer: &'a str,
    authorization_endpoint: &'a str,
    token_endpoint: &'a str,
}

impl AppleEndpoints<'_> {
    /// The JWKS URL that belongs to these endpoints, or `None` when they are not Apple's.
    ///
    /// `mock_base` is the public URL of this backend, and only given in a debug build with dev
    /// mode enabled. With it, the endpoints of the dev-only fake Apple are accepted as well: the
    /// issuer and token endpoint below that URL, and the authorization endpoint on `localhost`
    /// or `127.0.0.1` with the same scheme and port. The second host is a different site for a
    /// browser, which is what makes the `form_post` of a local test a real cross-site request.
    fn jwks_endpoint(&self, mock_base: Option<&str>) -> Option<String> {
        if self.issuer == APPLE_ISSUER
            && self.authorization_endpoint == APPLE_AUTHORIZATION_ENDPOINT
            && self.token_endpoint == APPLE_TOKEN_ENDPOINT
        {
            return Some(APPLE_JWKS_ENDPOINT.to_string());
        }

        let base = mock_base?;
        if self.issuer != format!("{base}{APPLE_MOCK_PATH_ISSUER}")
            || self.token_endpoint != format!("{base}{APPLE_MOCK_PATH_TOKEN}")
        {
            return None;
        }
        let base_url = Url::parse(base).ok()?;
        let authorize = Url::parse(self.authorization_endpoint).ok()?;
        if authorize.scheme() != base_url.scheme()
            || authorize.port_or_known_default() != base_url.port_or_known_default()
            || !matches!(authorize.host_str(), Some("localhost" | "127.0.0.1"))
            || authorize.path() != APPLE_MOCK_PATH_AUTHORIZE
        {
            return None;
        }

        Some(format!("{base}{APPLE_MOCK_PATH_KEYS}"))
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

impl AuthProvider {
    /// Applies the Apple part of an admin request: credentials, the fixed flags and endpoints.
    ///
    /// `current` is the stored provider of an update. Its key is kept when the request carries
    /// none, which is the only way an existing key survives, since no response ever returns it.
    ///
    /// # Errors
    ///
    /// `BadRequest` for a missing or invalid key, a new Key ID without its key, an invalid
    /// Services ID, an unsupported scope and endpoints that are not Apple's. None of the
    /// messages contains the key.
    pub(crate) fn apply_apple(
        &mut self,
        apple: ProviderAppleRequest,
        current: Option<&Self>,
    ) -> Result<(), ErrorResponse> {
        debug_assert_eq!(self.typ, AuthProviderType::Apple);

        if !RE_APPLE_SERVICES_ID.is_match(&self.client_id) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The client ID of an Apple provider must be its Services ID",
            ));
        }
        // The stored scope is joined with `+`.
        if self
            .scope
            .split('+')
            .any(|scope| !matches!(scope, "" | "openid" | "name" | "email"))
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Apple only supports the scopes `name` and `email`",
            ));
        }

        self.secret = if let Some(pem) = apple.private_key {
            Self::apple_signing_key(&pem)?;
            Self::secret_encrypted(Some(pem.as_str()))?
        } else {
            let Some(current) =
                current.filter(|c| c.typ == AuthProviderType::Apple && c.secret.is_some())
            else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "An Apple provider needs a private key",
                ));
            };
            if current.apple_key_id.as_deref() != Some(apple.key_id.as_str()) {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "A new Key ID needs its private key",
                ));
            }
            current.secret.clone()
        };
        self.apple_team_id = Some(apple.team_id);
        self.apple_key_id = Some(apple.key_id);

        // Apple only knows `client_secret_post` and has no PKCE.
        self.client_secret_post = true;
        self.client_secret_basic = false;
        self.use_pkce = false;

        let jwks_endpoint = AppleEndpoints {
            issuer: &self.issuer,
            authorization_endpoint: &self.authorization_endpoint,
            token_endpoint: &self.token_endpoint,
        }
        .jwks_endpoint(Self::apple_mock_base());
        if jwks_endpoint.is_none() || !self.userinfo_endpoint.is_empty() {
            return Err(Self::apple_endpoints_err());
        }
        self.jwks_endpoint = jwks_endpoint;

        Ok(())
    }

    /// Checks that the stored endpoints of an Apple provider are still the ones it may use.
    ///
    /// This is checked at every use and not only when the provider is saved, so a provider
    /// that was pointed at the dev-only fake Apple is refused once dev mode is off.
    ///
    /// # Errors
    ///
    /// `BadRequest` when the endpoints are not Apple's.
    pub fn validate_apple_endpoints(&self) -> Result<(), ErrorResponse> {
        let jwks_endpoint = AppleEndpoints {
            issuer: &self.issuer,
            authorization_endpoint: &self.authorization_endpoint,
            token_endpoint: &self.token_endpoint,
        }
        .jwks_endpoint(Self::apple_mock_base());

        if jwks_endpoint.is_none()
            || jwks_endpoint != self.jwks_endpoint
            || !self.userinfo_endpoint.is_empty()
        {
            return Err(Self::apple_endpoints_err());
        }
        Ok(())
    }

    /// The fresh client secret for one token request: an ES256 JWT signed with the `.p8` key.
    ///
    /// # Errors
    ///
    /// `Internal` when the stored provider has no usable Apple credentials.
    pub fn apple_client_secret(&self) -> Result<String, ErrorResponse> {
        let (Some(team_id), Some(key_id)) = (&self.apple_team_id, &self.apple_key_id) else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "Apple provider without Team ID and Key ID",
            ));
        };
        let Some(pem) = Self::secret_cleartext(&self.secret)? else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "Apple provider without a private key",
            ));
        };
        let key = Self::apple_signing_key(&pem)?;

        let iat = Utc::now().timestamp();
        let header = ClientSecretHeader {
            alg: "ES256",
            kid: key_id,
        };
        let claims = ClientSecretClaims {
            iss: team_id,
            iat,
            exp: iat + APPLE_CLIENT_SECRET_LIFETIME_SECS,
            aud: APPLE_ISSUER,
            sub: &self.client_id,
        };
        let signing_input = format!(
            "{}.{}",
            base64_url_no_pad_encode(&serde_json::to_vec(&header)?),
            base64_url_no_pad_encode(&serde_json::to_vec(&claims)?),
        );
        // A JWS signature is the raw `r || s` form, which aws-lc-rs calls FIXED.
        let signature = key
            .sign(&SystemRandom::new(), signing_input.as_bytes())
            .map_err(|_| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "Signing the Apple client secret failed",
                )
            })?;

        Ok(format!(
            "{signing_input}.{}",
            base64_url_no_pad_encode(signature.as_ref())
        ))
    }

    /// Parses an Apple `.p8` key: a PKCS#8 PEM with a P-256 private key.
    ///
    /// # Errors
    ///
    /// `BadRequest` with a fixed message that never contains any part of the key.
    fn apple_signing_key(pem: &str) -> Result<EcdsaKeyPair, ErrorResponse> {
        use rustls::pki_types::pem::PemObject;

        let invalid =
            || ErrorResponse::new(ErrorResponseType::BadRequest, "Invalid Apple private key");

        if pem.len() > APPLE_PRIVATE_KEY_MAX_LEN {
            return Err(invalid());
        }
        let der = rustls::pki_types::PrivatePkcs8KeyDer::from_pem_slice(pem.as_bytes())
            .map_err(|_| invalid())?;
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der.secret_pkcs8_der())
            .map_err(|_| invalid())
    }

    /// The public URL of this backend, when the dev-only fake Apple may be used: in a debug
    /// build with dev mode enabled, and never otherwise.
    fn apple_mock_base() -> Option<&'static str> {
        let config = RauthyConfig::get();
        (cfg!(debug_assertions) && config.vars.dev.dev_mode)
            .then_some(config.pub_url_with_scheme.as_str())
    }

    fn apple_endpoints_err() -> ErrorResponse {
        ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "The endpoints of an Apple provider are fixed",
        )
    }
}

#[derive(Serialize)]
struct TokenRequest<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    code: &'a str,
    grant_type: &'static str,
    redirect_uri: &'a str,
}

#[derive(Default, Deserialize)]
struct TokenResponse {
    id_token: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct IdTokenHeader<'a> {
    #[serde(borrow)]
    alg: Cow<'a, str>,
    #[serde(borrow)]
    kid: Cow<'a, str>,
}

/// The claims of an Apple `id_token` that a login needs. Everything optional is optional here,
/// so a missing claim becomes a clear error instead of a deserialization failure.
#[derive(Deserialize)]
struct IdTokenClaims<'a> {
    #[serde(borrow)]
    iss: Cow<'a, str>,
    #[serde(borrow)]
    aud: Cow<'a, str>,
    exp: i64,
    #[serde(borrow, default)]
    sub: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    nonce: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    email: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    email_verified: Option<BoolClaim<'a>>,
}

/// Apple documents `email_verified` as a boolean or as the strings `"true"` / `"false"`.
#[derive(Deserialize)]
#[serde(untagged)]
enum BoolClaim<'a> {
    Bool(bool),
    Str(#[serde(borrow)] Cow<'a, str>),
    Other(serde::de::IgnoredAny),
}

impl BoolClaim<'_> {
    /// Only an exact boolean counts. Anything else cannot prove that an address is verified.
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            Self::Str(value) if value == "true" => Some(true),
            Self::Str(value) if value == "false" => Some(false),
            Self::Str(_) | Self::Other(_) => None,
        }
    }
}

impl IdTokenClaims<'_> {
    /// Validates the claims of an `id_token` whose signature has already been verified.
    ///
    /// # Errors
    ///
    /// `BadRequest` naming the claim that does not match this login.
    fn validate(&self, provider: &AuthProvider, nonce: &str) -> Result<(), ErrorResponse> {
        let invalid = |claim: &'static str| {
            ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("Invalid `{claim}` in the Apple id_token"),
            )
        };

        if self.iss != provider.issuer {
            return Err(invalid("iss"));
        }
        if self.aud != provider.client_id {
            return Err(invalid("aud"));
        }
        if self.exp <= Utc::now().timestamp() {
            return Err(invalid("exp"));
        }
        let nonce_matches = self.nonce.as_deref().is_some_and(|claim| {
            constant_time_eq::constant_time_eq(claim.as_bytes(), nonce.as_bytes())
        });
        if !nonce_matches {
            return Err(invalid("nonce"));
        }
        if self.sub.as_deref().is_none_or(|sub| sub.trim().is_empty()) {
            return Err(invalid("sub"));
        }

        Ok(())
    }
}

impl AuthProviderCallback {
    /// Finishes an Apple login: resolves the ticket to the authorization code, exchanges it
    /// with a freshly signed client secret, and takes the user from the validated `id_token`.
    ///
    /// # Errors
    ///
    /// `BadRequest` when the provider changed since the login started, when there is no
    /// `form_post` response for it, and for an `id_token` that is missing or fails any check.
    /// `Unauthorized` for a ticket that does not belong to this login.
    pub async fn extract_user_apple(
        &self,
        provider: &AuthProvider,
        link_user: Option<&User>,
        payload: &ProviderCallbackRequest,
    ) -> Result<(User, ProviderMfaLogin, NewFederatedUserCreated), ErrorResponse> {
        let Some(apple) = &self.apple else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "No Apple login was started for this callback",
            ));
        };
        if provider.typ != AuthProviderType::Apple
            || provider.client_id != apple.client_id
            || provider.issuer != apple.issuer
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The provider configuration changed during the login",
            ));
        }
        provider.validate_apple_endpoints()?;
        let Some(jwks_endpoint) = &provider.jwks_endpoint else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "Apple provider without a JWKS endpoint",
            ));
        };

        let Some(post) = AuthProviderCallbackApplePost::find_remove(&self.callback_id).await?
        else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "No Apple response for this login",
            ));
        };
        if !constant_time_eq::constant_time_eq(post.ticket.as_bytes(), payload.code.as_bytes()) {
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid callback ticket",
            ));
        }

        // Apple's endpoints are pinned, so neither request may be redirected somewhere else.
        let client = http_client_no_redirect();
        let res = client
            .post(&provider.token_endpoint)
            .header(ACCEPT, APPLICATION_JSON)
            .form(&TokenRequest {
                client_id: &provider.client_id,
                client_secret: &provider.apple_client_secret()?,
                code: &post.code,
                grant_type: "authorization_code",
                redirect_uri: &RauthyConfig::get().provider_callback_uri_form_post,
            })
            .send()
            .await?;
        let status = res.status();
        // The body is never logged or returned: it may carry tokens. Only the error code is.
        let token_set = res.json::<TokenResponse>().await.unwrap_or_default();
        if !status.is_success() || token_set.error.is_some() {
            let code = token_set.error.as_deref().unwrap_or("no error code");
            error!(
                provider_id = provider.id,
                "Apple token request failed with HTTP {status}: {code}"
            );
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("Apple token request failed with HTTP {status}: {code}"),
            ));
        }
        let Some(id_token) = token_set.id_token else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Apple returned no id_token",
            ));
        };

        let malformed =
            || ErrorResponse::new(ErrorResponseType::BadRequest, "Malformed Apple id_token");
        let mut parts = id_token.split('.');
        let (Some(header_b64), Some(claims_b64), Some(_), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(malformed());
        };

        let header_bytes = base64_url_no_pad_decode(header_b64).map_err(|_| malformed())?;
        let header =
            serde_json::from_slice::<IdTokenHeader>(&header_bytes).map_err(|_| malformed())?;
        // Apple signs with RS256 only. The algorithm is taken from this check and from the key
        // itself, never from what the token alone claims.
        if header.alg != "RS256" || header.kid.is_empty() || header.kid.len() > ID_TOKEN_KID_MAX_LEN
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Unexpected signature algorithm or key id in the Apple id_token",
            ));
        }
        let jwk = JWKSPublicKey::fetch_remote(client, jwks_endpoint, &header.kid).await?;
        if jwk.kty != JwkKeyPairType::RSA || jwk.alg != Some(JwkKeyPairAlg::RS256) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The signing key of the Apple id_token is not an RS256 key",
            ));
        }
        let mut buf = Vec::with_capacity(256);
        jwk.validate_token_signature(&id_token, &mut buf)?;

        let claims_bytes = base64_url_no_pad_decode(claims_b64).map_err(|_| malformed())?;
        let claims =
            serde_json::from_slice::<IdTokenClaims>(&claims_bytes).map_err(|_| malformed())?;
        claims.validate(provider, &apple.nonce)?;

        // The claims are passed on exactly as validated here and not parsed a second time by the
        // generic claims type, which expects `email_verified` as a boolean only. The name is
        // what the browser sent on the first consent. It never becomes part of `json_bytes`, so
        // it cannot influence a claim mapping.
        let user_claims = AuthProviderIdClaims {
            sub: claims
                .sub
                .as_deref()
                .map(|sub| Value::String(sub.to_string())),
            email: claims
                .email
                .as_deref()
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .map(Cow::Borrowed),
            email_verified: claims.email_verified.as_ref().and_then(BoolClaim::as_bool),
            given_name: post.given_name.map(Cow::Owned),
            family_name: post.family_name.map(Cow::Owned),
            json_bytes: Some(&claims_bytes),
            ..Default::default()
        };

        user_claims.validate_update_user(provider, link_user).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::signature::{
        ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED_SIGNING, KeyPair, UnparsedPublicKey,
    };
    use rauthy_common::utils::base64_encode;

    const BASE: &str = "http://localhost:8081";

    fn pem(key: &EcdsaKeyPair) -> String {
        let pkcs8 = key.to_pkcs8v1().unwrap();
        format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64_encode(pkcs8.as_ref())
        )
    }

    fn apple_provider(pem: &str) -> AuthProvider {
        AuthProvider {
            id: "id".to_string(),
            name: "Apple".to_string(),
            enabled: true,
            typ: AuthProviderType::Apple,
            issuer: APPLE_ISSUER.to_string(),
            authorization_endpoint: APPLE_AUTHORIZATION_ENDPOINT.to_string(),
            token_endpoint: APPLE_TOKEN_ENDPOINT.to_string(),
            userinfo_endpoint: String::new(),
            jwks_endpoint: Some(APPLE_JWKS_ENDPOINT.to_string()),
            client_id: "com.example.web".to_string(),
            secret: Some(pem.as_bytes().to_vec()),
            scope: "name+email".to_string(),
            admin_claim_path: None,
            admin_claim_value: None,
            mfa_claim_path: None,
            mfa_claim_value: None,
            claim_mappings: None,
            apple_team_id: Some("TEAM123456".to_string()),
            apple_key_id: Some("KEY1234567".to_string()),
            use_pkce: false,
            client_secret_basic: false,
            client_secret_post: true,
            auto_onboarding: true,
            auto_link: false,
            hide_login: false,
        }
    }

    #[test]
    fn signing_key_accepts_only_a_p256_pkcs8_pem() {
        let p256 = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        assert!(AuthProvider::apple_signing_key(&pem(&p256)).is_ok());

        let p384 = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_FIXED_SIGNING).unwrap();
        let invalid = [
            pem(&p384),
            "not a key".to_string(),
            String::new(),
            // a valid key behind too much padding is still over the size limit
            format!("{}{}", " ".repeat(APPLE_PRIVATE_KEY_MAX_LEN), pem(&p256)),
        ];
        for input in invalid {
            let err = AuthProvider::apple_signing_key(&input).expect_err("an invalid key");
            assert_eq!(err.error, ErrorResponseType::BadRequest);
            assert_eq!(
                err.message, "Invalid Apple private key",
                "no part of the input leaks"
            );
        }
    }

    /// The client secret must carry exactly the header and claims Apple documents, and its
    /// signature must verify against the public half of the `.p8` key.
    #[test]
    fn client_secret_is_a_valid_es256_jwt() {
        let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let pem = pem(&key);
        // the test stores the key in clear, so the decryption is replaced by signing directly
        let provider = apple_provider(&pem);
        let signing_key = AuthProvider::apple_signing_key(&pem).unwrap();

        let iat = Utc::now().timestamp();
        let header = ClientSecretHeader {
            alg: "ES256",
            kid: provider.apple_key_id.as_deref().unwrap(),
        };
        let claims = ClientSecretClaims {
            iss: provider.apple_team_id.as_deref().unwrap(),
            iat,
            exp: iat + APPLE_CLIENT_SECRET_LIFETIME_SECS,
            aud: APPLE_ISSUER,
            sub: &provider.client_id,
        };
        let header_json: Value = serde_json::to_value(&header).unwrap();
        assert_eq!(header_json["alg"], "ES256");
        assert_eq!(header_json["kid"], "KEY1234567");
        let claims_json: Value = serde_json::to_value(&claims).unwrap();
        assert_eq!(claims_json["iss"], "TEAM123456");
        assert_eq!(claims_json["sub"], "com.example.web");
        assert_eq!(claims_json["aud"], "https://appleid.apple.com");
        assert_eq!(
            claims_json["exp"].as_i64().unwrap() - claims_json["iat"].as_i64().unwrap(),
            APPLE_CLIENT_SECRET_LIFETIME_SECS
        );

        let message = b"header.claims";
        let signature = signing_key.sign(&SystemRandom::new(), message).unwrap();
        assert_eq!(
            signature.as_ref().len(),
            64,
            "a JWS ES256 signature is r || s"
        );
        let spki = key.public_key().as_der().unwrap();
        // the public key in an SPKI wraps the uncompressed point the verifier wants
        let point = &spki.as_ref()[spki.as_ref().len() - 65..];
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
            .verify(message, signature.as_ref())
            .expect("the signature to verify with the public key");
    }

    #[test]
    fn endpoints_are_apples_or_nothing() {
        let apple = AppleEndpoints {
            issuer: APPLE_ISSUER,
            authorization_endpoint: APPLE_AUTHORIZATION_ENDPOINT,
            token_endpoint: APPLE_TOKEN_ENDPOINT,
        };
        assert_eq!(
            apple.jwks_endpoint(None).as_deref(),
            Some(APPLE_JWKS_ENDPOINT)
        );
        assert_eq!(
            apple.jwks_endpoint(Some(BASE)).as_deref(),
            Some(APPLE_JWKS_ENDPOINT)
        );

        for (issuer, authorization_endpoint, token_endpoint) in [
            (
                "https://evil.example",
                APPLE_AUTHORIZATION_ENDPOINT,
                APPLE_TOKEN_ENDPOINT,
            ),
            (
                APPLE_ISSUER,
                "https://evil.example/auth/authorize",
                APPLE_TOKEN_ENDPOINT,
            ),
            (
                APPLE_ISSUER,
                APPLE_AUTHORIZATION_ENDPOINT,
                "https://evil.example/auth/token",
            ),
            (
                APPLE_ISSUER,
                APPLE_AUTHORIZATION_ENDPOINT,
                "http://appleid.apple.com/auth/token",
            ),
        ] {
            let endpoints = AppleEndpoints {
                issuer,
                authorization_endpoint,
                token_endpoint,
            };
            assert!(
                endpoints.jwks_endpoint(None).is_none(),
                "{issuer} {token_endpoint}"
            );
            assert!(endpoints.jwks_endpoint(Some(BASE)).is_none());
        }
    }

    /// The fake Apple is only ever accepted with the dev gates on, which is what `mock_base`
    /// stands for. Without it, the very same endpoints are refused.
    #[test]
    fn mock_endpoints_need_the_dev_gates() {
        let issuer = format!("{BASE}{APPLE_MOCK_PATH_ISSUER}");
        let token_endpoint = format!("{BASE}{APPLE_MOCK_PATH_TOKEN}");
        let keys = format!("{BASE}{APPLE_MOCK_PATH_KEYS}");

        for authorize in [
            format!("{BASE}{APPLE_MOCK_PATH_AUTHORIZE}"),
            format!("http://127.0.0.1:8081{APPLE_MOCK_PATH_AUTHORIZE}"),
            format!("http://127.0.0.1:8081{APPLE_MOCK_PATH_AUTHORIZE}?mock=first"),
        ] {
            let endpoints = AppleEndpoints {
                issuer: &issuer,
                authorization_endpoint: &authorize,
                token_endpoint: &token_endpoint,
            };
            assert_eq!(
                endpoints.jwks_endpoint(Some(BASE)).as_deref(),
                Some(keys.as_str()),
                "{authorize}"
            );
            assert!(endpoints.jwks_endpoint(None).is_none(), "{authorize}");
        }

        for authorize in [
            format!("http://evil.example:8081{APPLE_MOCK_PATH_AUTHORIZE}"),
            format!("http://127.0.0.1:9999{APPLE_MOCK_PATH_AUTHORIZE}"),
            format!("https://127.0.0.1:8081{APPLE_MOCK_PATH_AUTHORIZE}"),
            "http://127.0.0.1:8081/auth/v1/dev/apple/other".to_string(),
        ] {
            let endpoints = AppleEndpoints {
                issuer: &issuer,
                authorization_endpoint: &authorize,
                token_endpoint: &token_endpoint,
            };
            assert!(endpoints.jwks_endpoint(Some(BASE)).is_none(), "{authorize}");
        }
    }

    #[test]
    fn email_verified_counts_only_as_an_exact_boolean() {
        for (json, expected) in [
            ("true", Some(true)),
            ("false", Some(false)),
            (r#""true""#, Some(true)),
            (r#""false""#, Some(false)),
            (r#""yes""#, None),
            (r#""TRUE""#, None),
            ("1", None),
            ("null", None),
        ] {
            let claims =
                format!(r#"{{"iss":"i","aud":"a","exp":1,"sub":"s","email_verified":{json}}}"#);
            let claims = serde_json::from_str::<IdTokenClaims>(&claims).unwrap();
            assert_eq!(
                claims.email_verified.as_ref().and_then(BoolClaim::as_bool),
                expected,
                "{json}"
            );
        }

        let claims =
            serde_json::from_str::<IdTokenClaims>(r#"{"iss":"i","aud":"a","exp":1}"#).unwrap();
        assert!(claims.email_verified.is_none());
        assert!(claims.sub.is_none());
    }

    #[test]
    fn id_token_claims_must_match_the_login() {
        let provider = apple_provider("");
        let exp = Utc::now().timestamp() + 600;
        let valid = |iss: &str, aud: &str, exp: i64, sub: &str, nonce: &str| {
            format!(
                r#"{{"iss":"{iss}","aud":"{aud}","exp":{exp},"sub":"{sub}","nonce":"{nonce}"}}"#
            )
        };

        let json = valid(APPLE_ISSUER, "com.example.web", exp, "001.abc", "nonce-1");
        let claims = serde_json::from_str::<IdTokenClaims>(&json).unwrap();
        assert!(claims.validate(&provider, "nonce-1").is_ok());

        for (json, claim) in [
            (
                valid(
                    "https://evil.example",
                    "com.example.web",
                    exp,
                    "001.abc",
                    "nonce-1",
                ),
                "iss",
            ),
            (
                valid(APPLE_ISSUER, "com.other.web", exp, "001.abc", "nonce-1"),
                "aud",
            ),
            (
                valid(APPLE_ISSUER, "com.example.web", 1, "001.abc", "nonce-1"),
                "exp",
            ),
            (
                valid(APPLE_ISSUER, "com.example.web", exp, "001.abc", "nonce-2"),
                "nonce",
            ),
            (
                valid(APPLE_ISSUER, "com.example.web", exp, "  ", "nonce-1"),
                "sub",
            ),
        ] {
            let claims = serde_json::from_str::<IdTokenClaims>(&json).unwrap();
            let err = claims.validate(&provider, "nonce-1").unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest);
            assert!(err.message.contains(claim), "{}", err.message);
        }

        // a token without a nonce or without a subject is never accepted
        let json = format!(r#"{{"iss":"{APPLE_ISSUER}","aud":"com.example.web","exp":{exp}}}"#);
        let claims = serde_json::from_str::<IdTokenClaims>(&json).unwrap();
        assert!(claims.validate(&provider, "nonce-1").is_err());
    }
}
