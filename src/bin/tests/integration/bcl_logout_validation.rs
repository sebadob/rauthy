use crate::common::{
    TestClientSetup, USER_PASSWORD, create_login_user, create_test_client, delete_test_client,
    delete_user, get_backend_url, session_headers,
};
use crate::expect_status;
use actix_web::{App, HttpResponse, HttpServer, web};
use ed25519_compact::KeyPair;
use rauthy_api_types::oidc::LogoutRequest;
use rauthy_common::utils::new_store_id;
use rauthy_data::entity::jwk::{JWKS, JWKSPublicKey, JwkKeyPair, JwkKeyPairAlg};
use rauthy_service::oidc::bcl_logout_token::LogoutToken;
use std::error::Error;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::Duration;

/// The port the mock JWKS server bound to.
static MOCK_PORT: OnceLock<u16> = OnceLock::new();

/// The number of concurrent requests of the single-flight burst phase.
const BURST: usize = 5;

/// The inflight claim TTL of the remote JWKS cache, which the outage phase waits out.
const CLAIM_TTL: Duration = Duration::from_secs(10);

/// Validation of backchannel logout tokens against a remote JWKS: the kid cache, single-flight
/// claiming, and outage gating, all against a mock JWKS server in this test process.
#[tokio::test]
#[allow(clippy::unnecessary_as_slice)] // false-positives in here
async fn test_bcl_logout_validation() -> Result<(), Box<dyn Error>> {
    let backend = get_backend_url();
    let http = reqwest::Client::new();
    let (admin, _) = session_headers().await;

    // A key pair of its own for the mock JWKS document and the logout tokens signed with it.
    let key_pair = JwkKeyPair {
        kid: new_store_id(),
        typ: JwkKeyPairAlg::EdDSA,
        bytes: KeyPair::generate().sk.to_der().as_slice().to_vec(),
    };
    let state = Arc::new(MockJwks {
        jwks: JWKS {
            keys: vec![JWKSPublicKey::from_key_pair(&key_pair).unwrap()],
        },
        count: AtomicU64::new(0),
        fail: AtomicBool::new(false),
    });
    let port = serve_mock_jwks(state.clone());
    let base = format!("http://127.0.0.1:{port}");

    // A client of its own whose id the provider and the tokens' `aud` refer to.
    let test_client = create_test_client(&TestClientSetup {
        name: "BCL Logout Validation".to_string(),
        flows: vec![rauthy_api_types::oidc::GrantType::Password],
        redirect_uri: "http://localhost:8080/callback".to_string(),
        post_logout_redirect_uris: Vec::new(),
        backchannel_logout_uri: None,
    })
    .await?;

    // The issuer only needs to be unique and stored - `AuthProvider::create` never validates it
    // live, so seeding works offline against the mock alone.
    let issuer = format!("{base}/{}", new_store_id());
    let res = http
        .post(format!("{backend}/providers/create"))
        .headers(admin.clone())
        .json(&serde_json::json!({
            "name": "BCL Logout Validation",
            "typ": "custom",
            "enabled": true,
            "issuer": issuer,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "userinfo_endpoint": format!("{base}/userinfo"),
            "jwks_endpoint": format!("{base}/jwks"),
            "use_pkce": true,
            "client_secret_basic": false,
            "client_secret_post": false,
            "auto_onboarding": true,
            "auto_link": false,
            "hide_login": false,
            "client_id": test_client.id,
            "scope": "openid",
        }))
        .send()
        .await?;
    let provider_id = expect_status!(res, 200).json::<serde_json::Value>().await?["id"]
        .as_str()
        .expect("the provider id")
        .to_string();

    // The `sub` user must exist - after the token validated, the handler resolves it via
    // `User::find`.
    let email = format!(
        "bcl-validation-{}@localhost.de",
        new_store_id().to_lowercase()
    );
    let user = create_login_user(
        &http,
        &admin,
        &email,
        "BCL Logout Validation",
        USER_PASSWORD,
    )
    .await?;

    let token = LogoutToken::new(&issuer, &test_client.id, Some(&user.id), None, 120)
        .into_token_with_kp(&key_pair)
        .unwrap();
    let unknown_token = LogoutToken::new(&issuer, &test_client.id, Some(&user.id), None, 120)
        .into_token_with_kp(&JwkKeyPair {
            kid: new_store_id(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: KeyPair::generate().sk.to_der().as_slice().to_vec(),
        })
        .unwrap();

    // A concurrent burst: every request misses the kid cache, so exactly one claims and fetches
    // while the others wait - single flight through the claim key.
    let results = futures::future::join_all((0..BURST).map(|_| post_logout(&http, &token))).await;
    for res in results {
        expect_status!(res?, 200);
    }
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        1,
        "the burst must fetch exactly once"
    );

    // The kid cache answers without a second fetch.
    let res = post_logout(&http, &token).await?;
    expect_status!(res, 200);
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        1,
        "the kid cache must not refetch"
    );

    // An unknown kid waits on the live claim and times out with a Connection error, no fetch.
    let res = post_logout(&http, &unknown_token).await?;
    expect_status!(res, 500);
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        1,
        "an unknown kid must not fetch"
    );

    // Outage gating: once the claim expired, a failed fetch is attempted, and its claim gates
    // the next request into the wait loop instead of another fetch.
    state.fail.store(true, Ordering::SeqCst);
    tokio::time::sleep(CLAIM_TTL + Duration::from_secs(1)).await;
    let requests_before = state.count.load(Ordering::SeqCst);
    let res = post_logout(&http, &unknown_token).await?;
    expect_status!(res, 500);
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        requests_before + 1,
        "the failed fetch must be attempted exactly once"
    );
    let res = post_logout(&http, &unknown_token).await?;
    expect_status!(res, 500);
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        requests_before + 1,
        "the claim must gate the retry within its TTL"
    );

    // Cleanup: provider, client, user.
    let res = http
        .delete(format!("{backend}/providers/{provider_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    delete_test_client(&test_client.id).await?;
    delete_user(&admin, &email).await?;

    Ok(())
}

/// The state shared between the mock JWKS server thread and the test: the served key set, the
/// request counter for the single-flight assertions, and the fail mode for the outage gating.
struct MockJwks {
    jwks: JWKS,
    count: AtomicU64,
    fail: AtomicBool,
}

/// Serves the mock JWKS document on a local ephemeral port and returns that port. Port 0 lets the
/// OS pick a free port, so the mock never collides with anything else. The startup poll keeps the
/// first request from racing the bind.
fn serve_mock_jwks(state: Arc<MockJwks>) -> u16 {
    thread::spawn(move || {
        actix_web::rt::System::new().block_on(async {
            let server = HttpServer::new(move || {
                App::new()
                    .app_data(web::Data::new(state.clone()))
                    .route("/jwks", web::get().to(mock_jwks))
            })
            .bind(("127.0.0.1", 0))
            .expect("an ephemeral port for the mock JWKS server");
            let port = server
                .addrs()
                .first()
                .expect("the bound mock JWKS server address")
                .port();
            MOCK_PORT
                .set(port)
                .expect("the mock port to be set only once");
            server.run().await.expect("the mock JWKS server to start");
        });
    });

    for _ in 0..50 {
        if let Some(port) = MOCK_PORT.get()
            && TcpStream::connect(("127.0.0.1", *port)).is_ok()
        {
            return *port;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("the mock JWKS server did not start");
}

async fn mock_jwks(state: web::Data<Arc<MockJwks>>) -> HttpResponse {
    state.count.fetch_add(1, Ordering::SeqCst);
    if state.fail.load(Ordering::SeqCst) {
        return HttpResponse::InternalServerError().finish();
    }
    HttpResponse::Ok().json(&state.jwks)
}

/// POSTs a backchannel logout token to the unauthenticated logout endpoint.
async fn post_logout(
    http: &reqwest::Client,
    token: &str,
) -> Result<reqwest::Response, Box<dyn Error>> {
    Ok(http
        .post(format!("{}/oidc/logout", get_backend_url()))
        .form(&LogoutRequest {
            id_token_hint: None,
            post_logout_redirect_uri: None,
            state: None,
            logout_token: Some(token.to_string()),
        })
        .send()
        .await?)
}
