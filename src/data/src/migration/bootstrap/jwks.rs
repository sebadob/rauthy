use crate::entity::jwk::{Jwk, JwkKeyPairAlg, generate_mldsa_seed, generate_rsa_pkcs8};
use crate::rauthy_config::RauthyConfig;
use actix_web::web;
use aws_lc_rs::rsa::KeySize;
use cryptr::{EncKeys, EncValue};
use rauthy_common::utils::get_rand;
use rauthy_error::ErrorResponse;
use time::OffsetDateTime;
use tracing::info;

pub async fn bootstrap() -> Result<(), ErrorResponse> {
    let enc_key_active = &EncKeys::get_static().enc_key_active;

    info!("Generating new JWKs - this might take a few seconds");
    info!(
        "ML-DSA key generation is enabled: {}",
        RauthyConfig::get().vars.access.pqc_signatures_enabled
    );
    let (rs256, rs384, rs512, eddsa, mldsa44, mldsa65) = tokio::try_join!(
        generate_rsa_jwk(KeySize::Rsa2048, JwkKeyPairAlg::RS256, enc_key_active),
        generate_rsa_jwk(KeySize::Rsa3072, JwkKeyPairAlg::RS384, enc_key_active),
        generate_rsa_jwk(KeySize::Rsa4096, JwkKeyPairAlg::RS512, enc_key_active),
        generate_ed25519_jwk(enc_key_active),
        generate_mldsa_jwk(JwkKeyPairAlg::MlDsa44, enc_key_active),
        generate_mldsa_jwk(JwkKeyPairAlg::MlDsa65, enc_key_active),
    )?;

    let mut jwks = Vec::with_capacity(6);
    for e in [rs256, rs384, rs512, eddsa] {
        jwks.push(e);
    }
    // `None` when `access.pqc_signatures_enabled` is off.
    jwks.extend(mldsa44);
    jwks.extend(mldsa65);

    for e in jwks {
        e.save().await?;
    }

    Ok(())
}

async fn generate_rsa_jwk(
    key_size: KeySize,
    signature: JwkKeyPairAlg,
    enc_key_id: &str,
) -> Result<Jwk, ErrorResponse> {
    let jwk_plain = web::block(move || generate_rsa_pkcs8(key_size)).await??;
    let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();

    Ok(Jwk {
        kid: get_rand(24),
        created_at: OffsetDateTime::now_utc().unix_timestamp(),
        signature,
        enc_key_id: enc_key_id.to_string(),
        jwk,
    })
}

async fn generate_ed25519_jwk(enc_key_id: &str) -> Result<Jwk, ErrorResponse> {
    let jwk_plain = web::block(ed25519_compact::KeyPair::generate).await?;
    let jwk = EncValue::encrypt(jwk_plain.sk.to_der().as_slice())?
        .into_bytes()
        .to_vec();

    Ok(Jwk {
        kid: get_rand(24),
        created_at: OffsetDateTime::now_utc().unix_timestamp(),
        signature: JwkKeyPairAlg::EdDSA,
        enc_key_id: enc_key_id.to_string(),
        jwk,
    })
}

/// `Ok(None)` when `access.pqc_signatures_enabled` is off, which keeps the generated key set
/// identical to a build without ML-DSA.
async fn generate_mldsa_jwk(
    signature: JwkKeyPairAlg,
    enc_key_id: &str,
) -> Result<Option<Jwk>, ErrorResponse> {
    if !RauthyConfig::get().vars.access.pqc_signatures_enabled {
        return Ok(None);
    }

    let jwk_plain = web::block(move || generate_mldsa_seed(signature)).await??;
    let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();

    Ok(Some(Jwk {
        kid: get_rand(24),
        created_at: OffsetDateTime::now_utc().unix_timestamp(),
        signature,
        enc_key_id: enc_key_id.to_string(),
        jwk,
    }))
}
