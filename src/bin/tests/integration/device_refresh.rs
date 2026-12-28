//! A device flow's token chain stays bound to its device through every refresh: every access
//! token and every rotated refresh token carries the device's `did`, the rotated token is stored
//! as a device refresh token again, the device's expiries follow the chain, and revoking the
//! device ends it.
//!
//! A device may name itself on the device authorization request. The approval page shows that
//! name, and the device is created under it.

use crate::common::{
    DEVICE_POLL_INTERVAL, DeviceUser, create_client, decode_claims, delete_client, device_auth,
    device_http, get_auth_headers, get_backend_url, get_client, get_solved_pow, put_client,
    update_request,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::api_keys::{AccessGroup, AccessRights, ApiKeyAccess, ApiKeyRequest};
use rauthy_api_types::clients::{NewClientRequest, UpdateClientRequest};
use rauthy_api_types::oidc::{GrantType, TokenRequest};
use rauthy_common::utils::new_store_id;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_service::token_set::TokenSet;
use reqwest::Response;
use reqwest::header::{AUTHORIZATION, HeaderMap};
use std::error::Error;
use std::fmt::Write as _;
use std::time::Duration;

/// The device's `access_exp` has a seconds resolution, so rotations need to be further apart than
/// this before the expiries of a device visibly move.
const ROTATION_GAP: Duration = Duration::from_millis(1100);

/// The access token lifetime of the client these tests create. With such a short lifetime, an
/// `exp` anchored onto the `iat` instead of the access token's `exp` is off by 60 s - far outside
/// the tolerance of the mirroring check below.
const DEVICE_ACCESS_LIFETIME: i32 = 60;

/// `access_exp` and `refresh_exp` are written a few milliseconds before the tokens they mirror, and
/// the device row only has a seconds resolution.
const REFRESH_EXP_TOLERANCE: i64 = 2;

/// A public client with the `device_code` and the `refresh_token` flows. Its access token lifetime
/// is the shortest allowed one, so a refresh token is usable right away: its `nbf` is the earlier
/// of the access token's `exp` minus the configured skew and a percentage of that lifetime, and at
/// 60 s the duration rule lands it before the issuance.
struct DeviceClient {
    id: String,
    name: Option<String>,
}

impl DeviceClient {
    async fn new() -> Result<Self, Box<dyn Error>> {
        Self::with_name(Some("Device Refresh Test".to_string())).await
    }

    async fn with_name(name: Option<String>) -> Result<Self, Box<dyn Error>> {
        let http = device_http()?;
        let admin = get_auth_headers().await?;
        let id = format!("test_{}", new_store_id());
        create_client(
            &http,
            &admin,
            &NewClientRequest {
                id: id.clone(),
                secret: None,
                name: name.clone(),
                confidential: false,
                redirect_uris: vec![format!("http://{id}.test.example/callback")],
                post_logout_redirect_uris: None,
                consent: None,
            },
        )
        .await?;

        let req = UpdateClientRequest {
            flows_enabled: vec![GrantType::DeviceCode, GrantType::RefreshToken],
            access_token_lifetime: DEVICE_ACCESS_LIFETIME,
            ..update_request(get_client(&admin, &id).await?)
        };
        put_client(&http, &admin, &id, &req).await?;

        Ok(Self { id, name })
    }

    async fn delete(&self) -> Result<(), Box<dyn Error>> {
        delete_client(&get_auth_headers().await?, &self.id).await
    }

    fn token_req(&self, device_code: &str) -> TokenRequest {
        TokenRequest {
            grant_type: GrantType::DeviceCode,
            client_id: Some(self.id.clone()),
            device_code: Some(device_code.to_string()),
            ..Default::default()
        }
    }

    fn refresh_req(&self, refresh_token: &str) -> TokenRequest {
        TokenRequest {
            grant_type: GrantType::RefreshToken,
            client_id: Some(self.id.clone()),
            refresh_token: Some(refresh_token.to_string()),
            ..Default::default()
        }
    }
}

/// Creates a Users-scoped API key and returns its name and Authorization header value.
async fn create_device_api_key(
    http: &reqwest::Client,
    admin: &HeaderMap,
    rights: Vec<AccessRights>,
) -> Result<(String, String), Box<dyn Error>> {
    let payload = ApiKeyRequest {
        name: new_store_id(),
        exp: None,
        access: vec![ApiKeyAccess {
            group: AccessGroup::Users,
            access_rights: rights,
        }],
    };
    let res = http
        .post(format!("{}/api_keys", get_backend_url()))
        .headers(admin.clone())
        .json(&payload)
        .send()
        .await?;
    let secret = expect_status!(res, 200).text().await?;
    Ok((payload.name, format!("API-Key {secret}")))
}

/// Runs a full device authorization grant, approved by `user`, and returns its tokens. The device
/// names itself `device_name`, if given.
async fn device_login(
    http: &reqwest::Client,
    client: &DeviceClient,
    user: &DeviceUser,
    device_name: Option<&str>,
) -> Result<TokenSet, Box<dyn Error>> {
    let mut form = vec![("client_id", client.id.as_str())];
    if let Some(name) = device_name {
        form.push(("device_name", name));
    }
    let res = device_auth(http, &form).await?;
    let auth = expect_status_json!(res, 200, serde_json::Value);
    let device_code = auth["device_code"].as_str().unwrap().to_string();
    let user_code = auth["user_code"].as_str().unwrap().to_string();

    verify_pending(http, client, user, &user_code, device_name).await?;

    let res = http
        .post(format!("{}/oidc/device/verify", get_backend_url()))
        .headers(user.headers.clone())
        .json(&serde_json::json!({
            "user_code": user_code,
            "pow": get_solved_pow().await,
            "device_accepted": "accept",
        }))
        .send()
        .await?;
    expect_status!(res, 202, format!("accept the device code {user_code}"));

    tokio::time::sleep(DEVICE_POLL_INTERVAL).await;
    let res = http
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&client.token_req(&device_code))
        .send()
        .await?;
    Ok(expect_status_json!(res, 200, TokenSet))
}

/// Before accepting, the page shows which client the device logs in to, and as whom. Without a
/// `client_name`, the page shows the `client_id` instead. A device that named itself shows that
/// name as well.
async fn verify_pending(
    http: &reqwest::Client,
    client: &DeviceClient,
    user: &DeviceUser,
    user_code: &str,
    device_name: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    let res = http
        .post(format!("{}/oidc/device/verify", get_backend_url()))
        .headers(user.headers.clone())
        .json(&serde_json::json!({
            "user_code": user_code,
            "pow": get_solved_pow().await,
            "device_accepted": "pending",
        }))
        .send()
        .await?;
    let pending = expect_status_json!(res, 200, serde_json::Value);
    assert_eq!(pending["client_id"], client.id.as_str(), "{pending}");
    assert_eq!(
        pending.get("client_name").and_then(|n| n.as_str()),
        client.name.as_deref(),
        "{pending}"
    );
    assert_eq!(pending["user_email"], user.email.as_str(), "{pending}");
    assert_eq!(
        pending.get("device_name").and_then(|n| n.as_str()),
        device_name,
        "{pending}"
    );
    Ok(())
}

/// `POST /oidc/token` with `grant_type=refresh_token`.
async fn refresh(
    http: &reqwest::Client,
    client: &DeviceClient,
    refresh_token: &str,
) -> Result<Response, Box<dyn Error>> {
    Ok(http
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&client.refresh_req(refresh_token))
        .send()
        .await?)
}

/// The device row of `device_id` of `user_id`, from `GET /users/{id}/devices`.
async fn device_row(
    http: &reqwest::Client,
    admin: &HeaderMap,
    user_id: &str,
    device_id: &str,
) -> Result<serde_json::Value, Box<dyn Error>> {
    let res = http
        .get(format!("{}/users/{user_id}/devices", get_backend_url()))
        .headers(admin.clone())
        .send()
        .await?;
    let devices = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let device = devices
        .into_iter()
        .find(|d| d["id"] == device_id)
        .unwrap_or_else(|| panic!("the device row {device_id} of user {user_id}"));
    Ok(device)
}

/// Revokes the refresh tokens of a device with `DELETE /users/{id}/devices`.
async fn revoke_device(
    http: &reqwest::Client,
    admin: &HeaderMap,
    user_id: &str,
    device_id: &str,
) -> Result<(), Box<dyn Error>> {
    let res = http
        .delete(format!("{}/users/{user_id}/devices", get_backend_url()))
        .headers(admin.clone())
        .json(&serde_json::json!({ "device_id": device_id }))
        .send()
        .await?;
    expect_status!(res, 200, format!("revoke the device {device_id}"));
    Ok(())
}

/// A device refresh keeps the device binding: the rotated refresh token is a device refresh token
/// again, so each further refresh looks it up in `refresh_tokens_devices` and only succeeds there,
/// and the rotation consumes its source, so a replay fails. Revoking the device ends the whole
/// chain, also one that has been refreshed many times, and keeps its `refresh_exp` reset.
#[tokio::test]
async fn test_device_refresh_keeps_device_binding() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let http = device_http()?;
    let client = DeviceClient::new().await?;
    let user = DeviceUser::new("device-refresh").await?;

    let initial = device_login(&http, &client, &user, None).await?;
    let claims = decode_claims(&initial.access_token);
    let device_id = claims["did"]
        .as_str()
        .expect("a `did` in the device access token")
        .to_string();
    let user_id = claims["sub"]
        .as_str()
        .expect("a `sub` in the device access token")
        .to_string();
    let access_exp_initial = device_row(&http, &admin, &user_id, &device_id).await?["access_exp"]
        .as_i64()
        .expect("an `access_exp` on the device row");

    let mut tokens = initial;
    for round in 0..2 {
        tokio::time::sleep(ROTATION_GAP).await;
        let res = refresh(&http, &client, tokens.refresh_token.as_deref().unwrap()).await?;
        let rotated = expect_status_json!(res, 200, TokenSet, format!("refresh round {round}"));

        // the rotation consumed its source
        let res = refresh(&http, &client, tokens.refresh_token.as_deref().unwrap()).await?;
        let body = expect_status!(res, 400, "the replay of a consumed refresh token")
            .text()
            .await?;
        assert!(body.contains("Device Refresh Token not found"), "{body}");

        // the access token is still bound to the device, but only the initial
        // device-code grant carries the original-code proof hash
        let rotated_claims = decode_claims(&rotated.access_token);
        assert_eq!(
            rotated_claims["did"],
            device_id.as_str(),
            "access token of refresh round {round}"
        );
        assert!(
            rotated_claims.get("device_code_hash").is_none(),
            "refreshed access token of round {round} must not carry a first-claim proof"
        );
        // the `did` of the refresh token is what makes the next refresh look it up in
        // `refresh_tokens_devices` - it only answers 200 if it was stored there
        assert_eq!(
            decode_claims(rotated.refresh_token.as_deref().unwrap())["did"],
            device_id.as_str(),
            "refresh token of refresh round {round}"
        );

        tokens = rotated;
    }

    // the device row follows the rotations like it does on the initial grant
    let device = device_row(&http, &admin, &user_id, &device_id).await?;
    assert!(
        device["access_exp"].as_i64().unwrap() > access_exp_initial,
        "the rotated tokens must move the device's `access_exp`"
    );
    assert!(
        device["refresh_exp"].as_i64().is_some(),
        "the device must keep a `refresh_exp` while its chain is in use"
    );
    // The row keeps the `exp` of the refresh token that was issued for it, seconds resolution,
    // and that `exp` runs from the access token's `exp` - with a 60 s access token lifetime, any
    // other anchor would be off by at least 60 s, far outside the tolerance.
    let refresh_claims = decode_claims(tokens.refresh_token.as_deref().unwrap());
    let token_exp = refresh_claims["exp"]
        .as_i64()
        .expect("an `exp` on the device refresh token");
    let row_exp = device["refresh_exp"].as_i64().unwrap();
    assert!(
        row_exp <= token_exp && token_exp - row_exp <= REFRESH_EXP_TOLERANCE,
        "the device's `refresh_exp` must mirror its refresh token: row {row_exp}, token {token_exp}"
    );
    assert!(
        token_exp - refresh_claims["iat"].as_i64().unwrap() > i64::from(DEVICE_ACCESS_LIFETIME),
        "the device refresh token must outlive its 60 s access token: {refresh_claims}"
    );

    // revoking the device deletes its rows in `refresh_tokens_devices` -> the refreshed chain is
    // gone with them
    revoke_device(&http, &admin, &user_id, &device_id).await?;

    let res = refresh(&http, &client, tokens.refresh_token.as_deref().unwrap()).await?;
    let body = expect_status!(res, 400, "the chain of a revoked device")
        .text()
        .await?;
    assert!(
        body.contains("Device Refresh Token not found"),
        "{body} - the revoked device must have taken its refreshed chain with it"
    );

    let device = device_row(&http, &admin, &user_id, &device_id).await?;
    assert!(
        device["refresh_exp"].is_null(),
        "the revocation must keep the device's `refresh_exp` reset: {device}"
    );

    client.delete().await?;
    user.delete().await?;

    Ok(())
}

/// A client without a `name` leaves `client_name` out of the pending response, so the page falls
/// back to the `client_id`.
#[tokio::test]
async fn test_device_verify_pending_without_client_name() -> Result<(), Box<dyn Error>> {
    let http = device_http()?;
    let client = DeviceClient::with_name(None).await?;
    let user = DeviceUser::new("device-verify-no-name").await?;

    let res = device_auth(&http, &[("client_id", client.id.as_str())]).await?;
    let auth = expect_status_json!(res, 200, serde_json::Value);
    let user_code = auth["user_code"].as_str().unwrap();

    verify_pending(&http, &client, &user, user_code, None).await?;

    client.delete().await?;
    user.delete().await?;

    Ok(())
}

/// A device that names itself on the device authorization request is created under that name.
/// Without a name, the device is named after its id.
#[tokio::test]
async fn test_device_name_from_device_request() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let http = device_http()?;
    let client = DeviceClient::new().await?;
    let user = DeviceUser::new("device-name").await?;

    for device_name in [Some("Küchen-TV (2. OG)"), None] {
        let tokens = device_login(&http, &client, &user, device_name).await?;
        let claims = decode_claims(&tokens.access_token);
        let device_id = claims["did"]
            .as_str()
            .expect("a `did` in the device access token");
        let user_id = claims["sub"]
            .as_str()
            .expect("a `sub` in the device access token");

        let device = device_row(&http, &admin, user_id, device_id).await?;
        assert_eq!(
            device["name"],
            device_name.unwrap_or(device_id),
            "device name {device_name:?}: {device}"
        );
    }

    client.delete().await?;
    user.delete().await?;

    Ok(())
}

/// The initial access token carries a hash of the original device code.
#[tokio::test]
async fn test_device_access_token_binds_original_device_code() -> Result<(), Box<dyn Error>> {
    let http = device_http()?;
    let client = DeviceClient::new().await?;
    let user = DeviceUser::new("device-code-hash").await?;
    let res = device_auth(&http, &[("client_id", client.id.as_str())]).await?;
    let auth = expect_status_json!(res, 200, serde_json::Value);
    let device_code = auth["device_code"].as_str().unwrap().to_string();
    let user_code = auth["user_code"].as_str().unwrap().to_string();

    let res = http
        .post(format!("{}/oidc/device/verify", get_backend_url()))
        .headers(user.headers.clone())
        .json(&serde_json::json!({
            "user_code": user_code,
            "pow": get_solved_pow().await,
            "device_accepted": "accept",
        }))
        .send()
        .await?;
    expect_status!(res, 202);

    tokio::time::sleep(DEVICE_POLL_INTERVAL).await;
    let res = http
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&client.token_req(&device_code))
        .send()
        .await?;
    let tokens = expect_status_json!(res, 200, TokenSet);
    let claims = decode_claims(&tokens.access_token);
    let expected = rauthy_common::sha256!(device_code.as_bytes()).iter().fold(
        String::with_capacity(64),
        |mut hash, byte| {
            write!(hash, "{byte:02x}").expect("writing to a String cannot fail");
            hash
        },
    );
    assert_eq!(claims["device_code_hash"].as_str(), Some(expected.as_str()));

    client.delete().await?;
    user.delete().await?;

    Ok(())
}

#[tokio::test]
async fn test_device_api_key_authorization() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let http = device_http()?;
    let client = DeviceClient::new().await?;
    let user = DeviceUser::new("device-api-key").await?;
    let initial = device_login(&http, &client, &user, None).await?;
    let claims = decode_claims(&initial.access_token);
    let device_id = claims["did"].as_str().unwrap().to_string();
    let user_id = claims["sub"].as_str().unwrap().to_string();
    let url = format!("{}/users/{user_id}/devices", get_backend_url());

    let res = http.get(&url).send().await?;
    expect_status!(res, 401);

    let (read_key_name, read_key) =
        create_device_api_key(&http, &admin, vec![AccessRights::Read]).await?;
    let (update_key_name, update_key) =
        create_device_api_key(&http, &admin, vec![AccessRights::Update]).await?;
    let (delete_key_name, delete_key) =
        create_device_api_key(&http, &admin, vec![AccessRights::Delete]).await?;
    let rename_payload = serde_json::json!({
        "device_id": device_id.clone(),
        "name": "api-key-renamed",
    });

    let res = http
        .get(&url)
        .header(AUTHORIZATION, &read_key)
        .send()
        .await?;
    let devices = expect_status_json!(res, 200, Vec<serde_json::Value>);
    assert!(
        devices
            .iter()
            .any(|device| device["id"].as_str() == Some(device_id.as_str()))
    );

    let res = http
        .put(&url)
        .header(AUTHORIZATION, &read_key)
        .json(&rename_payload)
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .delete(&url)
        .header(AUTHORIZATION, &read_key)
        .json(&serde_json::json!({ "device_id": device_id.clone() }))
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .get(&url)
        .header(AUTHORIZATION, &update_key)
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .put(&url)
        .header(AUTHORIZATION, &update_key)
        .json(&rename_payload)
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http
        .delete(&url)
        .header(AUTHORIZATION, &update_key)
        .json(&serde_json::json!({ "device_id": device_id.clone() }))
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .get(&url)
        .header(AUTHORIZATION, &delete_key)
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .put(&url)
        .header(AUTHORIZATION, &delete_key)
        .json(&rename_payload)
        .send()
        .await?;
    expect_status!(res, 403);

    let res = http
        .delete(&url)
        .header(AUTHORIZATION, &delete_key)
        .json(&serde_json::json!({ "device_id": device_id.clone() }))
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http
        .get(&url)
        .header(AUTHORIZATION, &read_key)
        .send()
        .await?;
    let devices = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let device = devices
        .iter()
        .find(|device| device["id"].as_str() == Some(device_id.as_str()))
        .expect("the revoked device row remains readable");
    assert_eq!(device["name"], "api-key-renamed");
    assert!(device["refresh_exp"].is_null());

    for name in [read_key_name, update_key_name, delete_key_name] {
        let res = http
            .delete(format!("{}/api_keys/{name}", get_backend_url()))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 200);
    }
    client.delete().await?;
    user.delete().await?;

    Ok(())
}

/// A device name is validated like a rename of the device: 2 - 128 letters, digits, spaces and
/// `()._-`. Anything else is refused before a device code exists.
#[tokio::test]
async fn test_device_name_invalid() -> Result<(), Box<dyn Error>> {
    let http = device_http()?;
    let client = DeviceClient::new().await?;

    let too_long = "n".repeat(129);
    for name in [
        "",
        "n",
        too_long.as_str(),
        "<script>",
        "Living\nRoom",
        "https://example.com",
    ] {
        let res = device_auth(
            &http,
            &[("client_id", client.id.as_str()), ("device_name", name)],
        )
        .await?;
        let err = expect_status_json!(res, 400, ErrorResponse, format!("device name {name:?}"));
        assert_eq!(err.error, ErrorResponseType::BadRequest, "{name:?}");
        assert!(
            err.message.contains("Payload validation error")
                && err.message.contains("\"device_name\""),
            "device name {name:?}: {}",
            err.message
        );
    }

    client.delete().await?;

    Ok(())
}
