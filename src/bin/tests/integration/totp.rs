//! The full life of a TOTP: registration, activation, login, replay and brute-force protection.
//!
//! These tests need `otp.time.enable` and the bootstrap API key, just like the `otp_email_secret`
//! suite, which also provides all the fixtures.
use crate::common::get_backend_url;
use crate::otp_email_secret::{
    OtpChallenge, PASSWORD_ONLY, SUFFIX, code_from_secret, create_test_user, gated_suite_ready,
    init_session, login, otp_finish, otp_rows, otp_start,
};
use crate::{expect_status, expect_status_json};
use futures::future::join_all;
use rauthy_api_types::users::{
    MfaModTokenRequest, MfaModTokenResponse, MfaPurpose, OtpActivateRequest, OtpAuthStartRequest,
    OtpCreateRequest, OtpCreateResponse, OtpKind,
};
use reqwest::header::HeaderMap;
use reqwest::{Client, Response};
use std::error::Error;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PERIOD: i64 = 30;

/// The current time step, with enough time left that the backend still sees the same one.
async fn current_step() -> i64 {
    loop {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the system clock")
            .as_secs() as i64;
        if now % PERIOD < PERIOD - 10 {
            return now / PERIOD;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Decodes the secret like an authenticator app: RFC 4648 base32 without padding.
fn base32_decode(input: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    let mut buf = 0u32;
    let mut bits = 0;
    for c in input.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            c => panic!("invalid base32 character: {c}"),
        };
        buf = (buf << 5) | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

async fn mfa_mod_token(user_id: &str, session: &HeaderMap) -> Result<String, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/users/{user_id}/mfa_token", get_backend_url()))
        .headers(session.clone())
        .json(&MfaModTokenRequest {
            password: Some(PASSWORD_ONLY.to_string()),
            mfa_code: None,
        })
        .send()
        .await?;
    Ok(expect_status_json!(res, 200, MfaModTokenResponse).id)
}

async fn create_totp(
    user_id: &str,
    session: &HeaderMap,
    mfa_mod_token_id: &str,
) -> Result<OtpCreateResponse, Box<dyn Error>> {
    let res = Client::new()
        .post(format!("{}/users/{user_id}/otp", get_backend_url()))
        .headers(session.clone())
        .json(&OtpCreateRequest {
            otp_name: Some("My Phone".to_string()),
            otp_kind: OtpKind::Time,
            mfa_mod_token_id: mfa_mod_token_id.to_string(),
        })
        .send()
        .await?;
    Ok(expect_status_json!(res, 201, OtpCreateResponse))
}

async fn activate(
    user_id: &str,
    session: &HeaderMap,
    mfa_mod_token_id: &str,
    otp_id: &str,
    otp_code: &str,
) -> Result<Response, Box<dyn Error>> {
    Ok(Client::new()
        .put(format!("{}/users/{user_id}/otp", get_backend_url()))
        .headers(session.clone())
        .json(&OtpActivateRequest {
            otp_id: otp_id.to_string(),
            otp_code: otp_code.to_string(),
            mfa_mod_token_id: mfa_mod_token_id.to_string(),
        })
        .send()
        .await?)
}

/// Creates a user with an active TOTP and returns its id, secret and the time step used up by the
/// activation.
async fn user_with_totp(email: &str) -> Result<(String, Vec<u8>, i64), Box<dyn Error>> {
    let user_id = create_test_user(email).await?;
    let session = init_session().await?;
    expect_status!(login(email, PASSWORD_ONLY, &session).await, 202);

    let token = mfa_mod_token(&user_id, &session).await?;
    let created = create_totp(&user_id, &session, &token).await?;
    let secret = base32_decode(&created.totp.expect("the TOTP setup").secret);

    let step = current_step().await - 1;
    let code = code_from_secret(&secret, step);
    let res = activate(&user_id, &session, &token, &created.otp.id, &code).await?;
    expect_status!(res, 200);

    Ok((user_id, secret, step))
}

/// A password login up to the 2nd factor, finished with the given code.
async fn login_with_code(email: &str, code: &str) -> Result<Response, Box<dyn Error>> {
    let session = init_session().await?;
    let res = login(email, PASSWORD_ONLY, &session).await;
    let [challenge] = expect_status_json!(res, 200, [OtpChallenge; 1]);
    assert_eq!(challenge.active_otps.len(), 1);
    let start_code = otp_start(&session, &challenge).await?;
    otp_finish(&session, &start_code, code).await
}

#[tokio::test]
async fn test_totp_registration() -> Result<(), Box<dyn Error>> {
    if !gated_suite_ready().await? {
        return Ok(());
    }
    let email = format!("totp-registration-{}@localhost", *SUFFIX);
    let user_id = create_test_user(&email).await?;
    let session = init_session().await?;
    expect_status!(login(&email, PASSWORD_ONLY, &session).await, 202);
    let token = mfa_mod_token(&user_id, &session).await?;

    let first = create_totp(&user_id, &session, &token).await?;
    let created = create_totp(&user_id, &session, &token).await?;
    let setup = created.totp.expect("the TOTP setup");
    assert!(setup.uri.starts_with("otpauth://totp/"));
    assert!(setup.uri.contains(&format!("secret={}&", setup.secret)));
    assert!(setup.uri.ends_with("&algorithm=SHA512&digits=6&period=30"));
    assert!(setup.qr_code_svg.starts_with("<svg"));

    // an unfinished registration is replaced, and does not show up as 2nd factor
    let rows = otp_rows(&user_id).await?;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].id, first.otp.id);
    assert_eq!(rows[0].id, created.otp.id);
    assert!(!rows[0].is_active);
    let res = login(&email, PASSWORD_ONLY, &init_session().await?).await;
    expect_status!(res, 202);

    // it cannot be used for a ceremony before the activation
    let res = Client::new()
        .post(format!("{}/users/otp_start", get_backend_url()))
        .headers(session.clone())
        .json(&OtpAuthStartRequest {
            otp_id: created.otp.id.clone(),
            purpose: MfaPurpose::MfaModToken,
        })
        .send()
        .await?;
    expect_status!(res, 400);

    // outside the accepted clock drift
    let secret = base32_decode(&setup.secret);
    let step = current_step().await;
    let expired = code_from_secret(&secret, step - 3);
    let res = activate(&user_id, &session, &token, &created.otp.id, &expired).await?;
    expect_status!(res, 400);

    let code = code_from_secret(&secret, step);
    let res = activate(&user_id, &session, &token, &created.otp.id, &code).await?;
    expect_status!(res, 200);
    let rows = otp_rows(&user_id).await?;
    assert!(rows[0].is_active);
    assert_eq!(rows[0].last_used, step * PERIOD);

    Ok(())
}

#[tokio::test]
async fn test_totp_login_accepts_each_code_once() -> Result<(), Box<dyn Error>> {
    if !gated_suite_ready().await? {
        return Ok(());
    }
    let email = format!("totp-login-{}@localhost", *SUFFIX);
    let (_, secret, step) = user_with_totp(&email).await?;

    // used up by the activation
    let res = login_with_code(&email, &code_from_secret(&secret, step)).await?;
    expect_status!(res, 400);

    // a used code is no failed attempt, no matter how often it is sent
    for _ in 0..5 {
        let res = login_with_code(&email, &code_from_secret(&secret, step)).await?;
        expect_status!(res, 400);
    }

    let code = code_from_secret(&secret, step + 1);
    let res = login_with_code(&email, &code).await?;
    expect_status!(res, 202);
    let res = login_with_code(&email, &code).await?;
    expect_status!(res, 400);

    let res = login_with_code(&email, &code_from_secret(&secret, step + 2)).await?;
    expect_status!(res, 202);

    Ok(())
}

#[tokio::test]
async fn test_totp_limits_attempts() -> Result<(), Box<dyn Error>> {
    if !gated_suite_ready().await? {
        return Ok(());
    }
    let email = format!("totp-attempts-{}@localhost", *SUFFIX);
    let (_, secret, _) = user_with_totp(&email).await?;

    let mut ceremonies = Vec::with_capacity(8);
    for _ in 0..8 {
        let session = init_session().await?;
        let res = login(&email, PASSWORD_ONLY, &session).await;
        let [challenge] = expect_status_json!(res, 200, [OtpChallenge; 1]);
        let start_code = otp_start(&session, &challenge).await?;
        ceremonies.push((session, start_code));
    }
    let results = join_all(
        ceremonies
            .iter()
            .map(|(session, start_code)| otp_finish(session, start_code, "abcdef")),
    )
    .await;
    let mut rejected = 0;
    let mut limited = 0;
    for res in results {
        match res?.status().as_u16() {
            400 => rejected += 1,
            429 => limited += 1,
            s => panic!("unexpected status: {s}"),
        }
    }
    assert_eq!((rejected, limited), (5, 3));

    // even a valid code is rejected now
    let code = code_from_secret(&secret, current_step().await + 1);
    expect_status!(login_with_code(&email, &code).await?, 429);

    Ok(())
}
