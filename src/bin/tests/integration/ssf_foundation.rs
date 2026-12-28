//! SSF foundation flows for the single stream owned by each client.

use crate::common::{
    TestClient, TestClientSetup, create_test_client, delete_test_client, get_auth_headers,
    get_backend_url, get_client, put_client, update_request,
};
use crate::expect_status;
use rauthy_api_types::clients::{ClientResponse, SsfStreamRequestResponse};
use rauthy_api_types::oidc::GrantType;
use rauthy_common::utils::new_store_id;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Method, Response};
use serde_json::{Value, json};
use std::error::Error;
use tokio::fs;

const SINGLE_STREAM_MASK: i64 = 1;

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

fn stream_config(push_uri: &str, is_push: bool, credentials: &str) -> SsfStreamRequestResponse {
    SsfStreamRequestResponse {
        push_uri: push_uri.to_string(),
        is_push,
        credentials: credentials.to_string(),
    }
}

async fn ssf_request(
    http: &reqwest::Client,
    headers: &HeaderMap,
    method: Method,
    path: &str,
    payload: Option<&Value>,
) -> Result<Response, Box<dyn Error>> {
    let mut request = http
        .request(method, format!("{}/ssf/{path}", get_backend_url()))
        .headers(headers.clone());
    if let Some(payload) = payload {
        request = request.json(payload);
    }
    Ok(request.send().await?)
}

async fn admin_json(
    http: &reqwest::Client,
    admin: &HeaderMap,
    method: Method,
    path: &str,
    payload: Option<&Value>,
) -> Result<Value, Box<dyn Error>> {
    let res = ssf_request(http, admin, method.clone(), path, payload).await?;
    let res = expect_status!(res, 200, format!("SSF {method} {path}"));
    Ok(res.json().await?)
}

fn client_headers(client: &TestClient) -> Result<HeaderMap, Box<dyn Error>> {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {}", client.secret))?,
    );
    Ok(headers)
}

async fn post_dev_push(
    http: &reqwest::Client,
    client: &TestClient,
    payload: &str,
) -> Result<Response, Box<dyn Error>> {
    Ok(http
        .post(dev_push_url(&client.id))
        .headers(client_headers(client)?)
        .header(CONTENT_TYPE, "application/secevent+jwt")
        .body(payload.to_string())
        .send()
        .await?)
}

async fn client_json(
    http: &reqwest::Client,
    client: &TestClient,
    method: Method,
    path: &str,
    payload: Option<&Value>,
) -> Result<Value, Box<dyn Error>> {
    let headers = client_headers(client)?;
    let res = ssf_request(http, &headers, method.clone(), path, payload).await?;
    let res = expect_status!(res, 200, format!("client SSF {method} {path}"));
    Ok(res.json().await?)
}

async fn dev_json(
    http: &reqwest::Client,
    admin: &HeaderMap,
    typ: &str,
    payload: &Value,
) -> Result<Value, Box<dyn Error>> {
    let res = http
        .post(format!("{}/dev/{typ}", get_backend_url()))
        .headers(admin.clone())
        .json(payload)
        .send()
        .await?;
    let res = expect_status!(res, 200, format!("dev handler {typ}"));
    Ok(res.json().await?)
}

async fn client_dev_json(
    http: &reqwest::Client,
    admin: &HeaderMap,
    typ: &str,
    client_id: &str,
) -> Result<Value, Box<dyn Error>> {
    dev_json(http, admin, typ, &json!({ "client_id": client_id })).await
}

async fn configure_stream(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client: &TestClient,
    ssf: Option<SsfStreamRequestResponse>,
) -> Result<ClientResponse, Box<dyn Error>> {
    let current = get_client(admin, &client.id).await?;
    let mut request = update_request(current);
    request.ssf = ssf;
    put_client(http, admin, &client.id, &request).await
}

async fn create_stream(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client: &TestClient,
    is_push: bool,
) -> Result<ClientResponse, Box<dyn Error>> {
    let push_uri = format!("https://push.example.com/{}", client.id);
    configure_stream(
        http,
        admin,
        client,
        Some(stream_config(
            &push_uri,
            is_push,
            "encrypted-test-credentials",
        )),
    )
    .await
}

async fn emit_event(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
    payload: &str,
    jti: &str,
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

async fn event_state(
    http: &reqwest::Client,
    admin: &HeaderMap,
    jti: &str,
) -> Result<Value, Box<dyn Error>> {
    admin_json(http, admin, Method::GET, &format!("events/{jti}"), None).await
}

async fn cleanup(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client: &TestClient,
) -> Result<(), Box<dyn Error>> {
    configure_stream(http, admin, client, None).await?;
    delete_test_client(&client.id).await
}

fn new_jti(prefix: &str) -> String {
    format!("ssf-{prefix}-{}", new_store_id()).to_lowercase()
}

fn dev_push_url(client_id: &str) -> String {
    format!("{}/dev/ssf_push?client_id={client_id}", get_backend_url())
}

fn push_target_file(client_id: &str) -> String {
    format!("tests/test_data/ssf_push_{client_id}.jsonl")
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
async fn test_single_stream_poll_flow() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF single poll").await?;
    let response = create_stream(&http, &admin, &client, false).await?;
    let stream = response.ssf.as_ref().expect("stream configuration");
    assert_eq!(
        stream.push_uri,
        format!("https://push.example.com/{}", client.id)
    );
    assert!(!stream.is_push);
    assert_eq!(stream.credentials, "encrypted-test-credentials");

    let jti = new_jti("poll");
    let event = emit_event(&http, &admin, &client.id, "poll payload", &jti).await?;
    assert_eq!(field_str(&event, "jti"), jti.as_str(), "{event}");
    assert_eq!(field_str(&event, "payload"), "poll payload", "{event}");
    assert_eq!(
        field_i64(&event, "expected_mask"),
        SINGLE_STREAM_MASK,
        "{event}"
    );
    assert_eq!(field_i64(&event, "ack_mask"), 0, "{event}");
    assert_eq!(event["cluster_trigger"].as_bool(), Some(false), "{event}");

    let poll_path = format!("poll/{}", client.id);
    let unauthorized = http
        .get(format!("{}/ssf/{poll_path}", get_backend_url()))
        .send()
        .await?;
    expect_status!(unauthorized, 401, "poll without client authentication");
    let wrong_client = TestClient {
        id: client.id.clone(),
        secret: "wrong-secret".to_string(),
    };
    let wrong_headers = client_headers(&wrong_client)?;
    let wrong_secret = ssf_request(&http, &wrong_headers, Method::GET, &poll_path, None).await?;
    expect_status!(wrong_secret, 401, "poll with wrong client secret");

    let events = client_json(&http, &client, Method::GET, &poll_path, None).await?;
    assert!(
        events.as_array().is_some_and(|items| items
            .iter()
            .any(|item| item["jti"].as_str() == Some(jti.as_str()))),
        "poll did not return the pending event: {events}"
    );

    let pending = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(!contains_jti(&pending, "deleted", &jti), "{pending}");
    assert!(contains_jti(&pending, "remaining", &jti), "{pending}");

    let ack_path = format!("poll/{}/ack", client.id);
    let ack_payload = json!({ "jti": jti });
    let (first_ack, second_ack) = tokio::join!(
        client_json(&http, &client, Method::POST, &ack_path, Some(&ack_payload),),
        client_json(&http, &client, Method::POST, &ack_path, Some(&ack_payload),)
    );
    for acked in [first_ack?, second_ack?] {
        assert_eq!(
            field_i64(&acked, "ack_mask") & SINGLE_STREAM_MASK,
            SINGLE_STREAM_MASK,
            "{acked}"
        );
        assert_eq!(acked["fully_acked"].as_bool(), Some(true), "{acked}");
    }

    let events = client_json(&http, &client, Method::GET, &poll_path, None).await?;
    assert!(
        !events.as_array().is_some_and(|items| items
            .iter()
            .any(|item| item["jti"].as_str() == Some(jti.as_str()))),
        "acknowledged event remained pollable: {events}"
    );
    let swept = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(contains_jti(&swept, "deleted", &jti), "{swept}");
    assert!(!contains_jti(&swept, "remaining", &jti), "{swept}");

    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_atomic_client_update_preserves_stream_and_event_state() -> Result<(), Box<dyn Error>>
{
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF atomic update").await?;
    create_stream(&http, &admin, &client, false).await?;
    let before = client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    let created_at = field_i64(&before["receiver"], "created_at");
    let jti = new_jti("atomic");
    emit_event(&http, &admin, &client.id, "before update", &jti).await?;
    let ack_path = format!("poll/{}/ack", client.id);
    client_json(
        &http,
        &client,
        Method::POST,
        &ack_path,
        Some(&json!({ "jti": jti })),
    )
    .await?;

    let current = get_client(&admin, &client.id).await?;
    let mut update = update_request(current);
    update.ssf = Some(stream_config(
        "https://push.example.com/updated",
        true,
        "updated-test-credentials",
    ));
    let updated = put_client(&http, &admin, &client.id, &update).await?;
    let stream = updated.ssf.as_ref().expect("updated stream configuration");
    assert_eq!(stream.push_uri, "https://push.example.com/updated");
    assert!(stream.is_push);
    assert_eq!(stream.credentials, "updated-test-credentials");

    let after = client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    assert_eq!(
        field_i64(&after["receiver"], "created_at"),
        created_at,
        "{after}"
    );
    let persisted = event_state(&http, &admin, &jti).await?;
    assert_eq!(
        field_i64(&persisted, "expected_mask"),
        SINGLE_STREAM_MASK,
        "{persisted}"
    );
    assert_eq!(
        field_i64(&persisted, "ack_mask"),
        SINGLE_STREAM_MASK,
        "{persisted}"
    );
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_stream_disable_cleanup_and_recreate() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF delete cleanup").await?;
    create_stream(&http, &admin, &client, false).await?;
    let old_jti = new_jti("deleted-stream");
    emit_event(&http, &admin, &client.id, "old payload", &old_jti).await?;

    let disabled = configure_stream(&http, &admin, &client, None).await?;
    assert!(disabled.ssf.is_none(), "{disabled:?}");
    let persisted = event_state(&http, &admin, &old_jti).await?;
    assert_eq!(field_i64(&persisted, "expected_mask"), 0, "{persisted}");
    assert_eq!(field_i64(&persisted, "ack_mask"), 0, "{persisted}");
    assert_eq!(
        persisted["fully_acked"].as_bool(),
        Some(true),
        "{persisted}"
    );
    let swept = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(contains_jti(&swept, "deleted", &old_jti), "{swept}");

    create_stream(&http, &admin, &client, false).await?;
    let new_jti = new_jti("recreated-stream");
    let new_event = emit_event(&http, &admin, &client.id, "new payload", &new_jti).await?;
    assert_eq!(
        field_i64(&new_event, "expected_mask"),
        SINGLE_STREAM_MASK,
        "{new_event}"
    );
    assert_eq!(field_i64(&new_event, "ack_mask"), 0, "{new_event}");
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_dev_push_receiver_and_retry() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF dev push receiver").await?;
    let push_url = dev_push_url(&client.id);
    let response = configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(&push_url, true, &client.secret)),
    )
    .await?;
    let stream = response.ssf.as_ref().expect("push stream");
    assert!(stream.is_push);
    assert_eq!(stream.push_uri, push_url);

    let target_file = push_target_file(&client.id);
    let _ = fs::remove_file(&target_file).await;
    let payload = "diagnostic-push-payload";
    let res = post_dev_push(&http, &client, payload).await?;
    expect_status!(res, 200, "DEV SSF push receiver");

    let wrong_client = TestClient {
        id: client.id.clone(),
        secret: "wrong-secret".to_string(),
    };
    let res = post_dev_push(&http, &wrong_client, "must-not-be-written").await?;
    expect_status!(res, 401, "DEV SSF push with wrong client secret");

    let contents = fs::read_to_string(&target_file).await?;
    let records = contents
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(
        field_str(&records[0], "client_id"),
        client.id.as_str(),
        "{records:?}"
    );
    assert_eq!(
        field_str(&records[0], "content_type"),
        "application/secevent+jwt",
        "{records:?}"
    );
    assert_eq!(field_str(&records[0], "payload"), payload, "{records:?}");
    assert!(field_i64(&records[0], "received_at") > 0, "{records:?}");
    assert!(records[0].get("authorization").is_none(), "{records:?}");

    let retry = client_dev_json(&http, &admin, "ssf_retry", &client.id).await?;
    assert_eq!(retry["stream_refreshed"].as_bool(), Some(true), "{retry}");
    assert_eq!(
        field_str(&retry["stream"], "client_id"),
        client.id.as_str(),
        "{retry}"
    );
    assert_eq!(retry["retry_interval"].as_i64(), Some(30), "{retry}");

    cleanup(&http, &admin, &client).await?;
    fs::remove_file(target_file).await?;
    Ok(())
}

#[tokio::test]
async fn test_cluster_sync_tracks_single_receiver() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF cluster sync").await?;
    let initial = client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    assert!(initial["receiver"].is_null(), "{initial}");

    create_stream(&http, &admin, &client, false).await?;
    let synced = client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    assert_eq!(
        field_str(&synced["receiver"], "client_id"),
        client.id.as_str(),
        "{synced}"
    );
    assert_eq!(field_i64(&synced["receiver"], "slot"), 0, "{synced}");
    let actor = client_dev_json(&http, &admin, "ssf_actor", &client.id).await?;
    assert_eq!(
        actor["receivers"].as_array().map(Vec::len),
        Some(1),
        "{actor}"
    );

    configure_stream(&http, &admin, &client, None).await?;
    let synced = client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    assert!(synced["receiver"].is_null(), "{synced}");
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_enabled_actor_without_streams_has_no_receivers() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF no streams").await?;
    let actor = client_dev_json(&http, &admin, "ssf_actor", &client.id).await?;
    assert_eq!(actor["running"].as_bool(), Some(true), "{actor}");
    assert!(
        actor["receivers"].as_array().is_some_and(Vec::is_empty),
        "actor without streams has receivers: {actor}"
    );
    assert!(
        actor["events"].as_array().is_some_and(Vec::is_empty),
        "actor without streams has events: {actor}"
    );
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_client_delete_cleans_up_ssf_rows() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF client delete").await?;
    create_stream(&http, &admin, &client, false).await?;
    let jti = new_jti("client-delete");
    emit_event(&http, &admin, &client.id, "payload", &jti).await?;
    delete_test_client(&client.id).await?;

    let res = http
        .get(format!("{}/clients/{}", get_backend_url(), client.id))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 404, "client after deletion");
    let res = http
        .get(format!("{}/ssf/events/{jti}", get_backend_url()))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 404, "event after client deletion");
    client_dev_json(&http, &admin, "ssf_sync_streams", &client.id).await?;
    Ok(())
}

#[tokio::test]
async fn test_existing_events_api_remains_unchanged() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    existing_events(&admin).await?;
    let client = new_client("SSF existing events").await?;
    create_stream(&http, &admin, &client, false).await?;
    let jti = new_jti("existing-events");
    emit_event(&http, &admin, &client.id, "SSF payload", &jti).await?;

    let events = existing_events(&admin).await?;
    assert!(
        !events.iter().any(|event| {
            event["text"].as_str() == Some(jti.as_str())
                || event["data"].as_str() == Some(jti.as_str())
        }),
        "SSF event leaked into the existing events API: {events:?}"
    );
    cleanup(&http, &admin, &client).await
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
