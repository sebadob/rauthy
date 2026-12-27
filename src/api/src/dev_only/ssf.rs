use actix_web::HttpResponse;
use rauthy_data::entity::ssf_event::{SsfEvent, SsfEventNew};
use rauthy_data::entity::ssf_stream::{SsfStream, SsfStreamNew};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use rauthy_service::ssf;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct CreateStreamRequest {
    client_id: String,
    push_uri: String,
    is_push: bool,
    credentials: String,
    slot: Option<i64>,
}

#[derive(Deserialize)]
struct EmitRequest {
    client_id: String,
    payload: String,
    jti: Option<String>,
}

#[derive(Deserialize)]
struct PollAckRequest {
    jti: String,
    slot: i64,
}

#[derive(Deserialize)]
struct JtiRequest {
    jti: String,
}

#[derive(Deserialize)]
struct DeleteStreamRequest {
    client_id: String,
    slot: i64,
}

#[derive(Deserialize)]
struct ClientRequest {
    client_id: String,
}

#[derive(Deserialize)]
struct RetryRequest {
    client_id: String,
    slot: i64,
}

#[derive(Serialize)]
struct EmitResponse {
    #[serde(flatten)]
    event: SsfEvent,
    cluster_trigger: bool,
}

#[derive(Serialize)]
struct EventResponse {
    #[serde(flatten)]
    event: SsfEvent,
    fully_acked: bool,
}

#[derive(Serialize)]
struct SweepResponse {
    deleted: Vec<String>,
    remaining: Vec<String>,
}

#[derive(Serialize)]
struct SyncResponse {
    receivers: Vec<SsfStream>,
}

#[derive(Serialize)]
struct ConfigResponse {
    enable: bool,
    sweep_interval: u64,
    retry_interval: u64,
}

#[derive(Serialize)]
struct EnableResponse {
    enable: bool,
}

#[derive(Serialize)]
struct DeletedResponse {
    deleted: bool,
}

pub async fn handle(typ: &str, bytes: &[u8]) -> Result<HttpResponse, ErrorResponse> {
    match typ {
        "ssf_create_stream" => {
            let payload = serde_json::from_slice::<CreateStreamRequest>(bytes)?;
            let stream = SsfStream::create(
                SsfStreamNew {
                    client_id: payload.client_id,
                    push_uri: payload.push_uri,
                    is_push: payload.is_push,
                    credentials: payload.credentials,
                },
                payload.slot,
            )
            .await?;
            Ok(HttpResponse::Ok().json(stream))
        }
        "ssf_emit" => {
            let payload = serde_json::from_slice::<EmitRequest>(bytes)?;
            let event = ssf::SsfActor::emit_event(SsfEventNew {
                client_id: payload.client_id,
                payload: payload.payload,
                jti: payload.jti,
            })
            .await?;
            let Some(event) = event else {
                return Ok(HttpResponse::Ok().json(EnableResponse { enable: false }));
            };
            Ok(HttpResponse::Ok().json(EmitResponse {
                event,
                cluster_trigger: false,
            }))
        }
        "ssf_poll_ack" => {
            let payload = serde_json::from_slice::<PollAckRequest>(bytes)?;
            let event = SsfEvent::ack_poll(&payload.jti, payload.slot).await?;
            let fully_acked = SsfEvent::is_fully_acked(&payload.jti).await?;
            Ok(HttpResponse::Ok().json(EventResponse { event, fully_acked }))
        }
        "ssf_state" => {
            let payload = serde_json::from_slice::<JtiRequest>(bytes)?;
            let event = SsfEvent::find_by_jti(&payload.jti).await?.ok_or_else(|| {
                ErrorResponse::new(
                    rauthy_error::ErrorResponseType::NotFound,
                    format!("SSF event {} does not exist", payload.jti),
                )
            })?;
            let fully_acked = SsfEvent::is_fully_acked(&payload.jti).await?;
            Ok(HttpResponse::Ok().json(EventResponse { event, fully_acked }))
        }
        "ssf_actor" => {
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let state = ssf::SsfActor::actor_state(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_delete_stream" => {
            let payload = serde_json::from_slice::<DeleteStreamRequest>(bytes)?;
            SsfStream::delete(&payload.client_id, payload.slot).await?;
            Ok(HttpResponse::Ok().json(DeletedResponse { deleted: true }))
        }
        "ssf_sweep" => {
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let (deleted, remaining) = SsfEvent::sweep_for_client(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SweepResponse { deleted, remaining }))
        }
        "ssf_retry" => {
            let payload = serde_json::from_slice::<RetryRequest>(bytes)?;
            let state = ssf::SsfActor::retry_offline(&payload.client_id, payload.slot).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_sync_streams" => {
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let receivers = ssf::SsfActor::sync_streams(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SyncResponse { receivers }))
        }
        "ssf_config" => {
            let vars = &RauthyConfig::get().vars.ssf;
            Ok(HttpResponse::Ok().json(ConfigResponse {
                enable: vars.enable,
                sweep_interval: vars.sweep_interval.as_secs(),
                retry_interval: vars.retry_interval.as_secs(),
            }))
        }
        _ => Ok(HttpResponse::NotFound().finish()),
    }
}
