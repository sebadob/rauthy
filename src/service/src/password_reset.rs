use crate::ssf::SsfActor;
use actix_web::http::header::LOCATION;
use actix_web::{HttpRequest, HttpResponse, cookie};
use jiff::Timestamp;
use rauthy_api_types::generic::PasswordPolicyResponse;
use rauthy_api_types::users::{
    PasswordResetRequest, WebauthnRegFinishRequest, WebauthnRegStartRequest,
};
use rauthy_common::constants::{PWD_CSRF_HEADER, PWD_RESET_COOKIE};
use rauthy_common::language::Language;
use rauthy_common::utils::{get_rand, real_ip_from_req};
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::entity::magic_links::{MagicLink, MagicLinkUsage};
use rauthy_data::entity::password::PasswordPolicy;
use rauthy_data::entity::pwd_exp_mails::PasswordExpMail;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::theme::ThemeCssFull;
use rauthy_data::entity::users::User;
use rauthy_data::entity::webauthn;
use rauthy_data::entity::webauthn::auth_req::WebauthnServiceReq;
use rauthy_data::entity::webauthn::passkey::PasskeyEntity;
use rauthy_data::events::event::Event;
use rauthy_data::html::templates::{PwdResetHtml, TplPasswordReset};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::ssf::{
    CaepOptionalClaims, CredentialChangeEvent, CredentialChangeType, CredentialType,
};
use tracing::{debug, error};

/// Returns `(response body, set-cookie)`
pub async fn handle_get_pwd_reset<'a>(
    req: HttpRequest,
    user_id: String,
    reset_id: String,
    no_html: bool,
) -> Result<(String, cookie::Cookie<'a>), ErrorResponse> {
    let mut ml = MagicLink::find(&reset_id).await?;
    ml.validate(&user_id, &req, false)?;

    let user = User::find(ml.user_id.clone()).await?;
    let lang = Language::try_from(&req).unwrap_or_default();

    let content = if no_html {
        ml.csrf_token.clone()
    } else {
        let password_policy = PasswordPolicy::find().await?;
        let tpl = TplPasswordReset {
            csrf_token: ml.csrf_token.clone(),
            magic_link_id: ml.id.clone(),
            needs_mfa: user.has_webauthn_enabled(),
            password_policy: PasswordPolicyResponse::from(password_policy),
            redirect_timeout: RauthyConfig::get()
                .vars
                .user_values
                .password_reset_redirect_timeout,
            user_id,
        };
        PwdResetHtml::build(&lang, ThemeCssFull::find_theme_ts_rauthy().await?, tpl)
    };

    // generate a cookie value and save it to the magic link
    let cookie_val = get_rand(48);
    ml.cookie = Some(cookie_val);
    ml.save().await?;

    let max_age_secs = ml.exp - Timestamp::now().as_second();
    let cookie = ApiCookie::build(PWD_RESET_COOKIE, ml.cookie.unwrap(), max_age_secs);

    Ok((content, cookie))
}

#[tracing::instrument(level = "debug", skip_all, fields(user_id = user_id))]
pub async fn handle_put_user_passkey_start(
    req: HttpRequest,
    user_id: String,
    req_data: WebauthnRegStartRequest,
) -> Result<HttpResponse, ErrorResponse> {
    // validate user_id / given email address
    debug!("getting user");
    let user = User::find(user_id).await?;

    debug!("getting magic link");
    // unwrap is safe -> checked in API endpoint already
    let ml_id = req_data.magic_link_id.as_ref().unwrap();
    let ml = MagicLink::find(ml_id).await?;
    ml.validate(&user.id, &req, true)?;

    // if we register a new passkey, we need to make sure that the magic link is for a new user
    match MagicLinkUsage::try_from(&ml.usage)? {
        MagicLinkUsage::NewUser(_) => {}
        _ => {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "You cannot register a new passkey here for an existing user",
            ));
        }
    }

    webauthn::register::reg_start(user.id, req_data)
        .await
        .map(|ccr| HttpResponse::Ok().json(ccr))
}

#[tracing::instrument(level = "debug", skip_all, fields(user_id = user_id))]
pub async fn handle_put_user_passkey_finish(
    req: HttpRequest,
    user_id: String,
    req_data: WebauthnRegFinishRequest,
) -> Result<HttpResponse, ErrorResponse> {
    // unwrap is safe -> checked in API endpoint already
    let ml_id = req_data.magic_link_id.as_ref().unwrap();
    let ml = MagicLink::find(ml_id).await?;
    ml.validate(&user_id, &req, true)?;

    // Atomically claim the link before doing any work, so two concurrent requests
    // cannot both register a passkey with the same link.
    ml.claim().await?;

    // finish webauthn request -> always force UV for passkey only accounts
    debug!("ml is valid - finishing webauthn request");
    let is_new_user = matches!(
        MagicLinkUsage::try_from(&ml.usage),
        Ok(MagicLinkUsage::NewUser(_))
    );
    let passkey_name = req_data.passkey_name.clone();
    webauthn::register::reg_finish(user_id.clone(), req_data, is_new_user).await?;
    if SsfActor::is_active() {
        let passkey = PasskeyEntity::find(&user_id, &passkey_name).await?;
        if let Err(err) =
            SsfActor::passkey_credential_change(&passkey, CredentialChangeType::Create).await
        {
            error!(
                ?err,
                "Could not emit SSF credential-change for magic-link passkey"
            );
        }
    }

    // validate csrf token
    match req.headers().get(PWD_CSRF_HEADER) {
        None => {
            return Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "CSRF Token is missing",
            ));
        }
        Some(token) => {
            if !constant_time_eq::constant_time_eq(
                ml.csrf_token.as_bytes(),
                token.to_str().unwrap_or("").as_bytes(),
            ) {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Invalid CSRF Token",
                ));
            }
        }
    }

    User::set_email_verified(user_id, true).await?;

    // delete the cookie
    let cookie = ApiCookie::build(PWD_RESET_COOKIE, "", 0);
    let mut res = HttpResponse::Created();
    res.cookie(cookie);
    let ml_redirect_uri = match MagicLinkUsage::try_from(&ml.usage) {
        Ok(MagicLinkUsage::NewUser(redirect_uri)) => redirect_uri,
        _ => None,
    };
    let redirect_uri = ml_redirect_uri.or_else(|| {
        RauthyConfig::get()
            .vars
            .user_registration
            .post_reset_redirect_uri
            .clone()
    });
    if let Some(loc) = redirect_uri {
        res.insert_header((LOCATION, loc));
    }
    Ok(res.finish())
}

/// Returns (magic link deletion cookie, optional custom redirect uri)
#[tracing::instrument(level = "debug", skip_all, fields(user_id = user_id))]
pub async fn handle_put_user_password_reset<'a>(
    req: HttpRequest,
    user_id: String,
    req_data: PasswordResetRequest,
) -> Result<(cookie::Cookie<'a>, Option<String>), ErrorResponse> {
    // validate user_id
    let mut user = User::find(user_id).await?;

    // check MFA code
    if user.has_webauthn_enabled() {
        match req_data.mfa_code {
            None => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "MFA code is missing",
                ));
            }
            Some(code) => {
                let svc_req = WebauthnServiceReq::find_remove(code).await?;
                if svc_req.user_id != user.id {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::Forbidden,
                        "User ID does not match",
                    ));
                }
            }
        }
    }

    let ml = MagicLink::find(&req_data.magic_link_id).await?;
    ml.validate(&user.id, &req, true)?;

    user.apply_password_rules(&req_data.password).await?;

    // Atomically claim the link before saving the new password, so two concurrent
    // requests cannot both reset the password with the same link.
    ml.claim().await?;
    user.save_password_reset().await?;

    let ip = match real_ip_from_req(&req).ok() {
        None => {
            error!("Extracting clients real IP from HttpRequest during password reset");
            "UNKNOWN".to_string()
        }
        Some(ip) => ip.to_string(),
    };
    RauthyConfig::get()
        .tx_events
        .send_async(Event::user_password_reset(
            format!("Reset via Password Reset Form: {}", user.email),
            Some(ip),
        ))
        .await
        .unwrap();

    // delete all existing user sessions to have a clean flow
    Session::invalidate_for_user(&user.id).await?;

    if SsfActor::is_active()
        && let Err(err) = SsfActor::session_revoked(user.id.clone(), None).await
    {
        error!(
            ?err,
            "Could not emit SSF session-revoked after password reset"
        );
    }
    if SsfActor::is_active()
        && let Err(err) = SsfActor::credential_change(
            user.id.clone(),
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type: CredentialType::Password,
                change_type: CredentialChangeType::Update,
                friendly_name: None,
                fido2_aaguid: None,
            },
        )
        .await
    {
        error!(
            ?err,
            "Could not emit SSF credential-change after password reset"
        );
    }

    // reset password exp reminder emails
    PasswordExpMail::delete(user.id).await?;

    // a `redirect_uri` from the magic link always has priority over the config fallback
    let ml_redirect_uri = match MagicLinkUsage::try_from(&ml.usage)? {
        MagicLinkUsage::NewUser(redirect_uri) | MagicLinkUsage::PasswordReset(redirect_uri) => {
            redirect_uri
        }
        MagicLinkUsage::EmailChange(_) => None,
    };
    let redirect_uri = ml_redirect_uri.or_else(|| {
        RauthyConfig::get()
            .vars
            .user_registration
            .post_reset_redirect_uri
            .clone()
    });

    // delete the cookie
    let cookie = ApiCookie::build(PWD_RESET_COOKIE, "", 0);
    Ok((cookie, redirect_uri))
}
