use crate::oidc::well_known_response;
use actix_web::{HttpResponse, get, post};
use rauthy_error::ErrorResponse;

#[cfg(debug_assertions)]
pub mod dev_handler;

#[cfg(debug_assertions)]
pub mod atproto_mock;

#[cfg(debug_assertions)]
pub mod apple_mock;

// dev-only endpoint - in prod, values will be inserted into the HTML directly.
// Returns the inner template value, as it would be rendered during prod, inside the body,
// which is different depending on the id.
#[cfg(debug_assertions)]
#[get("/template/{id}")]
pub async fn get_template(
    id: actix_web::web::Path<String>,
    query: actix_web::web::Query<dev_handler::TemplateQuery>,
    req: actix_web::HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    dev_handler::get_template(id, query, req).await
}

#[cfg(not(debug_assertions))]
#[get("/template/{id}")]
pub async fn get_template() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

// dev-only endpoint - a consent document in the format of a remote `[[consent.sources]]` entry,
// so that a local dev server shows custom consent content without any external source.
#[cfg(debug_assertions)]
#[get("/dev/consent")]
pub async fn get_dev_consent(
    query: actix_web::web::Query<dev_handler::DevConsentQuery>,
) -> Result<HttpResponse, ErrorResponse> {
    dev_handler::get_consent(&query.lang)
}

#[cfg(not(debug_assertions))]
#[get("/dev/consent")]
pub async fn get_dev_consent() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

// This is a dev only endpoint. It is used in very specific scenarios only to work around a
// limitation of the vite proxy. E.h. the `/oidc/logout` endpoint is used with `GET` to return
// HTML, and with POST to actually do the logout. However, the vite proxy (at the time of writing)
// cannot be configured in a fine-grained way to only proxy POST request to the backend and handle
// GET via the dev UI. This endpoint solves this issue to provide a better DX and make everything
// usable during local dev.
//
// DEV_MODE MUST be `true` and the code be compiled with `debug_assertions` to make it work.
#[cfg(debug_assertions)]
#[post("/dev/{typ}")]
pub async fn post_dev_only_endpoints(
    typ: actix_web::web::Path<String>,
    req: actix_web::HttpRequest,
    browser_id: rauthy_data::entity::browser_id::BrowserId,
    payload: actix_web::web::Payload,
) -> Result<HttpResponse, ErrorResponse> {
    Box::pin(dev_handler::post_dev_only_endpoints(
        typ, req, browser_id, payload,
    ))
    .await
}

#[cfg(not(debug_assertions))]
#[post("/dev/{typ}")]
pub async fn post_dev_only_endpoints() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

// The mock ATProto server for the integration tests: documents at their canonical well-known and
// xrpc paths, plus the PAR, authorization, and token endpoints of the mocked server. In release
// builds these routes never exist, and in debug builds they 404 unless dev mode is enabled.
#[cfg(debug_assertions)]
#[get("/.well-known/did.json")]
pub async fn get_did_json() -> Result<HttpResponse, ErrorResponse> {
    atproto_mock::get_did_json()
}

#[cfg(not(debug_assertions))]
#[get("/.well-known/did.json")]
pub async fn get_did_json() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[get("/.well-known/oauth-protected-resource")]
pub async fn get_oauth_protected_resource() -> Result<HttpResponse, ErrorResponse> {
    atproto_mock::get_oauth_protected_resource()
}

#[cfg(not(debug_assertions))]
#[get("/.well-known/oauth-protected-resource")]
pub async fn get_oauth_protected_resource() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

// This route shadows rauthy's own AS metadata document in dev builds, so it serves that
// document whenever dev mode is off. The release stub serves it unconditionally.
#[cfg(debug_assertions)]
#[get("/.well-known/oauth-authorization-server")]
pub async fn get_oauth_authorization_server() -> Result<HttpResponse, ErrorResponse> {
    if rauthy_data::rauthy_config::RauthyConfig::get()
        .vars
        .dev
        .dev_mode
    {
        atproto_mock::get_oauth_authorization_server()
    } else {
        well_known_response().await
    }
}

#[cfg(not(debug_assertions))]
#[get("/.well-known/oauth-authorization-server")]
pub async fn get_oauth_authorization_server() -> Result<HttpResponse, ErrorResponse> {
    well_known_response().await
}

#[cfg(debug_assertions)]
#[get("/xrpc/com.atproto.server.getSession")]
pub async fn get_get_session() -> Result<HttpResponse, ErrorResponse> {
    atproto_mock::get_get_session()
}

#[cfg(not(debug_assertions))]
#[get("/xrpc/com.atproto.server.getSession")]
pub async fn get_get_session() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[get("/dev/atproto/authorize")]
pub async fn get_atproto_authorize(
    query: actix_web::web::Query<atproto_mock::AtprotoAuthorizeQuery>,
) -> Result<HttpResponse, ErrorResponse> {
    atproto_mock::get_atproto_authorize(query)
}

#[cfg(not(debug_assertions))]
#[get("/dev/atproto/authorize")]
pub async fn get_atproto_authorize() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[post("/dev/atproto/{typ}")]
pub async fn post_atproto_mock(
    typ: actix_web::web::Path<String>,
    payload: actix_web::web::Payload,
    req: actix_web::HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    atproto_mock::post_atproto_mock(typ, payload, req.headers()).await
}

#[cfg(not(debug_assertions))]
#[post("/dev/atproto/{typ}")]
pub async fn post_atproto_mock() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

// The dev-only fake Sign in with Apple, see `apple_mock`. It only answers in a debug build with
// dev mode enabled, which is also the only setup that accepts it as the endpoints of a provider.
#[cfg(debug_assertions)]
#[get("/dev/apple/authorize")]
pub async fn get_apple_authorize(
    query: actix_web::web::Query<apple_mock::AppleAuthorizeQuery>,
    req: actix_web::HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    apple_mock::get_apple_authorize(query.into_inner(), req.headers())
}

#[cfg(not(debug_assertions))]
#[get("/dev/apple/authorize")]
pub async fn get_apple_authorize() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[post("/dev/apple/token")]
pub async fn post_apple_token(
    form: actix_web::web::Form<apple_mock::AppleTokenForm>,
) -> Result<HttpResponse, ErrorResponse> {
    apple_mock::post_apple_token(&form)
}

#[cfg(not(debug_assertions))]
#[post("/dev/apple/token")]
pub async fn post_apple_token() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[get("/dev/apple/keys")]
pub async fn get_apple_keys() -> Result<HttpResponse, ErrorResponse> {
    apple_mock::get_apple_keys(apple_mock::MockKeySet::Main)
}

#[cfg(not(debug_assertions))]
#[get("/dev/apple/keys")]
pub async fn get_apple_keys() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}

#[cfg(debug_assertions)]
#[get("/dev/apple/keys_alt")]
pub async fn get_apple_keys_alt() -> Result<HttpResponse, ErrorResponse> {
    apple_mock::get_apple_keys(apple_mock::MockKeySet::Alt)
}

#[cfg(not(debug_assertions))]
#[get("/dev/apple/keys_alt")]
pub async fn get_apple_keys_alt() -> Result<HttpResponse, ErrorResponse> {
    Ok(HttpResponse::NotFound().finish())
}
