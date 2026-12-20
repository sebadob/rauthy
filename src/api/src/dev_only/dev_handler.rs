use crate::{auth_providers, oidc, users};
use actix_web::{FromRequest, HttpRequest, HttpResponse, web};
use futures::StreamExt;
use rauthy_api_types::auth_providers::ProviderCallbackRequest;
use rauthy_api_types::oidc::{LoginRequest, LogoutRequest};
use rauthy_api_types::users::NewUserRegistrationRequest;
use rauthy_common::http_client;
use rauthy_data::entity::auth_provider_apple::{
    AuthProviderCallbackApple, AuthProviderCallbackApplePost,
};
use rauthy_data::entity::auth_providers::AuthProviderCallback;
use rauthy_data::entity::browser_id::{BrowserId, BrowserIdSetNew};
use rauthy_data::entity::jwk::JWKSPublicKey;
use rauthy_data::entity::magic_links::MagicLink;
use rauthy_data::entity::one_time_password::OneTimePassword;
use rauthy_data::entity::principal::Principal;
use rauthy_data::html::templates::HtmlTemplate;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_service::oidc::logout;
use tokio::fs;
use validator::Validate;

#[derive(serde::Deserialize)]
pub struct TemplateQuery {
    client_id: Option<String>,
}

/// Dev-only: integration tests need the email OTP code which is normally never returned anywhere.
#[derive(serde::Deserialize)]
pub struct DevOtpCodeRequest {
    user_id: String,
}

/// Dev-only: integration tests need the id of a password reset magic link, which is normally
/// only ever transported via mail.
#[derive(serde::Deserialize)]
pub struct DevMagicLinkRequest {
    user_id: String,
}

/// Dev-only: integration tests need a pending upstream login to expire right away instead of
/// after its timeout.
#[derive(serde::Deserialize)]
pub struct DevProviderCallbackRequest {
    state: String,
}

/// Dev-only: integration tests need to fetch a key through the remote JWKS cache, which no
/// public endpoint exposes on its own.
#[derive(serde::Deserialize)]
pub struct DevJwksFetchRequest {
    jwks_uri: String,
    kid: String,
}

#[derive(serde::Deserialize)]
pub struct DevConsentQuery {
    pub lang: String,
}

pub fn get_consent(lang: &str) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let doc = match lang {
        "en" => serde_json::json!({
            "name": "Rauthy Dev API",
            "intro": "This consent document is served by the local dev server from \
                `GET /auth/v1/dev/consent` and configured in `[[consent.sources]]`.",
            "terms_url": "https://sebadob.github.io/rauthy/",
            "scopes": {
                "openid": {
                    "title": "Sign you in",
                    "description": "Confirms to the app who you are.",
                },
                "email": {
                    "title": "Read your E-Mail address",
                    "description": "The app may send you E-Mails.",
                },
                "profile": {
                    "title": "Read your profile",
                    "description": "Your name, picture, language and time zone.",
                },
                "groups": {
                    "title": "Read your groups",
                    "description": "The app may grant you access based on them.",
                    "warning": true,
                },
                "address": {
                    "title": "Read your address",
                    "description": "Your postal address.",
                },
                "phone": {
                    "title": "Read your phone number",
                    "description": "The app may call you.",
                },
            },
        }),
        "de" => serde_json::json!({
            "name": "Rauthy Dev API",
            "intro": "Dieses Einwilligungsdokument liefert der lokale Dev-Server über \
                `GET /auth/v1/dev/consent`, eingetragen in `[[consent.sources]]`.",
            "terms_url": "https://sebadob.github.io/rauthy/",
            "scopes": {
                "openid": {
                    "title": "Dich anmelden",
                    "description": "Bestätigt der App, wer du bist.",
                },
                "email": {
                    "title": "Deine E-Mail-Adresse lesen",
                    "description": "Die App kann dir E-Mails senden.",
                },
                "profile": {
                    "title": "Dein Profil lesen",
                    "description": "Dein Name, Bild, Sprache und Zeitzone.",
                },
                "groups": {
                    "title": "Deine Gruppen lesen",
                    "description": "Die App kann dir anhand dieser Zugriff gewähren.",
                },
                "address": {
                    "title": "Deine Adresse lesen",
                    "description": "Deine Postanschrift.",
                },
                "phone": {
                    "title": "Deine Telefonnummer lesen",
                    "description": "Die App kann dich anrufen.",
                },
            },
        }),
        // Rauthy shows the `en` document for any language the source answers with 404
        _ => return Ok(HttpResponse::NotFound().finish()),
    };

    Ok(HttpResponse::Ok().json(doc))
}

pub async fn get_template(
    id: web::Path<String>,
    query: web::Query<TemplateQuery>,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let principal = web::ReqData::<Principal>::extract(&req).await?;
    let session = principal.validate_session_auth().ok().cloned();
    let client_id = query.into_inner().client_id;
    let (tpl, cookie) = HtmlTemplate::build_from_str(id.as_str(), session, client_id).await?;

    if let Some(cookie) = cookie {
        Ok(HttpResponse::Ok().cookie(cookie).body(tpl.inner()))
    } else {
        Ok(HttpResponse::Ok().body(tpl.inner()))
    }
}

pub async fn post_dev_only_endpoints(
    typ: web::Path<String>,
    req: HttpRequest,
    browser_id: BrowserId,
    mut payload: web::Payload,
) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    // for some weird reason, the `payload` would be empty, if we extract it here from `req`
    let mut body = web::BytesMut::new();
    while let Some(chunk) = payload.next().await {
        let chunk = chunk?;
        if (body.len() + chunk.len()) > 262_144 {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "payload too large",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    let bytes = body.as_ref();

    match typ.as_str() {
        "authorize" => {
            let payload = serde_json::from_slice::<LoginRequest>(bytes)?;
            let principal = web::ReqData::<Principal>::extract(&req).await?;
            oidc::post_authorize_handle(req, payload, principal, browser_id).await
        }
        "backchannel_logout" => {
            // This endpoint is only used in integration tests.
            // It will only parse the `logout_token` and save it into a file on disk, so the
            // file can be read from inside test cases and validated properly.
            let params = serde_urlencoded::from_bytes::<LogoutRequest>(bytes)?;
            params.validate()?;
            if params.logout_token.is_none() {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "expected 'logout_token'",
                ));
            }

            let dir = "src/bin/tests/test_data";
            fs::create_dir_all(dir).await?;
            fs::write(format!("{dir}/logout_token"), params.logout_token.unwrap()).await?;
            Ok(HttpResponse::Ok().finish())
        }
        "browser_id" => {
            if browser_id.needs_set_new() == BrowserIdSetNew::Yes {
                Ok(HttpResponse::Ok().cookie(BrowserId::new_cookie()).finish())
            } else {
                Ok(HttpResponse::Ok().finish())
            }
        }
        "logout" => {
            let params = serde_urlencoded::from_bytes::<LogoutRequest>(bytes)?;
            params.validate()?;
            let principal = web::ReqData::<Principal>::extract(&req).await.ok();
            let session = principal.and_then(|p| p.validate_session_auth().ok().cloned());
            logout::post_logout_handle(req, params, session).await
        }
        "providers_callback" => {
            let payload = serde_json::from_slice::<ProviderCallbackRequest>(bytes)?;
            let principal = web::ReqData::<Principal>::extract(&req).await?;
            auth_providers::post_provider_callback_handle(req, payload, principal).await
        }
        "provider_callback_expire" => {
            // Dev-only helper for integration tests: an upstream login expires after 5 minutes,
            // so a test of an expired login would have to wait for that long.
            let payload = serde_json::from_slice::<DevProviderCallbackRequest>(bytes)?;
            // the callback itself may already be gone, which is fine here
            let _ = AuthProviderCallback::find_remove(payload.state.clone()).await;
            AuthProviderCallbackApple::delete_post_slot(&payload.state).await?;
            AuthProviderCallbackApplePost::find_remove(&payload.state).await?;

            Ok(HttpResponse::Ok().finish())
        }
        "jwks_fetch" => {
            // Dev-only helper for integration tests: fetches one key through the remote JWKS
            // cache and returns its modulus, so a test can tell which key set answered.
            let payload = serde_json::from_slice::<DevJwksFetchRequest>(bytes)?;
            let key =
                JWKSPublicKey::fetch_remote(http_client(), &payload.jwks_uri, &payload.kid)
                    .await?;

            Ok(HttpResponse::Ok().body(key.n.unwrap_or_default()))
        }
        "magic_link" => {
            // Dev-only helper for integration tests: a password reset link leaves the backend
            // only via mail, so tests have no other way to ever get the id of a valid link.
            let payload = serde_json::from_slice::<DevMagicLinkRequest>(bytes)?;
            let link = MagicLink::find_pwd_reset_for_user(&payload.user_id).await?;

            Ok(HttpResponse::Ok().body(link.id))
        }
        "otp_code" => {
            // Dev-only helper for integration tests: an email OTP code is only ever sent out via
            // mail, so tests have no other way to ever get the value of a valid code. Not limited
            // to `is_active` rows, because tests also need the code that activates an OTP.
            let payload = serde_json::from_slice::<DevOtpCodeRequest>(bytes)?;
            let otps = OneTimePassword::find_for_user(&payload.user_id).await?;
            let Some(otp) = otps.first() else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::NotFound,
                    "No OTP for this user",
                ));
            };

            Ok(HttpResponse::Ok().body(otp.dev_current_code()?))
        }
        "register" => {
            let payload = serde_json::from_slice::<NewUserRegistrationRequest>(bytes)?;
            users::post_users_register_handle(req, payload).await
        }
        _ => {
            tracing::warn!("unhandled DEV template request: {}", typ);
            Ok(HttpResponse::NotFound().finish())
        }
    }
}
