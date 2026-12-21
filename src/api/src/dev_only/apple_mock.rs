//! Fake Sign in with Apple for the integration tests and for local development, served by
//! rauthy's own dev endpoints.
//!
//! It behaves like Apple where a login depends on it: the authorization response is a
//! `form_post`, the token endpoint validates the ES256 client secret for real, authorization
//! codes are single-use and bound to the client, redirect URI and nonce they were issued for,
//! and the `id_token` is signed with RS256 and published through a JWKS. A scenario picks the
//! user Apple reports, or one specific way in which the response is wrong.

use actix_web::HttpResponse;
use actix_web::http::header::{ACCEPT, CONTENT_TYPE, HeaderMap, LOCATION};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair,
    UnparsedPublicKey,
};
use chrono::Utc;
use dashmap::DashMap;
use rauthy_common::constants::{APPLE_ISSUER, APPLE_MOCK_PATH_ISSUER, APPLE_MOCK_PATH_TOKEN};
use rauthy_common::utils::{
    base64_decode, base64_url_no_pad_decode, base64_url_no_pad_encode, get_rand,
};
use rauthy_data::entity::jwk::{JWKS, JWKSPublicKey, JwkKeyPair, JwkKeyPairAlg};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// The credentials an Apple provider must be configured with to pass the fake token endpoint.
pub const MOCK_TEAM_ID: &str = "MOCKTEAM01";
pub const MOCK_KEY_ID: &str = "MOCKKEY001";
pub const MOCK_PRIVATE_KEY: &str = include_str!("apple_mock_key.p8");
/// A second valid key, for tests that replace the key of a provider.
pub const MOCK_KEY_ID_2: &str = "MOCKKEY002";
pub const MOCK_PRIVATE_KEY_2: &str = include_str!("apple_mock_key_2.p8");

/// The user the fake Apple reports when a request names no other.
pub const MOCK_SUB: &str = "001999.mock0000000000000000000000.0001";
pub const MOCK_EMAIL: &str = "apple-mock@localhost";
pub const MOCK_FIRST_NAME: &str = "Mock";
pub const MOCK_LAST_NAME: &str = "User";

/// The `kid`s of the `id_token` signing keys. `keys` serves A and B. `keys_alt` serves another
/// key under the `kid` of A, plus one that exists nowhere else.
pub const MOCK_JWK_KID_A: &str = "mock-a";
pub const MOCK_JWK_KID_B: &str = "mock-b";
pub const MOCK_JWK_KID_ALT_ONLY: &str = "mock-alt-only";

/// Apple refuses a client secret that is valid for longer than this many seconds (six months).
const CLIENT_SECRET_MAX_LIFETIME_SECS: i64 = 15_777_000;

/// The issued authorization codes, removed on first use.
static CODES: LazyLock<DashMap<String, MockCode>> = LazyLock::new(DashMap::default);
/// The `id_token` signing keys, generated once per process.
static KEYS: LazyLock<MockKeys> = LazyLock::new(MockKeys::generate);

struct MockKeys {
    a: JwkKeyPair,
    b: JwkKeyPair,
    /// Carries the `kid` of `a`, but is another key.
    alt: JwkKeyPair,
    alt_only: JwkKeyPair,
}

impl MockKeys {
    fn generate() -> Self {
        let key = |kid: &str| {
            let pkcs8 = aws_lc_rs::rsa::KeyPair::generate(KeySize::Rsa2048)
                .expect("an RSA key for the fake Apple to be generated")
                .as_der()
                .expect("the RSA key of the fake Apple to be serialized")
                .as_ref()
                .to_vec();
            JwkKeyPair {
                kid: kid.to_string(),
                typ: JwkKeyPairAlg::RS256,
                bytes: pkcs8,
            }
        };
        Self {
            a: key(MOCK_JWK_KID_A),
            b: key(MOCK_JWK_KID_B),
            alt: key(MOCK_JWK_KID_A),
            alt_only: key(MOCK_JWK_KID_ALT_ONLY),
        }
    }
}

/// The two key sets of the fake Apple.
#[derive(Debug, Clone, Copy)]
pub enum MockKeySet {
    /// What an Apple provider that points at the fake Apple uses.
    Main,
    /// Reuses a `kid` of the main set for another key.
    Alt,
}

/// What the fake Apple does for one login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    /// First consent: the browser gets the name, `email_verified` is the string `"true"`.
    First,
    /// A returning user: no name, `email_verified` is the boolean `true`.
    Returning,
    /// A managed account without an email: the `email` claim is empty.
    NoEmail,
    /// The address is flagged as a private relay address.
    Relay,
    Unverified,
    /// No `email_verified` claim at all.
    NoVerified,
    /// `email_verified` is neither a boolean nor a boolean string.
    InvalidVerified,
    /// The user cancelled: the response carries an `error` instead of a `code`.
    Cancel,
    /// Signed with a key that is not the one published under its `kid`.
    BadSignature,
    BadAlg,
    UnknownKid,
    BadIssuer,
    BadAudience,
    BadNonce,
    NoNonce,
    Expired,
    NoSub,
    NoIdToken,
    /// The `id_token` is not a JWT at all: it has two parts instead of three.
    MalformedIdToken,
    /// Signed with the second published key.
    KeyB,
    /// The token endpoint answers with a redirect, which would only succeed when followed.
    TokenRedirect,
}

impl Scenario {
    fn parse(value: &str) -> Result<Self, ErrorResponse> {
        let slf = match value {
            "first" => Self::First,
            "returning" => Self::Returning,
            "no_email" => Self::NoEmail,
            "relay" => Self::Relay,
            "unverified" => Self::Unverified,
            "no_verified" => Self::NoVerified,
            "invalid_verified" => Self::InvalidVerified,
            "cancel" => Self::Cancel,
            "bad_signature" => Self::BadSignature,
            "bad_alg" => Self::BadAlg,
            "unknown_kid" => Self::UnknownKid,
            "bad_issuer" => Self::BadIssuer,
            "bad_audience" => Self::BadAudience,
            "bad_nonce" => Self::BadNonce,
            "no_nonce" => Self::NoNonce,
            "expired" => Self::Expired,
            "no_sub" => Self::NoSub,
            "no_id_token" => Self::NoIdToken,
            "malformed_id_token" => Self::MalformedIdToken,
            "key_b" => Self::KeyB,
            "token_redirect" => Self::TokenRedirect,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "unknown scenario of the fake Apple",
                ));
            }
        };
        Ok(slf)
    }
}

/// One issued authorization code with everything it is bound to.
struct MockCode {
    client_id: String,
    redirect_uri: String,
    nonce: String,
    scenario: Scenario,
    sub: String,
    email: String,
}

/// The authorization request, plus the parameters that pick what the fake Apple answers.
#[derive(Deserialize)]
pub struct AppleAuthorizeQuery {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    response_mode: Option<String>,
    state: String,
    nonce: Option<String>,

    /// The scenario, `first` when absent. Only used for a JSON response.
    mock: Option<String>,
    sub: Option<String>,
    email: Option<String>,
    /// When neither name part is given, both get their default.
    first_name: Option<String>,
    last_name: Option<String>,
}

#[derive(Deserialize)]
pub struct AppleTokenForm {
    client_id: String,
    client_secret: String,
    code: String,
    grant_type: String,
    redirect_uri: String,
}

/// Dev-only: the fake authorization endpoint.
///
/// A browser gets a page with one form per scenario, which posts the authorization response to
/// the redirect URI, exactly like Apple's `form_post`. A request that accepts JSON gets the
/// action and fields of the form for the scenario in `mock` instead, so a test can post them.
pub fn get_apple_authorize(
    query: &AppleAuthorizeQuery,
    headers: &HeaderMap,
) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    if query.response_type != "code"
        || query.response_mode.as_deref() != Some("form_post")
        || query.nonce.as_deref().is_none_or(str::is_empty)
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "the fake Apple needs response_type=code, response_mode=form_post and a nonce",
        ));
    }

    let wants_json = headers
        .get(ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if wants_json {
        let scenario = Scenario::parse(query.mock.as_deref().unwrap_or("first"))?;
        let fields = form_fields(query, scenario)
            .into_iter()
            .map(|(key, value)| (key.to_string(), Value::String(value)))
            .collect::<serde_json::Map<_, _>>();
        return Ok(HttpResponse::Ok().json(json!({
            "action": query.redirect_uri,
            "fields": fields,
        })));
    }

    let mut html = String::with_capacity(2048);
    html.push_str(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
        <title>Fake Apple (dev only)</title></head><body>\
        <h1>Fake Apple</h1>\
        <p>This page only exists in a debug build with dev mode enabled.</p>",
    );
    for (scenario, label) in [
        (Scenario::First, "First consent: name and email"),
        (Scenario::Returning, "Returning user: email, no name"),
        (Scenario::NoEmail, "Account without an email"),
        (Scenario::Relay, "Hide My Email"),
        (Scenario::Cancel, "Cancel"),
    ] {
        html.push_str("<form method=\"post\" action=\"");
        html.push_str(&html_attr(&query.redirect_uri));
        html.push_str("\">");
        for (key, value) in form_fields(query, scenario) {
            html.push_str("<input type=\"hidden\" name=\"");
            html.push_str(key);
            html.push_str("\" value=\"");
            html.push_str(&html_attr(&value));
            html.push_str("\">");
        }
        html.push_str("<p><button type=\"submit\">");
        html.push_str(label);
        html.push_str("</button></p></form>");
    }
    html.push_str("</body></html>");

    Ok(HttpResponse::Ok()
        .insert_header((CONTENT_TYPE, "text/html; charset=utf-8"))
        .body(html))
}

/// Dev-only: the fake token endpoint.
pub fn post_apple_token(form: &AppleTokenForm) -> Result<HttpResponse, ErrorResponse> {
    let config = RauthyConfig::get();
    if !config.vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let error = |code: &str| Ok(HttpResponse::BadRequest().json(json!({ "error": code })));

    let Some((_, mut code)) = CODES.remove(&form.code) else {
        return error("invalid_grant");
    };
    if form.grant_type != "authorization_code"
        || code.client_id != form.client_id
        || code.redirect_uri != form.redirect_uri
    {
        return error("invalid_grant");
    }
    if !is_client_secret_valid(&form.client_secret, &form.client_id) {
        return error("invalid_client");
    }

    match code.scenario {
        Scenario::TokenRedirect => {
            // The code stays valid for exactly one more request, so a client that follows the
            // redirect would log in. A client that does not sees nothing but this response.
            code.scenario = Scenario::Returning;
            CODES.insert(form.code.clone(), code);
            return Ok(HttpResponse::TemporaryRedirect()
                .insert_header((
                    LOCATION,
                    format!("{}{APPLE_MOCK_PATH_TOKEN}", config.pub_url_with_scheme),
                ))
                .finish());
        }
        Scenario::NoIdToken => {
            return Ok(HttpResponse::Ok().json(json!({
                "access_token": get_rand(32),
                "token_type": "Bearer",
                "expires_in": 3600,
            })));
        }
        Scenario::MalformedIdToken => {
            return Ok(HttpResponse::Ok().json(json!({
                "access_token": get_rand(32),
                "token_type": "Bearer",
                "expires_in": 3600,
                "id_token": "not-a-jwt.at-all",
            })));
        }
        _ => {}
    }

    Ok(HttpResponse::Ok().json(json!({
        "access_token": get_rand(32),
        "token_type": "Bearer",
        "expires_in": 3600,
        "refresh_token": get_rand(32),
        "id_token": id_token(&code)?,
    })))
}

/// Dev-only: the JWKS of the `id_token` signing keys.
pub fn get_apple_keys(set: MockKeySet) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.dev.dev_mode {
        return Ok(HttpResponse::NotFound().finish());
    }

    let key_pairs = match set {
        MockKeySet::Main => [&KEYS.a, &KEYS.b],
        MockKeySet::Alt => [&KEYS.alt, &KEYS.alt_only],
    };
    let keys = key_pairs
        .into_iter()
        .map(JWKSPublicKey::from_key_pair)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(HttpResponse::Ok().json(JWKS { keys }))
}

/// The fields of the `form_post` the fake Apple makes the browser send. Issues the
/// authorization code for it.
fn form_fields(query: &AppleAuthorizeQuery, scenario: Scenario) -> Vec<(&'static str, String)> {
    if scenario == Scenario::Cancel {
        return vec![
            ("state", query.state.clone()),
            ("error", "user_cancelled_authorize".to_string()),
        ];
    }

    let email = query.email.as_deref().unwrap_or(MOCK_EMAIL);
    let code = get_rand(32);
    CODES.insert(
        code.clone(),
        MockCode {
            client_id: query.client_id.clone(),
            redirect_uri: query.redirect_uri.clone(),
            nonce: query.nonce.clone().unwrap_or_default(),
            scenario,
            sub: query.sub.as_deref().unwrap_or(MOCK_SUB).to_string(),
            email: email.to_string(),
        },
    );

    let mut fields = vec![("state", query.state.clone()), ("code", code)];
    if scenario == Scenario::First {
        let (first_name, last_name) = match (&query.first_name, &query.last_name) {
            (None, None) => (Some(MOCK_FIRST_NAME), Some(MOCK_LAST_NAME)),
            (first_name, last_name) => (first_name.as_deref(), last_name.as_deref()),
        };
        let mut name = serde_json::Map::new();
        if let Some(first_name) = first_name {
            name.insert("firstName".to_string(), Value::from(first_name));
        }
        if let Some(last_name) = last_name {
            name.insert("lastName".to_string(), Value::from(last_name));
        }
        fields.push(("user", json!({ "name": name, "email": email }).to_string()));
    }
    fields
}

/// The signed `id_token` for an authorization code, bent in the one way its scenario asks for.
fn id_token(code: &MockCode) -> Result<String, ErrorResponse> {
    let scenario = code.scenario;
    let now = Utc::now().timestamp();

    let mut claims = serde_json::Map::new();
    let issuer = if scenario == Scenario::BadIssuer {
        "https://evil.example".to_string()
    } else {
        format!(
            "{}{APPLE_MOCK_PATH_ISSUER}",
            RauthyConfig::get().pub_url_with_scheme
        )
    };
    claims.insert("iss".to_string(), Value::from(issuer));
    let audience = if scenario == Scenario::BadAudience {
        "com.other.client"
    } else {
        code.client_id.as_str()
    };
    claims.insert("aud".to_string(), Value::from(audience));
    claims.insert("iat".to_string(), Value::from(now));
    let exp = if scenario == Scenario::Expired {
        now - 60
    } else {
        now + 600
    };
    claims.insert("exp".to_string(), Value::from(exp));
    if scenario != Scenario::NoSub {
        claims.insert("sub".to_string(), Value::from(code.sub.as_str()));
    }
    match scenario {
        Scenario::NoNonce => {}
        Scenario::BadNonce => {
            claims.insert("nonce".to_string(), Value::from("not-the-nonce"));
        }
        _ => {
            claims.insert("nonce".to_string(), Value::from(code.nonce.as_str()));
        }
    }
    claims.insert("nonce_supported".to_string(), Value::from(true));
    let email = if scenario == Scenario::NoEmail {
        ""
    } else {
        code.email.as_str()
    };
    claims.insert("email".to_string(), Value::from(email));
    match scenario {
        Scenario::NoVerified => {}
        Scenario::Unverified => {
            claims.insert("email_verified".to_string(), Value::from(false));
        }
        Scenario::InvalidVerified => {
            claims.insert("email_verified".to_string(), Value::from("yes"));
        }
        // Apple documents both forms, so both are covered.
        Scenario::First => {
            claims.insert("email_verified".to_string(), Value::from("true"));
        }
        _ => {
            claims.insert("email_verified".to_string(), Value::from(true));
        }
    }
    let is_private_email = if scenario == Scenario::Relay {
        "true"
    } else {
        "false"
    };
    claims.insert(
        "is_private_email".to_string(),
        Value::from(is_private_email),
    );

    let (key, kid) = match scenario {
        Scenario::KeyB => (&KEYS.b, MOCK_JWK_KID_B),
        Scenario::BadSignature => (&KEYS.alt, MOCK_JWK_KID_A),
        Scenario::UnknownKid => (&KEYS.a, "mock-unknown"),
        _ => (&KEYS.a, MOCK_JWK_KID_A),
    };
    let alg = if scenario == Scenario::BadAlg {
        "HS256"
    } else {
        "RS256"
    };
    let signing_input = format!(
        "{}.{}",
        base64_url_no_pad_encode(json!({ "alg": alg, "kid": kid }).to_string().as_bytes()),
        base64_url_no_pad_encode(Value::Object(claims).to_string().as_bytes()),
    );
    let signature = key.sign(signing_input.as_bytes())?;

    Ok(format!(
        "{signing_input}.{}",
        base64_url_no_pad_encode(&signature)
    ))
}

/// Validates a client secret like Apple does: an ES256 JWT of the Team ID for this client,
/// signed with one of the two known keys and valid for six months at most.
fn is_client_secret_valid(client_secret: &str, client_id: &str) -> bool {
    let mut parts = client_secret.split('.');
    let (Some(header_b64), Some(claims_b64), Some(signature_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let decode = |b64: &str| {
        base64_url_no_pad_decode(b64)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    };
    let (Some(header), Some(claims)) = (decode(header_b64), decode(claims_b64)) else {
        return false;
    };

    let pem = match header["kid"].as_str() {
        Some(MOCK_KEY_ID) => MOCK_PRIVATE_KEY,
        Some(MOCK_KEY_ID_2) => MOCK_PRIVATE_KEY_2,
        _ => return false,
    };
    let now = Utc::now().timestamp();
    let exp = claims["exp"].as_i64().unwrap_or_default();
    if header["alg"] != "ES256"
        || claims["iss"] != MOCK_TEAM_ID
        || claims["sub"] != client_id
        || claims["aud"] != APPLE_ISSUER
        || exp <= now
        || exp > now + CLIENT_SECRET_MAX_LIFETIME_SECS
    {
        return false;
    }

    // The body of a PKCS#8 PEM is the base64 of its DER.
    let der_b64 = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<String>();
    let Ok(der) = base64_decode(&der_b64) else {
        return false;
    };
    let Ok(key) = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der) else {
        return false;
    };
    let Ok(signature) = base64_url_no_pad_decode(signature_b64) else {
        return false;
    };
    let signing_input = format!("{header_b64}.{claims_b64}");
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, key.public_key().as_ref())
        .verify(signing_input.as_bytes(), &signature)
        .is_ok()
}

/// Escapes a value for an HTML attribute in double quotes.
fn html_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
