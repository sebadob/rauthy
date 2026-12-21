//! Linking an upstream account to an existing user. The intent to link lives in the single-use
//! callback of the upstream login that started it, bound to the user and the session, so a link
//! is only ever finished by the browser that started it, attaches exactly the account that
//! answered to exactly that user, and never logs anyone in.

use crate::apple::{AppleProvider, MockAnswer};
use crate::common::{
    PKCE_VERIFIER, USER_PASSWORD, UpstreamLogin, create_login_user, delete_user, expect_error,
    find_user_by_email, get_auth_headers, get_backend_url, get_solved_pow, init_session,
    mock_idp_base, provider_linked_users, serve_mock_idp, session_headers_with,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::auth_providers::ProviderLoginRequest;
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, new_store_id};
use reqwest::header::{self, HeaderMap, HeaderValue};
use std::error::Error;

/// A link attaches the upstream account to the user, ends without a Location, and the linked
/// account logs that very user in afterwards.
#[tokio::test]
async fn test_link_success_issues_no_code() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let sub = new_sub();
    let code = format!("{sub}.{}", account.local());

    let link = upstream.start_link(&account).await?;
    assert!(
        link.location
            .as_str()
            .starts_with(&format!("{}/authorize?", mock_idp_base())),
        "{}",
        link.location
    );
    let res = expect_status!(link.callback(&upstream.http, &code).await?, 204);
    assert!(
        res.headers().get(header::LOCATION).is_none(),
        "a link issues no auth code"
    );
    let linked = upstream.profile(&account.email).await?;
    assert_eq!(linked["id"], account.id.as_str());
    assert_eq!(linked["auth_provider_id"], upstream.provider_id.as_str());
    assert_eq!(linked["federation_uid"], sub.as_str());
    assert_eq!(upstream.linked_users().await?.len(), 1);

    // the callback of the link is spent
    let res = link.callback(&upstream.http, &code).await?;
    expect_error(res, 404, "Callback Code not found", "repeated link").await;

    // the linked upstream account logs this user in, from a browser that has no session yet
    let session = init_session(&upstream.http).await?;
    let login = UpstreamLogin::start(&upstream.http, &session, &upstream.provider_id).await?;
    let res = expect_status!(login.callback(&upstream.http, &code).await?, 202);
    assert!(res.headers().get(header::LOCATION).is_some());
    assert_eq!(upstream.linked_users().await?.len(), 1, "no second user");

    delete_user(&upstream.admin, &account.email).await?;
    upstream.delete().await
}

/// A link is finished by the session that started it and by no other: not by another logged-in
/// user that got hold of the callback cookie, and not by a session without a user.
#[tokio::test]
async fn test_link_binds_to_starting_session() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let other = Account::new(&upstream).await?;
    let code = format!("{}.{}", new_sub(), account.local());
    let message = "the session does not match the one that started the link";

    let link = upstream.start_link(&account).await?;
    let res = link
        .callback_from(&upstream.http, &other.session, &code)
        .await?;
    expect_error(res, 403, message, "another logged-in user").await;
    // the rejected attempt spent the callback, the starting session cannot finish it either
    let res = link.callback(&upstream.http, &code).await?;
    expect_error(res, 404, "Callback Code not found", "after the rejection").await;

    let link = upstream.start_link(&account).await?;
    let session = init_session(&upstream.http).await?;
    let res = link.callback_from(&upstream.http, &session, &code).await?;
    expect_error(res, 403, message, "a session without a user").await;

    for email in [&account.email, &other.email] {
        let user = upstream.profile(email).await?;
        assert!(user["auth_provider_id"].is_null(), "{user}");
        assert!(user["federation_uid"].is_null(), "{user}");
    }
    assert!(upstream.linked_users().await?.is_empty());

    delete_user(&upstream.admin, &account.email).await?;
    delete_user(&upstream.admin, &other.email).await?;
    upstream.delete().await
}

/// An upstream account that already belongs to a user cannot be linked to another one: the link
/// fails, and neither user changes.
#[tokio::test]
async fn test_link_rejects_identity_of_other_user() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let sub = new_sub();

    // the owner of the upstream account, created by its first login
    let owner_local = format!("link-owner-{}", new_store_id().to_lowercase());
    let owner_email = format!("{owner_local}@localhost");
    let session = init_session(&upstream.http).await?;
    let login = UpstreamLogin::start(&upstream.http, &session, &upstream.provider_id).await?;
    let res = login
        .callback(&upstream.http, &format!("{sub}.{owner_local}"))
        .await?;
    expect_status!(res, 202);
    let owner_before = upstream.profile(&owner_email).await?;
    assert_eq!(owner_before["federation_uid"], sub.as_str());

    // Another user links, and the upstream answers with the account of the owner. It claims the
    // address of the linking user, so the account itself is the only thing left to reject.
    let account = Account::new(&upstream).await?;
    let account_before = upstream.profile(&account.email).await?;
    let link = upstream.start_link(&account).await?;
    let res = link
        .callback(&upstream.http, &format!("{sub}.{}", account.local()))
        .await?;
    let message = "this upstream account is already linked";
    expect_error(res, 400, message, "the account of another user").await;

    assert_eq!(upstream.profile(&account.email).await?, account_before);
    assert_eq!(upstream.profile(&owner_email).await?, owner_before);
    assert_eq!(upstream.linked_users().await?.len(), 1);

    delete_user(&upstream.admin, &account.email).await?;
    delete_user(&upstream.admin, &owner_email).await?;
    upstream.delete().await
}

/// A user that is linked already cannot start another link.
#[tokio::test]
async fn test_link_repeat_is_rejected() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let code = format!("{}.{}", new_sub(), account.local());

    let link = upstream.start_link(&account).await?;
    expect_status!(link.callback(&upstream.http, &code).await?, 204);

    let res = upstream
        .link(&account, &upstream.provider_id, &upstream.provider_id)
        .await?;
    let res = expect_status!(res, 400);
    assert!(
        res.headers().get(header::LOCATION).is_none(),
        "no second upstream login is started"
    );
    let body = res.text().await?;
    assert!(body.contains("user is already federated"), "{body}");

    delete_user(&upstream.admin, &account.email).await?;
    upstream.delete().await
}

/// Two links of one account, both started before either is finished: the first one links the
/// account, the second one finds it linked already when it finishes, and changes nothing.
#[tokio::test]
async fn test_link_finish_rejects_already_linked_user() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let first_sub = new_sub();
    let second_sub = new_sub();

    let first = upstream.start_link(&account).await?;
    let second = upstream.start_link(&account).await?;

    let code = format!("{first_sub}.{}", account.local());
    expect_status!(first.callback(&upstream.http, &code).await?, 204);
    let linked = upstream.profile(&account.email).await?;

    let code = format!("{second_sub}.{}", account.local());
    let res = second.callback(&upstream.http, &code).await?;
    expect_error(res, 400, "user is already federated", "second link").await;

    // the first link stays as it is, and the second upstream account is nobody's
    assert_eq!(upstream.profile(&account.email).await?, linked);
    assert_eq!(linked["federation_uid"], first_sub.as_str());
    assert_eq!(upstream.linked_users().await?.len(), 1);

    delete_user(&upstream.admin, &account.email).await?;
    upstream.delete().await
}

/// The upstream account must have the address of the account it is linked to. Another address
/// fails the link, and it must not onboard a new user for that address instead. Once with a
/// plain provider, once with Apple and a private relay address.
#[tokio::test]
async fn test_link_email_mismatch_creates_no_user() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let account_before = upstream.profile(&account.email).await?;
    let suffix = new_store_id().to_lowercase();
    let sub = new_sub();

    let other_local = format!("link-other-{suffix}");
    let other_email = format!("{other_local}@localhost");
    let link = upstream.start_link(&account).await?;
    let res = link
        .callback(&upstream.http, &format!("{sub}.{other_local}"))
        .await?;
    expect_error(res, 400, "Invalid E-Mail", "plain provider").await;
    assert!(upstream.user(&other_email).await?.is_none());
    assert_eq!(upstream.profile(&account.email).await?, account_before);
    assert!(upstream.linked_users().await?.is_empty());

    // Apple with Hide My Email: the relay address is verified, but it is not the address of the
    // account
    let apple = AppleProvider::create(AppleProvider::request()).await?;
    let relay = format!("{suffix}@privaterelay.appleid.com");
    let answer = MockAnswer {
        scenario: "relay",
        sub: &sub,
        email: &relay,
        first_name: None,
        last_name: None,
    };
    let link = upstream.start_link_at(&account, &apple.id).await?;
    let ticket = apple.ticket(&link, &answer).await?;
    let res = link.callback(&apple.http, &ticket).await?;
    expect_error(res, 400, "Invalid E-Mail", "Apple relay address").await;
    assert!(upstream.user(&relay).await?.is_none());
    assert_eq!(upstream.profile(&account.email).await?, account_before);
    assert!(apple.linked_users().await?.is_empty());

    // an Apple account that comes without any address cannot be linked either
    let answer = MockAnswer {
        scenario: "no_email",
        ..answer
    };
    let link = upstream.start_link_at(&account, &apple.id).await?;
    let ticket = apple.ticket(&link, &answer).await?;
    let res = link.callback(&apple.http, &ticket).await?;
    let message = "No `email` in ID token claims";
    expect_error(res, 400, message, "Apple without an email").await;
    assert_eq!(upstream.profile(&account.email).await?, account_before);
    assert!(apple.linked_users().await?.is_empty());

    // the control: with the address of the account, the very same Apple user is linked
    let answer = MockAnswer {
        scenario: "returning",
        email: &account.email,
        ..answer
    };
    let link = upstream.start_link_at(&account, &apple.id).await?;
    let ticket = apple.ticket(&link, &answer).await?;
    let res = expect_status!(link.callback(&apple.http, &ticket).await?, 204);
    assert!(res.headers().get(header::LOCATION).is_none());
    let linked = upstream.profile(&account.email).await?;
    assert_eq!(linked["auth_provider_id"], apple.id.as_str());
    assert_eq!(linked["federation_uid"], sub.as_str());
    assert_eq!(linked["given_name"], account_before["given_name"]);

    delete_user(&upstream.admin, &account.email).await?;
    apple.delete().await?;
    upstream.delete().await
}

/// A link that was started and never finished leaves nothing behind in the browser: an ordinary
/// provider login from the same session afterwards is a login, and not a link.
#[tokio::test]
async fn test_link_cancel_then_login_is_a_login() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let account_before = upstream.profile(&account.email).await?;

    let res = upstream
        .link(&account, &upstream.provider_id, &upstream.provider_id)
        .await?;
    let res = expect_status!(res, 202);
    // What the browser keeps from the abandoned link, for every request that follows. The
    // callback cookie is left out, because the login below replaces it with its own.
    let mut cookies = account
        .session
        .get(header::COOKIE)
        .ok_or("the session cookie is missing")?
        .to_str()?
        .to_string();
    for cookie in res.headers().get_all(header::SET_COOKIE) {
        let (cookie, _) = cookie.to_str()?.split_once(';').ok_or("a cookie")?;
        if !cookie.contains("UpstreamAuthCallback=") {
            cookies = format!("{cookies}; {cookie}");
        }
    }
    let mut browser = account.session.clone();
    browser.insert(header::COOKIE, HeaderValue::from_str(&cookies)?);
    let abandoned = UpstreamLogin::from_response(&account.session, res).await?;

    // the login of an upstream user that has no account yet
    let sub = new_sub();
    let local = format!("link-login-{}", new_store_id().to_lowercase());
    let email = format!("{local}@localhost");
    let login = UpstreamLogin::start(&upstream.http, &browser, &upstream.provider_id).await?;
    let res = login
        .callback(&upstream.http, &format!("{sub}.{local}"))
        .await?;
    let res = expect_status!(res, 202);
    assert!(
        res.headers().get(header::LOCATION).is_some(),
        "a login ends with an auth code, a link does not"
    );
    let created = upstream.profile(&email).await?;
    assert_eq!(created["auth_provider_id"], upstream.provider_id.as_str());
    assert_eq!(created["federation_uid"], sub.as_str());
    assert_eq!(
        upstream.profile(&account.email).await?,
        account_before,
        "the user of the abandoned link must not be linked"
    );

    // the abandoned link would only expire with its timeout
    let res = upstream
        .http
        .post(format!("{}/dev/provider_callback_expire", upstream.backend))
        .json(&serde_json::json!({ "state": abandoned.state }))
        .send()
        .await?;
    expect_status!(res, 200);
    delete_user(&upstream.admin, &account.email).await?;
    delete_user(&upstream.admin, &email).await?;
    upstream.delete().await
}

/// The provider of the path and the provider of the payload must be the same one.
#[tokio::test]
async fn test_link_provider_id_mismatch() -> Result<(), Box<dyn Error>> {
    let upstream = Upstream::new().await?;
    let account = Account::new(&upstream).await?;
    let other_id = new_store_id();

    for (case, path_id, payload_id) in [
        (
            "another provider in the payload",
            &upstream.provider_id,
            &other_id,
        ),
        (
            "another provider in the path",
            &other_id,
            &upstream.provider_id,
        ),
    ] {
        let res = upstream.link(&account, path_id, payload_id).await?;
        let res = expect_status!(res, 400, case);
        assert!(res.headers().get(header::LOCATION).is_none(), "{case}");
        assert!(res.headers().get(header::SET_COOKIE).is_none(), "{case}");
        let body = res.text().await?;
        assert!(body.contains("provider id mismatch"), "{case}: {body}");
    }
    let user = upstream.profile(&account.email).await?;
    assert!(user["auth_provider_id"].is_null(), "{user}");

    delete_user(&upstream.admin, &account.email).await?;
    upstream.delete().await
}

/// A provider of a single test that points at the mock IdP, which answers with the claims of
/// [`upstream_claims`].
struct Upstream {
    http: reqwest::Client,
    admin: HeaderMap,
    backend: String,
    provider_id: String,
}

impl Upstream {
    async fn new() -> Result<Self, Box<dyn Error>> {
        serve_mock_idp(upstream_claims);
        let http = reqwest::Client::new();
        let admin = get_auth_headers().await?;
        let backend = get_backend_url();

        let base = mock_idp_base();
        let suffix = new_store_id();
        let res = http
            .post(format!("{backend}/providers/create"))
            .headers(admin.clone())
            .json(&serde_json::json!({
                "name": format!("Link Test {suffix}"),
                "typ": "custom",
                "enabled": true,
                "issuer": format!("{base}/link-{suffix}"),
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
            }))
            .send()
            .await?;
        let provider = expect_status_json!(res, 200, serde_json::Value);
        let provider_id = provider["id"]
            .as_str()
            .expect("the provider id")
            .to_string();

        Ok(Self {
            http,
            admin,
            backend,
            provider_id,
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

    /// `POST /providers/{path_id}/link` from the session of `account` like its account page
    /// sends it, with `provider_id` in the payload. Returns the response, whatever its status.
    async fn link(
        &self,
        account: &Account,
        path_id: &str,
        provider_id: &str,
    ) -> Result<reqwest::Response, Box<dyn Error>> {
        let res = self
            .http
            .post(format!("{}/providers/{path_id}/link", self.backend))
            .headers(account.session.clone())
            .json(&ProviderLoginRequest {
                email: Some(account.email.clone()),
                client_id: "rauthy".to_string(),
                redirect_uri: format!("{}/account", self.backend),
                scopes: None,
                state: None,
                nonce: None,
                code_challenge: None,
                code_challenge_method: None,
                resource: None,
                pow: get_solved_pow().await,
                provider_id: provider_id.to_string(),
                pkce_challenge: base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes())),
                handle: None,
                fwda: None,
                consent: None,
            })
            .send()
            .await?;
        Ok(res)
    }

    /// Starts linking `account` to the provider of this test.
    async fn start_link(&self, account: &Account) -> Result<UpstreamLogin, Box<dyn Error>> {
        self.start_link_at(account, &self.provider_id).await
    }

    /// Starts linking `account` to the provider with this id.
    async fn start_link_at(
        &self,
        account: &Account,
        provider_id: &str,
    ) -> Result<UpstreamLogin, Box<dyn Error>> {
        let res = self.link(account, provider_id, provider_id).await?;
        UpstreamLogin::from_response(&account.session, expect_status!(res, 202)).await
    }

    async fn user(&self, email: &str) -> Result<Option<serde_json::Value>, Box<dyn Error>> {
        find_user_by_email(&self.http, &self.admin, email).await
    }

    /// The user as the admin API returns it, without the time of its last login, which is not
    /// what a comparison of two states of a profile is about.
    async fn profile(&self, email: &str) -> Result<serde_json::Value, Box<dyn Error>> {
        let mut user = self.user(email).await?.ok_or("the user does not exist")?;
        if let Some(user) = user.as_object_mut() {
            user.remove("last_login");
        }
        Ok(user)
    }

    /// The users that are linked to the provider of this test.
    async fn linked_users(&self) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
        provider_linked_users(&self.http, &self.admin, &self.provider_id).await
    }
}

/// A local account of a single test: a user with a password, and its authenticated session.
struct Account {
    id: String,
    email: String,
    session: HeaderMap,
}

impl Account {
    async fn new(upstream: &Upstream) -> Result<Self, Box<dyn Error>> {
        let email = format!("link-{}@localhost", new_store_id().to_lowercase());
        let user = create_login_user(
            &upstream.http,
            &upstream.admin,
            &email,
            "Link",
            USER_PASSWORD,
        )
        .await?;
        let session = session_headers_with(&email, USER_PASSWORD).await;

        Ok(Self {
            id: user.id,
            email,
            session,
        })
    }

    /// The local part of the email, which is how [`upstream_claims`] is told the address.
    fn local(&self) -> &str {
        self.email
            .split_once('@')
            .map_or(self.email.as_str(), |(local, _)| local)
    }
}

/// An upstream user id no other test has.
fn new_sub() -> String {
    format!("link-sub-{}", new_store_id().to_lowercase())
}

/// The claim set the mock IdP answers with. The `code` of the callback names the upstream user
/// as `<sub>.<local part of the email>`, which a token request carries without any encoding, so
/// every test picks its own upstream users.
fn upstream_claims(code: &str) -> serde_json::Value {
    let (sub, local) = code.split_once('.').unwrap_or((code, code));
    serde_json::json!({
        "sub": sub,
        "email": format!("{local}@localhost"),
        "email_verified": true,
        "given_name": "Upstream",
        "family_name": "Account",
    })
}
