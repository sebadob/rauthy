use crate::common::{
    CLIENT_ID, CLIENT_SECRET, PASSWORD, TestClientSetup, TestUser, USER_PASSWORD, USERNAME,
    assert_code_invalid_grant, assert_refresh_invalid_grant, authorization_response_params,
    authorization_response_params_decoded, code_state_from_headers, cookie_csrf_headers_from_res,
    create_test_client, decode_claims, delete_test_client, get_auth_headers, get_backend_url,
    get_client, get_issuer, get_solved_pow, get_token_set_init_client, password_token_set_for,
    put_client, refresh, send_login, session_headers, update_request,
};
use crate::{expect_status, expect_status_json};
use actix_web::{App, HttpResponse, HttpServer, http, web};
use aws_lc_rs::{digest, signature};
use ed25519_compact::Noise;
use jiff::Timestamp;
use pretty_assertions::assert_eq;
use rauthy_api_types::clients::{ClientResponse, NewClientRequest, UpdateClientRequest};
use rauthy_api_types::generic::KeepAliveResponse;
use rauthy_api_types::oidc::{
    GrantType, JktClaim, LoginRefreshRequest, LoginRequest, TokenInfo, TokenRequest,
    TokenRevocationRequest, TokenValidationRequest,
};
use rauthy_api_types::users::UserResponse;
use rauthy_common::constants::{
    APPLICATION_JSON, DPOP_TOKEN_ENDPOINT, HEADER_DPOP_NONCE, RAUTHY_ADMIN_ROLE, TOKEN_DPOP,
};
use rauthy_common::utils::{
    base64_encode, base64_url_encode, base64_url_no_pad_decode, base64_url_no_pad_encode, get_rand,
};
use rauthy_data::entity::dpop_proof::{DPoPClaims, DPoPHeader};
use rauthy_data::entity::jwk::{JWKS, JWKSPublicKey, JwkKeyPairType};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::JwtTokenType;
use rauthy_service::token_set::TokenSet;
use reqwest::header::AUTHORIZATION;
use std::error::Error;
use std::fmt::Write;
use std::net::TcpStream;
use std::sync::OnceLock;
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::time;

/// a `state` that would inject its own `iss` if the server did not encode it
const INJECTING_STATE: &str = "orig&iss=https://attacker.example.com/";
const INJECTING_STATE_ENC: &str = "orig%26iss%3Dhttps%3A%2F%2Fattacker.example.com%2F";
/// `init_client` requires PKCE - without a challenge, `/authorize` would fail for another reason
const CHALLENGE_PLAIN: &str = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";

fn assert_not_consent_exempt(refresh_token: &str) {
    let claims = decode_claims(refresh_token);
    assert!(
        claims.get("consent_exempt").is_none_or(|v| v == false),
        "{claims}"
    );
}

// This is a very long running test - run it manually as a single test
// maybe moving it into its own module would work, so it does not block the others
#[tokio::test]
#[ignore = "long-running JWK rotation test that invalidates tokens of other tests"]
async fn test_certs() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    eprintln!("backend_url: {}", backend_url);
    let auth_headers = get_auth_headers().await?;

    // get current certs
    let url = format!("{}/oidc/certs", backend_url);
    let res = reqwest::get(&url).await?;
    let certs = expect_status_json!(res, 200, JWKS);
    assert_eq!(certs.keys.len(), 4);

    // for _ in 1..1000 {
    //     reqwest::get(&url).await.unwrap();
    // }
    // rotate JWKs
    let url_rotate = format!("{}/oidc/rotate_jwk", backend_url);
    let res = reqwest::Client::new()
        .post(&url_rotate)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    // get all certs and check for the new ones
    let res = reqwest::get(&url).await?;
    let new_certs = expect_status_json!(res, 200, JWKS);
    assert_eq!(new_certs.keys.len(), 8);

    Ok(())
}

// RFC 9207 - the `error=login_required` redirect must carry `state` and exactly one `iss`
#[tokio::test]
async fn test_authorize_prompt_none_without_session() -> Result<(), Box<dyn Error>> {
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let url = format!(
        "{}/oidc/authorize?client_id=init_client&redirect_uri={}&response_type=code&code_challenge={}&prompt=none&state={}",
        get_backend_url(),
        redirect_uri,
        CHALLENGE_PLAIN,
        INJECTING_STATE_ENC,
    );
    let res = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .get(&url)
        .send()
        .await?;
    let res = expect_status!(res, 302);

    let params = authorization_response_params(&res)?;
    assert!(
        params
            .iter()
            .any(|(k, v)| k == "error" && v == "login_required")
    );
    assert_eq!(params.iter().filter(|(k, _)| k == "iss").count(), 1);
    assert!(!params.iter().any(|(k, _)| k == "code"));

    let decoded = authorization_response_params_decoded(&res)?;
    assert_eq!(decoded.iter().filter(|(k, _)| k == "iss").count(), 1);
    assert!(
        decoded
            .iter()
            .any(|(k, v)| k == "iss" && v == &format!("{}/", get_issuer()))
    );
    assert!(
        decoded
            .iter()
            .any(|(k, v)| k == "state" && v == INJECTING_STATE)
    );

    Ok(())
}

/// Creates (or re-creates) a public client with the wildcard redirect_uri
/// `{backend_url}/wildcard/*`, so that the prefix match alone would accept every URI below it.
async fn wildcard_redirect_client(client_id: &str) -> Result<String, Box<dyn Error>> {
    let backend_url = get_backend_url();
    let auth_headers = get_auth_headers().await?;
    let client = reqwest::Client::new();

    // ignore the result - only needed when the test runs against a used backend
    let _ = client
        .delete(format!("{backend_url}/clients/{client_id}"))
        .headers(auth_headers.clone())
        .send()
        .await?;

    let wildcard = format!("{backend_url}/wildcard/");
    let res = client
        .post(format!("{backend_url}/clients"))
        .headers(auth_headers)
        .json(&NewClientRequest {
            id: client_id.to_string(),
            secret: None,
            name: None,
            confidential: false,
            redirect_uris: vec![format!("{wildcard}*")],
            post_logout_redirect_uris: None,
            consent: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(wildcard)
}

fn challenge_s256() -> String {
    base64_url_encode(digest::digest(&digest::SHA256, CHALLENGE_PLAIN.as_bytes()).as_ref())
}

fn authorize_url_s256(client_id: &str, redirect_uri: &str, extra: &str) -> String {
    let challenge_s256 = challenge_s256();
    let mut url = reqwest::Url::parse(&format!("{}/oidc/authorize", get_backend_url())).unwrap();
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("code_challenge", &challenge_s256)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", "X");
    format!("{url}{extra}")
}

// With a wildcard registration, the prefix match alone would accept all of these.
#[tokio::test]
async fn test_authorize_rejects_reserved_query_key_in_redirect_uri() -> Result<(), Box<dyn Error>> {
    let client_id = "redirect-wildcard-query";
    let wildcard = wildcard_redirect_client(client_id).await?;
    let good_redirect_uri = format!("{wildcard}cb?foo=bar");

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    // the same URI without a reserved key is accepted
    let res = client
        .get(authorize_url_s256(client_id, &good_redirect_uri, ""))
        .send()
        .await?;
    expect_status!(res, 200);

    for (bad_redirect_uri, _reserved) in [
        (format!("{good_redirect_uri}&iss=x"), "iss"),
        (format!("{good_redirect_uri}&code=x"), "code"),
        (format!("{good_redirect_uri}&state"), "state"),
        (format!("{good_redirect_uri}&code%5B%5D=x"), "code"),
        (
            format!("{good_redirect_uri}&error.description=x"),
            "error_description",
        ),
    ] {
        for prompt in ["", "&prompt=none"] {
            let res = client
                .get(authorize_url_s256(client_id, &bad_redirect_uri, prompt))
                .send()
                .await?;
            let res = expect_status!(res, 400, "{bad_redirect_uri} / prompt: '{prompt}'");
            assert!(res.headers().get(reqwest::header::LOCATION).is_none());
            let body = res.text().await?;
            assert!(body.contains("`redirect_uri` must not contain reserved query param"));
        }
    }

    // POST must stay uniform for correct and wrong passwords to avoid leaking account information.
    let res = client
        .get(authorize_url_s256(client_id, &good_redirect_uri, ""))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;
    let url_auth = format!("{}/oidc/authorize", get_backend_url());

    let login = |password: &str, redirect_uri: &str| LoginRequest {
        pow_solve_dur_ms: None,
        email: Some(USERNAME.to_string()),
        password: Some(password.to_string()),
        pow: String::new(),
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: Some("X".to_string()),
        nonce: None,
        code_challenge: Some(challenge_s256()),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };

    let bad_redirect_uri = format!("{good_redirect_uri}&iss=x");
    for password in [PASSWORD, "IAmSoWrong1337"] {
        let mut req_login = login(password, &bad_redirect_uri);
        req_login.pow = get_solved_pow().await;
        let res = client
            .post(&url_auth)
            .headers(headers.clone())
            .json(&req_login)
            .send()
            .await?;
        let res = expect_status!(res, 400);
        assert!(
            !res.headers()
                .contains_key(reqwest::header::WWW_AUTHENTICATE)
        );
        let body: ErrorResponse = res.json().await?;
        assert_eq!(body.error, ErrorResponseType::InvalidCredentials);
        assert_eq!(body.message, "Invalid user credentials");
    }

    // the same login without the reserved key succeeds
    let mut req_login = login(PASSWORD, &good_redirect_uri);
    req_login.pow = get_solved_pow().await;
    let res = send_login(&client, &url_auth, &headers, req_login).await;
    let res = expect_status!(res, 202);
    let location = res
        .headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()?;
    assert!(
        location.starts_with(&format!("{good_redirect_uri}&code=")),
        "{location}"
    );
    let decoded = authorization_response_params_decoded(&res)?;
    assert_eq!(decoded.iter().filter(|(k, _)| k == "iss").count(), 1);
    assert_eq!(decoded.iter().filter(|(k, _)| k == "code").count(), 1);

    Ok(())
}

// The 401 of a login page whose own session has timed out must be tellable apart from a credential
// failure without reading the message: only the first one carries `x-session-expired`.
#[tokio::test]
async fn test_authorize_post_marks_expired_session() -> Result<(), Box<dyn Error>> {
    let client_id = "init_client";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let url_auth = format!("{}/oidc/authorize", get_backend_url());

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let res = client
        .get(authorize_url_s256(client_id, redirect_uri, ""))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let login = LoginRequest {
        pow_solve_dur_ms: None,
        email: Some(USERNAME.to_string()),
        password: Some("IAmSoWrong1337".to_string()),
        pow: get_solved_pow().await,
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: Some("X".to_string()),
        nonce: None,
        code_challenge: Some(challenge_s256()),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };

    // With a live `Init` session a rejected password is an interactive form error.
    let res = client
        .post(&url_auth)
        .headers(headers.clone())
        .json(&login)
        .send()
        .await?;
    let res = expect_status!(res, 400);
    assert!(
        !res.headers()
            .contains_key(reqwest::header::WWW_AUTHENTICATE)
    );
    assert!(!res.headers().contains_key("x-session-expired"));
    let body: ErrorResponse = res.json().await?;
    assert_eq!(body.error, ErrorResponseType::InvalidCredentials);

    // the same page after its session is gone: the login never reaches the credentials at all, and
    // the PoW is not validated either - the header is the only signal the UI gets
    let mut no_session = headers;
    no_session.remove(reqwest::header::COOKIE);
    let mut without_pow = login;
    without_pow.pow = String::new();
    let res = client
        .post(&url_auth)
        .headers(no_session)
        .json(&without_pow)
        .send()
        .await?;
    let has_header = res.headers().get("x-session-expired").is_some();
    assert_eq!(res.headers()[reqwest::header::WWW_AUTHENTICATE], "OAuth");
    let status = res.status();
    let body = res.text().await?;
    assert_eq!(status, 401, "expected 401 - body: {body}");
    assert!(has_header, "the header is the signal - body: {body}");

    Ok(())
}

// The login page's idle ticker: `GET /keep_alive` must be valid with an `Init` session, its answer
// is the deadline the next beat is scheduled from, and the beat itself is what keeps the session.
#[tokio::test]
async fn test_keep_alive_beats_for_the_login_page() -> Result<(), Box<dyn Error>> {
    let client_id = "init_client";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let url_keep_alive = format!("{}/keep_alive", get_backend_url());

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    // the document request of a login page is what opens its `Init` session
    let res = client
        .get(authorize_url_s256(client_id, redirect_uri, ""))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let first = keep_alive_deadline(&client, &url_keep_alive, headers.clone()).await?;
    let delta = first - Timestamp::now().as_second();
    assert!(delta > 60, "the deadline has to be in the future: {delta}");
    assert!(
        delta < 24 * 3600,
        "the deadline has to be a SESSION_TIMEOUT: {delta}"
    );

    // the beat is the keep-alive: `last_seen` is only refreshed when it is older than 10 s, and
    // exactly that distance is what makes the second answer move
    time::sleep(Duration::from_secs(11)).await;
    let second = keep_alive_deadline(&client, &url_keep_alive, headers.clone()).await?;
    assert!(
        second > first,
        "the beat must refresh the session: {first} -> {second}"
    );

    // an `Auth` session - the account dashboard and the admin UI - answers the same way
    let (auth_headers, _ts) = session_headers().await;
    let auth = keep_alive_deadline(&client, &url_keep_alive, auth_headers).await?;
    assert!(
        auth > Timestamp::now().as_second(),
        "an Auth session must answer a deadline: {auth}"
    );

    // no session at all is the very same signal as on the login endpoint
    let mut no_cookie = headers;
    no_cookie.remove(reqwest::header::COOKIE);
    let res = client
        .get(&url_keep_alive)
        .headers(no_cookie)
        .send()
        .await?;
    let has_header = res.headers().get("x-session-expired").is_some();
    let status = res.status();
    let body = res.text().await?;
    assert_eq!(status, 401, "expected 401 - body: {body}");
    assert!(has_header, "the header is the signal - body: {body}");

    Ok(())
}

async fn keep_alive_deadline(
    client: &reqwest::Client,
    url: &str,
    headers: reqwest::header::HeaderMap,
) -> Result<i64, Box<dyn Error>> {
    let res = client.get(url).headers(headers).send().await?;
    let status = res.status();
    let body = res.text().await?;
    assert_eq!(status, 200, "expected 200 - body: {body}");
    Ok(serde_json::from_str::<KeepAliveResponse>(&body)?
        .timeout
        .unix_timestamp())
}

// RFC 6749 §3.1.2 - a fragment would swallow `code` / `iss`, and the wildcard would let it through
#[tokio::test]
async fn test_authorize_rejects_fragment_in_redirect_uri() -> Result<(), Box<dyn Error>> {
    let client_id = "redirect-wildcard-fragment";
    let wildcard = wildcard_redirect_client(client_id).await?;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;

    let res = client
        .get(authorize_url_s256(client_id, &format!("{wildcard}cb"), ""))
        .send()
        .await?;
    expect_status!(res, 200);

    for bad_redirect_uri in [
        format!("{wildcard}cb#/callback?iss=https%3A%2F%2Fattacker.example%2F"),
        format!("{wildcard}cb#"),
    ] {
        for prompt in ["", "&prompt=none"] {
            let res = client
                .get(authorize_url_s256(client_id, &bad_redirect_uri, prompt))
                .send()
                .await?;
            let res = expect_status!(res, 400, "{bad_redirect_uri} / prompt: '{prompt}'");
            assert!(res.headers().get(reqwest::header::LOCATION).is_none());
            let body = res.text().await?;
            assert!(
                body.contains("`redirect_uri` must not contain any of: # ,"),
                "{body}"
            );
        }
    }

    Ok(())
}

#[tokio::test]
async fn test_authorization_code_flow() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();

    // ############################################################################
    // ########################## flow with plain pkce ############################
    // ############################################################################
    println!("\nStarting authorization code flow with plain pkce");

    // Step 1: GET /authorize for the CSRF token and simulate UI login
    let challenge_plain = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let query = format!(
        "client_id=init_client&redirect_uri={}&response_type=code",
        redirect_uri
    );
    let query_pkce = format!("{}&code_challenge={}", query, challenge_plain);
    let url_auth = format!("{}/oidc/authorize?{}", backend_url, query_pkce);
    println!("GET: {}", url_auth);
    let mut res = reqwest::get(&url_auth).await?;
    res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    // Step 2: POST /authorize with CSRF token cookie
    let nonce = get_rand(32);
    let mut req_login = LoginRequest {
        pow_solve_dur_ms: None,
        email: Some(USERNAME.to_string()),
        password: Some("IAmSoWrong1337".to_string()),
        pow: get_solved_pow().await,
        client_id: CLIENT_ID.to_string(),
        redirect_uri: redirect_uri.to_owned(),
        scopes: None,
        state: Some(INJECTING_STATE.to_string()),
        nonce: Some(nonce.clone()),
        code_challenge: Some(challenge_plain.to_owned()),
        code_challenge_method: Some("plain".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };
    // An email-only submission must not expose whether the account exists.
    for email in [USERNAME, "nonexistent@example.test"] {
        let mut email_step = req_login.clone();
        email_step.email = Some(email.to_string());
        email_step.password = None;
        email_step.pow = get_solved_pow().await;
        let res = reqwest::Client::new()
            .post(&url_auth)
            .headers(headers.clone())
            .json(&email_step)
            .send()
            .await?;
        let res = expect_status!(res, 400);
        assert!(
            !res.headers()
                .contains_key(reqwest::header::WWW_AUTHENTICATE)
        );
        let body: ErrorResponse = res.json().await?;
        assert_eq!(body.error, ErrorResponseType::PasswordRequired);
        assert_eq!(body.message, "Password required");
    }

    req_login.pow = get_solved_pow().await;
    let res = reqwest::Client::new()
        .post(&url_auth)
        .headers(headers.clone())
        .json(&req_login)
        .send()
        .await?;
    // A rejected password is an application error in the interactive form.
    let res = expect_status!(res, 400);
    assert!(
        !res.headers()
            .contains_key(reqwest::header::WWW_AUTHENTICATE)
    );
    let body: ErrorResponse = res.json().await?;
    assert_eq!(body.error, ErrorResponseType::InvalidCredentials);

    req_login.password = Some(PASSWORD.to_string());
    req_login.pow = get_solved_pow().await;
    let res = send_login(
        &reqwest::Client::new(),
        &url_auth,
        &headers,
        req_login.clone(),
    )
    .await;
    let res = expect_status!(res, 202);

    // Step 3: extract values from callback location header
    let decoded = authorization_response_params_decoded(&res)?;
    assert_eq!(decoded.iter().filter(|(k, _)| k == "iss").count(), 1);
    assert!(
        decoded
            .iter()
            .any(|(k, v)| k == "iss" && v == &format!("{}/", get_issuer()))
    );
    assert!(
        decoded
            .iter()
            .any(|(k, v)| k == "state" && v == INJECTING_STATE)
    );
    let (code, _) = code_state_from_headers(&res)?;
    println!("Extracted code: {:?}", code);

    // Step 4: POST /token with extracted values + CSRF cookie
    let mut req_token = TokenRequest {
        grant_type: GrantType::AuthorizationCode,
        code: Some(code.clone()),
        redirect_uri: Some(redirect_uri.to_string()),
        client_id: Some(CLIENT_ID.to_string()),
        client_secret: Some(CLIENT_SECRET.to_string()),
        ..Default::default()
    };
    let url_token = format!("{}/oidc/token", backend_url);
    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&req_token)
        .send()
        .await?;
    // should be 400 - no code verifier given
    expect_status!(res, 400);

    // each failed attempt invalidates the auth code, we need to re-fetch
    req_login.pow = get_solved_pow().await;
    let res = send_login(
        &reqwest::Client::new(),
        &url_auth,
        &headers,
        req_login.clone(),
    )
    .await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);

    req_token.code_verifier = Some("IAmSoWrong1337".to_string());
    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&req_token)
        .send()
        .await?;
    assert_code_invalid_grant(res, "'code_verifier' does not match the challenge").await;

    // each failed attempt invalidates the auth code, we need to re-fetch
    req_login.pow = get_solved_pow().await;
    let res = send_login(
        &reqwest::Client::new(),
        &url_auth,
        &headers,
        req_login.clone(),
    )
    .await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);

    req_token.code_verifier = Some(challenge_plain.to_string());
    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&req_token)
        .send()
        .await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());
    assert!(ts.id_token.is_some());
    assert!(ts.refresh_token.is_some());
    assert_eq!(ts.expires_in, 60);
    let scope = ts.scope.as_deref().expect("scope in token response");
    assert!(scope.split_whitespace().any(|s| s == "openid"));
    let access_claims = decode_claims(&ts.access_token);
    assert_eq!(ts.scope.as_deref(), access_claims["scope"].as_str());

    // an authorization_code refresh token is never consent-exempt, nor is its rotation
    let refresh_token = ts.refresh_token.unwrap();
    assert_not_consent_exempt(&refresh_token);
    let res = refresh(&reqwest::Client::new(), refresh_token).await;
    let rotated = expect_status_json!(res, 200, TokenSet);
    assert_not_consent_exempt(&rotated.refresh_token.unwrap());

    // verify 'nonce' existing in id token
    let id_token = ts.id_token.unwrap();
    println!("id_token: {}", id_token);
    // decode header to get the kid
    let header = decode_jwt_header(&id_token)?;
    let kid = header
        .get("kid")
        .and_then(|v| v.as_str())
        .expect("'kid' is not set in id token header");

    // an ID token uses the generic `JWT`, while an access token must use `at+jwt` (RFC 9068)
    let typ = header
        .get("typ")
        .and_then(|v| v.as_str())
        .expect("'typ' is not set in id token header");
    assert_eq!(typ, "JWT");

    let access_header = decode_jwt_header(&ts.access_token)?;
    let access_typ = access_header
        .get("typ")
        .and_then(|v| v.as_str())
        .expect("'typ' is not set in access token header");
    assert_eq!(access_typ, "at+jwt");

    // retrieve jwk for kid
    let kid_url = format!("{}/oidc/certs/{}", backend_url, kid);
    let res = reqwest::get(&kid_url).await?;
    let jwk = expect_status_json!(res, 200, JWKSPublicKey);
    println!("{:?}", jwk);

    // check signature and get the payload
    let alg = header
        .get("alg")
        .and_then(|v| v.as_str())
        .expect("'alg' is not set in id token header");
    let claims = SignedIdToken {
        token: &id_token,
        alg,
        jwk: &jwk,
    }
    .verify()?;

    // finally, check the 'nonce'
    let nonce_claim = claims
        .get("nonce")
        .and_then(|v| v.as_str())
        .expect("'nonce' is not set in id token")
        .to_string();
    assert_eq!(nonce_claim, nonce);

    // ############################################################################
    // ########################## flow with S256 pkce #############################
    // ############################################################################
    println!("\nStarting authorization code flow with S256 pkce");

    let mut res = reqwest::get(&url_auth).await?;
    res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let hash = digest::digest(&digest::SHA256, challenge_plain.as_bytes());
    let challenge_s256 = base64_url_encode(hash.as_ref());
    req_login.code_challenge_method = Some("S256".to_string());
    req_login.code_challenge = Some(challenge_s256);
    req_login.state = None;
    req_login.pow = get_solved_pow().await;
    let mut res = reqwest::Client::new()
        .post(&url_auth)
        .headers(headers)
        .json(&req_login)
        .send()
        .await?;
    res = expect_status!(res, 202);
    let (code, state) = code_state_from_headers(&res)?;
    assert!(state.is_none());

    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&req_token)
        .send()
        .await?;
    // trying to use already used authorization code
    assert_code_invalid_grant(res, "'auth_code' could not be found inside the cache").await;

    req_token.code = Some(code);
    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&req_token)
        .send()
        .await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());
    assert!(ts.id_token.is_some());
    assert!(ts.refresh_token.is_some());
    assert_eq!(ts.expires_in, 60);

    // ############################################################################
    // ########################## flow without pkce ###############################
    // ############################################################################
    println!("\nStarting authorization code flow without pkce");

    let url_auth = format!("{}/oidc/authorize?{}", backend_url, query);
    let res = reqwest::get(&url_auth).await?;
    // should be 400 - code_challenge is missing
    expect_status!(res, 400);

    // disable pkce on a dedicated client so parallel tests on `init_client` are not affected
    let no_pkce_client = create_test_client(&TestClientSetup {
        name: "Auth Code Flow Without PKCE".to_string(),
        flows: vec![GrantType::AuthorizationCode, GrantType::RefreshToken],
        redirect_uri: redirect_uri.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;
    let auth_headers = get_auth_headers().await?;
    let http = reqwest::Client::new();
    let mut upd = update_request(get_client(&auth_headers, &no_pkce_client.id).await?);
    upd.challenges = None;
    upd.access_token_lifetime = 60;
    put_client(&http, &auth_headers, &no_pkce_client.id, &upd).await?;

    let url_auth = format!(
        "{}/oidc/authorize?client_id={}&redirect_uri={}&response_type=code",
        backend_url, no_pkce_client.id, redirect_uri,
    );
    let mut res = reqwest::get(&url_auth).await?;
    res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let state = "SomeStateThatShouldBeReturned";
    req_login.client_id = no_pkce_client.id.clone();
    req_login.code_challenge_method = None;
    req_login.code_challenge = None;
    req_login.state = Some(state.to_string());
    req_login.pow = get_solved_pow().await;
    let mut res = send_login(&http, &url_auth, &headers, req_login).await;
    res = expect_status!(res, 202);
    let (code, state_check) = code_state_from_headers(&res)?;
    println!("1");
    assert_eq!(state, state_check.unwrap());

    req_token.client_id = Some(no_pkce_client.id.clone());
    req_token.client_secret = Some(no_pkce_client.secret.clone());
    req_token.code = Some(code);
    req_token.code_verifier = None;
    let res = http.post(&url_token).form(&req_token).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());
    assert!(ts.id_token.is_some());
    assert!(ts.refresh_token.is_some());
    assert_eq!(ts.expires_in, 60);

    delete_test_client(&no_pkce_client.id).await?;

    Ok(())
}

#[tokio::test]
async fn test_client_credentials_flow() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();

    let mut body = TokenRequest {
        grant_type: GrantType::ClientCredentials,
        client_id: Some(CLIENT_ID.to_string()),
        ..Default::default()
    };
    let url = format!("{}/oidc/token", backend_url);
    let client = reqwest::Client::new();
    let res = client.post(&url).form(&body).send().await?;
    // should be 401 because of missing client secret
    expect_status!(res, 400);

    body.client_secret = Some(CLIENT_SECRET.to_string());
    let res = client.post(&url).form(&body).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());
    assert_eq!(ts.token_type, JwtTokenType::Bearer);
    assert_eq!(ts.expires_in, 60);
    // important: no id token for client_credentials and not refresh token
    assert!(ts.id_token.is_none());
    assert!(ts.refresh_token.is_none());

    // client_credentials always grants the client's `default_scopes`
    assert!(ts.scope.is_some());
    let res = client
        .get(format!("{}/clients/{}", backend_url, CLIENT_ID))
        .headers(get_auth_headers().await?)
        .send()
        .await?;
    let client_res = expect_status_json!(res, 200, ClientResponse);
    let default_scopes = client_res.default_scopes.join(" ");
    assert_eq!(ts.scope.as_deref(), Some(default_scopes.as_str()));
    let access_claims = decode_claims(&ts.access_token);
    assert_eq!(ts.scope.as_deref(), access_claims["scope"].as_str());

    validate_token(ts.access_token.clone(), None).await?;

    Ok(())
}

/// Fires the failing and the successful logins of the same session at the same time and prints how
/// long the backend takes for all of them. It ends with a failing assertion on purpose: it is a
/// measurement, not a pass/fail test, and it is heavy on a CI runner, so it stays `#[ignore]` and
/// runs manually with `cargo test -p rauthy --test integration -- --ignored
/// test_concurrent_logins`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "manual load measurement ending in a deliberate failure"]
async fn test_concurrent_logins() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();

    let fail_count = 10;
    let success_count = 10;

    // ############################################################################
    // ########################## flow with plain pkce ############################
    // ############################################################################
    println!("Starting authorization code flow with plain pkce");

    // Step 1: GET /authorize for the CSRF token and simulate UI login
    let challenge_plain = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let query = format!(
        "client_id=init_client&redirect_uri={}&response_type=code",
        redirect_uri
    );
    let query_pkce = format!("{}&code_challenge={}", query, challenge_plain);
    let url_auth = format!("{}/oidc/authorize?{}", backend_url, query_pkce);
    let mut res = reqwest::get(&url_auth).await?;
    res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    // Step 2: POST /authorize with CSRF token cookie
    let req_login = LoginRequest {
        pow_solve_dur_ms: None,
        email: Some(USERNAME.to_string()),
        password: Some("IAmSoWrong1337".to_string()),
        pow: get_solved_pow().await,
        client_id: CLIENT_ID.to_string(),
        redirect_uri: redirect_uri.to_owned(),
        scopes: None,
        state: None,
        nonce: None,
        code_challenge: Some(challenge_plain.to_owned()),
        code_challenge_method: None,
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };

    // One future per login: on a multi-thread runtime all of them are in flight at the same time,
    // the first `fail_count` with the wrong, the rest with the correct password.
    let mut logins = Vec::with_capacity(fail_count + success_count);
    for i in 0..fail_count + success_count {
        let url = url_auth.clone();
        let headers = headers.clone();
        let mut req = req_login.clone();
        if i >= fail_count {
            req.password = Some(PASSWORD.to_string());
        }
        logins.push(async move {
            reqwest::Client::new()
                .post(&url)
                .headers(headers)
                .json(&req)
                .send()
                .await
                .expect("the login reaches the backend");
        });
    }

    let start = Instant::now();
    assert_eq!(logins.len(), fail_count + success_count);
    futures::future::join_all(logins).await;
    let total = start.elapsed().as_millis();
    println!("Total time taken: {}", total);

    assert_eq!(1, 2);

    Ok(())
}

#[tokio::test]
async fn test_password_flow() -> Result<(), Box<dyn Error>> {
    let before = Timestamp::now().as_second();

    let url = format!("{}/oidc/token", get_backend_url());
    let mut body = TokenRequest {
        grant_type: GrantType::Password,
        client_id: Some(CLIENT_ID.to_string()),
        username: Some(USERNAME.to_string()),
        ..Default::default()
    };
    let client = reqwest::Client::new();
    let res = client.post(&url).form(&body).send().await?;
    // should be 400 - no password
    expect_status!(res, 400);

    body.password = Some("IAmSoWrong1337".to_string());
    let res = client.post(&url).form(&body).send().await?;
    // should be 400 - missing client secret
    expect_status!(res, 400);

    body.client_secret = Some("NoNoNoSecret1337".to_string());
    let res = client.post(&url).form(&body).send().await?;
    // A token endpoint denial keeps its HTTP challenge.
    let res = expect_status!(res, 401);
    assert_eq!(res.headers()[reqwest::header::WWW_AUTHENTICATE], "OAuth");

    body.password = Some(PASSWORD.to_string());
    let res = client.post(&url).form(&body).send().await?;
    // should be 401 - wrong client secret
    expect_status!(res, 401);

    body.client_secret = Some(CLIENT_SECRET.to_string());
    let res = client.post(&url).form(&body).send().await?;
    // all should be good now
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());
    assert!(ts.id_token.is_some());
    assert!(!ts.id_token.as_ref().unwrap().is_empty());
    assert!(ts.refresh_token.is_some());
    assert!(!ts.refresh_token.as_ref().unwrap().is_empty());
    // test token is valid for only 60 seconds to make the refresh token valid immediately
    assert_eq!(ts.expires_in, 60);
    let claims = decode_claims(&ts.access_token);
    assert!(ts.scope.is_some());
    assert_eq!(ts.scope.as_deref(), claims["scope"].as_str());

    // validate against the backend
    validate_token(ts.access_token.clone(), None).await?;

    // make sure `auth_time` is handled properly
    let auth_time_refresh = auth_time_from_token(ts.refresh_token.as_ref().unwrap());
    assert!(before <= auth_time_refresh);
    assert!(auth_time_refresh <= Timestamp::now().as_second());

    let auth_time_orig = auth_time_from_token(ts.id_token.as_ref().unwrap());
    assert_eq!(auth_time_refresh, auth_time_orig);

    // the access token carries the same authentication context as the id token
    assert_eq!(claims["auth_time"].as_i64().unwrap(), auth_time_orig);
    let id_claims = decode_claims(ts.id_token.as_ref().unwrap());
    assert_eq!(claims["amr"], id_claims["amr"]);
    // the refresh token carries the original authentication context forward
    let refresh_claims = token_claims(ts.refresh_token.as_ref().unwrap());
    assert_eq!(refresh_claims["amr"], claims["amr"]);

    // refresh it
    time::sleep(Duration::from_secs(2)).await;
    let res = refresh(&reqwest::Client::new(), ts.refresh_token.clone().unwrap()).await;
    let new_ts = expect_status_json!(res, 200, TokenSet);
    assert!(!new_ts.access_token.is_empty());
    assert!(new_ts.id_token.is_some());
    assert!(!new_ts.id_token.as_ref().unwrap().is_empty());
    assert!(new_ts.refresh_token.is_some());
    assert!(!new_ts.refresh_token.as_ref().unwrap().is_empty());
    assert_eq!(new_ts.expires_in, 60);
    let new_claims = decode_claims(&new_ts.access_token);
    assert!(new_ts.scope.is_some());
    assert_eq!(new_ts.scope.as_deref(), new_claims["scope"].as_str());

    assert_ne!(ts.refresh_token, new_ts.refresh_token);
    assert_ne!(ts.access_token, new_ts.access_token);
    assert_ne!(ts.id_token, new_ts.id_token);

    let auth_time = auth_time_from_token(new_ts.id_token.as_ref().unwrap());
    assert_eq!(auth_time_orig, auth_time);

    // the refreshed access token keeps the original authentication context
    assert_eq!(new_claims["auth_time"].as_i64().unwrap(), auth_time_orig);
    assert_eq!(new_claims["amr"], claims["amr"]);

    let refresh_claims_new = token_claims(new_ts.refresh_token.as_ref().unwrap());
    // the refreshed refresh token keeps the original authentication context for the next refresh
    assert_eq!(
        auth_time_orig,
        auth_time_from_token(new_ts.refresh_token.as_ref().unwrap())
    );
    assert_eq!(refresh_claims_new["amr"], claims["amr"]);

    Ok(())
}

#[tokio::test]
async fn test_refresh_invalid_token_is_invalid_grant() -> Result<(), Box<dyn Error>> {
    assert_refresh_invalid_grant(
        refresh(&reqwest::Client::new(), "not-a-jwt".to_string()).await,
        None,
    )
    .await;
    Ok(())
}

#[tokio::test]
async fn test_refresh_tampered_signature_is_invalid_grant() -> Result<(), Box<dyn Error>> {
    let ts = get_token_set_init_client().await;
    let token = ts
        .refresh_token
        .expect("refresh token from the password grant");
    let (head, signature) = token.rsplit_once('.').expect("a JWT signature");
    let mut signature = signature.to_string();
    let first = signature.remove(0);
    signature.insert(0, if first == 'A' { 'B' } else { 'A' });
    let tampered = format!("{head}.{signature}");

    assert_refresh_invalid_grant(refresh(&reqwest::Client::new(), tampered).await, None).await;
    Ok(())
}

/// The refresh token's `exp` runs from the access token's `exp`: the configured refresh lifetime
/// is added to it, whatever the client's access token lifetime is. Two clients with very different
/// access token lifetimes must therefore get the same distance between the access token's `exp`
/// and the refresh token's `exp`.
#[tokio::test]
async fn test_refresh_token_exp_anchors_to_access_exp() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let user = TestUser::new("Refresh Lifetime", USER_PASSWORD).await?;

    let mut distances = Vec::with_capacity(2);
    for access_token_lifetime in [60, 900] {
        let client = create_test_client(&TestClientSetup {
            name: "Refresh Lifetime".to_string(),
            flows: vec![GrantType::Password, GrantType::RefreshToken],
            redirect_uri: "http://localhost:3000/oidc/callback".to_string(),
            post_logout_redirect_uris: Vec::new(),
            backchannel_logout_uri: None,
        })
        .await?;
        let req = UpdateClientRequest {
            access_token_lifetime,
            ..update_request(get_client(&admin, &client.id).await?)
        };
        put_client(&http, &admin, &client.id, &req).await?;

        let ts = password_token_set_for(&http, &client, &user.user.email, USER_PASSWORD).await;
        let claims = decode_claims(
            ts.refresh_token
                .as_deref()
                .expect("a refresh token for the password grant"),
        );
        let iat = claims["iat"].as_i64().expect("`iat` on the refresh token");
        let exp = claims["exp"].as_i64().expect("`exp` on the refresh token");
        // the access token's `exp` is its `iat` plus the client's access token lifetime
        distances.push(exp - (iat + i64::from(access_token_lifetime)));

        delete_test_client(&client.id).await?;
    }

    assert_eq!(
        distances[0], distances[1],
        "the refresh token's `exp` must be anchored to the access token's `exp`"
    );

    user.delete().await?;
    Ok(())
}

#[tokio::test]
async fn test_dpop() -> Result<(), Box<dyn Error>> {
    let client = reqwest::Client::new();

    let url = format!("{}/oidc/token", get_backend_url());

    // token request itself
    let body = TokenRequest {
        grant_type: GrantType::Password,
        client_id: Some(CLIENT_ID.to_string()),
        client_secret: Some(CLIENT_SECRET.to_string()),
        username: Some(USERNAME.to_string()),
        password: Some(PASSWORD.to_string()),
        ..Default::default()
    };

    // dpop header
    let kp = ed25519_compact::KeyPair::generate();

    let header = DPoPHeader {
        typ: "dpop+jwt".to_string(),
        alg: rauthy_data::entity::jwk::JwkKeyPairAlg::EdDSA,
        jwk: JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            // DPoP request will not have the 'alg' here but one level higher
            alg: None,
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: None,
            x: Some(base64_url_encode(kp.pk.as_slice())),
            pub_key: None,
        },
        kid: None,
    };

    let _ = DPOP_TOKEN_ENDPOINT.set("http://localhost:8081/auth/v1/oidc/token".to_string());
    let mut claims = DPoPClaims {
        jti: "-BwC3ESc6acc2lTc".to_string(),
        htm: http::Method::POST.to_string(),
        htu: DPOP_TOKEN_ENDPOINT.get().unwrap().clone(),
        iat: Timestamp::now().as_second(),
        // ath: None,
        nonce: None,
    };

    let fingerprint = header.jwk.fingerprint().unwrap();

    let header_json = serde_json::to_string(&header).unwrap();
    let header_b64 = base64_url_no_pad_encode(header_json.as_bytes());
    let claims_json = serde_json::to_string(&claims).unwrap();
    let claims_b64 = base64_url_no_pad_encode(claims_json.as_bytes());
    let mut dpop_token = format!("{}.{}", header_b64, claims_b64);

    let sig = kp.sk.sign(&dpop_token, Some(Noise::generate()));
    let sig_b64 = base64_url_no_pad_encode(sig.as_ref());
    write!(dpop_token, ".{}", sig_b64).unwrap();
    println!("test signed token without nonce:\n{}", dpop_token);

    let res = client
        .post(&url)
        .header(TOKEN_DPOP, &dpop_token)
        .form(&body)
        .send()
        .await?;
    // this should fail, because nonce is enforced, which we did not provide
    let res = expect_status!(res, 400);
    let nonce = res
        .headers()
        .get(HEADER_DPOP_NONCE)
        .unwrap()
        .to_str()
        .unwrap();
    println!("nonce we should use: {}", nonce);

    // A nonce the server never issued must be answered like a missing one. `latest` is the
    // cache key under which the current nonce is also stored, and must not pass either.
    for forged in ["never-issued-by-this-server", "latest"] {
        claims.nonce = Some(forged.to_string());
        let claims_json = serde_json::to_string(&claims).unwrap();
        let claims_b64 = base64_url_no_pad_encode(claims_json.as_bytes());
        let mut forged_token = format!("{}.{}", header_b64, claims_b64);
        let sig = kp.sk.sign(&forged_token, Some(Noise::generate()));
        write!(forged_token, ".{}", base64_url_no_pad_encode(sig.as_ref())).unwrap();

        let res = client
            .post(&url)
            .header(TOKEN_DPOP, &forged_token)
            .form(&body)
            .send()
            .await?;
        let res = expect_status!(res, 400, "nonce '{forged}' was accepted");
        assert!(res.headers().get(HEADER_DPOP_NONCE).is_some());
    }

    // insert the nonce and rebuild
    claims.nonce = Some(nonce.to_string());

    let claims_json = serde_json::to_string(&claims).unwrap();
    let claims_b64 = base64_url_no_pad_encode(claims_json.as_bytes());
    let mut dpop_token = format!("{}.{}", header_b64, claims_b64);

    let sig = kp.sk.sign(&dpop_token, Some(Noise::generate()));
    let sig_b64 = base64_url_no_pad_encode(sig.as_ref());
    write!(dpop_token, ".{}", sig_b64).unwrap();
    println!("test signed token with nonce:\n{}", dpop_token);

    let mut res = client
        .post(&url)
        .header(TOKEN_DPOP, &dpop_token)
        .form(&body)
        .send()
        .await?;
    // not it should be good
    res = expect_status!(res, 200);
    // make sure nonce header is still there
    let nonce_new = res
        .headers()
        .get(HEADER_DPOP_NONCE)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(nonce, nonce_new);

    let ts = res.json::<TokenSet>().await?;
    assert_eq!(ts.token_type, JwtTokenType::DPoP);
    validate_token(
        ts.access_token.clone(),
        Some(JktClaim { jkt: &fingerprint }),
    )
    .await?;

    // refresh it
    time::sleep(Duration::from_secs(1)).await;
    let req = TokenRequest {
        grant_type: GrantType::RefreshToken,
        client_id: Some(CLIENT_ID.to_string()),
        client_secret: Some(CLIENT_SECRET.to_string()),
        refresh_token: Some(ts.refresh_token.clone().unwrap()),
        ..Default::default()
    };

    // without DPoP header, it should fail
    let res = reqwest::Client::new().post(&url).form(&req).send().await?;
    let res = expect_status!(res, 403);
    let err = res.json::<ErrorResponse>().await.unwrap();
    println!("{:?}", err);
    assert_eq!(err.error, ErrorResponseType::Forbidden);
    assert!(err.message.to_lowercase().contains("dpop"));

    // now a proper refresh with DPoP header
    let res = reqwest::Client::new()
        .post(&url)
        .header(TOKEN_DPOP, dpop_token)
        .form(&req)
        .send()
        .await?;
    let res = expect_status!(res, 200);

    let ts = res.json::<TokenSet>().await?;
    assert_eq!(ts.token_type, JwtTokenType::DPoP);
    validate_token(
        ts.access_token.clone(),
        Some(JktClaim { jkt: &fingerprint }),
    )
    .await?;

    Ok(())
}

#[tokio::test]
async fn test_auth_code_flow_ephemeral_client() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let client = reqwest::Client::new();

    // host our own ephemeral client
    let handle = serve_ephemeral_client();
    wait_for_mock();
    assert!(!handle.is_finished());
    // our ephemeral client's id
    let client_id = mock_client_id();

    // Step 1: GET /authorize for the CSRF token and simulate UI login
    let challenge_plain = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let hash = digest::digest(&digest::SHA256, challenge_plain.as_bytes());
    let challenge_s256 = base64_url_encode(hash.as_ref());

    let redirect_uri = "http://localhost:3000/oidc/callback";
    let query = format!(
        "client_id={}&redirect_uri={}&response_type=code&scope=openid+profile+email+webid",
        client_id, redirect_uri
    );
    let query_pkce = format!(
        "{}&code_challenge_method=S256&code_challenge={}",
        query, challenge_s256
    );
    let url_auth = format!("{}/oidc/authorize?{}", backend_url, query_pkce);

    // with `[[consent.sources]]`, an ephemeral client must request a `resource`
    let no_redirect = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let res = no_redirect.get(&url_auth).send().await?;
    let params = authorization_response_params(&expect_status!(res, 302))?;
    assert!(
        params
            .iter()
            .any(|(k, v)| k == "error" && v == "consent_required"),
        "{params:?}"
    );
    let resource = "https://consent-test.example.com";
    let url_auth = format!("{url_auth}&resource={resource}");

    // make s simple GET to extract the CSRF token
    let res = reqwest::get(&url_auth).await?;
    assert!(res.status().is_success());
    let headers = cookie_csrf_headers_from_res(res).await?;

    // login and get an authorization code
    let nonce = get_rand(32);
    let mut req_login = LoginRequest {
        pow_solve_dur_ms: None,
        email: Some(USERNAME.to_string()),
        password: Some("wrong password".to_string()),
        pow: get_solved_pow().await,
        client_id: client_id.clone(),
        redirect_uri: redirect_uri.to_owned(),
        scopes: None,
        state: None,
        nonce: Some(nonce.clone()),
        code_challenge: Some(challenge_s256),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };
    // checked before the credentials, so the answer is the same for a wrong password
    let res = client
        .post(&url_auth)
        .headers(headers.clone())
        .json(&req_login)
        .send()
        .await?;
    let err = expect_status!(res, 400).json::<ErrorResponse>().await?;
    assert_eq!(
        (err.error, err.message.as_ref()),
        (ErrorResponseType::BadRequest, "a `resource` is required")
    );

    req_login.password = Some(PASSWORD.to_string());
    req_login.resource = Some(resource.to_string());
    req_login.pow = get_solved_pow().await;
    let res = send_login(&client, &url_auth, &headers, req_login).await;
    assert!(res.status().is_success());
    let (code, state) = code_state_from_headers(&res)?;
    assert!(state.is_none());
    println!("Extracted code: {:?}", code);

    // get a token with the code
    let req_token = TokenRequest {
        grant_type: GrantType::AuthorizationCode,
        code: Some(code.clone()),
        redirect_uri: Some(redirect_uri.to_string()),
        client_id: Some(client_id.clone()),
        code_verifier: Some(challenge_plain.to_string()),
        ..Default::default()
    };

    let url_token = format!("{}/oidc/token", backend_url);
    let res = client.post(&url_token).form(&req_token).send().await?;
    assert!(res.status().is_success());

    let ts = res.json::<TokenSet>().await?;
    assert!(!ts.access_token.is_empty());
    assert!(ts.id_token.is_some());
    assert!(ts.refresh_token.is_some());
    assert_eq!(ts.expires_in, 60);

    // now try to refresh the token
    time::sleep(Duration::from_secs(1)).await;
    let req = TokenRequest {
        grant_type: GrantType::RefreshToken,
        client_id: Some(client_id.clone()),
        refresh_token: Some(ts.refresh_token.clone().unwrap()),
        ..Default::default()
    };
    let res = client.post(&url_token).form(&req).send().await?;
    assert!(res.status().is_success());

    let new_ts = res.json::<TokenSet>().await?;
    assert!(!ts.access_token.is_empty());
    assert!(new_ts.id_token.is_some());
    assert!(new_ts.refresh_token.is_some());

    // the silent re-auth with the now valid session must request a `resource` as well
    let refresh_login = |resource: Option<&str>| LoginRefreshRequest {
        client_id: client_id.clone(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: None,
        nonce: Some(nonce.clone()),
        code_challenge: Some(base64_url_encode(hash.as_ref())),
        code_challenge_method: Some("S256".to_string()),
        resource: resource.map(String::from),
        fwda: None,
        consent: None,
    };
    let url_refresh = format!("{backend_url}/oidc/authorize/refresh");
    let res = client
        .post(&url_refresh)
        .headers(headers.clone())
        .json(&refresh_login(None))
        .send()
        .await?;
    let err = expect_status!(res, 400).json::<ErrorResponse>().await?;
    assert_eq!(
        (err.error, err.message.as_ref()),
        (ErrorResponseType::BadRequest, "a `resource` is required")
    );
    let res = client
        .post(&url_refresh)
        .headers(headers)
        .json(&refresh_login(Some(resource)))
        .send()
        .await?;
    expect_status!(res, 202);

    Ok(())
}

/// The port the ephemeral client mock bound to, set by [`serve_ephemeral_client`].
static MOCK_PORT: OnceLock<u16> = OnceLock::new();

/// The ephemeral client's `client_id`: the URL its mock serves the client metadata on.
fn mock_client_id() -> String {
    let port = *MOCK_PORT
        .get()
        .expect("the ephemeral client mock to be running");
    format!("http://127.0.0.1:{port}/client")
}

/// The mock waits out its bind before the first request, so the metadata names its own address.
async fn mock_client_metadata() -> HttpResponse {
    // The example client response from the Solid OIDC primer
    // https://solidproject.org/TR/oidc-primer
    let body = format!(
        r#"{{
                              "@context": [ "https://www.w3.org/ns/solid/oidc-context.jsonld" ],

                              "client_id": "{client_id}",
                              "client_name": "DecentPhotos",
                              "redirect_uris": [ "https://decentphotos.example/callback", "http://localhost:3000/oidc/callback" ],
                              "post_logout_redirect_uris": [ "https://decentphotos.example/logout" ],
                              "client_uri": "https://decentphotos.example/",
                              "logo_uri": "https://decentphotos.example/logo.png",
                              "tos_uri": "https://decentphotos.example/tos.html",
                              "scope": "openid webid offline_access",
                              "grant_types": [ "refresh_token", "authorization_code" ],
                              "response_types": [ "code" ],
                              "default_max_age": 60,
                              "require_auth_time": true
                            }}"#,
        client_id = mock_client_id()
    );
    HttpResponse::Ok().content_type(APPLICATION_JSON).body(body)
}

fn serve_ephemeral_client() -> JoinHandle<()> {
    thread::spawn(move || {
        let actix_system = actix_web::rt::System::new();
        actix_system.block_on(async {
            // Port 0: the OS picks a free port, so the mock never collides with anything else, and
            // two tests that need one each get their own client id.
            let server = HttpServer::new(|| {
                App::new().route("/client", web::get().to(mock_client_metadata))
            })
            .bind(("127.0.0.1", 0))
            .expect("an ephemeral port for the ephemeral client mock");
            let port = server
                .addrs()
                .first()
                .expect("the bound ephemeral client mock address")
                .port();
            MOCK_PORT
                .set(port)
                .expect("the ephemeral client mock port to be set only once");
            server
                .run()
                .await
                .expect("ephemeral client test http server to start");
        });
    })
}

/// Blocks until the mock from [`serve_ephemeral_client`] answers on the port it bound to.
fn wait_for_mock() {
    for _ in 0..50 {
        if let Some(port) = MOCK_PORT.get()
            && TcpStream::connect(("127.0.0.1", *port)).is_ok()
        {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("the ephemeral client mock did not start");
}

fn decode_jwt_header(token: &str) -> Result<serde_json::Value, Box<dyn Error>> {
    let header_b64 = token
        .split('.')
        .next()
        .ok_or("JWT is missing its header segment")?;
    let bytes = base64_url_no_pad_decode(header_b64)
        .map_err(|e| format!("JWT header is not base64url: {e}"))?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// The id token of a login together with the key the backend published for its `kid`.
#[derive(Debug)]
struct SignedIdToken<'a> {
    token: &'a str,
    /// The `alg` the token's own header names.
    alg: &'a str,
    jwk: &'a JWKSPublicKey,
}

impl SignedIdToken<'_> {
    /// Verifies the signature with the algorithm the token names, signed by the key type the `kid`
    /// names, and returns the token's claims: the backend rotates its key set, and a rotated set is
    /// Ed25519, so the algorithm a login was signed with is never a constant a test may assume.
    ///
    /// # Panics
    ///
    /// Panics when the token is not a three-part JWS, or when the JWK has a `kty` no backend
    /// publishes.
    fn verify(&self) -> Result<serde_json::Value, Box<dyn Error>> {
        let parts: Vec<&str> = self.token.split('.').collect();
        let [header, payload, sig] = parts.as_slice() else {
            panic!("an id token is a three part JWS: {self:?}");
        };
        let signing_input = &self.token[..header.len() + 1 + payload.len()];
        let signature = base64_url_no_pad_decode(sig)
            .map_err(|e| format!("the id token signature is not base64url: {e}"))?;

        match (&self.jwk.kty, self.alg) {
            (JwkKeyPairType::RSA, "RS256" | "RS384" | "RS512") => {
                let alg = match self.alg {
                    "RS256" => &signature::RSA_PKCS1_2048_8192_SHA256,
                    "RS384" => &signature::RSA_PKCS1_2048_8192_SHA384,
                    "RS512" => &signature::RSA_PKCS1_2048_8192_SHA512,
                    _ => unreachable!(),
                };
                let n = base64_url_no_pad_decode(
                    self.jwk.n.as_deref().ok_or("RSA jwk is missing `n`")?,
                )
                .map_err(|e| format!("RSA jwk `n` is not base64url: {e}"))?;
                let e = base64_url_no_pad_decode(
                    self.jwk.e.as_deref().ok_or("RSA jwk is missing `e`")?,
                )
                .map_err(|e| format!("RSA jwk `e` is not base64url: {e}"))?;
                signature::RsaPublicKeyComponents { n, e }
                    .verify(alg, signing_input.as_bytes(), &signature)
                    .map_err(|_| format!("invalid {} signature", self.alg))?;
            }
            (JwkKeyPairType::OKP, "EdDSA" | "Ed25519") => {
                let x = base64_url_no_pad_decode(
                    self.jwk.x.as_deref().ok_or("OKP jwk is missing `x`")?,
                )
                .map_err(|e| format!("OKP jwk `x` is not base64url: {e}"))?;
                signature::UnparsedPublicKey::new(&signature::ED25519, &x)
                    .verify(signing_input.as_bytes(), &signature)
                    .map_err(|_| format!("invalid {} signature", self.alg))?;
            }
            (kty, alg) => return Err(format!("published jwk {kty:?} cannot sign {alg}").into()),
        }

        let claims = base64_url_no_pad_decode(payload)
            .map_err(|e| format!("the id token payload is not base64url: {e}"))?;
        Ok(serde_json::from_slice(&claims)?)
    }
}

#[tokio::test]
async fn test_auth_headers() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let client = reqwest::Client::new();

    let url = format!("{}/oidc/forward_auth", backend_url);

    // make sure we get unauthorized without correct headers
    let res = client.get(&url).send().await?;
    expect_status!(res, 401);

    // fetch a valid token and try again
    let url_token = format!("{}/oidc/token", backend_url);
    let body = TokenRequest {
        grant_type: GrantType::Password,
        client_id: Some(CLIENT_ID.to_string()),
        client_secret: Some(CLIENT_SECRET.to_string()),
        username: Some(USERNAME.to_string()),
        password: Some(PASSWORD.to_string()),
        ..Default::default()
    };
    let res = client.post(&url_token).form(&body).send().await?;
    assert!(res.status().is_success());
    let ts = res.json::<TokenSet>().await?;

    // authorized request should return Ok and auth headers
    let res = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let headers = res.headers();
    println!("{:?}", headers);

    let value = headers.get("x-forwarded-user").unwrap().to_str().unwrap();
    assert_eq!(value, "m4PJ3TnyP32LA8hzY23deme3");

    let value = headers
        .get("x-forwarded-user-roles")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, RAUTHY_ADMIN_ROLE);

    let value = headers
        .get("x-forwarded-user-groups")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "");

    let value = headers
        .get("x-forwarded-user-email")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "init_admin@localhost");

    let value = headers
        .get("x-forwarded-user-email-verified")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "true");

    let value = headers
        .get("x-forwarded-user-family-name")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "Init");

    let value = headers
        .get("x-forwarded-user-given-name")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "Admin");

    let value = headers
        .get("x-forwarded-user-mfa")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(value, "false");

    Ok(())
}

#[tokio::test]
async fn test_token_introspection() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let client = reqwest::Client::new();

    let ts = fetch_token_set().await;

    // make sure introspection is fine
    let mut payload = TokenValidationRequest {
        token: ts.access_token.clone(),
    };
    let url = format!("{}/oidc/introspect", backend_url);

    // without proper auth should fail
    let res = client.post(&url).form(&payload).send().await?;
    expect_status!(res, 401);

    // with valid bearer auth
    let header = format!("Bearer {}", ts.access_token);
    let res = client
        .post(&url)
        .header(AUTHORIZATION, header)
        .form(&payload)
        .send()
        .await?;
    assert!(res.status().is_success());
    let text = res.text().await?;
    let info = serde_json::from_str::<TokenInfo>(&text)?;
    assert!(info.active);
    // no `act` for a token that was not issued via a token exchange with delegation
    assert!(info.act.is_none());

    // with valid basic auth - client_id:client_secret
    let plain = format!("{}:{}", CLIENT_ID, CLIENT_SECRET);
    let encoded = base64_encode(plain.as_bytes());
    let header = format!("Basic {}", encoded);
    let res = client
        .post(&url)
        .header(AUTHORIZATION, &header)
        .form(&payload)
        .send()
        .await?;
    assert!(res.status().is_success());
    let text = res.text().await?;
    let info = serde_json::from_str::<TokenInfo>(&text)?;
    assert!(info.active);

    // make sure requests with invalid tokens return inactive
    payload.token = base64_encode(b"IAmTotallyInvalid");
    let res = client
        .post(&url)
        .header(AUTHORIZATION, header)
        .form(&payload)
        .send()
        .await?;
    assert!(res.status().is_success());
    let text = res.text().await?;
    let info = serde_json::from_str::<TokenInfo>(&text)?;
    assert!(!info.active);

    Ok(())
}

#[tokio::test]
async fn test_token_revocation() -> Result<(), Box<dyn Error>> {
    let mut ts = fetch_token_set().await;

    // our access token must have the `jti` set
    let jti = jti_from_token(&ts.access_token);
    assert!(!jti.is_empty());

    // make sure introspection is fine
    validate_token(ts.access_token.clone(), None).await.unwrap();

    // revoke the token
    let url_revoke = format!("{}/oidc/token/revoke", get_backend_url());
    let mut payload = TokenRevocationRequest {
        token: ts.access_token.clone(),
        token_type_hint: None,
        client_id: None,
        client_secret: None,
    };
    // it should fail without client auth
    let res = reqwest::Client::new()
        .post(&url_revoke)
        .form(&payload)
        .send()
        .await
        .unwrap();
    expect_status!(res, 401);

    let s: Option<String> = None;
    let res = reqwest::Client::new()
        .post(&url_revoke)
        .basic_auth(CLIENT_ID.to_string(), s)
        .form(&payload)
        .send()
        .await
        .unwrap();
    expect_status!(res, 401);

    let res = reqwest::Client::new()
        .post(&url_revoke)
        .basic_auth(CLIENT_ID.to_string(), Some(CLIENT_SECRET.to_string()))
        .form(&payload)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());

    let res = validate_token_request(ts.access_token.clone())
        .await
        .unwrap();
    assert!(!res.status().is_success());
    let err = res.json::<ErrorResponse>().await?;
    assert_eq!(err.error, ErrorResponseType::Unauthorized);
    assert_eq!(err.message, "token was revoked");

    // make sure it works for the userinfo in the same way
    let res = reqwest::Client::new()
        .get(format!("{}/oidc/userinfo", get_backend_url()))
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    assert!(!res.status().is_success());
    let err = res.json::<ErrorResponse>().await?;
    assert_eq!(
        err.error,
        ErrorResponseType::WWWAuthenticate("token-revoked".to_string())
    );
    assert_eq!(err.message, "The token has been revoked");

    // test with client credentials in body instead of auth header
    ts = fetch_token_set().await;

    validate_token(ts.access_token.clone(), None).await?;

    payload.token = ts.access_token.clone();
    payload.client_id = Some(CLIENT_ID.to_string());
    payload.client_secret = Some(CLIENT_SECRET.to_string());
    let res = reqwest::Client::new()
        .post(&url_revoke)
        .form(&payload)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());

    let res = validate_token_request(ts.access_token.clone())
        .await
        .unwrap();
    assert!(!res.status().is_success());
    let err = res.json::<ErrorResponse>().await?;
    assert_eq!(err.error, ErrorResponseType::Unauthorized);
    assert_eq!(err.message, "token was revoked");

    Ok(())
}

async fn fetch_token_set() -> TokenSet {
    let url_token = format!("{}/oidc/token", get_backend_url());
    let body = TokenRequest {
        grant_type: GrantType::Password,
        client_id: Some(CLIENT_ID.to_string()),
        client_secret: Some(CLIENT_SECRET.to_string()),
        username: Some(USERNAME.to_string()),
        password: Some(PASSWORD.to_string()),
        ..Default::default()
    };
    let res = reqwest::Client::new()
        .post(&url_token)
        .form(&body)
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success());
    res.json::<TokenSet>().await.unwrap()
}

fn auth_time_from_token(id_token: &str) -> i64 {
    let claims = token_claims(id_token);
    let at = claims.get("auth_time").unwrap();
    at.as_i64().unwrap()
}

fn jti_from_token(token: &str) -> String {
    let claims = token_claims(token);
    let at = claims.get("jti").unwrap();
    at.as_str().unwrap().to_string()
}

fn token_claims(token: &str) -> serde_json::Value {
    let (_, rest) = token.split_once('.').unwrap_or(("", ""));
    let (claims_b64, _) = rest.split_once('.').unwrap_or(("", ""));
    let bytes = base64_url_no_pad_decode(claims_b64).unwrap();
    let s = String::from_utf8_lossy(&bytes);
    serde_json::from_str::<serde_json::Value>(s.as_ref()).unwrap()
}

async fn validate_token(
    // access_token: &str,
    // payload: TokenValidationRequest,
    token: String,
    expected_cnf: Option<JktClaim<'_>>,
) -> Result<(), Box<dyn Error>> {
    let res = validate_token_request(token).await?;
    let text = expect_status!(res, 200).text().await?;
    let info = serde_json::from_str::<TokenInfo>(&text)?;
    assert!(info.active);
    if let Some(cnf) = expected_cnf {
        assert_eq!(info.cnf.unwrap().jkt, cnf.jkt);
    } else {
        assert!(info.cnf.is_none());
    }
    Ok(())
}

async fn validate_token_request(token: String) -> Result<reqwest::Response, Box<dyn Error>> {
    let res = reqwest::Client::new()
        .post(format!("{}/oidc/introspect", get_backend_url()))
        .header(AUTHORIZATION, format!("Bearer {}", token))
        .form(&TokenValidationRequest { token })
        .send()
        .await?;
    Ok(res)
}

// #1644: Dynamic Client Registration stays strict and REJECTS an unsupported grant type.
// `POST /clients_dyn` stores the advertised `grant_types` verbatim as the client's enabled
// flows, so an unsupported one (`urn:ietf:params:oauth:grant-type:jwt-bearer`, which Rauthy
// does not implement) must be rejected up front rather than persisted as a dead flow. The
// ephemeral (CIMD) opt-in path that *strips* unknown grants when
// `ephemeral_clients.ignore_unknown_auth_flows` is enabled is a separate code path and is not
// exercised here.
#[tokio::test]
async fn test_dcr_rejects_unsupported_grant() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let client = reqwest::Client::new();

    // Sent as raw JSON on purpose: `DynamicClientRequest::grant_types` is a `Vec<GrantType>`,
    // so the invalid payload this test is about cannot be expressed as a Rust value at all.
    // Going over the wire is also what a real client does, and it pins the behaviour at the
    // layer that now enforces it (`serde`) rather than at the validator.
    let payload = serde_json::json!({
        "redirect_uris": ["http://localhost:8080/*"],
        "grant_types": [
            "authorization_code",
            // unsupported by Rauthy -> DCR must reject the whole request
            "urn:ietf:params:oauth:grant-type:jwt-bearer"
        ],
        "client_name": "Dyn JWT Bearer Reject",
        "token_endpoint_auth_method": "none",
    });
    let res = client
        .post(format!("{backend_url}/clients_dyn"))
        .json(&payload)
        .send()
        .await?;
    // deserialization fails before the IP rate-limit, so this is a deterministic 400
    expect_status!(res, 400);

    Ok(())
}

// A static confidential client with `challenges = None` accepts optional S256 PKCE end-to-end
// (GET /authorize, POST /authorize, POST /authorize/refresh, and verifier enforcement at /token)
// while keeping non-PKCE logins working unchanged.
#[tokio::test]
async fn test_authorize_confidential_no_pkce_optional_s256() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let test_client = create_test_client(&TestClientSetup {
        name: "Confidential Optional PKCE".to_string(),
        flows: vec![GrantType::AuthorizationCode],
        redirect_uri: redirect_uri.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let admin = get_auth_headers().await?;

    // Clear configured challenges (`challenges = None`) on this confidential client.
    let mut upd = update_request(get_client(&admin, &test_client.id).await?);
    upd.challenges = None;
    put_client(&http, &admin, &test_client.id, &upd).await?;

    let test_user = TestUser::new("Optional Pkce", USER_PASSWORD).await?;
    let challenge = challenge_s256();
    let url_auth = format!("{backend_url}/oidc/authorize");
    let url_refresh = format!("{backend_url}/oidc/authorize/refresh");
    let url_token = format!("{backend_url}/oidc/token");

    // 1. Optional S256 on GET + POST /oidc/authorize
    let res = http
        .get(authorize_url_s256(&test_client.id, redirect_uri, ""))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let make_login = |cc: Option<String>, ccm: Option<String>| LoginRequest {
        email: Some(test_user.user.email.clone()),
        password: Some(USER_PASSWORD.to_string()),
        pow: String::new(),
        client_id: test_client.id.clone(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: Some("opt_s256".to_string()),
        nonce: None,
        code_challenge: cc,
        code_challenge_method: ccm,
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };

    let mut req_login = make_login(Some(challenge.clone()), Some("S256".to_string()));
    req_login.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers, req_login.clone()).await;
    let res = expect_status!(res, 202);
    let (code, state) = code_state_from_headers(&res)?;
    assert_eq!(state.as_deref(), Some("opt_s256"));

    // Token endpoint must enforce the optional challenge: missing verifier fails
    let mut req_token = TokenRequest {
        grant_type: GrantType::AuthorizationCode,
        code: Some(code),
        redirect_uri: Some(redirect_uri.to_string()),
        client_id: Some(test_client.id.clone()),
        client_secret: Some(test_client.secret.clone()),
        ..Default::default()
    };
    let res = http.post(&url_token).form(&req_token).send().await?;
    let res = expect_status!(res, 400);
    let err: ErrorResponse = res.json().await?;
    assert_eq!(err.error, ErrorResponseType::BadRequest);
    assert_eq!(err.message, "'code_verifier' is missing");

    // Wrong verifier fails with invalid_grant
    req_login.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers, req_login.clone()).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);
    req_token.code_verifier = Some("wrong_verifier_value_0123456789012345678901234567".to_string());
    let res = http.post(&url_token).form(&req_token).send().await?;
    assert_code_invalid_grant(res, "'code_verifier' does not match the challenge").await;

    // Matching verifier succeeds
    req_login.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers, req_login).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);
    req_token.code_verifier = Some(CHALLENGE_PLAIN.to_string());
    let res = http.post(&url_token).form(&req_token).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());

    // 2. Optional S256 on POST /oidc/authorize/refresh with the authenticated session
    let refresh_req = LoginRefreshRequest {
        client_id: test_client.id.clone(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: Some("opt_s256_refresh".to_string()),
        nonce: None,
        code_challenge: Some(challenge),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        fwda: None,
        consent: None,
    };
    let res = http
        .post(&url_refresh)
        .headers(headers.clone())
        .json(&refresh_req)
        .send()
        .await?;
    let res = expect_status!(res, 202);
    let (code, state) = code_state_from_headers(&res)?;
    assert_eq!(state.as_deref(), Some("opt_s256_refresh"));
    req_token.code = Some(code);
    req_token.code_verifier = Some(CHALLENGE_PLAIN.to_string());
    let res = http.post(&url_token).form(&req_token).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());

    // Disallowed PKCE methods (`plain`, omitted method, or invalid substring `"S"`) are rejected
    // on POST /oidc/authorize/refresh too.
    for (bad_challenge, bad_method, expected_msg) in [
        (
            CHALLENGE_PLAIN.to_string(),
            Some("plain".to_string()),
            Some("'code_challenge' not enabled for this client"),
        ),
        (
            CHALLENGE_PLAIN.to_string(),
            None,
            Some("'code_challenge' not enabled for this client"),
        ),
        (challenge_s256(), Some("S".to_string()), None),
    ] {
        let bad_refresh = LoginRefreshRequest {
            client_id: test_client.id.clone(),
            redirect_uri: redirect_uri.to_string(),
            scopes: None,
            state: Some("bad_refresh".to_string()),
            nonce: None,
            code_challenge: Some(bad_challenge),
            code_challenge_method: bad_method,
            resource: None,
            fwda: None,
            consent: None,
        };
        let res = http
            .post(&url_refresh)
            .headers(headers.clone())
            .json(&bad_refresh)
            .send()
            .await?;
        let res = expect_status!(res, 400);
        if let Some(msg) = expected_msg {
            let err: ErrorResponse = res.json().await?;
            assert_eq!(err.message, msg);
        }
    }

    // 3. Confidential client without PKCE keeps working when no challenge is sent, and rejects
    // an unsolicited `code_verifier` at /oidc/token (RFC 9700 §2.1.1 downgrade defense).
    let url_no_pkce = format!(
        "{}?client_id={}&redirect_uri={}&response_type=code&state=no_pkce",
        url_auth, test_client.id, redirect_uri,
    );
    let res = http.get(&url_no_pkce).send().await?;
    let res = expect_status!(res, 200);
    let headers_no_pkce = cookie_csrf_headers_from_res(res).await?;

    let mut req_no_pkce = make_login(None, None);
    req_no_pkce.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers_no_pkce, req_no_pkce.clone()).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);
    req_token.code_verifier = Some(CHALLENGE_PLAIN.to_string());
    let res = http.post(&url_token).form(&req_token).send().await?;
    assert_code_invalid_grant(res, "unexpected 'code_verifier'").await;

    req_no_pkce.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers_no_pkce, req_no_pkce).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);
    req_token.code_verifier = None;
    let res = http.post(&url_token).form(&req_token).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());

    test_user.delete().await?;
    delete_test_client(&test_client.id).await?;
    Ok(())
}

// Disallowed PKCE parameters (`plain` or omitted method on a `challenges = None` confidential
// client) must be rejected immediately on GET /authorize and before password authentication on
// POST /authorize so no login side effects (such as recording `last_login`) occur.
#[tokio::test]
async fn test_authorize_confidential_no_pkce_rejects_plain_before_auth()
-> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let test_client = create_test_client(&TestClientSetup {
        name: "Confidential Reject Plain PKCE".to_string(),
        flows: vec![GrantType::AuthorizationCode],
        redirect_uri: redirect_uri.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let admin = get_auth_headers().await?;

    let mut upd = update_request(get_client(&admin, &test_client.id).await?);
    upd.challenges = None;
    put_client(&http, &admin, &test_client.id, &upd).await?;

    let test_user = TestUser::new("Reject Plain", USER_PASSWORD).await?;
    let url_auth = format!("{backend_url}/oidc/authorize");

    // 1. GET /oidc/authorize with `plain` or omitted method fails fast with 400
    let client_id = &test_client.id;
    for extra in [
        format!("&code_challenge={CHALLENGE_PLAIN}&code_challenge_method=plain"),
        format!("&code_challenge={CHALLENGE_PLAIN}"),
    ] {
        let url = format!(
            "{url_auth}?client_id={client_id}&redirect_uri={redirect_uri}&response_type=code{extra}"
        );
        let res = http.get(&url).send().await?;
        let res = expect_status!(res, 400, "GET with {extra}");
        let body = res.text().await?;
        assert!(
            body.contains("'code_challenge' not enabled for this client"),
            "unexpected GET 400 body: {body}"
        );
    }

    // 2. POST /oidc/authorize with `plain` or omitted method fails before password auth:
    // `last_login` stays None.
    let url_valid = format!(
        "{}?client_id={}&redirect_uri={}&response_type=code",
        url_auth, test_client.id, redirect_uri,
    );
    let res = http.get(&url_valid).send().await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    for bad_method in [Some("plain".to_string()), None] {
        let req_login = LoginRequest {
            email: Some(test_user.user.email.clone()),
            password: Some(USER_PASSWORD.to_string()),
            pow: get_solved_pow().await,
            client_id: test_client.id.clone(),
            redirect_uri: redirect_uri.to_string(),
            scopes: None,
            state: Some("reject_plain".to_string()),
            nonce: None,
            code_challenge: Some(CHALLENGE_PLAIN.to_string()),
            code_challenge_method: bad_method,
            resource: None,
            resident_key_token: None,
            fwda: None,
            consent: None,
        };
        let res = http
            .post(&url_auth)
            .headers(headers.clone())
            .json(&req_login)
            .send()
            .await?;
        let res = expect_status!(res, 400);
        let err: ErrorResponse = res.json().await?;
        assert_eq!(err.error, ErrorResponseType::InvalidCredentials);
    }

    // Crucial invariant: password login must NOT have succeeded before PKCE validation rejected it
    let user_id = &test_user.user.id;
    let res = http
        .get(format!("{backend_url}/users/{user_id}"))
        .headers(admin)
        .send()
        .await?;
    let user_after = expect_status_json!(res, 200, UserResponse);
    assert_eq!(
        user_after.last_login, None,
        "last_login was recorded despite invalid PKCE params"
    );

    test_user.delete().await?;
    delete_test_client(&test_client.id).await?;
    Ok(())
}

// RFC 7636 §4.3: when a client enables `plain`, omitting `code_challenge_method` defaults to
// `plain` consistently across GET /oidc/authorize, POST /oidc/authorize, and POST /oidc/token.
#[tokio::test]
async fn test_authorize_omitted_challenge_method_defaults_to_plain() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let test_client = create_test_client(&TestClientSetup {
        name: "Omitted Challenge Method Plain".to_string(),
        flows: vec![GrantType::AuthorizationCode],
        redirect_uri: redirect_uri.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let admin = get_auth_headers().await?;

    let mut upd = update_request(get_client(&admin, &test_client.id).await?);
    upd.challenges = Some(vec!["S256".to_string(), "plain".to_string()]);
    put_client(&http, &admin, &test_client.id, &upd).await?;

    let test_user = TestUser::new("Omitted Method", USER_PASSWORD).await?;
    let url_auth = format!("{backend_url}/oidc/authorize");
    let url_token = format!("{backend_url}/oidc/token");

    let url_get = format!(
        "{}?client_id={}&redirect_uri={}&response_type=code&code_challenge={}",
        url_auth, test_client.id, redirect_uri, CHALLENGE_PLAIN,
    );
    let res = http.get(&url_get).send().await?;
    let res = expect_status!(res, 200);
    let headers = cookie_csrf_headers_from_res(res).await?;

    let mut req_login = LoginRequest {
        email: Some(test_user.user.email.clone()),
        password: Some(USER_PASSWORD.to_string()),
        pow: get_solved_pow().await,
        client_id: test_client.id.clone(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: Some("omitted_method".to_string()),
        nonce: None,
        code_challenge: Some(CHALLENGE_PLAIN.to_string()),
        code_challenge_method: None,
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };
    let res = send_login(&http, &url_auth, &headers, req_login.clone()).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;

    let mut req_token = TokenRequest {
        grant_type: GrantType::AuthorizationCode,
        code: Some(code),
        redirect_uri: Some(redirect_uri.to_string()),
        client_id: Some(test_client.id.clone()),
        client_secret: Some(test_client.secret.clone()),
        code_verifier: Some("wrong_plain_verifier_value_0123456789012345678901".to_string()),
        ..Default::default()
    };
    let res = http.post(&url_token).form(&req_token).send().await?;
    assert_code_invalid_grant(res, "'code_verifier' does not match the challenge").await;

    req_login.pow = get_solved_pow().await;
    let res = send_login(&http, &url_auth, &headers, req_login).await;
    let res = expect_status!(res, 202);
    let (code, _) = code_state_from_headers(&res)?;
    req_token.code = Some(code);
    req_token.code_verifier = Some(CHALLENGE_PLAIN.to_string());
    let res = http.post(&url_token).form(&req_token).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());

    test_user.delete().await?;
    delete_test_client(&test_client.id).await?;
    Ok(())
}
