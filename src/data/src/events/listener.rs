use crate::database::DB;
use crate::entity::ssf::event::SsfEvent;
use crate::entity::ssf::stream::SsfStream;
use crate::events::event::{Event, EventLevel, EventType};
use crate::events::notifier::EventNotifier;
use crate::rauthy_config::RauthyConfig;
use actix_sse as sse;
use rauthy_common::constants::EVENTS_LATEST_LIMIT;
use rauthy_error::ErrorResponse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time;
use tracing::{debug, error, info};

#[derive(Debug, Clone)]
pub enum SsfActorMsg {
    Event {
        event: SsfEvent,
    },
    SyncStreams {
        client_id: String,
        ack: Option<flume::Sender<Result<Option<SsfStream>, ErrorResponse>>>,
    },
}

static SSF_ACTOR_TX: OnceLock<flume::Sender<SsfActorMsg>> = OnceLock::new();

pub fn init_ssf_actor(tx: flume::Sender<SsfActorMsg>) {
    if SSF_ACTOR_TX.set(tx).is_err() {
        panic!("SSF actor channel was initialized twice");
    }
}

#[derive(Debug, Clone)]
pub enum EventRouterMsg {
    Event(Event),
    ClientReg {
        client_id: String,
        ip: String,
        user_id: Option<String>,
        api_key_name: Option<String>,
        tx: mpsc::Sender<sse::Event>,
        latest: Option<u16>,
        level: EventLevel,
    },
}

/// A single registered SSE client connection. The router keeps one entry per live connection,
/// keyed by the random `client_id` from [`EventRouterMsg::ClientReg`].
struct SseClient {
    ip: String,
    user_id: Option<String>,
    api_key_name: Option<String>,
    level: i16,
    tx: mpsc::Sender<sse::Event>,
}

pub struct EventListener;

impl EventListener {
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn listen(
        tx_router: flume::Sender<EventRouterMsg>,
        rx_router: flume::Receiver<EventRouterMsg>,
        rx_event: flume::Receiver<Event>,
    ) -> Result<(), ErrorResponse> {
        debug!("EventListener::listen has been started");

        tokio::spawn(Self::router(rx_router));
        tokio::spawn(Self::cluster_listener(tx_router));

        while let Ok(event) = rx_event.recv_async().await {
            tokio::spawn(Self::handle_event(event));
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn handle_event(event: Event) {
        // insert into DB
        if event.level.value() >= RauthyConfig::get().vars.events.persist_level.value() {
            while let Err(err) = event.insert().await {
                error!(?err, "Inserting Event into Database");
                time::sleep(Duration::from_secs(1)).await;
            }
        }

        // notify raft members
        let mut fails = 0;
        while let Err(err) = DB::hql().notify(&event).await {
            error!(?err, "Hiqlite::notify()");

            if fails > 10 {
                break;
            }
            fails += 1;
            time::sleep(Duration::from_secs(1)).await;
        }

        // send notification
        while let Err(err) = EventNotifier::send(&event).await {
            error!(?err, "Sending Event Notification");
            time::sleep(Duration::from_secs(1)).await;
        }
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn cluster_listener(tx: flume::Sender<EventRouterMsg>) {
        debug!("EventListener::cluster_listener has been started");

        while let Ok(event) = DB::hql().listen::<Event>().await {
            if event.typ == EventType::ClientSsfUpdate
                && let (Some(actor_tx), Some(client_id)) = (SSF_ACTOR_TX.get(), event.text.clone())
            {
                let actor_msg = SsfActorMsg::SyncStreams {
                    client_id,
                    ack: None,
                };
                if let Err(err) = actor_tx.send_async(actor_msg).await {
                    error!(?err, "Error forwarding SSF stream sync to actor");
                }
            }

            if let Err(err) = tx.send_async(EventRouterMsg::Event(event)).await {
                error!(?err, "Error forwarding Hiqlite notification internally");
            }
        }

        info!("cluster_listener exiting");
    }

    /// The router that will listen to Events coming in via Hiqlite and listen for Client
    /// Registrations via SSE endpoint. It will serialize incoming Events to SSE payload in JSON
    /// format and forward them to all registered clients.
    #[tracing::instrument(level = "debug", skip_all)]
    async fn router(rx: flume::Receiver<EventRouterMsg>) {
        debug!("EventListener::router has been started");

        // keyed by a random per-connection client id, since multiple SSE connections can share
        // the same remote IP (e.g. multiple browser tabs) and must not replace each other
        let mut clients: BTreeMap<String, SseClient> = BTreeMap::new();
        let mut ids_to_remove = Vec::with_capacity(2);

        let mut event_ids: BTreeSet<String> = BTreeSet::new();
        let mut events = Event::find_latest(i64::from(EVENTS_LATEST_LIMIT))
            .await
            .unwrap_or_default()
            .into_iter()
            .rev()
            .map(|e| {
                event_ids.insert(e.id.clone());
                (
                    e.level.value(),
                    e.id.clone(),
                    sse::Event::Data(sse::Data::new(e.as_json())),
                )
            })
            .collect::<VecDeque<(i16, String, sse::Event)>>();

        while let Ok(msg) = rx.recv_async().await {
            match msg {
                EventRouterMsg::Event(event) => {
                    debug!(?event, "received new event in EventListener::router");

                    if event_ids.contains(&event.id) {
                        debug!("Duplicate event ID in router: {}", event.id);
                        continue;
                    }

                    // pre-compute the payload
                    // the incoming data is already in JSON format
                    let sse_payload =
                        sse::Event::Data(sse::Data::new(serde_json::to_string(&event).unwrap()));
                    let event_level_value = event.level.value();

                    // send payload to all clients
                    for (client_id, client) in &clients {
                        if client.level > event_level_value {
                            // skip the event if the client does not want to receive its level
                            continue;
                        }

                        if let Ok(tx_res) = time::timeout(
                            Duration::from_secs(5),
                            client.tx.send(sse_payload.clone()),
                        )
                        .await
                        {
                            if let Err(err) = tx_res {
                                error!(
                                    ?client_id,
                                    ?client.ip,
                                    ?client.user_id,
                                    ?client.api_key_name,
                                    ?err,
                                    "sending event to client from event listener - removing \
                                    client",
                                );
                                ids_to_remove.push(client_id.clone());
                            }
                        } else {
                            error!(
                                ?client_id,
                                ?client.ip,
                                ?client.user_id,
                                ?client.api_key_name,
                                "Timeout reached sending event to client - removing client",
                            );
                            ids_to_remove.push(client_id.clone());
                        }
                    }

                    // keep current events max size and push payload
                    if events.len() > EVENTS_LATEST_LIMIT as usize
                        && let Some((_, id, _)) = events.pop_front()
                    {
                        event_ids.remove(&id);
                    }
                    events.push_back((event_level_value, event.id.clone(), sse_payload));
                    event_ids.insert(event.id);

                    while let Some(id) = ids_to_remove.pop() {
                        clients.remove(&id);
                    }
                }

                EventRouterMsg::ClientReg {
                    client_id,
                    ip,
                    user_id,
                    api_key_name,
                    tx,
                    latest,
                    level,
                } => {
                    info!(
                        ?client_id,
                        ?ip,
                        ?user_id,
                        ?api_key_name,
                        "New client registered for the event listener",
                    );
                    let client_level_val = level.value();

                    let mut is_err = false;
                    if let Some(latest) = latest {
                        let latest = latest as usize;

                        let events_filtered = events
                            .iter()
                            .filter(|(level, _id, _payload)| *level >= client_level_val)
                            .map(|(_level, _id, payload)| payload)
                            .collect::<Vec<&sse::Event>>();

                        let evt_len = events_filtered.len();
                        let skip = evt_len.saturating_sub(latest);

                        for event in events_filtered.iter().skip(skip) {
                            if let Ok(tx_res) =
                                time::timeout(Duration::from_secs(5), tx.send((*event).clone()))
                                    .await
                            {
                                if let Err(err) = tx_res {
                                    error!(
                                        ?ip,
                                        ?user_id,
                                        ?api_key_name,
                                        ?err,
                                        "sending latest event to client after ClientReg - \
                                        removing client",
                                    );
                                    is_err = true;
                                    break;
                                }
                            } else {
                                error!(
                                    ?ip,
                                    ?user_id,
                                    ?api_key_name,
                                    "Timeout reached sending latest events to client - \
                                    removing client",
                                );
                                is_err = true;
                                break;
                            }
                        }
                    }

                    if !is_err {
                        clients.insert(
                            client_id,
                            SseClient {
                                ip,
                                user_id,
                                api_key_name,
                                level: client_level_val,
                                tx,
                            },
                        );
                    }
                }
            }
        }

        panic!("tx for EventRouterMsg has been closed - this should never happen!");
    }
}
