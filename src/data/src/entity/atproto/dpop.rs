// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::database::{Cache, DB};
use aws_lc_rs::encoding::{AsBigEndian, EcPublicKeyUncompressedBin};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use rauthy_common::constants::CACHE_TTL_AUTH_PROVIDER_CALLBACK;
use rauthy_common::utils::{base64_url_no_pad_encode, get_rand};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::header::{HeaderName, HeaderValue, WWW_AUTHENTICATE};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// The DPoP proof header (RFC 9449 § 4.1).
const DPOP: HeaderName = HeaderName::from_static("dpop");
/// The response header carrying the next DPoP nonce (RFC 9449 § 8).
const DPOP_NONCE: HeaderName = HeaderName::from_static("dpop-nonce");

/// The response of a DPoP-protected request with its body already buffered.
pub struct DpopResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Generates a fresh P-256 key pair as PKCS#8 DER for the DPoP proofs of one login.
pub fn generate_key() -> Result<Vec<u8>, ErrorResponse> {
    let key_pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING)
        .map_err(|err| crypto_error("DPoP key generation failed", err))?;
    let pkcs8 = key_pair
        .to_pkcs8v1()
        .map_err(|err| crypto_error("DPoP key serialization failed", err))?;
    Ok(pkcs8.as_ref().to_vec())
}

/// Sends `request` with a DPoP proof signed by `dpop_key`, retrying once with a fresh nonce
/// when the server asks for one (RFC 9449 § 8). `nonce_key` identifies the login whose DPoP
/// nonce this request uses. `auth_server` selects the nonce error format: the authorization
/// server signals with a `400` JSON body, a resource server with a `401` `WWW-Authenticate`
/// challenge.
pub async fn send(
    mut request: reqwest::Request,
    dpop_key: &[u8],
    nonce_key: &str,
    auth_server: bool,
) -> Result<DpopResponse, ErrorResponse> {
    // https://datatracker.ietf.org/doc/html/rfc9449#section-4.2
    let ath = request
        .headers()
        .get(reqwest::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.starts_with("DPoP "))
        .map(|value| base64_url_no_pad_encode(rauthy_common::sha256!(&value.as_bytes()[5..])));
    // The nonce is kept in the shared cache per login, so concurrent logins to the same server
    // do not share a nonce, and a callback landing on a different cluster node still finds the
    // nonce this login issued. The prefix keeps it separate from the state and session keys.
    let nonce_cache_key = format!("dpop_nonce:{nonce_key}");
    let nonce: Option<String> = DB::hql()
        .get(Cache::Atproto, nonce_cache_key.as_str())
        .await?;

    let proof = build_proof(
        dpop_key,
        request.method().as_str(),
        request.url().as_str(),
        ath.as_deref(),
        nonce.as_deref(),
    )?;
    request.headers_mut().insert(
        DPOP,
        HeaderValue::from_str(&proof).map_err(|err| crypto_error("invalid DPoP proof", err))?,
    );

    let client = rauthy_common::http_client();
    let first = request.try_clone().ok_or_else(|| {
        ErrorResponse::new(ErrorResponseType::Internal, "failed to clone request")
    })?;
    let response = client.execute(first).await?;
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = response.bytes().await?.to_vec();

    if let Some(next_nonce) = headers
        .get(DPOP_NONCE)
        .and_then(|value| value.to_str().ok())
        && Some(next_nonce) != nonce.as_deref()
    {
        let next_nonce = next_nonce.to_string();
        DB::hql()
            .put(
                Cache::Atproto,
                nonce_cache_key.as_str(),
                &next_nonce,
                CACHE_TTL_AUTH_PROVIDER_CALLBACK,
            )
            .await?;
        if is_use_dpop_nonce(status, &headers, &body, auth_server) {
            let proof = build_proof(
                dpop_key,
                request.method().as_str(),
                request.url().as_str(),
                ath.as_deref(),
                Some(next_nonce.as_str()),
            )?;
            request.headers_mut().insert(
                DPOP,
                HeaderValue::from_str(&proof)
                    .map_err(|err| crypto_error("invalid DPoP proof", err))?,
            );
            let retried = client.execute(request).await?;
            return Ok(DpopResponse {
                status: retried.status().as_u16(),
                body: retried.bytes().await?.to_vec(),
            });
        }
    }

    Ok(DpopResponse { status, body })
}

/// The JWK of the DPoP proof's public key (RFC 9449 § 4.2, RFC 7517 § 3.1).
#[derive(Serialize)]
struct DpopJwk {
    kty: &'static str,
    crv: &'static str,
    x: String,
    y: String,
}

/// The DPoP proof JWT header (RFC 9449 § 4.2).
#[derive(Serialize)]
struct DpopProofHeader {
    typ: &'static str,
    alg: &'static str,
    jwk: DpopJwk,
}

/// The DPoP proof JWT claims (RFC 9449 § 4.2). It is serialized once and dropped, so it borrows
/// `htm`, `htu`, `ath` and `nonce` instead of copying them.
#[derive(Serialize)]
struct DpopProofClaims<'a> {
    jti: String,
    iat: i64,
    htm: &'a str,
    htu: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ath: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<&'a str>,
}

fn build_proof(
    dpop_key: &[u8],
    htm: &str,
    htu: &str,
    ath: Option<&str>,
    nonce: Option<&str>,
) -> Result<String, ErrorResponse> {
    let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, dpop_key)
        .map_err(|err| crypto_error("invalid DPoP key", err))?;
    let point: EcPublicKeyUncompressedBin<'static> =
        AsBigEndian::as_be_bytes(key_pair.public_key())
            .map_err(|err| crypto_error("DPoP public key extraction failed", err))?;
    let point = point.as_ref();
    debug_assert_eq!(
        point.len(),
        65,
        "P-256 uncompressed SEC1 point must be 65 bytes"
    );

    let header = DpopProofHeader {
        typ: "dpop+jwt",
        alg: "ES256",
        jwk: DpopJwk {
            kty: "EC",
            crv: "P-256",
            x: base64_url_no_pad_encode(&point[1..33]),
            y: base64_url_no_pad_encode(&point[33..65]),
        },
    };
    let claims = DpopProofClaims {
        jti: get_rand(16),
        iat: OffsetDateTime::now_utc().unix_timestamp(),
        htm,
        htu,
        ath,
        nonce,
    };

    let signing_input = format!(
        "{}.{}",
        base64_url_no_pad_encode(&serde_json::to_vec(&header)?),
        base64_url_no_pad_encode(&serde_json::to_vec(&claims)?),
    );
    // The proof is a JWS, so the signature must be the raw r||s form of two 32-byte big-endian
    // values (RFC 7518 § 3.1), not the ASN.1 DER of X.509. aws-lc-rs calls this format FIXED.
    let signature = key_pair
        .sign(&SystemRandom::new(), signing_input.as_bytes())
        .map_err(|err| crypto_error("DPoP proof signing failed", err))?;
    Ok(format!(
        "{signing_input}.{}",
        base64_url_no_pad_encode(signature.as_ref())
    ))
}

fn is_use_dpop_nonce(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    body: &[u8],
    auth_server: bool,
) -> bool {
    if auth_server {
        status == 400
            && serde_json::from_slice::<NonceError>(body)
                .is_ok_and(|err| err.error == "use_dpop_nonce")
    } else {
        // https://datatracker.ietf.org/doc/html/rfc6750#section-3
        status == 401
            && headers
                .get(WWW_AUTHENTICATE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|www_auth| {
                    www_auth.starts_with("DPoP") && www_auth.contains(r#"error="use_dpop_nonce""#)
                })
    }
}

#[derive(Deserialize)]
struct NonceError {
    error: String,
}

fn crypto_error(reason: &str, err: impl std::error::Error) -> ErrorResponse {
    ErrorResponse::new(ErrorResponseType::Internal, format!("{reason}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
    use rauthy_common::utils::base64_url_no_pad_decode;

    #[test]
    fn test_es256_sign_verify_round_trip() {
        let key = generate_key().expect("failed to generate DPoP key");
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key)
            .expect("failed to parse key");
        let message = b"rauthy atproto dpop";
        let signature = key_pair
            .sign(&SystemRandom::new(), message)
            .expect("failed to sign");

        let spki = aws_lc_rs::encoding::AsDer::as_der(key_pair.public_key())
            .expect("failed to marshal public key");
        assert!(
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, spki.as_ref())
                .verify(message, signature.as_ref())
                .is_ok(),
            "ES256 signature must verify against the P-256 public key"
        );

        // the JWK coordinates of the proof header come from the SEC1 point without its prefix
        let point: EcPublicKeyUncompressedBin<'static> =
            AsBigEndian::as_be_bytes(key_pair.public_key()).expect("failed to extract public key");
        let point = point.as_ref();
        assert_eq!(point.len(), 65);
        assert_eq!(point[0], 0x04);
    }

    #[test]
    fn test_dpop_key_round_trip_from_pkcs8() {
        let key = generate_key().expect("failed to generate DPoP key");
        let proof = build_proof(&key, "GET", "https://pds.example.com/xrpc/test", None, None)
            .expect("failed to build proof");

        let mut parts = proof.split('.');
        let header = parts.next().expect("header");
        let claims = parts.next().expect("claims");
        let signature = parts.next().expect("signature");
        assert!(
            parts.next().is_none(),
            "proof must have exactly three parts"
        );

        let header_json: serde_json::Value =
            serde_json::from_slice(&base64_url_no_pad_decode(header).expect("header b64"))
                .expect("header json");
        assert_eq!(header_json["typ"], "dpop+jwt");
        assert_eq!(header_json["alg"], "ES256");
        assert_eq!(header_json["jwk"]["kty"], "EC");
        assert_eq!(header_json["jwk"]["crv"], "P-256");

        let claims_json: serde_json::Value =
            serde_json::from_slice(&base64_url_no_pad_decode(claims).expect("claims b64"))
                .expect("claims json");
        assert_eq!(claims_json["htm"], "GET");
        assert_eq!(claims_json["htu"], "https://pds.example.com/xrpc/test");
        assert!(claims_json.get("ath").is_none());
        assert!(claims_json.get("nonce").is_none());
        assert!(
            claims_json["jti"]
                .as_str()
                .is_some_and(|jti| !jti.is_empty())
        );

        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key)
            .expect("failed to parse key");
        let spki = aws_lc_rs::encoding::AsDer::as_der(key_pair.public_key())
            .expect("failed to marshal public key");
        let sig = base64_url_no_pad_decode(signature).expect("sig b64");
        // JWS ES256 is the raw r||s form: two 32-byte big-endian values, 64 bytes total.
        assert_eq!(sig.len(), 64, "ES256 signature must be 64 bytes of r||s");
        assert!(
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, spki.as_ref())
                .verify(format!("{header}.{claims}").as_bytes(), &sig)
                .is_ok(),
            "proof signature must verify"
        );
    }
}
