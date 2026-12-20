use crate::oidc;
use crate::oidc::authorize::{AuthorizeData, FirstFactor};
use actix_web::HttpRequest;
use actix_web::cookie::Cookie;
use rauthy_api_types::auth_providers::ProviderCallbackRequest;
use rauthy_common::constants::{COOKIE_UPSTREAM_CALLBACK, PROVIDER_ATPROTO};
use rauthy_common::sha256;
use rauthy_common::utils::base64_url_encode;
use rauthy_data::AuthStep;
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::entity::auth_providers::{
    AuthProvider, AuthProviderCallback, AuthProviderType, NewFederatedUserCreated,
};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::sessions::{Session, SessionState};
use rauthy_data::entity::users::User;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use tracing::error;

/// The callback is single-use: it is atomically taken out of the cache before anything is
/// validated, so every request after the first one fails, whatever its outcome.
pub async fn login_finish<'a>(
    req: &'a HttpRequest,
    payload: &'a ProviderCallbackRequest,
    mut session: Session,
) -> Result<(AuthStep, Cookie<'a>, NewFederatedUserCreated), ErrorResponse> {
    // the callback id for the cache should be inside the encrypted cookie
    let callback_id = ApiCookie::from_req(req, COOKIE_UPSTREAM_CALLBACK).ok_or_else(|| {
        ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Missing encrypted callback cookie",
        )
    })?;

    let slf = AuthProviderCallback::find_remove(callback_id).await?;
    let provider = AuthProvider::find(&slf.provider_id).await?;
    provider.validate_enabled()?;

    // validate state
    if let Err(err) = validate_callback_state(&provider.issuer, &slf.callback_id, payload) {
        error!("{}", err.message);
        return Err(err);
    }

    // validate csrf token
    if !constant_time_eq::constant_time_eq(slf.xsrf_token.as_bytes(), payload.xsrf_token.as_bytes())
    {
        error!("invalid CSRF token");
        return Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "invalid CSRF token",
        ));
    }

    // validate PKCE verifier
    let hash_base64 = base64_url_encode(sha256!(payload.pkce_verifier.as_bytes()));
    if !constant_time_eq::constant_time_eq(slf.pkce_challenge.as_bytes(), hash_base64.as_bytes()) {
        error!("invalid PKCE verifier");
        return Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "invalid PKCE verifier",
        ));
    }

    // Whether this is a link or a login is decided by the single-use callback alone. A link is
    // only finished by the authenticated session of the user that started it, and that is
    // checked before anything is requested upstream.
    let link_user = match &slf.link {
        None => None,
        Some(link) => {
            if session.state()? != SessionState::Auth
                || session.id != link.session_id
                || session.user_id.as_deref() != Some(link.user_id.as_str())
            {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "the session does not match the one that started the link",
                ));
            }
            Some(User::find(link.user_id.clone()).await?)
        }
    };

    // request is valid -> fetch token for the user

    // deserialize payload and validate the information
    let (user, provider_mfa_login, is_new_user) = if provider.issuer == PROVIDER_ATPROTO {
        slf.extract_user_at_proto(&provider, link_user.as_ref(), payload)
            .await?
    } else if slf.apple.is_some() || provider.typ == AuthProviderType::Apple {
        // Also taken when only one of the two says Apple: a provider that changed its type while
        // the login was open is rejected in there instead of being handled as something else.
        slf.extract_user_apple(&provider, link_user.as_ref(), payload)
            .await?
    } else {
        slf.extract_user(&provider, link_user.as_ref(), payload)
            .await?
    };

    user.check_enabled()?;
    user.check_expired()?;

    // callback data deletion cookie
    let cookie = ApiCookie::build(COOKIE_UPSTREAM_CALLBACK, "", 0);

    if link_user.is_some() {
        // If this is the case, we don't need to validate any further client values.
        // We will not generate a new auth code at all -> this is just a request to federate
        // an existing account. The federation has been done in the step above already.
        return Ok((AuthStep::ProviderLink, cookie, is_new_user));
    }

    // From here on, we deal with a normal login instead of just an account federation.

    let mfa_methods = user.allowed_mfa_methods().await;

    let client = Client::find_maybe_ephemeral(slf.req_client_id).await?;
    let header_origin = client.get_validated_origin_header(req)?;

    let auth_step = oidc::authorize::finish_authorize(
        req,
        user,
        client,
        &mut session,
        AuthorizeData {
            redirect_uri: slf.req_redirect_uri,
            scopes: slf.req_scopes,
            state: slf.req_state,
            nonce: slf.req_nonce,
            code_challenge: slf.req_code_challenge,
            code_challenge_method: slf.req_code_challenge_method,
            resource: slf.req_resource,
            consent: slf.req_consent,
            first_factor: FirstFactor::Proven,
            header_origin,
            mfa_methods,
            is_forward_auth: slf.is_forward_auth,
        },
        None,
        Some(provider_mfa_login),
    )
    .await
    .map_err(|err| {
        // the spent callback cannot be retried
        if matches!(err.error, ErrorResponseType::ServiceUnavailable(_)) {
            ErrorResponse::new(
                ErrorResponseType::Connection,
                "The consent content is unavailable, please start the login again",
            )
        } else {
            err
        }
    })?;

    Ok((auth_step, cookie, is_new_user))
}

/// Validates the `state` of an upstream authorization response.
///
/// ATProto is skipped here: the ATProto client validates its `state`, the callback id, against
/// the callback session, and also checks the `iss` parameter.
/// For all other providers, `state` must always match, no matter which other values the
/// client sent along. In particular, `iss_atproto` is only ever used for ATProto.
fn validate_callback_state(
    provider_issuer: &str,
    callback_id: &str,
    payload: &ProviderCallbackRequest,
) -> Result<(), ErrorResponse> {
    if provider_issuer == PROVIDER_ATPROTO {
        return Ok(());
    }

    if !constant_time_eq::constant_time_eq(callback_id.as_bytes(), payload.state.as_bytes()) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "`state` does not match",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ISSUER: &str = "https://upstream.example.com/auth/v1/";

    fn payload(state: &str, iss_atproto: Option<&str>) -> ProviderCallbackRequest {
        ProviderCallbackRequest {
            state: state.to_string(),
            code: "code".to_string(),
            xsrf_token: "xsrf".to_string(),
            pkce_verifier: "verifier".to_string(),
            iss_atproto: iss_atproto.map(String::from),
        }
    }

    #[test]
    fn test_validate_callback_state() {
        assert!(validate_callback_state(ISSUER, "cb1", &payload("cb1", None)).is_ok());

        let err = validate_callback_state(ISSUER, "cb1", &payload("cb2", None)).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::BadRequest);
    }

    #[test]
    fn test_validate_callback_state_ignores_iss_for_non_atproto() {
        // an `iss_atproto` must never disable the `state` check for a non-ATProto provider
        for iss in [ISSUER, "https://bsky.social", "atproto"] {
            assert!(validate_callback_state(ISSUER, "cb1", &payload("cb1", Some(iss))).is_ok());

            let err =
                validate_callback_state(ISSUER, "cb1", &payload("cb2", Some(iss))).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest, "{iss}");
        }
    }

    #[test]
    fn test_validate_callback_state_atproto() {
        // state and iss are validated by the ATProto client itself
        assert!(validate_callback_state(PROVIDER_ATPROTO, "cb1", &payload("other", None)).is_ok());
        assert!(
            validate_callback_state(
                PROVIDER_ATPROTO,
                "cb1",
                &payload("other", Some("https://bsky.social"))
            )
            .is_ok()
        );
    }
}
