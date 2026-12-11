use crate::constants::COOKIE_LOCALE;
use actix_web::HttpRequest;
use actix_web::http::header::{ACCEPT_LANGUAGE, HeaderValue};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::str::FromStr;
use strum::IntoEnumIterator;
use tracing::debug;

#[derive(
    Debug,
    Default,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::EnumIter,
    utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Cs,
    De,
    #[default]
    En,
    Es,
    Fr,
    Ja,
    Ko,
    Nb,
    Nl,
    Pl,
    Pt,
    Ru,
    Uk,
    #[serde(alias = "zh")]
    ZhHans,
    // Keep new variants at the end to preserve existing binary discriminants.
    It,
}

impl Language {
    #[must_use]
    pub fn all_available() -> [&'static str; 31] {
        [
            "cs", "cs-CZ", "en", "en-US", "de", "de-DE", "es", "es-ES", "fr", "fr-FR", "it",
            "it-IT", "ja", "ja-JP", "ko", "ko-KR", "nb", "nb-NO", "no-NO", "nl", "nl-NL", "pl",
            "pl-PL", "pt", "pt-PT", "ru", "ru-RU", "uk", "uk-UA", "zh", "zh-Hans",
        ]
    }

    #[must_use]
    pub fn as_iter() -> LanguageIter {
        Self::iter()
    }

    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        // must return results that work with serde::Deserialize from lowercase
        match self {
            Language::Cs => "cs",
            Language::De => "de",
            Language::En => "en",
            Language::Es => "es",
            Language::Fr => "fr",
            Language::It => "it",
            Language::Ja => "ja",
            Language::Ko => "ko",
            Language::Nb => "nb",
            Language::Nl => "nl",
            Language::Pl => "pl",
            Language::Pt => "pt",
            Language::Ru => "ru",
            Language::Uk => "uk",
            Language::ZhHans => "zhhans",
        }
    }

    /// The BCP 47 tag for `<html lang>`, which browsers, screen readers and
    /// spell checkers read. It names the region or script where the bare code
    /// would mean another variant: a bare `pt` is Brazilian Portuguese to
    /// browsers and CLDR, and `zhhans` is not a valid tag. The frontend only
    /// reads the first two characters back, so this changes nothing else.
    #[must_use]
    pub const fn html_lang(&self) -> &'static str {
        match self {
            Language::Cs => "cs-CZ",
            Language::De => "de-DE",
            Language::En => "en-US",
            Language::Es => "es-ES",
            Language::Fr => "fr-FR",
            Language::It => "it-IT",
            Language::Ja => "ja-JP",
            Language::Ko => "ko-KR",
            Language::Nb => "nb-NO",
            Language::Nl => "nl-NL",
            Language::Pl => "pl-PL",
            Language::Pt => "pt-PT",
            Language::Ru => "ru-RU",
            Language::Uk => "uk-UA",
            Language::ZhHans => "zh-Hans",
        }
    }

    /// The bare BCP 47 language tag, without a region, e.g. for the `lang` query of a remote
    /// consent source.
    #[must_use]
    pub fn as_bcp47(&self) -> &'static str {
        match self {
            Language::ZhHans => "zh-Hans",
            lang => lang.as_str(),
        }
    }
}

impl Display for Language {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl From<&HeaderValue> for Language {
    fn from(value: &HeaderValue) -> Self {
        Language::from(value.to_str().unwrap_or_default())
    }
}

impl From<String> for Language {
    fn from(value: String) -> Self {
        Self::from(value.as_str())
    }
}

impl From<&str> for Language {
    fn from(value: &str) -> Self {
        Self::from_str(value).unwrap_or_default()
    }
}

impl FromStr for Language {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let slf = match s {
            "cs" | "cs-CZ" => Self::Cs,
            "en" | "en-US" => Self::En,
            "de" | "de-DE" => Self::De,
            "es" | "es-ES" => Self::Es,
            "fr" | "fr-FR" => Self::Fr,
            "it" | "it-IT" => Self::It,
            "ja" | "ja-JP" => Self::Ja,
            "ko" | "ko-KR" => Self::Ko,
            "nb" | "nb-NO" | "no-NO" => Self::Nb,
            "nl" | "nl-NL" => Self::Nl,
            "pl" | "pl-PL" => Self::Pl,
            "pt" | "pt-PT" => Self::Pt,
            "ru" | "ru-RU" => Self::Ru,
            "uk" | "uk-UA" => Self::Uk,
            "zh" | "zhhans" | "zh-hans" | "zh-Hans" => Self::ZhHans,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::NotFound,
                    format!("Cannot parse Language from given input: {s}"),
                ));
            }
        };
        Ok(slf)
    }
}

impl TryFrom<&HttpRequest> for Language {
    type Error = ErrorResponse;

    fn try_from(value: &HttpRequest) -> Result<Self, Self::Error> {
        // Do not use ApiCookie::from_req here since this cookie is non-sensitive and
        // set via the UI and JS
        if let Some(cookie) = value.cookie(COOKIE_LOCALE) {
            debug!(?cookie);
            return Ok(Language::from(cookie.value()));
        }

        if let Some(accept_lang) = value.headers().get(ACCEPT_LANGUAGE) {
            let accept_as_str = accept_lang.to_str().unwrap_or_default();
            let common_languages =
                accept_language::intersection(accept_as_str, &Language::all_available());
            debug!(?common_languages);
            if !common_languages.is_empty() {
                return Ok(Language::from(common_languages.first().unwrap().as_str()));
            }
        }

        Err(ErrorResponse::new(
            ErrorResponseType::NotFound,
            "Could not find and extract  a locale cookie or the accept-language header",
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::Language;
    use crate::utils::{deserialize, serialize};
    use actix_web::test::TestRequest;

    #[test]
    fn italian_is_negotiated_and_round_trips_as_it() {
        let req = TestRequest::default()
            .insert_header(("Accept-Language", "it-IT,it;q=0.9,en;q=0.5"))
            .to_http_request();
        let lang = Language::try_from(&req).unwrap();
        assert_eq!(lang, Language::It);
        assert_eq!(lang.html_lang(), "it-IT");
        assert_eq!(lang.as_str(), "it");
        let parsed: Language = serde_json::from_str("\"it\"").unwrap();
        assert_eq!(parsed, lang);
    }

    #[test]
    fn existing_binary_locale_values_keep_their_discriminants() {
        let old_japanese = 5_u32.to_le_bytes();
        let old_chinese = 13_u32.to_le_bytes();
        assert_eq!(
            deserialize::<Language>(&old_japanese).unwrap(),
            Language::Ja
        );
        assert_eq!(
            deserialize::<Language>(&old_chinese).unwrap(),
            Language::ZhHans
        );
        assert_eq!(serialize(&Language::It).unwrap(), 14_u32.to_le_bytes());
    }
}
