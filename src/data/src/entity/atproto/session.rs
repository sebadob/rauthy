// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::database::{Cache, DB};
use crate::entity::atproto::dpop;
use crate::entity::atproto::resolver::Did;
use rauthy_api_types::atproto::TokenSet;
use rauthy_common::constants::CACHE_TTL_SESSION;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

/// The cached ATProto session of one login, keyed by the user's DID.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// The PKCS#8 DER of the P-256 key pair used for the DPoP proofs of this login.
    pub dpop_key: Vec<u8>,
    pub token_set: TokenSet,
}

/// The `com.atproto.server.getSession` data that rauthy needs from the PDS.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionData {
    pub email: Option<String>,
    pub email_confirmed: Option<bool>,
}

/// Stores the session of a completed login in the cache.
///
/// # Errors
///
/// For a failed cache write.
pub async fn store_session(did: &Did, session: &Session) -> Result<(), ErrorResponse> {
    DB::hql()
        .put(Cache::Atproto, did.as_ref(), session, CACHE_TTL_SESSION)
        .await?;
    Ok(())
}

/// Loads the cached session of a completed login by its DID.
///
/// # Errors
///
/// For a missing session or a failed cache read.
pub async fn find_session(did: &Did) -> Result<Session, ErrorResponse> {
    let Some(session) = DB::hql().get(Cache::Atproto, did.as_ref()).await? else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "no ATProto session found",
        ));
    };
    Ok(session)
}

/// Fetches the session data of the logged-in user from their PDS, using the DPoP-bound access
/// token of the cached session.
///
/// # Errors
///
/// For a failed or unauthorized request, or an invalid response.
pub async fn get_session(session: &Session) -> Result<SessionData, ErrorResponse> {
    let pds = reqwest::Url::parse(&session.token_set.aud).map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("invalid PDS endpoint `{}`: {err}", session.token_set.aud),
        )
    })?;
    let url = pds
        .join("/xrpc/com.atproto.server.getSession")
        .map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("failed to build the getSession URL: {err}"),
            )
        })?;
    let request = rauthy_common::http_client()
        .get(url)
        .header(
            reqwest::header::AUTHORIZATION,
            format!("DPoP {}", session.token_set.access_token),
        )
        .build()
        .map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("failed to build request: {err}"),
            )
        })?;

    let response = dpop::send(request, &session.dpop_key, &session.token_set.sub, false).await?;
    if response.status != 200 {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!(
                "getSession failed with status {}: {}",
                response.status,
                String::from_utf8_lossy(&response.body),
            ),
        ));
    }

    let parsed: GetSessionResponse = serde_json::from_slice(&response.body)?;
    Ok(parsed.data)
}

#[derive(Deserialize)]
struct GetSessionResponse {
    data: SessionData,
}
