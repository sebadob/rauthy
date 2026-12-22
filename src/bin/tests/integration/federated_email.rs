//! The email of a federated user is owned by its auth provider, which syncs it from the upstream
//! claim on every login. A local change would be silently reverted by the next upstream login and
//! can lock the account out, so both write paths deny it: the admin `PUT` / `PATCH` and the
//! self-service account update. Positive controls check that local accounts are not affected.

use crate::common::{
    USER_PASSWORD, UpstreamLogin, create_login_user, delete_user, get_auth_headers,
    get_backend_url, mock_idp_base, serve_mock_idp, session_headers_with,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::users::{UpdateUserRequest, UpdateUserSelfRequest, UserResponse};
use rauthy_common::language::Language;
use rauthy_common::utils::new_store_id;
use reqwest::header::HeaderMap;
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
        let login = UpstreamLogin::start(&http, &provider_id).await?;
        expect_status!(login.callback(&http, "login").await?, 202);
        let user = get_user(&http, &backend, &admin, &FED_EMAIL).await?;

        Ok(Self {
            http,
            admin,
            backend,
            user,
            user_session: login.headers,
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

