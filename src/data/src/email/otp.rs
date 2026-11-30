use crate::email::i18n::otp::I18nEmailOtp;
use crate::email::mailer::{EMail, EmailType};
use crate::email::mailer_callback::EMailCallback;
use crate::entity::theme::ThemeCssFull;
use crate::entity::users::User;
use crate::rauthy_config::RauthyConfig;
use askama::Template;
use std::time::Duration;
use tracing::error;

#[derive(Default, Template)]
#[template(path = "email/otp.html")]
pub struct EmailOtpHtml<'a> {
    pub lang: &'a str,
    pub theme_vars: String,
    pub email_sub_prefix: &'a str,
    pub code: &'a str,
    pub header: &'a str,
    pub text: &'a str,
}

#[derive(Default, Template)]
#[template(path = "email/otp.txt")]
pub struct EmailOtpTxt<'a> {
    pub email_sub_prefix: &'a str,
    pub code: &'a str,
    pub header: &'a str,
    pub text: &'a str,
}

pub async fn send_email_otp(code: &str, user: &User) {
    let theme_vars = ThemeCssFull::find_theme_variables_email()
        .await
        .unwrap_or_default();

    let email_sub_prefix = &RauthyConfig::get().vars.email.sub_prefix;

    let (subject, text, html) = {
        let i18n = I18nEmailOtp::build(&user.language);

        let text = EmailOtpTxt {
            email_sub_prefix,
            code,
            header: i18n.header,
            text: i18n.text.unwrap_or_default(),
        };

        let html = EmailOtpHtml {
            lang: user.language.as_str(),
            theme_vars,
            email_sub_prefix,
            code,
            header: i18n.header,
            text: i18n.text.unwrap_or_default(),
        };

        (i18n.subject, text, html)
    };

    let req = EMail {
        typ: EmailType::OtpRequest,
        recipient_name: user.email_recipient_name(),
        address: user.email.clone(),
        subject: format!("{email_sub_prefix} - {subject}"),
        text: Some(text.render().expect("Template rendering: EmailOtpTxt")),
        html: Some(html.render().expect("Template rendering: EmailOtpHtml")),
    };

    let res = RauthyConfig::get()
        .tx_email
        .send_timeout((req, EMailCallback::None), Duration::from_mins(1))
        .await;
    match res {
        Ok(()) => {}
        Err(ref e) => {
            error!(
                user.email, error = ?e,
                "sending otp email",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rauthy_config::Vars;
    use rauthy_common::language::Language;

    #[test]
    fn italian_otp_renders_in_html_and_plain_text() -> Result<(), askama::Error> {
        let vars = Vars::default();
        let template = &vars.templates.email_otp.it;
        let text = template.text.as_deref().unwrap();
        let code = "123456";
        let html = EmailOtpHtml {
            lang: Language::It.as_str(),
            code,
            header: &template.header,
            text,
            ..Default::default()
        }
        .render()?;
        let plain = EmailOtpTxt {
            code,
            header: &template.header,
            text,
            ..Default::default()
        }
        .render()?;

        assert_eq!(template.subject, "Codice monouso");
        assert!(html.contains("<html lang=\"it\">"));
        for body in [html, plain] {
            assert!(body.contains("Il tuo codice monouso è:"));
            assert!(body.contains(code));
        }

        Ok(())
    }
}
