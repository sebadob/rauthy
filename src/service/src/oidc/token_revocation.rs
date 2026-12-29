use crate::ssf::SsfActor;
use actix_web::HttpRequest;
use actix_web::http::header;
use rauthy_api_types::oidc::TokenRevocationRequest;
use rauthy_common::constants::REFRESH_TOKEN_VALIDATION_LEN;
use rauthy_common::utils::base64_decode;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::issued_tokens::IssuedToken;
use rauthy_data::entity::refresh_tokens::RefreshToken;
use rauthy_data::entity::refresh_tokens_devices::RefreshTokenDevice;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::{JwtCommonClaims, JwtTokenType};
use rauthy_jwt::token::JwtToken;
use rauthy_metrics::TOKENS_REVOKED;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::error;

#[inline(always)]
pub async fn handle_token_revocation(
    req: HttpRequest,
    payload: TokenRevocationRequest,
) -> Result<Option<(header::HeaderName, header::HeaderValue)>, ErrorResponse> {
    let (client_id, client_secret) = {
        if let Some(h) = req.headers().get(header::AUTHORIZATION) {
            let decoded =
                if let Some(auth_header) = h.to_str().unwrap_or_default().strip_prefix("Basic ") {
                    String::from_utf8(base64_decode(auth_header)?)?
                } else {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::Unauthorized,
                        "unexpected AUTHORIZATION header",
                    ));
                };
            let Some((client_id, client_secret)) = decoded.split_once(':') else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Bad Authorization header",
                ));
            };
            (client_id.to_string(), client_secret.to_string())
        } else if let Some(client_id) = payload.client_id {
            (client_id, payload.client_secret.unwrap_or_default())
        } else {
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "client_id neither in Authorization header nor in body",
            ));
        }
    };

    let client = Client::find_maybe_ephemeral(client_id).await?;
    let cors_header = client.get_validated_origin_header(&req)?;

    if client.confidential {
        client.validate_secret(client_secret, &req).await?;
    }

    let is_refresh_token = payload.token_type_hint.as_deref() == Some("refresh_token");

    let mut buf: Vec<u8> = Vec::with_capacity(256);
    if is_refresh_token {
        JwtToken::validate_claims_into(
            &payload.token,
            Some(JwtTokenType::Refresh),
            Duration::from_secs(10),
            &mut buf,
            true,
        )
        .await?;
    } else {
        JwtToken::validate_claims_into(
            &payload.token,
            Some(JwtTokenType::Bearer),
            Duration::from_secs(10),
            buf.as_mut(),
            false,
        )
        .await?;
    }
    let claims: JwtCommonClaims = serde_json::from_slice(&buf)?;

    if claims.azp != client.id {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "mismatch in aud / azp - client_id",
        ));
    }

    if is_refresh_token {
        // It's actually impossible that the token is too short at this step because of the
        // `JwtToken::validate_claims_into()` above, which will fail for invalid tokens.
        // However, doing this additional check here is a bit safer.
        // TODO use `std::hint::unlikely` as soon as it's part of stable rust
        if payload.token.len() < REFRESH_TOKEN_VALIDATION_LEN {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid refresh token",
            ));
        }
        let (_, validation_str) = payload
            .token
            .split_at(payload.token.len() - REFRESH_TOKEN_VALIDATION_LEN);

        if claims.did.is_some() {
            if let Some(rt) = RefreshTokenDevice::find_opt(validation_str).await? {
                let ssf_ids =
                    SsfActor::is_active().then(|| (rt.user_id.clone(), rt.device_id.clone()));
                rt.delete().await?;
                if let Some(jti) = rt.access_token_jti {
                    IssuedToken::revoke(jti).await?;
                    TOKENS_REVOKED.fetch_add(1, Ordering::Relaxed);
                }
                if let Some((user_id, device_id)) = ssf_ids
                    && let Err(err) = SsfActor::session_revoked_for_device(user_id, device_id).await
                {
                    error!(?err, "Could not emit SSF session-revoked for device token");
                }
            }
        } else if let Some(rt) = RefreshToken::find_opt(validation_str).await? {
            let ssf_ids =
                SsfActor::is_active().then(|| (rt.user_id.clone(), rt.session_id.clone()));
            rt.delete().await?;
            if let Some(jti) = rt.access_token_jti {
                IssuedToken::revoke(jti).await?;
                TOKENS_REVOKED.fetch_add(1, Ordering::Relaxed);
            }
            if let Some((user_id, session_id)) = ssf_ids
                && let Err(err) = SsfActor::session_revoked(user_id, session_id).await
            {
                error!(?err, "Could not emit SSF session-revoked for refresh token");
            }
        }
    } else {
        let Some(jti) = claims.jti else {
            // We can only revoke new access tokens (at least Rauthy v0.34)
            // which contain the `jti` claim.
            return Ok(cors_header);
        };

        IssuedToken::revoke(jti.to_string()).await?;
        TOKENS_REVOKED.fetch_add(1, Ordering::Relaxed);

        if let Some(user_id) = claims.sub {
            if claims.did.is_some() {
                if let Some(rt) = RefreshTokenDevice::find_by_user_id_jti(user_id, jti).await? {
                    rt.delete().await?;
                }
            } else if let Some(rt) = RefreshToken::find_by_user_id_jti(user_id, jti).await? {
                rt.delete().await?;
            }
        }
    }

    Ok(cors_header)
}
