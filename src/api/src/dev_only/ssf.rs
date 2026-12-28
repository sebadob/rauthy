use actix_web::HttpResponse;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::principal::Principal;
use rauthy_data::entity::ssf::event::{SsfEvent, SsfEventNew};
use rauthy_data::entity::ssf::stream::SsfStream;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::ErrorResponse;
use rauthy_service::ssf;
use serde::{Deserialize, Serialize};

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
struct EmitResponse {
    #[serde(flatten)]
    event: SsfEvent,
    cluster_trigger: bool,
}

#[derive(Serialize)]
struct SweepResponse {
    deleted: Vec<String>,
    remaining: Vec<String>,
}

#[derive(Serialize)]
struct SyncResponse {
    receiver: Option<SsfStream>,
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

pub async fn handle(
    typ: &str,
    bytes: &[u8],
    principal: &Principal,
) -> Result<HttpResponse, ErrorResponse> {
    match typ {
        "ssf_emit" => {
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Create)?;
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
        "ssf_actor" => {
            principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let state = ssf::SsfActor::actor_state(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_sweep" => {
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let (deleted, remaining) = SsfEvent::sweep_for_client(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SweepResponse { deleted, remaining }))
        }
        "ssf_retry" => {
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let state = ssf::SsfActor::retry_offline(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(state))
        }
        "ssf_sync_streams" => {
            principal
                .validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Update)?;
            let payload = serde_json::from_slice::<ClientRequest>(bytes)?;
            let receiver = ssf::SsfActor::sync_streams(&payload.client_id).await?;
            Ok(HttpResponse::Ok().json(SyncResponse { receiver }))
        }
        "ssf_config" => {
            principal.validate_api_key_or_admin_session(AccessGroup::Events, AccessRights::Read)?;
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
