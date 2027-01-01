//! Sign in with Apple against a mock, which validates the signed client secret and returns the
//! claims a test has put into the `code`, as a signed `id_token`.

use crate::common::{
    USER_PASSWORD, UpstreamLogin, create_login_user, delete_user, get_auth_headers, get_backend_url,
};
use crate::{expect_status, expect_status_json};
use actix_web::{App, HttpRequest, HttpResponse, HttpServer, web};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};
use jiff::Timestamp;
use pretty_assertions::assert_eq;
use rauthy_common::utils::{
    base64_encode, base64_url_no_pad_decode, base64_url_no_pad_encode, new_store_id,
};
use rauthy_data::entity::jwk::{JWKS, JWKSPublicKey, JwkKeyPair, JwkKeyPairAlg};
use reqwest::header::{self, HeaderMap};
use reqwest::redirect::Policy;
use reqwest::{Response, StatusCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::error::Error;
use std::net::TcpListener;
use std::sync::LazyLock;

const TEAM_ID: &str = "TEAM123456";
const KEY_ID: &str = "KEY1234567";

/// The `.p8` key of the provider
static CLIENT_KEY: LazyLock<EcdsaKeyPair> =
    LazyLock::new(|| EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap());
static KID: LazyLock<String> = LazyLock::new(new_store_id);
/// The first key signs and is published, the second one is unknown to the JWKS.
static ID_TOKEN_KEYS: LazyLock<[JwkKeyPair; 2]> = LazyLock::new(|| {
    [(); 2].map(|()| JwkKeyPair {
        // the backend caches the published key by its `kid`
        kid: KID.clone(),
        typ: JwkKeyPairAlg::RS256,
        bytes: aws_lc_rs::rsa::KeyPair::generate(KeySize::Rsa2048)
            .and_then(|key| key.as_der().map(|der| der.as_ref().to_vec()))
            .unwrap(),
    })
});

#[tokio::test]
async fn test_apple_provider_config() -> Result<(), Box<dyn Error>> {
    let apple = Apple::new(false).await?;

    // the key is write-only
    let body = apple.list().await?.to_string();
    assert!(body.contains(KEY_ID));
    assert!(!body.contains("PRIVATE KEY"));
    // the endpoints come from the OpenID configuration
    assert!(!body.contains("ignored"));

    // an update without the key keeps it, as long as the Key ID is the same
    let mut payload = apple.payload.clone();
    payload["apple"] = json!({ "team_id": TEAM_ID, "key_id": KEY_ID });
    expect_status!(apple.update(&payload).await?, 200);
    let claims = apple.claims("config");
    expect_status!(apple.login(&claims).await?, 202);

    payload["apple"]["key_id"] = "KEY7654321".into();
    expect_status!(apple.update(&payload).await?, 400);
    payload["apple"]["private_key"] = "not a key".into();
    expect_status!(apple.update(&payload).await?, 400);
    payload["apple"] = Value::Null;
    payload["use_pkce"] = true.into();
    expect_status!(apple.update(&payload).await?, 400);

    // user ids are only valid for one team, so it is fixed as long as users are linked
    let mut payload = apple.payload.clone();
    payload["apple"]["team_id"] = "TEAM654321".into();
    expect_status!(apple.update(&payload).await?, 400);
    apple.delete_user(&claims).await?;
    expect_status!(apple.update(&payload).await?, 200);

    apple.delete().await
}

#[tokio::test]
async fn test_apple_login() -> Result<(), Box<dyn Error>> {
    let apple = Apple::new(false).await?;
    let mut claims = apple.claims("login");
    let email = claims["email"].as_str().unwrap().to_string();

    // the name is only sent with the first login
    let user = json!({ "name": { "firstName": "Maria", "lastName": "Ruiz" } });
    let login = apple.start().await?;
    let ticket = apple.form_post(&login, &claims, Some(&user)).await?;
    expect_status!(login.callback(&apple.http, &ticket).await?, 202);
    let created = apple.user(&email).await?.expect("the new user");
    assert_eq!(created["given_name"], "Maria");
    assert_eq!(created["family_name"], "Ruiz");
    assert_eq!(created["email_verified"], true);

    // later logins may come without the email, and an unverified one is not taken over
    for (email, verified) in [
        (Value::Null, Value::Null),
        ("".into(), true.into()),
        ("other@localhost".into(), "false".into()),
    ] {
        claims["email"] = email;
        claims["email_verified"] = verified;
        expect_status!(apple.login(&claims).await?, 202);
    }
    let user = apple.user(&email).await?.expect("the same user");
    assert_eq!(user["id"], created["id"]);
    assert_eq!(user["given_name"], "Maria");
    assert_eq!(user["family_name"], "Ruiz");
    assert_eq!(user["email_verified"], true);

    // a verified one is
    let relay = format!("{}@privaterelay.appleid.com", new_store_id().to_lowercase());
    claims["email"] = relay.as_str().into();
    claims["email_verified"] = true.into();
    expect_status!(apple.login(&claims).await?, 202);
    let user = apple.user(&relay).await?.expect("the same user");
    assert_eq!(user["id"], created["id"]);

    // an unknown user needs an email
    claims["sub"] = new_store_id().into();
    claims["email"] = Value::Null;
    expect_status!(apple.login(&claims).await?, 400);

    delete_user(&apple.admin, &relay).await?;
    apple.delete().await
}

#[tokio::test]
async fn test_apple_invalid_id_token() -> Result<(), Box<dyn Error>> {
    let apple = Apple::new(false).await?;
    let valid = apple.claims("invalid");

    for (key, value) in [
        ("iss", "https://evil.example".into()),
        ("aud", "com.example.other".into()),
        ("exp", (Timestamp::now().as_second() - 10).into()),
        ("nonce", "other".into()),
        ("nonce", Value::Null),
        ("sub", "".into()),
        ("mock_bad_signature", true.into()),
    ] {
        let mut claims = valid.clone();
        claims[key] = value;
        let res = apple.login(&claims).await?;
        assert!(!res.status().is_success(), "`{key}` must be validated");
        assert!(
            apple
                .user(valid["email"].as_str().unwrap())
                .await?
                .is_none()
        );
    }

    apple.delete().await
}

#[tokio::test]
async fn test_apple_form_post() -> Result<(), Box<dyn Error>> {
    let apple = Apple::new(false).await?;
    let claims = apple.claims("form-post");
    let post = async |form: &[(&str, &str)]| {
        apple
            .http
            .post(format!("{}/providers/form_post", apple.backend))
            .form(form)
            .send()
            .await
    };
    let location = |res: &Response| {
        res.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_string()
    };

    // unknown logins and malformed responses
    let state = "a".repeat(32);
    let res = expect_status!(post(&[("state", &state), ("code", "code")]).await?, 303);
    assert!(location(&res).ends_with("?error=callback_expired"));
    for form in [
        &[("state", "short"), ("code", "code")],
        &[("state", state.as_str()), ("error", "<script>")],
        &[("state", state.as_str()), ("code", "")],
    ] {
        expect_status!(post(form).await?, 400);
    }

    // only the first response counts, also when it is an error
    let login = apple.start().await?;
    let form = [("state", login.state.as_str()), ("error", "user_cancelled")];
    assert!(location(&post(&form).await?).ends_with("?error=user_cancelled"));
    let form = [("state", login.state.as_str()), ("code", "code")];
    assert!(location(&post(&form).await?).ends_with("?error=callback_expired"));

    // the browser never gets the code, and a wrong ticket fails the login
    let login = apple.start().await?;
    let ticket = apple.form_post(&login, &claims, None).await?;
    assert_eq!(ticket.len(), 32);
    expect_status!(login.callback(&apple.http, "wrong").await?, 401);
    expect_status!(login.callback(&apple.http, &ticket).await?, 404);

    apple.delete().await
}

/// An existing account is only linked if Apple says that the email is verified.
#[tokio::test]
async fn test_apple_auto_link() -> Result<(), Box<dyn Error>> {
    let apple = Apple::new(true).await?;
    let mut claims = apple.claims("auto-link");
    let email = claims["email"].as_str().unwrap().to_string();
    create_login_user(&apple.http, &apple.admin, &email, "Local", USER_PASSWORD).await?;

    claims["email_verified"] = "false".into();
    expect_status!(apple.login(&claims).await?, 403);
    claims["email_verified"] = "true".into();
    expect_status!(apple.login(&claims).await?, 202);
    let user = apple.user(&email).await?.expect("the linked user");
    assert_eq!(user["federations"][0]["federation_uid"], claims["sub"]);

    delete_user(&apple.admin, &email).await?;
    apple.delete().await
}

/// An Apple provider that points to the mock
struct Apple {
    http: reqwest::Client,
    admin: HeaderMap,
    backend: String,
    payload: Value,
    id: String,
}

impl Apple {
    async fn new(auto_link: bool) -> Result<Self, Box<dyn Error>> {
        let base = serve_mock_apple()?;
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()?;
        let admin = get_auth_headers().await?;
        let backend = get_backend_url();
        let suffix = new_store_id();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64_encode(CLIENT_KEY.to_pkcs8v1()?.as_ref())
        );
        let payload = json!({
            "name": format!("Apple Test {suffix}"),
            "typ": "apple",
            "enabled": true,
            "issuer": format!("{base}/{suffix}"),
            "authorization_endpoint": "http://localhost:1/ignored",
            "token_endpoint": "http://localhost:1/ignored",
            "use_pkce": false,
            "client_secret_basic": false,
            "client_secret_post": true,
            "auto_onboarding": true,
            "auto_link": auto_link,
            "hide_login": false,
            "client_id": "com.example.web",
            "apple": { "team_id": TEAM_ID, "key_id": KEY_ID, "private_key": pem },
            "scope": "name email",
        });

        let res = http
            .post(format!("{backend}/providers/create"))
            .headers(admin.clone())
            .json(&payload)
            .send()
            .await?;
        let provider = expect_status_json!(res, 200, Value);
        Ok(Self {
            http,
            admin,
            backend,
            payload,
            id: provider["id"].as_str().unwrap().to_string(),
        })
    }

    async fn update(&self, payload: &Value) -> reqwest::Result<Response> {
        self.http
            .put(format!("{}/providers/{}", self.backend, self.id))
            .headers(self.admin.clone())
            .json(payload)
            .send()
            .await
    }

    async fn list(&self) -> Result<Value, Box<dyn Error>> {
        let res = self
            .http
            .post(format!("{}/providers", self.backend))
            .headers(self.admin.clone())
            .send()
            .await?;
        Ok(expect_status_json!(res, 200, Value))
    }

    async fn delete(self) -> Result<(), Box<dyn Error>> {
        let res = self
            .http
            .delete(format!("{}/providers/{}", self.backend, self.id))
            .headers(self.admin)
            .send()
            .await?;
        expect_status!(res, 200);
        Ok(())
    }

    async fn user(&self, email: &str) -> Result<Option<Value>, Box<dyn Error>> {
        let res = self
            .http
            .get(format!("{}/users/email/{}", self.backend, email))
            .headers(self.admin.clone())
            .send()
            .await?;
        if res.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        Ok(Some(expect_status_json!(res, 200, Value)))
    }

    async fn delete_user(&self, claims: &Value) -> Result<(), Box<dyn Error>> {
        delete_user(&self.admin, claims["email"].as_str().unwrap()).await
    }

    /// The claims for a new user. The `nonce` is added for each login, unless a test sets it.
    fn claims(&self, name: &str) -> Value {
        let sub = new_store_id();
        json!({
            "iss": self.payload["issuer"],
            "aud": self.payload["client_id"],
            "exp": Timestamp::now().as_second() + 300,
            "email": format!("apple-{}-{}@localhost", name, sub.to_lowercase()),
            "email_verified": "true",
            "sub": sub,
        })
    }

    async fn login(&self, claims: &Value) -> Result<Response, Box<dyn Error>> {
        let login = self.start().await?;
        let ticket = self.form_post(&login, claims, None).await?;
        Ok(login.callback(&self.http, &ticket).await?)
    }

    async fn start(&self) -> Result<UpstreamLogin, Box<dyn Error>> {
        UpstreamLogin::start(&self.http, &self.id).await
    }

    /// Sends the cross-site response of Apple without any cookies and returns the ticket.
    async fn form_post(
        &self,
        login: &UpstreamLogin,
        claims: &Value,
        user: Option<&Value>,
    ) -> Result<String, Box<dyn Error>> {
        let params = login.location.query_pairs().collect::<HashMap<_, _>>();
        assert_eq!(params["response_mode"], "form_post");
        assert_eq!(params["scope"], "name email");
        assert!(params["redirect_uri"].ends_with("/auth/v1/providers/form_post"));

        let mut claims = claims.clone();
        if claims.get("nonce").is_none() {
            claims["nonce"] = params["nonce"].as_ref().into();
        }
        let mut form = vec![
            ("state", login.state.clone()),
            (
                "code",
                base64_url_no_pad_encode(claims.to_string().as_bytes()),
            ),
        ];
        if let Some(user) = user {
            form.push(("user", user.to_string()));
        }

        let res = self
            .http
            .post(format!("{}/providers/form_post", self.backend))
            .header(header::ORIGIN, "https://appleid.apple.com")
            .header("sec-fetch-site", "cross-site")
            .form(&form)
            .send()
            .await?;
        let res = expect_status!(res, 303);
        let location = res.headers()[header::LOCATION].to_str()?;
        let (_, ticket) = location.split_once("&code=").ok_or("no ticket")?;
        Ok(ticket.to_string())
    }
}

/// Starts the mock on a free port and returns its base URL.
fn serve_mock_apple() -> Result<String, Box<dyn Error>> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    std::thread::spawn(move || {
        actix_web::rt::System::new().block_on(async {
            HttpServer::new(|| {
                App::new()
                    .route(
                        "/{suffix}/.well-known/openid-configuration",
                        web::get().to(mock_well_known),
                    )
                    .route("/token", web::post().to(mock_token))
                    .route("/keys", web::get().to(mock_keys))
            })
            .workers(1)
            .listen(listener)
            .expect("the mock to listen")
            .run()
            .await
        })
    });
    Ok(format!("http://{addr}"))
}

async fn mock_well_known(req: HttpRequest, suffix: web::Path<String>) -> HttpResponse {
    let base = format!("http://{}", req.connection_info().host());
    HttpResponse::Ok().json(json!({
        "issuer": format!("{base}/{suffix}"),
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "jwks_uri": format!("{base}/keys"),
        "scopes_supported": ["openid", "email", "name"],
        "token_endpoint_auth_methods_supported": ["client_secret_post"],
    }))
}

async fn mock_keys() -> HttpResponse {
    let key = JWKSPublicKey::from_key_pair(&ID_TOKEN_KEYS[0]).unwrap();
    HttpResponse::Ok().json(JWKS { keys: vec![key] })
}

async fn mock_token(form: web::Form<HashMap<String, String>>) -> HttpResponse {
    if !is_client_secret_valid(&form["client_secret"]) {
        return HttpResponse::BadRequest().json(json!({ "error": "invalid_client" }));
    }

    let claims = &form["code"];
    let bytes = base64_url_no_pad_decode(claims).unwrap();
    let options = serde_json::from_slice::<Value>(&bytes).unwrap();
    let alg = options["mock_alg"].as_str().unwrap_or("RS256");
    let header = json!({ "alg": alg, "kid": *KID });
    let header = base64_url_no_pad_encode(header.to_string().as_bytes());
    let input = format!("{header}.{claims}");
    let signature = ID_TOKEN_KEYS[usize::from(options["mock_bad_signature"] == true)]
        .sign(input.as_bytes())
        .unwrap();

    let signature = base64_url_no_pad_encode(&signature);

    HttpResponse::Ok().json(json!({ "id_token": format!("{input}.{signature}") }))
}

fn is_client_secret_valid(secret: &str) -> bool {
    let (input, signature) = secret.rsplit_once('.').unwrap();
    let (header, claims) = input.split_once('.').unwrap();
    let json = |part: &str| {
        serde_json::from_slice::<Value>(&base64_url_no_pad_decode(part).unwrap()).unwrap()
    };
    let (header, claims) = (json(header), json(claims));

    header == json!({ "alg": "ES256", "kid": KEY_ID })
        && claims["iss"] == TEAM_ID
        && claims["sub"] == "com.example.web"
        && claims["aud"] == "https://appleid.apple.com"
        && claims["exp"].as_i64() > Some(Timestamp::now().as_second())
        && UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, CLIENT_KEY.public_key().as_ref())
            .verify(
                input.as_bytes(),
                &base64_url_no_pad_decode(signature).unwrap(),
            )
            .is_ok()
}
