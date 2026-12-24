use crate::token_set::{DpopFingerprint, TokenSet};
use actix_web::HttpRequest;
use actix_web::http::header::{HeaderName, HeaderValue};
use rauthy_api_types::oidc::{GrantType, TokenRequest};
use rauthy_common::constants::HEADER_DPOP_NONCE;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_dyn::ClientDyn;
use rauthy_data::entity::dpop_proof::DPoPProof;
use rauthy_data::events::event::Event;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::{TOKENS_ISSUED, TokenFlow};
use std::str::FromStr;
use std::sync::atomic::Ordering;

#[tracing::instrument(skip_all, fields(client_id = req_data.client_id, username = req_data.username))]
pub async fn grant_type_credentials(
    req: HttpRequest,
    req_data: TokenRequest,
) -> Result<(TokenSet, Vec<(HeaderName, HeaderValue)>), ErrorResponse> {
    if req_data.client_secret.is_none() {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "'client_secret' is missing",
        ));
    }

    let (client_id, client_secret) = req_data.try_get_client_id_secret(&req)?;
    let client = Client::find(client_id).await?;
    client.validate_enabled()?;
    if !client.confidential {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "'client_credentials' flow is allowed for confidential clients only",
        ));
    }
    let secret = client_secret.ok_or_else(|| {
        ErrorResponse::new(ErrorResponseType::BadRequest, "'client_secret' is missing")
    })?;
    client.validate_secret(secret, &req).await?;
    client.validate_flow(GrantType::ClientCredentials)?;
    let header_origin = client.get_validated_origin_header(&req)?;

    let mut headers = Vec::new();
    let dpop_fingerprint =
        if let Some(proof) = DPoPProof::opt_validated_from(&req, &header_origin).await? {
            if let Some(nonce) = &proof.claims.nonce {
                headers.push((
                    HeaderName::from_str(HEADER_DPOP_NONCE).unwrap(),
                    HeaderValue::from_str(nonce)?,
                ));
            }
            Some(DpopFingerprint(proof.jwk_fingerprint()?))
        } else {
            None
        };
    // We do not push the origin header, because client credentials should never be used from
    // any browser at all

    // update timestamp if it is a dynamic client
    if client.is_dynamic() {
        ClientDyn::update_used(&client.id).await?;
    }

    if let Some(resource) = req_data.resource.as_deref() {
        client.validate_resource_request(resource)?;
    }

    let ts =
        TokenSet::for_client_credentials(&client, dpop_fingerprint, req_data.resource.as_deref())
            .await?;

    TOKENS_ISSUED[TokenFlow::ClientCredentials as usize].fetch_add(1, Ordering::Relaxed);

    if RauthyConfig::get().vars.events.generate_token_issued {
        Event::token_issued("client_credentials", &client.id, None)
            .send()
            .await?;
    }

    Ok((ts, headers))
}
