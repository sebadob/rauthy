use crate::common::{TestUser, USER_PASSWORD, get_backend_url, session_headers_with};
use crate::expect_status;
use rauthy_api_types::users::{MfaPurpose, WebauthnAuthStartRequest};
use rauthy_data::acr::Acr;
use rauthy_data::entity::webauthn::auth_req::{WebauthnCode, WebauthnLoginReq, WebauthnServiceReq};
use rauthy_error::ErrorResponseType;
use reqwest::Client;
use std::error::Error;

#[test]
fn test_webauthn_request_type_enforcement() -> Result<(), Box<dyn Error>> {
    let login = WebauthnLoginReq {
        code: "login-code".to_string(),
        user_id: "user-1".to_string(),
        header_loc: "https://localhost/callback".to_string(),
        header_origin: None,
        tos_await_data: None,
        needs_user_update: false,
        session_id: "session-1".to_string(),
        pending_consent: None,
        required: Acr::One.into(),
    };
    let service = WebauthnServiceReq {
        code: "service-code".to_string(),
        user_id: "user-1".to_string(),
    };

    let login_bytes = bincode_next::serde::encode_to_vec(
        WebauthnCode::Login(login.clone()),
        bincode_next::config::legacy(),
    )?;
    let (login_code, _) = bincode_next::serde::decode_from_slice::<WebauthnCode, _>(
        &login_bytes,
        bincode_next::config::legacy(),
    )?;
    let err = WebauthnServiceReq::try_from(login_code.clone())
        .expect_err("login request accepted as a service request");
    pretty_assertions::assert_eq!(
        err.error,
        ErrorResponseType::NotFound,
        "cross-type lookup must return NotFound"
    );
    let login_roundtrip =
        WebauthnLoginReq::try_from(login_code).expect("valid login request must round-trip");
    pretty_assertions::assert_eq!(login_roundtrip, login, "login request round-trip");

    let service_bytes = bincode_next::serde::encode_to_vec(
        WebauthnCode::Service(service.clone()),
        bincode_next::config::legacy(),
    )?;
    let (service_code, _) = bincode_next::serde::decode_from_slice::<WebauthnCode, _>(
        &service_bytes,
        bincode_next::config::legacy(),
    )?;
    let err = WebauthnLoginReq::try_from(service_code.clone())
        .expect_err("service request accepted as a login request");
    pretty_assertions::assert_eq!(
        err.error,
        ErrorResponseType::NotFound,
        "cross-type lookup must return NotFound"
    );
    let service_roundtrip =
        WebauthnServiceReq::try_from(service_code).expect("valid service request must round-trip");
    pretty_assertions::assert_eq!(service_roundtrip, service, "service request round-trip");

    Ok(())
}

#[tokio::test]
async fn test_webauthn_service_start_uses_borrowed_save() -> Result<(), Box<dyn Error>> {
    let user = TestUser::new("Webauthn borrowed save", USER_PASSWORD).await?;
    let session = session_headers_with(&user.user.email, USER_PASSWORD).await;
    let res = Client::new()
        .post(format!(
            "{}/users/{}/webauthn/auth/start",
            get_backend_url(),
            user.user.id
        ))
        .headers(session)
        .json(&WebauthnAuthStartRequest {
            purpose: MfaPurpose::PasswordNew,
        })
        .send()
        .await?;
    expect_status!(res, 404);
    user.delete().await?;
    Ok(())
}
