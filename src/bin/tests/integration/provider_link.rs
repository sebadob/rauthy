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
    let upstream = Upstream::new(false).await?;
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
    assert_eq!(linked["federation_uid"], sub);
    expect_status!(link.callback(http, &code).await?, 404);

    let login = UpstreamLogin::start(http, &upstream.id).await?;
    let res = expect_status!(login.callback(http, &code).await?, 202);
    assert!(res.headers().get(header::LOCATION).is_some());

    let session = session_headers_with(&other.user.email, USER_PASSWORD).await;
    let link = upstream.start_link(session).await?;
    let code = upstream_code(&sub, &other.user.email);
    expect_status!(link.callback(http, &code).await?, 400);
    let user_other = upstream.user(&other.user.email).await?.expect("the user");
    assert_eq!(user_other["federation_uid"], Value::Null);

    user.delete().await?;
    other.delete().await?;
    upstream.delete().await
}

/// A link must be finished by the user and the session that started it.
#[tokio::test]
async fn test_provider_link_session_binding() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(false).await?;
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
        assert_eq!(user["federation_uid"], Value::Null);
    }

    user.delete().await?;
    other.delete().await?;
    upstream.delete().await
}

/// The provider onboards unknown emails, but never while linking.
#[tokio::test]
async fn test_provider_link_other_email() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(false).await?;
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

/// Auto-link only accepts an email that the provider confirms as verified. A user that is linked
/// already can log in without it.
#[tokio::test]
async fn test_provider_auto_link_email_verified() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new(true).await?;
    let http = &upstream.http;
    let user = TestUser::new("Auto Link", USER_PASSWORD).await?;
    let email = &user.user.email;
    let sub = new_store_id();
    let code = upstream_code(&sub, email);
    let code_unverified = format!("{code}.unverified");
    let code_missing = format!("{code}.missing");

    for code in [&code_unverified, &code_missing] {
        let login = UpstreamLogin::start(http, &upstream.id).await?;
        let res = expect_status!(login.callback(http, code).await?, 403);
        assert!(res.text().await?.contains("not linked to this provider"));
        let user = upstream.user(email).await?.expect("the user");
        assert_eq!(user["auth_provider_id"], Value::Null);
        assert_eq!(user["federation_uid"], Value::Null);
    }

    let login = UpstreamLogin::start(http, &upstream.id).await?;
    expect_status!(login.callback(http, &code).await?, 202);
    let linked = upstream.user(email).await?.expect("the linked user");
    assert_eq!(linked["auth_provider_id"], upstream.id);
    assert_eq!(linked["federation_uid"], sub);

    for code in [&code_unverified, &code_missing] {
        let login = UpstreamLogin::start(http, &upstream.id).await?;
        expect_status!(login.callback(http, code).await?, 202);
    }

    user.delete().await?;
    upstream.delete().await
}

/// A provider that points to the mock IdP
struct Upstream {
    http: reqwest::Client,
    admin: HeaderMap,
    url: String,
    id: String,
}

impl Upstream {
    async fn new(auto_link: bool) -> Result<Self, Box<dyn Error>> {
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
                "auto_link": auto_link,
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
        let res = self
            .http
            .post(format!("{}/providers/{}/link", self.url, self.id))
            .headers(session.clone())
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
                provider_id: self.id.clone(),
                pkce_challenge: base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes())),
                handle: None,
                fwda: None,
                consent: None,
            })
            .send()
            .await?;
        UpstreamLogin::from_response(session, res).await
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

/// The `code` that makes the mock IdP answer with this user. The email is verified, unless the code
/// gets a `.unverified` or `.missing` suffix.
fn upstream_code(sub: &str, email: &str) -> String {
    format!("{sub}.{}", email.trim_end_matches("@localhost"))
}

fn upstream_claims(code: &str) -> Value {
    let (sub, rest) = code.split_once('.').expect("a code of `upstream_code`");
    let (email, suffix) = rest.split_once('.').unwrap_or((rest, ""));
    let mut claims = json!({
        "sub": sub,
        "email": format!("{email}@localhost"),
        "given_name": "Upstream",
    });
    if suffix != "missing" {
        claims["email_verified"] = (suffix != "unverified").into();
    }
    claims
}
