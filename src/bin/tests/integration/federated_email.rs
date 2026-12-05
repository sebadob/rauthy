//! The email of a federated user is owned by its auth provider, which syncs it from the upstream
//! claim on every login. A local change would be silently reverted by the next upstream login and
//! can lock the account out, so both write paths deny it: the admin `PUT` / `PATCH` and the
//! self-service account update. Positive controls check that local accounts are not affected.

use crate::common::{
    PKCE_VERIFIER, USER_PASSWORD, accept_all, consent_required,
    cookie_csrf_headers_from_res_direct, create_login_user, delete_user, get_auth_headers,
    get_backend_url, get_solved_pow, mock_idp_base, serve_mock_idp, session_headers_with,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::auth_providers::{ProviderCallbackRequest, ProviderLoginRequest};
use rauthy_api_types::generic::Language;
use rauthy_api_types::oidc::LoginConsent;
use rauthy_api_types::users::{UpdateUserRequest, UpdateUserSelfRequest, UserResponse};
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, new_store_id};
use reqwest::header::{self, HeaderMap, HeaderValue};
use std::error::Error;
use std::sync::LazyLock;

/// Every name and address this file's tests create carries this suffix, so two runs on one backend
/// never share a provider, a user, or an issuer.
static SUFFIX: LazyLock<String> = LazyLock::new(|| new_store_id().to_lowercase());
/// The issuer of the test provider, which the backend enforces as unique, so it carries the suffix.
static ISSUER: LazyLock<String> =
    LazyLock::new(|| format!("http://localhost:1/fed-email-{}", *SUFFIX));
/// The upstream email the mock IdP claims for the federated user.
static FED_EMAIL: LazyLock<String> = LazyLock::new(|| format!("fed-email-{}@localhost", *SUFFIX));
/// The upstream user id of the claim set. Federation is looked up per provider and id, so this
/// never collides with the provider of another test.
const FED_SUB: &str = "fed-email-lock-sub";

/// The admin `PUT` denies an email change of a federated user, an unchanged email passes, and
/// every other field stays editable.
#[tokio::test]
async fn test_admin_put_email_change_denied_for_federated_user() -> Result<(), Box<dyn Error>> {
    let fed = FederatedUser::new().await?;
    let url_user = format!("{}/users/{}", fed.backend, fed.user.id);
    let new_email = format!("fed-put-{}@localhost", new_store_id().to_lowercase());

    // a changed email is denied ...
    let res = fed
        .http
        .put(&url_user)
        .headers(fed.admin.clone())
        .json(&UpdateReq::new(&fed.user).email(new_email).build())
        .send()
        .await?;
    let res = expect_status!(res, 400);
    assert!(
        res.text().await?.contains("federated"),
        "the error must explain the federated lock"
    );

    // ... and leaves the stored email untouched
    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);

    // an unchanged email is no change and passes, with an editable field changed along
    let res = fed
        .http
        .put(&url_user)
        .headers(fed.admin.clone())
        .json(
            &UpdateReq::new(&fed.user)
                .given_name("Put".to_string())
                .build(),
        )
        .send()
        .await?;
    expect_status!(res, 200);
    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);
    assert_eq!(user.given_name.as_deref(), Some("Put"));

    fed.delete().await
}

/// The admin `PATCH` denies an email change of a federated user, while patches that do not touch
/// the email still apply.
#[tokio::test]
async fn test_admin_patch_email_change_denied_for_federated_user() -> Result<(), Box<dyn Error>> {
    let fed = FederatedUser::new().await?;
    let url_user = format!("{}/users/{}", fed.backend, fed.user.id);
    let new_email = format!("fed-patch-{}@localhost", new_store_id().to_lowercase());

    let res = fed
        .http
        .patch(&url_user)
        .headers(fed.admin.clone())
        .json(&serde_json::json!({
            "put": [{ "key": "email", "value": new_email }],
            "del": [],
        }))
        .send()
        .await?;
    expect_status!(res, 400);

    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);

    let res = fed
        .http
        .patch(&url_user)
        .headers(fed.admin.clone())
        .json(&serde_json::json!({
            "put": [{ "key": "given_name", "value": "Patch" }],
            "del": [],
        }))
        .send()
        .await?;
    expect_status!(res, 200);
    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);
    assert_eq!(user.given_name.as_deref(), Some("Patch"));

    fed.delete().await
}

/// The self-service account update denies an email change of a federated user, while updates that
/// do not touch the email still apply.
#[tokio::test]
async fn test_self_service_email_change_denied_for_federated_user() -> Result<(), Box<dyn Error>> {
    let fed = FederatedUser::new().await?;
    let url_self = format!("{}/users/{}/self", fed.backend, fed.user.id);
    let new_email = format!("fed-self-{}@localhost", new_store_id().to_lowercase());

    let res = fed
        .http
        .put(&url_self)
        .headers(fed.user_session.clone())
        .json(&UpdateUserSelfRequest {
            email: Some(new_email),
            // the user-values config requires the stored fields to stay present
            given_name: Some(fed.user.given_name.clone().unwrap_or_default()),
            family_name: None,
            language: None,
            password_current: None,
            mfa_code: None,
            password_new: None,
            user_values: None,
        })
        .send()
        .await?;
    let res = expect_status!(res, 400);
    assert!(
        res.text().await?.contains("federated"),
        "the error must explain the federated lock"
    );

    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);

    let res = fed
        .http
        .put(&url_self)
        .headers(fed.user_session.clone())
        .json(&UpdateUserSelfRequest {
            email: None,
            given_name: Some("Self".to_string()),
            family_name: None,
            language: None,
            password_current: None,
            mfa_code: None,
            password_new: None,
            user_values: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);
    let user = get_user(&fed.http, &fed.backend, &fed.admin, &fed.user.email).await?;
    assert_eq!(user.email, *FED_EMAIL);
    assert_eq!(user.given_name.as_deref(), Some("Self"));

    fed.delete().await
}

/// A local account is not federated, so its self-service email change is still accepted and only
/// awaits the confirmation of both addresses.
#[tokio::test]
async fn test_self_service_email_change_accepted_for_local_user() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let http = reqwest::Client::new();
    let email = format!("local-self-{}@localhost", new_store_id().to_lowercase());
    let new_email = format!(
        "local-self-changed-{}@localhost",
        new_store_id().to_lowercase()
    );
    create_login_user(&http, &admin, &email, "Local", USER_PASSWORD).await?;
    let session = session_headers_with(&email, USER_PASSWORD).await;

    let user = get_user(&http, &backend, &admin, &email).await?;
    let res = http
        .put(format!("{backend}/users/{}/self", user.id))
        .headers(session)
        .json(&UpdateUserSelfRequest {
            email: Some(new_email),
            // the user-values config requires it, so the payload has to carry it
            given_name: Some(user.given_name.clone().unwrap_or_default()),
            family_name: None,
            language: None,
            password_current: None,
            mfa_code: None,
            password_new: None,
            user_values: None,
        })
        .send()
        .await?;
    expect_status!(res, 202);

    delete_user(&admin, &email).await
}

/// The federated user of a test: created by one upstream login against the mock IdP, with the
/// admin headers and the authenticated session of the user, and deleted again by the test itself.
struct FederatedUser {
    http: reqwest::Client,
    admin: HeaderMap,
    backend: String,
    user: UserResponse,
    /// the session the login upgraded in place, now authenticated
    user_session: HeaderMap,
}

impl FederatedUser {
    async fn new() -> Result<Self, Box<dyn Error>> {
        let http = reqwest::Client::new();
        let admin = get_auth_headers().await?;
        let backend = get_backend_url();

        cleanup_leftovers(&http, &backend, &admin).await?;
        serve_mock_idp(federated_claims);
        let provider_id = create_provider(&http, &backend, &admin).await?;
        let user_session = federated_login(&http, &backend, &provider_id).await?;
        let user = get_user(&http, &backend, &admin, &FED_EMAIL).await?;

        Ok(Self {
            http,
            admin,
            backend,
            user,
            user_session,
        })
    }

    /// Removes the provider and the user again, so the test leaves nothing behind.
    async fn delete(self) -> Result<(), Box<dyn Error>> {
        delete_provider_by_issuer(&self.http, &self.backend, &self.admin).await?;
        delete_user(&self.admin, &self.user.email).await
    }
}

/// An admin `PUT /users/{id}` that keeps everything of the stored user and overrides single
/// fields, mirroring what the admin UI submits.
struct UpdateReq {
    req: UpdateUserRequest,
}

impl UpdateReq {
    fn new(user: &UserResponse) -> Self {
        Self {
            req: UpdateUserRequest {
                email: user.email.clone(),
                given_name: user.given_name.clone(),
                family_name: user.family_name.clone(),
                // the mock claims no locale, so the federated user carries the default
                language: Some(Language::En),
                password: None,
                roles: user.roles.clone(),
                groups: user.groups.clone(),
                enabled: user.enabled,
                email_verified: user.email_verified,
                user_expires: user.user_expires,
                user_values: None,
            },
        }
    }

    fn email(mut self, email: String) -> Self {
        self.req.email = email;
        self
    }

    fn given_name(mut self, given_name: String) -> Self {
        self.req.given_name = Some(given_name);
        self
    }

    fn build(self) -> UpdateUserRequest {
        self.req
    }
}

/// Deletes a leftover provider by its issuer and a leftover user by its email, so a prior failed
/// run never breaks this one.
async fn cleanup_leftovers(
    http: &reqwest::Client,
    backend: &str,
    admin: &HeaderMap,
) -> Result<(), Box<dyn Error>> {
    delete_provider_by_issuer(http, backend, admin).await?;

    let email = FED_EMAIL.as_str();
    let res = http
        .get(format!("{backend}/users/email/{email}"))
        .headers(admin.clone())
        .send()
        .await?;
    if res.status().as_u16() == 200 {
        let user = expect_status_json!(res, 200, UserResponse);
        let res = http
            .delete(format!("{backend}/users/{}", user.id))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 204);
    }

    Ok(())
}

async fn delete_provider_by_issuer(
    http: &reqwest::Client,
    backend: &str,
    admin: &HeaderMap,
) -> Result<(), Box<dyn Error>> {
    let res = http
        .post(format!("{backend}/providers"))
        .headers(admin.clone())
        .send()
        .await?;
    let providers = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let issuer = ISSUER.as_str();
    for provider in providers {
        if provider["issuer"].as_str() == Some(issuer) {
            let id = provider["id"].as_str().expect("the provider id");
            let res = http
                .delete(format!("{backend}/providers/{id}"))
                .headers(admin.clone())
                .send()
                .await?;
            expect_status!(res, 200);
        }
    }

    Ok(())
}

async fn get_user(
    http: &reqwest::Client,
    backend: &str,
    admin: &HeaderMap,
    email: &str,
) -> Result<UserResponse, Box<dyn Error>> {
    let res = http
        .get(format!("{backend}/users/email/{email}"))
        .headers(admin.clone())
        .send()
        .await?;
    Ok(expect_status_json!(res, 200, UserResponse))
}

async fn create_provider(
    http: &reqwest::Client,
    backend: &str,
    admin: &HeaderMap,
) -> Result<String, Box<dyn Error>> {
    let base = mock_idp_base();
    let res = http
        .post(format!("{backend}/providers/create"))
        .headers(admin.clone())
        .json(&serde_json::json!({
            "name": "Federated Email Lock Test",
            "typ": "custom",
            "enabled": true,
            "issuer": ISSUER.as_str(),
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
    let res = expect_status!(res, 200);
    Ok(res.json::<serde_json::Value>().await?["id"]
        .as_str()
        .expect("the provider id")
        .to_string())
}

/// The claim set the mock IdP answers with, independent of the requested `code`.
fn federated_claims(_code: &str) -> serde_json::Value {
    serde_json::json!({
        "sub": FED_SUB,
        "email": FED_EMAIL.as_str(),
        "email_verified": true,
        "given_name": "Fed",
        "family_name": "Lock",
    })
}

/// One full federated login: an init session, `/providers/login`, then the upstream callback that
/// completes the login and creates the federated user. Returns the session headers of the login,
/// which the callback upgraded in place to an authenticated session of the user.
async fn federated_login(
    http: &reqwest::Client,
    backend: &str,
    provider_id: &str,
) -> Result<HeaderMap, Box<dyn Error>> {
    let res = http.post(format!("{backend}/oidc/session")).send().await?;
    let session_headers = cookie_csrf_headers_from_res_direct(res).await?;

    let challenge = base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()));
    let login = async |consent: Option<LoginConsent>| {
        http.post(format!("{backend}/providers/login"))
            .headers(session_headers.clone())
            .json(&ProviderLoginRequest {
                email: None,
                client_id: "rauthy".to_string(),
                redirect_uri: format!("{backend}/oidc/callback"),
                scopes: None,
                state: None,
                nonce: None,
                // the `rauthy` client requires PKCE, so the downstream challenge must be carried
                code_challenge: Some(challenge.clone()),
                code_challenge_method: Some("S256".to_string()),
                resource: None,
                pow: get_solved_pow().await,
                provider_id: provider_id.to_string(),
                pkce_challenge: challenge.clone(),
                handle: None,
                fwda: None,
                consent,
            })
            .send()
            .await
    };
    // the consent to the `rauthy` client is given before the upstream redirect
    let content = consent_required(login(None).await?).await;
    let res = login(Some(accept_all(&content))).await?;
    let res = expect_status!(res, 202);

    let callback_cookie = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok()?.split_once(';').map(|(c, _)| c.to_string()))
        .find(|c| c.contains("UpstreamAuthCallback="))
        .expect("the upstream callback cookie");
    let location = reqwest::Url::parse(
        res.headers()
            .get(header::LOCATION)
            .expect("the Location header")
            .to_str()?,
    )?;
    let callback_id = location
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .expect("the state in the upstream Location");
    let xsrf_token = res.text().await?;

    let cookies = format!(
        "{}; {callback_cookie}",
        session_headers
            .get(header::COOKIE)
            .expect("the session cookie")
            .to_str()?
    );
    let mut callback_headers = session_headers.clone();
    callback_headers.insert(header::COOKIE, HeaderValue::from_str(&cookies)?);

    let res = http
        .post(format!("{backend}/providers/callback"))
        .headers(callback_headers)
        .json(&ProviderCallbackRequest {
            state: callback_id,
            code: "login".to_string(),
            xsrf_token,
            pkce_verifier: PKCE_VERIFIER.to_string(),
            iss_atproto: None,
        })
        .send()
        .await?;
    expect_status!(res, 202);

    Ok(session_headers)
}
