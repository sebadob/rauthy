use crate::common::{
    PKCE_VERIFIER, TestUser, USER_PASSWORD, UpstreamLogin, get_auth_headers, get_backend_url,
    get_solved_pow, mock_idp_base, prepare_login, serve_mock_idp, session_headers_with,
};
use crate::{expect_status, expect_status_json};
use pretty_assertions::assert_eq;
use rauthy_api_types::auth_providers::ProviderLoginRequest;
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, new_store_id};
use reqwest::StatusCode;
use reqwest::header::{self, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use std::error::Error;

/// Links once, logs in with the linked account, and rejects to link it to another user.
#[tokio::test]
async fn test_provider_link() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let http = &upstream.http;
    let user = TestUser::new("Link", USER_PASSWORD).await?;
    let other = TestUser::new("Link Other", USER_PASSWORD).await?;
    let email = &user.user.email;
    let sub = new_store_id();
    let code = upstream_code(&sub, email);

    let session = session_headers_with(email, USER_PASSWORD).await;
    let link = upstream.start_link(session).await?;
    let res = expect_status!(link.callback(http, &code).await?, 204);
    assert!(res.headers().get(header::LOCATION).is_none());
    let linked = upstream.user(email).await?.expect("the linked user");
    assert_eq!(linked["federations"][0]["federation_uid"], sub);
    expect_status!(link.callback(http, &code).await?, 404);

    let login = UpstreamLogin::start(http, &upstream.id).await?;
    let res = expect_status!(login.callback(http, &code).await?, 202);
    assert!(res.headers().get(header::LOCATION).is_some());

    let session = session_headers_with(&other.user.email, USER_PASSWORD).await;
    let link = upstream.start_link(session).await?;
    let code = upstream_code(&sub, &other.user.email);
    expect_status!(link.callback(http, &code).await?, 400);
    let user_other = upstream.user(&other.user.email).await?.expect("the user");
    assert_eq!(user_other["federations"], json!([]));

    user.delete().await?;
    other.delete().await?;
    upstream.delete().await
}

/// A link must be finished by the user and the session that started it.
#[tokio::test]
async fn test_provider_link_session_binding() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let user = TestUser::new("Link", USER_PASSWORD).await?;
    let other = TestUser::new("Link Other", USER_PASSWORD).await?;
    let email = &user.user.email;
    let code = upstream_code(&new_store_id(), email);

    // the other user logs in with the same session
    let session = session_headers_with(email, USER_PASSWORD).await;
    let link = upstream.start_link(session.clone()).await?;
    let mut login = prepare_login(&other.user.email, USER_PASSWORD).await;
    login.headers = session;
    login.send().await;
    expect_status!(link.callback(&upstream.http, &code).await?, 403);

    // the other user has the callback cookie, but another session
    let session = session_headers_with(email, USER_PASSWORD).await;
    let mut link = upstream.start_link(session).await?;
    let cookies = link.headers[header::COOKIE].to_str()?;
    let (_, callback_cookie) = cookies.split_once("; ").expect("the callback cookie");
    let mut session = session_headers_with(&other.user.email, USER_PASSWORD).await;
    let cookies = format!("{}; {callback_cookie}", session[header::COOKIE].to_str()?);
    session.insert(header::COOKIE, HeaderValue::from_str(&cookies)?);
    link.headers = session;
    expect_status!(link.callback(&upstream.http, &code).await?, 403);

    for email in [email, &other.user.email] {
        let user = upstream.user(email).await?.expect("the user");
        assert_eq!(user["federations"], json!([]));
    }

    user.delete().await?;
    other.delete().await?;
    upstream.delete().await
}

/// The provider onboards unknown emails, but never while linking.
#[tokio::test]
async fn test_provider_link_other_email() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let user = TestUser::new("Link", USER_PASSWORD).await?;
    let other_email = format!("link-{}@localhost", new_store_id().to_lowercase());

    let session = session_headers_with(&user.user.email, USER_PASSWORD).await;
    let link = upstream.start_link(session).await?;
    let code = upstream_code(&new_store_id(), &other_email);
    expect_status!(link.callback(&upstream.http, &code).await?, 400);
    assert!(upstream.user(&other_email).await?.is_none());

    user.delete().await?;
    upstream.delete().await
}

/// Each of several links logs in to the same account, and the last way to log in stays.
#[tokio::test]
async fn test_provider_link_multiple() -> Result<(), Box<dyn Error>> {
    let first = Upstream::new().await?;
    let second = Upstream::new().await?;
    let http = &first.http;
    let user = TestUser::new("Link", USER_PASSWORD).await?;
    let email = &user.user.email;
    let sub_first = new_store_id();
    let sub_second = new_store_id();
    let code_first = upstream_code(&sub_first, email);
    let code_second = upstream_code(&sub_second, email);

    let session = session_headers_with(email, USER_PASSWORD).await;
    let link = first.start_link(session.clone()).await?;
    expect_status!(link.callback(http, &code_first).await?, 204);
    // `created_at` has a resolution of 1 second
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let link = second.start_link(session.clone()).await?;
    expect_status!(link.callback(http, &code_second).await?, 204);

    let linked = first.user(email).await?.expect("the linked user");
    assert_eq!(linked["account_type"], "federated_password");
    let links = linked["federations"].as_array().expect("the links");
    assert_eq!(links.len(), 2);
    assert_eq!(links[0]["auth_provider_id"], first.id);
    assert_eq!(links[0]["federation_uid"], sub_first);
    assert_eq!(links[1]["auth_provider_id"], second.id);
    assert_eq!(links[1]["federation_uid"], sub_second);

    // only one link for each provider
    let res = second.post_link(session.clone()).await?;
    expect_status!(res, 400);

    for (upstream, code) in [(&first, &code_first), (&second, &code_second)] {
        let login = UpstreamLogin::start(http, &upstream.id).await?;
        expect_status!(login.callback(http, code).await?, 202);
    }

    // the address always follows the provider of the last login
    let other_email = format!("link-{}@localhost", new_store_id().to_lowercase());
    let code = upstream_code(&sub_second, &other_email);
    let login = UpstreamLogin::start(http, &second.id).await?;
    expect_status!(login.callback(http, &code).await?, 202);
    assert!(first.user(email).await?.is_none());
    let switched = first.user(&other_email).await?.expect("the user");
    assert_eq!(switched["id"], linked["id"]);
    assert_eq!(switched["federations"], linked["federations"]);

    let login = UpstreamLogin::start(http, &first.id).await?;
    expect_status!(login.callback(http, &code_first).await?, 202);
    assert!(first.user(&other_email).await?.is_none());
    assert!(first.user(email).await?.is_some());

    // but never to the one of another account
    let other = TestUser::new("Link Other", USER_PASSWORD).await?;
    let code = upstream_code(&sub_second, &other.user.email);
    let login = UpstreamLogin::start(http, &second.id).await?;
    expect_status!(login.callback(http, &code).await?, 400);
    let unchanged = first.user(email).await?.expect("the user");
    assert_eq!(unchanged["id"], linked["id"]);
    other.delete().await?;

    expect_status!(second.unlink(session.clone()).await?, 200);
    expect_status!(second.unlink(session.clone()).await?, 404);
    let user_first = first.user(email).await?.expect("the user");
    assert_eq!(user_first["federations"].as_array().unwrap().len(), 1);
    // the provider onboards unknown accounts, but this address already belongs to a local one
    let login = UpstreamLogin::start(http, &second.id).await?;
    expect_status!(login.callback(http, &code_second).await?, 403);
    let login = UpstreamLogin::start(http, &first.id).await?;
    expect_status!(login.callback(http, &code_first).await?, 202);

    // the links of a deleted provider are gone, the account stays
    first.delete().await?;
    let user_none = second.user(email).await?.expect("the user");
    assert_eq!(user_none["federations"], json!([]));
    assert_eq!(user_none["account_type"], "password");

    user.delete().await?;
    second.delete().await
}

/// A provider that points to the mock IdP
struct Upstream {
    http: reqwest::Client,
    admin: HeaderMap,
    url: String,
    id: String,
}

impl Upstream {
    async fn new() -> Result<Self, Box<dyn Error>> {
        serve_mock_idp(upstream_claims);
        let http = reqwest::Client::new();
        let admin = get_auth_headers().await?;
        let url = get_backend_url();
        let base = mock_idp_base();
        let suffix = new_store_id();

        let res = http
            .post(format!("{url}/providers/create"))
            .headers(admin.clone())
            .json(&json!({
                "name": format!("Link Test {suffix}"),
                "typ": "custom",
                "enabled": true,
                "issuer": format!("{base}/{suffix}"),
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "userinfo_endpoint": format!("{base}/userinfo"),
                "use_pkce": true,
                "client_secret_basic": false,
                "client_secret_post": false,
                "auto_onboarding": true,
                "auto_link": false,
                "hide_login": false,
                "client_id": "rauthy",
                "scope": "openid",
            }))
            .send()
            .await?;
        let provider = expect_status_json!(res, 200, Value);

        Ok(Self {
            http,
            admin,
            url,
            id: provider["id"]
                .as_str()
                .expect("the provider id")
                .to_string(),
        })
    }

    async fn delete(self) -> Result<(), Box<dyn Error>> {
        let res = self
            .http
            .delete(format!("{}/providers/{}", self.url, self.id))
            .headers(self.admin)
            .send()
            .await?;
        expect_status!(res, 200);
        Ok(())
    }

    async fn start_link(&self, session: HeaderMap) -> Result<UpstreamLogin, Box<dyn Error>> {
        let res = self.post_link(session.clone()).await?;
        UpstreamLogin::from_response(session, res).await
    }

    async fn unlink(&self, session: HeaderMap) -> Result<reqwest::Response, Box<dyn Error>> {
        let res = self
            .http
            .delete(format!("{}/providers/{}/link", self.url, self.id))
            .headers(session)
            .send()
            .await?;
        Ok(res)
    }

    async fn post_link(&self, session: HeaderMap) -> Result<reqwest::Response, Box<dyn Error>> {
        let res = self
            .http
            .post(format!("{}/providers/{}/link", self.url, self.id))
            .headers(session)
            .json(&ProviderLoginRequest {
                email: None,
                client_id: "rauthy".to_string(),
                redirect_uri: format!("{}/account", self.url),
                scopes: None,
                state: None,
                nonce: None,
                code_challenge: None,
                code_challenge_method: None,
                resource: None,
                pow: get_solved_pow().await,
                pow_solve_dur_ms: None,
                provider_id: self.id.clone(),
                pkce_challenge: base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes())),
                handle: None,
                fwda: None,
                consent: None,
            })
            .send()
            .await?;
        Ok(res)
    }

    async fn user(&self, email: &str) -> Result<Option<Value>, Box<dyn Error>> {
        let res = self
            .http
            .get(format!("{}/users/email/{email}", self.url))
            .headers(self.admin.clone())
            .send()
            .await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(expect_status_json!(res, 200, Value)))
    }
}

/// The `code` that makes the mock IdP answer with this user
fn upstream_code(sub: &str, email: &str) -> String {
    format!("{sub}.{}", email.trim_end_matches("@localhost"))
}

fn upstream_claims(code: &str) -> Value {
    let (sub, email) = code.split_once('.').expect("a code of `upstream_code`");
    json!({
        "sub": sub,
        "email": format!("{email}@localhost"),
        "email_verified": true,
        "given_name": "Upstream",
    })
}
