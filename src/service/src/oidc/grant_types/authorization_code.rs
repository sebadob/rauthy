use crate::oidc::consent_grant::{consent_as_invalid_grant, exists_consent_grant};
use crate::token_set::{
    AuthCodeFlow, AuthTime, ConsentCheck, DeviceCodeFlow, DpopFingerprint, SessionId, TokenNonce,
    TokenScopes, TokenSet,
};
use actix_web::HttpRequest;
use actix_web::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_METHODS, HeaderName, HeaderValue,
};
use aws_lc_rs::digest;
use jiff::Timestamp;
use rauthy_api_types::oidc::{GrantType, TokenRequest};
use rauthy_common::constants::HEADER_DPOP_NONCE;
use rauthy_common::utils::{base64_url_encode, real_ip_from_req};
use rauthy_data::entity::auth_codes::AuthCode;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_dyn::ClientDyn;
use rauthy_data::entity::dpop_proof::DPoPProof;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::user_login_states::UserLoginState;
use rauthy_data::entity::users::User;
use rauthy_data::events::event::Event;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::{TOKENS_ISSUED, TokenFlow};
use std::str::FromStr;
use std::sync::atomic::Ordering;
use tracing::warn;

#[tracing::instrument(
    skip_all,
    fields(client_id = req_data.client_id, username = req_data.username)
)]
pub async fn grant_type_authorization_code(
    req: HttpRequest,
    req_data: TokenRequest,
) -> Result<(TokenSet, Vec<(HeaderName, HeaderValue)>), ErrorResponse> {
    if req_data.code.is_none() {
        warn!("'code' is missing");
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "'code' is missing",
        ));
    }
    if req_data.redirect_uri.is_none() {
        warn!("'redirect_uri' is missing");
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "'redirect_uri' is missing",
        ));
    }

    // check the client for external origin and oidc flow
    let (client_id, client_secret) = req_data.try_get_client_id_secret(&req)?;
    let client = Client::find_maybe_ephemeral(client_id.clone())
        .await
        .map_err(|mut err| {
            if err.error == ErrorResponseType::NotFound {
                err.message = format!("Client '{client_id}' not found").into();
            }
            err
        })?;
    client.validate_enabled()?;
    let header_origin = client.get_validated_origin_header(&req)?;
    if client.confidential {
        let secret = client_secret.ok_or_else(|| {
            warn!("'client_secret' is missing");
            ErrorResponse::new(ErrorResponseType::BadRequest, "'client_secret' is missing")
        })?;
        client.validate_secret(secret, &req).await?;
    }
    client.validate_flow(GrantType::AuthorizationCode)?;

    // check for DPoP header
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
    if let Some(h) = header_origin {
        headers.push(h);
        headers.push((
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("POST"),
        ));
        headers.push((
            ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        ));
    }

    let idx = req_data.code.as_ref().unwrap().to_owned();
    let code = match AuthCode::find_remove(idx).await {
        Ok(Some(code)) => code,
        Err(err) if err.error != ErrorResponseType::Unauthorized => return Err(err),
        _ => {
            warn!(
                "'auth_code' could not be found inside the cache - Host: {}",
                real_ip_from_req(&req)?,
            );
            return Err(ErrorResponse::new(
                ErrorResponseType::InvalidGrant,
                "'auth_code' could not be found inside the cache",
            ));
        }
    };
    // validate the oidc code
    code.validate_redirect_uri_exact(
        &client,
        req_data.redirect_uri.as_deref().unwrap_or_default(),
        RauthyConfig::get().vars.access.rfc_8252_enable,
    )?;
    if code.client_id != client_id {
        let err = format!("Wrong 'code' for client_id '{client_id}'");
        warn!(err);
        return Err(ErrorResponse::new(ErrorResponseType::InvalidGrant, err));
    }
    if !code.is_for_client(&client) {
        warn!("The Authorization Code was issued for a deleted client");
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidGrant,
            "'auth_code' could not be found inside the cache",
        ));
    }
    if code.exp < Timestamp::now().as_second() {
        warn!("The Authorization Code has expired");
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidGrant,
            "The Authorization Code has expired",
        ));
    }
    if let Some(challenge) = code.challenge.as_deref() {
        let Some(verifier) = req_data.code_verifier.as_deref() else {
            warn!("'code_verifier' is missing");
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "'code_verifier' is missing",
            ));
        };

        let matches = match code.challenge_method.as_deref() {
            None | Some("plain") => {
                constant_time_eq::constant_time_eq(challenge.as_bytes(), verifier.as_bytes())
            }
            Some("S256") => {
                let hash = digest::digest(&digest::SHA256, verifier.as_bytes());
                let hash_base64 = base64_url_encode(hash.as_ref());
                constant_time_eq::constant_time_eq(challenge.as_bytes(), hash_base64.as_bytes())
            }
            Some(method) => {
                warn!(
                    method,
                    "unsupported 'code_challenge_method' stored on auth code"
                );
                false
            }
        };

        if !matches {
            warn!("'code_verifier' does not match the challenge");
            return Err(ErrorResponse::new(
                ErrorResponseType::InvalidGrant,
                "'code_verifier' does not match the challenge",
            ));
        }
    } else if req_data.code_verifier.is_some() {
        // RFC 9700 §2.1.1: reject an unsolicited `code_verifier` for an auth code issued
        // without a `code_challenge` so a stripped PKCE parameter cannot silently downgrade.
        warn!("unexpected 'code_verifier' for authorization code without 'code_challenge'");
        return Err(ErrorResponse::new(
            ErrorResponseType::InvalidGrant,
            "unexpected 'code_verifier'",
        ));
    }

    // RFC 8707: a `resource` on the token request may only narrow (here: match) the
    // resource granted at the authorization request, never widen or introduce a new one.
    let resource = match (req_data.resource.as_deref(), code.resource.as_deref()) {
        (Some(requested), Some(granted)) if requested == granted => Some(granted.to_string()),
        (Some(_), _) => {
            warn!("token request `resource` was not granted at the authorization request");
            return Err(ErrorResponse::new(
                ErrorResponseType::InvalidTarget,
                "the requested `resource` was not granted at the authorization request",
            ));
        }
        (None, granted) => granted.map(String::from),
    };

    exists_consent_grant(&code.user_id, &client.id, code.resource.as_deref())
        .await
        .map_err(consent_as_invalid_grant)?;

    let user = User::find(code.user_id.clone()).await?;
    user.check_enabled()?;
    user.check_expired()?;

    let session = if let Some(sid) = code.session_id.clone() {
        let session = Session::find(sid).await?;
        // defense in-depth
        session.validate_user(&code.user_id)?;
        Some(session)
    } else {
        None
    };
    let acr = session.as_ref().and_then(Session::acr);

    let token_set = TokenSet::from_user(
        &user,
        &client,
        AuthTime::given(
            user.last_login
                .unwrap_or_else(|| Timestamp::now().as_second()),
        ),
        acr,
        None,
        dpop_fingerprint,
        code.nonce.clone().map(TokenNonce),
        Some(TokenScopes::new(code.scopes.join(" "))),
        code.session_id.clone().map(SessionId),
        resource,
        AuthCodeFlow::Yes,
        DeviceCodeFlow::No,
        // a revoke after the check above: the refresh token is only inserted with the grant
        ConsentCheck::Required,
    )
    .await
    .map_err(consent_as_invalid_grant)?;

    // update session metadata
    if let Some(mut slf) = session {
        // The auth code was issued for this exact user, so this is a re-auth of the same
        // principal: the session keeps the assurance level it has.
        let acr = slf
            .acr()
            .expect("the session of an issued auth code always carries its assurance level");
        slf.set_authenticated(&user, acr).await?;
    }

    if client.is_dynamic() {
        ClientDyn::update_used(&client.id).await?;
    }

    TOKENS_ISSUED[TokenFlow::AuthorizationCode as usize].fetch_add(1, Ordering::Relaxed);

    if RauthyConfig::get().vars.events.generate_token_issued {
        Event::token_issued("authorization_code", &client.id, Some(&user.email))
            .send()
            .await?;
    }

    // backchannel logout and login state tracking is not supported for ephemeral clients
    if !client.is_ephemeral() {
        UserLoginState::insert(&user.id, &client.id, code.session_id.as_deref()).await?;
    }

    // No location check here, this is done in `POST /authorize` already

    Ok((token_set, headers))
}
