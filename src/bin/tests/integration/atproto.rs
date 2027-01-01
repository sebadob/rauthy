use crate::common::{
    USER_PASSWORD, accept_all, consent_required, cookie_csrf_headers_from_res_direct,
    create_login_user, delete_user, get_auth_headers, get_backend_url, get_solved_pow,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::auth_providers::{ProviderCallbackRequest, ProviderLoginRequest};
use rauthy_api_types::oidc::LoginConsent;
use rauthy_common::sha256;
use rauthy_common::utils::base64_url_encode;
use rauthy_error::{Error, ErrorResponseType};
use rauthy_handlers::dev_only::atproto_mock::{MOCK_EMAIL, TOKEN_FAIL_CODE};
use reqwest::header::{self, HeaderMap, HeaderValue, LOCATION};
use std::error::Error as StdError;

const PKCE_VERIFIER: &str = "Vt8qLm2xRd7kZw3nYb5jHs9fGc4tPa6eUq1oIy0rNx8dKe2wMz7vBh4jSf6gDa3cQp";
/// The did:web identifier of the test backend. Its dev handlers serve the mock ATProto documents
/// at the canonical paths, `localhost:8081` is the port the test recipe pins.
const DID: &str = "did:web:localhost%3A8081";

/// The ATProto integration scenarios as one test: the ones around the mocked `getSession`
/// account must never run beside each other, so the module runs as a single test.
#[tokio::test]
async fn test_atproto() -> Result<(), Box<dyn StdError>> {
    atproto_login_flow().await?;
    atproto_never_auto_links().await?;
    atproto_token_exchange_failure().await?;
    atproto_callback_state_binding().await?;
    atproto_dpop_nonce_is_per_login().await?;
    Ok(())
}

/// The full ATProto login flow against the backend's own mock ATProto server: the identifier
/// resolves via the dev-handler documents, the pushed request and the token exchange hit the
/// mocked endpoints, and the user is created from the mocked `getSession` email.
async fn atproto_login_flow() -> Result<(), Box<dyn StdError>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    // delete a user left behind by an earlier crashed run, so this test can always run
    if user_exists(&http, &auth_headers, MOCK_EMAIL).await? {
        delete_user(&auth_headers, MOCK_EMAIL).await?;
    }

    let (session_headers, authorize_url, xsrf_token) =
        atproto_login_start(&http, &backend_url).await?;

    // follow the redirect to the mocked authorization endpoint, which sends the browser back to
    // rauthy's provider callback with the pushed state
    let (code, state, iss) = mock_authorize_callback(&authorize_url).await?;

    let res = http
        .post(format!("{backend_url}/providers/callback"))
        .headers(session_headers.clone())
        .json(&ProviderCallbackRequest {
            code,
            state,
            xsrf_token,
            pkce_verifier: PKCE_VERIFIER.to_string(),
            iss_atproto: Some(iss),
        })
        .send()
        .await?;
    expect_status!(res, 202);

    // the user was created from the mocked `getSession` email
    assert!(
        user_exists(&http, &auth_headers, MOCK_EMAIL).await?,
        "the user created from the mocked email"
    );
    delete_user(&auth_headers, MOCK_EMAIL).await?;

    Ok(())
}

/// A failing token exchange must yield a clean error instead of a panic: the mocked token
/// endpoint refuses the marker code with a 500.
async fn atproto_token_exchange_failure() -> Result<(), Box<dyn StdError>> {
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    let (session_headers, authorize_url, xsrf_token) =
        atproto_login_start(&http, &backend_url).await?;

    // the state and issuer of the pushed request, while the code is replaced by the one the
    // mocked token endpoint refuses
    let (_code, state, iss) = mock_authorize_callback(&authorize_url).await?;

    let res = http
        .post(format!("{backend_url}/providers/callback"))
        .headers(session_headers.clone())
        .json(&ProviderCallbackRequest {
            code: TOKEN_FAIL_CODE.to_string(),
            state,
            xsrf_token,
            pkce_verifier: PKCE_VERIFIER.to_string(),
            iss_atproto: Some(iss),
        })
        .send()
        .await?;
    let res = expect_status!(res, 500);
    let err = res.json::<Error>().await?;
    assert!(err.message.contains("ATProto"), "{}", err.message);

    // the backend is still healthy
    let res = http.get(format!("{backend_url}/ping")).send().await?;
    expect_status!(res, 200);

    Ok(())
}

/// A callback state must belong to the session completing the callback: the state pushed for one
/// login, submitted in the callback of another session, is rejected by the client before the
/// state is consumed.
async fn atproto_callback_state_binding() -> Result<(), Box<dyn StdError>> {
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    let (_headers_a, authorize_url_a, _xsrf_a) = atproto_login_start(&http, &backend_url).await?;
    let (code_a, state_a, iss_a) = mock_authorize_callback(&authorize_url_a).await?;

    // a second login whose session must not accept the state pushed for the first one
    let (headers_b, _authorize_url_b, xsrf_b) = atproto_login_start(&http, &backend_url).await?;

    let res = http
        .post(format!("{backend_url}/providers/callback"))
        .headers(headers_b.clone())
        .json(&ProviderCallbackRequest {
            code: code_a,
            state: state_a,
            xsrf_token: xsrf_b,
            pkce_verifier: PKCE_VERIFIER.to_string(),
            iss_atproto: Some(iss_a),
        })
        .send()
        .await?;
    let res = expect_status!(res, 403);

    let err = res.json::<Error>().await?;
    assert_eq!(err.error, ErrorResponseType::Forbidden);
    assert!(
        err.message.contains("state mismatch"),
        "the rejection names the state mismatch: {}",
        err.message
    );

    Ok(())
}

/// Two logins must not share a DPoP nonce: each pushed request carries the proof of its own
/// login, and the mocked server binds every issued nonce to the flow that requested it and
/// rejects proofs presenting any other nonce. If the nonce were cached per server instead of
/// per login, the second login would present the nonce of the first one and be rejected.
async fn atproto_dpop_nonce_is_per_login() -> Result<(), Box<dyn StdError>> {
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    // two logins back to back against the same authority: the second one reads whatever the
    // first left behind, so a nonce cached per server instead of per login leaks here and the
    // pushed request of the second login is rejected
    let (_, authorize_url_a, _) = atproto_login_start(&http, &backend_url).await?;
    let (_, authorize_url_b, _) = atproto_login_start(&http, &backend_url).await?;

    assert_ne!(
        authorize_url_a, authorize_url_b,
        "each login pushes its own request"
    );

    Ok(())
}

/// Opens a session, finds the ATProto provider, and starts a login with the mock DID, returning
/// the session headers with the upstream callback cookie merged in, the authorization endpoint,
/// and the xsrf token of the callback.
async fn atproto_login_start(
    http: &reqwest::Client,
    backend_url: &str,
) -> Result<(HeaderMap, String, String), Box<dyn StdError>> {
    let res = http
        .post(format!("{backend_url}/oidc/session"))
        .send()
        .await?;
    let mut session_headers = cookie_csrf_headers_from_res_direct(res).await?;

    let res = http
        .get(format!("{backend_url}/providers/minimal"))
        .send()
        .await?;
    let providers = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let provider_id = providers
        .into_iter()
        .find(|p| p["name"].as_str() == Some("ATProto"))
        .map(|p| p["id"].as_str().expect("the provider id").to_string())
        .ok_or("the ATProto provider is missing - set `atproto.enable = true`")?;

    let pkce_challenge = base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()));

    let provider_login = async |consent: Option<LoginConsent>| {
        http.post(format!("{backend_url}/providers/login"))
            .headers(session_headers.clone())
            .json(&ProviderLoginRequest {
                email: None,
                client_id: "rauthy".to_string(),
                redirect_uri: format!("{backend_url}/oidc/callback"),
                scopes: None,
                state: None,
                nonce: None,
                // the `rauthy` client requires PKCE, so the downstream challenge must be carried
                code_challenge: Some(pkce_challenge.clone()),
                code_challenge_method: Some("S256".to_string()),
                resource: None,
                pow: get_solved_pow().await,
                pow_solve_dur_ms: None,
                provider_id: provider_id.clone(),
                pkce_challenge: pkce_challenge.clone(),
                handle: Some(DID.to_string()),
                fwda: None,
                consent,
            })
            .send()
            .await
            .unwrap()
    };
    let res = provider_login(None).await;
    // the consent of the downstream client may be asked for first
    let res = if res.status().as_u16() == 400 {
        let content = consent_required(res).await;
        provider_login(Some(accept_all(&content))).await
    } else {
        res
    };
    let res = expect_status!(res, 202);

    let callback_cookie = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok()?.split_once(';').map(|(c, _)| c.to_string()))
        .find(|c| c.contains("UpstreamAuthCallback="))
        .expect("the upstream callback cookie");
    let authorize_url = res
        .headers()
        .get(LOCATION)
        .expect("the authorize location")
        .to_str()?
        .to_string();
    let xsrf_token = res.text().await?;

    let cookies = format!(
        "{}; {callback_cookie}",
        session_headers.get(header::COOKIE).unwrap().to_str()?,
    );
    session_headers.insert(header::COOKIE, HeaderValue::from_str(&cookies)?);

    Ok((session_headers, authorize_url, xsrf_token))
}

/// Visits the mocked authorization endpoint and returns the code, state, and issuer it sends
/// back to rauthy's provider callback.
async fn mock_authorize_callback(
    authorize_url: &str,
) -> Result<(String, String, String), Box<dyn StdError>> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let res = http.get(authorize_url).send().await?;
    let res = expect_status!(res, 302);
    let location = reqwest::Url::parse(
        res.headers()
            .get(LOCATION)
            .expect("the callback location")
            .to_str()?,
    )?;
    let params = location.query_pairs().collect::<Vec<_>>();
    let param = |key: &str| {
        params.iter().find(|(k, _)| k.as_ref() == key).map_or_else(
            || panic!("missing `{key}` in the callback location"),
            |(_, v)| v.to_string(),
        )
    };
    Ok((param("code"), param("state"), param("iss")))
}

/// Whether a user with this email exists, used to clean up leftovers and to confirm the
/// onboarding created the account.
async fn user_exists(
    http: &reqwest::Client,
    auth_headers: &HeaderMap,
    email: &str,
) -> Result<bool, Box<dyn StdError>> {
    let res = http
        .get(format!("{}/users", get_backend_url()))
        .headers(auth_headers.clone())
        .send()
        .await?;
    let users: Vec<serde_json::Value> = res.json().await?;
    Ok(users
        .iter()
        .any(|user| user["email"].as_str() == Some(email)))
}

/// An ATProto login must never auto-link: the mocked `getSession` email matches an existing,
/// unlinked local account, and the login is rejected instead of linking it. The upstream email
/// comes from a user-hosted document and can never be verified, so auto-linking would hand the
/// account to anyone who adds the victim's email to their own ATProto identity.
async fn atproto_never_auto_links() -> Result<(), Box<dyn StdError>> {
    let auth_headers = get_auth_headers().await?;
    let http = reqwest::Client::new();

    // an existing local account with the mocked email, linked to no provider
    create_login_user(&http, &auth_headers, MOCK_EMAIL, "ATProto", USER_PASSWORD).await?;

    let (session_headers, authorize_url, xsrf_token) =
        atproto_login_start(&http, &get_backend_url()).await?;
    let (code, state, iss) = mock_authorize_callback(&authorize_url).await?;

    let res = http
        .post(format!("{}/providers/callback", get_backend_url()))
        .headers(session_headers.clone())
        .json(&ProviderCallbackRequest {
            code,
            state,
            xsrf_token,
            pkce_verifier: PKCE_VERIFIER.to_string(),
            iss_atproto: Some(iss),
        })
        .send()
        .await?;
    let res = expect_status!(res, 403);
    let err = res.json::<Error>().await?;
    assert_eq!(err.error, ErrorResponseType::Forbidden);
    assert!(
        err.message.contains("already exists"),
        "the rejection names the existing account: {}",
        err.message
    );

    // the account is untouched and gets cleaned up with the test
    delete_user(&auth_headers, MOCK_EMAIL).await?;

    Ok(())
}
