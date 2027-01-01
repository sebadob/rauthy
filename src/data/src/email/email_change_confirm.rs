use crate::email::i18n::confirm_change::I18nEmailConfirmChange;
use crate::email::mailer::{EMail, EmailType};
use crate::email::mailer_callback::EMailCallback;
use crate::entity::theme::ThemeCssFull;
use crate::entity::users::User;
use crate::rauthy_config::RauthyConfig;
use askama::Template;
use std::borrow::Cow;
use std::time::Duration;
use tracing::error;

#[derive(Debug, Clone, Copy)]
pub enum EmailChangeSource<'a> {
    User,
    Admin,
    /// A login via the upstream auth provider with this name
    Provider(&'a str),
}

#[derive(Default, Template)]
#[template(path = "email/confirm_change.html")]
pub struct EMailConfirmChangeHtml<'a> {
    pub lang: &'a str,
    pub theme_vars: String,
    pub email_sub_prefix: &'a str,
    pub header: &'a str,
    pub msg: &'a str,
    pub email_changed_to: &'a str,
    pub reason: &'a str,
}

#[derive(Default, Template)]
#[template(path = "email/confirm_change.txt")]
pub struct EMailConfirmChangeTxt<'a> {
    pub email_sub_prefix: &'a str,
    pub header: &'a str,
    pub msg: &'a str,
    pub email_changed_to: &'a str,
    pub reason: &'a str,
}

pub async fn send_email_confirm_change(
    user: &User,
    email_addr: &str,
    email_changed_to: &str,
    source: EmailChangeSource<'_>,
) {
    let i18n = I18nEmailConfirmChange::build(&user.language);
    let email_sub_prefix = &RauthyConfig::get().vars.email.sub_prefix;
    let reason = match source {
        EmailChangeSource::User => Cow::default(),
        EmailChangeSource::Admin => Cow::from(i18n.msg_from_admin),
        EmailChangeSource::Provider(name) => {
            Cow::from(format!("{} {name}", i18n.msg_from_provider))
        }
    };
    let text = EMailConfirmChangeTxt {
        email_sub_prefix,
        header: i18n.subject,
        msg: i18n.msg,
        email_changed_to,
        reason: &reason,
    };

    let theme_vars = ThemeCssFull::find_theme_variables_email()
        .await
        .unwrap_or_default();
    let html = EMailConfirmChangeHtml {
        lang: user.language.as_str(),
        theme_vars,
        email_sub_prefix,
        header: i18n.subject,
        msg: i18n.msg,
        email_changed_to,
        reason: &reason,
    };

    let req = EMail {
        typ: EmailType::EmailChangeConfirm,
        recipient_name: user.email_recipient_name(),
        address: email_addr.to_string(),
        subject: format!("{email_sub_prefix} - {}", i18n.subject),
        text: Some(
            text.render()
                .expect("Template rendering: EMailConfirmChangeTxt"),
        ),
        html: Some(
            html.render()
                .expect("Template rendering: EMailConfirmChangeHtml"),
        ),
    };

    let res = RauthyConfig::get()
        .tx_email
        .send_timeout((req, EMailCallback::None), Duration::from_secs(10))
        .await;
    match res {
        Ok(()) => {}
        Err(ref e) => {
            error!(
                email_addr, error = ?e,
                "sending email change confirm",
            );
        }
    }
}
