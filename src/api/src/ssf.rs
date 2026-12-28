//! SSF event retrieval and poll delivery API handlers.

use crate::{ReqPrincipal, content_len_limit};
use actix_web::http::header::CONTENT_LANGUAGE;
use actix_web::web::{Json, Path};
use actix_web::{HttpRequest, HttpResponse, get, post};
use rauthy_api_types::ssf::{SsfConfiguration, SsfDefaultSubjects};
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::ssf::event::{SsfDeliveryFailure, SsfDeliveryStatus, SsfEvent};
use rauthy_data::entity::ssf::stream::SsfStream;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_service::oidc::helpers::get_bearer_token_from_header;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::time;

const POLL_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_RECHECK_INTERVAL: Duration = Duration::from_millis(100);
const MAX_POLL_ERROR_LENGTH: usize = 2048;
const SSF_SPEC_VERSION: &str = "1_0";
const SSF_DELIVERY_METHODS: [&str; 2] = ["urn:ietf:rfc:8935", "urn:ietf:rfc:8936"];
const SSF_CRITICAL_SUBJECT_MEMBERS: [&str; 4] = ["user", "device", "session", "application"];

#[get("/.well-known/ssf-configuration")]
pub async fn get_ssf_configuration() -> Result<HttpResponse, ErrorResponse> {
    ssf_configuration_response()
}

#[derive(Deserialize)]
struct PollAckRequest {
    jti: String,
}

#[derive(Deserialize)]
struct PollRequest {
    #[serde(rename = "maxEvents")]
    max_events: Option<usize>,
    #[serde(rename = "returnImmediately")]
    return_immediately: Option<bool>,
    ack: Option<Vec<String>>,
    #[serde(rename = "setErrs")]
    set_errs: Option<HashMap<String, PollSetError>>,
}

#[derive(Deserialize)]
struct PollSetError {
    err: String,
    description: String,
}

#[derive(Serialize)]
struct PollResponse {
    sets: HashMap<String, String>,
    #[serde(rename = "moreAvailable")]
    more_available: bool,
}

#[derive(Serialize)]
struct EventResponse {
    #[serde(flatten)]
    event: SsfEvent,
    fully_acked: bool,
}

#[get("/ssf/events/{jti}")]
pub async fn get_event(
    principal: ReqPrincipal,
    jti: Path<String>,
) -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;

    principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)?;

    let jti = jti.into_inner();
    let event = SsfEvent::find_by_jti(&jti)
        .await?
        .ok_or_else(|| event_not_found(&jti))?;
    let fully_acked = SsfEvent::is_fully_acked(&jti).await?;

    Ok(HttpResponse::Ok().json(EventResponse { event, fully_acked }))
}

#[get("/ssf/poll/{client_id}")]
pub async fn get_poll_events(
    req: HttpRequest,
    client_id: Path<String>,
) -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;

    let client_id = client_id.into_inner();
    authenticate_client(&client_id, &req).await?;
    validate_poll_stream(&client_id).await?;

    let tokens = find_poll_tokens(&client_id)
        .await?
        .into_iter()
        .map(|(_, token)| token)
        .collect::<Vec<_>>();
    Ok(HttpResponse::Ok().json(tokens))
}

#[post("/ssf/poll/{client_id}")]
pub async fn post_poll_events(
    req: HttpRequest,
    client_id: Path<String>,
    Json(payload): Json<PollRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;
    content_len_limit(&req, 1)?;

    let client_id = client_id.into_inner();
    authenticate_client(&client_id, &req).await?;
    validate_poll_stream(&client_id).await?;
    process_poll_acknowledgements(&client_id, &req, &payload).await?;

    let (sets, more_available) = find_poll_response(
        &client_id,
        payload.max_events,
        payload.return_immediately.unwrap_or(false),
    )
    .await?;
    Ok(HttpResponse::Ok().json(PollResponse {
        sets,
        more_available,
    }))
}

#[post("/ssf/poll/{client_id}/ack")]
pub async fn post_poll_ack(
    req: HttpRequest,
    client_id: Path<String>,
    Json(payload): Json<PollAckRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;
    content_len_limit(&req, 1)?;

    let client_id = client_id.into_inner();
    authenticate_client(&client_id, &req).await?;
    validate_poll_stream(&client_id).await?;

    let jti = payload.jti;
    let event = find_event_for_client(&client_id, &jti).await?;
    ensure_event_not_dropped(&event)?;
    let event = SsfEvent::ack_poll(&jti).await?;
    let fully_acked = SsfEvent::is_fully_acked(&jti).await?;

    Ok(HttpResponse::Ok().json(EventResponse { event, fully_acked }))
}

async fn find_poll_response(
    client_id: &str,
    max_events: Option<usize>,
    return_immediately: bool,
) -> Result<(HashMap<String, String>, bool), ErrorResponse> {
    let deadline = Instant::now() + POLL_TIMEOUT;
    loop {
        let mut tokens = find_poll_tokens(client_id).await?;
        let more_available = max_events.is_some_and(|max| tokens.len() > max);
        if let Some(max) = max_events {
            tokens.truncate(max);
        }
        if !tokens.is_empty()
            || return_immediately
            || max_events == Some(0)
            || Instant::now() >= deadline
        {
            return Ok((tokens.into_iter().collect(), more_available));
        }
        time::sleep(POLL_RECHECK_INTERVAL).await;
    }
}

async fn find_poll_tokens(client_id: &str) -> Result<Vec<(String, String)>, ErrorResponse> {
    let events = SsfEvent::find_unacked_for_client(client_id).await?;
    Ok(events
        .into_iter()
        .filter_map(|event| event.set_token.map(|token| (event.jti, token)))
        .collect())
}

async fn process_poll_acknowledgements(
    client_id: &str,
    req: &HttpRequest,
    payload: &PollRequest,
) -> Result<(), ErrorResponse> {
    if let Some(errors) = &payload.set_errs
        && !errors.is_empty()
    {
        if req.headers().get(CONTENT_LANGUAGE).is_none() {
            return Err(ErrorResponse::bad_request(
                "SSF poll errors require a Content-Language header",
            ));
        }
        for (jti, error) in errors {
            if error.err.is_empty()
                || error.description.is_empty()
                || error.err.len() > MAX_POLL_ERROR_LENGTH
                || error.description.len() > MAX_POLL_ERROR_LENGTH
            {
                return Err(ErrorResponse::bad_request(
                    "SSF poll error values are invalid",
                ));
            }
            let event = find_event_for_client(client_id, jti).await?;
            if event.delivery_status != SsfDeliveryStatus::Pending {
                return Err(ErrorResponse::bad_request(
                    "SSF poll errors require a pending event",
                ));
            }
            let message = format!("{}: {}", error.err, error.description);
            SsfEvent::record_delivery_failure(jti, SsfDeliveryFailure::Drop, message).await?;
        }
    }

    if let Some(acks) = &payload.ack {
        for jti in acks {
            let event = find_event_for_client(client_id, jti).await?;
            ensure_event_not_dropped(&event)?;
            SsfEvent::ack_poll(jti).await?;
        }
    }
    Ok(())
}

async fn find_event_for_client(client_id: &str, jti: &str) -> Result<SsfEvent, ErrorResponse> {
    let event = SsfEvent::find_by_jti(jti)
        .await?
        .ok_or_else(|| event_not_found(jti))?;
    if event.client_id != client_id {
        return Err(event_not_found(jti));
    }
    Ok(event)
}

fn ensure_event_not_dropped(event: &SsfEvent) -> Result<(), ErrorResponse> {
    if event.delivery_status == SsfDeliveryStatus::Dropped {
        return Err(ErrorResponse::bad_request("SSF event was dropped"));
    }
    Ok(())
}

async fn authenticate_client(client_id: &str, req: &HttpRequest) -> Result<(), ErrorResponse> {
    let secret = get_bearer_token_from_header(req.headers())?;
    let client = Client::find(client_id.to_string()).await?;
    client.check_secret(secret).await
}

async fn validate_poll_stream(client_id: &str) -> Result<(), ErrorResponse> {
    let stream = SsfStream::find_for_client(client_id)
        .await?
        .ok_or_else(|| stream_not_found(client_id))?;
    if stream.is_push {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            format!("SSF stream for client {client_id} is not poll-based"),
        ));
    }
    Ok(())
}

pub(crate) fn ensure_ssf_enabled() -> Result<(), ErrorResponse> {
    if RauthyConfig::get().vars.ssf.enable {
        Ok(())
    } else {
        Err(ErrorResponse::new(
            ErrorResponseType::Disabled,
            "SSF is disabled",
        ))
    }
}

fn ssf_configuration_response() -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;
    let issuer = &RauthyConfig::get().issuer;
    let configuration = SsfConfiguration {
        spec_version: SSF_SPEC_VERSION,
        issuer: String::from(issuer),
        jwks_uri: format!("{issuer}oidc/certs"),
        delivery_methods_supported: SSF_DELIVERY_METHODS,
        critical_subject_members: SSF_CRITICAL_SUBJECT_MEMBERS,
        default_subjects: SsfDefaultSubjects::All,
    };
    Ok(HttpResponse::Ok().json(configuration))
}

fn stream_not_found(client_id: &str) -> ErrorResponse {
    ErrorResponse::new(
        ErrorResponseType::NotFound,
        format!("SSF stream for client {client_id} does not exist"),
    )
}

fn event_not_found(jti: &str) -> ErrorResponse {
    ErrorResponse::new(
        ErrorResponseType::NotFound,
        format!("SSF event {jti} does not exist"),
    )
}
