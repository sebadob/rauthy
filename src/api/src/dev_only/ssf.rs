use crate::ssf::ensure_ssf_enabled;
use actix_web::http::header::CONTENT_TYPE;
use actix_web::{HttpRequest, HttpResponse};
use jiff::Timestamp;
use rauthy_common::regex::RE_CLIENT_ID_STRICT;
use rauthy_common::sha256;
use rauthy_common::utils::base64_url_no_pad_encode;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::principal::Principal;
use rauthy_data::entity::ssf::event::{SsfEvent, SsfEventNew};
use rauthy_data::entity::ssf::stream::SsfStream;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_service::oidc::helpers::get_bearer_token_from_header;
use rauthy_service::ssf;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::fs;
use tokio::io::AsyncWriteExt;

#[derive(Deserialize)]
struct EmitRequest {
    client_id: String,
    payload: String,
    jti: Option<String>,
}

#[derive(Deserialize)]
struct ClientRequest {
    client_id: String,
}

#[derive(Serialize)]
struct EmitResponse<'a> {
    #[serde(flatten)]
    event: &'a SsfEvent,
    cluster_trigger: bool,
}

#[derive(Serialize)]
struct SweepResponse<'a> {
    deleted: &'a [String],
    remaining: &'a [String],
}

#[derive(Serialize)]
struct SyncResponse<'a> {
    receiver: Option<&'a SsfStream>,
}

#[derive(Serialize)]
struct ConfigResponse {
    enable: bool,
    session_events: bool,
    sweep_interval: u64,
    retry_interval: u64,
}

#[derive(Serialize)]
struct ReceivedPush<'a> {
    client_id: &'a str,
    content_type: Option<&'a str>,
    payload: &'a str,
    received_at: i64,
}

pub async fn receive_push(req: &HttpRequest, bytes: &[u8]) -> Result<HttpResponse, ErrorResponse> {
    ensure_ssf_enabled()?;

    let query = serde_urlencoded::from_str::<ClientRequest>(req.query_string())?;
    let stream = SsfStream::find_for_client(&query.client_id)
        .await?
        .ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::NotFound,
                format!("SSF stream for client {} does not exist", query.client_id),
            )
        })?;
    let secret = get_bearer_token_from_header(req.headers())?;
    if !constant_time_eq::constant_time_eq(secret.as_bytes(), stream.credentials.as_bytes()) {
        return Err(ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "Invalid SSF push credential",
        ));
    }
    if !stream.is_push {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            format!(
                "SSF stream for client {} is not push-based",
                stream.client_id
            ),
        ));
    }

    let payload = std::str::from_utf8(bytes)
        .map_err(|_| ErrorResponse::bad_request("SSF push payload must be valid UTF-8"))?;
    if payload.is_empty() {
        return Err(ErrorResponse::bad_request(
            "SSF push payload must not be empty",
        ));
    }
    let content_type = req
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let record = ReceivedPush {
        client_id: stream.client_id.as_str(),
        content_type,
        payload,
        received_at: Timestamp::now().as_second(),
    };
    let mut line = serde_json::to_vec(&record)?;
    line.push(b'\n');

    let dir = PathBuf::from("src/bin/tests/test_data");
    fs::create_dir_all(&dir).await?;
    let path = dir.join(format!(
        "ssf_push_{}.jsonl",
        push_file_id(&stream.client_id)
    ));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(&line).await?;

    Ok(HttpResponse::Accepted().finish())
}

pub async fn handle(
    typ: &str,
    bytes: &[u8],
    principal: &Principal,
) -> Result<HttpResponse, ErrorResponse> {
    match typ {
        "ssf_emit" => {
            ensure_ssf_enabled()?;
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Create)?;
            let payload = serde_json::from_slice::<EmitRequest>(bytes)?;
            let event = ssf::SsfActor::emit_event(SsfEventNew {
                client_id: payload.client_id,
                payload: payload.payload,
                jti: payload.jti,
            })
            .await?;
            Ok(HttpResponse::Ok().json(EmitResponse {
                event: &event,
                cluster_trigger: false,
            }))
        }
        "ssf_actor" => {
            ensure_ssf_enabled()?;
            principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let state = ssf::SsfActor::actor_state(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_sweep" => {
            ensure_ssf_enabled()?;
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let (deleted, remaining) = SsfEvent::sweep_for_client(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SweepResponse {
                deleted: &deleted,
                remaining: &remaining,
            }))
        }
        "ssf_retry" => {
            ensure_ssf_enabled()?;
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let state = ssf::SsfActor::retry_offline(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_sync_streams" => {
            ensure_ssf_enabled()?;
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let receiver = ssf::SsfActor::sync_streams(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SyncResponse {
                receiver: receiver.as_ref(),
            }))
        }
        "ssf_config" => {
            ensure_ssf_enabled()?;
            principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)?;
            let vars = &RauthyConfig::get().vars.ssf;
            Ok(HttpResponse::Ok().json(ConfigResponse {
                enable: vars.enable,
                session_events: vars.session_events,
                sweep_interval: vars.sweep_interval.as_secs(),
                retry_interval: vars.retry_interval.as_secs(),
            }))
        }
        _ => Ok(HttpResponse::NotFound().finish()),
    }
}

fn push_file_id(client_id: &str) -> String {
    if RE_CLIENT_ID_STRICT.is_match(client_id) {
        client_id.to_string()
    } else {
        base64_url_no_pad_encode(sha256!(client_id.as_bytes()))
    }
}
