use crate::common::{get_auth_headers, get_backend_url};
use crate::{expect_status, expect_status_json};
use pretty_assertions::assert_eq;
use rauthy_common::utils::new_store_id;
use std::error::Error;

/// The userinfo endpoint is optional, except for GitHub, which has no `id_token`.
#[tokio::test]
async fn test_provider_userinfo_endpoint_optional() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();
    let suffix = new_store_id();
    let mut payload = serde_json::json!({
        "name": format!("Userinfo Test {suffix}"),
        "typ": "github",
        "enabled": true,
        "issuer": format!("http://localhost:1/userinfo-{suffix}"),
        "authorization_endpoint": "http://localhost:1/authorize",
        "token_endpoint": "http://localhost:1/token",
        "use_pkce": true,
        "client_secret_basic": false,
        "client_secret_post": false,
        "auto_onboarding": false,
        "auto_link": false,
        "hide_login": false,
        "client_id": "rauthy",
        "scope": "openid",
    });
    let create = async |payload: &serde_json::Value| {
        http.post(format!("{backend_url}/providers/create"))
            .headers(auth_headers.clone())
            .json(payload)
            .send()
            .await
    };

    expect_status!(create(&payload).await?, 400);

    payload["typ"] = "custom".into();
    let provider = expect_status_json!(create(&payload).await?, 200, serde_json::Value);
    assert_eq!(provider["userinfo_endpoint"], serde_json::Value::Null);

    let id = provider["id"].as_str().expect("the provider id");
    let res = http
        .delete(format!("{backend_url}/providers/{id}"))
        .headers(auth_headers)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}
