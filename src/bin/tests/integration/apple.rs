//! Sign in with Apple as an upstream auth provider, against the dev-only fake Apple the test
//! backend serves itself. A test drives a login the way a browser does: it starts the login, lets
//! the fake Apple build the `form_post` response for a scenario, posts that response to the
//! receiver cross-site and without any cookie, and finishes on the callback with the ticket the
//! receiver handed out.

use crate::common::{
    PKCE_VERIFIER, USER_PASSWORD, UpstreamLogin, create_login_user, delete_user, expect_error,
    find_user_by_email, get_auth_headers, get_backend_url, init_session, mock_idp_base,
    provider_linked_users, serve_mock_idp,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::api_keys::{AccessGroup, AccessRights, ApiKeyAccess, ApiKeyRequest};
use rauthy_common::constants::CSRF_HEADER;
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, get_rand, new_store_id};
use rauthy_handlers::dev_only::apple_mock::{
    MOCK_JWK_KID_A, MOCK_JWK_KID_ALT_ONLY, MOCK_JWK_KID_B, MOCK_KEY_ID, MOCK_KEY_ID_2,
    MOCK_PRIVATE_KEY, MOCK_PRIVATE_KEY_2, MOCK_TEAM_ID,
};
use reqwest::header::{self, HeaderMap, HeaderValue};
use std::error::Error;

/// The dev-only fake Apple of the test backend: its issuer, and the base of its endpoints. It is
/// the only issuer besides Apple itself that an Apple provider accepts.
const MOCK_APPLE: &str = "http://localhost:8081/auth/v1/dev/apple";
/// What the receiver answers when a response belongs to no open Apple login.
const CALLBACK_EXPIRED: &str = "callback_expired";
/// A syntactically valid Team ID that is not the one of the fake Apple.
const OTHER_TEAM_ID: &str = "OTHERTEAM1";

/// The rules an Apple provider is saved with: its credentials, its fixed endpoints and flags.
/// Nothing a rejected request carries is stored, and no rejection echoes the private key.
#[tokio::test]
async fn test_apple_provider_config_rules() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let valid = AppleProvider::request();
    let client_id = valid["client_id"].as_str().expect("the Services ID");

    let oversized_key = format!("{}{MOCK_PRIVATE_KEY}", " ".repeat(1024));
    let rejected = [
        (
            "no Apple credentials",
            with(&valid, &["apple"], serde_json::Value::Null),
            "Must at least be a confidential client or use PKCE",
        ),
        (
            "no Apple credentials, with PKCE",
            with(
                &with(&valid, &["apple"], serde_json::Value::Null),
                &["use_pkce"],
                true.into(),
            ),
            "Invalid credentials for this provider type",
        ),
        (
            "a client secret next to the Apple credentials",
            with(&valid, &["client_secret"], "StaticClientSecret".into()),
            "Invalid credentials for this provider type",
        ),
        (
            "Apple credentials for another type",
            with(&valid, &["typ"], "custom".into()),
            "Invalid credentials for this provider type",
        ),
        (
            "no private key",
            with(&valid, &["apple", "private_key"], serde_json::Value::Null),
            "An Apple provider needs a private key",
        ),
        (
            "a private key that is no key",
            with(&valid, &["apple", "private_key"], "not a key".into()),
            "Invalid Apple private key",
        ),
        (
            "a private key over 1024 bytes",
            with(&valid, &["apple", "private_key"], oversized_key.into()),
            "Invalid Apple private key",
        ),
        (
            "an invalid Team ID next to a valid key",
            with(&valid, &["apple", "team_id"], "short".into()),
            "team_id",
        ),
        (
            "a client ID that is no Services ID",
            with(&valid, &["client_id"], "com.example/web".into()),
            "Services ID",
        ),
        (
            "a scope Apple does not have",
            with(&valid, &["scope"], "openid profile".into()),
            "Apple only supports the scopes",
        ),
        (
            "a foreign authorization endpoint",
            with(
                &valid,
                &["authorization_endpoint"],
                "https://evil.example/authorize".into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "the fake authorization endpoint on a foreign host",
            with(
                &valid,
                &["authorization_endpoint"],
                "http://evil.example:8081/auth/v1/dev/apple/authorize".into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "a foreign token endpoint",
            with(
                &valid,
                &["token_endpoint"],
                "https://evil.example/token".into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "a foreign issuer",
            with(&valid, &["issuer"], "https://evil.example".into()),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "a userinfo endpoint",
            with(
                &valid,
                &["userinfo_endpoint"],
                format!("{MOCK_APPLE}/userinfo").into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
    ];
    for (case, request, message) in &rejected {
        let res = http
            .post(format!("{backend}/providers/create"))
            .headers(admin.clone())
            .json(request)
            .send()
            .await?;
        let body = expect_error(res, 400, message, case).await;
        assert_no_private_key(&body, case);
    }

    // none of the rejected requests left a provider behind
    let res = http
        .post(format!("{backend}/providers"))
        .headers(admin.clone())
        .send()
        .await?;
    let providers = expect_status_json!(res, 200, Vec<serde_json::Value>);
    assert!(
        providers.iter().all(|p| p["client_id"] != client_id),
        "a rejected request must not be saved"
    );

    let provider = AppleProvider::create(valid.clone()).await?;
    let created = &provider.created;
    assert_eq!(created["typ"], "apple");
    assert_eq!(created["apple"]["team_id"], MOCK_TEAM_ID);
    assert_eq!(created["apple"]["key_id"], MOCK_KEY_ID);
    assert!(created["client_secret"].is_null(), "{created}");
    assert!(created["userinfo_endpoint"].is_null(), "{created}");
    assert_eq!(created["client_secret_post"], true);
    assert_eq!(created["client_secret_basic"], false);
    assert_eq!(created["use_pkce"], false);
    assert_eq!(
        created["jwks_endpoint"],
        format!("{MOCK_APPLE}/keys"),
        "the JWKS endpoint is set by the server"
    );

    // the flags of an Apple provider are fixed, whatever a request asks for, and a JWKS endpoint
    // of the request is replaced by the one that belongs to the endpoints
    let mut request = provider.update_request();
    request["use_pkce"] = true.into();
    request["client_secret_basic"] = true.into();
    request["client_secret_post"] = false.into();
    request["jwks_endpoint"] = "https://evil.example/keys".into();
    expect_status!(provider.put(&request).await?, 200);
    let stored = provider.listed().await?;
    assert_eq!(stored["use_pkce"], false);
    assert_eq!(stored["client_secret_basic"], false);
    assert_eq!(stored["client_secret_post"], true);
    assert_eq!(stored["jwks_endpoint"], format!("{MOCK_APPLE}/keys"));

    // the rules hold for an update as well
    for (case, request, message) in [
        (
            "update to a foreign token endpoint",
            with(
                &provider.update_request(),
                &["token_endpoint"],
                "https://evil.example/token".into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "update with a userinfo endpoint",
            with(
                &provider.update_request(),
                &["userinfo_endpoint"],
                format!("{MOCK_APPLE}/userinfo").into(),
            ),
            "The endpoints of an Apple provider are fixed",
        ),
        (
            "update with a client secret",
            with(
                &provider.update_request(),
                &["client_secret"],
                "StaticClientSecret".into(),
            ),
            "Invalid credentials for this provider type",
        ),
    ] {
        let body = expect_error(provider.put(&request).await?, 400, message, case).await;
        assert_no_private_key(&body, case);
    }
    let stored = provider.listed().await?;
    assert_eq!(stored["token_endpoint"], format!("{MOCK_APPLE}/token"));
    assert!(stored["userinfo_endpoint"].is_null(), "{stored}");

    provider.delete().await
}

/// The private key is write-only: no response returns it, to an admin or to an API key, and an
/// Apple provider never has a client secret to return.
#[tokio::test]
async fn test_apple_private_key_is_write_only() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let request = AppleProvider::request();

    let res = http
        .post(format!("{backend}/providers/create"))
        .headers(admin.clone())
        .json(&request)
        .send()
        .await?;
    let body = expect_status!(res, 200).text().await?;
    assert_no_private_key(&body, "the create response");
    let created = serde_json::from_str::<serde_json::Value>(&body)?;
    let id = created["id"].as_str().expect("the provider id").to_string();
    let apple = serde_json::json!({ "team_id": MOCK_TEAM_ID, "key_id": MOCK_KEY_ID });
    assert_eq!(created["apple"], apple, "the credentials without the key");
    assert!(created["client_secret"].is_null(), "{created}");

    // an API key that may only read the providers
    let key = ApiKeyRequest {
        name: format!("apple-{}", get_rand(12).to_lowercase()),
        exp: None,
        access: vec![ApiKeyAccess {
            group: AccessGroup::AuthProviders,
            access_rights: vec![AccessRights::Read],
        }],
    };
    let res = http
        .post(format!("{backend}/api_keys"))
        .headers(admin.clone())
        .json(&key)
        .send()
        .await?;
    let secret = expect_status!(res, 200).text().await?;

    // an update that keeps the key must not make it readable either
    let mut update = request.clone();
    update["apple"]["private_key"] = serde_json::Value::Null;
    let res = http
        .put(format!("{backend}/providers/{id}"))
        .headers(admin.clone())
        .json(&update)
        .send()
        .await?;
    let body = expect_status!(res, 200).text().await?;
    assert_no_private_key(&body, "the update response");

    let list_admin = http
        .post(format!("{backend}/providers"))
        .headers(admin.clone());
    let list_api_key = http
        .post(format!("{backend}/providers"))
        .header(header::AUTHORIZATION, format!("API-Key {secret}"));
    for (reader, list) in [("the admin", list_admin), ("the API key", list_api_key)] {
        let body = expect_status!(list.send().await?, 200, reader)
            .text()
            .await?;
        assert_no_private_key(&body, reader);
        let providers = serde_json::from_str::<Vec<serde_json::Value>>(&body)?;
        let listed = providers
            .iter()
            .find(|p| p["id"] == id.as_str())
            .ok_or("the provider is missing in the list")?;
        assert_eq!(listed["apple"], apple, "{reader}");
        assert!(listed["client_secret"].is_null(), "{reader}: {listed}");
    }

    let res = http
        .delete(format!("{backend}/api_keys/{}", key.name))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    let res = http
        .delete(format!("{backend}/providers/{id}"))
        .headers(admin)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

/// The key of a provider is kept by an update without one, a new Key ID needs its key, a failed
/// replacement keeps the old key, and a replaced key signs the very next login.
#[tokio::test]
async fn test_apple_key_rotation() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    expect_status!(provider.login(&user.answer("first")).await?, 202);

    // an update without a key keeps the stored one
    expect_status!(provider.put(&provider.update_request()).await?, 200);
    expect_status!(provider.login(&user.answer("returning")).await?, 202);

    let mut request = provider.update_request();
    request["apple"]["key_id"] = MOCK_KEY_ID_2.into();
    let message = "A new Key ID needs its private key";
    expect_error(provider.put(&request).await?, 400, message, "new Key ID").await;

    request["apple"]["private_key"] = "not a key".into();
    let message = "Invalid Apple private key";
    expect_error(provider.put(&request).await?, 400, message, "invalid key").await;
    // neither rejection touched the stored credentials
    assert_eq!(provider.listed().await?["apple"]["key_id"], MOCK_KEY_ID);
    expect_status!(provider.login(&user.answer("returning")).await?, 202);

    // The fake Apple verifies the client secret with the key that belongs to its `kid`. The
    // first key under the second Key ID is saved, because it is a valid key, but it cannot sign
    // a login: the replaced key is really the one in use.
    request["apple"]["private_key"] = MOCK_PRIVATE_KEY.into();
    expect_status!(provider.put(&request).await?, 200);
    let res = provider.login(&user.answer("returning")).await?;
    expect_error(
        res,
        500,
        "invalid_client",
        "a key that is not the one of its Key ID",
    )
    .await;

    // a new key for an unchanged Key ID is allowed, and it signs the next login
    request["apple"]["private_key"] = MOCK_PRIVATE_KEY_2.into();
    expect_status!(provider.put(&request).await?, 200);
    assert_eq!(provider.listed().await?["apple"]["key_id"], MOCK_KEY_ID_2);
    expect_status!(provider.login(&user.answer("returning")).await?, 202);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// The first login creates the user from the `id_token` and the name the browser sent, every
/// later one keeps what is stored, and each name part counts on its own.
#[tokio::test]
async fn test_apple_login_first_consent_and_repeat() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();

    // the authorization request, exactly as Apple wants it
    let login = provider.start().await?;
    let location = login.location.as_str();
    assert!(
        location.starts_with(&format!("{MOCK_APPLE}/authorize?")),
        "{location}"
    );
    assert!(location.contains("response_mode=form_post"), "{location}");
    assert!(location.contains("scope=name%20email"), "{location}");
    let mut params = login.location.query_pairs().collect::<Vec<_>>();
    params.sort();
    let param = |key: &str| {
        let mut values = params.iter().filter(|(k, _)| k == key).map(|(_, v)| v);
        match (values.next(), values.next()) {
            (Some(value), None) => value.to_string(),
            _ => panic!("expected exactly one `{key}` in {location}"),
        }
    };
    assert_eq!(params.len(), 7, "no parameter besides the expected ones");
    assert_eq!(param("response_type"), "code");
    assert_eq!(param("response_mode"), "form_post");
    assert_eq!(param("scope"), "name email");
    assert_eq!(param("client_id"), provider.client_id());
    assert_eq!(param("state"), login.state);
    let nonce = param("nonce");
    assert!(
        nonce.len() == 32 && nonce.chars().all(|c| c.is_ascii_alphanumeric()),
        "{nonce}"
    );
    assert!(
        param("redirect_uri").ends_with("/auth/v1/providers/form_post"),
        "{location}"
    );
    // it is the Return URL the admin UI shows for the registration at Apple
    let res = provider
        .http
        .get(format!("{}/providers/redirect_uris", provider.backend))
        .headers(provider.admin.clone())
        .send()
        .await?;
    let redirect_uris = expect_status_json!(res, 200, serde_json::Value);
    assert_eq!(redirect_uris["form_post"], param("redirect_uri"));

    // first consent: the browser posts the name next to the code
    let answer = MockAnswer {
        first_name: Some("Ada"),
        last_name: Some("Lovelace"),
        ..user.answer("first")
    };
    let fields = provider.response_fields(&login, &answer).await?;
    let code = field(&fields, "code")?;
    assert!(
        field(&fields, "user").is_ok(),
        "the name of the first consent"
    );
    let res = provider.form_post(&fields).await?;
    let Forward::Ticket(ticket) = forward(res, &login.state).await? else {
        return Err("the first response of a login must be accepted".into());
    };
    assert_ne!(
        ticket, code,
        "the browser never gets the authorization code"
    );
    let res = expect_status!(login.callback(&provider.http, &ticket).await?, 202);
    assert!(
        res.headers().get(header::LOCATION).is_some(),
        "a login ends with the auth code for the client"
    );

    let created = provider.user(&user.email).await?.ok_or("no user created")?;
    assert_eq!(created["given_name"], "Ada");
    assert_eq!(created["family_name"], "Lovelace");
    assert_eq!(created["email"], user.email.as_str());
    assert_eq!(created["email_verified"], true);
    assert_eq!(created["auth_provider_id"], provider.id.as_str());
    assert_eq!(created["federation_uid"], user.sub.as_str());

    // What each later login sends as the name, and what is stored afterwards. An absent part and
    // a part that is no valid name never erase a stored one.
    for (case, scenario, first_name, last_name, stored) in [
        ("no name", "returning", None, None, ("Ada", "Lovelace")),
        (
            "given name only",
            "first",
            Some("Augusta"),
            None,
            ("Augusta", "Lovelace"),
        ),
        (
            "family name only",
            "first",
            None,
            Some("King"),
            ("Augusta", "King"),
        ),
        (
            "an invalid given name",
            "first",
            Some("<script>"),
            Some("Byron"),
            ("Augusta", "Byron"),
        ),
    ] {
        let answer = MockAnswer {
            first_name,
            last_name,
            ..user.answer(scenario)
        };
        expect_status!(provider.login(&answer).await?, 202, case);
        let stored_user = provider
            .user(&user.email)
            .await?
            .ok_or("the user is gone")?;
        assert_eq!(stored_user["id"], created["id"], "{case}");
        assert_eq!(stored_user["given_name"], stored.0, "{case}");
        assert_eq!(stored_user["family_name"], stored.1, "{case}");
        assert_eq!(stored_user["email"], user.email.as_str(), "{case}");
        assert_eq!(stored_user["email_verified"], true, "{case}");
    }
    assert_eq!(provider.linked_users().await?.len(), 1);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// Apple may leave the email out. An unknown user cannot be created without one, a known user
/// logs in and keeps the stored address.
#[tokio::test]
async fn test_apple_login_without_email() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;

    let unknown = AppleUser::new();
    let res = provider.login(&unknown.answer("no_email")).await?;
    expect_error(res, 400, "No `email` in ID token claims", "unknown user").await;
    assert!(provider.user(&unknown.email).await?.is_none());
    assert!(
        provider.linked_users().await?.is_empty(),
        "no user may be created without an email"
    );

    let known = AppleUser::new();
    expect_status!(provider.login(&known.answer("first")).await?, 202);
    let before = provider
        .user(&known.email)
        .await?
        .ok_or("no user created")?;
    expect_status!(provider.login(&known.answer("no_email")).await?, 202);
    let after = provider
        .user(&known.email)
        .await?
        .ok_or("the user is gone")?;
    assert_eq!(after["id"], before["id"]);
    assert_eq!(after["email"], known.email.as_str());
    assert_eq!(after["email_verified"], true);
    assert_eq!(after["given_name"], before["given_name"]);
    assert_eq!(after["family_name"], before["family_name"]);

    delete_user(&provider.admin, &known.email).await?;
    provider.delete().await
}

/// A different address is only taken over when Apple says it is verified, which includes a
/// private relay address. Anything else leaves the stored address alone without failing the
/// login.
#[tokio::test]
async fn test_apple_login_relay_and_email_change() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let suffix = new_store_id().to_lowercase();
    expect_status!(provider.login(&user.answer("first")).await?, 202);
    let created = provider.user(&user.email).await?.ok_or("no user created")?;
    let id = created["id"].as_str().expect("the user id");

    // Hide My Email: a verified relay address
    let relay = format!("{suffix}@privaterelay.appleid.com");
    let answer = MockAnswer {
        email: &relay,
        ..user.answer("relay")
    };
    expect_status!(provider.login(&answer).await?, 202);
    let stored = provider.user_by_id(id).await?;
    assert_eq!(stored["email"], relay.as_str());
    assert_eq!(stored["email_verified"], true);
    assert!(provider.user(&user.email).await?.is_none());

    // a verified new address
    let changed = format!("apple-changed-{suffix}@localhost");
    let answer = MockAnswer {
        email: &changed,
        ..user.answer("returning")
    };
    expect_status!(provider.login(&answer).await?, 202);
    let stored = provider.user_by_id(id).await?;
    assert_eq!(stored["email"], changed.as_str());
    assert_eq!(stored["email_verified"], true);

    // an address that is not verified, not flagged at all, or flagged with something else
    for scenario in ["unverified", "no_verified", "invalid_verified"] {
        let other = format!("apple-{scenario}-{suffix}@localhost").replace('_', "-");
        let answer = MockAnswer {
            email: &other,
            ..user.answer(scenario)
        };
        expect_status!(provider.login(&answer).await?, 202, scenario);
        let stored = provider.user_by_id(id).await?;
        assert_eq!(stored["email"], changed.as_str(), "{scenario}");
        assert_eq!(stored["email_verified"], true, "{scenario}");
        assert!(provider.user(&other).await?.is_none(), "{scenario}");
    }
    assert_eq!(provider.linked_users().await?.len(), 1);

    delete_user(&provider.admin, &changed).await?;
    provider.delete().await
}

/// An `id_token` that fails any single check logs nobody in: no user is created, and an existing
/// user is not touched.
#[tokio::test]
async fn test_apple_rejects_invalid_id_tokens() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let existing = AppleUser::new();
    expect_status!(provider.login(&existing.answer("first")).await?, 202);
    let before = provider.user(&existing.email).await?;
    assert!(before.is_some(), "no user created");

    // each scenario with the reason it must be rejected for
    for (scenario, message) in [
        ("bad_signature", "Invalid JWT Token signature"),
        ("bad_alg", "Unexpected signature algorithm or key id"),
        ("unknown_kid", "cannot find given `kid` in JWKS"),
        ("bad_issuer", "Invalid `iss` in the Apple id_token"),
        ("bad_audience", "Invalid `aud` in the Apple id_token"),
        ("bad_nonce", "Invalid `nonce` in the Apple id_token"),
        ("no_nonce", "Invalid `nonce` in the Apple id_token"),
        ("expired", "Invalid `exp` in the Apple id_token"),
        ("no_sub", "Invalid `sub` in the Apple id_token"),
        ("no_id_token", "Apple returned no id_token"),
        ("malformed_id_token", "Malformed Apple id_token"),
    ] {
        let unknown = AppleUser::new();
        let res = provider.login(&unknown.answer(scenario)).await?;
        assert_rejected(res, message, scenario).await?;
        assert!(provider.user(&unknown.email).await?.is_none(), "{scenario}");

        // The same for the existing user, with a new verified address a valid token would sync.
        let other = AppleUser::new();
        let answer = MockAnswer {
            email: &other.email,
            ..existing.answer(scenario)
        };
        let res = provider.login(&answer).await?;
        assert_rejected(res, message, scenario).await?;
        assert_eq!(provider.user(&existing.email).await?, before, "{scenario}");
        assert!(provider.user(&other.email).await?.is_none(), "{scenario}");
    }
    assert_eq!(provider.linked_users().await?.len(), 1);

    delete_user(&provider.admin, &existing.email).await?;
    provider.delete().await
}

/// The token endpoint of Apple is pinned. The fake one answers with a redirect that would log
/// the user in if it was followed, so a failed login proves it is not.
#[tokio::test]
async fn test_apple_token_request_follows_no_redirect() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();

    let res = provider.login(&user.answer("token_redirect")).await?;
    assert_rejected(res, "HTTP 307", "token_redirect").await?;
    assert!(provider.user(&user.email).await?.is_none());
    assert!(provider.linked_users().await?.is_empty());

    // the very same user logs in when the token endpoint answers itself
    expect_status!(provider.login(&user.answer("first")).await?, 202);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// Apple rotates its signing keys: an `id_token` signed with another published key is accepted
/// next to the ones signed with the key that is already cached.
#[tokio::test]
async fn test_apple_jwks_key_rotation() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();

    expect_status!(provider.login(&user.answer("first")).await?, 202);
    expect_status!(provider.login(&user.answer("key_b")).await?, 202);
    expect_status!(provider.login(&user.answer("returning")).await?, 202);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// A remote key is cached for the key set it came from: the same `kid` in two key sets yields
/// two keys, and a `kid` that one set does not have stays a miss there, while the other set
/// serves it.
#[tokio::test]
async fn test_jwks_cache_is_scoped_by_url() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let backend = get_backend_url();
    let keys = format!("{MOCK_APPLE}/keys");
    let keys_alt = format!("{MOCK_APPLE}/keys_alt");

    let fetch = async |jwks_uri: &str, kid: &str| {
        http.post(format!("{backend}/dev/jwks_fetch"))
            .json(&serde_json::json!({ "jwks_uri": jwks_uri, "kid": kid }))
            .send()
            .await
    };
    // the modulus the key set itself publishes for a `kid`
    let published = async |jwks_uri: &str, kid: &str| -> Result<String, Box<dyn Error>> {
        let res = http.get(jwks_uri).send().await?;
        let jwks = expect_status_json!(res, 200, serde_json::Value);
        let key = jwks["keys"]
            .as_array()
            .and_then(|keys| keys.iter().find(|key| key["kid"] == kid))
            .ok_or("the `kid` is missing in the key set")?;
        Ok(key["n"].as_str().ok_or("an RSA key")?.to_string())
    };

    // twice each: the second answer comes from the cache
    for _ in 0..2 {
        let main = expect_status!(fetch(&keys, MOCK_JWK_KID_A).await?, 200)
            .text()
            .await?;
        let alt = expect_status!(fetch(&keys_alt, MOCK_JWK_KID_A).await?, 200)
            .text()
            .await?;
        assert!(!main.is_empty() && !alt.is_empty());
        assert_ne!(main, alt, "one `kid` in two key sets is two keys");
        assert_eq!(main, published(&keys, MOCK_JWK_KID_A).await?);
        assert_eq!(alt, published(&keys_alt, MOCK_JWK_KID_A).await?);
    }

    // a miss in one key set is cached for that set only, in both directions
    let message = "cannot find given `kid` in JWKS";
    for _ in 0..2 {
        let res = fetch(&keys, MOCK_JWK_KID_ALT_ONLY).await?;
        expect_error(res, 404, message, "a `kid` of the other key set").await;
        let alt_only = expect_status!(fetch(&keys_alt, MOCK_JWK_KID_ALT_ONLY).await?, 200)
            .text()
            .await?;
        assert_eq!(alt_only, published(&keys_alt, MOCK_JWK_KID_ALT_ONLY).await?);

        let res = fetch(&keys_alt, MOCK_JWK_KID_B).await?;
        expect_error(res, 404, message, "a `kid` of the main key set").await;
        let main_b = expect_status!(fetch(&keys, MOCK_JWK_KID_B).await?, 200)
            .text()
            .await?;
        assert_eq!(main_b, published(&keys, MOCK_JWK_KID_B).await?);
    }

    Ok(())
}

/// The receiver rejects a malformed response without touching the login it names, sends any
/// response that belongs to no open Apple login to the callback page as expired, and accepts a
/// valid response exactly once.
#[tokio::test]
async fn test_apple_form_post_rules() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let login = provider.start().await?;
    let fields = provider
        .response_fields(&login, &user.answer("first"))
        .await?;
    let code = field(&fields, "code")?;
    let state = login.state.as_str();
    assert!(
        state.len() == 32 && state.chars().all(|c| c.is_ascii_alphanumeric()),
        "{state}"
    );

    // The receiver is the one exception from the cross-site protection: the callback next to it
    // refuses a cross-site POST, so the header of a response is really checked on this backend.
    let res = provider
        .http
        .post(format!("{}/providers/callback", provider.backend))
        .header("sec-fetch-site", "cross-site")
        .json(&login.callback_request("ticket"))
        .send()
        .await?;
    let message = "cross-origin request forbidden";
    expect_error(res, 400, message, "cross-site callback").await;

    // Every malformed response names the open login, where the case allows it. None of them may
    // use up its one response, which the valid response at the end proves.
    let short_state = &state[..31];
    for (case, body) in [
        (
            "state too short",
            format!("state={short_state}&code={code}"),
        ),
        ("state too long", format!("state={state}x&code={code}")),
        (
            "state with another character",
            format!("state={short_state}-&code={code}"),
        ),
        ("no state", format!("code={code}")),
        (
            "code and error",
            format!("state={state}&code={code}&error=user_cancelled_authorize"),
        ),
        ("neither code nor error", format!("state={state}")),
        (
            "empty code and error",
            format!("state={state}&code=&error="),
        ),
        (
            "duplicated code",
            format!("state={state}&code={code}&code={code}"),
        ),
        (
            "duplicated state",
            format!("state={state}&state={state}&code={code}"),
        ),
        (
            "error with invalid characters",
            format!("state={state}&error=Bad-Error%21"),
        ),
        (
            "code with invalid characters",
            format!("state={state}&code=%3Cscript%3E"),
        ),
        (
            "oversized code",
            format!("state={state}&code={}", "a".repeat(513)),
        ),
    ] {
        let res = provider
            .http
            .post(format!("{}/providers/form_post", provider.backend))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "cross-site")
            .body(body)
            .send()
            .await?;
        let res = expect_status!(res, 400, case);
        assert!(res.headers().get(header::LOCATION).is_none(), "{case}");
        assert!(
            !res.text().await?.contains(&code),
            "{case}: the code must not be echoed"
        );
    }

    // a state no login has
    let unknown = [
        ("state".to_string(), get_rand(32)),
        ("code".to_string(), code.clone()),
    ];
    let res = provider.form_post(&unknown).await?;
    assert_eq!(
        forward(res, &unknown[0].1).await?,
        Forward::Error(CALLBACK_EXPIRED.to_string())
    );

    // The state of a login at a provider that is not Apple: its endpoints are never reached, and
    // nothing listens on this port.
    let upstream = "http://localhost:1";
    let suffix = new_store_id();
    let res = provider
        .http
        .post(format!("{}/providers/create", provider.backend))
        .headers(provider.admin.clone())
        .json(&serde_json::json!({
            "name": format!("Apple form_post Test {suffix}"),
            "typ": "custom",
            "enabled": true,
            "issuer": format!("{upstream}/issuer-{suffix}"),
            "authorization_endpoint": format!("{upstream}/authorize"),
            "token_endpoint": format!("{upstream}/token"),
            "use_pkce": true,
            "client_secret_basic": false,
            "client_secret_post": false,
            "auto_onboarding": false,
            "auto_link": false,
            "hide_login": false,
            "client_id": "rauthy",
            "scope": "openid",
        }))
        .send()
        .await?;
    let other_provider = expect_status_json!(res, 200, serde_json::Value);
    let other_id = other_provider["id"].as_str().expect("the provider id");
    let session = init_session(&provider.http).await?;
    let other_login = UpstreamLogin::start(&provider.http, &session, other_id).await?;
    let other = [
        ("state".to_string(), other_login.state.clone()),
        ("code".to_string(), code.clone()),
    ];
    let res = provider.form_post(&other).await?;
    assert_eq!(
        forward(res, &other_login.state).await?,
        Forward::Error(CALLBACK_EXPIRED.to_string())
    );
    // That login was not touched: its callback is still there, and only this request with a
    // wrong PKCE verifier spends it. A callback that is gone would answer 404.
    let mut request = other_login.callback_request("upstream_code");
    request.pkce_verifier = "invalidVerifier".to_string();
    let res = provider
        .http
        .post(format!("{}/providers/callback", provider.backend))
        .headers(other_login.headers_from(&other_login.session)?)
        .json(&request)
        .send()
        .await?;
    expect_error(res, 401, "invalid PKCE verifier", "non-Apple login").await;
    let res = provider
        .http
        .delete(format!("{}/providers/{other_id}", provider.backend))
        .headers(provider.admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    // the valid response is accepted once, and a replay of it is not
    let res = provider.form_post(&fields).await?;
    let Forward::Ticket(ticket) = forward(res, state).await? else {
        return Err("the login must still be open for its response".into());
    };
    let res = provider.form_post(&fields).await?;
    assert_eq!(
        forward(res, state).await?,
        Forward::Error(CALLBACK_EXPIRED.to_string())
    );
    // the replay did not harm the accepted response
    expect_status!(login.callback(&provider.http, &ticket).await?, 202);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// Concurrent responses for one login: exactly one is accepted, and the login is finished with
/// the name of that one, and with the address of the `id_token`.
#[tokio::test]
async fn test_apple_form_post_race() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let login = provider.start().await?;
    let fields = provider
        .response_fields(&login, &user.answer("first"))
        .await?;
    let code = field(&fields, "code")?;
    // The browser sends an address next to the name. Only the `id_token` says which address the
    // user has, so this one must never show up anywhere.
    let browser_email = format!("apple-browser-{}@localhost", new_store_id().to_lowercase());

    let names = [
        ("Alice", "First"),
        ("Bob", "Second"),
        ("Carol", "Third"),
        ("Dave", "Fourth"),
        ("Erin", "Fifth"),
        ("Frank", "Sixth"),
    ];
    let responses = names.map(|(first_name, last_name)| {
        let user_json = serde_json::json!({
            "name": { "firstName": first_name, "lastName": last_name },
            "email": browser_email,
        });
        [
            ("state".to_string(), login.state.clone()),
            ("code".to_string(), code.clone()),
            ("user".to_string(), user_json.to_string()),
        ]
    });
    let results =
        futures::future::join_all(responses.iter().map(|fields| provider.form_post(fields))).await;

    let mut winner = None;
    for (name, res) in names.iter().zip(results) {
        match forward(res?, &login.state).await? {
            Forward::Ticket(ticket) => {
                assert!(winner.is_none(), "only one response may get a ticket");
                winner = Some((name, ticket));
            }
            Forward::Error(error) => assert_eq!(error, CALLBACK_EXPIRED),
        }
    }
    let ((first_name, last_name), ticket) = winner.ok_or("no response was accepted")?;

    expect_status!(login.callback(&provider.http, &ticket).await?, 202);
    let created = provider.user(&user.email).await?.ok_or("no user created")?;
    assert_eq!(created["given_name"], *first_name);
    assert_eq!(created["family_name"], *last_name);
    assert!(provider.user(&browser_email).await?.is_none());
    assert_eq!(provider.linked_users().await?.len(), 1);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// A cancelled login has used up its one response: a success for the same login that follows it
/// is not accepted, and there is nothing to finish.
#[tokio::test]
async fn test_apple_cancel_then_success_is_rejected() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let login = provider.start().await?;

    let cancel = provider
        .response_fields(&login, &user.answer("cancel"))
        .await?;
    assert!(field(&cancel, "code").is_err(), "a cancel carries no code");
    let res = provider.form_post(&cancel).await?;
    assert_eq!(
        forward(res, &login.state).await?,
        Forward::Error("user_cancelled_authorize".to_string())
    );

    let success = provider
        .response_fields(&login, &user.answer("first"))
        .await?;
    let res = provider.form_post(&success).await?;
    assert_eq!(
        forward(res, &login.state).await?,
        Forward::Error(CALLBACK_EXPIRED.to_string())
    );

    let res = login.callback(&provider.http, &get_rand(32)).await?;
    let message = "No Apple response for this login";
    expect_error(res, 400, message, "callback after a cancel").await;
    assert!(provider.user(&user.email).await?.is_none());

    provider.delete().await
}

/// The callback of a login is single-use and bound to the browser that started it: a wrong
/// ticket spends it, a request without the callback cookie does not get to it at all, and a
/// finished login cannot be finished again.
#[tokio::test]
async fn test_apple_callback_single_use() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let url_callback = format!("{}/providers/callback", provider.backend);

    // a wrong ticket fails, and the right one cannot finish the login anymore
    let login = provider.start().await?;
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    let res = login.callback(&provider.http, &get_rand(32)).await?;
    expect_error(res, 401, "Invalid callback ticket", "wrong ticket").await;
    let res = login.callback(&provider.http, &ticket).await?;
    let message = "Callback Code not found";
    expect_error(res, 404, message, "after a wrong ticket").await;
    assert!(provider.user(&user.email).await?.is_none());

    // The ticket of another login is a wrong ticket as well. That other login is not harmed: it
    // is the one the rest of this test works on and finishes.
    let spent = provider.start().await?;
    provider.ticket(&spent, &user.answer("first")).await?;
    let login = provider.start().await?;
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    let res = spent.callback(&provider.http, &ticket).await?;
    let message = "Invalid callback ticket";
    expect_error(res, 401, message, "the ticket of another login").await;
    assert!(provider.user(&user.email).await?.is_none());

    // without the callback cookie, the state and the ticket are worth nothing
    let res = provider
        .http
        .post(&url_callback)
        .headers(login.session.clone())
        .json(&login.callback_request(&ticket))
        .send()
        .await?;
    let message = "Missing encrypted callback cookie";
    expect_error(res, 403, message, "no callback cookie").await;
    // the same from another browser session
    let res = provider
        .http
        .post(&url_callback)
        .headers(init_session(&provider.http).await?)
        .json(&login.callback_request(&ticket))
        .send()
        .await?;
    expect_error(res, 403, message, "another session").await;
    assert!(provider.user(&user.email).await?.is_none());

    // neither request got to the callback, so the browser that started the login finishes it,
    // and only once
    expect_status!(login.callback(&provider.http, &ticket).await?, 202);
    assert!(provider.user(&user.email).await?.is_some());
    let res = login.callback(&provider.http, &ticket).await?;
    expect_error(res, 404, "Callback Code not found", "repeated callback").await;

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// An expired login takes no response anymore, and a response that was taken before the login
/// expired cannot finish it.
#[tokio::test]
async fn test_apple_callback_expired() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let expire = async |state: &str| {
        provider
            .http
            .post(format!("{}/dev/provider_callback_expire", provider.backend))
            .json(&serde_json::json!({ "state": state }))
            .send()
            .await
    };

    // expired before the response of Apple arrives
    let login = provider.start().await?;
    let fields = provider
        .response_fields(&login, &user.answer("first"))
        .await?;
    expect_status!(expire(&login.state).await?, 200);
    let res = provider.form_post(&fields).await?;
    assert_eq!(
        forward(res, &login.state).await?,
        Forward::Error(CALLBACK_EXPIRED.to_string())
    );
    let res = login.callback(&provider.http, &get_rand(32)).await?;
    let message = "Callback Code not found";
    expect_error(res, 404, message, "expired before the response").await;

    // expired after the response was accepted
    let login = provider.start().await?;
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    expect_status!(expire(&login.state).await?, 200);
    let res = login.callback(&provider.http, &ticket).await?;
    expect_error(res, 404, message, "expired after the response").await;

    assert!(provider.user(&user.email).await?.is_none());
    assert!(provider.linked_users().await?.is_empty());

    provider.delete().await
}

/// A login is finished with the provider it was started with. When the Services ID or the type
/// of the provider changed in between, the response of Apple is not exchanged, and a login that
/// was not started as an Apple login is not finished as one.
#[tokio::test]
async fn test_apple_provider_edit_during_login() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    let message = "The provider configuration changed during the login";

    // another Services ID
    let login = provider.start().await?;
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    let mut edited = provider.update_request();
    let client_id = format!("{}.edited", provider.client_id());
    edited["client_id"] = client_id.as_str().into();
    expect_status!(provider.put(&edited).await?, 200);
    let res = login.callback(&provider.http, &ticket).await?;
    expect_error(res, 400, message, "another Services ID").await;

    // another type: what was an Apple provider becomes a public client with PKCE
    let login = provider.start().await?;
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    let mut custom = edited.clone();
    custom["typ"] = "custom".into();
    custom["apple"] = serde_json::Value::Null;
    custom["use_pkce"] = true.into();
    custom["client_secret_post"] = false.into();
    expect_status!(provider.put(&custom).await?, 200);
    let res = login.callback(&provider.http, &ticket).await?;
    expect_error(res, 400, message, "no Apple provider anymore").await;

    // The other way around: a login that starts at the plain provider has no Apple response to
    // exchange, whatever its callback carries once the provider is an Apple provider.
    let login = provider.start().await?;
    assert!(
        !login.location.as_str().contains("response_mode"),
        "{}",
        login.location
    );
    let apple = with(&edited, &["apple", "private_key"], MOCK_PRIVATE_KEY.into());
    expect_status!(provider.put(&apple).await?, 200);
    let res = login.callback(&provider.http, &get_rand(32)).await?;
    let message = "No Apple login was started for this callback";
    expect_error(res, 400, message, "an Apple provider by now").await;

    assert!(provider.user(&user.email).await?.is_none());
    assert!(provider.linked_users().await?.is_empty());

    // a login that starts after the edits uses the new Services ID and works
    let login = provider.start().await?;
    assert!(
        login
            .location
            .query_pairs()
            .any(|(k, v)| k == "client_id" && v == client_id.as_str()),
        "{}",
        login.location
    );
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    expect_status!(login.callback(&provider.http, &ticket).await?, 202);

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// With `auto_link`, an existing local account is only linked when Apple says the matching
/// address is verified. Anything else would hand the account to whoever claims its email.
#[tokio::test]
async fn test_apple_auto_link_needs_verified_email() -> Result<(), Box<dyn Error>> {
    let mut request = AppleProvider::request();
    request["auto_link"] = true.into();
    let provider = AppleProvider::create(request).await?;

    // The local account, and an Apple user that claims its address.
    let user = AppleUser::new();
    let local = create_login_user(
        &provider.http,
        &provider.admin,
        &user.email,
        "Local",
        USER_PASSWORD,
    )
    .await?;

    for scenario in ["unverified", "no_verified", "invalid_verified"] {
        let res = provider.login(&user.answer(scenario)).await?;
        expect_error(res, 403, "already exists", scenario).await;
        let stored = provider
            .user(&user.email)
            .await?
            .ok_or("the user is gone")?;
        assert!(stored["auth_provider_id"].is_null(), "{scenario}: {stored}");
        assert!(stored["federation_uid"].is_null(), "{scenario}: {stored}");
    }
    assert!(provider.linked_users().await?.is_empty());

    expect_status!(provider.login(&user.answer("returning")).await?, 202);
    let stored = provider
        .user(&user.email)
        .await?
        .ok_or("the user is gone")?;
    assert_eq!(stored["id"], local.id.as_str(), "no second account");
    assert_eq!(stored["auth_provider_id"], provider.id.as_str());
    assert_eq!(stored["federation_uid"], user.sub.as_str());
    assert_eq!(stored["given_name"], "Local", "no name was sent");

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// The name of an Apple user is sent by the browser and signed by nobody, so it is never part of
/// the claims a mapping rule is evaluated on. A claim of the `id_token` itself is.
#[tokio::test]
async fn test_apple_claim_mappings_ignore_browser_name() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let suffix = new_store_id().to_lowercase();
    let user = AppleUser::new();
    // what the browser sends as both parts of the name, and what every name rule looks for
    let name = "Granted";

    // the targets must exist before the provider can be saved
    let role_name = format!("apple_name_{suffix}");
    let role_claim = format!("apple_claim_{suffix}");
    let mut role_ids = Vec::with_capacity(2);
    for role in [&role_name, &role_claim] {
        let res = http
            .post(format!("{backend}/roles"))
            .headers(admin.clone())
            .json(&serde_json::json!({ "role": role }))
            .send()
            .await?;
        let role = expect_status_json!(res, 200, serde_json::Value);
        role_ids.push(role["id"].as_str().expect("the role id").to_string());
    }

    let name_rule = |path: &str| {
        serde_json::json!({
            "claim_path": path,
            "claim_value": name,
            "typ": "role",
            "target": role_name,
        })
    };
    let mut request = AppleProvider::request();
    request["claim_mappings"] = serde_json::json!([
        name_rule("$.given_name"),
        name_rule("$.family_name"),
        name_rule("$.name"),
        name_rule("$.name.firstName"),
        name_rule("$.name.lastName"),
        name_rule("$.user.name.firstName"),
        name_rule("$..firstName"),
        name_rule("$..lastName"),
        // the control: the email is a claim of the `id_token`
        {
            "claim_path": "$.email",
            "claim_value": user.email,
            "typ": "role",
            "target": role_claim,
        },
    ]);
    let provider = AppleProvider::create(request).await?;

    let first = MockAnswer {
        first_name: Some(name),
        last_name: Some(name),
        ..user.answer("first")
    };
    // on the login that creates the user, and on the next one that updates it
    for answer in [first, first] {
        expect_status!(provider.login(&answer).await?, 202);
        let stored = provider.user(&user.email).await?.ok_or("no user created")?;
        assert_eq!(stored["given_name"], name, "the name itself is applied");
        assert_eq!(stored["family_name"], name);
        assert_eq!(
            stored["roles"],
            serde_json::json!([role_claim]),
            "only the rule on a claim of the id_token may grant its role"
        );
    }

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await?;
    for id in role_ids {
        let res = http
            .delete(format!("{backend}/roles/{id}"))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 200);
    }

    Ok(())
}

/// An `idp_hint` that names an Apple provider, here one that is hidden on the login page.
/// `config-test.toml` enables the consent, which leaves the login of a hint to the login page, so
/// this test continues like the page does: it starts the login at the hinted provider from the
/// session of the page.
#[tokio::test]
async fn test_apple_idp_hint() -> Result<(), Box<dyn Error>> {
    let mut request = AppleProvider::request();
    request["hide_login"] = true.into();
    let provider = AppleProvider::create(request).await?;
    let user = AppleUser::new();
    let redirect_uri = format!("{}/oidc/callback", provider.backend);
    let challenge = base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()));

    let res = provider
        .http
        .get(format!(
            "{}/oidc/authorize?client_id=rauthy&redirect_uri={redirect_uri}&response_type=code\
            &code_challenge={challenge}&code_challenge_method=S256&idp_hint={}",
            provider.backend, provider.id
        ))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let session_cookie = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok()?.split_once(';').map(|(c, _)| c.to_string()))
        .find(|c| c.contains("RauthySession="))
        .ok_or("the login page sets no session cookie")?;
    let html = res.text().await?;
    assert!(
        html.contains(&provider.id),
        "the login page knows the hidden provider of the hint"
    );
    let (_, csrf_token) = html
        .split_once("<template id=\"tpl_csrf_token\">")
        .ok_or("the hint must lead to the login page")?;
    let (csrf_token, _) = csrf_token
        .split_once("</template>")
        .ok_or("unclosed CSRF token template")?;

    let mut session = HeaderMap::new();
    session.insert(header::COOKIE, HeaderValue::from_str(&session_cookie)?);
    session.insert(CSRF_HEADER, HeaderValue::from_str(csrf_token)?);
    let login = UpstreamLogin::start(&provider.http, &session, &provider.id).await?;
    let location = login.location.as_str();
    assert!(
        location.starts_with(&format!("{MOCK_APPLE}/authorize?")),
        "{location}"
    );
    assert!(location.contains("response_mode=form_post"), "{location}");

    // the login of the hint ends with the auth code for the client that asked for it
    let ticket = provider.ticket(&login, &user.answer("first")).await?;
    let res = expect_status!(login.callback(&provider.http, &ticket).await?, 202);
    let location = res
        .headers()
        .get(header::LOCATION)
        .ok_or("no Location after the login")?
        .to_str()?;
    assert!(
        location.starts_with(&format!("{redirect_uri}?code=")),
        "{location}"
    );

    delete_user(&provider.admin, &user.email).await?;
    provider.delete().await
}

/// The user ids of Apple only mean something for one Team ID, and nothing for another kind of
/// provider. With linked users, neither may change. Without them, both may.
#[tokio::test]
async fn test_apple_identity_change_with_linked_users() -> Result<(), Box<dyn Error>> {
    let provider = AppleProvider::create(AppleProvider::request()).await?;
    let user = AppleUser::new();
    expect_status!(provider.login(&user.answer("first")).await?, 202);

    // another Team ID, with a key for it
    let mut other_team = provider.request.clone();
    other_team["apple"]["team_id"] = OTHER_TEAM_ID.into();
    // another type: what was an Apple provider becomes a public client with PKCE
    let mut custom = provider.update_request();
    custom["typ"] = "custom".into();
    custom["apple"] = serde_json::Value::Null;
    custom["use_pkce"] = true.into();
    custom["client_secret_post"] = false.into();

    let message = "This provider has linked users";
    for (case, request) in [("another Team ID", &other_team), ("another type", &custom)] {
        expect_error(provider.put(request).await?, 400, message, case).await;
    }
    let stored = provider.listed().await?;
    assert_eq!(stored["typ"], "apple");
    assert_eq!(stored["apple"]["team_id"], MOCK_TEAM_ID);
    // the linked user still logs in
    expect_status!(provider.login(&user.answer("returning")).await?, 202);

    // every other change is fine with linked users
    let mut renamed = provider.update_request();
    renamed["name"] = "Apple Test Renamed".into();
    expect_status!(provider.put(&renamed).await?, 200);

    delete_user(&provider.admin, &user.email).await?;
    assert!(provider.linked_users().await?.is_empty());

    expect_status!(provider.put(&other_team).await?, 200);
    assert_eq!(provider.listed().await?["apple"]["team_id"], OTHER_TEAM_ID);
    expect_status!(provider.put(&custom).await?, 200);
    let stored = provider.listed().await?;
    assert_eq!(stored["typ"], "custom");
    assert!(stored["apple"].is_null(), "{stored}");
    assert!(
        stored["client_secret"].is_null(),
        "the private key must not carry over as a client secret: {stored}"
    );

    provider.delete().await
}

/// The other direction: a plain provider cannot become an Apple provider while users are linked
/// to it, because Apple would never report their upstream user ids.
#[tokio::test]
async fn test_apple_type_change_to_apple_with_linked_users() -> Result<(), Box<dyn Error>> {
    serve_mock_idp(plain_claims);
    let base = mock_idp_base();
    let suffix = new_store_id().to_lowercase();
    // a plain provider at the mock IdP, which `AppleProvider` works on like on any other
    let provider = AppleProvider::create(serde_json::json!({
        "name": format!("Apple Type Change Test {suffix}"),
        "typ": "custom",
        "enabled": true,
        "issuer": format!("{base}/apple-type-change-{suffix}"),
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
    .await?;

    // a user of the plain provider, which the `code` of the callback names for the mock IdP
    let local = format!("apple-plain-{suffix}");
    let email = format!("{local}@localhost");
    let login = provider.start().await?;
    expect_status!(login.callback(&provider.http, &local).await?, 202);
    assert_eq!(provider.linked_users().await?.len(), 1);

    let apple = AppleProvider::request();
    let message = "This provider has linked users";
    expect_error(provider.put(&apple).await?, 400, message, "to Apple").await;
    let stored = provider.listed().await?;
    assert_eq!(stored["typ"], "custom");
    assert!(stored["apple"].is_null(), "{stored}");

    // without the linked user, the very same request is accepted
    delete_user(&provider.admin, &email).await?;
    expect_status!(provider.put(&apple).await?, 200);
    let stored = provider.listed().await?;
    assert_eq!(stored["typ"], "apple");
    assert_eq!(stored["apple"]["team_id"], MOCK_TEAM_ID);

    provider.delete().await
}

/// The user and the scenario the fake Apple answers one login with.
#[derive(Clone, Copy)]
pub struct MockAnswer<'a> {
    /// What the fake Apple does, see the scenarios of the `apple_mock`.
    pub scenario: &'a str,
    pub sub: &'a str,
    pub email: &'a str,
    /// Only sent to the browser by the scenario `first`, which sends its default name when
    /// neither part is given.
    pub first_name: Option<&'a str>,
    pub last_name: Option<&'a str>,
}

/// An Apple user of a single test, with a `sub` and an email no other test has.
struct AppleUser {
    sub: String,
    email: String,
}

impl AppleUser {
    fn new() -> Self {
        let id = new_store_id().to_lowercase();
        Self {
            sub: format!("001999.{id}.0001"),
            email: format!("apple-{id}@localhost"),
        }
    }

    fn answer<'a>(&'a self, scenario: &'a str) -> MockAnswer<'a> {
        MockAnswer {
            scenario,
            sub: &self.sub,
            email: &self.email,
            first_name: None,
            last_name: None,
        }
    }
}

/// Where the receiver sends the browser: on to the callback page with a ticket for the accepted
/// response, or with an error.
#[derive(Debug, PartialEq)]
pub enum Forward {
    Ticket(String),
    Error(String),
}

/// An Apple provider of a single test, which points at the fake Apple and has a Services ID of
/// its own, together with what a test needs to work on it.
pub struct AppleProvider {
    /// Follows no redirect: the receiver answers with one, and a test reads it.
    pub http: reqwest::Client,
    pub admin: HeaderMap,
    pub backend: String,
    pub id: String,
    /// The request the provider was created with.
    pub request: serde_json::Value,
    /// The response of the creation.
    pub created: serde_json::Value,
}

impl AppleProvider {
    /// A valid request for an Apple provider that points at the fake Apple.
    pub fn request() -> serde_json::Value {
        let id = new_store_id().to_lowercase();
        serde_json::json!({
            "name": format!("Apple Test {id}"),
            "typ": "apple",
            "enabled": true,
            "issuer": MOCK_APPLE,
            "authorization_endpoint": format!("{MOCK_APPLE}/authorize"),
            "token_endpoint": format!("{MOCK_APPLE}/token"),
            "use_pkce": false,
            "client_secret_basic": false,
            "client_secret_post": true,
            "auto_onboarding": true,
            "auto_link": false,
            "hide_login": false,
            "client_id": format!("com.example.{id}"),
            "scope": "name email",
            "apple": {
                "team_id": MOCK_TEAM_ID,
                "key_id": MOCK_KEY_ID,
                "private_key": MOCK_PRIVATE_KEY,
            },
        })
    }

    pub async fn create(request: serde_json::Value) -> Result<Self, Box<dyn Error>> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let admin = get_auth_headers().await?;
        let backend = get_backend_url();

        let res = http
            .post(format!("{backend}/providers/create"))
            .headers(admin.clone())
            .json(&request)
            .send()
            .await?;
        let created = expect_status_json!(res, 200, serde_json::Value);
        let id = created["id"].as_str().expect("the provider id").to_string();

        Ok(Self {
            http,
            admin,
            backend,
            id,
            request,
            created,
        })
    }

    /// The Services ID the provider was created with.
    fn client_id(&self) -> &str {
        self.request["client_id"].as_str().expect("the Services ID")
    }

    /// The request the provider was created with, without the private key: what an update
    /// sends to keep the stored key.
    fn update_request(&self) -> serde_json::Value {
        with(
            &self.request,
            &["apple", "private_key"],
            serde_json::Value::Null,
        )
    }

    /// `PUT /providers/{id}` with `request`, whatever its status.
    async fn put(&self, request: &serde_json::Value) -> Result<reqwest::Response, Box<dyn Error>> {
        let res = self
            .http
            .put(format!("{}/providers/{}", self.backend, self.id))
            .headers(self.admin.clone())
            .json(request)
            .send()
            .await?;
        Ok(res)
    }

    /// The provider as the admin list returns it.
    async fn listed(&self) -> Result<serde_json::Value, Box<dyn Error>> {
        let res = self
            .http
            .post(format!("{}/providers", self.backend))
            .headers(self.admin.clone())
            .send()
            .await?;
        expect_status_json!(res, 200, Vec<serde_json::Value>)
            .into_iter()
            .find(|p| p["id"] == self.id.as_str())
            .ok_or("the provider is missing in the list".into())
    }

    pub async fn delete(self) -> Result<(), Box<dyn Error>> {
        let res = self
            .http
            .delete(format!("{}/providers/{}", self.backend, self.id))
            .headers(self.admin)
            .send()
            .await?;
        expect_status!(res, 200);
        Ok(())
    }

    /// The users that are linked to this provider.
    pub async fn linked_users(&self) -> Result<Vec<serde_json::Value>, Box<dyn Error>> {
        provider_linked_users(&self.http, &self.admin, &self.id).await
    }

    async fn user(&self, email: &str) -> Result<Option<serde_json::Value>, Box<dyn Error>> {
        find_user_by_email(&self.http, &self.admin, email).await
    }

    /// The user with this id, for a test that changes its email.
    async fn user_by_id(&self, id: &str) -> Result<serde_json::Value, Box<dyn Error>> {
        let res = self
            .http
            .get(format!("{}/users/{id}", self.backend))
            .headers(self.admin.clone())
            .send()
            .await?;
        Ok(expect_status_json!(res, 200, serde_json::Value))
    }

    /// Starts a login at this provider in a new browser session.
    async fn start(&self) -> Result<UpstreamLogin, Box<dyn Error>> {
        let session = init_session(&self.http).await?;
        UpstreamLogin::start(&self.http, &session, &self.id).await
    }

    /// Follows a started login to the fake Apple, and returns the fields of the `form_post` it
    /// makes the browser send for `answer`.
    pub async fn response_fields(
        &self,
        login: &UpstreamLogin,
        answer: &MockAnswer<'_>,
    ) -> Result<Vec<(String, String)>, Box<dyn Error>> {
        let mut url = login.location.clone();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("mock", answer.scenario)
                .append_pair("sub", answer.sub)
                .append_pair("email", answer.email);
            if let Some(first_name) = answer.first_name {
                query.append_pair("first_name", first_name);
            }
            if let Some(last_name) = answer.last_name {
                query.append_pair("last_name", last_name);
            }
        }
        let res = self
            .http
            .get(url)
            .header(header::ACCEPT, "application/json")
            .send()
            .await?;
        let body = expect_status_json!(res, 200, serde_json::Value);
        assert_eq!(
            body["action"],
            format!("{}/providers/form_post", self.backend),
            "Apple posts its response to the registered Return URL"
        );

        let fields = body["fields"]
            .as_object()
            .ok_or("the fake Apple returned no fields")?
            .iter()
            .map(|(key, value)| {
                let value = value.as_str().expect("a form field is a string");
                (key.clone(), value.to_string())
            })
            .collect();
        Ok(fields)
    }

    /// Posts `fields` to the receiver like a browser that comes from Apple: as a cross-site form
    /// POST without any cookie. Returns the response, whatever its status.
    pub async fn form_post(
        &self,
        fields: &[(String, String)],
    ) -> Result<reqwest::Response, Box<dyn Error>> {
        let res = self
            .http
            .post(format!("{}/providers/form_post", self.backend))
            .header(header::ORIGIN, "https://appleid.apple.com")
            .header("sec-fetch-site", "cross-site")
            .header("sec-fetch-mode", "navigate")
            .header("sec-fetch-dest", "document")
            .form(fields)
            .send()
            .await?;
        Ok(res)
    }

    /// Lets the fake Apple answer a started login and posts that response to the receiver.
    /// Returns the ticket the browser is sent on to the callback page with.
    pub async fn ticket(
        &self,
        login: &UpstreamLogin,
        answer: &MockAnswer<'_>,
    ) -> Result<String, Box<dyn Error>> {
        let fields = self.response_fields(login, answer).await?;
        let res = self.form_post(&fields).await?;
        match forward(res, &login.state).await? {
            Forward::Ticket(ticket) => Ok(ticket),
            Forward::Error(error) => Err(format!("the receiver answered with `{error}`").into()),
        }
    }

    /// One full login in a new browser session. Returns the response of the callback, whatever
    /// its status.
    async fn login(&self, answer: &MockAnswer<'_>) -> Result<reqwest::Response, Box<dyn Error>> {
        let login = self.start().await?;
        let ticket = self.ticket(&login, answer).await?;
        login.callback(&self.http, &ticket).await
    }
}

/// Reads the `303` of the receiver: the browser always goes on to the callback page, with the
/// `state` of the login and a ticket, or with nothing but an error.
async fn forward(res: reqwest::Response, state: &str) -> Result<Forward, Box<dyn Error>> {
    let res = expect_status!(res, 303);
    assert!(
        res.headers().get(header::SET_COOKIE).is_none(),
        "the receiver has no session and sets no cookie"
    );
    let location = res
        .headers()
        .get(header::LOCATION)
        .ok_or("the receiver sent no Location")?
        .to_str()?;
    // the Location is a path on this backend
    let url = reqwest::Url::parse(&format!("http://localhost{location}"))?;
    assert_eq!(url.path(), "/auth/v1/providers/callback", "{location}");

    let params = url.query_pairs().collect::<Vec<_>>();
    match params.as_slice() {
        [(key_state, value_state), (key_code, ticket)]
            if key_state == "state" && key_code == "code" =>
        {
            assert_eq!(value_state, state, "{location}");
            assert!(
                ticket.len() == 32 && ticket.chars().all(|c| c.is_ascii_alphanumeric()),
                "{location}"
            );
            Ok(Forward::Ticket(ticket.to_string()))
        }
        [(key, error)] if key == "error" => Ok(Forward::Error(error.to_string())),
        _ => Err(format!("unexpected Location of the receiver: {location}").into()),
    }
}

/// The value of one field of a `form_post` response.
fn field(fields: &[(String, String)], key: &str) -> Result<String, Box<dyn Error>> {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, value)| value.clone())
        .ok_or(format!("the response has no `{key}`").into())
}

/// `request` with the value at `path` replaced, or added when it has none. A `null` there is the
/// same as leaving the field out.
fn with(request: &serde_json::Value, path: &[&str], value: serde_json::Value) -> serde_json::Value {
    let mut request = request.clone();
    let mut target = &mut request;
    for key in path {
        target = &mut target[*key];
    }
    *target = value;
    request
}

/// Asserts that a login was rejected for the expected reason. The status differs with the check
/// that fails, a login is rejected by any client or server error.
async fn assert_rejected(
    res: reqwest::Response,
    message: &str,
    scenario: &str,
) -> Result<(), Box<dyn Error>> {
    let status = res.status().as_u16();
    let body = res.text().await?;
    assert!(
        status >= 400,
        "{scenario}: the login must be rejected - got {status}: {body}"
    );
    assert!(
        body.contains(message),
        "{scenario}: expected `{message}` in: {body}"
    );
    Ok(())
}

/// The claim set the mock IdP answers a login at a plain provider with. The `code` of the
/// callback is the upstream user id and the local part of the email at once.
fn plain_claims(code: &str) -> serde_json::Value {
    serde_json::json!({
        "sub": code,
        "email": format!("{code}@localhost"),
        "email_verified": true,
        "given_name": "Plain",
        "family_name": "Provider",
    })
}

/// Asserts that a response body carries no part of an Apple private key.
fn assert_no_private_key(body: &str, context: &str) {
    assert!(
        !body.contains("PRIVATE KEY"),
        "{context}: the response contains a PEM"
    );
    let key_lines = MOCK_PRIVATE_KEY
        .lines()
        .chain(MOCK_PRIVATE_KEY_2.lines())
        .filter(|line| !line.is_empty() && !line.starts_with("-----"));
    for line in key_lines {
        assert!(
            !body.contains(line),
            "{context}: the response contains a part of the private key"
        );
    }
}
