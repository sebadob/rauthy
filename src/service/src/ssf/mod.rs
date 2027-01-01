use jiff::Timestamp;
use rauthy_data::database::DB;
use rauthy_data::entity::jwk::JwkKeyPairAlg;
use rauthy_data::entity::ssf::event::{
    SsfActorMsg, SsfDeliveryFailure, SsfDeliveryStatus, SsfEvent, SsfEventNew, init_ssf_actor,
    is_ssf_actor_active,
};
use rauthy_data::entity::ssf::stream::SsfStream;
use rauthy_data::events::event::{Event, EventLevel, EventType};
use rauthy_data::http_client::ssf_push_client;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::ssf::{
    SsfAudience, SsfComplexSubject, SsfComplexSubjectFormat, SsfEvent as CaepEvent, SsfSet,
    SsfSetRef, SsfSubject, SsfSubjectIdentifier,
};
use reqwest::header::HeaderValue;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::time;
use tracing::{debug, error, info};

mod auth;
pub mod config;
mod producers;

pub use auth::validate_poll_token;
pub use producers::SsfAssuranceLevel;

// Keep the last 256 diagnostic entries per actor. Persisted events remain authoritative.
const ACTOR_HISTORY_LIMIT: usize = 256;
/// Maximum number of failed push attempts before an event is dropped.
const MAX_DELIVERY_ATTEMPTS: i64 = 5;
/// Upper bound for exponential push retry delays.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);

#[derive(Clone, Serialize)]
pub struct SsfTrigger {
    pub client_id: String,
    pub jti: String,
}

#[derive(Clone, Serialize)]
pub struct SsfDeliveryLog {
    pub client_id: String,
    pub jti: String,
    pub success: bool,
}

#[derive(Clone, Serialize)]
pub struct SsfNetworkRequest {
    pub client_id: String,
    pub jti: String,
    pub url: String,
    pub status: Option<u16>,
    pub error: Option<String>,
}

struct SsfDeliveryResult {
    event: SsfEvent,
    network: Option<SsfNetworkRequest>,
    error: Option<String>,
}

/// The owned subject identifiers needed for one CAEP event.
pub(crate) enum SsfEventTarget {
    User { user_id: String },
    Session { user_id: String, session_id: String },
    Device { user_id: String, device_id: String },
}

impl SsfEventTarget {
    fn into_subject(self) -> SsfSubject {
        match self {
            Self::User { user_id } => SsfSubject::Simple(iss_sub(user_id)),
            Self::Session {
                user_id,
                session_id,
            } => SsfSubject::Complex(SsfComplexSubject {
                format: SsfComplexSubjectFormat::Complex,
                user: Some(iss_sub(user_id)),
                device: None,
                session: Some(SsfSubjectIdentifier::Opaque { id: session_id }),
                application: None,
            }),
            Self::Device { user_id, device_id } => SsfSubject::Complex(SsfComplexSubject {
                format: SsfComplexSubjectFormat::Complex,
                user: Some(iss_sub(user_id)),
                device: Some(SsfSubjectIdentifier::Opaque { id: device_id }),
                session: None,
                application: None,
            }),
        }
    }
}

fn iss_sub(sub: String) -> SsfSubjectIdentifier {
    SsfSubjectIdentifier::IssSub {
        iss: Cow::Borrowed(RauthyConfig::get().issuer.as_str()),
        sub,
    }
}

#[derive(Serialize)]
pub struct ActorState {
    pub running: bool,
    pub receivers: Vec<SsfStream>,
    pub online: Vec<SsfStream>,
    pub offline: Vec<SsfStream>,
    pub events: VecDeque<SsfEvent>,
    pub local_triggers: VecDeque<SsfTrigger>,
    pub delivery_logs: VecDeque<SsfDeliveryLog>,
    pub network_requests: VecDeque<SsfNetworkRequest>,
    #[serde(skip)]
    delivery_tx: flume::Sender<SsfDeliveryResult>,
    #[serde(skip)]
    in_flight: HashSet<String>,
}

impl ActorState {
    fn new(delivery_tx: flume::Sender<SsfDeliveryResult>) -> Self {
        Self {
            running: true,
            receivers: Vec::new(),
            online: Vec::new(),
            offline: Vec::new(),
            events: VecDeque::new(),
            local_triggers: VecDeque::new(),
            delivery_logs: VecDeque::new(),
            network_requests: VecDeque::new(),
            delivery_tx,
            in_flight: HashSet::new(),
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

    async fn reconcile(&mut self, force: bool) -> Result<(), ErrorResponse> {
        self.refresh_streams().await?;
        for event in SsfEvent::find_unacked().await? {
            if let Err(err) = self.process_event(event, force).await {
                error!(?err, "SSF delivery reconciliation failed");
            }
        }
        Ok(())
    }

    async fn refresh_client_streams(&mut self, client_id: &str) -> Result<(), ErrorResponse> {
        let stream = SsfStream::find_for_client(client_id).await?;
        self.receivers
            .retain(|stream| stream.client_id != client_id);
        self.online.retain(|stream| stream.client_id != client_id);
        self.offline.retain(|stream| stream.client_id != client_id);
        if let Some(stream) = stream {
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
        let receivers = std::mem::take(&mut self.receivers);
        let result = self.handle_event_with_receivers(event, &receivers).await;
        self.receivers = receivers;
        result
    }

    async fn handle_event_with_receivers(
        &mut self,
        event: SsfEvent,
        receivers: &[SsfStream],
    ) -> Result<(), ErrorResponse> {
        self.push_event_trigger(&event);
        self.process_event_with_receivers(event, receivers, false)
            .await
    }

    async fn handle_event_for_stream(
        &mut self,
        event: SsfEvent,
        stream: &SsfStream,
    ) -> Result<(), ErrorResponse> {
        self.push_event_trigger(&event);
        self.process_event_for_stream(event, stream, false).await
    }

    fn push_event_trigger(&mut self, event: &SsfEvent) {
        Self::push_bounded(
            &mut self.local_triggers,
            SsfTrigger {
                client_id: event.client_id.clone(),
                jti: event.jti.clone(),
            },
        );
    }

    async fn emit_event(
        &mut self,
        target: SsfEventTarget,
        event: CaepEvent,
    ) -> Result<(), ErrorResponse> {
        if self.receivers.is_empty() {
            return Ok(());
        }
        let subject = target.into_subject();
        let issuer = &RauthyConfig::get().issuer;
        let iat = Timestamp::now().as_second();
        let txn = rauthy_common::utils::new_store_id();
        let receivers = std::mem::take(&mut self.receivers);
        let mut first_error = None;
        for stream in &receivers {
            let result = async {
                let expected_mask = 1_i64 << stream.slot;
                let jti = rauthy_common::utils::new_store_id();
                let payload = serde_json::to_string(&SsfSetRef {
                    iss: issuer.as_str(),
                    jti: &jti,
                    iat,
                    txn: Some(txn.as_str()),
                    aud: stream.client_id.as_str(),
                    sub_id: &subject,
                    events: &event,
                })?;
                let inserted = SsfEvent::insert(
                    SsfEventNew {
                        client_id: stream.client_id.clone(),
                        payload,
                        jti: Some(jti),
                    },
                    expected_mask,
                )
                .await?;
                let set = SsfSetRef {
                    iss: issuer.as_str(),
                    jti: &inserted.jti,
                    iat,
                    txn: Some(txn.as_str()),
                    aud: stream.client_id.as_str(),
                    sub_id: &subject,
                    events: &event,
                };
                let prepared = async {
                    let token = set
                        .into_token_from_json(JwkKeyPairAlg::default(), &inserted.payload)
                        .await?;
                    SsfEvent::store_set_token(&inserted.jti, token).await
                }
                .await;
                let inserted = match prepared {
                    Ok(event) => event,
                    Err(err) => {
                        error!(?err, "Cannot prepare SSF SET");
                        let failed = SsfEvent::record_delivery_failure(
                            &inserted.jti,
                            SsfDeliveryFailure::Drop,
                            err.message.to_string(),
                        )
                        .await?;
                        self.handle_event_for_stream(failed, stream).await?;
                        return Ok(());
                    }
                };
                self.handle_event_for_stream(inserted, stream).await
            }
            .await;
            if let Err(err) = result
                && first_error.is_none()
            {
                first_error = Some(err);
            }
        }
        self.receivers = receivers;
        if let Some(err) = first_error {
            Err(err)
        } else {
            Ok(())
        }
    }

    async fn emit_raw_event(&mut self, input: SsfEventNew) -> Result<SsfEvent, ErrorResponse> {
        let expected_mask = self
            .receivers
            .iter()
            .find(|stream| stream.client_id == input.client_id)
            .map_or(0, |stream| 1_i64 << stream.slot);
        let input = SsfActor::normalize_event_input(input)?;
        let event = SsfEvent::insert(input, expected_mask).await?;
        self.handle_event(event.clone()).await?;
        Ok(event)
    }

    async fn process_event(&mut self, event: SsfEvent, force: bool) -> Result<(), ErrorResponse> {
        let receivers = std::mem::take(&mut self.receivers);
        let result = self
            .process_event_with_receivers(event, &receivers, force)
            .await;
        self.receivers = receivers;
        result
    }

    async fn process_event_with_receivers(
        &mut self,
        event: SsfEvent,
        receivers: &[SsfStream],
        force: bool,
    ) -> Result<(), ErrorResponse> {
        if event.delivery_status != SsfDeliveryStatus::Pending {
            self.upsert_event(event);
            return Ok(());
        }
        let Some(stream) = receivers
            .iter()
            .find(|stream| stream.client_id == event.client_id)
        else {
            self.upsert_event(event);
            return Ok(());
        };
        self.process_event_for_stream(event, stream, force).await
    }

    async fn process_event_for_stream(
        &mut self,
        event: SsfEvent,
        stream: &SsfStream,
        force: bool,
    ) -> Result<(), ErrorResponse> {
        if event.delivery_status != SsfDeliveryStatus::Pending {
            self.upsert_event(event);
            return Ok(());
        }
        let event = match self.prepare_event(&event).await {
            Ok(Some(updated)) => updated,
            Ok(None) => event,
            Err(err) => {
                error!(?err, "Cannot prepare SSF SET");
                let failed = SsfEvent::record_delivery_failure(
                    &event.jti,
                    SsfDeliveryFailure::Drop,
                    err.message.to_string(),
                )
                .await?;
                self.upsert_event(failed);
                return Ok(());
            }
        };
        if !stream.is_push {
            self.upsert_event(event);
            return Ok(());
        }

        let bit = 1_i64 << stream.slot;
        if event.ack_mask & bit == bit
            || self.in_flight.contains(&event.jti)
            || (!force && event.next_attempt_at > Timestamp::now().as_second())
        {
            self.upsert_event(event);
            return Ok(());
        }

        self.upsert_event(event.clone());
        self.in_flight.insert(event.jti.clone());
        let delivery_tx = self.delivery_tx.clone();
        let stream = stream.clone();
        tokio::spawn(async move {
            let result = deliver_push(event, stream).await;
            if let Err(err) = delivery_tx.send_async(result).await {
                error!(?err, "Error returning SSF delivery result");
            }
        });
        Ok(())
    }

    async fn prepare_event(&self, event: &SsfEvent) -> Result<Option<SsfEvent>, ErrorResponse> {
        if event.set_token.is_some() {
            return Ok(None);
        }
        let token = Self::build_set_token(event).await?;
        SsfEvent::store_set_token(&event.jti, token).await.map(Some)
    }

    async fn build_set_token(event: &SsfEvent) -> Result<String, ErrorResponse> {
        let set: SsfSet = serde_json::from_str(&event.payload)?;
        set.into_token_from_json(JwkKeyPairAlg::default(), &event.payload)
            .await
    }

    fn handle_delivery_result(&mut self, result: SsfDeliveryResult) {
        let SsfDeliveryResult {
            event,
            network,
            error,
        } = result;
        self.in_flight.remove(&event.jti);
        let has_network_request = network.is_some();
        let success = error.is_none();
        if let Some(network) = network {
            Self::push_bounded(&mut self.network_requests, network);
            Self::push_bounded(
                &mut self.delivery_logs,
                SsfDeliveryLog {
                    client_id: event.client_id.clone(),
                    jti: event.jti.clone(),
                    success,
                },
            );
        }
        if let Some(err) = error {
            error!("SSF push delivery failed for {}: {err}", event.jti);
        } else if success && has_network_request {
            info!("SSF push delivery succeeded for {}", event.jti);
        }
        self.upsert_event(event);
    }

    fn push_bounded<T>(history: &mut VecDeque<T>, value: T) {
        history.push_back(value);
        if history.len() > ACTOR_HISTORY_LIMIT {
            let _ = history.pop_front();
        }
    }

    fn for_client(&self, client_id: &str) -> Self {
        Self {
            running: self.running,
            receivers: self
                .receivers
                .iter()
                .filter(|stream| stream.client_id == client_id)
                .cloned()
                .collect(),
            online: self
                .online
                .iter()
                .filter(|stream| stream.client_id == client_id)
                .cloned()
                .collect(),
            offline: self
                .offline
                .iter()
                .filter(|stream| stream.client_id == client_id)
                .cloned()
                .collect(),
            events: self
                .events
                .iter()
                .filter(|event| event.client_id == client_id)
                .cloned()
                .collect(),
            local_triggers: self
                .local_triggers
                .iter()
                .filter(|trigger| trigger.client_id == client_id)
                .cloned()
                .collect(),
            delivery_logs: self
                .delivery_logs
                .iter()
                .filter(|log| log.client_id == client_id)
                .cloned()
                .collect(),
            network_requests: self
                .network_requests
                .iter()
                .filter(|request| request.client_id == client_id)
                .cloned()
                .collect(),
            delivery_tx: self.delivery_tx.clone(),
            in_flight: self.in_flight.clone(),
        }
    }
}

#[derive(Serialize)]
pub struct RetryState {
    pub stream: SsfStream,
    pub stream_refreshed: bool,
    pub retry_interval: u64,
}

struct SsfEmitRequest {
    target: SsfEventTarget,
    event: CaepEvent,
    tx: flume::Sender<Result<(), ErrorResponse>>,
}

enum SsfRequest {
    EmitRaw {
        input: SsfEventNew,
        tx: flume::Sender<Result<SsfEvent, ErrorResponse>>,
    },
    ActorState {
        client_id: String,
        tx: flume::Sender<ActorState>,
    },
    RetryClient {
        client_id: String,
        tx: flume::Sender<Result<(), ErrorResponse>>,
    },
}

struct ActorChannels {
    events: flume::Sender<SsfActorMsg>,
    requests: flume::Sender<SsfRequest>,
    emissions: flume::Sender<SsfEmitRequest>,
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
        let (emission_tx, emission_rx) = flume::unbounded();
        assert!(
            ACTOR_CHANNELS
                .set(ActorChannels {
                    events: event_tx.clone(),
                    requests: request_tx,
                    emissions: emission_tx,
                })
                .is_ok(),
            "SSF actor channels were initialized twice"
        );
        init_ssf_actor(event_tx);
        tokio::spawn(Self::actor_loop(event_rx, request_rx, emission_rx));
    }

    pub async fn emit_event(input: SsfEventNew) -> Result<SsfEvent, ErrorResponse> {
        if !Self::is_active() {
            return Err(ErrorResponse::new(
                ErrorResponseType::Disabled,
                "SSF actor is not active",
            ));
        }
        let (tx, rx) = flume::bounded(1);
        Self::channels()
            .requests
            .send_async(SsfRequest::EmitRaw { input, tx })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot send raw SSF event to actor: {err}"),
                )
            })?;
        rx.recv_async().await.map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("SSF actor stopped during raw event emission: {err}"),
            )
        })?
    }

    /// Returns whether the SSF actor was started during startup.
    #[must_use]
    pub fn is_active() -> bool {
        is_ssf_actor_active()
    }

    pub(super) async fn emit(
        target: SsfEventTarget,
        event: CaepEvent,
    ) -> Result<(), ErrorResponse> {
        if !Self::is_active() {
            return Ok(());
        }
        let (tx, rx) = flume::bounded(1);
        Self::channels()
            .emissions
            .send_async(SsfEmitRequest { target, event, tx })
            .await
            .map_err(|err| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot send SSF event to actor: {err}"),
                )
            })?;
        rx.recv_async().await.map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("SSF actor stopped during event emission: {err}"),
            )
        })?
    }

    fn normalize_event_input(mut input: SsfEventNew) -> Result<SsfEventNew, ErrorResponse> {
        let mut set: SsfSet = serde_json::from_str(&input.payload)?;
        if let Some(jti) = input.jti.take() {
            if !set.jti.is_empty() && set.jti != jti {
                return Err(ErrorResponse::bad_request(
                    "SSF event jti does not match the SET jti",
                ));
            }
            set.jti = jti;
        }
        if set.jti.is_empty() {
            set.jti = rauthy_common::utils::new_store_id();
        }
        set.iss.clone_from(&RauthyConfig::get().issuer);
        set.aud = SsfAudience::single(input.client_id.clone());
        set.iat = Timestamp::now().as_second();
        set.validate()?;
        input.jti = Some(set.jti.clone());
        input.payload = serde_json::to_string(&set)?;
        Ok(input)
    }

    pub async fn actor_state(client_id: &str) -> Result<ActorState, ErrorResponse> {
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

    pub async fn sync_streams(client_id: &str) -> Result<Option<SsfStream>, ErrorResponse> {
        // Notify all cluster nodes so their SSF actors reconcile immediately.
        // ClientSsfUpdate is a transient sync signal and is not persisted as an audit event.
        let event = Event {
            id: rauthy_common::utils::new_store_id(),
            timestamp: Timestamp::now().as_second(),
            level: EventLevel::Info,
            typ: EventType::ClientSsfUpdate,
            ip: None,
            data: None,
            text: Some(client_id.to_string()),
        };
        DB::hql().notify(&event).await?;
        Self::sync_local_streams(client_id).await
    }

    /// Refreshes the local actor and waits until the new receiver snapshot is active.
    pub async fn sync_local_streams(client_id: &str) -> Result<Option<SsfStream>, ErrorResponse> {
        let channels = Self::channels();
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

    pub async fn retry_offline(client_id: &str) -> Result<RetryState, ErrorResponse> {
        let channels = Self::channels();
        // Acquire a distributed lock to serialize retry operations for this stream.
        // The lock is held for the duration of the stream re-read and actor refresh.
        let lock_key = format!("ssf-retry:{client_id}");
        let _lock = DB::hql().lock(lock_key).await?;

        // The stream must be re-read after acquiring the distributed lock. A notification may
        // have changed receiver state while waiting for the lock.
        let stream = SsfStream::find_for_client(client_id)
            .await?
            .ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::NotFound,
                    format!("SSF stream for client {client_id} does not exist"),
                )
            })?;
        let (response_tx, response_rx) = flume::bounded(1);
        channels
            .requests
            .send_async(SsfRequest::RetryClient {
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
        emission_rx: flume::Receiver<SsfEmitRequest>,
    ) {
        let (delivery_tx, delivery_rx) = flume::unbounded();
        let mut state = ActorState::new(delivery_tx);
        if let Err(err) = state.reconcile(false).await {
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
                                    .find(|stream| stream.client_id == client_id)
                                    .cloned()
                            });
                            if let Some(ack) = ack
                                && let Err(err) = ack.send_async(result).await
                            {
                                error!(?err, "Error acknowledging SSF stream reconciliation");
                            }
                        }
                    }
                }
                req = emission_rx.recv_async() => {
                    let Ok(req) = req else {
                        break;
                    };
                    let SsfEmitRequest { target, event, tx } = req;
                    let result = state.emit_event(target, event).await;
                    if let Err(err) = tx.send_async(result).await {
                        error!(?err, "Error acknowledging SSF event emission");
                    }
                }
                req = request_rx.recv_async() => {
                    let Ok(req) = req else {
                        break;
                    };
                    match req {
                        SsfRequest::EmitRaw { input, tx } => {
                            let result = state.emit_raw_event(input).await;
                            if let Err(err) = tx.send_async(result).await {
                                error!(?err, "Error acknowledging raw SSF event emission");
                            }
                        }
                        SsfRequest::ActorState { client_id, tx } => {
                            if let Err(err) = tx.send_async(state.for_client(&client_id)).await {
                                error!(?err, "Error acknowledging SSF actor state query");
                            }
                        }
                        SsfRequest::RetryClient { client_id, tx } => {
                            let result = if let Err(err) =
                                state.refresh_client_streams(&client_id).await
                            {
                                Err(err)
                            } else {
                                state.reconcile(true).await
                            };
                            if let Err(err) = &result {
                                error!(?err, "SSF client stream retry failed");
                            }
                            if let Err(err) = tx.send_async(result).await {
                                error!(?err, "Error acknowledging SSF client stream retry");
                            }
                        }
                    }
                }
                result = delivery_rx.recv_async() => {
                    let Ok(result) = result else {
                        break;
                    };
                    state.handle_delivery_result(result);
                }
                _ = interval.tick() => {
                    if let Err(err) = state.reconcile(false).await {
                        error!(?err, "Periodic SSF stream reconciliation failed");
                    }
                }
            }
        }
        state.running = false;
    }
}

#[derive(Clone, Copy)]
enum DeliveryFailureKind {
    Permanent,
    Transient,
}

async fn deliver_push(event: SsfEvent, stream: SsfStream) -> SsfDeliveryResult {
    match deliver_push_inner(&event, &stream).await {
        Ok(Some(result)) => result,
        Ok(None) => SsfDeliveryResult {
            event,
            network: None,
            error: None,
        },
        Err(err) => SsfDeliveryResult {
            event,
            network: None,
            error: Some(err.message.to_string()),
        },
    }
}

async fn deliver_push_inner(
    event: &SsfEvent,
    stream: &SsfStream,
) -> Result<Option<SsfDeliveryResult>, ErrorResponse> {
    let lock_key = format!("ssf-delivery:{}", event.jti);
    let _lock = DB::hql().lock(lock_key).await?;
    let Some(current) = SsfEvent::find_by_jti(&event.jti).await? else {
        return Ok(None);
    };
    if current.delivery_status != SsfDeliveryStatus::Pending
        || (current.ack_mask & current.expected_mask) == current.expected_mask
    {
        return Ok(Some(SsfDeliveryResult {
            event: current,
            network: None,
            error: None,
        }));
    }
    let Some(token) = current.set_token.clone() else {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("SSF event {} has no signed SET", current.jti),
        ));
    };

    let mut network = SsfNetworkRequest {
        client_id: current.client_id.clone(),
        jti: current.jti.clone(),
        url: stream.push_uri.clone(),
        status: None,
        error: None,
    };
    let authorization = HeaderValue::from_str(&format!("Bearer {}", stream.credentials))
        .map_err(|_| ErrorResponse::bad_request("invalid SSF push authorization header"))?;
    let result = ssf_push_client()
        .post(&stream.push_uri, token, authorization)
        .await;
    match result {
        Ok(status) if (200..300).contains(&status) => {
            network.status = Some(status);
            let bit = 1_i64 << stream.slot;
            let acked = SsfEvent::ack_push(&current.jti, bit).await?;
            Ok(Some(SsfDeliveryResult {
                event: acked,
                network: Some(network),
                error: None,
            }))
        }
        Ok(status) => {
            network.status = Some(status);
            let kind = if (400..500).contains(&status) {
                DeliveryFailureKind::Permanent
            } else {
                DeliveryFailureKind::Transient
            };
            let message = format!("SSF push receiver returned HTTP {status}");
            network.error = Some(message.clone());
            let failed = record_push_failure(&current, kind, message.clone()).await?;
            Ok(Some(SsfDeliveryResult {
                event: failed,
                network: Some(network),
                error: Some(message),
            }))
        }
        Err(err) => {
            let message = err.message.to_string();
            network.error = Some(message.clone());
            let failed =
                record_push_failure(&current, DeliveryFailureKind::Transient, message.clone())
                    .await?;
            Ok(Some(SsfDeliveryResult {
                event: failed,
                network: Some(network),
                error: Some(message),
            }))
        }
    }
}

async fn record_push_failure(
    event: &SsfEvent,
    kind: DeliveryFailureKind,
    message: String,
) -> Result<SsfEvent, ErrorResponse> {
    let failure = if matches!(kind, DeliveryFailureKind::Permanent)
        || event.delivery_attempts.saturating_add(1) >= MAX_DELIVERY_ATTEMPTS
    {
        SsfDeliveryFailure::Drop
    } else {
        let exponent = event.delivery_attempts.clamp(0, 8) as u32;
        let base = RauthyConfig::get().vars.ssf.retry_interval;
        let delay = base.saturating_mul(1_u32 << exponent).min(MAX_RETRY_DELAY);
        let delay = i64::try_from(delay.as_secs()).unwrap_or(i64::MAX);
        SsfDeliveryFailure::Retry {
            next_attempt_at: Timestamp::now().as_second().saturating_add(delay),
        }
    };
    SsfEvent::record_delivery_failure(&event.jti, failure, message).await
}
