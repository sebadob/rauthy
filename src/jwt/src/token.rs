use crate::claims::JwtTokenType;
use jiff::Timestamp;
use rauthy_common::utils::{base64_url_no_pad_decode_buf, base64_url_no_pad_encode_buf};
use rauthy_data::entity::jwk::{JwkKeyPair, JwkKeyPairAlg};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use std::time::Duration;
use tracing::warn;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct JwtHeader<'a> {
    pub alg: JwkKeyPairAlg,
    pub kid: &'a str,
    // either `JWT` or `at+jwt` -> DPoP tokens have their own validation
    pub typ: &'a str,
}

/// The JWT header `typ`. Not to be confused with the `typ` claim inside the payload, which is
/// Rauthy's own token type and has different values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JwtHeaderType {
    /// The generic `JWT` for ID, Refresh and Logout Tokens.
    Jwt,
    /// `at+jwt` for Access Tokens as specified in RFC 9068.
    AtJwt,
    /// `oauth-id-jag+jwt` for an ID-JAG. Never accepted by `validate_claims_into()`, so an ID-JAG
    /// cannot be used against Rauthy itself.
    IdJag,
    /// `secevent+jwt` for SSF Security Event Tokens.
    SeceventJwt,
}

impl JwtHeaderType {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jwt => "JWT",
            Self::AtJwt => "at+jwt",
            Self::IdJag => "oauth-id-jag+jwt",
            Self::SeceventJwt => "secevent+jwt",
        }
    }
}

pub struct JwtToken;

impl JwtToken {
    pub fn build<C: Debug + Serialize>(
        jwk: &JwkKeyPair,
        claims: &C,
        typ: JwtHeaderType,
    ) -> Result<String, ErrorResponse> {
        let claims = serde_json::to_string(claims)?;
        Self::build_from_json(jwk, &claims, typ)
    }

    /// Signs an already serialized JSON claims object.
    ///
    /// # Errors
    ///
    /// Returns an error when signing fails.
    pub fn build_from_json(
        jwk: &JwkKeyPair,
        claims_json: &str,
        typ: JwtHeaderType,
    ) -> Result<String, ErrorResponse> {
        let mut token = String::with_capacity(1024);

        let header = format!(
            "{{\"alg\":\"{}\",\"kid\":\"{}\",\"typ\":\"{}\"}}",
            jwk.typ.as_str(),
            jwk.kid,
            typ.as_str()
        );
        base64_url_no_pad_encode_buf(header.as_bytes(), &mut token);
        token.push('.');

        base64_url_no_pad_encode_buf(claims_json.as_bytes(), &mut token);

        let sig = jwk.sign(token.as_bytes())?;
        token.push('.');
        base64_url_no_pad_encode_buf(&sig, &mut token);

        Ok(token)
    }

    /// Validates the given, raw JWT token, deserializes and validates it. On success, the raw
    /// claims bytes will be written into `buf`.
    pub async fn validate_claims_into(
        token: &str,
        expected_type: Option<JwtTokenType>,
        allowed_clock_skew_seconds: Duration,
        buf: &mut Vec<u8>,
        ignore_nbf: bool,
    ) -> Result<(), ErrorResponse> {
        Self::validate_into(
            token,
            expected_type,
            allowed_clock_skew_seconds,
            buf,
            ignore_nbf,
            false,
        )
        .await
    }

    /// Validates an `id_token_hint` for an RP Initiated Logout. Works like
    /// `validate_claims_into()`, except that an expired ID token is accepted. The signature,
    /// `iss`, `typ`, `iat` and `nbf` are checked as usual.
    ///
    /// https://openid.net/specs/openid-connect-rpinitiated-1_0.html#RPLogout
    /// > The OP SHOULD accept ID Tokens when the RP identified by the ID Token's aud claim
    /// > and/or sid claim has a current session or had a recent session at the OP, even when
    /// > the exp time has passed.
    pub async fn validate_id_token_hint_into(
        token: &str,
        allowed_clock_skew_seconds: Duration,
        buf: &mut Vec<u8>,
    ) -> Result<(), ErrorResponse> {
        Self::validate_into(
            token,
            Some(JwtTokenType::Id),
            allowed_clock_skew_seconds,
            buf,
            false,
            true,
        )
        .await
    }

    async fn validate_into(
        token: &str,
        expected_type: Option<JwtTokenType>,
        allowed_clock_skew_seconds: Duration,
        buf: &mut Vec<u8>,
        ignore_nbf: bool,
        ignore_exp: bool,
    ) -> Result<(), ErrorResponse> {
        debug_assert!(buf.is_empty());

        if token.len() > RauthyConfig::get().vars.access.token_len_limit as usize {
            warn!(
                "Received a JWT token above the size limit TOKEN_LEN_LIMIT. Either this is an \
                exhaustion attack, or you create very big tokens and might need to increase the \
                limit"
            );
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "JWT token input too long",
            ));
        }

        let mut split = token.split('.');

        let Some(header) = split.next() else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot deserialize JWT Token header",
            ));
        };
        let Some(claims) = split.next() else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot deserialize JWT Token claims",
            ));
        };
        if split.next().is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot deserialize JWT Token signature",
            ));
        }
        if split.next().is_some() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid JWT token format",
            ));
        }

        base64_url_no_pad_decode_buf(header, buf)?;
        let header = serde_json::from_slice::<JwtHeader>(buf)?;
        // Access Tokens use `at+jwt` (RFC 9068), everything else `JWT`. Both must be accepted
        // independently of the token type, because Access Tokens issued before that change are
        // still valid until they expire.
        if header.typ != JwtHeaderType::Jwt.as_str() && header.typ != JwtHeaderType::AtJwt.as_str()
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid JWT Header `typ`",
            ));
        }
        let jwk = JwkKeyPair::find(header.kid.to_string()).await?;
        // EdDSA (RFC 8812) and Ed25519 (RFC 9864) name the same OKP key family, so both
        // spellings must validate against keys of that family.
        if !jwk.typ.is_compatible_with(&header.alg) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid JWT Header `alg` does not match `kid`",
            ));
        }
        buf.clear();
        jwk.verify_token(token, buf)?;

        buf.clear();
        base64_url_no_pad_decode_buf(claims, buf)?;
        serde_json::from_slice::<ValidationClaims>(buf)?.validate(
            &RauthyConfig::get().issuer,
            expected_type,
            allowed_clock_skew_seconds,
            ignore_nbf,
            ignore_exp,
        )?;

        Ok(())
    }
}

// Note: No need to include `aud` in the validation. This will never be `rauthy` itself, and all
// other possibilities are validated indirectly with a `Client` lookup afterward, which will be
// done by grabbing the `client_id` from `aud` / `azp` anyway.
#[derive(Debug, Deserialize)]
struct ValidationClaims<'a> {
    iat: i64,
    exp: i64,
    nbf: i64,
    iss: &'a str,
    typ: JwtTokenType,
}

impl ValidationClaims<'_> {
    #[inline]
    fn validate(
        &self,
        issuer: &str,
        expected_type: Option<JwtTokenType>,
        allowed_clock_skew: Duration,
        ignore_nbf: bool,
        ignore_exp: bool,
    ) -> Result<(), ErrorResponse> {
        let now = Timestamp::now().as_second();
        let skew = allowed_clock_skew.as_secs() as i64;

        if self.iat - skew > now {
            return Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token was issued in the future",
            ));
        }
        if !ignore_exp && self.exp + skew < now {
            return Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token has expired",
            ));
        }
        // Important for refresh tokens during revocation which have an `nbf` from the linked access
        // token's `exp`, and a revocation must accept them before that. There is no security issue
        // when we are revoking anyway.
        #[cfg(debug_assertions)]
        if expected_type != Some(JwtTokenType::Refresh) {
            debug_assert!(!ignore_nbf);
        }
        if !ignore_nbf && self.nbf - skew > now {
            return Err(ErrorResponse::new(
                ErrorResponseType::JwtTokenNotValidYet,
                "Token is not valid yet",
            ));
        }
        if let Some(typ) = expected_type
            && self.typ != typ
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `typ`",
            ));
        }
        if self.iss != issuer {
            return Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `iss`",
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::claims::JwtTokenType;
    use crate::token::{JwtHeaderType, JwtToken, ValidationClaims};
    use jiff::Timestamp;
    use rauthy_common::utils::base64_url_no_pad_decode_buf;
    use rauthy_data::entity::jwk::{JwkKeyPair, JwkKeyPairAlg};
    use rauthy_error::{ErrorResponse, ErrorResponseType};
    use std::time::Duration;

    #[test]
    fn test_jwt_header_typ() {
        // RFC 9068 specifies exactly this value for Access Tokens
        assert_eq!(JwtHeaderType::AtJwt.as_str(), "at+jwt");
        assert_eq!(JwtHeaderType::Jwt.as_str(), "JWT");
        assert_eq!(JwtHeaderType::IdJag.as_str(), "oauth-id-jag+jwt");
    }

    #[test]
    fn test_ed25519_header_validates_against_stored_edsa_key() -> Result<(), ErrorResponse> {
        // Regression test for the EdDSA/Ed25519 alg mismatch: OKP keys are always stored in
        // the DB as `EdDSA`, while clients configured with `Ed25519` get tokens carrying
        // `"alg":"Ed25519"` (RFC 9864). Validation must accept both spellings for the same
        // key family — without confusion or shifts.
        let kp = ed25519_compact::KeyPair::generate();

        // Issuance side: an Ed25519-configured client signs with `typ = Ed25519`
        let issuing_kp = JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::Ed25519,
            bytes: kp.sk.to_der(),
        };
        let claims = serde_json::json!({
            "iss": "http://localhost:8080/auth/v1",
            "exp": Timestamp::now().as_second() + 60,
            "iat": Timestamp::now().as_second(),
            "nbf": Timestamp::now().as_second(),
            "typ": "Bearer",
        });
        let token = JwtToken::build(&issuing_kp, &claims, JwtHeaderType::AtJwt)?;

        // The header must carry the specific RFC 9864 spelling for Ed25519 clients
        let mut buf = Vec::new();
        base64_url_no_pad_decode_buf(token.split('.').next().unwrap(), &mut buf)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&buf)?["alg"],
            "Ed25519"
        );

        // Verification side: `JwkKeyPair::find(kid)` decrypts with the stored DB column, which
        // is always `EdDSA` for OKP keys. Both spellings must validate against it.
        let stored_kp = JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: kp.sk.to_der(),
        };
        assert!(stored_kp.typ.is_compatible_with(&JwkKeyPairAlg::Ed25519));
        buf.clear();
        stored_kp.verify_token(&token, &mut buf)?;

        // And the reverse direction: an `EdDSA`-configured client's token must still validate
        let eddsa_issuing_kp = JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: kp.sk.to_der(),
        };
        let token = JwtToken::build(&eddsa_issuing_kp, &claims, JwtHeaderType::AtJwt)?;
        buf.clear();
        stored_kp.verify_token(&token, &mut buf)?;

        Ok(())
    }

    #[test]
    fn test_mldsa_bearer_token_roundtrip() -> Result<(), ErrorResponse> {
        // RFC 9964 signs with `"alg":"ML-DSA-65"` and a raw FIPS 204 signature. Each parameter
        // set is its own key, so no other set may validate the token.
        let kp = JwkKeyPair {
            kid: "mldsa-65".to_string(),
            typ: JwkKeyPairAlg::MlDsa65,
            bytes: vec![9u8; 32],
        };
        let claims = serde_json::json!({
            "iss": "http://localhost:8080/auth/v1",
            "exp": Timestamp::now().as_second() + 60,
            "iat": Timestamp::now().as_second(),
            "nbf": Timestamp::now().as_second(),
            "typ": "Bearer",
        });
        let token = JwtToken::build(&kp, &claims, JwtHeaderType::AtJwt)?;

        let mut buf = Vec::new();
        base64_url_no_pad_decode_buf(token.split('.').next().unwrap(), &mut buf)?;
        let header = serde_json::from_slice::<serde_json::Value>(&buf)?;
        assert_eq!(header["alg"], "ML-DSA-65");
        assert_eq!(header["typ"], "at+jwt");

        buf.clear();
        kp.verify_token(&token, &mut buf)?;

        let kp44 = JwkKeyPair {
            kid: "mldsa-44".to_string(),
            typ: JwkKeyPairAlg::MlDsa44,
            // same seed, still a completely different key pair
            bytes: vec![9u8; 32],
        };
        assert!(!kp44.typ.is_compatible_with(&kp.typ));
        assert!(kp44.verify_token(&token, &mut Vec::new()).is_err());

        Ok(())
    }

    #[test]
    fn test_validation_claims() -> Result<(), ErrorResponse> {
        let now = Timestamp::now().as_second();
        let iss = "http://localhost:8080/auth/v1";

        ValidationClaims {
            iat: now,
            exp: now + 60,
            nbf: now,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(0),
            false,
            false,
        )?;

        ValidationClaims {
            iat: now + 2,
            exp: now + 60,
            nbf: now + 2,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(2),
            false,
            false,
        )?;

        let res = ValidationClaims {
            iat: now,
            exp: now + 60,
            nbf: now + 2,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(0),
            false,
            false,
        );
        // The dedicated type is what tells the refresh path this is the leak signal, while
        // expiry and the rest stay the plain `JwtToken` type.
        assert_eq!(
            res,
            Err(ErrorResponse::new(
                ErrorResponseType::JwtTokenNotValidYet,
                "Token is not valid yet"
            ))
        );

        let res = ValidationClaims {
            iat: now + 2,
            exp: now + 60,
            nbf: now + 2,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(0),
            false,
            false,
        );
        assert_eq!(
            res,
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token was issued in the future"
            ))
        );

        let res = ValidationClaims {
            iat: now - 60,
            exp: now - 3,
            nbf: now - 60,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(0),
            false,
            false,
        );
        assert_eq!(
            res,
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token has expired"
            ))
        );

        let res = ValidationClaims {
            iat: now - 60,
            exp: now - 3,
            nbf: now - 60,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(5),
            false,
            false,
        );
        assert_eq!(res, Ok(()));

        let res = ValidationClaims {
            iat: now,
            exp: now + 10,
            nbf: now,
            iss,
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Id),
            Duration::from_secs(0),
            false,
            false,
        );
        assert_eq!(
            res,
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `typ`"
            ))
        );

        let res = ValidationClaims {
            iat: now,
            exp: now + 10,
            nbf: now,
            iss: "http://localhost:9090/something/else",
            typ: JwtTokenType::Bearer,
        }
        .validate(
            iss,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(0),
            false,
            false,
        );
        assert_eq!(
            res,
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `iss`"
            ))
        );

        // The refresh path validates with `expected_type = Refresh` and `ignore_nbf = false`,
        // so the outcome matrix for that exact call: a valid token passes, the `nbf` violation
        // is the dedicated type that triggers the invalidation, and an expired token stays the
        // plain type and is rejected without it.
        let refresh = |nbf: i64, exp: i64| {
            ValidationClaims {
                iat: now - 60,
                exp,
                nbf,
                iss,
                typ: JwtTokenType::Refresh,
            }
            .validate(
                iss,
                Some(JwtTokenType::Refresh),
                Duration::from_secs(0),
                false,
                false,
            )
        };
        assert_eq!(refresh(now - 120, now + 3600), Ok(()));
        assert_eq!(
            refresh(now + 600, now + 3600),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtTokenNotValidYet,
                "Token is not valid yet"
            ))
        );
        assert_eq!(
            refresh(now - 120, now - 3),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token has expired"
            ))
        );

        Ok(())
    }

    #[test]
    fn test_validation_claims_expired_id_token_hint() -> Result<(), ErrorResponse> {
        // An expired ID token is still a valid `id_token_hint` for an RP Initiated Logout, as
        // long as it was issued by us. Everything apart from `exp` must still be checked.
        let now = Timestamp::now().as_second();
        let iss = "http://localhost:8080/auth/v1";
        let skew = Duration::from_secs(600);

        let expired = ValidationClaims {
            iat: now - 86400,
            exp: now - 84600,
            nbf: now - 86400,
            iss,
            typ: JwtTokenType::Id,
        };
        assert_eq!(
            expired.validate(iss, Some(JwtTokenType::Id), skew, false, false),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token has expired"
            ))
        );
        expired.validate(iss, Some(JwtTokenType::Id), skew, false, true)?;

        assert_eq!(
            expired.validate(
                "https://evil.example/auth/v1",
                Some(JwtTokenType::Id),
                skew,
                false,
                true
            ),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `iss`"
            ))
        );

        let expired_bearer = ValidationClaims {
            typ: JwtTokenType::Bearer,
            ..expired
        };
        assert_eq!(
            expired_bearer.validate(iss, Some(JwtTokenType::Id), skew, false, true),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Invalid `typ`"
            ))
        );

        let future = ValidationClaims {
            iat: now + 3600,
            exp: now + 5400,
            nbf: now + 3600,
            iss,
            typ: JwtTokenType::Id,
        };
        assert_eq!(
            future.validate(iss, Some(JwtTokenType::Id), skew, false, true),
            Err(ErrorResponse::new(
                ErrorResponseType::JwtToken,
                "Token was issued in the future"
            ))
        );

        // The signature is checked before the claims, so a forged or tampered hint is still
        // rejected, expired or not.
        let kp = ed25519_compact::KeyPair::generate();
        let signing_kp = JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: kp.sk.to_der(),
        };
        let claims = serde_json::json!({
            "iss": iss,
            "iat": now - 86400,
            "exp": now - 84600,
            "nbf": now - 86400,
            "typ": "Id",
        });
        let token = JwtToken::build(&signing_kp, &claims, JwtHeaderType::Jwt)?;
        let mut buf = Vec::new();
        signing_kp.verify_token(&token, &mut buf)?;

        let other_kp = JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: ed25519_compact::KeyPair::generate().sk.to_der(),
        };
        buf.clear();
        assert!(other_kp.verify_token(&token, &mut buf).is_err());

        Ok(())
    }
}
