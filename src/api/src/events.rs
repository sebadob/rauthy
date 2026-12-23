use crate::ReqPrincipal;
use actix_web::web::{Json, Query};
use actix_web::{HttpRequest, HttpResponse, Responder, get, post};
use chrono::Utc;
use rauthy_api_types::events::{EventResponse, EventsListenParams, EventsRequest};
use rauthy_common::utils::{get_rand, real_ip_from_req};
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::events::event::Event;
use rauthy_data::events::listener::EventRouterMsg;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::time::Duration;
use tokio::sync::mpsc;
use validator::Validate;

/// Get events
#[utoipa::path(
    post,
    path = "/events",
    tag = "events",
    request_body = EventsRequest,
    responses(
        (status = 200, description = "Ok", body = [EventResponse]),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/events")]
pub async fn post_events(
    principal: ReqPrincipal,
    Json(payload): Json<EventsRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    // group admins get a read-only view of events for user debugging
    principal.validate_api_key_or_group_admin(AccessGroup::Events, AccessRights::Read)?;
    payload.validate()?;

    let events = Event::find_all(
        payload.from,
        payload.until.unwrap_or_else(|| Utc::now().timestamp()),
        payload.level.into(),
        payload.typ.map(Into::into),
    )
    .await?
    .into_iter()
    .map(EventResponse::from)
    .collect::<Vec<_>>();

    Ok(HttpResponse::Ok().json(events))
}

/// Listen to the Events SSE stream
#[utoipa::path(
    get,
    path = "/events/stream",
    tag = "events",
    params(EventsListenParams),
    responses(
        (status = 200, description = "Ok", body = [EventResponse]),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/events/stream")]
pub async fn sse_events(
    principal: ReqPrincipal,
    params: Query<EventsListenParams>,
    req: HttpRequest,
) -> Result<impl Responder, ErrorResponse> {
    // group admins get a read-only event stream for user debugging
    principal.validate_api_key_or_group_admin(AccessGroup::Events, AccessRights::Read)?;
    params.validate()?;

    let ip = real_ip_from_req(&req)?.to_string();
    // each SSE connection gets a random id as its routing key, since multiple connections can
    // share the same remote IP (e.g. multiple browser tabs) and must not replace each other
    let client_id = get_rand(16);
    // who is listening: the session user or the API key name, for router logging
    let user_id = principal.session.as_ref().and_then(|s| s.user_id.clone());
    let api_key_name = principal.api_key.as_ref().map(|k| k.name.clone());
    let params = params.into_inner();
    let (tx, rx) = mpsc::channel(10);

    let level = params.level.map_or_default(Into::into);
    if let Err(err) = RauthyConfig::get()
        .tx_events_router
        .send_async(EventRouterMsg::ClientReg {
            client_id,
            ip,
            user_id,
            api_key_name,
            tx,
            latest: params.latest,
            level,
        })
        .await
    {
        Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Cannot register SSE client: {err:?}"),
        ))
    } else {
        Ok(actix_sse::Sse::from_infallible_receiver(rx)
            .with_keep_alive(RauthyConfig::get().vars.server.see_keep_alive)
            .with_retry_duration(Duration::from_secs(10)))
    }
}

/// Create a TEST Event
#[utoipa::path(
    post,
    path = "/events/test",
    tag = "events",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/events/test")]
pub async fn post_event_test(
    principal: ReqPrincipal,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Create)?;

    Event::test(real_ip_from_req(&req)?).send().await?;

    #[cfg(debug_assertions)]
    if RauthyConfig::get().vars.dev.dev_mode {
        use rauthy_data::entity::failed_scim_tasks::ScimAction;
        use rauthy_data::events::event::EventType;
        use std::net::IpAddr;

        // in debug + dev mode, we want to generate one event of each type
        // as a helper for UI development
        let ip = "0.0.0.0".parse::<IpAddr>().unwrap();

        Event::backchannel_logout_failed("dummy_client", "dummy_user", 3)
            .send()
            .await?;
        Event::invalid_login(1, ip.to_string()).send().await?;
        Event::brute_force(ip.to_string()).send().await?;
        Event::force_logout("dummy@example.com".to_string())
            .send()
            .await?;
        Event::ip_blacklisted(Utc::now(), ip.to_string())
            .send()
            .await?;
        Event::ip_blacklist_removed(ip.to_string()).send().await?;
        Event::cred_stuff(ip.to_string()).send().await?;
        Event::new_user("test@dummy".to_string(), ip.to_string())
            .send()
            .await?;
        Event::new_rauthy_admin("test-admin@dummy".to_string(), ip.to_string())
            .send()
            .await?;
        Event::new_rauthy_version("https://github.com/sebadob/rauthy/releases".to_string())
            .send()
            .await?;
        Event::jwks_rotated().send().await?;
        Event::user_login_revoke(
            "alfred@batcave.io",
            "123.123.123.123".parse().unwrap(),
            Some("Gotham City"),
        )
        .send()
        .await?;
        Event::rauthy_started().send().await?;
        Event::rauthy_healthy().send().await?;
        Event::rauthy_unhealthy_cache().send().await?;
        Event::rauthy_unhealthy_db().send().await?;
        Event::scim_task_failed("dummy_client", &ScimAction::GroupsSync, 3)
            .send()
            .await?;
        Event::secrets_migrated(ip).send().await?;
        Event::suspicious_request(
            "/.git/config",
            "123.123.123.123".parse().unwrap(),
            Some("Gotham City"),
        )
        .send()
        .await?;
        Event::test(ip).send().await?;

        for (typ, text) in [
            (EventType::GroupCreated, "group"),
            (EventType::GroupUpdated, "group -> team"),
            (EventType::GroupDeleted, "team"),
            (EventType::RoleCreated, "reader"),
            (EventType::RoleUpdated, "reader -> editor"),
            (EventType::RoleDeleted, "editor"),
            (
                EventType::UserGroupsChanged,
                "dummy@example.com: none -> group",
            ),
            (
                EventType::UserRolesChanged,
                "dummy@example.com: none -> reader",
            ),
            (EventType::UserDeleted, "dummy@example.com"),
        ] {
            Event::emit(typ, text.to_string()).await;
        }

        let old_email = "old@mail";
        let new_mail = "new@mail";
        let text = format!("{old_email} -> {new_mail}");
        let text_admin = format!("Change by admin: {old_email} -> {new_mail}");
        Event::user_email_change(text, Some(ip)).send().await?;
        Event::user_email_change(text_admin, Some(ip))
            .send()
            .await?;

        let text = format!("Reset via Password Reset Form: {}", "dummy@mail");
        let text_admin = format!("Reset done by admin for user {}", "dummy@mail");
        Event::user_password_reset(text, Some(ip.to_string()))
            .send()
            .await?;
        Event::user_password_reset(text_admin, Some(ip.to_string()))
            .send()
            .await?;
    }

    Ok(HttpResponse::Ok().finish())
}
