use crate::api_cookie::ApiCookie;
use crate::entity::auth_providers::{AuthProvider, AuthProviderTemplate};
use crate::entity::clients::Client;
use crate::entity::consent_sources::{ConsentContent, ConsentDocs, LoginConsentContent};
use crate::entity::logos::Logo;
use crate::entity::magic_links::{MagicLink, MagicLinkUsage};
use crate::entity::password::PasswordPolicy;
use crate::entity::sessions::Session;
use crate::entity::users::User;
use crate::html::templates::{FrontendAction, HtmlTemplate, TplPasswordReset};
use crate::rauthy_config::RauthyConfig;
use actix_web::cookie::Cookie;
use jiff::Timestamp;
use rauthy_api_types::generic::PasswordPolicyResponse;
use rauthy_common::constants::{PROVIDER_ATPROTO, PWD_RESET_COOKIE};
use rauthy_common::language::Language;
use rauthy_common::utils::get_rand;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::cmp::max;
use tracing::warn;

impl HtmlTemplate {
    /// This function is only used during local dev to async resolve template values that are
    /// rendered into the HTML directly in prod.
    pub async fn build_from_str(
        s: &str,
        session: Option<Session>,
        client_id: Option<String>,
    ) -> Result<(Self, Option<Cookie<'_>>), ErrorResponse> {
        match s {
            "tpl_admin_btn_hide" => Ok((
                Self::AdminButtonHide(RauthyConfig::get().vars.access.admin_button_hide),
                None,
            )),
            "tpl_atproto_id" => {
                if RauthyConfig::get().vars.atproto.enable {
                    let provider = AuthProvider::find_by_iss(PROVIDER_ATPROTO.to_string()).await?;
                    Ok((Self::AtprotoId(provider.id), None))
                } else {
                    Err(ErrorResponse::new(
                        ErrorResponseType::NotFound,
                        "atproto disabled",
                    ))
                }
            }
            "tpl_auth_providers" => {
                let json = AuthProviderTemplate::get_all_json_template().await?;
                Ok((Self::AuthProviders(json), None))
            }
            "tpl_client_name" => {
                let Some(client_id) = client_id else {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::NotFound,
                        "no client_id",
                    ));
                };
                let client = Client::find_maybe_ephemeral(client_id).await?;
                Ok((Self::ClientName(client.name.unwrap_or_default()), None))
            }
            "tpl_client_logo_updated" => Ok((
                Self::ClientLogoUpdated(Some(Timestamp::now().as_millisecond())),
                None,
            )),
            "tpl_client_logo_updated_dark" => Ok((
                Self::ClientLogoUpdatedDark(Some(Timestamp::now().as_millisecond())),
                None,
            )),
            "tpl_client_favicon_updated" => {
                let updated = if let Some(client_id) = client_id {
                    Logo::find_client_favicon_updated(&client_id).await?
                } else {
                    None
                };
                Ok((Self::ClientFaviconUpdated(updated), None))
            }
            "tpl_consent_content" => {
                let Some(client_id) = client_id else {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::NotFound,
                        "no client_id",
                    ));
                };
                let client = Client::find_maybe_ephemeral(client_id).await?;
                let Some(docs) = ConsentDocs::find(&client, None, Language::default()).await?
                else {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::NotFound,
                        "consent disabled",
                    ));
                };
                let content = ConsentContent::build(&docs, &client.sanitize_login_scopes(None));
                let content = LoginConsentContent::new(content, &client, None);
                Ok((Self::ConsentContent(content), None))
            }
            "tpl_dashboard_enabled" => Ok((
                Self::DashboardEnabled(!RauthyConfig::get().vars.clients_dashboard.disable),
                None,
            )),
            "tpl_csrf_token" => {
                if let Some(s) = session {
                    Ok((Self::CsrfToken(s.csrf_token), None))
                } else {
                    Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "no session",
                    ))
                }
            }
            "tpl_device_user_code_length" => Ok((
                Self::DeviceUserCodeLength(max(
                    RauthyConfig::get().vars.device_grant.user_code_length,
                    255,
                ) as u8),
                None,
            )),
            "tpl_email_old" => Ok((Self::EmailOld("OLD@EMAIL.LOCAL".to_string()), None)),
            "tpl_email_new" => Ok((Self::EmailOld("NEW@EMAIL.LOCAL".to_string()), None)),
            "tpl_is_otp_email_enabled" => Ok((
                Self::IsOtpEmailEnabled(RauthyConfig::get().vars.otp.email.enable),
                None,
            )),
            "tpl_is_otp_time_enabled" => Ok((
                Self::IsOtpTimeEnabled(RauthyConfig::get().vars.otp.time.enable),
                None,
            )),
            "tpl_is_reg_open" => Ok((
                Self::IsRegOpen(RauthyConfig::get().vars.user_registration.enable),
                None,
            )),
            "tpl_reg_acc_init_immediate" => Ok((Self::reg_acc_init_immediate().await?, None)),
            // the LoginAction requires a complex logic + validation.
            // Simply always return None during local dev.
            "tpl_login_action" => Ok((Self::LoginAction(FrontendAction::None), None)),
            // "tpl_client_url" => todo!("extract info from referrer?"),
            "tpl_otp_length" => Ok((Self::OtpLength(RauthyConfig::get().vars.otp.length), None)),
            "tpl_passkey_reg_type" => Ok((Self::PasskeyRegType, None)),
            "tpl_restricted_email_domain" => Ok((
                Self::RestrictedEmailDomain(Self::restricted_email_domains()),
                None,
            )),
            "tpl_password_reset" => {
                // To have a good DX when working on the password reset, we want to create a new,
                // valid magic link automatically in DEV mode and return proper values directly.
                // At a valid session should have been created before to make this work.
                warn!(
                    r"

    The password reset form during local development does not behave like you would expect it to in
    production! To make working on this form less annoying and skip the magic link request / send
    / fetch from mails each time, you need to have a valid session for this form (during local
    development only of course).
    The information from the session will be extracted and a fresh magic link will be generated with
    each template fetch (reload of the page). This makes it possible to work on that form without
    the whole annoy E-Mail flow.

    This means it will always reset the password for the user with the current session, not any other
    user from a possibly existing magic link, for development speed.

                "
                );

                let user_id = session
                    .expect(
                        "To make the tpl_password_reset work automatically in local dev, \
                    you need to be logged in",
                    )
                    .user_id
                    .expect(
                        "To make the tpl_password_reset work automatically in local dev, \
                    you need to be logged in",
                    );
                let user = User::find(user_id).await?;

                MagicLink::delete_all_pwd_reset_for_user(user.id.clone()).await?;
                let usage = if user.password.is_none() && !user.has_webauthn_enabled() {
                    MagicLinkUsage::NewUser(None)
                } else {
                    MagicLinkUsage::PasswordReset(None)
                };
                let mut ml = MagicLink::create(
                    user.id.clone(),
                    RauthyConfig::get().vars.lifetimes.magic_link_pwd_reset,
                    usage,
                )
                .await?;
                let cookie_val = get_rand(48);
                ml.cookie = Some(cookie_val);
                ml.save().await?;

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
                    user_id: user.id,
                };

                let max_age_secs = ml.exp - Timestamp::now().as_second();
                let cookie = ApiCookie::build(PWD_RESET_COOKIE, ml.cookie.unwrap(), max_age_secs);

                Ok((Self::PasswordReset(tpl), Some(cookie)))
            }
            "tpl_password_reset_link_always" => Ok((
                Self::PasswordResetLinkAlways(
                    RauthyConfig::get().vars.access.password_reset_link_always,
                ),
                None,
            )),
            "tpl_user_values_config" => Ok((Self::UserValues, None)),
            _ => Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "invalid template id",
            )),
        }
    }
}
