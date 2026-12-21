//! The userinfo endpoint of an upstream provider is optional, GitHub aside. It is only fetched
//! when the `id_token` alone does not identify the user, and only when there is both an access
//! token and an endpoint to fetch it from.

use crate::common::{
    MockIdpTokens, UpstreamLogin, delete_user, expect_error, find_user_by_email, get_auth_headers,
    get_backend_url, init_session, mock_idp_base, mock_idp_userinfo_calls, provider_linked_users,
    serve_mock_idp_tokens,
};
use crate::{expect_status, expect_status_json};
use rauthy_common::utils::new_store_id;
use reqwest::header::HeaderMap;
use std::error::Error;

/// An `id_token` that lacks the email is not enough, and the user then comes from userinfo.
#[tokio::test]
async fn test_userinfo_fallback_still_used() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(Userinfo::Configured).await?;
    let user = UpstreamUser::new("partial");

    expect_status!(upstream.login(&user.code).await?, 202);
    assert_eq!(mock_idp_userinfo_calls(&user.code), 1);
    let created = upstream.user(&user.email).await?.ok_or("no user created")?;
    assert_eq!(created["given_name"], "Userinfo");
    assert_eq!(created["auth_provider_id"], upstream.provider_id.as_str());

    delete_user(&upstream.admin, &user.email).await?;
    upstream.delete().await
}

/// A complete `id_token` is all a login needs: userinfo is not fetched, even with an access
/// token and an endpoint at hand.
#[tokio::test]
async fn test_id_token_path_skips_userinfo() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(Userinfo::Configured).await?;
    let user = UpstreamUser::new("complete");

    expect_status!(upstream.login(&user.code).await?, 202);
    assert_eq!(mock_idp_userinfo_calls(&user.code), 0);
    let created = upstream.user(&user.email).await?.ok_or("no user created")?;
    assert_eq!(created["given_name"], "IdToken");

    delete_user(&upstream.admin, &user.email).await?;
    upstream.delete().await
}

/// Without anything that identifies the user, the login fails with an error that says so, and
/// nothing is fetched and nobody created.
#[tokio::test]
async fn test_no_identity_source_is_a_clear_error() -> Result<(), Box<dyn Error>> {
    let no_source = "Neither a usable id_token nor a userinfo endpoint is available";

    // no userinfo endpoint: the access token of the response is of no use
    let upstream = Upstream::new(Userinfo::Missing).await?;
    for (case, message) in [
        // the error of the `id_token` is what the login fails with
        ("partial", "No `email` in ID token claims"),
        ("access-token-only", no_source),
        ("nothing", no_source),
    ] {
        let user = UpstreamUser::new(case);
        let res = upstream.login(&user.code).await?;
        expect_error(res, 400, message, case).await;
        assert_eq!(mock_idp_userinfo_calls(&user.code), 0, "{case}");
        assert!(upstream.user(&user.email).await?.is_none(), "{case}");
    }
    assert!(upstream.linked_users().await?.is_empty());
    upstream.delete().await?;

    // a userinfo endpoint, but a response without an access token to fetch it with
    let upstream = Upstream::new(Userinfo::Configured).await?;
    let user = UpstreamUser::new("nothing");
    let res = upstream.login(&user.code).await?;
    expect_error(res, 400, no_source, "no access token").await;
    assert!(upstream.user(&user.email).await?.is_none());
    assert!(upstream.linked_users().await?.is_empty());

    upstream.delete().await
}

/// GitHub has no `id_token`, so its user can only come from userinfo: such a provider cannot be
/// saved without the endpoint.
#[tokio::test]
async fn test_github_requires_userinfo_endpoint() -> Result<(), Box<dyn Error>> {
    // no request of this test reaches the mock IdP, it only gives the provider its endpoints
    serve_mock_idp_tokens(upstream_tokens);
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let message = "GitHub needs a userinfo endpoint";

    let mut with_userinfo = provider_request(Userinfo::Configured);
    let mut without_userinfo = provider_request(Userinfo::Missing);
    for request in [&mut with_userinfo, &mut without_userinfo] {
        request["typ"] = "github".into();
    }

    let res = http
        .post(format!("{backend}/providers/create"))
        .headers(admin.clone())
        .json(&without_userinfo)
        .send()
        .await?;
    expect_error(res, 400, message, "create").await;

    let res = http
        .post(format!("{backend}/providers/create"))
        .headers(admin.clone())
        .json(&with_userinfo)
        .send()
        .await?;
    let provider = expect_status_json!(res, 200, serde_json::Value);
    let id = provider["id"].as_str().expect("the provider id");
    assert_eq!(provider["typ"], "github");
    assert_eq!(
        provider["userinfo_endpoint"],
        with_userinfo["userinfo_endpoint"]
    );

    // the endpoint cannot be removed with an update either
    let res = http
        .put(format!("{backend}/providers/{id}"))
        .headers(admin.clone())
        .json(&without_userinfo)
        .send()
        .await?;
    expect_error(res, 400, message, "update").await;

    let res = http
        .delete(format!("{backend}/providers/{id}"))
        .headers(admin)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

/// A provider without a userinfo endpoint is saved as such, and a login with a complete
/// `id_token` works.
#[tokio::test]
async fn test_provider_without_userinfo_endpoint() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(Userinfo::Missing).await?;
    assert!(
        upstream.created["userinfo_endpoint"].is_null(),
        "{}",
        upstream.created
    );

    // an update without the endpoint keeps it that way
    let res = upstream
        .http
        .put(format!(
            "{}/providers/{}",
            upstream.backend, upstream.provider_id
        ))
        .headers(upstream.admin.clone())
        .json(&upstream.request)
        .send()
        .await?;
    expect_status!(res, 200);
    let res = upstream
        .http
        .post(format!("{}/providers", upstream.backend))
        .headers(upstream.admin.clone())
        .send()
        .await?;
    let listed = expect_status_json!(res, 200, Vec<serde_json::Value>)
        .into_iter()
        .find(|p| p["id"] == upstream.provider_id.as_str())
        .ok_or("the provider is missing in the list")?;
    assert!(listed["userinfo_endpoint"].is_null(), "{listed}");

    let user = UpstreamUser::new("id-token-only");
    expect_status!(upstream.login(&user.code).await?, 202);
    let created = upstream.user(&user.email).await?.ok_or("no user created")?;
    assert_eq!(created["given_name"], "IdToken");
    assert_eq!(created["auth_provider_id"], upstream.provider_id.as_str());

    delete_user(&upstream.admin, &user.email).await?;
    upstream.delete().await
}

/// Whether a provider is created with the userinfo endpoint of the mock IdP.
#[derive(Clone, Copy)]
enum Userinfo {
    Configured,
    Missing,
}

/// A provider of a single test that points at the mock IdP, which answers with the tokens of
/// [`upstream_tokens`].
struct Upstream {
    http: reqwest::Client,
    admin: HeaderMap,
    backend: String,
    provider_id: String,
    /// The request the provider was created with.
    request: serde_json::Value,
    /// The response of the creation.
    created: serde_json::Value,
}

impl Upstream {
    async fn new(userinfo: Userinfo) -> Result<Self, Box<dyn Error>> {
        serve_mock_idp_tokens(upstream_tokens);
        let http = reqwest::Client::new();
        let admin = get_auth_headers().await?;
        let backend = get_backend_url();

        let request = provider_request(userinfo);
        let res = http
            .post(format!("{backend}/providers/create"))
            .headers(admin.clone())
            .json(&request)
            .send()
            .await?;
        let created = expect_status_json!(res, 200, serde_json::Value);
        let provider_id = created["id"].as_str().expect("the provider id").to_string();

        Ok(Self {
            http,
            admin,
            backend,
            provider_id,
            request,
            created,
        })
    }

    async fn delete(self) -> Result<(), Box<dyn Error>> {
        let res = self
            .http
            .delete(format!("{}/providers/{}", self.backend, self.provider_id))
            .headers(self.admin)
            .send()
            .await?;
        expect_status!(res, 200);
        Ok(())
    }

    /// One full login in a new browser session, whose callback carries `code`. Returns the
    /// response of the callback, whatever its status.
    async fn login(&self, code: &str) -> Result<reqwest::Response, Box<dyn Error>> {
        let session = init_session(&self.http).await?;
        let login = UpstreamLogin::start(&self.http, &session, &self.provider_id).await?;
        login.callback(&self.http, code).await
    }

    async fn user(&self, email: &str) -> Result<Option<serde_json::Value>, Box<dyn Error>> {
        find_user_by_email(&self.http, &self.admin, email).await
    }

    async fn linked_users(&self) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
        provider_linked_users(&self.http, &self.admin, &self.provider_id).await
    }
}

/// An upstream user of a single test, and the `code` that makes the mock IdP answer with it.
struct UpstreamUser {
    code: String,
    email: String,
}

impl UpstreamUser {
    /// `case` picks the token response, see [`upstream_tokens`].
    fn new(case: &str) -> Self {
        let id = new_store_id().to_lowercase();
        Self {
            code: format!("{case}.{id}"),
            email: user_email(&id),
        }
    }
}

fn user_email(id: &str) -> String {
    format!("userinfo-{id}@localhost")
}

/// A request for a provider with an issuer of its own that points at the mock IdP, which must be
/// running.
fn provider_request(userinfo: Userinfo) -> serde_json::Value {
    let base = mock_idp_base();
    let suffix = new_store_id();
    let mut request = serde_json::json!({
        "name": format!("Userinfo Test {suffix}"),
        "typ": "custom",
        "enabled": true,
        "issuer": format!("{base}/userinfo-{suffix}"),
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "use_pkce": true,
        "client_secret_basic": false,
        "client_secret_post": false,
        "auto_onboarding": true,
        "auto_link": false,
        "hide_login": false,
        "client_id": "rauthy",
        "scope": "openid",
    });
    if matches!(userinfo, Userinfo::Configured) {
        request["userinfo_endpoint"] = format!("{base}/userinfo").into();
    }
    request
}

/// The token response of the mock IdP. The `code` of the callback is `<case>.<id>`: the case
/// picks which tokens the response carries, and the id names the upstream user, so every test
/// has users of its own.
///
/// The `id_token` and userinfo name the user differently, which shows where a user came from.
///
/// # Panics
///
/// On a `code` that is none of the cases below.
fn upstream_tokens(code: &str) -> MockIdpTokens {
    let (case, id) = code
        .split_once('.')
        .unwrap_or_else(|| panic!("the code `{code}` is not `<case>.<id>`"));
    let claims = |given_name: &str| {
        serde_json::json!({
            "sub": format!("userinfo-sub-{id}"),
            "email": user_email(id),
            "email_verified": true,
            "given_name": given_name,
            "family_name": "Test",
        })
    };
    let id_token = Some(claims("IdToken"));
    let userinfo = Some(claims("Userinfo"));
    // identifies nobody: Rauthy needs the email
    let id_token_partial = Some(serde_json::json!({ "sub": format!("userinfo-sub-{id}") }));

    match case {
        "complete" => MockIdpTokens { id_token, userinfo },
        "id-token-only" => MockIdpTokens {
            id_token,
            userinfo: None,
        },
        "partial" => MockIdpTokens {
            id_token: id_token_partial,
            userinfo,
        },
        "access-token-only" => MockIdpTokens {
            id_token: None,
            userinfo,
        },
        "nothing" => MockIdpTokens::default(),
        _ => panic!("unknown case `{case}` for the mock IdP"),
    }
}
