use actix_web::http::header::{self, CONTENT_ENCODING, VARY};
#[cfg(not(debug_assertions))]
use actix_web::http::header::{CACHE_CONTROL, HeaderValue};
use actix_web::{HttpResponse, get, web};
use rauthy_common::constants::{APPLICATION_JSON, VARY_ENCODING};
use rauthy_common::language::Language;
use rauthy_error::ErrorResponse;
use rauthy_i18n::{I18nAdmin, I18nCommon};
use std::borrow::Cow;
use std::str::FromStr;

/// Six months in seconds for the `max-age` cache directive. Translations only change through a
/// new content hash in the `h` query, which turns every update into a new URL, so a cached
/// response stays valid until it gets replaced by a newer one.
#[cfg(not(debug_assertions))]
const MAX_AGE_SIX_MONTHS: HeaderValue = HeaderValue::from_static("max-age=15552000, public");

/// GET the pre-computed common UI translations for a single language.
#[utoipa::path(
    get,
    path = "/i18n/common/{lang}",
    tag = "i18n",
    responses(
        (status = 200, description = "Ok", content_type = "application/json", body = String),
        (status = 404, description = "NotFound"),
    ),
)]
#[get("/i18n/common/{lang}")]
pub async fn get_i18n_common(
    lang: web::Path<String>,
    accept_encoding: web::Header<header::AcceptEncoding>,
) -> Result<HttpResponse, ErrorResponse> {
    let lang = Language::from_str(&lang.into_inner())?;
    let accept_encoding = accept_encoding.into_inner();

    let (body, encoding): (Cow<'_, [u8]>, Option<&'static str>) =
        if accept_encoding.contains(&"br".parse().unwrap()) {
            (Cow::Borrowed(I18nCommon::get_br(lang)), Some("br"))
        } else if accept_encoding.contains(&"gzip".parse().unwrap()) {
            (Cow::Borrowed(I18nCommon::get_gz(lang)), Some("gzip"))
        } else {
            // No coding applied, so the header is omitted. Absence means identity per RFC 9110.
            (Cow::Owned(I18nCommon::get_plain(lang).into_bytes()), None)
        };

    let mut response = HttpResponse::Ok();
    #[cfg(not(debug_assertions))]
    response.insert_header((CACHE_CONTROL, MAX_AGE_SIX_MONTHS));
    response
        .insert_header((VARY, VARY_ENCODING))
        .content_type(APPLICATION_JSON);
    if let Some(encoding) = encoding {
        response.insert_header((CONTENT_ENCODING, encoding));
    }
    Ok(response.body(body))
}

/// GET the pre-computed admin UI translations for a single language.
#[utoipa::path(
    get,
    path = "/i18n/admin/{lang}",
    tag = "i18n",
    responses(
        (status = 200, description = "Ok", content_type = "application/json", body = String),
        (status = 404, description = "NotFound"),
    ),
)]
#[get("/i18n/admin/{lang}")]
pub async fn get_i18n_admin(
    lang: web::Path<String>,
    accept_encoding: web::Header<header::AcceptEncoding>,
) -> Result<HttpResponse, ErrorResponse> {
    let lang = Language::from_str(&lang.into_inner())?;
    // Polish has no admin translation and falls back to English.
    let lang = if lang == Language::Pl {
        Language::En
    } else {
        lang
    };
    let accept_encoding = accept_encoding.into_inner();

    let (body, encoding): (Cow<'_, [u8]>, Option<&'static str>) =
        if accept_encoding.contains(&"br".parse().unwrap()) {
            (Cow::Borrowed(I18nAdmin::get_br(lang)), Some("br"))
        } else if accept_encoding.contains(&"gzip".parse().unwrap()) {
            (Cow::Borrowed(I18nAdmin::get_gz(lang)), Some("gzip"))
        } else {
            // No coding applied, so the header is omitted. Absence means identity per RFC 9110.
            (Cow::Owned(I18nAdmin::get_plain(lang).into_bytes()), None)
        };

    let mut response = HttpResponse::Ok();
    #[cfg(not(debug_assertions))]
    response.insert_header((CACHE_CONTROL, MAX_AGE_SIX_MONTHS));
    response
        .insert_header((VARY, VARY_ENCODING))
        .content_type(APPLICATION_JSON);
    if let Some(encoding) = encoding {
        response.insert_header((CONTENT_ENCODING, encoding));
    }
    Ok(response.body(body))
}
