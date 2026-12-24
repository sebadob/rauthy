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
use reqwest::header::HeaderMap;
use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

/// The number of concurrent requests of the single-flight burst phase.
const BURST: usize = 5;

/// The inflight claim TTL of the remote JWKS cache, which the outage phase waits out.
const CLAIM_TTL: Duration = Duration::from_secs(10);

/// The size limit of a remote JWKS document.
const MAX_JWKS_BYTES: usize = 1024 * 1024;

/// A `P-256` key as many providers publish it beside their RSA keys, `KID` is replaced.
const EC_KEY: &str = r#"{"kty":"EC","use":"sig","alg":"ES256","kid":"KID","crv":"P-256","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}"#;

/// Validation of backchannel logout tokens against a remote JWKS: the kid cache, single-flight
/// claiming, and outage gating, all against a mock JWKS server in this test process.
#[tokio::test]
async fn test_bcl_logout_validation() -> Result<(), Box<dyn Error>> {
    let backend = get_backend_url();
    let http = reqwest::Client::new();
    let (admin, _) = session_headers().await;

    // A key pair of its own for the mock JWKS document and the logout tokens signed with it.
    let key_pair = ed25519_key_pair(new_store_id());
    let jwks = JWKS {
        keys: vec![JWKSPublicKey::from_key_pair(&key_pair).unwrap()],
    };
    let state = Arc::new(MockJwks::new(serde_json::to_string(&jwks)?));
    let port = serve_mock_jwks(state.clone());

    // A client of its own whose id the provider and the tokens' `aud` refer to.
    let test_client = create_test_client(&TestClientSetup {
        name: "BCL Logout Validation".to_string(),
        flows: vec![rauthy_api_types::oidc::GrantType::Password],
        redirect_uri: "http://localhost:8080/callback".to_string(),
        post_logout_redirect_uris: Vec::new(),
        backchannel_logout_uri: None,
    })
    .await?;

    let provider = create_provider(&http, &admin, port, &test_client.id).await?;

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

    let token = LogoutToken::new(&provider.issuer, &test_client.id, Some(&user.id), None, 120)
        .into_token_with_kp(&key_pair)
        .unwrap();
    let unknown_token =
        LogoutToken::new(&provider.issuer, &test_client.id, Some(&user.id), None, 120)
            .into_token_with_kp(&ed25519_key_pair(new_store_id()))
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
    let body = expect_status!(res, 500).text().await?;
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        requests_before + 1,
        "the failed fetch must be attempted exactly once"
    );
    // The endpoint is unauthenticated, and the URL may contain credentials.
    assert!(
        !body.contains(&format!("http://127.0.0.1:{port}/jwks")),
        "{body}"
    );
    assert!(body.contains("Error fetching remote JWKS"), "{body}");
    let res = post_logout(&http, &unknown_token).await?;
    expect_status!(res, 500);
    assert_eq!(
        state.count.load(Ordering::SeqCst),
        requests_before + 1,
        "the claim must gate the retry within its TTL"
    );

    // The same for a JWKS server that cannot be reached: nothing listens on the reserved port 1.
    let closed_port = 1;
    let unreachable = create_provider(&http, &admin, closed_port, &test_client.id).await?;
    let token = LogoutToken::new(
        &unreachable.issuer,
        &test_client.id,
        Some(&user.id),
        None,
        120,
    )
    .into_token_with_kp(&key_pair)
    .unwrap();
    let res = post_logout(&http, &token).await?;
    let body = expect_status!(res, 500).text().await?;
    assert!(
        !body.contains(&format!("http://127.0.0.1:{closed_port}/jwks")),
        "{body}"
    );
    assert!(body.contains("Error fetching remote JWKS"), "{body}");

    // Cleanup: providers, client, user.
    for provider in [provider, unreachable] {
        let res = http
            .delete(format!("{}/providers/{}", backend, provider.id))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 200);
    }
    delete_test_client(&test_client.id).await?;
    delete_user(&admin, &email).await?;

    Ok(())
}

/// Key sets of other issuers: keys Rauthy does not support or cannot decode must not take the
/// usable ones down with them, a key is only ever used for its own `kid` and its own issuer, and
/// the size of the document is limited.
#[tokio::test]
async fn test_bcl_logout_remote_key_sets() -> Result<(), Box<dyn Error>> {
    let backend = get_backend_url();
    let http = reqwest::Client::new();
    let (admin, _) = session_headers().await;

    let test_client = create_test_client(&TestClientSetup {
        name: "BCL Logout Key Sets".to_string(),
        flows: vec![rauthy_api_types::oidc::GrantType::Password],
        redirect_uri: "http://localhost:8080/callback".to_string(),
        post_logout_redirect_uris: Vec::new(),
        backchannel_logout_uri: None,
    })
    .await?;
    let email = format!(
        "bcl-key-sets-{}@localhost.de",
        new_store_id().to_lowercase()
    );
    let user =
        create_login_user(&http, &admin, &email, "BCL Logout Key Sets", USER_PASSWORD).await?;

    // Two key pairs of different issuers which picked the very same `kid`.
    let kid = new_store_id();
    let key_pair = ed25519_key_pair(kid.clone());
    let other_key_pair = ed25519_key_pair(kid.clone());
    let public_jwk = |kp: &JwkKeyPair| {
        serde_json::to_string(&JWKSPublicKey::from_key_pair(kp).unwrap()).unwrap()
    };
    let second_key_pair = ed25519_key_pair(new_store_id());
    let good = public_jwk(&key_pair);
    let second_good = public_jwk(&second_key_pair);
    let other_good = public_jwk(&other_key_pair);
    let good_other_kid = public_jwk(&JwkKeyPair {
        kid: new_store_id(),
        ..key_pair.clone()
    });
    let ec = EC_KEY.replace("KID", &new_store_id());
    let ec_same_kid = EC_KEY.replace("KID", &kid);
    let malformed = r#"{"kty":"OKP","alg":"EdDSA","crv":"Ed25519","kid":"malformed","x":1337}"#;
    let set = |keys: &[&str]| format!(r#"{{"keys":[{}]}}"#, keys.join(","));
    // Trailing whitespace is valid JSON, so only the limit can reject the oversized document.
    let mut max_size = set(&[&good]);
    max_size.push_str(&" ".repeat(MAX_JWKS_BYTES - max_size.len()));
    let oversized = format!("{max_size} ");

    let mut providers = Vec::new();
    for (name, jwks, signers, status) in [
        (
            "unsupported and malformed keys beside a good one",
            set(&[&ec, malformed, "42", &good]),
            vec![&key_pair],
            200,
        ),
        (
            "each of two good keys, fetched once",
            set(&[&good, &second_good]),
            vec![&key_pair, &second_key_pair],
            200,
        ),
        (
            "the key of another issuer with the same kid",
            set(&[&other_good]),
            vec![&key_pair],
            401,
        ),
        (
            "the kid belongs to a skipped key",
            set(&[&ec_same_kid, &good_other_kid]),
            vec![&key_pair],
            404,
        ),
        ("exactly the size limit", max_size, vec![&key_pair], 200),
        ("too large", oversized, vec![&key_pair], 500),
    ] {
        let state = Arc::new(MockJwks::new(jwks));
        let port = serve_mock_jwks(state.clone());
        let provider = create_provider(&http, &admin, port, &test_client.id).await?;

        for signer in signers {
            let token =
                LogoutToken::new(&provider.issuer, &test_client.id, Some(&user.id), None, 120)
                    .into_token_with_kp(signer)
                    .unwrap();
            let res = post_logout(&http, &token).await?;
            let res_status = res.status();
            let body = res.text().await?;
            assert_eq!(res_status, status, "{name}: {body}");
            // The endpoint is unauthenticated, and the URL may contain credentials.
            assert!(
                !body.contains(&format!("http://127.0.0.1:{port}/jwks")),
                "{name}: {body}"
            );
        }
        assert_eq!(state.count.load(Ordering::SeqCst), 1, "{name}");
        providers.push(provider);
    }

    for provider in providers {
        let res = http
            .delete(format!("{}/providers/{}", backend, provider.id))
            .headers(admin.clone())
            .send()
            .await?;
        expect_status!(res, 200);
    }
    delete_test_client(&test_client.id).await?;
    delete_user(&admin, &email).await?;

    Ok(())
}

/// The state shared between the mock JWKS server thread and the test: the served key set, the
/// request counter for the single-flight assertions, and the fail mode for the outage gating.
struct MockJwks {
    body: String,
    count: AtomicU64,
    fail: AtomicBool,
}

impl MockJwks {
    fn new(body: String) -> Self {
        Self {
            body,
            count: AtomicU64::new(0),
            fail: AtomicBool::new(false),
        }
    }
}

/// Serves the mock JWKS document on a local ephemeral port and returns that port. Port 0 lets the
/// OS pick a free port, so the mock never collides with anything else.
fn serve_mock_jwks(state: Arc<MockJwks>) -> u16 {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        actix_web::rt::System::new().block_on(async {
            let server = HttpServer::new(move || {
                App::new()
                    .app_data(web::Data::new(state.clone()))
                    .route("/jwks", web::get().to(mock_jwks))
            })
            .workers(1)
            .bind(("127.0.0.1", 0))
            .expect("an ephemeral port for the mock JWKS server");
            let port = server
                .addrs()
                .first()
                .expect("the bound mock JWKS server address")
                .port();
            tx.send(port).expect("the test to wait for the mock port");
            server.run().await.expect("the mock JWKS server to start");
        });
    });

    rx.recv_timeout(Duration::from_secs(5))
        .expect("the mock JWKS server to start")
}

async fn mock_jwks(state: web::Data<Arc<MockJwks>>) -> HttpResponse {
    state.count.fetch_add(1, Ordering::SeqCst);
    if state.fail.load(Ordering::SeqCst) {
        return HttpResponse::InternalServerError().finish();
    }
    HttpResponse::Ok()
        .content_type("application/json")
        .body(state.body.clone())
}

fn ed25519_key_pair(kid: String) -> JwkKeyPair {
    JwkKeyPair {
        kid,
        typ: JwkKeyPairAlg::EdDSA,
        bytes: KeyPair::generate().sk.to_der(),
    }
}

struct TestProvider {
    id: String,
    issuer: String,
}

/// Creates a provider with its JWKS on the mock server at `port`. The issuer only needs to be
/// unique and stored - `AuthProvider::create` never validates it live, so seeding works offline
/// against the mock alone.
async fn create_provider(
    http: &reqwest::Client,
    admin: &HeaderMap,
    port: u16,
    client_id: &str,
) -> Result<TestProvider, Box<dyn Error>> {
    let base = format!("http://127.0.0.1:{port}");
    let issuer = format!("{}/{}", base, new_store_id());
    let res = http
        .post(format!("{}/providers/create", get_backend_url()))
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
            "client_id": client_id,
            "scope": "openid",
        }))
        .send()
        .await?;
    let id = expect_status!(res, 200).json::<serde_json::Value>().await?["id"]
        .as_str()
        .expect("the provider id")
        .to_string();
    Ok(TestProvider { id, issuer })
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
