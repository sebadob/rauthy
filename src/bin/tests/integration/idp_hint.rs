use crate::common::{CLIENT_ID, get_auth_headers, get_backend_url};
use crate::expect_status;
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, new_store_id};
use reqwest::header::CONTENT_SECURITY_POLICY;
use std::error::Error;

const REDIRECT_URI: &str = "http://localhost:3000/oidc/callback";

/// `config-test.toml` enables `auth_providers.server_side_hint` together with `consent.enable`, so
/// the login of an `idp_hint` always goes through the consent on the login page here. The upstream
/// redirect itself is covered by unit tests.
#[tokio::test]
async fn test_idp_hint_server_side() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    let upstream = "http://localhost:1";
    let suffix = new_store_id();
    let mut provider = serde_json::json!({
        "name": format!("IdP Hint Test {suffix}"),
        "typ": "custom",
        "enabled": true,
        "issuer": format!("{upstream}/issuer-{suffix}"),
        "authorization_endpoint": format!("{upstream}/authorize"),
        "token_endpoint": format!("{upstream}/token"),
        "userinfo_endpoint": format!("{upstream}/userinfo"),
        "use_pkce": true,
        "client_secret_basic": false,
        "client_secret_post": false,
        "auto_onboarding": false,
        "auto_link": false,
        "hide_login": false,
        "client_id": "rauthy",
        "scope": "openid",
    });
    let res = http
        .post(format!("{backend_url}/providers/create"))
        .headers(auth_headers.clone())
        .json(&provider)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let provider_id = res.json::<serde_json::Value>().await?["id"]
        .as_str()
        .unwrap()
        .to_string();

    let challenge = base64_url_encode(sha256!(b"idpHintTestVerifierWithEnoughLengthForPkce1234"));
    let authorize = async |idp_hint: &str| {
        http.get(format!(
            "{backend_url}/oidc/authorize?client_id={CLIENT_ID}&redirect_uri={REDIRECT_URI}\
            &response_type=code&code_challenge={challenge}&code_challenge_method=S256\
            &idp_hint={idp_hint}"
        ))
        .send()
        .await
        .unwrap()
    };

    // the consent leaves the login to the login page, which then continues with the hint
    let res = authorize(&provider_id).await;
    let res = expect_status!(res, 200);
    assert!(
        res.headers()
            .get(CONTENT_SECURITY_POLICY)
            .is_some_and(|csp| !csp.to_str().unwrap().contains("script-src")),
        "the login page, not the upstream redirect"
    );
    assert!(res.text().await?.contains(&provider_id));

    // a hint that cannot be resolved is an error, not the login page
    let res = authorize(&new_store_id()).await;
    expect_status!(res, 404);
    let res = authorize("not-alnum").await;
    expect_status!(res, 400);

    provider["enabled"] = false.into();
    let res = http
        .put(format!("{backend_url}/providers/{provider_id}"))
        .headers(auth_headers.clone())
        .json(&provider)
        .send()
        .await?;
    expect_status!(res, 200);
    let res = authorize(&provider_id).await;
    expect_status!(res, 403);

    let res = http
        .delete(format!("{backend_url}/providers/{provider_id}"))
        .headers(auth_headers)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}
