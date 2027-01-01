//! SSF foundation and delivery flows for the single stream owned by each client.

use crate::common::{
    TestClient, TestClientSetup, create_test_client, delete_test_client, get_auth_headers,
    get_backend_url, get_client, put_client, update_request,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::clients::{ClientResponse, SsfStreamRequestResponse};
use rauthy_api_types::groups::GroupRequest;
use rauthy_api_types::oidc::{GrantType, TokenRequest};
use rauthy_api_types::roles::RoleRequest;
use rauthy_api_types::users::{NewUserRequest, UserResponse};
use rauthy_common::language::Language;
use rauthy_common::utils::{base64_url_no_pad_decode, new_store_id};
use rauthy_service::token_set::TokenSet;
use reqwest::header::{AUTHORIZATION, CONTENT_LANGUAGE, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Method, Response};
use serde_json::{Value, json};
use std::error::Error;
use std::time::Duration;
use tokio::{fs, time};

const SINGLE_STREAM_MASK: i64 = 1;
const ACTOR_POLL_ATTEMPTS: usize = 100;
const ACTOR_POLL_DELAY: Duration = Duration::from_millis(100);
const SESSION_REVOKED: &str = "https://schemas.openid.net/secevent/caep/event-type/session-revoked";
const TOKEN_CLAIMS_CHANGE: &str =
    "https://schemas.openid.net/secevent/caep/event-type/token-claims-change";

async fn new_client(name: &str) -> Result<TestClient, Box<dyn Error>> {
    create_test_client(&TestClientSetup {
        name: name.to_string(),
        flows: vec![GrantType::Password, GrantType::ClientCredentials],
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

fn bearer_headers(token: &str) -> Result<HeaderMap, Box<dyn Error>> {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}"))?,
    );
    Ok(headers)
}

async fn client_credentials_headers(
    http: &reqwest::Client,
    client: &TestClient,
) -> Result<HeaderMap, Box<dyn Error>> {
    let res = http
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&TokenRequest {
            grant_type: GrantType::ClientCredentials,
            client_id: Some(client.id.clone()),
            client_secret: Some(client.secret.clone()),
            ..Default::default()
        })
        .send()
        .await?;
    let res = expect_status!(res, 200, "client_credentials token for SSF poll");
    let tokens = res.json::<TokenSet>().await?;
    bearer_headers(&tokens.access_token)
}

async fn post_dev_push(
    http: &reqwest::Client,
    client_id: &str,
    credentials: &str,
    payload: &str,
) -> Result<Response, Box<dyn Error>> {
    Ok(http
        .post(dev_push_url(client_id))
        .headers(bearer_headers(credentials)?)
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
    let headers = client_credentials_headers(http, client).await?;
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
    subject: &str,
    jti: &str,
) -> Result<Value, Box<dyn Error>> {
    let set = json!({
        "iss": get_backend_url(),
        "jti": jti,
        "iat": 0,
        "aud": client_id,
        "sub_id": { "format": "opaque", "id": subject },
        "events": { SESSION_REVOKED: {} }
    });
    dev_json(
        http,
        admin,
        "ssf_emit",
        &json!({
            "client_id": client_id,
            "payload": set.to_string(),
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

fn decode_set(token: &str) -> Result<(Value, Value), Box<dyn Error>> {
    let mut split = token.split('.');
    let (Some(header), Some(claims), Some(signature), None) =
        (split.next(), split.next(), split.next(), split.next())
    else {
        return Err("invalid SET token format".into());
    };
    if signature.is_empty() {
        return Err("empty SET signature".into());
    }
    let header_bytes = base64_url_no_pad_decode(header)
        .map_err(|err| format!("SET header decoding failed: {err:?}"))?;
    let claims_bytes = base64_url_no_pad_decode(claims)
        .map_err(|err| format!("SET claims decoding failed: {err:?}"))?;
    let header = serde_json::from_slice(&header_bytes)?;
    let claims = serde_json::from_slice(&claims_bytes)?;
    Ok((header, claims))
}

fn is_set_for_jti(value: &Value, jti: &str) -> bool {
    value
        .as_str()
        .and_then(|token| decode_set(token).ok())
        .is_some_and(|(_, claims)| claims["jti"] == jti)
}

async fn wait_for_event<F>(
    http: &reqwest::Client,
    admin: &HeaderMap,
    jti: &str,
    predicate: F,
) -> Result<Value, Box<dyn Error>>
where
    F: Fn(&Value) -> bool,
{
    for _ in 0..ACTOR_POLL_ATTEMPTS {
        let event = event_state(http, admin, jti).await?;
        if predicate(&event) {
            return Ok(event);
        }
        time::sleep(ACTOR_POLL_DELAY).await;
    }
    panic!("SSF event {jti} did not reach the expected state")
}

async fn wait_for_actor<F>(
    http: &reqwest::Client,
    admin: &HeaderMap,
    client_id: &str,
    predicate: F,
) -> Result<Value, Box<dyn Error>>
where
    F: Fn(&Value) -> bool,
{
    for _ in 0..ACTOR_POLL_ATTEMPTS {
        let actor = client_dev_json(http, admin, "ssf_actor", client_id).await?;
        if predicate(&actor) {
            return Ok(actor);
        }
        time::sleep(ACTOR_POLL_DELAY).await;
    }
    panic!("SSF actor state for {client_id} did not reach the expected state")
}

async fn read_push_records(client_id: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let contents = match fs::read_to_string(push_target_file(client_id)).await {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    Ok(contents
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?)
}

async fn wait_for_push_records(
    client_id: &str,
    count: usize,
) -> Result<Vec<Value>, Box<dyn Error>> {
    for _ in 0..ACTOR_POLL_ATTEMPTS {
        let records = read_push_records(client_id).await?;
        if records.len() >= count {
            return Ok(records);
        }
        time::sleep(ACTOR_POLL_DELAY).await;
    }
    panic!("SSF DEV receiver did not record {count} pushes for {client_id}")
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
    assert!(stream.push_uri.is_empty(), "poll push_uri must be cleared");
    assert!(!stream.is_push);
    assert!(
        stream.credentials.is_empty(),
        "poll credentials must be cleared"
    );

    let jti = new_jti("poll");
    let event = emit_event(&http, &admin, &client.id, "poll payload", &jti).await?;
    assert_eq!(field_str(&event, "jti"), jti.as_str(), "{event}");
    let stored: Value = serde_json::from_str(field_str(&event, "payload"))?;
    assert_eq!(stored["sub_id"]["id"], "poll payload", "{stored}");
    assert_eq!(field_str(&event, "delivery_status"), "pending", "{event}");
    assert_eq!(
        field_i64(&event, "expected_mask"),
        SINGLE_STREAM_MASK,
        "{event}"
    );
    assert_eq!(field_i64(&event, "ack_mask"), 0, "{event}");
    assert_eq!(event["cluster_trigger"].as_bool(), Some(false), "{event}");
    wait_for_event(&http, &admin, &jti, |event| event["set_token"].is_string()).await?;

    let poll_path = format!("poll/{}", client.id);
    let unauthorized = http
        .get(format!("{}/ssf/{poll_path}", get_backend_url()))
        .send()
        .await?;
    expect_status!(unauthorized, 401, "poll without client authentication");
    let wrong_headers = bearer_headers("wrong-secret")?;
    let wrong_secret = ssf_request(&http, &wrong_headers, Method::GET, &poll_path, None).await?;
    expect_status!(wrong_secret, 401, "poll with an invalid client token");

    let other = new_client("SSF other poll client").await?;
    let wrong_headers = client_credentials_headers(&http, &other).await?;
    let wrong_client = ssf_request(&http, &wrong_headers, Method::GET, &poll_path, None).await?;
    expect_status!(wrong_client, 401, "poll with a token for another client");
    delete_test_client(&other.id).await?;

    let events = client_json(&http, &client, Method::GET, &poll_path, None).await?;
    let tokens = events.as_array().expect("poll token array");
    let token = tokens
        .iter()
        .find(|value| is_set_for_jti(value, &jti))
        .expect("own SET in poll response")
        .as_str()
        .expect("signed SET token");
    let (header, claims) = decode_set(token)?;
    assert_eq!(header["typ"], "secevent+jwt", "{header}");
    assert_eq!(claims["jti"], jti.as_str(), "{claims}");
    assert_eq!(claims["aud"], client.id.as_str(), "{claims}");
    assert!(claims.get("sub").is_none(), "{claims}");
    assert!(claims.get("exp").is_none(), "{claims}");

    let polled = client_json(
        &http,
        &client,
        Method::POST,
        &poll_path,
        Some(&json!({ "returnImmediately": true })),
    )
    .await?;
    assert!(polled["sets"][jti.as_str()].is_string(), "{polled}");
    assert_eq!(polled["moreAvailable"].as_bool(), Some(false), "{polled}");

    let pending = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(!contains_jti(&pending, "deleted", &jti), "{pending}");
    assert!(contains_jti(&pending, "remaining", &jti), "{pending}");

    let ack_path = format!("poll/{}/ack", client.id);
    let ack_payload = json!({ "jti": jti });
    let (first_ack, second_ack) = tokio::join!(
        client_json(&http, &client, Method::POST, &ack_path, Some(&ack_payload)),
        client_json(&http, &client, Method::POST, &ack_path, Some(&ack_payload))
    );
    for acked in [first_ack?, second_ack?] {
        assert_eq!(
            field_i64(&acked, "ack_mask") & SINGLE_STREAM_MASK,
            SINGLE_STREAM_MASK,
            "{acked}"
        );
        assert_eq!(acked["fully_acked"].as_bool(), Some(true), "{acked}");
        assert_eq!(field_str(&acked, "delivery_status"), "delivered", "{acked}");
    }

    let acked = client_json(
        &http,
        &client,
        Method::POST,
        &poll_path,
        Some(&json!({ "ack": [jti], "returnImmediately": true })),
    )
    .await?;
    assert!(acked["sets"].get(jti.as_str()).is_none(), "{acked}");

    let events = client_json(&http, &client, Method::GET, &poll_path, None).await?;
    assert!(
        events
            .as_array()
            .is_some_and(|tokens| { tokens.iter().all(|value| !is_set_for_jti(value, &jti)) }),
        "{events}"
    );
    let swept = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(contains_jti(&swept, "deleted", &jti), "{swept}");
    assert!(!contains_jti(&swept, "remaining", &jti), "{swept}");

    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_membership_change_events_use_current_snapshots() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let client = new_client("SSF membership snapshots").await?;
    let _stream = create_stream(&http, &admin, &client, false).await?;

    let suffix = new_store_id();
    let group_name = format!("ssf-group-{suffix}");
    let group_name_upd = format!("{group_name}-upd");
    let role_name = format!("ssf-role-{suffix}");
    let role_name_upd = format!("{role_name}-upd");

    let res = http
        .post(format!("{backend_url}/groups"))
        .headers(admin.clone())
        .json(&GroupRequest {
            group: group_name.clone(),
            meta: None,
        })
        .send()
        .await?;
    let group: Value = expect_status!(res, 200, "create group").json().await?;
    let group_id = field_str(&group, "id").to_string();

    let res = http
        .post(format!("{backend_url}/roles"))
        .headers(admin.clone())
        .json(&RoleRequest {
            role: role_name.clone(),
            meta: None,
        })
        .send()
        .await?;
    let role: Value = expect_status!(res, 200, "create role").json().await?;
    let role_id = field_str(&role, "id").to_string();

    let mut user_ids = Vec::with_capacity(2);
    for index in 0..2 {
        let res = http
            .post(format!("{backend_url}/users"))
            .headers(admin.clone())
            .json(&NewUserRequest {
                given_name: Some(format!("SSF{index}")),
                family_name: Some("Membership".to_string()),
                email: format!("ssf-membership-{index}-{suffix}@localhost.de"),
                preferred_username: None,
                language: Language::En,
                roles: vec![role_name.clone()],
                groups: Some(vec![group_name.clone()]),
                user_expires: None,
                tz: None,
            })
            .send()
            .await?;
        let user: Value = expect_status!(res, 200, format!("create user {index}"))
            .json()
            .await?;
        user_ids.push(field_str(&user, "id").to_string());
    }

    let res = http
        .put(format!("{backend_url}/groups/{group_id}"))
        .headers(admin.clone())
        .json(&GroupRequest {
            group: group_name_upd.clone(),
            meta: None,
        })
        .send()
        .await?;
    expect_status!(res, 200, "rename group");

    let res = http
        .put(format!("{backend_url}/roles/{role_id}"))
        .headers(admin.clone())
        .json(&RoleRequest {
            role: role_name_upd.clone(),
            meta: None,
        })
        .send()
        .await?;
    expect_status!(res, 200, "rename role");

    let res = http
        .delete(format!("{backend_url}/groups/{group_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200, "delete group");

    let res = http
        .delete(format!("{backend_url}/roles/{role_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200, "delete role");

    let events = client_json(
        &http,
        &client,
        Method::GET,
        &format!("poll/{}", client.id),
        None,
    )
    .await?;
    let expected = [
        (TOKEN_CLAIMS_CHANGE, "groups", json!([group_name_upd])),
        (TOKEN_CLAIMS_CHANGE, "roles", json!([role_name_upd])),
        (TOKEN_CLAIMS_CHANGE, "groups", json!([])),
        (TOKEN_CLAIMS_CHANGE, "roles", json!([])),
    ];
    let mut found = vec![[false; 4]; user_ids.len()];
    for token in events.as_array().expect("poll token array") {
        let token = token.as_str().expect("signed SET token");
        let (_, claims) = decode_set(token)?;
        let Some(user_index) = user_ids
            .iter()
            .position(|id| claims["sub_id"]["sub"].as_str() == Some(id.as_str()))
        else {
            continue;
        };
        for (index, (event_type, claim, expected_value)) in expected.iter().enumerate() {
            let Some(actual) = claims["events"]
                .get(*event_type)
                .and_then(|event| event["claims"].get(*claim))
            else {
                continue;
            };
            if actual == expected_value {
                found[user_index][index] = true;
            }
        }
    }
    assert!(
        found.iter().flatten().all(|found| *found),
        "missing membership events: {found:?} in {events}"
    );

    for user_id in &user_ids {
        let res = http
            .get(format!("{backend_url}/users/{user_id}"))
            .headers(admin.clone())
            .send()
            .await?;
        let user = expect_status_json!(res, 200, UserResponse);
        assert!(user.groups.is_none(), "groups not empty for {}", user.id);
        assert!(user.roles.is_empty(), "roles not empty for {}", user.id);

        let res = http
            .delete(format!("{backend_url}/users/{user_id}"))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 204, format!("delete user {user_id}"));
    }
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_ssf_discovery() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let backend_url = get_backend_url();
    let origin = backend_url
        .strip_suffix("/auth/v1")
        .expect("test backend URL has API prefix");
    let mut discovery = None;
    for path in [
        "/.well-known/ssf-configuration",
        "/auth/v1/.well-known/ssf-configuration",
    ] {
        let res = http.get(format!("{origin}{path}")).send().await?;
        let res = expect_status!(res, 200, format!("SSF discovery {path}"));
        assert_eq!(
            res.headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json"),
            "{path}"
        );
        let body: Value = res.json().await?;
        assert_eq!(body["spec_version"], "1_0", "{body}");
        assert_eq!(
            body["delivery_methods_supported"],
            json!(["urn:ietf:rfc:8935", "urn:ietf:rfc:8936"]),
            "{body}"
        );
        assert_eq!(body["default_subjects"], "ALL", "{body}");
        assert_eq!(
            body["critical_subject_members"],
            json!(["user", "device", "session", "application"]),
            "{body}"
        );
        assert!(
            body["jwks_uri"]
                .as_str()
                .is_some_and(|uri| uri.ends_with("/oidc/certs")),
            "{body}"
        );
        for field in [
            "configuration_endpoint",
            "status_endpoint",
            "add_subject_endpoint",
            "remove_subject_endpoint",
            "verification_endpoint",
        ] {
            assert!(
                body.get(field).is_none(),
                "{field} must not be advertised: {body}"
            );
        }
        discovery = Some(body);
    }
    let discovery = discovery.expect("discovery response");

    let admin = get_auth_headers().await?;
    let client = new_client("SSF discovery").await?;
    create_stream(&http, &admin, &client, false).await?;
    let jti = new_jti("discovery");
    emit_event(&http, &admin, &client.id, "discovery subject", &jti).await?;
    wait_for_event(&http, &admin, &jti, |event| event["set_token"].is_string()).await?;
    let events = client_json(
        &http,
        &client,
        Method::GET,
        &format!("poll/{}", client.id),
        None,
    )
    .await?;
    let token = events
        .as_array()
        .expect("poll token array")
        .iter()
        .find(|value| is_set_for_jti(value, &jti))
        .expect("own SET in poll response")
        .as_str()
        .expect("signed SET token");
    let (_, claims) = decode_set(token)?;
    assert_eq!(claims["iss"], discovery["issuer"], "{claims}");
    assert_eq!(claims["aud"], client.id.as_str(), "{claims}");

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
    wait_for_event(&http, &admin, &jti, |event| event["set_token"].is_string()).await?;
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
    assert_eq!(field_str(&persisted, "delivery_status"), "delivered");
    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_stream_config_validation_and_blank_poll_fields() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF stream validation").await?;
    let push_uri = format!("https://push.example.com/{}", client.id);
    configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(&push_uri, true, "push-credentials")),
    )
    .await?;
    let actor = client_dev_json(&http, &admin, "ssf_actor", &client.id).await?;
    assert_eq!(
        actor["receivers"].as_array().map(Vec::len),
        Some(1),
        "actor must refresh before the client update returns: {actor}"
    );

    for invalid in [
        stream_config("", true, "push-credentials"),
        stream_config(&push_uri, true, ""),
    ] {
        let current = get_client(&admin, &client.id).await?;
        let mut request = update_request(current);
        request.ssf = Some(invalid);
        let res = http
            .put(format!("{}/clients/{}", get_backend_url(), client.id))
            .headers(admin.clone())
            .json(&request)
            .send()
            .await?;
        expect_status!(res, 400, "invalid SSF push configuration");
    }

    let current = get_client(&admin, &client.id).await?;
    let stream = current
        .ssf
        .as_ref()
        .expect("stream survives validation errors");
    assert_eq!(stream.push_uri, push_uri);
    assert_eq!(stream.credentials, "push-credentials");

    let response =
        configure_stream(&http, &admin, &client, Some(stream_config("", false, ""))).await?;
    let stream = response.ssf.as_ref().expect("blank poll stream");
    assert!(!stream.is_push);
    assert!(stream.push_uri.is_empty());
    assert!(stream.credentials.is_empty());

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
    assert_eq!(field_str(&persisted, "delivery_status"), "dropped");
    assert_eq!(persisted["fully_acked"].as_bool(), Some(false));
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
async fn test_dev_push_receiver_authentication() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF dev push receiver").await?;
    let push_url = dev_push_url(&client.id);
    let credentials = "dev-push-credentials";
    let response = configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(&push_url, true, credentials)),
    )
    .await?;
    let stream = response.ssf.as_ref().expect("push stream");
    assert!(stream.is_push);
    assert_eq!(stream.push_uri, push_url);

    let target_file = push_target_file(&client.id);
    let _ = fs::remove_file(&target_file).await;
    let payload = "diagnostic-push-payload";
    let res = post_dev_push(&http, &client.id, credentials, payload).await?;
    expect_status!(res, 202, "DEV SSF push receiver");

    let res = post_dev_push(&http, &client.id, "wrong-secret", "must-not-be-written").await?;
    expect_status!(res, 401, "DEV SSF push with wrong push credentials");
    let res = post_dev_push(&http, &client.id, &client.secret, "must-not-be-written").await?;
    expect_status!(res, 401, "DEV SSF push must not use the client secret");

    let records = read_push_records(&client.id).await?;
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

    cleanup(&http, &admin, &client).await?;
    fs::remove_file(target_file).await?;
    Ok(())
}

#[tokio::test]
async fn test_push_delivery_and_retry() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF push delivery").await?;
    let credentials = "push-delivery-credentials";
    configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(
            "http://127.0.0.1:1/unreachable",
            true,
            credentials,
        )),
    )
    .await?;
    let target_file = push_target_file(&client.id);
    let _ = fs::remove_file(&target_file).await;

    let jti = new_jti("push-retry");
    emit_event(&http, &admin, &client.id, "push subject", &jti).await?;
    let failed = wait_for_event(&http, &admin, &jti, |event| {
        field_i64(event, "delivery_attempts") >= 1 && field_i64(event, "ack_mask") == 0
    })
    .await?;
    assert_eq!(field_str(&failed, "delivery_status"), "pending");
    let token = field_str(&failed, "set_token").to_string();
    wait_for_actor(&http, &admin, &client.id, |actor| {
        actor["network_requests"]
            .as_array()
            .is_some_and(|requests| !requests.is_empty())
    })
    .await?;

    let push_url = dev_push_url(&client.id);
    configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(&push_url, true, credentials)),
    )
    .await?;
    let retry = client_dev_json(&http, &admin, "ssf_retry", &client.id).await?;
    assert_eq!(retry["stream_refreshed"].as_bool(), Some(true), "{retry}");
    assert_eq!(retry["retry_interval"].as_i64(), Some(30), "{retry}");

    let records = wait_for_push_records(&client.id, 1).await?;
    let delivered_token = field_str(&records[0], "payload");
    assert_eq!(delivered_token, token, "retry changed the signed SET");
    let (header, claims) = decode_set(delivered_token)?;
    assert_eq!(header["typ"], "secevent+jwt", "{header}");
    assert_eq!(claims["jti"], jti.as_str(), "{claims}");
    assert_eq!(claims["aud"], client.id.as_str(), "{claims}");
    assert_eq!(claims["sub_id"]["id"], "push subject", "{claims}");

    let delivered = wait_for_event(&http, &admin, &jti, |event| {
        field_str(event, "delivery_status") == "delivered"
            && field_i64(event, "ack_mask") == SINGLE_STREAM_MASK
    })
    .await?;
    assert_eq!(field_str(&delivered, "set_token"), token);
    assert_eq!(field_i64(&delivered, "next_attempt_at"), 0);
    assert!(delivered["last_error"].is_null());
    let actor = client_dev_json(&http, &admin, "ssf_actor", &client.id).await?;
    assert!(
        actor["network_requests"]
            .as_array()
            .is_some_and(|requests| {
                requests.len() >= 2
                    && requests.iter().any(|request| {
                        request["jti"].as_str() == Some(jti.as_str())
                            && request["status"].as_u64() == Some(202)
                    })
            }),
        "missing successful push request: {actor}"
    );

    cleanup(&http, &admin, &client).await?;
    fs::remove_file(target_file).await?;
    Ok(())
}

#[tokio::test]
async fn test_push_permanent_failure_drops_event() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF push permanent failure").await?;
    let missing_client = format!("missing-{}", new_store_id());
    let push_url = format!(
        "{}/dev/ssf_push?client_id={missing_client}",
        get_backend_url()
    );
    configure_stream(
        &http,
        &admin,
        &client,
        Some(stream_config(&push_url, true, "push-credentials")),
    )
    .await?;
    let target_file = push_target_file(&client.id);
    let _ = fs::remove_file(&target_file).await;

    let jti = new_jti("push-permanent");
    emit_event(&http, &admin, &client.id, "permanent subject", &jti).await?;
    let dropped = wait_for_event(&http, &admin, &jti, |event| {
        field_str(event, "delivery_status") == "dropped"
    })
    .await?;
    assert_eq!(field_i64(&dropped, "delivery_attempts"), 1, "{dropped}");
    assert_eq!(dropped["fully_acked"].as_bool(), Some(false), "{dropped}");
    assert!(read_push_records(&client.id).await?.is_empty());
    let swept = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(contains_jti(&swept, "deleted", &jti), "{swept}");

    cleanup(&http, &admin, &client).await
}

#[tokio::test]
async fn test_poll_set_errors_drop_event() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let client = new_client("SSF poll errors").await?;
    create_stream(&http, &admin, &client, false).await?;
    let jti = new_jti("poll-error");
    emit_event(&http, &admin, &client.id, "error subject", &jti).await?;
    wait_for_event(&http, &admin, &jti, |event| event["set_token"].is_string()).await?;

    let mut errors = serde_json::Map::new();
    errors.insert(
        jti.clone(),
        json!({ "err": "invalid_key", "description": "bad signature" }),
    );
    let mut headers = client_credentials_headers(&http, &client).await?;
    headers.insert(CONTENT_LANGUAGE, HeaderValue::from_static("en-US"));
    let res = ssf_request(
        &http,
        &headers,
        Method::POST,
        &format!("poll/{}", client.id),
        Some(&json!({
            "setErrs": errors,
            "returnImmediately": true
        })),
    )
    .await?;
    expect_status!(res, 200, "poll setErrs");

    let dropped = wait_for_event(&http, &admin, &jti, |event| {
        field_str(event, "delivery_status") == "dropped"
    })
    .await?;
    assert!(field_str(&dropped, "last_error").contains("invalid_key"));
    assert_eq!(dropped["fully_acked"].as_bool(), Some(false));
    let swept = client_dev_json(&http, &admin, "ssf_sweep", &client.id).await?;
    assert!(contains_jti(&swept, "deleted", &jti), "{swept}");
    cleanup(&http, &admin, &client).await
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
    let actor = client_dev_json(&http, &admin, "ssf_actor", &client.id).await?;
    assert!(
        actor["receivers"].as_array().is_some_and(Vec::is_empty),
        "client delete must remove the local receiver: {actor}"
    );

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
    assert_eq!(config["session_events"].as_bool(), Some(false), "{config}");
    assert_eq!(config["sweep_interval"].as_i64(), Some(600), "{config}");
    assert_eq!(config["retry_interval"].as_i64(), Some(30), "{config}");
    Ok(())
}
