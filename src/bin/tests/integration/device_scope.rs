//! Regression tests for exact and hierarchical scope matching in the device flow.

use crate::common::{
    DeviceUser, create_client, delete_client, device_auth, get_auth_headers, get_backend_url,
    get_client, get_solved_pow, put_client, update_request,
};
use crate::expect_status;
use pretty_assertions::assert_eq;
use rauthy_api_types::clients::{NewClientRequest, UpdateClientRequest};
use rauthy_api_types::oidc::GrantType;
use rauthy_common::utils::new_store_id;
use reqwest::{Client, StatusCode};
use std::error::Error;

async fn decline_device(user: &DeviceUser, user_code: &str) -> Result<(), Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/oidc/device/verify", get_backend_url()))
        .headers(user.headers.clone())
        .json(&serde_json::json!({
            "user_code": user_code,
            "pow": get_solved_pow().await,
            "device_accepted": "decline",
        }))
        .send()
        .await?;
    expect_status!(res, 204);

    Ok(())
}

async fn request_scope(
    http: &Client,
    user: &DeviceUser,
    client_id: &str,
    scope: &str,
) -> Result<StatusCode, Box<dyn Error>> {
    let res = device_auth(http, &[("client_id", client_id), ("scope", scope)]).await?;
    let status = res.status();

    if status == StatusCode::OK {
        let body = res.json::<serde_json::Value>().await?;
        let user_code = body["user_code"]
            .as_str()
            .ok_or("missing user_code in device response")?
            .to_string();
        decline_device(user, &user_code).await?;
    }

    Ok(status)
}

#[tokio::test]
async fn test_device_scope_matching() -> Result<(), Box<dyn Error>> {
    let http = Client::new();
    let admin = get_auth_headers().await?;
    let suffix = new_store_id().to_lowercase();
    let allowed_scope = "openid";
    let substring_scope = "id";
    let matrix_request = "openid:ID";

    let client_id = format!("test_{suffix}");
    create_client(
        &http,
        &admin,
        &NewClientRequest {
            id: client_id.clone(),
            secret: None,
            name: Some("Device Scope Test".to_string()),
            confidential: false,
            redirect_uris: vec![format!("http://{client_id}.test.example/callback")],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;

    let current = get_client(&admin, &client_id).await?;
    put_client(
        &http,
        &admin,
        &client_id,
        &UpdateClientRequest {
            flows_enabled: vec![GrantType::DeviceCode],
            scopes: vec![allowed_scope.to_string()],
            default_scopes: vec!["openid".to_string()],
            ..update_request(current)
        },
    )
    .await?;

    let user = DeviceUser::new("device-scope").await?;
    let exact = request_scope(&http, &user, &client_id, allowed_scope).await?;
    let substring = request_scope(&http, &user, &client_id, substring_scope).await?;
    let longer = request_scope(&http, &user, &client_id, "openid_admin").await?;
    let mixed = request_scope(
        &http,
        &user,
        &client_id,
        &format!("{allowed_scope} {substring_scope}"),
    )
    .await?;
    let empty = request_scope(&http, &user, &client_id, "").await?;
    let hierarchical = request_scope(&http, &user, &client_id, matrix_request).await?;

    delete_client(&admin, &client_id).await?;
    user.delete().await?;

    assert_eq!(exact, StatusCode::OK, "an exact allowed scope must pass");
    assert_eq!(
        substring,
        StatusCode::BAD_REQUEST,
        "a substring of an allowed scope must not pass"
    );
    assert_eq!(
        longer,
        StatusCode::BAD_REQUEST,
        "a scope containing an allowed scope must not pass"
    );
    assert_eq!(
        mixed,
        StatusCode::BAD_REQUEST,
        "every scope in a multi-scope request must be allowed"
    );
    assert_eq!(
        empty,
        StatusCode::BAD_REQUEST,
        "an empty scope must not pass"
    );

    let matrix_enabled = std::env::var("MATRIX_SUPPORT_ENABLE").is_ok_and(|value| value == "true");
    let expected = if matrix_enabled {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    };
    assert_eq!(
        hierarchical, expected,
        "unexpected hierarchical scope result with MATRIX_SUPPORT_ENABLE={matrix_enabled}"
    );

    Ok(())
}
