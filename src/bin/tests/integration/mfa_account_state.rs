//! Regression tests for account state changes during an MFA login.

use crate::common::{delete_user, get_backend_url};
use crate::otp_email_secret::{
    OtpChallenge, PASSWORD_ONLY, SUFFIX, create_test_user, dev_otp_code, ensure_otp,
    fixture_headers, gated_suite_ready, init_session, login, otp_finish, otp_start,
};
use crate::{expect_status, expect_status_json};
use pretty_assertions::assert_eq;
use rauthy_api_types::users::UpdateUserRequest;
use rauthy_common::language::Language;
use reqwest::{Client, StatusCode};
use std::error::Error;

#[tokio::test]
async fn test_disabled_user_cannot_finish_otp_login() -> Result<(), Box<dyn Error>> {
    if !gated_suite_ready().await? {
        return Ok(());
    }

    let email = format!("mfa-disabled-{}@localhost", *SUFFIX);
    let user_id = create_test_user(&email).await?;
    ensure_otp(&user_id, &email).await?;

    let session = init_session().await?;
    let [challenge] = expect_status_json!(
        login(&email, PASSWORD_ONLY, &session).await,
        200,
        [OtpChallenge; 1]
    );
    let start_code = otp_start(&session, &challenge).await?;

    let admin = fixture_headers()?;
    let res = Client::new()
        .put(format!("{}/users/{user_id}", get_backend_url()))
        .headers(admin.clone())
        .json(&UpdateUserRequest {
            email: email.clone(),
            given_name: Some("OtpSecret".to_string()),
            family_name: None,
            language: Some(Language::En),
            password: None,
            roles: vec!["rauthy_user".to_string()],
            groups: None,
            enabled: false,
            email_verified: true,
            user_expires: None,
            user_values: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);

    let otp_code = dev_otp_code(&user_id).await?;
    let finish_status = otp_finish(&session, &start_code, &otp_code).await?.status();
    let session_status = Client::new()
        .get(format!("{}/oidc/sessioninfo", get_backend_url()))
        .headers(session)
        .send()
        .await?
        .status();

    delete_user(&admin, &email).await?;

    assert_eq!(
        finish_status,
        StatusCode::UNAUTHORIZED,
        "a disabled user must not finish an MFA login"
    );
    assert_eq!(
        session_status,
        StatusCode::UNAUTHORIZED,
        "the rejected ceremony must leave the session unauthenticated"
    );

    Ok(())
}
