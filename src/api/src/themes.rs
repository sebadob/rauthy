use crate::{AcceptEncoding, ReqPrincipal};
use actix_web::body::BoxBody;
use actix_web::http::StatusCode;
use actix_web::http::header::{CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, HeaderValue, VARY};
use actix_web::web::Json;
use actix_web::{HttpRequest, HttpResponse, delete, get, post, put, web};
use rauthy_api_types::themes::ThemeRequestResponse;
use rauthy_common::constants::VARY_ENCODING;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::theme::ThemeCssFull;
use rauthy_error::Error;

/// Get the theme for the given `client_id`.
///
/// Returns the Rauthy default, if no custom theme exists.
#[utoipa::path(
    get,
    path = "/theme/{client_id}/{timestamp}",
    tag = "clients",
    responses(
        (status = 200, description = "Ok", body = String),
    ),
)]
#[get("/theme/{client_id}/{timestamp}")]
pub async fn get_theme(
    path: web::Path<(String, i64)>,
    req: HttpRequest,
) -> Result<HttpResponse, Error> {
    #[cfg(debug_assertions)]
    let client_id = {
        let (mut id, _) = path.into_inner();
        if &id == "{{client_id}}" {
            id = "rauthy".to_string();
        }
        id
    };
    #[cfg(not(debug_assertions))]
    let (client_id, _) = path.into_inner();

    tracing::debug!("Building theme for client {}", client_id);

    let enc = AcceptEncoding::from(req.headers());
    let body = match enc {
        AcceptEncoding::Br => BoxBody::new(ThemeCssFull::br(&client_id).await?),
        AcceptEncoding::Gzip => BoxBody::new(ThemeCssFull::gzip(&client_id).await?),
        AcceptEncoding::None => BoxBody::new(ThemeCssFull::plain(client_id).await?),
    };

    let mut builder = HttpResponse::build(StatusCode::OK);
    builder
        .insert_header((CONTENT_TYPE, HeaderValue::from_static("text/css")))
        .insert_header((VARY, VARY_ENCODING))
        .insert_header((
            CACHE_CONTROL,
            HeaderValue::from_static("max-age=31104000, public"),
        ));
    // .insert_header((ETAG, etag))
    if let Some(encoding) = enc.value() {
        builder.insert_header((CONTENT_ENCODING, encoding));
    }
    Ok(builder.body(body))
}

/// Get the theme as a JSON object for the Admin UI for the given `client_id`.
///
/// Returns the Rauthy default, if no custom theme exists.
#[utoipa::path(
    post,
    path = "/theme/{client_id}",
    tag = "clients",
    responses(
        (status = 200, description = "Ok", body = ThemeRequestResponse),
        (status = 401, description = "Unauthorized", body = Error),
    ),
)]
#[post("/theme/{client_id}")]
pub async fn post_theme(
    principal: ReqPrincipal,
    path: web::Path<String>,
) -> Result<HttpResponse, Error> {
    principal.validate_api_key_or_admin_session(AccessGroup::Clients, AccessRights::Read)?;

    let theme = ThemeCssFull::find_with_default(path.into_inner()).await?;
    Ok(HttpResponse::Ok().json(ThemeRequestResponse::from(theme)))
}

/// Update the theme for a client
#[utoipa::path(
    get,
    path = "/theme/{client_id}",
    tag = "clients",
    request_body = ThemeRequestResponse,
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = Error),
        (status = 401, description = "Unauthorized", body = Error),
    ),
)]
#[put("/theme/{client_id}")]
pub async fn put_theme(
    principal: ReqPrincipal,
    path: web::Path<String>,
    Json(payload): Json<ThemeRequestResponse>,
) -> Result<HttpResponse, Error> {
    principal.validate_api_key_or_admin_session(AccessGroup::Clients, AccessRights::Update)?;
    payload.validate()?;

    let client_id = path.into_inner();
    if client_id != payload.client_id {
        return Err(Error::bad_request("mismatch in client_id"));
    }

    // make sure the client exists
    Client::find(client_id).await?;
    ThemeCssFull::upsert(
        payload.client_id,
        payload.light.into(),
        payload.dark.into(),
        payload.border_radius,
    )
    .await?;

    Ok(HttpResponse::Ok()
        .insert_header(("Clear-Site-Data", "cache"))
        .finish())
}

/// Delete the theme for a client
#[utoipa::path(
    get,
    path = "/theme/{client_id}",
    tag = "clients",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = Error),
    ),
)]
#[delete("/theme/{client_id}")]
pub async fn delete_theme(
    principal: ReqPrincipal,
    path: web::Path<String>,
) -> Result<HttpResponse, Error> {
    principal.validate_api_key_or_admin_session(AccessGroup::Clients, AccessRights::Delete)?;

    ThemeCssFull::delete(path.into_inner()).await?;
    Ok(HttpResponse::Ok()
        .insert_header(("Clear-Site-Data", "cache"))
        .finish())
}
