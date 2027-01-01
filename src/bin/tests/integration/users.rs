use crate::common::{
    CLIENT_ID, CLIENT_SECRET, LoginTarget, PASSWORD, REFRESH_TOKEN_NOT_FOUND, STALE_HASH,
    TestClientSetup, TestUser, USER_PASSWORD, USERNAME, accept_all, assert_refresh_invalid_grant,
    authorization_response_params, code_state_from_headers, consent_required, consent_template,
    cookie_csrf_headers_from_res, create_client, create_test_client, decode_claims, delete_client,
    delete_test_client, get_auth_headers, get_backend_url, get_solved_pow, get_token_set,
    get_token_set_init_client, init_client_bcl_uri, login_session, login_session_init_client,
    password_grant, password_token_set, prepare_login, put_client, refresh, send_login,
    session_headers_with, session_status, update_request,
};
use crate::{expect_status, expect_status_json};
use futures::{StreamExt, stream};
use pretty_assertions::assert_eq;
use rauthy_api_types::api_keys::{AccessGroup, AccessRights, ApiKeyAccess, ApiKeyRequest};
use rauthy_api_types::clients::{NewClientRequest, UpdateClientRequest};
use rauthy_api_types::groups::GroupRequest;
use rauthy_api_types::oidc::{
    GrantType, JwkKeyPairAlg, LoginConsent, LoginRefreshRequest, LoginRequest, TokenRequest,
};
use rauthy_api_types::roles::RoleRequest;
use rauthy_api_types::users::{
    NewUserRequest, RequestResetRequest, UpdateUserRequest, UpdateUserSelfRequest,
    UserConsentDeleteResponse, UserConsentResponse, UserConsentsDeleteResponse, UserResponse,
    UserResponseSimple, Userinfo,
};
use rauthy_common::constants::RAUTHY_ADMIN_ROLE;
use rauthy_common::language::Language;
use rauthy_common::utils::new_store_id;
use rauthy_data::entity::consent_sources::{ConsentContent, ConsentSourceType};
use rauthy_data::entity::groups::Group;
use rauthy_data::entity::roles::Role;
use rauthy_service::oidc::bcl_logout_token::LogoutToken;
use rauthy_service::token_set::TokenSet;
use reqwest::header::{
    ACCEPT_LANGUAGE, AUTHORIZATION, COOKIE, HeaderMap, LOCATION, SET_COOKIE, USER_AGENT,
};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy;
use reqwest::{Body, Client, StatusCode};
use serde_json::{Value, json};
use std::error::Error;
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::{fs, time};

/// The picture the tests upload.
const LOGO: &str = "../../assets/logo/rauthy_dark_small.png";
/// A password that satisfies the policy and belongs to no test user.
const WRONG_PWD: &str = "Wrong-TEST.1234!#$";
const OPENID_GROUPS: &[&str] = &["openid", "groups"];
const LOGIN_USER_AGENT: &str = "consent-login-test";

#[tokio::test]
async fn test_users() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = reqwest::Client::new();
    let backend = get_backend_url();
    let url = format!("{backend}/users");

    // The search idx endpoints are only meaningful with names nobody else on this backend has.
    let suffix = new_store_id().to_lowercase();
    let given_name = format!("Alfred{suffix}");
    let family_name = format!("Batman{suffix}");
    let username = format!("alfredo{suffix}");

    // get all users and check the admin user
    let res = client.get(&url).headers(admin.clone()).send().await?;
    let res = expect_status!(res, 200);
    let users = res.json::<Vec<UserResponseSimple>>().await?;

    // post a new user
    let new_user = NewUserRequest {
        given_name: Some(given_name.clone()),
        family_name: Some(family_name.clone()),
        email: format!("alfred-{suffix}@batcave.io"),
        preferred_username: Some(username.clone()),
        language: Language::En,
        roles: vec![
            "admin".to_string(),
            "user".to_string(),
            // check roles sanitization
            "non_existent".to_string(),
        ],
        groups: Some(vec![
            "admin".to_string(),
            "user".to_string(),
            // check groups sanitization
            "non_existent".to_string(),
        ]),
        user_expires: None,
        tz: None,
    };
    // make sure this test's user does not exist
    assert!(!users.iter().any(|u| u.email == new_user.email));

    let res = client
        .post(&url)
        .headers(admin.clone())
        .json(&new_user)
        .send()
        .await?;
    let res = expect_status!(res, 200);

    let alfred = res.json::<UserResponse>().await?;
    assert_eq!(alfred.email, new_user.email);
    assert_eq!(alfred.given_name.as_deref(), Some(given_name.as_str()));
    assert_eq!(alfred.family_name.as_deref(), Some(family_name.as_str()));
    assert!(alfred.roles.iter().any(|i| i == "admin"));
    assert!(alfred.roles.iter().any(|i| i == "user"));
    assert!(
        !alfred.roles.iter().any(|i| i == "non_existent"),
        "roles sanitization"
    );
    assert!(alfred.groups.is_some());
    assert!(alfred.groups.as_ref().unwrap().iter().any(|i| i == "admin"));
    assert!(alfred.groups.as_ref().unwrap().iter().any(|i| i == "user"));
    assert!(
        !alfred
            .groups
            .as_ref()
            .unwrap()
            .iter()
            .any(|i| i == "non_existent"),
        "groups sanitization"
    );
    assert_eq!(alfred.enabled, true);
    assert_eq!(alfred.email_verified, false);

    // get the new user by id
    let url_id = format!("{backend}/users/{}", alfred.id);
    let res = client.get(&url_id).headers(admin.clone()).send().await?;
    let user_by_id = expect_status_json!(res, 200, UserResponse);
    assert_eq!(user_by_id.email, new_user.email);
    // the preferred_username given at creation must round-trip onto the created user
    assert_eq!(
        user_by_id.user_values.preferred_username.as_deref(),
        Some(username.as_str())
    );

    // get the new user by email
    let url_email = format!("{backend}/users/email/{}", alfred.email);
    let res = client.get(&url_email).headers(admin.clone()).send().await?;
    let user_by_email = expect_status_json!(res, 200, UserResponse);
    assert_eq!(user_by_email.id, alfred.id);

    // the `username` search idx lives in the `users_values` table
    let searched = search(
        &admin,
        &Search {
            idx: "username",
            q: &username,
        },
    )
    .await?;
    assert_eq!(searched.len(), 1, "search for '{username}'");
    assert_eq!(searched[0].id, alfred.id);

    // an unknown username matches nobody
    let searched = search(
        &admin,
        &Search {
            idx: "username",
            q: "nobody",
        },
    )
    .await?;
    assert!(searched.is_empty(), "search for 'nobody'");

    // the `name` search idx matches `given_name` / `family_name` and is case-insensitive on both
    // databases (`ILIKE` on Postgres)
    let searched = search(
        &admin,
        &Search {
            idx: "name",
            q: &family_name,
        },
    )
    .await?;
    assert_eq!(searched.len(), 1, "search for '{family_name}'");
    assert_eq!(searched[0].id, alfred.id);

    // the very same query in lower case
    let searched = search(
        &admin,
        &Search {
            idx: "name",
            q: &family_name.to_lowercase(),
        },
    )
    .await?;
    assert_eq!(
        searched.len(),
        1,
        "search for '{}'",
        family_name.to_lowercase()
    );

    // `given_name` is matched as well
    let searched = search(
        &admin,
        &Search {
            idx: "name",
            q: &given_name,
        },
    )
    .await?;
    assert_eq!(searched.len(), 1, "search for '{given_name}'");
    assert_eq!(searched[0].email, new_user.email);

    // a name nobody has matches nobody
    let searched = search(
        &admin,
        &Search {
            idx: "name",
            q: "nobody",
        },
    )
    .await?;
    assert!(searched.is_empty(), "search for name 'nobody'");

    // a user with non-ASCII names and a `+` in the email for the searches below
    let umlaut_name = format!("Gödel{suffix}");
    let new_umlaut_user = NewUserRequest {
        given_name: Some(format!("André{suffix}")),
        family_name: Some(umlaut_name.clone()),
        email: format!("andre+tag{suffix}@batcave.io"),
        preferred_username: None,
        language: Language::En,
        roles: vec!["user".to_string()],
        groups: None,
        user_expires: None,
        tz: None,
    };
    let res = client
        .post(&url)
        .headers(admin.clone())
        .json(&new_umlaut_user)
        .send()
        .await?;
    let umlaut_user = expect_status_json!(res, 200, UserResponse);

    // non-ASCII queries survive the `q` validation and the query string round-trip
    let searched = search(
        &admin,
        &Search {
            idx: "name",
            q: &umlaut_name,
        },
    )
    .await?;
    assert_eq!(searched.len(), 1, "search for '{umlaut_name}'");
    assert_eq!(searched[0].id, umlaut_user.id);

    // `%2B` has to arrive as a `+` - a raw `+` in a query string would decode as a space
    let searched = search(
        &admin,
        &Search {
            idx: "email",
            q: &format!("%2Btag{suffix}"),
        },
    )
    .await?;
    assert_eq!(searched.len(), 1, "search for '+tag{suffix}'");
    assert_eq!(searched[0].email, new_umlaut_user.email);

    // an idx that only exists on sessions is a BadRequest for users
    let res = client
        .get(format!("{backend}/search?ty=user&idx=ip&q=127"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 400);

    // an admin may clear a required value (`given_name` by default) to make the user set it again
    let res = client
        .patch(&url_id)
        .headers(admin.clone())
        .json(&json!({ "put": [], "del": ["given_name"] }))
        .send()
        .await?;
    assert_eq!(res.status(), StatusCode::OK);
    let patched = res.json::<UserResponse>().await?;
    assert_eq!(patched.given_name, None);

    // delete the user again
    let res = client.delete(&url_id).headers(admin.clone()).send().await?;
    expect_status!(res, 204);

    // get all users again and check that we are back to only 1
    let res = client.get(&url).headers(admin.clone()).send().await?;
    let res = expect_status!(res, 200);

    let users = res.json::<Vec<UserResponseSimple>>().await?;
    assert!(!users.iter().any(|u| u.id == alfred.id));

    // the second user of this test goes the same way
    let res = client
        .delete(format!("{backend}/users/{}", umlaut_user.id))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 204);

    Ok(())
}

#[tokio::test]
async fn test_password_reset_always_ok() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = reqwest::Client::new();
    let user = TestUser::new("Reset always ok", USER_PASSWORD).await?;

    // get password reset for an existing user
    let mut payload = RequestResetRequest {
        email: user.user.email.clone(),
        redirect_uri: None,
        pow: get_solved_pow().await,
        pow_solve_dur_ms: None,
    };
    let url = format!("{}/users/request_reset", get_backend_url());
    let res = client
        .post(&url)
        .headers(admin.clone())
        .json(&payload)
        .send()
        .await?;
    expect_status!(res, 200);

    // we should always get back an HTTP 200 for username enumeration prevention
    payload.email = "idonotexist@iamaghost.io".to_string();
    payload.pow = get_solved_pow().await;
    let res = client
        .post(&url)
        .headers(admin.clone())
        .json(&payload)
        .send()
        .await?;
    expect_status!(res, 200);

    user.delete().await
}

#[tokio::test]
async fn test_userinfo() -> Result<(), Box<dyn Error>> {
    let url = format!("{}/oidc/userinfo", get_backend_url());
    let client = reqwest::Client::new();

    // Unauthorized without a Bearer
    let res = client.get(&url).send().await?;
    expect_status!(res, 401);

    // This should be good
    let ts = get_token_set().await;
    let res = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    let info = expect_status_json!(res, 200, Userinfo);
    assert_eq!(info.sub, "m4PJ3TnyP32LA8hzY23deme3");
    assert_eq!(info.name, "Admin Init");
    assert!(info.roles.iter().any(|i| i == RAUTHY_ADMIN_ROLE));

    // `init_client` has the `profile` scope, the admin has no `preferred_username`
    // -> `email_fallback` (default: true) must apply, like in the ID token
    let ts = get_token_set_init_client().await;
    let res = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    let info = expect_status_json!(res, 200, Userinfo);
    assert!(info.email.is_some());
    assert_eq!(info.preferred_username, info.email);

    Ok(())
}

#[tokio::test]
async fn test_user_picture() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = reqwest::Client::new();
    let backend = get_backend_url();

    // the user whose picture is read, and a second one it must never be able to read
    let user = TestUser::new("Picture", USER_PASSWORD).await?;
    let other = TestUser::new("Picture other", USER_PASSWORD).await?;
    let url_user = format!("{backend}/users/{}", user.user.id);
    let url_other = format!("{backend}/users/{}", other.user.id);

    // upload a picture
    let url_picture = format!("{url_user}/picture");
    let picture_id = upload_picture(&client, &url_user, &admin).await?;
    assert!(!picture_id.is_empty());

    let url = format!("{url_picture}/{picture_id}");

    // make sure we get 401 without authn
    let res = client.get(&url).send().await?;
    expect_status!(res, 401);

    // success with valid session
    let res = client.get(&url).headers(admin.clone()).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(
        res.headers().get("content-type").unwrap().to_str().unwrap(),
        "image/webp"
    );
    let body = res.bytes().await?;
    assert!(!body.is_empty());

    // success with proper API key
    let key = ApiKeyRequest {
        name: new_store_id(),
        exp: None,
        access: vec![ApiKeyAccess {
            group: AccessGroup::Users,
            access_rights: vec![AccessRights::Read],
        }],
    };
    let key_header = create_api_key(&client, &admin, &key).await?;
    let res = client
        .get(&url)
        .header(AUTHORIZATION, key_header)
        .send()
        .await?;
    expect_status!(res, 200);

    // not allowed with token - `rauthy` client does not have the `profile` scope
    let ts = get_token_set().await;
    let res = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    expect_status!(res, 401);

    // success with access token - `profile` is in default scopes for `init_client`
    let ts = password_token_set(&client, &user.user.email, USER_PASSWORD).await;
    let res = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    expect_status!(res, 200);

    // success with id token
    let res = client
        .get(&url)
        .header(
            AUTHORIZATION,
            format!("Bearer {}", ts.id_token.clone().unwrap()),
        )
        .send()
        .await?;
    expect_status!(res, 200);

    // make sure access with token for another user fails
    let other_picture = upload_picture(&client, &url_other, &admin).await?;
    assert!(!other_picture.is_empty());

    let url_admin = format!("{url_other}/picture/{other_picture}");
    let res = client
        .get(&url_admin)
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .send()
        .await?;
    expect_status!(res, 401);
    let res = client
        .get(&url_admin)
        .header(AUTHORIZATION, format!("Bearer {}", ts.id_token.unwrap()))
        .send()
        .await?;
    expect_status!(res, 401);

    for user in [&user, &other] {
        user.delete().await?;
    }

    Ok(())
}

#[tokio::test]
async fn test_api_key_passkey_delete_authorization() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = reqwest::Client::new();
    let backend = get_backend_url();
    let user = TestUser::new("Pk delete", USER_PASSWORD).await?;

    let key = ApiKeyRequest {
        name: new_store_id(),
        exp: None,
        access: vec![ApiKeyAccess {
            group: AccessGroup::Users,
            access_rights: vec![AccessRights::Read],
        }],
    };
    let key_header = create_api_key(&client, &admin, &key).await?;

    let delete_url = format!("{}/users/{}/webauthn/delete/missing", backend, user.user.id);
    let res = client
        .delete(&delete_url)
        .header(AUTHORIZATION, &key_header)
        .json(&json!({}))
        .send()
        .await?;
    expect_status!(res, 401);

    let key = ApiKeyRequest {
        access: vec![ApiKeyAccess {
            group: AccessGroup::Users,
            access_rights: vec![AccessRights::Delete],
        }],
        ..key
    };
    let res = client
        .put(format!("{backend}/api_keys/{}", key.name))
        .headers(admin.clone())
        .json(&key)
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .delete(&delete_url)
        .header(AUTHORIZATION, &key_header)
        .json(&json!({}))
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .delete(format!("{backend}/api_keys/{}", key.name))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    user.delete().await
}

/// In three rounds, starts concurrent logins of `user` through `start_logins` and, while they wait
/// for their password hash, changes the user's name and roles as an admin. Asserts after each
/// round that the admin change survived the logins, which save only their login state.
async fn assert_admin_update_survives_logins(
    client: &reqwest::Client,
    admin: &HeaderMap,
    user: &UserResponse,
    start_logins: impl AsyncFn() -> Vec<JoinHandle<()>>,
) -> Result<(), Box<dyn Error>> {
    let url_user = format!("{}/users/{}", get_backend_url(), user.id);

    for round in 0..3 {
        let given_name = format!("Admin round {round}");
        let roles = if round % 2 == 0 {
            vec!["admin".to_string(), "user".to_string()]
        } else {
            vec!["user".to_string()]
        };

        let logins = start_logins().await;
        // update while the logins wait for their password hash, one at a time
        time::sleep(Duration::from_millis(20)).await;
        let res = client
            .put(&url_user)
            .headers(admin.clone())
            .json(
                &UserUpdate::new(user)
                    .given_name(given_name.clone())
                    .roles(roles.clone())
                    .build(),
            )
            .send()
            .await?;
        expect_status!(res, 200);
        for login in logins {
            login.await?;
        }

        let res = client.get(&url_user).headers(admin.clone()).send().await?;
        let found = expect_status_json!(res, 200, UserResponse);
        assert_eq!(
            found.given_name.as_deref(),
            Some(given_name.as_str()),
            "round {round}"
        );
        let mut found_roles = found.roles.clone();
        found_roles.sort();
        assert_eq!(found_roles, roles, "round {round}");
        assert!(found.last_login.is_some());
        assert_eq!(found.failed_login_attempts, None);
    }

    Ok(())
}

/// An admin update of a user made while `/oidc/authorize` logins of that user wait for their hash
/// survives the logins.
#[tokio::test]
async fn test_admin_update_survives_concurrent_logins() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = Client::new();
    let user = TestUser::new("Login", USER_PASSWORD).await?;
    let email = user.user.email.clone();

    assert_admin_update_survives_logins(&client, &admin, &user.user, async || {
        let mut prepared = Vec::new();
        for _ in 0..6 {
            prepared.push(prepare_login(&email, USER_PASSWORD).await);
        }
        prepared
            .into_iter()
            .map(|login| {
                tokio::spawn(async move {
                    login.send().await;
                })
            })
            .collect()
    })
    .await?;

    user.delete().await
}

/// An admin update of a user made while password grant logins of that user wait for their hash
/// survives the logins.
#[tokio::test]
async fn test_admin_update_survives_concurrent_password_grants() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = Client::new();
    let user = TestUser::new("Login", USER_PASSWORD).await?;
    let email = user.user.email.clone();

    assert_admin_update_survives_logins(&client, &admin, &user.user, async || {
        (0..6)
            .map(|_| {
                let email = email.clone();
                tokio::spawn(async move {
                    password_token_set(&Client::new(), &email, USER_PASSWORD).await;
                })
            })
            .collect()
    })
    .await?;

    user.delete().await
}

/// An admin update of a user made while PAM password logins of that user wait for their hash
/// survives the logins: a PAM login saves only its login state, not the copy of the user it read
/// before.
#[tokio::test]
async fn test_admin_update_survives_concurrent_pam_logins() -> Result<(), Box<dyn Error>> {
    let pam_username = format!("pamlogins{}", new_store_id().to_lowercase());
    let hostname = format!("pam-logins-{}", new_store_id().to_lowercase());

    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Pam", USER_PASSWORD).await?;
    let url_user = format!("{backend}/users/{}", user.user.id);

    let res = client
        .post(format!("{backend}/pam/users"))
        .headers(admin.clone())
        .json(&json!({ "username": pam_username, "email": user.user.email }))
        .send()
        .await?;
    let pam_user = expect_status_json!(res, 200, Value);

    let res = client
        .post(format!("{backend}/pam/hosts"))
        .headers(admin.clone())
        .json(&json!({
            "hostname": hostname,
            "gid": pam_user["gid"],
            "force_mfa": false,
            "local_password_only": true,
        }))
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let host_id = res.json::<Value>().await?["id"]
        .as_str()
        .unwrap()
        .to_string();
    let res = client
        .post(format!("{backend}/pam/hosts/{host_id}/secret"))
        .headers(admin.clone())
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let host_secret = res.json::<Value>().await?["secret"]
        .as_str()
        .unwrap()
        .to_string();

    // A failed PAM login is counted, and a successful one resets the count. The reset is checked
    // on its own, before the race below: an admin save there writes back the count of the copy
    // it read, so a seeded count read before a login reset it could come back.
    let pam = PamLogin {
        client: client.clone(),
        backend: backend.clone(),
        host_id: host_id.clone(),
        host_secret: host_secret.clone(),
        username: pam_username.clone(),
    };
    assert_eq!(pam.login(WRONG_PWD).await, 401);
    assert_eq!(failed_logins(&client, &admin, &url_user).await, Some(1));
    assert_eq!(pam.login(USER_PASSWORD).await, 200);
    assert_eq!(failed_logins(&client, &admin, &url_user).await, None);

    assert_admin_update_survives_logins(&client, &admin, &user.user, async || {
        (0..6)
            .map(|_| {
                let pam = pam.clone();
                tokio::spawn(async move {
                    expect_status!(pam.send_login(USER_PASSWORD).await, 200);
                })
            })
            .collect()
    })
    .await?;

    let res = client
        .delete(format!("{backend}/pam/hosts/{host_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    user.delete().await
}

/// A picture uploaded while password logins of the same user wait for their hash survives the
/// logins: a login saves only its login state, not the copy of the user it read before.
#[tokio::test]
async fn test_user_picture_survives_concurrent_logins() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Login", USER_PASSWORD).await?;
    let email = user.user.email.clone();

    let url_user = format!("{backend}/users/{}", user.user.id);
    for round in 0..3 {
        let mut prepared = Vec::new();
        for _ in 0..6 {
            prepared.push(prepare_login(&email, USER_PASSWORD).await);
        }
        let logins = prepared
            .into_iter()
            .map(|login| tokio::spawn(login.send()))
            .collect::<Vec<_>>();
        // upload while the logins wait for their password hash, one at a time
        time::sleep(Duration::from_millis(20)).await;
        let picture_id = upload_picture(&client, &url_user, &admin).await?;
        for login in logins {
            login.await?;
        }

        let res = client.get(&url_user).headers(admin.clone()).send().await?;
        let found = expect_status_json!(res, 200, UserResponse);
        assert_eq!(
            found.picture_id.as_deref(),
            Some(picture_id.as_str()),
            "round {round}"
        );
        assert!(found.last_login.is_some());
        let res = client
            .get(format!("{url_user}/picture/{picture_id}"))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 200, "round {round}");
    }

    user.delete().await
}

/// A picture uploaded while wrong password logins of the same user, through `/oidc/authorize` or
/// the password grant, wait for their hash survives the logins, and every failure is counted.
#[tokio::test]
async fn test_user_picture_survives_concurrent_failed_logins() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Login", USER_PASSWORD).await?;
    let email = user.user.email.clone();
    let url_user = format!("{backend}/users/{}", user.user.id);

    for (round, authorize) in [true, true, false, false].into_iter().enumerate() {
        // two failures only: from the third one of this IP or user on, each is delayed by seconds
        let logins = if authorize {
            let mut prepared = Vec::new();
            for _ in 0..2 {
                prepared.push(prepare_login(&email, WRONG_PWD).await);
            }
            prepared
                .into_iter()
                .map(|login| tokio::spawn(async move { login.response().await.status() }))
                .collect::<Vec<_>>()
        } else {
            (0..2)
                .map(|_| {
                    let email = email.clone();
                    tokio::spawn(async move {
                        password_grant(&Client::new(), &email, WRONG_PWD)
                            .await
                            .status()
                    })
                })
                .collect()
        };
        // upload while the logins wait for their password hash, one at a time
        time::sleep(Duration::from_millis(20)).await;
        let picture_id = upload_picture(&client, &url_user, &admin).await?;
        let expected = if authorize {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::UNAUTHORIZED
        };
        for login in logins {
            assert_eq!(login.await?, expected, "round {round}");
        }

        let res = client.get(&url_user).headers(admin.clone()).send().await?;
        let found = expect_status_json!(res, 200, UserResponse);
        assert_eq!(
            found.picture_id.as_deref(),
            Some(picture_id.as_str()),
            "round {round}"
        );
        assert_eq!(found.failed_login_attempts, Some(2), "round {round}");
        assert!(found.last_failed_login.is_some());

        // a successful login resets the failed logins of the user and of this IP
        password_token_set(&client, &email, USER_PASSWORD).await;
    }

    user.delete().await
}

/// An admin save of a user keeps its sessions and refresh tokens while the user stays enabled,
/// and drops them once the save disables the user: they stay invalid after it is enabled again.
/// Those of another user are kept.
#[tokio::test]
async fn test_save_disabled_user_drops_sessions_and_refresh_tokens() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Disable", USER_PASSWORD).await?;
    let other = TestUser::new("Disable other", USER_PASSWORD).await?;
    let url_user = format!("{backend}/users/{}", user.user.id);
    let url_session = format!("{backend}/oidc/sessioninfo");

    let ts = password_token_set(&client, &user.user.email, USER_PASSWORD).await;
    let session = session_headers_with(&user.user.email, USER_PASSWORD).await;
    let other_ts = password_token_set(&client, &other.user.email, USER_PASSWORD).await;
    let other_session = session_headers_with(&other.user.email, USER_PASSWORD).await;

    let save = |enabled: bool| save_user(&client, &admin, &url_user, &user.user, enabled);

    // a save of the enabled user keeps both
    save(true).await;
    let res = client
        .get(&url_session)
        .headers(session.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    let res = refresh(&client, ts.refresh_token.clone().unwrap()).await;
    let ts = expect_status_json!(res, 200, TokenSet);

    // a save that disables the user drops both, for good
    save(false).await;
    save(true).await;
    let res = client.get(&url_session).headers(session).send().await?;
    expect_status!(res, 401);
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;

    // the other user keeps both
    let res = client
        .get(&url_session)
        .headers(other_session)
        .send()
        .await?;
    expect_status!(res, 200);
    let res = refresh(&client, other_ts.refresh_token.unwrap()).await;
    expect_status!(res, 200);

    for user in [&user, &other] {
        user.delete().await?;
    }

    Ok(())
}

async fn wait_for_session_status(headers: &HeaderMap, expected: StatusCode) -> StatusCode {
    for _ in 0..100 {
        let status = session_status(headers).await;
        if status == expected {
            return status;
        }
        time::sleep(Duration::from_millis(100)).await;
    }
    session_status(headers).await
}

#[tokio::test]
async fn test_admin_role_removal_deletes_sessions() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();

    let full = TestUser::new("Full admin revoke", USER_PASSWORD).await?;
    let full_url = format!("{backend}/users/{}", full.user.id);
    let res = client
        .put(&full_url)
        .headers(admin.clone())
        .json(
            &UserUpdate::new(&full.user)
                .roles(vec![RAUTHY_ADMIN_ROLE.to_string(), "user".to_string()])
                .build(),
        )
        .send()
        .await?;
    expect_status!(res, 200);

    let full_session = session_headers_with(&full.user.email, USER_PASSWORD).await;
    let full_refresh = password_token_set(&client, &full.user.email, USER_PASSWORD)
        .await
        .refresh_token
        .unwrap();
    let res = client
        .get(format!("{backend}/auth_check_admin"))
        .headers(full_session.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .put(&full_url)
        .headers(admin.clone())
        .json(
            &UserUpdate::new(&full.user)
                .roles(vec!["user".to_string()])
                .build(),
        )
        .send()
        .await?;
    expect_status!(res, 200);
    assert_eq!(
        wait_for_session_status(&full_session, StatusCode::UNAUTHORIZED).await,
        StatusCode::UNAUTHORIZED,
        "removing the full admin role must delete the session",
    );
    assert_refresh_invalid_grant(
        refresh(&client, full_refresh).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    full.delete().await?;

    let suffix = new_store_id().to_lowercase();
    let group_name = format!("revoke{suffix}");
    let role_name = format!("rauthy_admin:{group_name}");
    let res = client
        .post(format!("{backend}/groups"))
        .headers(admin.clone())
        .json(&GroupRequest {
            group: group_name.clone(),
            meta: None,
        })
        .send()
        .await?;
    let group = expect_status_json!(res, 200, Group);
    let res = client
        .post(format!("{backend}/roles"))
        .headers(admin.clone())
        .json(&RoleRequest {
            role: role_name.clone(),
            meta: None,
        })
        .send()
        .await?;
    let role = expect_status_json!(res, 200, Role);

    let delegated = TestUser::new("Group admin revoke", USER_PASSWORD).await?;
    let delegated_url = format!("{backend}/users/{}", delegated.user.id);
    let mut grant = UserUpdate::new(&delegated.user)
        .roles(vec![role_name.clone(), "user".to_string()])
        .build();
    grant.groups = Some(vec![group_name.clone()]);
    let res = client
        .put(&delegated_url)
        .headers(admin.clone())
        .json(&grant)
        .send()
        .await?;
    let current = expect_status_json!(res, 200, UserResponse);

    let delegated_session = session_headers_with(&delegated.user.email, USER_PASSWORD).await;
    let delegated_refresh = password_token_set(&client, &delegated.user.email, USER_PASSWORD)
        .await
        .refresh_token
        .unwrap();
    let res = client
        .get(format!("{backend}/users"))
        .headers(delegated_session.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .put(&delegated_url)
        .headers(admin.clone())
        .json(
            &UserUpdate::new(&current)
                .roles(vec!["user".to_string()])
                .build(),
        )
        .send()
        .await?;
    let current = expect_status_json!(res, 200, UserResponse);
    assert_eq!(
        wait_for_session_status(&delegated_session, StatusCode::UNAUTHORIZED).await,
        StatusCode::UNAUTHORIZED,
        "removing a group admin role must delete the session",
    );
    assert_refresh_invalid_grant(
        refresh(&client, delegated_refresh).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;

    let res = client
        .put(&delegated_url)
        .headers(admin.clone())
        .json(
            &UserUpdate::new(&current)
                .roles(vec![role_name, "user".to_string()])
                .build(),
        )
        .send()
        .await?;
    expect_status!(res, 200);
    let renamed_session = session_headers_with(&delegated.user.email, USER_PASSWORD).await;
    let renamed_refresh = password_token_set(&client, &delegated.user.email, USER_PASSWORD)
        .await
        .refresh_token
        .unwrap();
    assert_eq!(
        session_status(&renamed_session).await,
        StatusCode::OK,
        "the delegated admin session must be valid before renaming its role",
    );

    let res = client
        .put(format!("{backend}/roles/{}", role.id))
        .headers(admin.clone())
        .json(&RoleRequest {
            role: format!("rauthy_admin:{group_name}*"),
            meta: None,
        })
        .send()
        .await?;
    let renamed_role = expect_status_json!(res, 200, Role);
    assert_eq!(
        wait_for_session_status(&renamed_session, StatusCode::UNAUTHORIZED).await,
        StatusCode::UNAUTHORIZED,
        "renaming a group admin role must delete the session",
    );
    assert_refresh_invalid_grant(
        refresh(&client, renamed_refresh).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;

    let deleted_session = session_headers_with(&delegated.user.email, USER_PASSWORD).await;
    let deleted_refresh = password_token_set(&client, &delegated.user.email, USER_PASSWORD)
        .await
        .refresh_token
        .unwrap();
    assert_eq!(
        session_status(&deleted_session).await,
        StatusCode::OK,
        "the delegated admin session must be valid before deleting its role",
    );
    let res = client
        .delete(format!("{backend}/roles/{}", renamed_role.id))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    assert_eq!(
        wait_for_session_status(&deleted_session, StatusCode::UNAUTHORIZED).await,
        StatusCode::UNAUTHORIZED,
        "deleting a group admin role must delete the session",
    );
    assert_refresh_invalid_grant(
        refresh(&client, deleted_refresh).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;

    delegated.delete().await?;
    let res = client
        .delete(format!("{backend}/groups/{}", group.id))
        .headers(admin)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

/// An admin update that sets a password, and so reads the user long before it saves it, keeps a
/// picture removed or uploaded meanwhile: a full-row save does not write `picture_id`.
#[tokio::test]
async fn test_admin_update_keeps_concurrent_picture_change() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let client = Client::new();
    let user = TestUser::new("Picture", USER_PASSWORD).await?;
    let email = user.user.email.clone();
    let url_user = format!("{}/users/{}", get_backend_url(), user.user.id);
    let uploaded = upload_picture(&client, &url_user, &admin).await?;

    // round 0 removes the picture, round 1 uploads a new one
    for round in 0_usize..2 {
        // the password the update of the previous round left behind: the logins go ahead of the
        // update in the hashing queue, so they authenticate against it
        let login_pwd = if round == 0 {
            USER_PASSWORD.to_string()
        } else {
            format!("{USER_PASSWORD}{}", round - 1)
        };
        let logins = (0..3)
            .map(|_| {
                let email = email.clone();
                let login_pwd = login_pwd.clone();
                tokio::spawn(async move {
                    password_token_set(&Client::new(), &email, &login_pwd).await;
                })
            })
            .collect::<Vec<_>>();
        let update = tokio::spawn(
            client
                .put(&url_user)
                .headers(admin.clone())
                .json(
                    &UserUpdate::new(&user.user)
                        .password(format!("{USER_PASSWORD}{round}"))
                        .build(),
                )
                .send(),
        );
        time::sleep(Duration::from_millis(20)).await;
        let picture_id = if round == 0 {
            let res = client
                .delete(format!("{url_user}/picture/{uploaded}"))
                .headers(admin.clone())
                .send()
                .await?;
            expect_status!(res, 200);
            None
        } else {
            Some(upload_picture(&client, &url_user, &admin).await?)
        };
        assert!(
            !update.is_finished(),
            "round {round}: the picture change must land while the update waits for its hash"
        );
        expect_status!(update.await??, 200, "round {round}");
        for login in logins {
            login.await?;
        }

        let res = client.get(&url_user).headers(admin.clone()).send().await?;
        let found = expect_status_json!(res, 200, UserResponse);
        assert_eq!(found.picture_id, picture_id, "round {round}");
    }

    user.delete().await
}

/// A self-service password update of a user made while an admin replaces its roles or disables
/// it keeps the admin change: the self save only writes the columns a user may set without an
/// admin, never the stale copy of the columns it read before the password hash.
#[tokio::test]
async fn test_self_update_keeps_concurrent_admin_change() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("SelfRace", USER_PASSWORD).await?;
    let url_user = format!("{}/users/{}", backend, user.user.id);
    let session = session_headers_with(&user.user.email, USER_PASSWORD).await;

    // round 0 replaces the roles, round 1 disables the user
    for round in 0_usize..2 {
        let new_pwd = format!("{USER_PASSWORD}{round}");
        let current_pwd = if round == 0 {
            USER_PASSWORD.to_string()
        } else {
            format!("{USER_PASSWORD}{}", round - 1)
        };
        let update = tokio::spawn(
            client
                .put(format!("{}/users/{}/self", backend, user.user.id))
                .headers(session.clone())
                .json(&UpdateUserSelfRequest {
                    email: None,
                    // the user-values config requires the stored fields to stay present
                    given_name: user.user.given_name.clone(),
                    family_name: user.user.family_name.clone(),
                    language: None,
                    password_current: Some(current_pwd),
                    mfa_code: None,
                    password_new: Some(new_pwd.clone()),
                    user_values: None,
                })
                .send(),
        );
        time::sleep(Duration::from_millis(20)).await;
        let roles = vec!["admin".to_string(), "user".to_string()];
        let res = client
            .put(&url_user)
            .headers(admin.clone())
            .json(
                &UserUpdate::new(&user.user)
                    .roles(roles.clone())
                    .enabled(round != 1)
                    .build(),
            )
            .send()
            .await?;
        expect_status!(res, 200, "round {round}");
        assert!(
            !update.is_finished(),
            "round {round}: the admin change must land while the self update waits for its hash"
        );
        expect_status!(update.await??, 200, "round {round}");

        let res = client.get(&url_user).headers(admin.clone()).send().await?;
        let found = expect_status_json!(res, 200, UserResponse);
        let mut found_roles = found.roles.clone();
        found_roles.sort();
        assert_eq!(found_roles, roles, "round {round}");
        assert_eq!(found.enabled, round != 1, "round {round}");
        if round == 0 {
            // the self save writes its new password together with the columns it owns
            password_token_set(&Client::new(), &user.user.email, &new_pwd).await;
        }
    }

    user.delete().await
}

/// An admin update that changes the email of a user drops the user cached under the old email.
#[tokio::test]
async fn test_admin_email_change_drops_cached_old_email() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Email", USER_PASSWORD).await?;
    let new_email = format!("email-changed-{}@localhost", new_store_id().to_lowercase());
    let url_user = format!("{backend}/users/{}", user.user.id);
    let url_by_email = |email: &str| format!("{backend}/users/email/{email}");

    // the lookup by email caches the user under it
    let res = client
        .get(url_by_email(&user.user.email))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .put(&url_user)
        .headers(admin.clone())
        .json(&UserUpdate::new(&user.user).email(new_email.clone()).build())
        .send()
        .await?;
    expect_status!(res, 200);

    let res = client
        .get(url_by_email(&user.user.email))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 404);
    let res = client
        .get(url_by_email(&new_email))
        .headers(admin.clone())
        .send()
        .await?;
    let res = expect_status!(res, 200);
    assert_eq!(res.json::<UserResponse>().await?.id, user.user.id);

    let res = client
        .delete(&url_user)
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 204);

    Ok(())
}

/// A picture upload, which reads the user before it receives the picture, keeps an admin update
/// made while it waits for the rest of its body, and so does a later picture removal: both write
/// only the `picture_id` of their user, and leave another user alone.
#[tokio::test]
async fn test_picture_change_keeps_concurrent_admin_update() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Picture", USER_PASSWORD).await?;
    let other = TestUser::new("Picture other", USER_PASSWORD).await?;
    let url_user = format!("{backend}/users/{}", user.user.id);
    let url_other = format!("{backend}/users/{}", other.user.id);
    let other_picture = upload_picture(&client, &url_other, &admin).await?;

    // the upload sends the second half of its picture only once the admin update is done
    let png = tokio::fs::read(LOGO).await?;
    let (head, tail) = png.split_at(png.len() / 2);
    let (head, tail) = (head.to_vec(), tail.to_vec());
    let (send_tail, tail_sent) = oneshot::channel::<()>();
    let body =
        stream::once(async move { Ok::<_, io::Error>(head) }).chain(stream::once(async move {
            tail_sent.await.ok();
            Ok(tail)
        }));
    let part = Part::stream_with_length(Body::wrap_stream(body), png.len() as u64)
        .file_name("image.png")
        .mime_str("image/png")?;
    let upload = tokio::spawn(
        client
            .put(format!("{url_user}/picture"))
            .headers(admin.clone())
            .multipart(Form::new().part("image.png", part))
            .send(),
    );
    time::sleep(Duration::from_millis(200)).await;

    let roles = vec!["admin".to_string(), "user".to_string()];
    let res = client
        .put(&url_user)
        .headers(admin.clone())
        .json(
            &UserUpdate::new(&user.user)
                .roles(roles.clone())
                .enabled(false)
                .build(),
        )
        .send()
        .await?;
    expect_status!(res, 200);
    assert!(
        !upload.is_finished(),
        "the admin update must land while the upload waits for its body"
    );
    send_tail.send(()).unwrap();
    let res = upload.await??;
    let picture_id = expect_status!(res, 200).text().await?;

    let check = CheckUsers {
        client: &client,
        admin: &admin,
        backend: &backend,
        url_user: &url_user,
        other_id: &other.user.id,
        other_picture: &other_picture,
        roles: &roles,
    };
    check.picture(Some(&picture_id)).await?;

    let res = client
        .delete(format!("{url_user}/picture/{picture_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    check.picture(None).await?;

    for user in [&user, &other] {
        user.delete().await?;
    }

    Ok(())
}

/// One of the user search idx endpoints.
struct Search<'a> {
    idx: &'a str,
    q: &'a str,
}

/// A search for users on a single idx.
async fn search(
    admin: &HeaderMap,
    req: &Search<'_>,
) -> Result<Vec<UserResponseSimple>, Box<dyn Error>> {
    let res = reqwest::Client::new()
        .get(format!(
            "{}/search?ty=user&idx={}&q={}",
            get_backend_url(),
            req.idx,
            req.q
        ))
        .headers(admin.clone())
        .send()
        .await?;
    Ok(expect_status_json!(res, 200, Vec<UserResponseSimple>))
}

/// The consents handler: authorization, listing, validation, and that a revocation drops the
/// refresh tokens of the user for that client, for the user itself and for an admin.
#[tokio::test]
async fn test_user_consents() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();

    let res = client
        .get(format!("{backend}/users"))
        .headers(admin.clone())
        .send()
        .await?;
    let users = res.json::<Vec<UserResponseSimple>>().await?;
    let admin_id = users
        .iter()
        .find(|u| u.email == USERNAME)
        .unwrap()
        .id
        .clone();

    let user = TestUser::new("Consent", USER_PASSWORD).await?;
    let email = user.user.email.clone();

    let url = format!("{backend}/users/{}/consents", user.user.id);
    // without `resource` for a consent without one
    let url_delete = format!("{url}?client_id={CLIENT_ID}");

    // --- authorization
    let res = client.get(&url).send().await?;
    expect_status!(res, 401);
    let res = client.delete(&url_delete).send().await?;
    expect_status!(res, 401);

    let user_headers = session_headers_with(&email, USER_PASSWORD).await;
    let res = client
        .get(format!("{backend}/users/{admin_id}/consents"))
        .headers(user_headers.clone())
        .send()
        .await?;
    expect_status!(res, 403);
    let res = client
        .delete(format!(
            "{backend}/users/{admin_id}/consents?client_id={CLIENT_ID}"
        ))
        .headers(user_headers.clone())
        .send()
        .await?;
    expect_status!(res, 403);

    // --- list, the user itself and an admin: only the consent of the session login above
    for headers in [&user_headers, &admin] {
        let res = client.get(&url).headers(headers.clone()).send().await?;
        let res = expect_status!(res, 200);
        let consents = res.json::<Vec<UserConsentResponse>>().await?;
        assert_eq!(consents.len(), 1);
        assert_eq!(consents[0].client_id, "rauthy");
    }
    let res = client
        .get(format!("{url}?resource=https%3A%2F%2Fapi.example.com"))
        .headers(user_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    // an empty filter selects the consents without a resource
    let res = client
        .get(format!("{url}?resource="))
        .headers(user_headers.clone())
        .send()
        .await?;
    let res = expect_status!(res, 200);
    assert!(
        res.json::<Vec<UserConsentResponse>>()
            .await?
            .iter()
            .all(|c| c.resource.is_none())
    );
    let res = client
        .get(format!(
            "{url}?resource=https%3A%2F%2Fapi.example.com%23frag"
        ))
        .headers(user_headers.clone())
        .send()
        .await?;
    expect_status!(res, 400);

    // --- validation: `client_id` is required, `resource` is not empty and has no fragment
    for query in [
        format!("client_id={CLIENT_ID}&resource="),
        "resource=https%3A%2F%2Fapi.example.com".to_string(),
        format!("client_id={CLIENT_ID}&resource=https%3A%2F%2Fapi.example.com%23frag"),
        "client_id=bad%20id".to_string(),
    ] {
        let res = client
            .delete(format!("{url}?{query}"))
            .headers(user_headers.clone())
            .send()
            .await?;
        expect_status!(res, 400, "{query}");
    }

    // --- revocation drops the refresh tokens of the user for the client
    let ts = password_token_set(&client, &email, USER_PASSWORD).await;
    assert_consent_exempt(&ts);

    time::sleep(Duration::from_secs(2)).await;
    let res = refresh(&client, ts.refresh_token.unwrap()).await;
    let ts = expect_status_json!(res, 200, TokenSet);
    // the rotation keeps the exemption
    assert_consent_exempt(&ts);

    // another user's refresh token for the same client
    let other = password_token_set(&client, USERNAME, PASSWORD).await;

    let userinfo = UserInfo {
        client: client.clone(),
        backend: backend.clone(),
    };
    assert_eq!(userinfo.status(&ts.access_token).await, 200);

    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = client
        .delete(&url_delete)
        .headers(user_headers.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    // the password grant does not ask for consent, there is no consent row to delete
    assert!(!deleted.consent_deleted);
    // the rotated predecessor may still be there with a lowered `exp`
    assert!(deleted.refresh_tokens_deleted >= 1);

    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    // the access token issued with the deleted refresh token is revoked as well
    assert_eq!(userinfo.status(&ts.access_token).await, 401);
    // the other user keeps theirs
    let res = refresh(&client, other.refresh_token.unwrap()).await;
    expect_status!(res, 200);

    // an admin, then idempotent
    let ts = password_token_set(&client, &email, USER_PASSWORD).await;
    let res = client
        .delete(&url_delete)
        .headers(admin.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(!deleted.consent_deleted);
    assert!(deleted.refresh_tokens_deleted >= 1);
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    let res = client
        .delete(&url_delete)
        .headers(admin.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(!deleted.consent_deleted);
    assert_eq!(deleted.refresh_tokens_deleted, 0);

    // one event for each revoke that deleted something, each naming who revoked, none for the
    // no-op
    assert_eq!(
        consent_events(&client, &admin, "ConsentRevoked", events_from, &email).await,
        vec![
            format!("Consent of `{email}` for client `{CLIENT_ID}` revoked by admin `{USERNAME}`"),
            format!("Consent of `{email}` for client `{CLIENT_ID}` revoked by the user"),
        ]
    );

    // --- a revoke with a `resource` drops the refresh tokens for the client as a whole; the
    // revoke above deleted the session of the user
    let user_headers = session_headers_with(&email, USER_PASSWORD).await;
    let ts = password_token_set(&client, &email, USER_PASSWORD).await;
    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = client
        .delete(format!(
            "{url}?client_id={CLIENT_ID}&resource=https%3A%2F%2Fapi.example.com"
        ))
        .headers(user_headers)
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(!deleted.consent_deleted);
    assert!(deleted.refresh_tokens_deleted >= 1);
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    assert_eq!(
        consent_events(&client, &admin, "ConsentRevoked", events_from, &email).await,
        [format!(
            "Consent of `{email}` for client `{CLIENT_ID}` / `https://api.example.com` revoked \
            by the user"
        )]
    );

    // --- an unknown user
    let res = client
        .delete(format!(
            "{backend}/users/UnknownUserId1234/consents?client_id={CLIENT_ID}"
        ))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 404);

    // --- cleanup
    user.delete().await
}

/// A login asks for consent until the user gives it, and the grant written by the login is what
/// the code exchange and the refresh require: a revoke rejects both.
#[tokio::test]
async fn test_user_consent_login() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Login", USER_PASSWORD).await?;
    let email = user.user.email.as_str();

    let challenge = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let url_authorize = |scope: &str| {
        format!(
            "{backend}/oidc/authorize?client_id={CLIENT_ID}&redirect_uri={redirect_uri}\
            &response_type=code&code_challenge={challenge}&code_challenge_method=plain\
            &scope={scope}"
        )
    };
    let url_auth = format!("{backend}/oidc/authorize");
    let page = async |url: &str, headers: Option<&HeaderMap>| {
        let mut req = client.get(url);
        if let Some(headers) = headers {
            req = req.headers(headers.clone());
        }
        let res = expect_status!(req.send().await.unwrap(), 200);
        res.text().await.unwrap()
    };
    let login = async |headers: &HeaderMap, scopes: &[&str], consent: Option<LoginConsent>| {
        let req = LoginRequest {
            pow_solve_dur_ms: None,
            email: Some(email.to_string()),
            password: Some(USER_PASSWORD.to_string()),
            pow: get_solved_pow().await,
            client_id: CLIENT_ID.to_string(),
            redirect_uri: redirect_uri.to_string(),
            scopes: Some(scopes.iter().map(ToString::to_string).collect()),
            state: None,
            nonce: None,
            code_challenge: Some(challenge.to_string()),
            code_challenge_method: Some("plain".to_string()),
            resource: None,
            resident_key_token: None,
            fwda: None,
            consent,
        };
        client
            .post(&url_auth)
            .headers(headers.clone())
            .header(USER_AGENT, LOGIN_USER_AGENT)
            .json(&req)
            .send()
            .await
            .unwrap()
    };
    let exchange = async |code: String| {
        client
            .post(format!("{backend}/oidc/token"))
            .form(&TokenRequest {
                grant_type: GrantType::AuthorizationCode,
                code: Some(code),
                redirect_uri: Some(redirect_uri.to_string()),
                client_id: Some(CLIENT_ID.to_string()),
                client_secret: Some(CLIENT_SECRET.to_string()),
                code_verifier: Some(challenge.to_string()),
                ..Default::default()
            })
            .send()
            .await
            .unwrap()
    };

    // --- the login page of an unknown user always asks, with the defaults locked
    let res = client.get(url_authorize("openid%20groups")).send().await?;
    let headers = cookie_csrf_headers_from_res(expect_status!(res, 200)).await?;
    let html = page(&url_authorize("openid%20groups"), Some(&headers)).await;
    let content = consent_template(&html).expect("consent template for an unknown user");
    assert_eq!(content.content.source, ConsentSourceType::Local);
    let names = content.content.scopes.iter().map(|s| s.name.as_str());
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["email", "groups", "openid", "profile"]
    );
    assert_eq!(content.default_scopes, ["email", "openid", "profile"]);
    assert!(content.granted_scopes.is_empty());

    // --- the login without a consent is refused with the content to ask for
    let asked = consent_required(login(&headers, OPENID_GROUPS, None).await).await;
    assert_eq!(asked, content);

    // --- a consent for other content, without a default or with an unrequested scope
    let accepted = |scopes: &[&str]| LoginConsent {
        content_hash: content.content.content_hash.clone(),
        accepted_scopes: scopes.iter().map(ToString::to_string).collect(),
    };
    let stale = LoginConsent {
        content_hash: STALE_HASH.to_string(),
        ..accepted(&["email", "openid", "profile"])
    };
    for consent in [
        stale,
        accepted(&["openid", "profile"]),
        accepted(&["email", "openid", "profile", "address"]),
    ] {
        let fresh =
            consent_required(login(&headers, OPENID_GROUPS, Some(consent.clone())).await).await;
        assert_eq!(fresh, content, "{consent:?}");
    }

    // --- the consent without the optional `groups`
    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = login(
        &headers,
        OPENID_GROUPS,
        Some(accepted(&["openid", "email", "profile"])),
    )
    .await;
    let (code, _) = code_state_from_headers(&expect_status!(res, 202))?;
    let res = exchange(code).await;
    let ts = expect_status_json!(res, 200, TokenSet);
    let mut scope = ts.scope.as_deref().unwrap().split(' ').collect::<Vec<_>>();
    scope.sort_unstable();
    assert_eq!(scope, ["email", "openid", "profile"]);

    let url_consents = format!("{backend}/users/{}/consents", user.user.id);
    let res = client
        .get(&url_consents)
        .headers(admin.clone())
        .send()
        .await?;
    let grants = expect_status_json!(res, 200, Vec<UserConsentResponse>);
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].client_id, CLIENT_ID);
    assert_eq!(grants[0].resource, None);
    assert_eq!(grants[0].scopes, ["email", "openid", "profile"]);
    assert_eq!(grants[0].user_agent.as_deref(), Some(LOGIN_USER_AGENT));
    assert_eq!(
        consent_events(&client, &admin, "ConsentGranted", events_from, email).await,
        [format!(
            "Consent of `{email}` for client `{CLIENT_ID}` granted: email openid profile"
        )]
    );

    // --- a stale consent of a user the password proved is asked again with the grant
    let stale = LoginConsent {
        content_hash: STALE_HASH.to_string(),
        ..accepted(&["email", "openid", "profile"])
    };
    let asked = consent_required(login(&headers, OPENID_GROUPS, Some(stale)).await).await;
    assert_eq!(asked.granted_scopes, ["email", "openid", "profile"]);

    // --- a login the grant covers needs no consent
    let res = login(&headers, &["openid"], None).await;
    expect_status!(res, 202);

    // --- the authenticated session asks again for a request the grant does not cover: all
    // requested scopes, the granted ones pre-checked
    let html = page(&url_authorize("openid%20groups"), Some(&headers)).await;
    let content = consent_template(&html).expect("consent template for `groups`");
    assert_eq!(content.granted_scopes, ["email", "openid", "profile"]);
    assert!(html.contains("<template id=\"tpl_login_action\">RefreshConsent</template>"));
    let html = page(&url_authorize("openid"), Some(&headers)).await;
    assert_eq!(consent_template(&html), None);
    assert!(html.contains("<template id=\"tpl_login_action\">Refresh</template>"));
    let html = page(
        &format!("{}&prompt=consent", url_authorize("openid")),
        Some(&headers),
    )
    .await;
    assert!(consent_template(&html).is_some());
    assert!(html.contains("<template id=\"tpl_login_action\">RefreshConsent</template>"));
    // `prompt=login` asks for a new login, which knows no grant yet
    let html = page(
        &format!("{}&prompt=login", url_authorize("openid")),
        Some(&headers),
    )
    .await;
    let content_login = consent_template(&html).expect("consent template for `prompt=login`");
    assert!(content_login.granted_scopes.is_empty());
    // `prompt=none` refreshes a covered request
    let html = page(
        &format!("{}&prompt=none", url_authorize("openid")),
        Some(&headers),
    )
    .await;
    assert_eq!(consent_template(&html), None);
    assert!(html.contains("<template id=\"tpl_login_action\">Refresh</template>"));
    // and `prompt=none` cannot ask, nor log in again for `prompt=login` or an expired `max_age`
    let no_redirect = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    for (query, error) in [
        ("openid%20groups&prompt=none", "consent_required"),
        ("openid&prompt=none%20login", "login_required"),
        ("openid&prompt=none&max_age=0", "login_required"),
    ] {
        let res = no_redirect
            .get(url_authorize(query))
            .headers(headers.clone())
            .send()
            .await?;
        let res = expect_status!(res, 302);
        let location = res.headers().get(LOCATION).unwrap().to_str()?;
        assert!(
            location.contains(&format!("error={error}")),
            "{query}: {location}"
        );
    }
    // a disallowed `resource` is redirected with the `state` and the issuer
    let res = no_redirect
        .get(url_authorize(
            "openid&state=st1&resource=https%3A%2F%2Fnot-allowed.example.com",
        ))
        .headers(headers.clone())
        .send()
        .await?;
    let params = authorization_response_params(&expect_status!(res, 302))?;
    for want in [("error", "invalid_target"), ("state", "st1")] {
        assert!(
            params.iter().any(|(k, v)| (k.as_str(), v.as_str()) == want),
            "{params:?}"
        );
    }

    // --- a silent refresh within the grant needs no consent
    let url_refresh = format!("{backend}/oidc/authorize/refresh");
    let refresh_login = LoginRefreshRequest {
        client_id: CLIENT_ID.to_string(),
        redirect_uri: redirect_uri.to_string(),
        scopes: Some(vec!["openid".to_string()]),
        state: None,
        nonce: None,
        code_challenge: Some(challenge.to_string()),
        code_challenge_method: Some("plain".to_string()),
        resource: None,
        fwda: None,
        consent: None,
    };
    let res = client
        .post(&url_refresh)
        .headers(headers.clone())
        .json(&refresh_login)
        .send()
        .await?;
    let (code, _) = code_state_from_headers(&expect_status!(res, 202))?;

    // --- a refresh beyond the grant asks for consent, and the consent extends the grant
    let mut refresh_groups = LoginRefreshRequest {
        scopes: Some(vec!["openid".to_string(), "groups".to_string()]),
        ..refresh_login
    };
    let res = client
        .post(&url_refresh)
        .headers(headers.clone())
        .json(&refresh_groups)
        .send()
        .await?;
    let asked = consent_required(res).await;
    assert_eq!(asked.granted_scopes, ["email", "openid", "profile"]);
    refresh_groups.consent = Some(accept_all(&asked));
    let res = client
        .post(&url_refresh)
        .headers(headers.clone())
        .json(&refresh_groups)
        .send()
        .await?;
    let (code_refresh, _) = code_state_from_headers(&expect_status!(res, 202))?;
    let ts_refresh = expect_status_json!(exchange(code_refresh).await, 200, TokenSet);
    assert!(ts_refresh.scope.as_deref().unwrap().contains("groups"));
    let res = client
        .get(&url_consents)
        .headers(admin.clone())
        .send()
        .await?;
    let grants = expect_status_json!(res, 200, Vec<UserConsentResponse>);
    assert_eq!(grants[0].scopes, ["email", "groups", "openid", "profile"]);

    // --- a login with fewer scopes keeps the grant's other scopes, and so does the refresh
    let res = login(&headers, OPENID_GROUPS, Some(accept_all(&content))).await;
    let (code_groups, _) = code_state_from_headers(&expect_status!(res, 202))?;
    let ts_groups = expect_status_json!(exchange(code_groups).await, 200, TokenSet);
    assert!(ts_groups.scope.as_deref().unwrap().contains("groups"));

    let res = client.get(url_authorize("openid")).send().await?;
    let fresh = cookie_csrf_headers_from_res(expect_status!(res, 200)).await?;
    let html = page(&url_authorize("openid"), Some(&fresh)).await;
    let openid = consent_template(&html).expect("consent template without a session");
    let res = login(&fresh, &["openid"], Some(accept_all(&openid))).await;
    expect_status!(res, 202);
    let res = client
        .get(&url_consents)
        .headers(admin.clone())
        .send()
        .await?;
    let grants = expect_status_json!(res, 200, Vec<UserConsentResponse>);
    assert_eq!(grants[0].scopes, ["email", "groups", "openid", "profile"]);
    let res = refresh(&client, ts_groups.refresh_token.unwrap()).await;
    let ts_groups = expect_status_json!(res, 200, TokenSet);
    assert!(
        ts_groups.scope.as_deref().unwrap().contains("groups"),
        "{:?}",
        ts_groups.scope
    );
    // the grant written by the `openid` login still covers `groups` for its content
    let res = login(&fresh, OPENID_GROUPS, None).await;
    expect_status!(res, 202);

    // --- declining a granted scope drops it from the grant and from the refreshed token
    let res = login(
        &fresh,
        OPENID_GROUPS,
        Some(accepted(&["email", "openid", "profile"])),
    )
    .await;
    expect_status!(res, 202);
    let res = client
        .get(&url_consents)
        .headers(admin.clone())
        .send()
        .await?;
    let grants = expect_status_json!(res, 200, Vec<UserConsentResponse>);
    assert_eq!(grants[0].scopes, ["email", "openid", "profile"]);
    time::sleep(Duration::from_secs(1)).await;
    let res = refresh(&client, ts_groups.refresh_token.unwrap()).await;
    let ts_groups = expect_status_json!(res, 200, TokenSet);
    let mut scope = ts_groups
        .scope
        .as_deref()
        .unwrap()
        .split(' ')
        .collect::<Vec<_>>();
    scope.sort_unstable();
    assert_eq!(scope, ["email", "openid", "profile"]);

    // --- a revoke rejects the code exchange and the refresh
    let res = client
        .delete(format!("{url_consents}?client_id={CLIENT_ID}"))
        .headers(admin.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(deleted.consent_deleted);
    assert!(deleted.refresh_tokens_deleted >= 1);

    let res = exchange(code).await;
    let res = expect_status!(res, 400);
    let body = res.text().await?;
    assert!(body.contains("no consent grant for this client"), "{body}");
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;

    // --- cleanup
    user.delete().await
}

/// A grant is for one `resource`: it covers no login for another one or none, and keeps the
/// scopes a later login with unchanged content did not request.
#[tokio::test]
async fn test_user_consent_resource() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Resource", USER_PASSWORD).await?;
    let email = user.user.email.as_str();

    let client_id = format!("consent-resource-{}", new_store_id().to_lowercase());
    let client_id = client_id.as_str();
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let (res_a, res_b) = (
        "https://api-a.consenttest.io",
        "https://api-b.consenttest.io",
    );
    let url_client = format!("{backend}/clients/{client_id}");
    let res = client
        .post(format!("{backend}/clients"))
        .headers(admin.clone())
        .json(&NewClientRequest {
            id: client_id.to_string(),
            secret: None,
            name: Some("Consent Resource".to_string()),
            confidential: false,
            redirect_uris: vec![redirect_uri.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);
    let upd = UpdateClientRequest {
        name: Some("Consent Resource".to_string()),
        confidential: false,
        redirect_uris: vec![redirect_uri.to_string()],
        post_logout_redirect_uris: None,
        allowed_origins: None,
        enabled: true,
        flows_enabled: vec![GrantType::AuthorizationCode],
        access_token_alg: JwkKeyPairAlg::EdDSA,
        id_token_alg: JwkKeyPairAlg::EdDSA,
        auth_code_lifetime: 60,
        access_token_lifetime: 300,
        scopes: vec!["openid".to_string(), "email".to_string()],
        default_scopes: vec!["openid".to_string()],
        challenges: Some(vec!["plain".to_string()]),
        min_acr: 1,
        min_cert_level: None,
        client_uri: None,
        contacts: None,
        backchannel_logout_uri: None,
        restrict_group_prefix: None,
        claims: None,
        claims_at_root: false,
        allowed_resources: Some(vec![res_a.to_string(), res_b.to_string()]),
        default_aud: None,
        consent: None,
        actor_same_client: false,
        scim: None,
    };
    let res = client
        .put(&url_client)
        .headers(admin.clone())
        .json(&upd)
        .send()
        .await?;
    expect_status!(res, 200);

    let challenge = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let res = client
        .get(format!(
            "{backend}/oidc/authorize?client_id={client_id}&redirect_uri={redirect_uri}\
            &response_type=code&code_challenge={challenge}&code_challenge_method=plain\
            &scope=openid"
        ))
        .send()
        .await?;
    let headers = cookie_csrf_headers_from_res(expect_status!(res, 200)).await?;
    let login = async |scopes: &[&str], resource: Option<&str>, consent: Option<LoginConsent>| {
        let req = LoginRequest {
            pow_solve_dur_ms: None,
            email: Some(email.to_string()),
            password: Some(USER_PASSWORD.to_string()),
            pow: get_solved_pow().await,
            client_id: client_id.to_string(),
            redirect_uri: redirect_uri.to_string(),
            scopes: Some(scopes.iter().map(ToString::to_string).collect()),
            state: None,
            nonce: None,
            code_challenge: Some(challenge.to_string()),
            code_challenge_method: Some("plain".to_string()),
            resource: resource.map(String::from),
            resident_key_token: None,
            fwda: None,
            consent,
        };
        client
            .post(format!("{backend}/oidc/authorize"))
            .headers(headers.clone())
            .json(&req)
            .send()
            .await
            .unwrap()
    };
    // the content to ask for, from a login with a consent for other content
    let stale = LoginConsent {
        content_hash: STALE_HASH.to_string(),
        accepted_scopes: vec!["openid".to_string()],
    };
    let url_consents = format!("{backend}/users/{}/consents", user.user.id);
    let grants = async || {
        let res = client
            .get(&url_consents)
            .headers(admin.clone())
            .send()
            .await
            .unwrap();
        let res = expect_status!(res, 200);
        res.json::<Vec<UserConsentResponse>>().await.unwrap()
    };

    // --- the grant for `res_a`
    let asked = consent_required(login(&["openid", "email"], Some(res_a), None).await).await;
    let res = login(&["openid", "email"], Some(res_a), Some(accept_all(&asked))).await;
    expect_status!(res, 202);
    let res = login(&["openid", "email"], Some(res_a), None).await;
    expect_status!(res, 202);

    // --- it covers neither another `resource` nor none
    for resource in [Some(res_b), None] {
        let asked = consent_required(login(&["openid"], resource, None).await).await;
        assert!(asked.granted_scopes.is_empty(), "{resource:?}");
    }
    let grants_a = grants().await;
    assert_eq!(grants_a.len(), 1);
    assert_eq!(grants_a[0].resource.as_deref(), Some(res_a));
    assert_eq!(grants_a[0].scopes, ["email", "openid"]);

    // --- an unrequested scope stays while the content is unchanged
    let asked = consent_required(login(&["openid"], Some(res_a), Some(stale)).await).await;
    let res = login(&["openid"], Some(res_a), Some(accept_all(&asked))).await;
    expect_status!(res, 202);
    assert_eq!(grants().await[0].scopes, ["email", "openid"]);

    // --- cleanup
    let res = client.delete(&url_client).headers(admin).send().await?;
    expect_status!(res, 200);
    user.delete().await
}

/// A revoke of the consent for Rauthy itself deletes all sessions of the user, with a backchannel
/// logout, by the user itself and by an admin, and the sessions of the admin and of other users
/// stay.
#[tokio::test]
async fn test_user_consent_revoke_deletes_sessions() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Sessions", USER_PASSWORD).await?;
    let other = TestUser::new("Consent Sessions other", USER_PASSWORD).await?;
    let email = user.user.email.as_str();
    // the session logins consent to the `rauthy` client
    let url_delete = format!("{backend}/users/{}/consents?client_id=rauthy", user.user.id);
    let other_session = session_headers_with(&other.user.email, USER_PASSWORD).await;

    for revoker in ["user", "admin"] {
        let sessions = [
            session_headers_with(email, USER_PASSWORD).await,
            login_session_init_client(email, USER_PASSWORD).await.0,
        ];
        for session in &sessions {
            assert_eq!(session_status(session).await, StatusCode::OK, "{revoker}");
        }

        let headers = if revoker == "user" {
            &sessions[0]
        } else {
            &admin
        };
        let res = client
            .delete(&url_delete)
            .headers(headers.clone())
            .send()
            .await?;
        let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
        assert!(deleted.consent_deleted, "{revoker}");
        assert_eq!(
            logout_token_sub().await.as_deref(),
            Some(user.user.id.as_str()),
            "{revoker}"
        );

        for session in &sessions {
            assert_eq!(
                session_status(session).await,
                StatusCode::UNAUTHORIZED,
                "{revoker}"
            );
        }
        assert_eq!(session_status(&admin).await, StatusCode::OK, "{revoker}");
        assert_eq!(
            session_status(&other_session).await,
            StatusCode::OK,
            "{revoker}"
        );
    }

    // --- a revoke without a consent to revoke changes nothing
    let session = session_headers_with(email, USER_PASSWORD).await;
    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = client
        .delete(format!(
            "{backend}/users/{}/consents?client_id=never_consented",
            user.user.id
        ))
        .headers(session.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(!deleted.consent_deleted);
    assert_eq!(session_status(&session).await, StatusCode::OK);
    let events = consent_events(&client, &admin, "ConsentRevoked", events_from, email).await;
    assert!(
        events.iter().all(|text| !text.contains("never_consented")),
        "{events:?}"
    );

    for user in [&user, &other] {
        user.delete().await?;
    }
    Ok(())
}

/// A revoke of the consent for an app logs the user out of that app only: it gets a backchannel
/// logout and its refresh tokens are gone, while all sessions and the other app stay.
#[tokio::test]
async fn test_user_consent_revoke_single_client() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Single", USER_PASSWORD).await?;
    let email = user.user.email.as_str();
    let url = format!("{backend}/users/{}/consents", user.user.id);

    let app = create_test_client(&TestClientSetup {
        name: "Consent Single".to_string(),
        flows: vec![GrantType::AuthorizationCode, GrantType::RefreshToken],
        redirect_uri: "http://localhost:3000/oidc/callback".to_string(),
        post_logout_redirect_uris: Vec::new(),
        backchannel_logout_uri: Some(init_client_bcl_uri()),
    })
    .await?;

    let session = session_headers_with(email, USER_PASSWORD).await;
    let (other_session, other_ts) = login_session_init_client(email, USER_PASSWORD).await;
    let (app_session, app_ts) = login_session(&LoginTarget {
        email: email.to_string(),
        password: USER_PASSWORD.to_string(),
        client_id: app.id.clone(),
        client_secret: Some(app.secret.clone()),
        redirect_uri: "http://localhost:3000/oidc/callback".to_string(),
    })
    .await;

    let res = client
        .delete(format!("{url}?client_id={}", app.id))
        .headers(session.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(deleted.consent_deleted);
    assert_eq!(deleted.refresh_tokens_deleted, 1);
    assert_eq!(
        logout_token_aud_sub().await,
        (app.id.clone(), Some(user.user.id.clone()))
    );

    for headers in [&session, &other_session, &app_session] {
        assert_eq!(session_status(headers).await, StatusCode::OK);
    }
    let res = client
        .post(format!("{backend}/oidc/token"))
        .form(&TokenRequest {
            grant_type: GrantType::RefreshToken,
            client_id: Some(app.id.clone()),
            client_secret: Some(app.secret.clone()),
            refresh_token: app_ts.refresh_token,
            ..Default::default()
        })
        .send()
        .await?;
    assert_refresh_invalid_grant(res, Some(&[REFRESH_TOKEN_NOT_FOUND])).await;
    let res = refresh(&client, other_ts.refresh_token.unwrap()).await;
    expect_status!(res, 200);
    let res = client.get(&url).headers(admin).send().await?;
    let consents = expect_status_json!(res, 200, Vec<UserConsentResponse>);
    let mut left = consents
        .iter()
        .map(|c| c.client_id.as_str())
        .collect::<Vec<_>>();
    left.sort_unstable();
    assert_eq!(left, [CLIENT_ID, "rauthy"]);

    delete_test_client(&app.id).await?;
    user.delete().await
}

/// An app behind forward auth has no session of its own: after a revoke of its consent, its next
/// request is sent to the login page, while the user stays logged in to Rauthy.
#[tokio::test]
async fn test_user_consent_revoke_forward_auth() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::builder().redirect(Policy::none()).build()?;
    let user = TestUser::new("Consent Forward Auth", USER_PASSWORD).await?;
    let email = user.user.email.as_str();

    let origin = "http://localhost:3000";
    let redirect_uri = "http://localhost:3000/callback";
    let id = format!("consent-fwd-{}", new_store_id().to_lowercase());
    let created = create_client(
        &client,
        &admin,
        &NewClientRequest {
            id: id.clone(),
            secret: None,
            name: Some("Consent Forward Auth".to_string()),
            confidential: true,
            redirect_uris: vec![redirect_uri.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    let mut upd = update_request(created);
    upd.allowed_origins = Some(vec![origin.to_string()]);
    upd.challenges = None;
    put_client(&client, &admin, &id, &upd).await?;

    let proxied = |url: String| {
        client
            .get(url)
            .header("X-Forwarded-For", "127.0.0.1")
            .header("X-Forwarded-Proto", "http")
            .header("X-Forwarded-Host", "localhost:3000")
            .header("X-Forwarded-Method", "GET")
            .header("X-Forwarded-URI", "/app")
    };
    let url_fwd = format!(
        "{backend}/clients/{id}/forward_auth?danger_cookie_insecure=true&redirect_state=302"
    );

    // --- the first request ends on the login page
    let res = expect_status!(proxied(url_fwd.clone()).send().await?, 302);
    let login_page = res.headers()[LOCATION].to_str()?.to_string();
    let state = reqwest::Url::parse(&login_page)?
        .query_pairs()
        .find_map(|(k, v)| (k == "state").then(|| v.to_string()));
    let res = client.get(&login_page).send().await?;
    let session = cookie_csrf_headers_from_res(expect_status!(res, 200)).await?;
    let res = send_login(
        &client,
        &format!("{backend}/oidc/authorize"),
        &session,
        LoginRequest {
            pow_solve_dur_ms: None,
            email: Some(email.to_string()),
            password: Some(USER_PASSWORD.to_string()),
            pow: get_solved_pow().await,
            client_id: id.clone(),
            redirect_uri: redirect_uri.to_string(),
            scopes: None,
            state,
            nonce: None,
            code_challenge: None,
            code_challenge_method: None,
            resource: None,
            resident_key_token: None,
            fwda: Some(true),
            consent: None,
        },
    )
    .await;
    let res = expect_status!(res, 202);
    let callback = res.headers()[LOCATION].to_str()?.to_string();
    let (_, query) = callback.split_once('?').unwrap();
    let res = proxied(format!(
        "{backend}/clients/{id}/forward_auth/callback?{query}"
    ))
    .send()
    .await?;
    let res = expect_status!(res, 302);
    let cookies = res
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|c| c.to_str().unwrap().split_once(';').unwrap().0)
        .collect::<Vec<_>>()
        .join("; ");
    let request = async || {
        proxied(url_fwd.clone())
            .header(COOKIE, &cookies)
            .send()
            .await
            .unwrap()
            .status()
    };
    assert_eq!(request().await, StatusCode::OK);

    // --- revoked by the user itself
    let res = client
        .delete(format!(
            "{backend}/users/{}/consents?client_id={id}",
            user.user.id
        ))
        .headers(session.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentDeleteResponse);
    assert!(deleted.consent_deleted);
    assert_eq!(request().await, StatusCode::FOUND);
    assert_eq!(session_status(&session).await, StatusCode::OK);

    delete_client(&admin, &id).await?;
    user.delete().await
}

/// The consents of a user are listed for the user itself and for an admin, with their client,
/// resource, scopes and timestamps, and never for another user or without a session.
#[tokio::test]
async fn test_user_consents_admin_listing() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Listing", USER_PASSWORD).await?;
    let other = TestUser::new("Consent Listing other", USER_PASSWORD).await?;
    let email = user.user.email.as_str();
    let url = format!("{backend}/users/{}/consents", user.user.id);

    let before = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let user_session = session_headers_with(email, USER_PASSWORD).await;
    login_session_init_client(email, USER_PASSWORD).await;

    let list = async |headers: &HeaderMap| {
        let res = client
            .get(&url)
            .headers(headers.clone())
            .send()
            .await
            .unwrap();
        let res = expect_status!(res, 200);
        let mut consents = res.json::<Vec<UserConsentResponse>>().await.unwrap();
        consents.sort_by(|a, b| a.client_id.cmp(&b.client_id));
        consents
    };
    let consents = list(&admin).await;
    assert_eq!(
        consents
            .iter()
            .map(|c| c.client_id.as_str())
            .collect::<Vec<_>>(),
        [CLIENT_ID, "rauthy"]
    );
    for consent in &consents {
        assert_eq!(consent.resource, None);
        assert!(!consent.scopes.is_empty());
        assert!(consent.created >= before, "{}", consent.client_id);
        assert!(consent.updated >= consent.created, "{}", consent.client_id);
    }
    assert!(consents[1].client_name.is_some());
    // the user itself sees the same
    let own = list(&user_session).await;
    assert_eq!(
        own.iter().map(|c| &c.client_id).collect::<Vec<_>>(),
        consents.iter().map(|c| &c.client_id).collect::<Vec<_>>()
    );

    // --- another user, and no session at all
    let other_session = session_headers_with(&other.user.email, USER_PASSWORD).await;
    let res = client
        .get(&url)
        .headers(other_session.clone())
        .send()
        .await?;
    expect_status!(res, 403);
    let res = client
        .delete(format!("{url}/all"))
        .headers(other_session)
        .send()
        .await?;
    expect_status!(res, 403);
    let res = client.get(&url).send().await?;
    expect_status!(res, 401);
    assert_eq!(list(&admin).await.len(), 2);

    for user in [&user, &other] {
        user.delete().await?;
    }
    Ok(())
}

/// A revoke of all consents revokes each of them, also one for a `resource`, with its refresh
/// tokens and event, and deletes all sessions of the user with a backchannel logout, by the user
/// itself and by an admin.
#[tokio::test]
async fn test_user_consents_revoke_all() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent Revoke All", USER_PASSWORD).await?;
    let email = user.user.email.as_str();
    let url = format!("{backend}/users/{}/consents", user.user.id);
    let url_all = format!("{url}/all");

    let res = client.delete(&url_all).send().await?;
    expect_status!(res, 401);

    // a client with a `resource`, whose consent is for that `resource`
    let resource_client = format!("consent-revoke-all-{}", new_store_id().to_lowercase());
    let resource = "https://api.revoke-all.consenttest.io";
    let redirect_uri = "http://localhost:3000/oidc/callback";
    let created = create_client(
        &client,
        &admin,
        &NewClientRequest {
            id: resource_client.clone(),
            secret: None,
            name: Some("Consent Revoke All".to_string()),
            confidential: false,
            redirect_uris: vec![redirect_uri.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    let mut upd = update_request(created);
    upd.allowed_resources = Some(vec![resource.to_string()]);
    upd.challenges = Some(vec!["plain".to_string()]);
    put_client(&client, &admin, &resource_client, &upd).await?;

    // --- the user itself: the consents of the `rauthy` login, of `init_client`, and for the
    // `resource`
    let session = session_headers_with(email, USER_PASSWORD).await;
    let (client_session, ts) = login_session_init_client(email, USER_PASSWORD).await;
    let challenge = "oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys";
    let url_authorize = format!(
        "{backend}/oidc/authorize?client_id={resource_client}&redirect_uri={redirect_uri}\
        &response_type=code&code_challenge={challenge}&code_challenge_method=plain"
    );
    let res = client.get(&url_authorize).send().await?;
    let resource_session = cookie_csrf_headers_from_res(expect_status!(res, 200)).await?;
    let login = async |consent: Option<LoginConsent>| {
        client
            .post(&url_authorize)
            .headers(resource_session.clone())
            .json(&LoginRequest {
                pow_solve_dur_ms: None,
                email: Some(email.to_string()),
                password: Some(USER_PASSWORD.to_string()),
                pow: get_solved_pow().await,
                client_id: resource_client.clone(),
                redirect_uri: redirect_uri.to_string(),
                scopes: Some(vec!["openid".to_string()]),
                state: None,
                nonce: None,
                code_challenge: Some(challenge.to_string()),
                code_challenge_method: Some("plain".to_string()),
                resource: Some(resource.to_string()),
                resident_key_token: None,
                fwda: None,
                consent,
            })
            .send()
            .await
            .unwrap()
    };
    let asked = consent_required(login(None).await).await;
    expect_status!(login(Some(accept_all(&asked))).await, 202);
    let other = password_token_set(&client, USERNAME, PASSWORD).await;

    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = client
        .delete(&url_all)
        .headers(session.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentsDeleteResponse);
    assert_eq!(deleted.consents_deleted, 3);
    assert!(deleted.refresh_tokens_deleted >= 1);
    assert_eq!(
        logout_token_sub().await.as_deref(),
        Some(user.user.id.as_str())
    );

    let res = client.get(&url).headers(admin.clone()).send().await?;
    assert!(expect_status_json!(res, 200, Vec<UserConsentResponse>).is_empty());
    for headers in [&session, &client_session, &resource_session] {
        assert_eq!(session_status(headers).await, StatusCode::UNAUTHORIZED);
    }
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    // the admin keeps its session and refresh token
    assert_eq!(session_status(&admin).await, StatusCode::OK);
    let res = refresh(&client, other.refresh_token.unwrap()).await;
    expect_status!(res, 200);
    assert_eq!(
        consent_events(&client, &admin, "ConsentRevoked", events_from, email).await,
        [
            format!(
                "Consent of `{email}` for client `{resource_client}` / `{resource}` revoked by \
                the user"
            ),
            format!("Consent of `{email}` for client `{CLIENT_ID}` revoked by the user"),
            format!("Consent of `{email}` for client `rauthy` revoked by the user"),
        ]
    );

    // --- an admin, then idempotent
    let session = session_headers_with(email, USER_PASSWORD).await;
    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let res = client
        .delete(&url_all)
        .headers(admin.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentsDeleteResponse);
    // the consent of the session login
    assert_eq!(deleted.consents_deleted, 1);
    assert_eq!(session_status(&session).await, StatusCode::UNAUTHORIZED);
    assert_eq!(session_status(&admin).await, StatusCode::OK);
    let admin_events = [format!(
        "Consent of `{email}` for client `rauthy` revoked by admin `{USERNAME}`"
    )];
    assert_eq!(
        consent_events(&client, &admin, "ConsentRevoked", events_from, email).await,
        admin_events
    );
    let res = client
        .delete(&url_all)
        .headers(admin.clone())
        .send()
        .await?;
    let deleted = expect_status_json!(res, 200, UserConsentsDeleteResponse);
    assert_eq!(deleted.consents_deleted, 0);
    assert_eq!(deleted.refresh_tokens_deleted, 0);
    assert_eq!(
        consent_events(&client, &admin, "ConsentRevoked", events_from, email).await,
        admin_events
    );

    // --- an unknown user
    let res = client
        .delete(format!("{backend}/users/UnknownUserId1234/consents/all"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 404);

    delete_client(&admin, &resource_client).await?;
    user.delete().await
}

/// A `[[consent.sources]]` entry with the dev server's own consent document: the login page shows
/// the remote content in the user's language, with the `en` warnings, and `en` for a language the
/// source does not provide.
#[tokio::test]
async fn test_user_consent_remote_source() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let http = Client::new();
    // `config-test.toml`
    let resource = "https://consent-dev.example.com";
    let redirect_uri = "http://localhost:3000/oidc/callback";

    let id = format!("consent-remote-{}", new_store_id().to_lowercase());
    let created = create_client(
        &http,
        &admin,
        &NewClientRequest {
            id: id.clone(),
            secret: None,
            name: Some("Consent Remote".to_string()),
            confidential: false,
            redirect_uris: vec![redirect_uri.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    let req = UpdateClientRequest {
        scopes: vec![
            "openid".to_string(),
            "email".to_string(),
            "groups".to_string(),
        ],
        default_scopes: vec!["openid".to_string()],
        challenges: Some(vec!["plain".to_string()]),
        allowed_resources: Some(vec![resource.to_string()]),
        ..update_request(created)
    };
    put_client(&http, &admin, &id, &req).await?;

    let page = async |lang: &str| {
        let res = http
            .get(format!(
                "{backend}/oidc/authorize?client_id={id}&redirect_uri={redirect_uri}\
                &response_type=code&code_challenge=oDXug9zfYqfz8ejcqMpALRPXfW8QhbKV2AVuScAt8xrLKDAmaRYQ4yRi2uqcH9ys\
                &code_challenge_method=plain&scope=openid%20email%20groups\
                &resource=https%3A%2F%2Fconsent-dev.example.com"
            ))
            .header(ACCEPT_LANGUAGE, lang)
            .send()
            .await
            .unwrap();
        let res = expect_status!(res, 200);
        let html = res.text().await.unwrap();
        consent_template(&html).expect("consent template").content
    };
    let titles = |content: &ConsentContent| {
        content
            .scopes
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.title.clone().unwrap_or_default(),
                    s.warning,
                )
            })
            .collect::<Vec<_>>()
    };

    let en = page("en").await;
    assert_eq!(en.source, ConsentSourceType::Remote);
    // the registry `name` wins over the one of the document
    assert_eq!(en.name.as_deref(), Some("Consent Dev API"));
    assert!(en.intro.as_deref().unwrap().contains("dev server"));
    assert_eq!(
        titles(&en),
        [
            (
                "email".to_string(),
                "Read your E-Mail address".to_string(),
                false
            ),
            ("groups".to_string(), "Read your groups".to_string(), true),
            ("openid".to_string(), "Sign you in".to_string(), false),
        ]
    );

    let de = page("de").await;
    assert_eq!(de.source, ConsentSourceType::Remote);
    assert_ne!(de.content_hash, en.content_hash);
    assert_eq!(
        titles(&de),
        [
            (
                "email".to_string(),
                "Deine E-Mail-Adresse lesen".to_string(),
                false
            ),
            // the warning of the `en` document
            (
                "groups".to_string(),
                "Deine Gruppen lesen".to_string(),
                true
            ),
            ("openid".to_string(), "Dich anmelden".to_string(), false),
        ]
    );

    // the source has no `fr` document
    assert_eq!(page("fr").await, en);

    delete_client(&admin, &id).await
}

/// An API key with `Users` access reads and revokes the consents of any user, each with its
/// own access right.
#[tokio::test]
async fn test_user_consents_api_key() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let backend = get_backend_url();
    let client = Client::new();
    let user = TestUser::new("Consent", USER_PASSWORD).await?;

    let url = format!("{backend}/users/{}/consents", user.user.id);
    let url_delete = format!("{url}?client_id={CLIENT_ID}");

    let mut key = ApiKeyRequest {
        name: new_store_id(),
        exp: None,
        access: vec![ApiKeyAccess {
            group: AccessGroup::Clients,
            access_rights: vec![AccessRights::Read, AccessRights::Delete],
        }],
    };
    let key_header = create_api_key(&client, &admin, &key).await?;
    let get = async || {
        client
            .get(&url)
            .header(AUTHORIZATION, &key_header)
            .send()
            .await
            .unwrap()
            .status()
    };
    let delete = async || {
        client
            .delete(&url_delete)
            .header(AUTHORIZATION, &key_header)
            .send()
            .await
            .unwrap()
            .status()
    };
    let delete_all = async || {
        client
            .delete(format!("{url}/all"))
            .header(AUTHORIZATION, &key_header)
            .send()
            .await
            .unwrap()
            .status()
    };
    let mut set_rights = async |rights: Vec<AccessRights>| {
        key.access = vec![ApiKeyAccess {
            group: AccessGroup::Users,
            access_rights: rights,
        }];
        let res = client
            .put(format!("{backend}/api_keys/{}", key.name))
            .headers(admin.clone())
            .json(&key)
            .send()
            .await
            .unwrap();
        expect_status!(res, 200);
    };

    // the key and an admin session together
    let get_with_session = async || {
        client
            .get(&url)
            .headers(admin.clone())
            .header(AUTHORIZATION, &key_header)
            .send()
            .await
            .unwrap()
            .status()
    };
    let delete_with_session = async || {
        let res = client
            .delete(&url_delete)
            .headers(admin.clone())
            .header(AUTHORIZATION, &key_header)
            .send()
            .await
            .unwrap();
        (
            res.status(),
            res.json::<UserConsentDeleteResponse>().await.ok(),
        )
    };

    // another access group, rejected even with an admin session
    assert_eq!(get().await, StatusCode::FORBIDDEN);
    assert_eq!(delete().await, StatusCode::FORBIDDEN);
    assert_eq!(delete_all().await, StatusCode::FORBIDDEN);
    assert_eq!(get_with_session().await, StatusCode::FORBIDDEN);
    assert_eq!(delete_with_session().await.0, StatusCode::FORBIDDEN);

    set_rights(vec![AccessRights::Read]).await;
    assert_eq!(get().await, StatusCode::OK);
    assert_eq!(delete().await, StatusCode::FORBIDDEN);
    assert_eq!(delete_all().await, StatusCode::FORBIDDEN);

    set_rights(vec![AccessRights::Delete]).await;
    assert_eq!(get().await, StatusCode::FORBIDDEN);
    assert_eq!(delete().await, StatusCode::OK);
    assert_eq!(delete_all().await, StatusCode::OK);

    // with an admin session as well, the revoke is the key's
    let ts = password_token_set(&client, &user.user.email, USER_PASSWORD).await;
    let events_from = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let (status, deleted) = delete_with_session().await;
    assert_eq!(status, StatusCode::OK);
    assert!(deleted.unwrap().refresh_tokens_deleted >= 1);
    assert_refresh_invalid_grant(
        refresh(&client, ts.refresh_token.unwrap()).await,
        Some(&[REFRESH_TOKEN_NOT_FOUND]),
    )
    .await;
    assert_eq!(
        consent_events(
            &client,
            &admin,
            "ConsentRevoked",
            events_from,
            &user.user.email
        )
        .await,
        vec![format!(
            "Consent of `{}` for client `{CLIENT_ID}` revoked by API key `{}`",
            user.user.email, key.name
        )]
    );

    let res = client
        .delete(format!("{backend}/api_keys/{}", key.name))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    user.delete().await
}

/// An admin `PUT /users/{id}` that keeps everything of the stored user and overrides single
/// fields. Every admin save of these tests verifies the email.
struct UserUpdate {
    req: UpdateUserRequest,
}

impl UserUpdate {
    fn new(user: &UserResponse) -> Self {
        Self {
            req: UpdateUserRequest {
                email: user.email.clone(),
                given_name: user.given_name.clone(),
                family_name: user.family_name.clone(),
                language: Some(Language::En),
                password: None,
                roles: user.roles.clone(),
                groups: user.groups.clone(),
                enabled: user.enabled,
                email_verified: true,
                user_expires: user.user_expires,
                user_values: None,
            },
        }
    }

    fn password(mut self, password: String) -> Self {
        self.req.password = Some(password);
        self
    }

    fn email(mut self, email: String) -> Self {
        self.req.email = email;
        self
    }

    fn given_name(mut self, given_name: String) -> Self {
        self.req.given_name = Some(given_name);
        self
    }

    fn roles(mut self, roles: Vec<String>) -> Self {
        self.req.roles = roles;
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.req.enabled = enabled;
        self
    }

    fn build(self) -> UpdateUserRequest {
        self.req
    }
}

/// Creates an API key and returns its `Authorization` header value.
async fn create_api_key(
    client: &Client,
    admin: &HeaderMap,
    req: &ApiKeyRequest,
) -> Result<String, Box<dyn Error>> {
    let res = client
        .post(format!("{}/api_keys", get_backend_url()))
        .headers(admin.clone())
        .json(req)
        .send()
        .await?;
    let res = expect_status!(res, 200, format!("create api key {}", req.name));
    // the header needs to be in format: 'API-Key my_apy_key'
    Ok(format!("API-Key {}", res.text().await?))
}

/// The state every picture change of this test has to leave behind.
struct CheckUsers<'a> {
    client: &'a Client,
    admin: &'a HeaderMap,
    backend: &'a str,
    url_user: &'a str,
    other_id: &'a str,
    other_picture: &'a str,
    roles: &'a [String],
}

impl CheckUsers<'_> {
    /// The user with the changed picture, and the untouched picture of the other one.
    async fn picture(&self, picture_id: Option<&str>) -> Result<(), Box<dyn Error>> {
        let res = self
            .client
            .get(self.url_user)
            .headers(self.admin.clone())
            .send()
            .await?;
        let found = expect_status_json!(res, 200, UserResponse);
        assert_eq!(found.picture_id.as_deref(), picture_id);
        assert!(!found.enabled);
        let mut found_roles = found.roles.clone();
        found_roles.sort();
        assert_eq!(found_roles, self.roles);

        // the list reads the stored rows, not the cached users
        let res = self
            .client
            .get(format!("{}/users", self.backend))
            .headers(self.admin.clone())
            .send()
            .await?;
        let users = expect_status_json!(res, 200, Vec<UserResponseSimple>);
        let found = users.iter().find(|u| u.id == self.other_id).unwrap();
        assert_eq!(found.picture_id.as_deref(), Some(self.other_picture));
        Ok(())
    }
}

/// An admin `PUT /users/{id}` that only toggles `enabled`.
async fn save_user(
    client: &Client,
    admin: &HeaderMap,
    url_user: &str,
    user: &UserResponse,
    enabled: bool,
) {
    let res = client
        .put(url_user)
        .headers(admin.clone())
        .json(&UserUpdate::new(user).enabled(enabled).build())
        .send()
        .await
        .unwrap();
    expect_status!(res, 200, "save with enabled: {enabled}");
}

/// `GET /oidc/userinfo` with a bearer token.
struct UserInfo {
    client: Client,
    backend: String,
}

impl UserInfo {
    async fn status(&self, access_token: &str) -> StatusCode {
        self.client
            .get(format!("{}/oidc/userinfo", self.backend))
            .header(AUTHORIZATION, format!("Bearer {access_token}"))
            .send()
            .await
            .unwrap()
            .status()
    }
}

/// The PAM login endpoint of these tests, with everything one login needs.
#[derive(Clone)]
struct PamLogin {
    client: Client,
    backend: String,
    host_id: String,
    host_secret: String,
    username: String,
}

impl PamLogin {
    async fn login(&self, password: &str) -> StatusCode {
        let res = self.send_login(password).await;
        res.status()
    }

    async fn send_login(&self, password: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/pam/login", self.backend))
            .json(&json!({
                "host_id": self.host_id,
                "host_secret": self.host_secret,
                "username": self.username,
                "password": password,
            }))
            .send()
            .await
            .unwrap()
    }
}

/// The failed logins stored for the user at `url_user`.
async fn failed_logins(client: &Client, admin: &HeaderMap, url_user: &str) -> Option<i64> {
    let res = client
        .get(url_user)
        .headers(admin.clone())
        .send()
        .await
        .unwrap();
    let res = expect_status!(res, 200);
    res.json::<UserResponse>()
        .await
        .unwrap()
        .failed_login_attempts
}

/// Uploads the test logo as the picture of the user at `url_user` and returns its id.
async fn upload_picture(
    client: &Client,
    url_user: &str,
    headers: &HeaderMap,
) -> Result<String, Box<dyn Error>> {
    let part = Part::file(LOGO).await?;
    let form = Form::new().part("image.png", part);
    let res = client
        .put(format!("{url_user}/picture"))
        .headers(headers.clone())
        .multipart(form)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    Ok(res.text().await?)
}

/// The password grant has no consent step, its refresh tokens are exempt from the consent check.
fn assert_consent_exempt(ts: &TokenSet) {
    let claims = decode_claims(ts.refresh_token.as_deref().unwrap());
    assert_eq!(claims["consent_exempt"], json!(true), "{claims}");
}

/// The texts of the events of `typ` for `email` since `from`, sorted.
async fn consent_events(
    client: &Client,
    admin: &HeaderMap,
    typ: &str,
    from: i64,
    email: &str,
) -> Vec<String> {
    // the event is sent after the response
    time::sleep(Duration::from_secs(1)).await;
    let res = client
        .post(format!("{}/events", get_backend_url()))
        .headers(admin.clone())
        .json(&json!({
            "from": from,
            "level": "info",
            "typ": typ,
        }))
        .send()
        .await
        .unwrap();
    let res = expect_status!(res, 200);
    let mut texts = res
        .json::<Vec<Value>>()
        .await
        .unwrap()
        .iter()
        .filter_map(|e| e["text"].as_str())
        .filter(|t| t.contains(&format!("`{email}`")))
        .map(String::from)
        .collect::<Vec<_>>();
    texts.sort();
    texts
}

/// The `sub` of the logout token the dev backchannel logout endpoint received last.
async fn logout_token_sub() -> Option<String> {
    logout_token_aud_sub().await.1
}

/// The `aud` and `sub` of the logout token the dev backchannel logout endpoint received last.
async fn logout_token_aud_sub() -> (String, Option<String>) {
    let token = fs::read_to_string("tests/test_data/logout_token")
        .await
        .unwrap();
    let mut buf = Vec::with_capacity(256);
    let (_, token) = LogoutToken::build_from_str(&token, &mut buf).unwrap();
    (token.aud.to_string(), token.sub.map(String::from))
}
