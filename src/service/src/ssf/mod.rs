use rauthy_data::database::DB;
use rauthy_data::entity::ssf_event::{SsfEvent, SsfEventNew};
use rauthy_data::entity::ssf_stream::SsfStream;
use rauthy_data::events::event::{Event, EventLevel, EventType};
use rauthy_data::events::listener::{SsfActorMsg, init_ssf_actor};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error, info};

// Keep the last 256 diagnostic entries per actor. Persisted events remain authoritative.
const ACTOR_HISTORY_LIMIT: usize = 256;

#[derive(Clone, Serialize)]
pub struct SsfTrigger {
    pub client_id: String,
    pub jti: String,
}

#[derive(Clone, Serialize)]
pub struct SsfDummyLog {
    pub client_id: String,
    pub jti: String,
    pub success: bool,
}

#[derive(Clone, Serialize)]
pub struct ActorState {
    pub running: bool,
    pub receivers: Vec<SsfStream>,
    pub online: Vec<SsfStream>,
    pub offline: Vec<SsfStream>,
    pub events: VecDeque<SsfEvent>,
    pub local_triggers: VecDeque<SsfTrigger>,
    pub dummy_logs: VecDeque<SsfDummyLog>,
    pub network_requests: Vec<String>,
}

impl ActorState {
    fn new() -> Self {
        Self {
            running: true,
            receivers: Vec::new(),
            online: Vec::new(),
            offline: Vec::new(),
            events: VecDeque::new(),
            local_triggers: VecDeque::new(),
            dummy_logs: VecDeque::new(),
            network_requests: Vec::new(),
        }
    }

    async fn refresh_streams(&mut self) -> Result<(), ErrorResponse> {
        let receivers = SsfStream::find_all().await?;
        self.online = receivers
            .iter()
            .filter(|stream| !stream.is_push)
            .cloned()
            .collect();
        self.offline = receivers
            .iter()
            .filter(|stream| stream.is_push)
            .cloned()
            .collect();
        self.receivers = receivers;
        Ok(())
    }

    async fn reconcile(&mut self) -> Result<(), ErrorResponse> {
        self.refresh_streams().await?;
        for event in SsfEvent::find_unacked().await? {
            if let Err(err) = self.dummy_ack_event(event).await {
                error!(
                    ?err,
                    "SSF dummy delivery failed, will retry during next reconciliation"
                );
            }
        }
        Ok(())
    }

    async fn refresh_client_streams(&mut self, client_id: &str) -> Result<(), ErrorResponse> {
        let streams = SsfStream::find_for_client(client_id).await?;
        self.receivers
            .retain(|stream| stream.client_id != client_id);
        self.online.retain(|stream| stream.client_id != client_id);
        self.offline.retain(|stream| stream.client_id != client_id);
        for stream in streams {
            if stream.is_push {
                self.offline.push(stream.clone());
            } else {
                self.online.push(stream.clone());
            }
            self.receivers.push(stream);
        }
        Ok(())
    }

    fn upsert_event(&mut self, event: SsfEvent) {
        if let Some(existing) = self
            .events
            .iter_mut()
            .find(|existing| existing.jti == event.jti)
        {
            *existing = event;
        } else {
            Self::push_bounded(&mut self.events, event);
        }
    }

    async fn handle_event(&mut self, event: SsfEvent) -> Result<(), ErrorResponse> {
        self.refresh_client_streams(&event.client_id).await?;
        Self::push_bounded(
            &mut self.local_triggers,
            SsfTrigger {
                client_id: event.client_id.clone(),
                jti: event.jti.clone(),
            },
        );
        self.dummy_ack_event(event).await
    }

    async fn dummy_ack_event(&mut self, event: SsfEvent) -> Result<(), ErrorResponse> {
        let push_mask = Self::push_mask(&event, &self.receivers);
        let unacked_push_mask = push_mask & !event.ack_mask;
        let client_id = event.client_id.clone();
        let event_jti = event.jti.clone();
        self.upsert_event(event);

        if unacked_push_mask != 0 {
            let acked = SsfEvent::ack_push(&event_jti, unacked_push_mask).await?;
            self.upsert_event(acked);
            info!("SSF dummy delivery succeeded for {event_jti}");
            Self::push_bounded(
                &mut self.dummy_logs,
                SsfDummyLog {
                    client_id,
                    jti: event_jti,
                    success: true,
                },
            );
        }
        Ok(())
    }

    fn push_bounded<T>(history: &mut VecDeque<T>, value: T) {
        history.push_back(value);
        if history.len() > ACTOR_HISTORY_LIMIT {
            let _ = history.pop_front();
        }
    }

    fn push_mask(event: &SsfEvent, receivers: &[SsfStream]) -> i64 {
        let mut push_mask = 0_i64;
        for stream in receivers {
            if stream.client_id == event.client_id && stream.is_push {
                push_mask |= 1_i64 << stream.slot;
            }
        }
        event.expected_mask & push_mask
    }

    fn for_client(&self, client_id: &str) -> Self {
        let mut slf = self.clone();
        slf.receivers.retain(|stream| stream.client_id == client_id);
        slf.online.retain(|stream| stream.client_id == client_id);
        slf.offline.retain(|stream| stream.client_id == client_id);
        slf.events.retain(|event| event.client_id == client_id);
        slf.local_triggers
            .retain(|trigger| trigger.client_id == client_id);
        slf.dummy_logs.retain(|log| log.client_id == client_id);
        slf
    }
}

#[derive(Serialize)]
pub struct RetryState {
    pub stream: SsfStream,
    pub stream_refreshed: bool,
    pub retry_interval: u64,
}

enum SsfRequest {
    ExpectedMask {
        client_id: String,
        tx: flume::Sender<i64>,
    },
    ActorState {
        client_id: String,
        tx: flume::Sender<ActorState>,
    },
    RefreshClient {
        client_id: String,
        tx: flume::Sender<Result<(), ErrorResponse>>,
    },
}

struct ActorChannels {
    events: flume::Sender<SsfActorMsg>,
    requests: flume::Sender<SsfRequest>,
}

static ACTOR_CHANNELS: OnceLock<ActorChannels> = OnceLock::new();

pub struct SsfActor;

impl SsfActor {
    fn channels() -> &'static ActorChannels {
        ACTOR_CHANNELS
            .get()
            .expect("SSF actor channels must be initialized")
    }

    pub fn start() {
        if !RauthyConfig::get().vars.ssf.enable {
            return;
        }
        let (event_tx, event_rx) = flume::unbounded();
        let (request_tx, request_rx) = flume::unbounded();
        assert!(
            ACTOR_CHANNELS
                .set(ActorChannels {
                    events: event_tx.clone(),
                    requests: request_tx,
                })
                .is_ok(),
            "SSF actor channels were initialized twice"
        );
        init_ssf_actor(event_tx);
        tokio::spawn(Self::actor_loop(event_rx, request_rx));
    }

    pub async fn emit_event(input: SsfEventNew) -> Result<Option<SsfEvent>, ErrorResponse> {
        if !RauthyConfig::get().vars.ssf.enable {
            return Ok(None);
        }
        let channels = Self::channels();
        let (response_tx, response_rx) = flume::bounded(1);
        channels
            .requests
            .send_async(SsfRequest::ExpectedMask {
                client_id: input.client_id.clone(),
                tx: response_tx,
            })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot query SSF expected mask: {err}"),
                )
            })?;
        let expected_mask = response_rx.recv_async().await.map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("SSF actor stopped during expected mask query: {err}"),
            )
        })?;
        let event = SsfEvent::insert(input, expected_mask).await?;
        channels
            .events
            .send_async(SsfActorMsg::Event {
                event: event.clone(),
            })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot send local SSF trigger: {err}"),
                )
            })?;
        Ok(Some(event))
    }

    pub async fn actor_state(client_id: &str) -> Result<ActorState, ErrorResponse> {
        if !RauthyConfig::get().vars.ssf.enable {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "SSF is disabled",
            ));
        }
        let channels = Self::channels();
        let (response_tx, response_rx) = flume::bounded(1);
        channels
            .requests
            .send_async(SsfRequest::ActorState {
                client_id: client_id.to_string(),
                tx: response_tx,
            })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot query SSF actor state: {err}"),
                )
            })?;
        response_rx.recv_async().await.map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("SSF actor stopped during state query: {err}"),
            )
        })
    }

    pub async fn sync_streams(client_id: &str) -> Result<Vec<SsfStream>, ErrorResponse> {
        if !RauthyConfig::get().vars.ssf.enable {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "SSF is disabled",
            ));
        }
        let channels = Self::channels();
        // Send an Event with a special type via Hiqlite notify so all actors
        // in the cluster reconcile immediately. The listener keeps the `Event`
        // type (bincode-compatible) and routes ClientSsfUpdate events to the
        // SSF actor instead of the regular event router.
        let event = Event {
            id: rauthy_common::utils::new_store_id(),
            timestamp: chrono::Utc::now().timestamp(),
            level: EventLevel::Info,
            typ: EventType::ClientSsfUpdate,
            ip: None,
            data: None,
            text: Some(client_id.to_string()),
        };
        DB::hql().notify(&event).await?;

        let (ack_tx, ack_rx) = flume::bounded(1);
        channels
            .events
            .send_async(SsfActorMsg::SyncStreams {
                client_id: client_id.to_string(),
                ack: Some(ack_tx),
            })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot synchronize SSF streams: {err}"),
                )
            })?;
        time::timeout(Duration::from_secs(5), ack_rx.recv_async())
            .await
            .map_err(|_| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "SSF stream synchronization timed out",
                )
            })?
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("SSF actor stopped during synchronization: {err}"),
                )
            })?
    }

    pub async fn retry_offline(client_id: &str, slot: i64) -> Result<RetryState, ErrorResponse> {
        if !RauthyConfig::get().vars.ssf.enable {
            return Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "SSF is disabled",
            ));
        }
        let channels = Self::channels();
        // Acquire a distributed lock to serialize retry operations for this stream.
        // The lock is held for the duration of the stream re-read and actor refresh.
        let lock_key = format!("ssf-retry:{client_id}:{slot}");
        let _lock = DB::hql().lock(lock_key).await?;

        // The stream must be re-read after acquiring the distributed lock. A notification may
        // have changed receiver state while waiting for the lock.
        let stream = SsfStream::find_by_slot(client_id, slot)
            .await?
            .ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::NotFound,
                    format!("SSF stream {client_id}/{slot} does not exist"),
                )
            })?;
        let (response_tx, response_rx) = flume::bounded(1);
        channels
            .requests
            .send_async(SsfRequest::RefreshClient {
                client_id: client_id.to_string(),
                tx: response_tx,
            })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot refresh SSF streams: {err}"),
                )
            })?;
        let refresh_result = response_rx.recv_async().await.map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("SSF actor stopped during stream refresh: {err}"),
            )
        })?;
        refresh_result?;

        Ok(RetryState {
            stream,
            stream_refreshed: true,
            retry_interval: RauthyConfig::get().vars.ssf.retry_interval.as_secs(),
        })
    }

    async fn actor_loop(
        event_rx: flume::Receiver<SsfActorMsg>,
        request_rx: flume::Receiver<SsfRequest>,
    ) {
        let mut state = ActorState::new();
        if let Err(err) = state.reconcile().await {
            error!(?err, "Initial SSF stream reconciliation failed");
        }

        let mut interval = time::interval(RauthyConfig::get().vars.ssf.retry_interval);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        // Consume the immediate first tick so reconcile only runs on the interval,
        // not twice at startup (once explicitly, once from the first tick).
        interval.tick().await;
        loop {
            tokio::select! {
                msg = event_rx.recv_async() => {
                    let Ok(msg) = msg else {
                        break;
                    };
                    match msg {
                        SsfActorMsg::Event { event } => {
                            if let Err(err) = state.handle_event(event).await {
                                error!(?err, "SSF local event trigger failed");
                            }
                        }
                        SsfActorMsg::SyncStreams { client_id, ack } => {
                            debug!(?client_id, "Reconciling SSF streams after cluster notification");
                            let result = state.refresh_streams().await;
                            if let Err(err) = &result {
                                error!(?err, "SSF stream reconciliation failed");
                            }
                            let result = result.map(|()| {
                                state
                                    .receivers
                                    .iter()
                                    .filter(|stream| stream.client_id == client_id)
                                    .cloned()
                                    .collect()
                            });
                            if let Some(ack) = ack
                                && let Err(err) = ack.send_async(result).await
                            {
                                error!(?err, "Error acknowledging SSF stream reconciliation");
                            }
                        }
                    }
                }
                req = request_rx.recv_async() => {
                    let Ok(req) = req else {
                        break;
                    };
                    match req {
                        SsfRequest::ExpectedMask { client_id, tx } => {
                            let mut expected_mask = 0_i64;
                            for stream in &state.receivers {
                                if stream.client_id == client_id {
                                    expected_mask |= 1_i64 << stream.slot;
                                }
                            }
                            if let Err(err) = tx.send_async(expected_mask).await {
                                error!(?err, "Error acknowledging SSF expected mask query");
                            }
                        }
                        SsfRequest::ActorState { client_id, tx } => {
                            if let Err(err) = tx.send_async(state.for_client(&client_id)).await {
                                error!(?err, "Error acknowledging SSF actor state query");
                            }
                        }
                        SsfRequest::RefreshClient { client_id, tx } => {
                            let result = state.refresh_client_streams(&client_id).await;
                            if let Err(err) = &result {
                                error!(?err, "SSF client stream reconciliation failed");
                            }
                            if let Err(err) = tx.send_async(result).await {
                                error!(?err, "Error acknowledging SSF client stream refresh");
                            }
                        }
                    }
                }
                _ = interval.tick() => {
                    if let Err(err) = state.reconcile().await {
                        error!(?err, "Periodic SSF stream reconciliation failed");
                    }
                }
            }
        }
        state.running = false;
    }
}
