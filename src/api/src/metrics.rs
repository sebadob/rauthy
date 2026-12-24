use actix_web::http::header::{HeaderValue, WWW_AUTHENTICATE};
use actix_web::{HttpMessage, HttpRequest, HttpResponse};
use rauthy_common::constants::{
    CACHE_TTL_METRICS, IDX_METRICS_RESPONSE, RAUTHY_VERSION, TOKEN_BEARER,
};
use rauthy_data::database::{Cache, DB};
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::devices::DeviceEntity;
use rauthy_data::entity::failed_backchannel_logout::FailedBackchannelLogout;
use rauthy_data::entity::failed_scim_tasks::FailedScimTask;
use rauthy_data::entity::groups::Group;
use rauthy_data::entity::ip_blacklist::IpBlacklist;
use rauthy_data::entity::is_db_alive;
use rauthy_data::entity::magic_links::MagicLink;
use rauthy_data::entity::pam::groups::PamGroup;
use rauthy_data::entity::pam::hosts::PamHost;
use rauthy_data::entity::pam::users::PamUser;
use rauthy_data::entity::principal::Principal;
use rauthy_data::entity::roles::Role;
use rauthy_data::entity::scopes::Scope;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::users::User;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use rauthy_metrics::{BuildInfo, Gauges, TLS_CERT_PATH, render};
use std::fs;
use std::io::Cursor;
use tracing::error;
use x509_parser::pem::Pem;

const BASIC_CHALLENGE: &str = "Basic realm=\"rauthy metrics\"";
const BEARER_CHALLENGE: &str = "Bearer realm=\"rauthy metrics\"";

/// Serves the Prometheus exposition, cached as one rendered response for a few seconds, so a
/// scrape burst costs a single cache read each instead of collecting every gauge again.
pub async fn get_metrics(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    if !is_authorized(&req) {
        return Ok(unauthorized());
    }

    if let Some(body) = DB::hql().get(Cache::App, IDX_METRICS_RESPONSE).await? {
        return Ok(metrics_response(body));
    }

    let gauges = collect_gauges().await?;
    let info = BuildInfo {
        version: RAUTHY_VERSION,
        instance_label: RauthyConfig::get().vars.server.instance_label.as_deref(),
    };
    let body = render(&gauges, &info);

    if let Err(err) = DB::hql()
        .put(Cache::App, IDX_METRICS_RESPONSE, &body, CACHE_TTL_METRICS)
        .await
    {
        error!(?err, "caching the rendered metrics response");
    }

    Ok(metrics_response(body))
}

#[inline]
fn metrics_response(body: String) -> HttpResponse {
    HttpResponse::Ok()
        .content_type(HeaderValue::from_static(
            "text/plain; version=0.0.4; charset=utf-8",
        ))
        .body(body)
}

/// Bearer token from `metrics.bearer_token` or Basic Auth credentials from `metrics.basic_auth`,
/// both checked against the single `Authorization` header so a scrape needs no DB round-trip.
/// Falls through to an admin session or API key with `Events` read rights when nothing matches.
#[inline]
fn is_authorized(req: &HttpRequest) -> bool {
    if is_header_authorized(req) {
        return true;
    }
    let extensions = req.extensions();
    let Some(principal) = extensions.get::<Principal>() else {
        return false;
    };
    principal
        .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)
        .is_ok()
}

#[inline]
fn is_header_authorized(req: &HttpRequest) -> bool {
    let Some(header) = req
        .headers()
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let Some((scheme, creds)) = header.split_once(' ') else {
        return false;
    };
    if scheme.eq_ignore_ascii_case(TOKEN_BEARER) {
        let Some(token) = &RauthyConfig::get().vars.metrics.bearer_token else {
            return false;
        };
        return !creds.is_empty()
            && constant_time_eq::constant_time_eq(token.as_bytes(), creds.as_bytes());
    }
    if scheme.eq_ignore_ascii_case("basic") {
        let Some(expected) = &RauthyConfig::get().vars.metrics.basic_auth else {
            return false;
        };
        return constant_time_eq::constant_time_eq(expected.as_bytes(), creds.as_bytes());
    }
    false
}

/// Builds the 401 with one `WWW-Authenticate` challenge per configured scheme, so browsers show
/// their native login dialog and API clients learn the accepted schemes.
#[inline]
fn unauthorized() -> HttpResponse {
    let metrics = &RauthyConfig::get().vars.metrics;
    let mut res = HttpResponse::Unauthorized().finish();
    if metrics.basic_auth.is_some() {
        res.headers_mut()
            .append(WWW_AUTHENTICATE, HeaderValue::from_static(BASIC_CHALLENGE));
    }
    if metrics.bearer_token.is_some() {
        res.headers_mut()
            .append(WWW_AUTHENTICATE, HeaderValue::from_static(BEARER_CHALLENGE));
    }
    res
}

/// Collects every gauge. Any failing data source fails the whole scrape instead of silently
/// omitting series.
async fn collect_gauges() -> Result<Gauges, ErrorResponse> {
    // The cache check gates the whole scrape, so reaching the gauge below proves the cache healthy.
    DB::hql().is_healthy_cache().await?;

    Ok(Gauges {
        users: User::count().await?,
        clients: Client::count().await?,
        groups: Group::count().await?,
        roles: Role::count().await?,
        scopes: Scope::count().await?,
        devices: DeviceEntity::count().await?,
        pam_hosts: PamHost::count().await?,
        pam_groups: PamGroup::count().await?,
        pam_users: PamUser::count().await?,
        failed_scim_tasks: FailedScimTask::find_count_grouped_by_client().await?,
        failed_backchannel_logouts: FailedBackchannelLogout::find_count_grouped_by_client().await?,
        blacklisted_ips: IpBlacklist::count().await?,
        active_sessions: Session::find_active_count().await?,
        magic_links_expired_unused: MagicLink::find_expired_unused_count().await?,
        magic_links_used: MagicLink::find_used_count().await?,
        tls_cert_expiry_timestamp_seconds: tls_cert_expiry(),
        db_healthy: i64::from(is_db_alive().await),
        cache_healthy: 1,
    })
}

/// Reads the main server certificate registered in [`TLS_CERT_PATH`] and returns the expiry of the
/// first chain element as a unix timestamp. `None` when TLS is off or the cert is unreadable.
fn tls_cert_expiry() -> Option<i64> {
    let path = TLS_CERT_PATH.get()?;
    let buf = fs::read(path).ok()?;
    let mut cursor = Cursor::new(buf);
    let (pem, _) = Pem::read(&mut cursor).ok()?;
    let cert = pem.parse_x509().ok()?;
    Some(cert.validity().not_after.timestamp())
}
