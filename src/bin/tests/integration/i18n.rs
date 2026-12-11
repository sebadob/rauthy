use crate::common::get_backend_url;
use crate::{expect_status, expect_status_json};
use rauthy_common::language::Language;
use reqwest::header::{ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, VARY};
use serde_json::Value;
use std::error::Error;

/// Every language must get its own common bundle. A request accepting no encoding gets the plain
/// JSON, and the bundle declares a language code parsing back to the requested language.
#[tokio::test]
async fn test_i18n_common_serves_every_language() -> Result<(), Box<dyn Error>> {
    use std::str::FromStr;

    let http = reqwest::Client::builder()
        .brotli(false)
        .build()
        .expect("a client without automatic decompression");

    for lang in Language::as_iter() {
        let url = format!("{}/i18n/common/{lang}", get_backend_url());
        let res = http.get(&url).send().await?;
        let headers = res.headers();
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .expect("a `Content-Encoding`")
                .to_str()?,
            "none",
            "GET {url} serves the plain body when no encoding is accepted"
        );
        let value = expect_status_json!(res, 200, Value, &format!("GET {url}"));
        let declared = value["lang"]
            .as_str()
            .expect("the bundle declares its language");
        assert_eq!(
            Language::from_str(declared).ok(),
            Some(lang),
            "the bundle for {lang} must declare a code parsing back to it"
        );
    }

    Ok(())
}

/// The endpoints negotiate the pre-compressed body from `Accept-Encoding` and mark responses
/// cacheable long-term, keyed on the request encoding instead of the response one.
#[tokio::test]
async fn test_i18n_negotiates_content_encoding() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::builder()
        .brotli(false)
        .build()
        .expect("a client without automatic decompression");

    for (kind, encoding) in [
        ("common", "br"),
        ("common", "gzip"),
        ("admin", "br"),
        ("admin", "gzip"),
    ] {
        let url = format!("{}/i18n/{kind}/en", get_backend_url());
        let res = http
            .get(&url)
            .header(ACCEPT_ENCODING, encoding)
            .send()
            .await?;
        let headers = res.headers();
        assert_eq!(
            headers
                .get(CONTENT_ENCODING)
                .expect("a `Content-Encoding`")
                .to_str()?,
            encoding,
            "GET {url} with `{encoding}` serves the matching pre-compressed body"
        );
        assert_eq!(
            headers.get(VARY).expect("a `Vary`").to_str()?,
            "Accept-Encoding",
            "the cache has to key on the request header that selected this body"
        );
        assert_eq!(
            headers
                .get(CACHE_CONTROL)
                .expect("a `Cache-Control`")
                .to_str()?,
            "max-age=15552000, public",
            "translations change through a new content hash in the URL, so they cache long-term"
        );
        let res = expect_status!(res, 200, &format!("GET {url}"));
        assert!(
            !res.bytes().await?.is_empty(),
            "the compressed body for {url} must not be empty"
        );
    }

    Ok(())
}

/// Polish has no admin translation, so the endpoint serves the English bundle for it - while every
/// other language keeps its own.
#[tokio::test]
async fn test_i18n_admin_falls_back_to_english_for_polish() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let pl_url = format!("{}/i18n/admin/pl", get_backend_url());
    let en_url = format!("{}/i18n/admin/en", get_backend_url());
    let de_url = format!("{}/i18n/admin/de", get_backend_url());

    let res_pl = http.get(&pl_url).send().await?;
    let pl_text = expect_status!(res_pl, 200, &format!("GET {pl_url}"))
        .text()
        .await?;
    let res_en = http.get(&en_url).send().await?;
    let en_text = expect_status!(res_en, 200, &format!("GET {en_url}"))
        .text()
        .await?;
    assert_eq!(
        pl_text, en_text,
        "the polish admin bundle must fall back to the english one"
    );

    let res_de = http.get(&de_url).send().await?;
    let de_text = expect_status!(res_de, 200, &format!("GET {de_url}"))
        .text()
        .await?;
    assert_ne!(
        de_text, en_text,
        "the german admin bundle must differ from the english one, or the fallback hides a mapping bug"
    );

    Ok(())
}

/// Anything that is not a known language code answers with 404, including the Rust variant names
/// that config values must never use.
#[tokio::test]
async fn test_i18n_rejects_unknown_language() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();

    for kind in ["common", "admin"] {
        for lang in ["xx", "Cs", "ZhHans"] {
            let url = format!("{}/i18n/{kind}/{lang}", get_backend_url());
            let res = http.get(&url).send().await?;
            expect_status!(res, 404, &format!("GET {url}"));
        }
    }

    Ok(())
}
