use actix_web::{HttpMessage, HttpRequest, HttpResponse};
use rauthy_common::constants::{CACHE_TTL_METRICS, IDX_TLS_CERT_EXPIRY, RAUTHY_VERSION};
use rauthy_data::database::{Cache, DB};
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::devices::DeviceEntity;
use rauthy_data::entity::failed_backchannel_logout::FailedBackchannelLogout;
use rauthy_data::entity::failed_scim_tasks::FailedScimTask;
use rauthy_data::entity::groups::Group;
use rauthy_data::entity::ip_blacklist::IpBlacklist;
use rauthy_data::entity::is_db_alive;
use rauthy_data::entity::issued_tokens::IssuedToken;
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
use rauthy_service::oidc::helpers::get_bearer_token_from_header;
use std::fs;
use std::io::Cursor;
use x509_parser::pem::Pem;

pub async fn get_metrics(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    if !is_authorized(&req) {
        return Ok(HttpResponse::Unauthorized().finish());
    }

    let gauges = collect_gauges().await;
    let info = BuildInfo {
        version: RAUTHY_VERSION.to_string(),
        instance_label: RauthyConfig::get().vars.server.instance_label.clone(),
    };
    let body = render(&gauges, &info);

    Ok(HttpResponse::Ok()
        .content_type("text/plain; version=0.0.4; charset=utf-8")
        .body(body))
}

/// Bearer token from `server.metrics_token` first, so a scrape needs no DB round-trip, then an
/// admin session or API key with `Events` read rights. Returns `false` when neither matches.
#[inline]
fn is_authorized(req: &HttpRequest) -> bool {
    if is_bearer_authorized(req) {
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
fn is_bearer_authorized(req: &HttpRequest) -> bool {
    let Some(token) = &RauthyConfig::get().vars.server.metrics_token else {
        return false;
    };
    let Ok(bearer) = get_bearer_token_from_header(req.headers()) else {
        return false;
    };
    constant_time_eq::constant_time_eq(token.as_bytes(), bearer.as_bytes())
}

/// Collects every gauge, omitting any whose data source is currently unavailable so a single
/// failing query cannot break the whole scrape.
async fn collect_gauges() -> Gauges {
    Gauges {
        users: User::count().await.ok(),
        clients: Client::count().await.ok(),
        groups: Group::count().await.ok(),
        roles: Role::count().await.ok(),
        scopes: Scope::count().await.ok(),
        devices: DeviceEntity::count().await.ok(),
        pam_hosts: PamHost::count().await.ok(),
        pam_groups: PamGroup::count().await.ok(),
        pam_users: PamUser::count().await.ok(),
        failed_scim_tasks: FailedScimTask::count().await.ok(),
        failed_backchannel_logouts: FailedBackchannelLogout::count().await.ok(),
        blacklisted_ips: IpBlacklist::count().await.ok(),
        active_sessions: Session::find_active_count().await.ok(),
        issued_tokens: IssuedToken::find_active_count().await.ok(),
        magic_links_expired_unused: MagicLink::find_expired_unused_count().await.ok(),
        magic_links_used: MagicLink::find_used_count().await.ok(),
        tls_cert_expiry_timestamp_seconds: tls_cert_expiry().await,
        db_healthy: is_db_alive().await.then_some(1),
        cache_healthy: DB::hql().is_healthy_cache().await.is_ok().then_some(1),
    }
}

/// Reads the main server certificate registered in [`TLS_CERT_PATH`] and returns the expiry of the
/// first chain element as a unix timestamp. `None` when TLS is off or the cert is unreadable.
#[inline]
async fn tls_cert_expiry() -> Option<i64> {
    if let Ok(Some(expiry)) = DB::hql().get(Cache::App, IDX_TLS_CERT_EXPIRY).await {
        return Some(expiry);
    }

    let expiry = {
        let path = TLS_CERT_PATH.get()?;
        let buf = fs::read(path).ok()?;
        let mut cursor = Cursor::new(buf);
        let (pem, _) = Pem::read(&mut cursor).ok()?;
        let cert = pem.parse_x509().ok()?;
        cert.validity().not_after.timestamp()
    };

    let _ = DB::hql()
        .put(Cache::App, IDX_TLS_CERT_EXPIRY, &expiry, CACHE_TTL_METRICS)
        .await;

    Some(expiry)
}
