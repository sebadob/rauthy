use crate::rauthy_config::{RauthyConfig, VarsTemplate};
use rauthy_common::language::Language;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct I18nEmailPasswordNew<'a> {
    pub subject: &'a str,
    pub header: &'a str,
    pub text: Option<&'a str>,
    pub click_link: &'a str,
    pub validity: &'a str,
    pub expires: &'a str,
    pub button_text: &'a str,
    pub footer: Option<&'a str>,
}

impl From<&'static VarsTemplate> for I18nEmailPasswordNew<'_> {
    fn from(tpl: &'static VarsTemplate) -> Self {
        Self {
            subject: tpl.subject.as_ref(),
            header: tpl.header.as_ref(),
            text: tpl.text.as_deref(),
            click_link: tpl
                .click_link
                .as_ref()
                .expect("Missing `click_link` in `password_new` template"),
            validity: tpl
                .validity
                .as_ref()
                .expect("Missing `validity` in `password_new` template"),
            expires: tpl
                .expires
                .as_ref()
                .expect("Missing `expires` in `password_new` template"),
            button_text: tpl
                .button
                .as_ref()
                .expect("Missing `button` in `password_new` template"),
            footer: tpl.footer.as_deref(),
        }
    }
}

impl I18nEmailPasswordNew<'_> {
    #[must_use]
    pub fn build(lang: &Language) -> Self {
        let tpls = &RauthyConfig::get().vars.templates.password_new;
        match lang {
            Language::Cs => (&tpls.cs).into(),
            Language::De => (&tpls.de).into(),
            Language::En => (&tpls.en).into(),
            Language::Es => (&tpls.es).into(),
            Language::Fr => (&tpls.fr).into(),
            Language::It => (&tpls.it).into(),
            Language::Ja => (&tpls.ja).into(),
            Language::Ko => (&tpls.ko).into(),
            Language::Nb => (&tpls.nb).into(),
            Language::Nl => (&tpls.nl).into(),
            Language::Pl => (&tpls.pl).into(),
            Language::Pt => (&tpls.pt).into(),
            Language::Ru => (&tpls.ru).into(),
            Language::Uk => (&tpls.uk).into(),
            Language::ZhHans => (&tpls.zhhans).into(),
        }
    }
}
