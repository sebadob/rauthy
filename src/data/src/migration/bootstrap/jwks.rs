use crate::entity::jwk::{Jwk, JwkKeyPairAlg, generate_rsa_pkcs8};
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
    let (rs256, rs384, rs512, eddsa) = tokio::try_join!(
        generate_rsa_jwk(KeySize::Rsa2048, JwkKeyPairAlg::RS256, enc_key_active),
        generate_rsa_jwk(KeySize::Rsa3072, JwkKeyPairAlg::RS384, enc_key_active),
        generate_rsa_jwk(KeySize::Rsa4096, JwkKeyPairAlg::RS512, enc_key_active),
        generate_ed25519_jwk(enc_key_active),
    )?;

    for e in [rs256, rs384, rs512, eddsa] {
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
