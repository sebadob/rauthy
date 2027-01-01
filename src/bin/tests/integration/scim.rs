use crate::common::{
    TestUser, USER_PASSWORD, create_client, delete_client, get_auth_headers, get_backend_url,
    get_client, invalidate_metrics_cache, put_client, update_request,
};
use crate::expect_status;
use actix_web::{App, HttpResponse, HttpServer, web};
use rauthy_api_types::clients::{NewClientRequest, ScimClientRequestResponse};
use rauthy_api_types::users::UpdateUserRequest;
use rauthy_common::utils::new_store_id;
use reqwest::header::{AUTHORIZATION, HeaderMap};
use serde_json::{Value, json};
use std::error::Error;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time;

const PATIENCE: Duration = Duration::from_secs(10);

/// An application that takes users by SCIM. It never knows a user, so each one is `POST`ed.
struct MockApp {
    base_uri: String,
    away: Arc<AtomicBool>,
    users: UnboundedReceiver<String>,
}

impl MockApp {
    fn serve() -> Result<Self, Box<dyn Error>> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let base_uri = format!("http://{}", listener.local_addr()?);
        let away = Arc::new(AtomicBool::new(false));
        let (tx, users) = unbounded_channel();

        let state = (away.clone(), tx);
        std::thread::spawn(move || {
            actix_web::rt::System::new().block_on(async {
                HttpServer::new(move || {
                    App::new()
                        .app_data(web::Data::new(state.clone()))
                        .route("/Users", web::get().to(no_users))
                        .route("/Users", web::post().to(take_user))
                })
                .workers(1)
                .listen(listener)
                .expect("the mock to listen")
                .run()
                .await
            })
        });

        Ok(Self {
            base_uri,
            away,
            users,
        })
    }

    /// Waits until this user was sent. Other tests change users of their own meanwhile.
    async fn is_told_of(&mut self, user_id: &str) -> bool {
        time::timeout(PATIENCE, async {
            while let Some(id) = self.users.recv().await {
                if id == user_id {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }
}

type MockState = web::Data<(Arc<AtomicBool>, UnboundedSender<String>)>;

async fn no_users(state: MockState) -> HttpResponse {
    if state.0.load(Ordering::SeqCst) {
        return HttpResponse::ServiceUnavailable().finish();
    }
    HttpResponse::Ok().json(json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
        "itemsPerPage": 0,
        "totalResults": 0,
        "startIndex": 1,
        "Resources": [],
    }))
}

async fn take_user(state: MockState, body: web::Bytes) -> HttpResponse {
    if state.0.load(Ordering::SeqCst) {
        return HttpResponse::ServiceUnavailable().finish();
    }
    let mut user: Value = serde_json::from_slice(&body).expect("a SCIM user");
    let id = user["externalId"]
        .as_str()
        .expect("an externalId")
        .to_string();
    user["id"] = json!(id);
    let _ = state.1.send(id);
    HttpResponse::Created().json(user)
}

async fn create_scim_client(admin: &HeaderMap, app: &MockApp) -> Result<String, Box<dyn Error>> {
    let http = reqwest::Client::new();
    let id = format!("scim-{}", new_store_id().to_lowercase());
    create_client(
        &http,
        admin,
        &NewClientRequest {
            id: id.clone(),
            secret: None,
            name: None,
            confidential: true,
            redirect_uris: vec!["http://localhost:8081/callback".to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;

    let mut req = update_request(get_client(admin, &id).await?);
    req.scim = Some(ScimClientRequestResponse {
        bearer_token: "scim-integration-token".to_string(),
        base_uri: app.base_uri.clone(),
        sync_groups: false,
        group_sync_prefix: None,
    });
    put_client(&http, admin, &id, &req).await?;
    Ok(id)
}

async fn failed_scim_tasks(client_id: &str) -> Result<i64, Box<dyn Error>> {
    invalidate_metrics_cache().await?;
    let res = reqwest::Client::new()
        .get(format!("{}/metrics", get_backend_url()))
        .header(AUTHORIZATION, "Bearer integration_metrics_token")
        .send()
        .await?;
    let body = expect_status!(res, 200).text().await?;
    let series = format!("failed_scim_tasks{{client_id=\"{client_id}\"}} ");
    Ok(body
        .lines()
        .find_map(|line| line.split_once(&series)?.1.parse().ok())
        .unwrap_or(0))
}

#[tokio::test]
async fn scim_sends_existing_users_to_a_new_client() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let user = TestUser::new("Scim Existing", USER_PASSWORD).await?;

    let mut app = MockApp::serve()?;
    let client_id = create_scim_client(&admin, &app).await?;
    let was_sent = app.is_told_of(&user.user.id).await;

    delete_client(&admin, &client_id).await?;
    user.delete().await?;
    assert!(was_sent, "the full sync did not send the existing user");
    Ok(())
}

#[tokio::test]
async fn scim_keeps_a_failed_user_update_for_a_retry() -> Result<(), Box<dyn Error>> {
    let admin = get_auth_headers().await?;
    let mut app = MockApp::serve()?;
    let client_id = create_scim_client(&admin, &app).await?;

    let user = TestUser::new("Scim Disabled", USER_PASSWORD).await?;
    assert!(
        app.is_told_of(&user.user.id).await,
        "a new user was not sent"
    );

    app.away.store(true, Ordering::SeqCst);
    let res = reqwest::Client::new()
        .put(format!("{}/users/{}", get_backend_url(), user.user.id))
        .headers(admin.clone())
        .json(&UpdateUserRequest {
            email: user.user.email.clone(),
            given_name: user.user.given_name.clone(),
            family_name: user.user.family_name.clone(),
            language: None,
            password: None,
            roles: user.user.roles.clone(),
            groups: user.user.groups.clone(),
            enabled: false,
            email_verified: true,
            user_expires: None,
            user_values: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);

    let mut kept = 0;
    let deadline = time::Instant::now() + PATIENCE;
    while kept == 0 && time::Instant::now() < deadline {
        time::sleep(Duration::from_millis(100)).await;
        kept = failed_scim_tasks(&client_id).await?;
    }

    delete_client(&admin, &client_id).await?;
    user.delete().await?;
    assert_ne!(
        kept, 0,
        "the update that the app missed was not kept for a retry"
    );
    Ok(())
}
