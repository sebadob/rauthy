//! The public-API reach of the `acr` claim: the migration shape as the API exposes it, the
//! password-only and password+OTP logins at their level, refresh and token-exchange carry-forward,
//! and the provider config surface without the removed MFA claim fields. Levels 3-6 and the
//! ceremony gates live in the unit tests of `rauthy-data` — a passkey cannot be registered from a
//! test, and live webauthn ceremonies or MDS verification never belong in this suite.

use crate::common::{
    LoginTarget, TestClient, TestClientSetup, TestUser, USER_PASSWORD, code_state_from_headers,
    cookie_csrf_headers_from_res_direct, create_client, create_test_client, decode_claims,
    delete_test_client, device_auth, get_auth_headers, get_backend_url, get_solved_pow,
    login_session, password_token_set_for, put_client, rotate_client_secret, send_login,
};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::clients::{ClientResponse, NewClientRequest, UpdateClientRequest};
use rauthy_api_types::oidc::{
    GrantType, JwkKeyPairAlg, LoginRefreshRequest, LoginRequest, TokenRequest, TokenType,
};
use rauthy_api_types::users::{
    MfaModTokenRequest, MfaModTokenResponse, MfaPurpose, OtpActivateRequest, OtpAuthFinishRequest,
    OtpAuthStartRequest, OtpCreateRequest, OtpGetResponse, OtpKind,
};
use rauthy_common::sha256;
use rauthy_common::utils::{base64_url_encode, new_store_id};
use rauthy_error::ErrorResponse;
use rauthy_service::token_set::TokenSet;
use reqwest::header::HeaderMap;
use reqwest::{Client, Response};
use serde_json::json;
use std::error::Error;

/// The PKCE verifier of the login ceremonies these tests run.
const PKCE_VERIFIER: &str = "Ajk3hfdVsDu8DpYuZeYbUfNIWSYdq5sKjpDcTWgM7RBsXQEkSmTNXV6wLvHUmJYQ";
/// The only `redirect_uri` of the clients these tests create.
const REDIRECT_URI: &str = "http://localhost:3000/oidc/callback";
/// The only `allowed_resources` entry of the exchanging client.
const TARGET: &str = "https://acr-exchange.example.com/api";

/// The OTP entry of the `AwaitMfa` body of a `POST /oidc/authorize`, as far as a ceremony needs.
#[derive(serde::Deserialize)]
struct OtpChallenge {
    code: String,
    active_otps: Vec<ActiveOtp>,
}

#[derive(serde::Deserialize)]
struct ActiveOtp {
    otp_id: String,
}

/// Opens a session in `Init` state and returns its cookie + CSRF headers.
async fn init_session() -> Result<HeaderMap, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/oidc/session", get_backend_url()))
        .send()
        .await?;
    cookie_csrf_headers_from_res_direct(res).await
}

/// The password login of `email` on the `rauthy` client, see [`login_to`].
async fn login(email: &str, password: &str, session: &HeaderMap) -> Response {
    let redirect_uri = format!("{}/oidc/callback", get_backend_url());
    login_to("rauthy", &redirect_uri, email, password, session).await
}

/// The password login of `email` on the given client, as the raw response, with the consent it asks
/// for handled by `send_login`.
async fn login_to(
    client_id: &str,
    redirect_uri: &str,
    email: &str,
    password: &str,
    session: &HeaderMap,
) -> Response {
    let backend = get_backend_url();
    let challenge = base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()));
    let req = LoginRequest {
        email: Some(email.to_string()),
        password: Some(password.to_string()),
        pow: get_solved_pow().await,
        pow_solve_dur_ms: None,
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        scopes: None,
        state: None,
        nonce: Some("AcrOtpNonce".to_string()),
        code_challenge: Some(challenge.clone()),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };

    let url_auth = format!(
        "{backend}/oidc/authorize?client_id={client_id}&redirect_uri={redirect_uri}\
        &response_type=code&code_challenge={challenge}&code_challenge_method=S256"
    );
    send_login(&Client::new(), &url_auth, session, req).await
}

/// The OTP code the backend has emailed to the user right now. This is the dev-only endpoint that
/// is compiled out of release builds and gated behind `dev_mode`, and it is the only way for a
/// test to ever get a valid code, because emails go nowhere during tests.
async fn dev_otp_code(user_id: &str) -> Result<String, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/dev/otp_code", get_backend_url()))
        .json(&serde_json::json!({ "user_id": user_id }))
        .send()
        .await?;

    Ok(expect_status!(res, 200).text().await?)
}

/// Makes sure the user has an active email OTP, enrolling one over its own login if needed.
async fn ensure_otp(user_id: &str, email: &str) -> Result<(), Box<dyn Error>> {
    let backend = get_backend_url();
    let session = init_session().await?;
    // the login stops at the 2nd factor -> there already is an active OTP
    if login(email, USER_PASSWORD, &session).await.status() == 200 {
        return Ok(());
    }

    let res = Client::new()
        .post(format!("{backend}/users/{user_id}/mfa_token"))
        .headers(session.clone())
        .json(&MfaModTokenRequest {
            password: Some(USER_PASSWORD.to_string()),
            mfa_code: None,
        })
        .send()
        .await?;
    let mod_token = expect_status_json!(res, 200, MfaModTokenResponse);

    let res = Client::new()
        .post(format!("{backend}/users/{user_id}/otp"))
        .headers(session.clone())
        .json(&OtpCreateRequest {
            otp_name: Some("acr test".to_string()),
            otp_kind: OtpKind::Email,
            mfa_mod_token_id: mod_token.id.clone(),
        })
        .send()
        .await?;
    // `406` means an OTP row already existed and only needs its id from the list
    let otp_id = match res.status().as_u16() {
        201 => res.json::<OtpGetResponse>().await?.id,
        406 => {
            let res = Client::new()
                .get(format!("{backend}/users/{user_id}/otp"))
                .headers(session.clone())
                .send()
                .await?;
            expect_status_json!(res, 200, Vec<OtpGetResponse>)
                .first()
                .expect("the existing OTP row")
                .id
                .clone()
        }
        s => panic!("unexpected OTP create response: {s}"),
    };

    let res = Client::new()
        .put(format!("{backend}/users/{user_id}/otp"))
        .headers(session)
        .json(&OtpActivateRequest {
            otp_id,
            otp_code: dev_otp_code(user_id).await?,
            mfa_mod_token_id: mod_token.id,
        })
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

/// Starts the OTP ceremony for the challenge on this session.
async fn otp_start(
    session: &HeaderMap,
    challenge: &OtpChallenge,
) -> Result<String, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/users/otp_start", get_backend_url()))
        .headers(session.clone())
        .json(&OtpAuthStartRequest {
            otp_id: challenge.active_otps[0].otp_id.clone(),
            purpose: MfaPurpose::Login(challenge.code.clone()),
        })
        .send()
        .await?;
    let start = expect_status_json!(res, 200, serde_json::Value);

    Ok(start["code"].as_str().unwrap_or_default().to_string())
}

/// Completes a started ceremony with the code from the dev-only reveal. For a login ceremony, this
/// is the response that finalizes the login: `LoggedIn` is a `202` with the callback `Location`.
async fn otp_finish(
    session: &HeaderMap,
    user_id: &str,
    start_code: &str,
) -> Result<Response, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/users/otp_finish", get_backend_url()))
        .headers(session.clone())
        .json(&OtpAuthFinishRequest {
            code: start_code.to_string(),
            otp_code: dev_otp_code(user_id).await?,
        })
        .send()
        .await?;
    Ok(expect_status!(res, 202))
}

/// `GET /sessions` answers every session with its level in `acr`, and `is_mfa` is gone for good.
async fn assert_session_acr(user_id: &str, expected: i64) -> Result<(), Box<dyn Error>> {
    let res = Client::new()
        .get(format!("{}/sessions", get_backend_url()))
        .headers(get_auth_headers().await?)
        .send()
        .await?;
    let sessions: Vec<serde_json::Value> = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let session = sessions
        .iter()
        .find(|s| s["user_id"].as_str() == Some(user_id))
        .unwrap_or_else(|| panic!("no session of user {user_id} in the session list"));
    assert_eq!(session["acr"], json!(expected), "session of user {user_id}");
    assert!(
        session.get("is_mfa").is_none(),
        "the session API must not expose is_mfa anymore"
    );
    Ok(())
}

/// A password-only login sits at the lowest level: the session is `acr` 1, and access, id and
/// refreshed tokens carry `acr = 1` with `amr ["pwd"]`. The session-less password grant answers
/// with the same level, and a refresh carries the claim forward like `amr`.
#[tokio::test]
async fn test_password_login_yields_acr_1_and_amr_pwd() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Acr Password", USER_PASSWORD).await?;
    let client = create_test_client(&TestClientSetup {
        name: "acr password test".to_string(),
        flows: vec![
            GrantType::Password,
            GrantType::AuthorizationCode,
            GrantType::RefreshToken,
        ],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    let (_session, ts) = login_session(&LoginTarget {
        email: user.user.email.clone(),
        password: USER_PASSWORD.to_string(),
        client_id: client.id.clone(),
        client_secret: Some(client.secret.clone()),
        redirect_uri: REDIRECT_URI.to_string(),
    })
    .await;

    let claims = decode_claims(&ts.access_token);
    assert_eq!(
        claims["acr"],
        json!(1),
        "password login: access token `acr`"
    );
    assert_eq!(
        claims["amr"],
        json!(["pwd"]),
        "password login: access token `amr`"
    );

    let id_claims = decode_claims(
        ts.id_token
            .as_deref()
            .expect("the id token of a password login"),
    );
    assert_eq!(id_claims["acr"], json!(1), "password login: id token `acr`");
    assert_eq!(
        id_claims["amr"],
        json!(["pwd"]),
        "password login: id token `amr`"
    );

    // the session-less password grant answers with the same level and context
    let grant_ts =
        password_token_set_for(&Client::new(), &client, &user.user.email, USER_PASSWORD).await;
    let grant_claims = decode_claims(&grant_ts.access_token);
    assert_eq!(
        grant_claims["acr"],
        json!(1),
        "password grant: access token `acr`"
    );
    assert_eq!(
        grant_claims["amr"],
        json!(["pwd"]),
        "password grant: access token `amr`"
    );

    // a refresh carries `acr` forward like it carries `amr`, on the issuing client
    let res = Client::new()
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&TokenRequest {
            grant_type: GrantType::RefreshToken,
            client_id: Some(client.id.clone()),
            client_secret: Some(client.secret.clone()),
            refresh_token: Some(
                ts.refresh_token
                    .clone()
                    .expect("the refresh token of a password login"),
            ),
            ..Default::default()
        })
        .send()
        .await
        .expect("the test backend to be running");
    let refreshed: TokenSet = expect_status_json!(res, 200, TokenSet);
    let refresh_claims = decode_claims(&refreshed.access_token);
    assert_eq!(
        refresh_claims["acr"],
        json!(1),
        "refreshed access token `acr`"
    );
    assert_eq!(
        refresh_claims["amr"],
        json!(["pwd"]),
        "refreshed access token `amr`"
    );

    assert_session_acr(&user.user.id, 1).await?;

    delete_test_client(&client.id).await?;
    user.delete().await?;
    Ok(())
}

/// A password login completed with an email OTP ceremony sits at level 2: the session is `acr` 2,
/// and both tokens carry `acr = 2` with `amr ["pwd", "otp"]`. The refresh carries it forward.
#[tokio::test]
async fn test_password_otp_login_yields_acr_2_and_amr_pwd_otp() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Acr Otp", USER_PASSWORD).await?;
    ensure_otp(&user.user.id, &user.user.email).await?;

    let client = create_test_client(&TestClientSetup {
        name: "acr otp test".to_string(),
        flows: vec![
            GrantType::Password,
            GrantType::AuthorizationCode,
            GrantType::RefreshToken,
        ],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    // the authorize login on the client of this test, stopped at the OTP ceremony
    let session = init_session().await?;
    let challenge = base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()));
    let backend = get_backend_url();
    let url_auth = format!(
        "{backend}/oidc/authorize?client_id={}&redirect_uri={REDIRECT_URI}\
        &response_type=code&code_challenge={challenge}&code_challenge_method=S256",
        client.id
    );
    let req = LoginRequest {
        email: Some(user.user.email.clone()),
        password: Some(USER_PASSWORD.to_string()),
        pow: get_solved_pow().await,
        pow_solve_dur_ms: None,
        client_id: client.id.clone(),
        redirect_uri: REDIRECT_URI.to_string(),
        scopes: None,
        state: None,
        nonce: Some("AcrOtpNonce".to_string()),
        code_challenge: Some(challenge.clone()),
        code_challenge_method: Some("S256".to_string()),
        resource: None,
        resident_key_token: None,
        fwda: None,
        consent: None,
    };
    let res = send_login(&Client::new(), &url_auth, &session, req).await;
    let [otp_challenge] = expect_status_json!(res, 200, [OtpChallenge; 1]);
    let start_code = otp_start(&session, &otp_challenge).await?;
    let res = otp_finish(&session, &user.user.id, &start_code).await?;

    let (code, _state) = code_state_from_headers(&res)?;
    let res = Client::new()
        .post(format!("{backend}/oidc/token"))
        .form(&TokenRequest {
            grant_type: GrantType::AuthorizationCode,
            code: Some(code),
            redirect_uri: Some(REDIRECT_URI.to_string()),
            client_id: Some(client.id.clone()),
            client_secret: Some(client.secret.clone()),
            code_verifier: Some(PKCE_VERIFIER.to_string()),
            ..Default::default()
        })
        .send()
        .await?;
    let ts: TokenSet = expect_status_json!(res, 200, TokenSet);

    let claims = decode_claims(&ts.access_token);
    assert_eq!(
        claims["acr"],
        json!(2),
        "password+OTP login: access token `acr`"
    );
    assert_eq!(
        claims["amr"],
        json!(["pwd", "otp"]),
        "password+OTP login: access token `amr`"
    );

    let id_claims = decode_claims(
        ts.id_token
            .as_deref()
            .expect("the id token of an OTP login"),
    );
    assert_eq!(
        id_claims["acr"],
        json!(2),
        "password+OTP login: id token `acr`"
    );
    assert_eq!(
        id_claims["amr"],
        json!(["pwd", "otp"]),
        "password+OTP login: id token `amr`"
    );

    // the refresh runs on the issuing client of the login above
    let res = Client::new()
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&TokenRequest {
            grant_type: GrantType::RefreshToken,
            client_id: Some(client.id.clone()),
            client_secret: Some(client.secret.clone()),
            refresh_token: Some(
                ts.refresh_token
                    .clone()
                    .expect("the refresh token of an OTP login"),
            ),
            ..Default::default()
        })
        .send()
        .await
        .expect("the test backend to be running");
    let refreshed: TokenSet = expect_status_json!(res, 200, TokenSet);
    let refresh_claims = decode_claims(&refreshed.access_token);
    assert_eq!(
        refresh_claims["acr"],
        json!(2),
        "refreshed access token `acr`"
    );
    assert_eq!(
        refresh_claims["amr"],
        json!(["pwd", "otp"]),
        "refreshed access token `amr`"
    );

    assert_session_acr(&user.user.id, 2).await?;

    delete_test_client(&client.id).await?;
    user.delete().await?;
    Ok(())
}

/// The token-exchange flow carries `acr` forward from the subject claims like it carries `amr`.
#[tokio::test]
async fn test_token_exchange_carries_acr_forward() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Acr Exchange", USER_PASSWORD).await?;
    let admin = get_auth_headers().await?;
    let http = Client::new();

    // a confidential client with the password and exchange flows and the target resource
    let id = format!("test_{}", new_store_id());
    create_client(
        &http,
        &admin,
        &NewClientRequest {
            id: id.clone(),
            secret: None,
            name: Some("acr exchange test".to_string()),
            confidential: true,
            redirect_uris: vec![REDIRECT_URI.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    put_client(
        &http,
        &admin,
        &id,
        &UpdateClientRequest {
            name: Some("acr exchange test".to_string()),
            confidential: true,
            redirect_uris: vec![REDIRECT_URI.to_string()],
            post_logout_redirect_uris: None,
            allowed_origins: None,
            enabled: true,
            flows_enabled: vec![GrantType::Password, GrantType::TokenExchange],
            access_token_alg: JwkKeyPairAlg::EdDSA,
            id_token_alg: JwkKeyPairAlg::EdDSA,
            auth_code_lifetime: 60,
            access_token_lifetime: 300,
            scopes: vec!["openid".to_string()],
            default_scopes: vec!["openid".to_string()],
            challenges: Some(vec!["S256".to_string()]),
            min_acr: 1,
            min_cert_level: None,
            client_uri: None,
            contacts: None,
            backchannel_logout_uri: None,
            restrict_group_prefix: None,
            claims: None,
            claims_at_root: false,
            allowed_resources: Some(vec![TARGET.to_string()]),
            default_aud: None,
            actor_same_client: false,
            scim: None,
            consent: None,
        },
    )
    .await?;
    let secret = rotate_client_secret(&http, &admin, &id).await?;
    let client = TestClient {
        id: id.clone(),
        secret,
    };

    let subject_ts = password_token_set_for(&http, &client, &user.user.email, USER_PASSWORD).await;
    let subject_claims = decode_claims(&subject_ts.access_token);
    assert_eq!(
        subject_claims["acr"],
        json!(1),
        "the subject token of an exchange carries acr 1"
    );

    let res = http
        .post(format!("{}/oidc/token", get_backend_url()))
        .form(&TokenRequest {
            grant_type: GrantType::TokenExchange,
            client_id: Some(id.clone()),
            client_secret: Some(client.secret.clone()),
            subject_token: Some(subject_ts.access_token.clone()),
            subject_token_type: Some(TokenType::AccessToken.to_string()),
            audience: Some(TARGET.to_string()),
            ..Default::default()
        })
        .send()
        .await?;
    let ts: TokenSet = expect_status_json!(res, 200, TokenSet);

    let claims = decode_claims(&ts.access_token);
    assert_eq!(
        claims["acr"],
        json!(1),
        "the exchanged token carries `acr` 1"
    );
    assert_eq!(
        claims["acr"], subject_claims["acr"],
        "the exchanged token carries `acr` forward"
    );
    assert_eq!(
        claims["amr"], subject_claims["amr"],
        "the exchanged token carries `amr` forward"
    );

    delete_test_client(&id).await?;
    user.delete().await?;
    Ok(())
}

/// Updates the given fields of the client and returns the raw response.
async fn patch_client(
    client_id: &str,
    fields: serde_json::Value,
) -> Result<Response, Box<dyn Error>> {
    let http = Client::new();
    let url = format!("{}/clients/{client_id}", get_backend_url());
    let admin = get_auth_headers().await?;

    let res = http.get(&url).headers(admin.clone()).send().await?;
    let mut client = expect_status_json!(res, 200, serde_json::Value);
    for (key, value) in fields.as_object().unwrap() {
        client[key] = value.clone();
    }

    Ok(http.put(&url).headers(admin).json(&client).send().await?)
}

/// Sets the minimum levels of the client and returns the raw response.
async fn put_min_levels(
    client_id: &str,
    min_acr: i32,
    min_cert_level: i32,
) -> Result<Response, Box<dyn Error>> {
    let fields = json!({ "min_acr": min_acr, "min_cert_level": min_cert_level });
    patch_client(client_id, fields).await
}

/// A silent re-login to the client with the existing session.
async fn login_refresh(client_id: &str, session: &HeaderMap) -> Result<Response, Box<dyn Error>> {
    Ok(Client::new()
        .post(format!("{}/oidc/authorize/refresh", get_backend_url()))
        .headers(session.clone())
        .json(&LoginRefreshRequest {
            client_id: client_id.to_string(),
            redirect_uri: REDIRECT_URI.to_string(),
            scopes: None,
            state: None,
            nonce: Some("AcrOtpNonce".to_string()),
            code_challenge: Some(base64_url_encode(sha256!(PKCE_VERIFIER.as_bytes()))),
            code_challenge_method: Some("S256".to_string()),
            resource: None,
            fwda: None,
            consent: None,
        })
        .send()
        .await?)
}

/// `min_acr` and `min_cert_level` are validated against the login itself. A session from a weaker
/// login must step up, and a login that can never be strong enough is rejected.
#[tokio::test]
async fn test_client_min_acr_is_enforced() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Acr Minimum", USER_PASSWORD).await?;
    let email = &user.user.email;
    let client = create_test_client(&TestClientSetup {
        name: "min acr test".to_string(),
        flows: vec![GrantType::AuthorizationCode],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;

    // out of range, and a certification level without a passkey
    for (min_acr, min_cert_level) in [(0, 0), (7, 0), (3, -1), (3, 8), (1, 1), (2, 1)] {
        let res = put_min_levels(&client.id, min_acr, min_cert_level).await?;
        expect_status!(res, 400, format!("{min_acr} / {min_cert_level}"));
    }

    // a password login is good enough without any minimum, which also saves the user's consent
    let session = init_session().await?;
    let res = login_to(&client.id, REDIRECT_URI, email, USER_PASSWORD, &session).await;
    expect_status!(res, 202);
    let res = login_refresh(&client.id, &session).await?;
    expect_status!(res, 202);

    let res = put_min_levels(&client.id, 2, 0).await?;
    let updated = expect_status_json!(res, 200, ClientResponse);
    assert_eq!(updated.min_acr, 2);
    assert_eq!(updated.min_cert_level, 0);

    // neither the existing session nor a new login can do any MFA
    let res = login_refresh(&client.id, &session).await?;
    let err = expect_status_json!(res, 406, ErrorResponse);
    assert_eq!(err.message, "MFA is required for this client");
    let session_new = init_session().await?;
    let res = login_to(&client.id, REDIRECT_URI, email, USER_PASSWORD, &session_new).await;
    expect_status!(res, 406);

    // the account has MFA now, but the session is still from the password login -> step up
    ensure_otp(&user.user.id, email).await?;
    let res = login_refresh(&client.id, &session).await?;
    let [challenge] = expect_status_json!(res, 200, [OtpChallenge; 1]);
    let start_code = otp_start(&session, &challenge).await?;
    otp_finish(&session, &user.user.id, &start_code).await?;

    // the upgraded session is good enough from now on
    let res = login_refresh(&client.id, &session).await?;
    expect_status!(res, 202);

    // an OTP can never reach these
    for (min_acr, min_cert_level) in [(3, 0), (3, 4), (6, 0)] {
        let res = put_min_levels(&client.id, min_acr, min_cert_level).await?;
        expect_status!(res, 200);

        let res = login_refresh(&client.id, &session).await?;
        let err = expect_status_json!(res, 406, ErrorResponse);
        assert_eq!(err.message, "A stronger login is required for this client");
        let session_new = init_session().await?;
        let res = login_to(&client.id, REDIRECT_URI, email, USER_PASSWORD, &session_new).await;
        expect_status!(res, 406);
    }

    delete_test_client(&client.id).await?;
    user.delete().await?;
    Ok(())
}

/// A device can only be approved from a session that is strong enough for its client.
#[tokio::test]
async fn test_client_min_acr_device_code() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Acr Device", USER_PASSWORD).await?;
    let client = create_test_client(&TestClientSetup {
        name: "min acr device test".to_string(),
        flows: vec![GrantType::DeviceCode],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;
    let http = Client::new();
    let (session, _) = login_session(&LoginTarget {
        email: user.user.email.clone(),
        password: USER_PASSWORD.to_string(),
        client_id: "rauthy".to_string(),
        client_secret: None,
        redirect_uri: format!("{}/oidc/callback", get_backend_url()),
    })
    .await;
    let form = [
        ("client_id", client.id.as_str()),
        ("client_secret", client.secret.as_str()),
    ];
    let res = device_auth(&http, &form).await?;
    let auth = expect_status_json!(res, 200, serde_json::Value);

    for (min_acr, status) in [(2, 406), (1, 202)] {
        let res = put_min_levels(&client.id, min_acr, 0).await?;
        expect_status!(res, 200);
        let res = http
            .post(format!("{}/oidc/device/verify", get_backend_url()))
            .headers(session.clone())
            .json(&json!({
                "user_code": auth["user_code"],
                "pow": get_solved_pow().await,
                "device_accepted": "accept",
            }))
            .send()
            .await?;
        expect_status!(res, status, format!("min_acr {min_acr}"));
    }

    delete_test_client(&client.id).await?;
    user.delete().await?;
    Ok(())
}

/// A `forward_auth` session from a weaker login is sent to the login page again.
#[tokio::test]
async fn test_client_min_acr_forward_auth() -> Result<(), Box<dyn Error>> {
    let origin = "http://localhost:3000";
    let user = TestUser::new("Acr Forward Auth", USER_PASSWORD).await?;
    let client = create_test_client(&TestClientSetup {
        name: "min acr forward auth test".to_string(),
        flows: vec![GrantType::AuthorizationCode],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    })
    .await?;
    let fields = json!({ "allowed_origins": [origin], "challenges": null });
    expect_status!(patch_client(&client.id, fields).await?, 200);

    let url_fwda = format!("{}/clients/{}/forward_auth", get_backend_url(), client.id);
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let forward_auth = async |cookies: &str| {
        http.get(format!("{url_fwda}?danger_cookie_insecure=true"))
            .header("X-Forwarded-Proto", "http")
            .header("X-Forwarded-Host", "localhost:3000")
            .header("X-Forwarded-URI", "/")
            .header("X-Forwarded-Method", "GET")
            .header("Cookie", cookies)
            .send()
            .await
    };

    // without a session, the response carries the `state` for the login
    let res = expect_status!(forward_auth("").await?, 401);
    let location = res.headers()["location"].to_str()?;
    let (_, state) = location.split_once("&state=").unwrap();
    let state = state.trim_end_matches("&fwda=true");

    let session = init_session().await?;
    let req = LoginRequest {
        email: Some(user.user.email.clone()),
        password: Some(USER_PASSWORD.to_string()),
        pow: get_solved_pow().await,
        pow_solve_dur_ms: None,
        client_id: client.id.clone(),
        redirect_uri: REDIRECT_URI.to_string(),
        scopes: None,
        state: Some(state.to_string()),
        nonce: None,
        code_challenge: None,
        code_challenge_method: None,
        resource: None,
        resident_key_token: None,
        fwda: Some(true),
        consent: None,
    };
    let url_auth = format!("{}/oidc/authorize", get_backend_url());
    let res = send_login(&http, &url_auth, &session, req).await;
    let (code, _) = code_state_from_headers(&expect_status!(res, 202))?;

    let res = http
        .get(format!("{url_fwda}/callback?code={code}&state={state}"))
        .header("X-Forwarded-Proto", "http")
        .header("X-Forwarded-Host", "localhost:3000")
        .send()
        .await?;
    let res = expect_status!(res, 302);
    let cookies = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|c| c.to_str().unwrap().split(';').next().unwrap())
        .collect::<Vec<_>>()
        .join("; ");

    for (min_acr, status) in [(1, 200), (2, 401), (1, 200)] {
        expect_status!(put_min_levels(&client.id, min_acr, 0).await?, 200);
        let res = forward_auth(&cookies).await?;
        expect_status!(res, status, format!("min_acr {min_acr}"));
    }

    delete_test_client(&client.id).await?;
    user.delete().await?;
    Ok(())
}

/// The provider config no longer accepts, stores or displays the removed MFA claim fields: a
/// request carrying them is accepted without them, and the provider list never answers them.
#[tokio::test]
async fn test_provider_config_never_exposes_mfa_claim_fields() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let http = Client::new();
    let issuer = format!("http://localhost:1/acr-{}", new_store_id());

    let res = http
        .post(format!("{}/providers/create", get_backend_url()))
        .headers(admin.clone())
        .json(&json!({
            "name": "Acr Mfa Claim Test",
            "typ": "custom",
            "enabled": true,
            "issuer": issuer,
            "authorization_endpoint": "http://localhost:1/authorize",
            "token_endpoint": "http://localhost:1/token",
            "userinfo_endpoint": "http://localhost:1/userinfo",
            "use_pkce": true,
            "client_secret_basic": false,
            "client_secret_post": false,
            "auto_onboarding": false,
            "auto_link": false,
            "hide_login": false,
            "client_id": "rauthy",
            "scope": "openid",
            "mfa_claim_path": "$.mfa",
            "mfa_claim_value": "true",
        }))
        .send()
        .await?;
    let created: serde_json::Value = expect_status_json!(res, 200, serde_json::Value);
    let id = created["id"].as_str().expect("the provider id").to_string();

    let res = http
        .post(format!("{}/providers", get_backend_url()))
        .headers(admin.clone())
        .send()
        .await?;
    let providers: Vec<serde_json::Value> = expect_status_json!(res, 200, Vec<serde_json::Value>);
    let provider = providers
        .iter()
        .find(|p| p["id"].as_str() == Some(id.as_str()))
        .expect("the created provider in the list");

    assert!(
        provider.get("mfa_claim_path").is_none(),
        "mfa_claim_path must not be stored or displayed anymore"
    );
    assert!(
        provider.get("mfa_claim_value").is_none(),
        "mfa_claim_value must not be stored or displayed anymore"
    );

    let res = http
        .delete(format!("{}/providers/{id}", get_backend_url()))
        .headers(admin)
        .send()
        .await?;
    expect_status!(res, 200);
    Ok(())
}
