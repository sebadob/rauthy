//! Dev-only SSF foundation flows. Each test owns a client and cleans up its streams and events.

use crate::common::{
    TestClient, TestClientSetup, create_test_client, delete_test_client, get_auth_headers,
    get_backend_url,
};
use crate::expect_status;
use rauthy_api_types::oidc::GrantType;
use rauthy_common::utils::new_store_id;
use reqwest::Response;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::error::Error;
use std::time::Duration;

const MAX_STREAM_SLOT: i64 = 62;

async fn new_client(name: &str) -> Result<TestClient, Box<dyn Error>> {
    create_test_client(&TestClientSetup {
        name: name.to_string(),
        flows: vec![GrantType::Password],
        redirect_uri: "http://localhost:8080/callback".to_string(),
        post_logout_redirect_uris: Vec::new(),
        backchannel_logout_uri: None,
    })
    .await
}

async fn dev_response(
    http: &reqwest::Client,
    admin: &HeaderMap,
    typ: &str,
    payload: &Value,
) -> Result<Response, Box<dyn Error>> {
    Ok(http
        .post(format!("{}/dev/{typ}", get_backend_url()))
        .headers(admin.clone())
        .json(payload)
        .send()
        .await?)
}

async fn dev_json(
    http: &reqwest::Client,
    admin: &HeaderMap,
    typ: &str,
    payload: &Value,
) -> Result<Value, Box<dyn Error>> {
    let res = dev_response(http, admin, typ, payload).await?;
    let res = expect_status!(res, 200, format!("dev handler {typ}"));
    Ok(res.json().await?)
}

async fn expect_dev_error(
    http: &reqwest::Client,
    admin: &HeaderMap,
    typ: &str,
    payload: &Value,
    context: &str,
) -> Result<(), Box<dyn Error>> {
    let res = dev_response(http, admin, typ, payload).await?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    assert!(
        !status.is_success(),
        "expected {context} to fail, got {status}: {body}"
    );
    Ok(())
}

async fn create_stream(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
    is_push: bool,
    slot: Option<i64>,
) -> Result<Value, Box<dyn Error>> {
    dev_json(
        http,
        admin,
        "ssf_create_stream",
        &json!({
            "client_id": client_id,
            "push_uri": format!("https://push.example.com/{client_id}"),
            "is_push": is_push,
            "credentials": "encrypted-test-credentials",
            "slot": slot,
        }),
    )
    .await
}

async fn emit_event(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
    payload: &str,
    jti: Option<&str>,
) -> Result<Value, Box<dyn Error>> {
    dev_json(
        http,
        admin,
        "ssf_emit",
        &json!({
            "client_id": client_id,
            "payload": payload,
            "jti": jti,
        }),
    )
    .await
}

async fn poll_ack(
    http: &reqwest::Client,
    admin: &HeaderMap,
    jti: &str,
    slot: i64,
) -> Result<Value, Box<dyn Error>> {
    dev_json(
        http,
        admin,
        "ssf_poll_ack",
        &json!({ "jti": jti, "slot": slot }),
    )
    .await
}

async fn event_state(
    http: &reqwest::Client,
    admin: &HeaderMap,
    jti: &str,
) -> Result<Value, Box<dyn Error>> {
    dev_json(http, admin, "ssf_state", &json!({ "jti": jti })).await
}

async fn actor_state(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
) -> Result<Value, Box<dyn Error>> {
    dev_json(http, admin, "ssf_actor", &json!({ "client_id": client_id })).await
}

async fn cleanup_streams(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
    slots: &[i64],
) -> Result<(), Box<dyn Error>> {
    for slot in slots {
        dev_json(
            http,
            admin,
            "ssf_delete_stream",
            &json!({ "client_id": client_id, "slot": slot }),
        )
        .await?;
    }
    dev_json(http, admin, "ssf_sweep", &json!({ "client_id": client_id })).await?;
    delete_test_client(client_id).await?;
    Ok(())
}

fn new_jti(prefix: &str) -> String {
    format!("ssf-{prefix}-{}", new_store_id()).to_lowercase()
}

fn field_i64(value: &Value, field: &str) -> i64 {
    value[field]
        .as_i64()
        .unwrap_or_else(|| panic!("missing integer {field} in {value}"))
}

fn field_str<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .unwrap_or_else(|| panic!("missing string {field} in {value}"))
}

fn mask(slots: &[i64]) -> i64 {
    slots
        .iter()
        .fold(0_i64, |mask, slot| mask | (1_i64 << *slot))
}

fn contains_jti(value: &Value, field: &str, jti: &str) -> bool {
    value[field].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|item| item.as_str() == Some(jti) || item["jti"].as_str() == Some(jti))
    })
}

async fn existing_events(admin: &HeaderMap) -> Result<Vec<Value>, Box<dyn Error>> {
    let res = reqwest::Client::new()
        .post(format!("{}/events", get_backend_url()))
        .headers(admin.clone())
        .json(&json!({
            "from": 1_719_784_800,
            "until": null,
            "level": "info",
            "typ": null,
        }))
        .send()
        .await?;
    let res = expect_status!(res, 200, "existing events API");
    Ok(res.json().await?)
}

#[tokio::test]
async fn test_dev_only_handlers_drive_ssf_flows() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF basic flows").await?;
    let stream = create_stream(&http, &admin, &client.id, false, None).await?;
    let slot = field_i64(&stream, "slot");
    assert!((0..=MAX_STREAM_SLOT).contains(&slot), "invalid slot {slot}");
    assert_eq!(
        field_str(&stream, "client_id"),
        client.id.as_str(),
        "{stream}"
    );
    assert_eq!(stream["is_push"].as_bool(), Some(false), "{stream}");
    assert_eq!(
        field_str(&stream, "credentials"),
        "encrypted-test-credentials",
        "{stream}"
    );
    assert!(
        field_str(&stream, "push_uri").starts_with("https://push.example.com/"),
        "{stream}"
    );

    let jti = new_jti("basic");
    let event = emit_event(
        &http,
        &admin,
        &client.id,
        "basic payload",
        Some(jti.as_str()),
    )
    .await?;
    assert_eq!(field_str(&event, "jti"), jti.as_str(), "{event}");
    assert_eq!(field_str(&event, "payload"), "basic payload", "{event}");
    assert!(field_i64(&event, "created_at") > 0, "{event}");
    let expected = field_i64(&event, "expected_mask");
    assert_eq!(expected, mask(&[slot]), "{event}");
    assert!(field_i64(&event, "ack_mask") >= 0, "{event}");

    let acked = poll_ack(&http, &admin, &jti, slot).await?;
    assert_eq!(
        field_i64(&acked, "ack_mask") & mask(&[slot]),
        mask(&[slot]),
        "{acked}"
    );
    assert_eq!(acked["fully_acked"].as_bool(), Some(true), "{acked}");

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_insertion_error_propagates_without_local_trigger() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF insertion error").await?;
    let stream = create_stream(&http, &admin, &client.id, false, None).await?;
    let slot = field_i64(&stream, "slot");
    let jti = new_jti("duplicate");
    emit_event(&http, &admin, &client.id, "first", Some(jti.as_str())).await?;

    expect_dev_error(
        &http,
        &admin,
        "ssf_emit",
        &json!({
            "client_id": client.id,
            "payload": "duplicate",
            "jti": jti,
        }),
        "duplicate jti insertion",
    )
    .await?;
    let actor = actor_state(&http, &admin, &client.id).await?;
    let triggers = actor["local_triggers"]
        .as_array()
        .unwrap_or_else(|| panic!("missing local trigger log in {actor}"));
    assert_eq!(
        triggers.len(),
        1,
        "a failed insert must not send another local trigger: {actor}"
    );

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_event_trigger_stays_on_local_actor() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF local triggers").await?;
    let stream = create_stream(&http, &admin, &client.id, false, None).await?;
    let slot = field_i64(&stream, "slot");
    let jti = new_jti("local");
    let event = emit_event(
        &http,
        &admin,
        &client.id,
        "local payload",
        Some(jti.as_str()),
    )
    .await?;
    assert_eq!(event["cluster_trigger"].as_bool(), Some(false), "{event}");

    let actor = actor_state(&http, &admin, &client.id).await?;
    assert!(
        actor["local_triggers"]
            .as_array()
            .is_some_and(|triggers| triggers
                .iter()
                .any(|trigger| trigger["jti"].as_str() == Some(jti.as_str()))),
        "local actor did not receive the trigger: {actor}"
    );

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_event_persistence_and_expected_mask_snapshot() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF mask snapshot").await?;
    let first = create_stream(&http, &admin, &client.id, false, None).await?;
    let first_slot = field_i64(&first, "slot");
    let first_jti = new_jti("snapshot-first");
    let first_event = emit_event(
        &http,
        &admin,
        &client.id,
        "first payload",
        Some(first_jti.as_str()),
    )
    .await?;

    let second = create_stream(&http, &admin, &client.id, false, None).await?;
    let second_slot = field_i64(&second, "slot");
    let persisted = event_state(&http, &admin, &first_jti).await?;
    assert_eq!(
        field_str(&persisted, "jti"),
        first_jti.as_str(),
        "{persisted}"
    );
    assert_eq!(
        field_str(&persisted, "payload"),
        "first payload",
        "{persisted}"
    );
    assert!(field_i64(&persisted, "created_at") > 0, "{persisted}");
    assert_eq!(
        field_i64(&persisted, "expected_mask"),
        mask(&[first_slot]),
        "a later stream changed the existing event snapshot: {persisted}"
    );
    assert_ne!(first_slot, second_slot, "stream slots must be unique");

    let second_jti = new_jti("snapshot-second");
    let second_event = emit_event(
        &http,
        &admin,
        &client.id,
        "second payload",
        Some(second_jti.as_str()),
    )
    .await?;
    assert_ne!(
        field_str(&first_event, "jti"),
        field_str(&second_event, "jti")
    );
    assert_eq!(
        field_i64(&second_event, "expected_mask"),
        mask(&[first_slot, second_slot]),
        "new emission must include both eligible streams: {second_event}"
    );

    cleanup_streams(&http, &admin, &client.id, &[first_slot, second_slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_stream_slot_bounds() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF slot bounds").await?;
    let upper = create_stream(&http, &admin, &client.id, false, Some(MAX_STREAM_SLOT)).await?;
    assert_eq!(field_i64(&upper, "slot"), MAX_STREAM_SLOT, "{upper}");

    expect_dev_error(
        &http,
        &admin,
        "ssf_create_stream",
        &json!({
            "client_id": client.id,
            "push_uri": "https://push.example.com/too-large",
            "is_push": false,
            "credentials": "encrypted-test-credentials",
            "slot": MAX_STREAM_SLOT + 1,
        }),
        "slot 63",
    )
    .await?;
    expect_dev_error(
        &http,
        &admin,
        "ssf_create_stream",
        &json!({
            "client_id": client.id,
            "push_uri": "https://push.example.com/negative",
            "is_push": false,
            "credentials": "encrypted-test-credentials",
            "slot": -1,
        }),
        "negative slot",
    )
    .await?;

    let automatic = create_stream(&http, &admin, &client.id, false, None).await?;
    let automatic_slot = field_i64(&automatic, "slot");
    assert!(
        (0..=MAX_STREAM_SLOT).contains(&automatic_slot),
        "automatic slot outside signed mask range: {automatic}"
    );

    cleanup_streams(
        &http,
        &admin,
        &client.id,
        &[MAX_STREAM_SLOT, automatic_slot],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn test_concurrent_and_out_of_order_poll_acks() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF concurrent acks").await?;
    let first = create_stream(&http, &admin, &client.id, false, None).await?;
    let second = create_stream(&http, &admin, &client.id, false, None).await?;
    let third = create_stream(&http, &admin, &client.id, false, None).await?;
    let first_slot = field_i64(&first, "slot");
    let second_slot = field_i64(&second, "slot");
    let third_slot = field_i64(&third, "slot");
    let jti = new_jti("acks");
    let event = emit_event(&http, &admin, &client.id, "ack payload", Some(jti.as_str())).await?;
    let expected = field_i64(&event, "expected_mask");
    assert_eq!(
        expected,
        mask(&[first_slot, second_slot, third_slot]),
        "{event}"
    );

    let later = create_stream(&http, &admin, &client.id, false, None).await?;
    let later_slot = field_i64(&later, "slot");
    let wrong_ack = dev_response(
        &http,
        &admin,
        "ssf_poll_ack",
        &json!({ "jti": jti, "slot": later_slot }),
    )
    .await?;
    let _ = wrong_ack.text().await?;
    let after_wrong = event_state(&http, &admin, &jti).await?;
    assert_eq!(
        field_i64(&after_wrong, "ack_mask") & mask(&[later_slot]),
        0,
        "a stream outside the expected snapshot was acked: {after_wrong}"
    );

    poll_ack(&http, &admin, &jti, third_slot).await?;
    let hole = event_state(&http, &admin, &jti).await?;
    assert_eq!(field_i64(&hole, "ack_mask"), mask(&[third_slot]), "{hole}");
    assert_eq!(hole["fully_acked"].as_bool(), Some(false), "{hole}");

    let (first_ack, second_ack) = tokio::join!(
        poll_ack(&http, &admin, &jti, first_slot),
        poll_ack(&http, &admin, &jti, second_slot)
    );
    first_ack?;
    second_ack?;
    let complete = event_state(&http, &admin, &jti).await?;
    assert_eq!(field_i64(&complete, "ack_mask"), expected, "{complete}");
    assert_eq!(complete["fully_acked"].as_bool(), Some(true), "{complete}");

    cleanup_streams(
        &http,
        &admin,
        &client.id,
        &[first_slot, second_slot, third_slot, later_slot],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn test_sweeper_deletes_only_fully_acked_events() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF sweeper").await?;
    let first = create_stream(&http, &admin, &client.id, false, None).await?;
    let second = create_stream(&http, &admin, &client.id, false, None).await?;
    let first_slot = field_i64(&first, "slot");
    let second_slot = field_i64(&second, "slot");
    let jti = new_jti("sweep");
    emit_event(
        &http,
        &admin,
        &client.id,
        "sweep payload",
        Some(jti.as_str()),
    )
    .await?;

    poll_ack(&http, &admin, &jti, first_slot).await?;
    let partial = dev_json(
        &http,
        &admin,
        "ssf_sweep",
        &json!({ "client_id": client.id }),
    )
    .await?;
    assert!(!contains_jti(&partial, "deleted", &jti), "{partial}");
    assert!(contains_jti(&partial, "remaining", &jti), "{partial}");

    poll_ack(&http, &admin, &jti, second_slot).await?;
    let complete = dev_json(
        &http,
        &admin,
        "ssf_sweep",
        &json!({ "client_id": client.id }),
    )
    .await?;
    assert!(contains_jti(&complete, "deleted", &jti), "{complete}");
    assert!(!contains_jti(&complete, "remaining", &jti), "{complete}");

    cleanup_streams(&http, &admin, &client.id, &[first_slot, second_slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_dummy_delivery_acks_without_network() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF dummy delivery").await?;
    let stream = create_stream(&http, &admin, &client.id, true, None).await?;
    let slot = field_i64(&stream, "slot");
    let jti = new_jti("dummy");
    let event = emit_event(
        &http,
        &admin,
        &client.id,
        "dummy payload",
        Some(jti.as_str()),
    )
    .await?;
    let expected = field_i64(&event, "expected_mask");

    let mut actor = actor_state(&http, &admin, &client.id).await?;
    let mut dummy_acked = false;
    for _ in 0..50 {
        let event = actor["events"].as_array().and_then(|events| {
            events
                .iter()
                .find(|event| event["jti"].as_str() == Some(jti.as_str()))
                .cloned()
        });
        if let Some(event) = event
            && field_i64(&event, "ack_mask") == expected
        {
            dummy_acked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        actor = actor_state(&http, &admin, &client.id).await?;
    }
    assert!(
        dummy_acked,
        "dummy delivery did not advance all expected bits: {actor}"
    );
    assert_eq!(actor["running"].as_bool(), Some(true), "{actor}");
    assert!(
        actor["network_requests"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "dummy delivery made a network request: {actor}"
    );
    assert!(
        actor["dummy_logs"].as_array().is_some_and(|logs| {
            logs.iter().any(|log| {
                log["jti"].as_str() == Some(jti.as_str()) && log["success"].as_bool() == Some(true)
            })
        }),
        "dummy delivery did not log success: {actor}"
    );

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_stream_deletion_and_slot_reuse() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF slot reuse").await?;
    let stream = create_stream(&http, &admin, &client.id, false, None).await?;
    let slot = field_i64(&stream, "slot");
    let old_jti = new_jti("deleted-stream");
    emit_event(
        &http,
        &admin,
        &client.id,
        "old payload",
        Some(old_jti.as_str()),
    )
    .await?;

    dev_json(
        &http,
        &admin,
        "ssf_delete_stream",
        &json!({ "client_id": client.id, "slot": slot }),
    )
    .await?;
    let deleted = event_state(&http, &admin, &old_jti).await?;
    assert_eq!(
        field_i64(&deleted, "expected_mask") & mask(&[slot]),
        0,
        "{deleted}"
    );
    assert_eq!(
        field_i64(&deleted, "ack_mask") & mask(&[slot]),
        0,
        "{deleted}"
    );
    assert_eq!(deleted["fully_acked"].as_bool(), Some(true), "{deleted}");
    let swept = dev_json(
        &http,
        &admin,
        "ssf_sweep",
        &json!({ "client_id": client.id }),
    )
    .await?;
    assert!(contains_jti(&swept, "deleted", &old_jti), "{swept}");

    let reused = create_stream(&http, &admin, &client.id, false, Some(slot)).await?;
    assert_eq!(field_i64(&reused, "slot"), slot, "{reused}");
    let new_jti = new_jti("reused-stream");
    let new_event = emit_event(
        &http,
        &admin,
        &client.id,
        "new payload",
        Some(new_jti.as_str()),
    )
    .await?;
    assert_eq!(
        field_i64(&new_event, "expected_mask"),
        mask(&[slot]),
        "{new_event}"
    );
    assert_eq!(
        field_i64(&new_event, "ack_mask") & mask(&[slot]),
        0,
        "{new_event}"
    );

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_offline_retry_uses_lock_and_fresh_stream_state() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF offline retry").await?;
    let stream = dev_json(
        &http,
        &admin,
        "ssf_create_stream",
        &json!({
            "client_id": client.id,
            "push_uri": "http://127.0.0.1:1/unreachable",
            "is_push": true,
            "credentials": "encrypted-test-credentials",
            "slot": null,
        }),
    )
    .await?;
    let slot = field_i64(&stream, "slot");
    let jti = new_jti("retry");
    emit_event(
        &http,
        &admin,
        &client.id,
        "retry payload",
        Some(jti.as_str()),
    )
    .await?;

    let retry = dev_json(
        &http,
        &admin,
        "ssf_retry",
        &json!({ "client_id": client.id, "slot": slot }),
    )
    .await?;
    assert_eq!(retry["stream_refreshed"].as_bool(), Some(true), "{retry}");
    assert_eq!(
        field_str(&retry["stream"], "client_id"),
        client.id.as_str(),
        "{retry}"
    );

    cleanup_streams(&http, &admin, &client.id, &[slot]).await?;
    Ok(())
}

#[tokio::test]
async fn test_stream_change_syncs_local_actor() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF cluster sync").await?;
    let stream = create_stream(&http, &admin, &client.id, false, None).await?;
    let slot = field_i64(&stream, "slot");

    let synced = dev_json(
        &http,
        &admin,
        "ssf_sync_streams",
        &json!({ "client_id": client.id }),
    )
    .await?;
    let receivers = synced["receivers"]
        .as_array()
        .unwrap_or_else(|| panic!("missing receivers for local node: {synced}"));
    assert!(
        receivers
            .iter()
            .any(|receiver| field_i64(receiver, "slot") == slot),
        "local actor did not synchronize the new stream: {synced}"
    );

    dev_json(
        &http,
        &admin,
        "ssf_delete_stream",
        &json!({ "client_id": client.id, "slot": slot }),
    )
    .await?;
    let synced = dev_json(
        &http,
        &admin,
        "ssf_sync_streams",
        &json!({ "client_id": client.id }),
    )
    .await?;
    let receivers = synced["receivers"]
        .as_array()
        .unwrap_or_else(|| panic!("missing receivers for local node: {synced}"));
    assert!(
        !receivers
            .iter()
            .any(|receiver| field_i64(receiver, "slot") == slot),
        "local actor retained a deleted stream: {synced}"
    );

    cleanup_streams(&http, &admin, &client.id, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn test_enabled_actor_without_streams_has_no_receivers() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF no streams").await?;
    let actor = actor_state(&http, &admin, &client.id).await?;
    assert_eq!(actor["running"].as_bool(), Some(true), "{actor}");
    assert!(
        actor["receivers"].as_array().is_some_and(Vec::is_empty),
        "actor without streams has receivers: {actor}"
    );
    assert!(
        actor["events"].as_array().is_some_and(Vec::is_empty),
        "actor without streams has events: {actor}"
    );

    cleanup_streams(&http, &admin, &client.id, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn test_existing_events_api_remains_unchanged() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    existing_events(&admin).await?;
    let client = new_client("SSF existing events").await?;
    let jti = new_jti("existing-events");
    emit_event(&http, &admin, &client.id, "SSF payload", Some(jti.as_str())).await?;

    let events = existing_events(&admin).await?;
    assert!(
        !events.iter().any(|event| {
            event["text"].as_str() == Some(jti.as_str())
                || event["data"].as_str() == Some(jti.as_str())
        }),
        "SSF event leaked into the existing events API: {events:?}"
    );

    cleanup_streams(&http, &admin, &client.id, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn test_ssf_config_interval_defaults() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let config = dev_json(&http, &admin, "ssf_config", &json!({})).await?;
    assert_eq!(config["enable"].as_bool(), Some(true), "{config}");
    assert_eq!(config["sweep_interval"].as_i64(), Some(600), "{config}");
    assert_eq!(config["retry_interval"].as_i64(), Some(30), "{config}");
    Ok(())
}
