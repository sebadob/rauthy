use rauthy_data::entity::clients::Client;
use rauthy_data::entity::issued_tokens::IssuedToken;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::{JwtAccessClaims, JwtTokenType};
use rauthy_jwt::token::JwtToken;
use std::time::Duration;

/// Validates a poll bearer token and binds it to the client that owns the stream.
pub async fn validate_poll_token(client_id: &str, token: &str) -> Result<(), ErrorResponse> {
    let mut buf = Vec::with_capacity(512);
    JwtToken::validate_claims_into(
        token,
        Some(JwtTokenType::Bearer),
        Duration::ZERO,
        &mut buf,
        false,
    )
    .await
    .map_err(|_| invalid_poll_token())?;
    let claims =
        serde_json::from_slice::<JwtAccessClaims>(&buf).map_err(|_| invalid_poll_token())?;
    if claims.common.azp != client_id || claims.client_id != client_id || claims.act.is_some() {
        return Err(invalid_poll_token());
    }

    let Some(jti) = claims.common.jti else {
        return Err(invalid_poll_token());
    };
    let issued = IssuedToken::validate_not_revoked(jti).await?;
    // Client-credentials tokens have no user, session, or device. Do not use `sub` for this
    // check because `access.client_credentials_map_sub` may map it to the client ID.
    if issued.user_id.is_some() || issued.did.is_some() || issued.sid.is_some() {
        return Err(invalid_poll_token());
    }

    let client = Client::find(client_id.to_string()).await?;
    client.validate_enabled()
}

fn invalid_poll_token() -> ErrorResponse {
    ErrorResponse::new(
        ErrorResponseType::Unauthorized,
        "Invalid SSF poll client_credentials token",
    )
}
