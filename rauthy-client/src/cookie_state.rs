use crate::rauthy_error::RauthyError;
use crate::{b64_decode, b64_encode, generate_pkce_challenge, secure_random};
use chacha20poly1305::aead::{Aead, Generate};
use chacha20poly1305::{ChaCha20Poly1305, Key, KeyInit, Nonce};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::ops::Sub;
use tracing::error;

/// The name of the encrypted OIDC state cookie during the login flow
pub const OIDC_STATE_COOKIE: &str = "OIDC_STATE";

/// The encrypted OIDC state cookie during the login flow
#[derive(Serialize, Deserialize)]
pub struct OidcCookieState {
    pub nonce: String,
    pub pkce_verifier: String,
    pub state: String,
    pub timestamp: Timestamp,
}

impl OidcCookieState {
    pub(crate) fn generate() -> (Self, String) {
        let (pkce_verifier, challenge) = generate_pkce_challenge();
        let slf = Self {
            nonce: secure_random(32),
            pkce_verifier,
            state: secure_random(24),
            timestamp: Timestamp::now(),
        };
        (slf, challenge)
    }

    #[inline]
    pub fn from_cookie_value(
        state_cookie_value: &str,
        enc_key: &[u8],
    ) -> Result<Self, RauthyError> {
        let enc = b64_decode(state_cookie_value)?;
        let dec = Self::decrypt(&enc, enc_key)?;
        let (slf, _) = bincode_next::serde::decode_from_slice::<Self, _>(
            &dec,
            bincode_next::config::standard(),
        )?;

        if slf.timestamp < Timestamp::now().sub(SignedDuration::from_mins(5)) {
            return Err(RauthyError::Request("OIDC state cookie has expired".into()));
        }
        Ok(slf)
    }

    #[cfg(feature = "axum")]
    #[inline]
    pub fn from_jar_cookie_value(
        jar: &axum_extra::extract::CookieJar,
        enc_key: &[u8],
    ) -> Result<Self, RauthyError> {
        match jar.get(OIDC_STATE_COOKIE) {
            None => {
                tracing::warn!("STATE_COOKIE is missing - Request may have expired");
                Err(RauthyError::Request(Cow::from("Request has expired")))
            }
            Some(cookie) => Self::from_cookie_value(cookie.value(), enc_key),
        }
    }

    #[cfg(feature = "actix-web")]
    #[inline]
    pub fn from_req_cookie_value(
        req: &actix_web::HttpRequest,
        enc_key: &[u8],
    ) -> Result<Self, RauthyError> {
        match req.cookie(OIDC_STATE_COOKIE) {
            None => {
                tracing::warn!("STATE_COOKIE is missing - Request may have expired");
                Err(RauthyError::Request(Cow::from("Request has expired")))
            }
            Some(cookie) => Self::from_cookie_value(cookie.value(), enc_key),
        }
    }

    #[inline]
    #[must_use]
    pub fn to_encrypted_cookie_value(&self, key: &[u8]) -> String {
        let ser =
            bincode_next::serde::encode_to_vec(self, bincode_next::config::standard()).unwrap();
        let enc = Self::encrypt(&ser, key).unwrap();
        b64_encode(&enc)
    }

    fn decrypt(ciphertext: &[u8], key: &[u8]) -> Result<Vec<u8>, RauthyError> {
        if ciphertext.len() < 12 {
            error!("Invalid ciphertext for decryption: {:?}", ciphertext);
            return Err(RauthyError::Encryption(Cow::from(
                "Invalid ciphertext for decryption",
            )));
        }
        let k = Key::try_from(key).map_err(|err| {
            RauthyError::Internal(format!("Cannot create Encryption key: {err:?}").into())
        })?;
        let cipher = ChaCha20Poly1305::new(&k);
        // 96 bits nonce is always the first bytes, if the `encrypt()` was used before
        let (n, text) = ciphertext.split_at(12);
        let nonce = n.try_into().map_err(|err| {
            RauthyError::Internal(format!("Cannot generate Nonce for decryption: {err:?}").into())
        })?;
        let plaintext = cipher.decrypt(&nonce, text)?;

        Ok(plaintext)
    }

    fn encrypt(plain: &[u8], key: &[u8]) -> Result<Vec<u8>, RauthyError> {
        let k = Key::try_from(key).map_err(|err| {
            RauthyError::Internal(format!("Cannot create Encryption key: {err:?}").into())
        })?;
        let cipher = ChaCha20Poly1305::new(&k);
        let nonce = Nonce::generate();
        let ciphertext = cipher.encrypt(&nonce, plain)?;

        let mut res = nonce.to_vec();
        res.extend(ciphertext);

        Ok(res)
    }
}
