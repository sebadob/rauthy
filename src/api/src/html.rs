use crate::{Assets, ReqPrincipal};
use actix_web::http::header::{self, CACHE_CONTROL, CONTENT_ENCODING, HeaderValue, LOCATION, VARY};
use actix_web::{HttpRequest, HttpResponse, get, web};
use rauthy_common::constants::VARY_ENCODING;
use rauthy_common::utils::real_ip_from_req;
use rauthy_data::entity::ip_blacklist::IpBlacklist;
use rauthy_data::entity::theme::ThemeCssFull;
use rauthy_data::html::HtmlCached;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use std::borrow::Cow;
use std::time::Duration;

#[get("/{_:.*}")]
pub async fn get_static_assets(
    req: HttpRequest,
    path: web::Path<String>,
    accept_encoding: web::Header<header::AcceptEncoding>,
) -> HttpResponse {
    let path = path.into_inner();
    let accept_encoding = accept_encoding.into_inner();

    let mime = mime_guess::from_path(&path);
    let (p, encoding): (Cow<str>, Option<&'static str>) =
        if path.ends_with(".png") || path.ends_with(".webp") || path.ends_with(".jpg") {
            // Images are never pre-compressed and no accepted coding means identity.
            (Cow::Borrowed(path.as_str()), None)
        } else if accept_encoding.contains(&"br".parse().unwrap()) {
            (Cow::Owned(format!("{path}.br")), Some("br"))
        } else if accept_encoding.contains(&"gzip".parse().unwrap()) {
            (Cow::Owned(format!("{path}.gz")), Some("gzip"))
        } else {
            (Cow::Borrowed(path.as_str()), None)
        };

    if let Some(content) = Assets::get(p.as_ref()) {
        let mut builder = HttpResponse::Ok();
        builder
            .insert_header((
                CACHE_CONTROL,
                HeaderValue::from_static("max-age=15552000, public"),
            ))
            .insert_header((VARY, VARY_ENCODING))
            .content_type(mime.first_or_octet_stream().as_ref());
        if let Some(encoding) = encoding {
            builder.insert_header((CONTENT_ENCODING, encoding));
        }
        builder.body(content.data.into_owned())
    } else {
        if path.starts_with("admin/") && path.ends_with('/') {
            let new_path = format!("/auth/v1/{}", &path[..path.len() - 1]);
            let Ok(loc) = header::HeaderValue::from_str(&new_path) else {
                // This can only happen if an attacker sends an invalid character, like a
                // control char, inside the path. This does not happen by accident, so we
                // blacklist for a short period of time.
                if let Ok(ip) = real_ip_from_req(&req) {
                    let _ = IpBlacklist::put(ip.to_string(), Duration::from_mins(10)).await;
                }
                return HttpResponse::BadRequest().finish();
            };
            return HttpResponse::MovedPermanently()
                .insert_header((header::LOCATION, loc))
                .finish();
        }

        // Since this may resolve to a sub url path of any length, we cannot now, which
        // error template we need to serve -> just return not found
        HttpResponse::NotFound().finish()
    }
}

#[get("/")]
pub async fn get_index(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    if RauthyConfig::get().vars.access.redirect_root_to_account {
        Ok(HttpResponse::Found()
            .insert_header((LOCATION, HeaderValue::from_static("/auth/v1/account")))
            .finish())
    } else {
        HtmlCached::Index
            .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
            .await
    }
}

#[get("/dashboard")]
pub async fn get_dashboard_html(
    req: HttpRequest,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let vars = &RauthyConfig::get().vars.clients_dashboard;
    if vars.disable {
        return Ok(HttpResponse::NotFound().finish());
    }
    if vars.session_guard {
        principal.validate_session_auth()?;
    }

    HtmlCached::Dashboard
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/account")]
pub async fn get_account_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::Account
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin")]
pub async fn get_admin_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::Admin
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/api_keys")]
pub async fn get_admin_api_keys_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminApiKeys
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/attributes")]
pub async fn get_admin_attr_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminAttributes
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/blacklist")]
pub async fn get_admin_blacklist_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminBlacklist
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/clients")]
pub async fn get_admin_clients_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminClients
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/argon2")]
pub async fn get_admin_config_argon2_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigArgon2
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/backups")]
pub async fn get_admin_config_backups_html(
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigBackups
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/encryption")]
pub async fn get_admin_config_encryption_html(
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigEncryption
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/jwks")]
pub async fn get_admin_config_jwks_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigJwks
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/policy")]
pub async fn get_admin_config_policy_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigPolicy
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/config/tos")]
pub async fn get_admin_config_tos_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::ConfigToS
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/docs")]
pub async fn get_admin_docs_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::Docs
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/events")]
pub async fn get_admin_events_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminEvents
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/groups")]
pub async fn get_admin_groups_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminGroups
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/kv")]
pub async fn get_admin_kv_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminKV
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/providers")]
pub async fn get_admin_providers_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminProviders
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/roles")]
pub async fn get_admin_roles_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminRoles
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/scopes")]
pub async fn get_admin_scopes_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminScopes
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/pam")]
pub async fn get_admin_pam_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminPAM
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/sessions")]
pub async fn get_admin_sessions_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminSessions
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/admin/users")]
pub async fn get_admin_users_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::AdminUsers
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/device")]
pub async fn get_device_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::Device
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/fedcm")]
pub async fn get_fed_cm_html(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::FedCM
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

#[get("/users/password_reset")]
pub async fn get_user_password_reset_fixed(
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    HtmlCached::PasswordReset
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}
