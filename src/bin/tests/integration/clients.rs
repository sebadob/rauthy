use crate::common::{
    CLIENT_SECRET, TestUser, USER_PASSWORD, create_client, delete_client, get_auth_headers,
    get_backend_url, get_client, put_client, session_headers_with, update_request,
};
use crate::{expect_status, expect_status_json};
use pretty_assertions::{assert_eq, assert_ne};
use rauthy_api_types::clients::{
    ClientResponse, ClientSecretRequest, ClientSecretResponse, NewClientRequest,
    UpdateClientRequest,
};
use rauthy_api_types::groups::GroupRequest;
use rauthy_api_types::oidc::{GrantType, JwkKeyPairAlg, TokenRequest};
use rauthy_api_types::users::UpdateUserRequest;
use rauthy_common::constants::APPLICATION_JSON;
use rauthy_common::utils::{base64_url_no_pad_decode, new_store_id};
use rauthy_jwt::claims::JwtAccessClaims;
use rauthy_service::token_set::TokenSet;
use reqwest::header::{self, CONTENT_TYPE, HeaderMap, HeaderValue};
use serde_json::{Value, json};
use std::env;
use std::error::Error;

const BAD_REDIRECT_URIS: [&str; 5] = [
    "http://test.client.io/#/callback",
    "http://test.client.io/callback#",
    "http://test.client.io/callback?code=x",
    "http://test.client.io/callback?foo=bar&iss=x",
    // stored comma-joined, so this would become a second, unchecked redirect URI
    "http://test.client.io/callback?x=,https://evil.example/cb",
];

/// A `#` or `,` is already rejected by the payload validation (`RE_CLIENT_URI`), anything else by
/// `validate_redirect_uri_shape()`.
fn expected_redirect_uri_err(bad_uri: &str) -> &'static str {
    if bad_uri.contains(['#', ',']) {
        "Payload validation error"
    } else {
        "`redirect_uri` must not contain"
    }
}

const BAD_POST_LOGOUT_REDIRECT_URIS: [&str; 4] = [
    "http://test.client.io/#/logout",
    "http://test.client.io/logout?state=x",
    "http://test.client.io/logout?foo=bar&STATE%5B%5D=x",
    // stored comma-joined, so this would become a second, unchecked post-logout redirect URI
    "http://test.client.io/logout?x=,https://evil.example/",
];

const LOGO: &[u8] = include_bytes!("../../../../assets/logo/rauthy_dark_small.png");
const FAVICON: &[u8] = include_bytes!("../../../../assets/logo/rauthy_light_small.png");
const FAVICON_SVG: &[u8] = include_bytes!("../../../../assets/logo/rauthy_light.svg");

fn extract_raw_claims(token: &str) -> Vec<u8> {
    let mut split = token.split('.');
    split.next().unwrap();
    let claims = split.next().unwrap();
    base64_url_no_pad_decode(claims).unwrap()
}

fn image_form(
    bytes: &'static [u8],
    file_name: &'static str,
    mime_type: &'static str,
) -> reqwest::multipart::Form {
    let part = reqwest::multipart::Part::bytes(bytes)
        .file_name(file_name)
        .mime_str(mime_type)
        .unwrap();
    reqwest::multipart::Form::new().part(file_name, part)
}

fn template_value<'a>(html: &'a str, id: &str) -> &'a str {
    let start = format!(r#"<template id="{id}">"#);
    html.split_once(&start)
        .and_then(|(_, rest)| rest.split_once("</template>"))
        .map_or_else(
            || panic!("template {id} missing from HTML"),
            |(value, _)| value,
        )
}

/// GETs the client, overrides `flows_enabled` + `claims`, PUTs it back and returns the
/// response.
async fn put_client_claims(
    auth_headers: &HeaderMap,
    id: &str,
    flows_enabled: Vec<GrantType>,
    claims: Option<Value>,
    claims_at_root: bool,
) -> Result<ClientResponse, Box<dyn Error>> {
    let req = UpdateClientRequest {
        flows_enabled,
        claims,
        claims_at_root,
        allowed_resources: None,
        default_aud: None,
        consent: None,
        ..update_request(get_client(auth_headers, id).await?)
    };
    put_client(&reqwest::Client::new(), auth_headers, id, &req).await
}

#[tokio::test]
async fn test_clients() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    let url = format!("{}/clients", backend_url);
    let res = http.get(&url).headers(auth_headers.clone()).send().await?;
    let res = expect_status!(res, 200);

    let clients = res.json::<Vec<ClientResponse>>().await?;
    let seeded = clients.iter().find(|c| c.id == "rauthy").unwrap();
    println!("{:?}", seeded);
    assert_eq!(seeded.id, "rauthy");
    assert_eq!(seeded.name, Some("Rauthy".to_string()));
    assert_eq!(seeded.enabled, true);
    assert_eq!(seeded.confidential, false);
    assert_eq!(seeded.redirect_uris.len(), 3);
    assert_eq!(seeded.post_logout_redirect_uris, None);
    assert_eq!(
        seeded.allowed_origins,
        Some(vec!["http://localhost:5173".to_string()])
    );
    assert_eq!(seeded.flows_enabled.len(), 1);
    assert_eq!(seeded.access_token_alg, JwkKeyPairAlg::EdDSA);
    assert_eq!(seeded.id_token_alg, JwkKeyPairAlg::EdDSA);
    assert_eq!(seeded.auth_code_lifetime, 10);
    assert_eq!(seeded.access_token_lifetime, 10);
    assert_eq!(seeded.scopes, vec!["openid".to_string()]);
    assert_eq!(seeded.default_scopes, vec!["openid".to_string()]);
    assert_eq!(seeded.challenges.as_ref().unwrap().len(), 1);
    assert_eq!(seeded.client_uri, Some("http://localhost:8081".to_string()));
    assert_eq!(seeded.contacts, Some(vec!["admin@localhost".to_string()]));

    // add a new client
    let id = format!("test_{}", new_store_id());
    let new_client = NewClientRequest {
        id: id.clone(),
        secret: None,
        name: Some("Test Client 123".to_string()),
        confidential: true,
        redirect_uris: vec!["http://test.client.io/callback".to_string()],
        post_logout_redirect_uris: Some(vec!["http://test.client.io/logout".to_string()]),
        consent: None,
    };
    let res = http
        .post(&url)
        .headers(auth_headers.clone())
        .json(&new_client)
        .send()
        .await?;
    let res = expect_status!(res, 200);

    let client = res.json::<ClientResponse>().await?;
    assert_eq!(client.id, new_client.id);
    assert_eq!(client.name, new_client.name);
    assert_eq!(client.confidential, new_client.confidential);
    assert_eq!(client.redirect_uris, new_client.redirect_uris);
    assert_eq!(
        client.post_logout_redirect_uris,
        new_client.post_logout_redirect_uris
    );
    assert_eq!(client.allowed_origins, None);
    // authorization_code should be the only default flow since it is secure
    assert_eq!(
        client.flows_enabled.first().unwrap(),
        &GrantType::AuthorizationCode
    );
    // S256 code challenge by default for better security
    assert_eq!(client.challenges.as_ref().unwrap().first().unwrap(), "S256");

    // a URL-shaped id must be rejected for manually managed (non-ephemeral) clients:
    // these are restricted to `RE_CLIENT_ID_STRICT`, only ephemeral clients may use a URI id.
    let url_id_client = NewClientRequest {
        id: "https://connector.example.com/oauth/client.json".to_string(),
        secret: None,
        name: Some("URL Id Client".to_string()),
        confidential: true,
        redirect_uris: vec!["http://test.client.io/callback".to_string()],
        post_logout_redirect_uris: None,
        consent: None,
    };
    let res = http
        .post(&url)
        .headers(auth_headers.clone())
        .json(&url_id_client)
        .send()
        .await?;
    expect_status!(res, 400);

    // a fragment, a reserved query key or a comma in a redirect_uri is rejected
    for bad_uri in BAD_REDIRECT_URIS {
        let bad_client = NewClientRequest {
            id: "test-bad-redirect".to_string(),
            secret: None,
            name: None,
            confidential: false,
            redirect_uris: vec![bad_uri.to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        };
        let res = http
            .post(&url)
            .headers(auth_headers.clone())
            .json(&bad_client)
            .send()
            .await?;
        let res = expect_status!(res, 400, "{bad_uri}");
        let body = res.text().await?;
        assert!(body.contains(expected_redirect_uri_err(bad_uri)), "{body}");
    }

    // and so is a fragment, a `state` query key or a comma in a post_logout_redirect_uri
    for bad_uri in BAD_POST_LOGOUT_REDIRECT_URIS {
        let bad_client = NewClientRequest {
            id: "test-bad-post-logout-redirect".to_string(),
            secret: None,
            name: None,
            confidential: false,
            redirect_uris: vec!["http://test.client.io/callback".to_string()],
            post_logout_redirect_uris: Some(vec![
                "http://test.client.io/logout".to_string(),
                bad_uri.to_string(),
            ]),
            consent: None,
        };
        let res = http
            .post(&url)
            .headers(auth_headers.clone())
            .json(&bad_client)
            .send()
            .await?;
        let res = expect_status!(res, 400, "{bad_uri}");
        let body = res.text().await?;
        assert!(body.contains(expected_redirect_uri_err(bad_uri)), "{body}");
    }

    // modify the client
    let mut redirect_uris = client.redirect_uris;
    redirect_uris.push("http://test.client.io/callback123".to_string());

    let allowed_origins = Some(vec!["http://origin.test.client.io".to_string()]);

    let mut flows_enabled = client.flows_enabled;
    flows_enabled.push(GrantType::Password);

    let mut update_client = UpdateClientRequest {
        name: None,
        confidential: false,
        redirect_uris: redirect_uris.clone(),
        post_logout_redirect_uris: None,
        allowed_origins: allowed_origins.clone(),
        enabled: false,
        flows_enabled,
        access_token_alg: JwkKeyPairAlg::RS256,
        id_token_alg: JwkKeyPairAlg::RS256,
        auth_code_lifetime: 60,
        access_token_lifetime: 900,
        scopes: vec![
            "openid".to_string(),
            "email".to_string(),
            "doestnotexist".to_string(),
        ],
        default_scopes: vec![
            "openid".to_string(),
            "email".to_string(),
            "doestnotexist".to_string(),
        ],
        challenges: Some(vec!["S256".to_string(), "plain".to_string()]),
        force_mfa: false,
        client_uri: Some("rauthy.io".to_string()),
        contacts: Some(vec![
            "batman@localhost.de".to_string(),
            "@alfred:matrix.org".to_string(),
        ]),
        backchannel_logout_uri: None,
        restrict_group_prefix: None,
        claims: None,
        claims_at_root: false,
        allowed_resources: None,
        default_aud: None,
        consent: None,
        actor_same_client: false,
        scim: None,
        ssf: None,
    };

    let url_id = format!("{}/clients/{}", backend_url, client.id);

    // an update with a fragment, a reserved query key or a comma is rejected and changes nothing
    for bad_uri in BAD_REDIRECT_URIS {
        update_client.redirect_uris = vec![
            "http://test.client.io/callback".to_string(),
            bad_uri.to_string(),
        ];
        let res = http
            .put(&url_id)
            .headers(auth_headers.clone())
            .json(&update_client)
            .send()
            .await?;
        let res = expect_status!(res, 400, "{bad_uri}");
        let body = res.text().await?;
        assert!(body.contains(expected_redirect_uri_err(bad_uri)), "{body}");
    }
    update_client.redirect_uris = redirect_uris.clone();
    for bad_uri in BAD_POST_LOGOUT_REDIRECT_URIS {
        update_client.post_logout_redirect_uris = Some(vec![bad_uri.to_string()]);
        let res = http
            .put(&url_id)
            .headers(auth_headers.clone())
            .json(&update_client)
            .send()
            .await?;
        let res = expect_status!(res, 400, "{bad_uri}");
        let body = res.text().await?;
        assert!(body.contains(expected_redirect_uri_err(bad_uri)), "{body}");
    }
    update_client.post_logout_redirect_uris = None;
    let res = http
        .get(&url_id)
        .headers(auth_headers.clone())
        .send()
        .await?;
    let unchanged = expect_status_json!(res, 200, ClientResponse);
    assert_eq!(
        unchanged.redirect_uris,
        vec!["http://test.client.io/callback".to_string()]
    );
    assert_eq!(
        unchanged.post_logout_redirect_uris,
        Some(vec!["http://test.client.io/logout".to_string()])
    );
    assert_eq!(unchanged.name, client.name);
    assert!(unchanged.enabled);

    let res = http
        .put(&url_id)
        .headers(auth_headers.clone())
        .json(&update_client)
        .send()
        .await?;
    let res = expect_status!(res, 200);

    let client = res.json::<ClientResponse>().await?;
    assert_eq!(client.name, None);
    assert_eq!(client.confidential, false);
    assert_eq!(client.redirect_uris, redirect_uris);
    assert_eq!(client.post_logout_redirect_uris, None);
    assert_eq!(client.allowed_origins, allowed_origins);
    assert_eq!(client.enabled, false);
    assert_eq!(
        client.flows_enabled,
        vec![GrantType::AuthorizationCode, GrantType::Password]
    );
    assert_eq!(client.access_token_alg, JwkKeyPairAlg::RS256);
    assert_eq!(client.id_token_alg, JwkKeyPairAlg::RS256);
    assert_eq!(client.auth_code_lifetime, 60);
    assert_eq!(client.access_token_lifetime, 900);
    assert!(client.scopes.iter().any(|i| i == "openid"));
    assert!(client.scopes.iter().any(|i| i == "email"));
    assert!(client.default_scopes.iter().any(|i| i == "email"));
    let challenges = client.challenges.clone().unwrap();
    assert!(challenges.iter().any(|i| i == "S256"));
    assert!(challenges.iter().any(|i| i == "plain"));
    assert_eq!(client.client_uri, Some("rauthy.io".to_string()));
    let contacts = client.contacts.expect("contacts to exist");
    assert!(contacts.iter().any(|i| i == "batman@localhost.de"));
    assert!(contacts.iter().any(|i| i == "@alfred:matrix.org"));

    // delete the client again
    let res = http
        .delete(&url_id)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    // now verify that it is gone
    let res = http.get(&url).headers(auth_headers.clone()).send().await?;
    let res = expect_status!(res, 200);

    let clients = res.json::<Vec<ClientResponse>>().await?;
    assert!(!clients.iter().any(|c| c.id == client.id));

    Ok(())
}

#[tokio::test]
async fn test_client_consent_round_trip() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();
    let id = format!("test_{}", new_store_id());
    let url_id = format!("{backend_url}/clients/{id}");
    let source = "https://consent.example.com/api?v=1";

    // an invalid consent source rejects the create
    let new_client = |consent: &str| NewClientRequest {
        id: id.clone(),
        secret: None,
        name: Some("Consent Round Trip".to_string()),
        confidential: false,
        redirect_uris: vec!["http://test.client.io/callback".to_string()],
        post_logout_redirect_uris: None,
        consent: Some(consent.to_string()),
    };
    let res = http
        .post(format!("{backend_url}/clients"))
        .headers(auth_headers.clone())
        .json(&new_client("http://consent.example.com"))
        .send()
        .await?;
    expect_status!(res, 400);
    // the error does not echo a consent URL, which may carry credentials
    let res = http
        .post(format!("{backend_url}/clients"))
        .headers(auth_headers.clone())
        .json(&new_client("https://user:secret@consent.example.com/x"))
        .send()
        .await?;
    let body = expect_status!(res, 400).text().await?;
    assert!(!body.contains("secret"), "{body}");
    let res = http
        .get(&url_id)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 404);

    // create with a consent source
    let new_client = new_client(source);
    let res = http
        .post(format!("{backend_url}/clients"))
        .headers(auth_headers.clone())
        .json(&new_client)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    assert_eq!(
        res.json::<ClientResponse>().await?.consent.as_deref(),
        Some(source)
    );
    let client = get_client(&auth_headers, &id).await?;
    assert_eq!(client.consent.as_deref(), Some(source));

    // update to `local`
    let req = UpdateClientRequest {
        consent: Some("local".to_string()),
        ..update_request(client)
    };
    let res = http
        .put(&url_id)
        .headers(auth_headers.clone())
        .json(&req)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    assert_eq!(
        res.json::<ClientResponse>().await?.consent.as_deref(),
        Some("local")
    );
    let client = get_client(&auth_headers, &id).await?;
    assert_eq!(client.consent.as_deref(), Some("local"));

    // invalid values are rejected and leave the stored value alone
    for invalid in [
        "",
        "http://consent.example.com",
        "https://consent.example.com/api?lang=en",
        "https://user:secret@consent.example.com/x",
        "remote",
    ] {
        let req = UpdateClientRequest {
            consent: Some(invalid.to_string()),
            ..update_request(get_client(&auth_headers, &id).await?)
        };
        let res = http
            .put(&url_id)
            .headers(auth_headers.clone())
            .json(&req)
            .send()
            .await?;
        let res = expect_status!(res, 400, "{invalid}");
        let body = res.text().await?;
        assert!(!body.contains("secret"), "{invalid}: {body}");
    }
    let client = get_client(&auth_headers, &id).await?;
    assert_eq!(client.consent.as_deref(), Some("local"));

    // a missing value unsets it
    let req = UpdateClientRequest {
        consent: None,
        ..update_request(get_client(&auth_headers, &id).await?)
    };
    assert_eq!(
        get_client(&auth_headers, &id).await?.consent.as_deref(),
        Some("local")
    );
    let res = http
        .put(&url_id)
        .headers(auth_headers.clone())
        .json(&req)
        .send()
        .await?;
    expect_status!(res, 200);
    assert_eq!(get_client(&auth_headers, &id).await?.consent, None);

    let res = http
        .delete(&url_id)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

#[tokio::test]
async fn test_client_favicon_is_independent_from_logo() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();
    let client_id = format!("test_{}", new_store_id());
    let clients_url = format!("{backend_url}/clients");
    let client_url = format!("{clients_url}/{client_id}");
    let logo_url = format!("{client_url}/logo");
    let favicon_url = format!("{client_url}/favicon");
    let authorize_url = format!(
        "{backend_url}/oidc/authorize?client_id={client_id}\
         &redirect_uri=http://favicon.client.io/callback\
         &response_type=code&code_challenge=test&code_challenge_method=S256"
    );

    let new_client = NewClientRequest {
        id: client_id.clone(),
        secret: None,
        name: Some("Favicon Client".to_string()),
        confidential: false,
        redirect_uris: vec!["http://favicon.client.io/callback".to_string()],
        post_logout_redirect_uris: None,
        consent: None,
    };
    let res = http
        .post(&clients_url)
        .headers(auth_headers.clone())
        .json(&new_client)
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http
        .put(&favicon_url)
        .multipart(image_form(FAVICON, "favicon.png", "image/png"))
        .send()
        .await?;
    expect_status!(res, 401);

    let res = http
        .put(&logo_url)
        .headers(auth_headers.clone())
        .multipart(image_form(LOGO, "logo.png", "image/png"))
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http.get(&authorize_url).send().await?;
    let html = expect_status!(res, 200).text().await?;
    assert!(!template_value(&html, "tpl_client_logo_updated").is_empty());
    assert!(template_value(&html, "tpl_client_favicon_updated").is_empty());

    let res = http
        .put(&favicon_url)
        .headers(auth_headers.clone())
        .multipart(image_form(FAVICON, "favicon.png", "image/png"))
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http.get(&logo_url).send().await?;
    let res = expect_status!(res, 200);
    let logo = res.bytes().await?;
    assert!(!logo.is_empty());

    let res = http.get(&favicon_url).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(
        res.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap(),
        "image/webp"
    );
    let favicon = res.bytes().await?;
    assert!(!favicon.is_empty());
    assert_ne!(logo, favicon);

    let res = http
        .put(&favicon_url)
        .headers(auth_headers.clone())
        .multipart(image_form(b"not a png", "invalid.png", "image/png"))
        .send()
        .await?;
    expect_status!(res, 400);

    let res = http.get(&favicon_url).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(res.bytes().await?, favicon);

    let res = http
        .put(&favicon_url)
        .headers(auth_headers.clone())
        .multipart(reqwest::multipart::Form::new())
        .send()
        .await?;
    expect_status!(res, 400);

    let res = http.get(&authorize_url).send().await?;
    let html = expect_status!(res, 200).text().await?;
    assert!(!template_value(&html, "tpl_client_logo_updated").is_empty());
    assert!(!template_value(&html, "tpl_client_favicon_updated").is_empty());

    let res = http.delete(&favicon_url).send().await?;
    expect_status!(res, 401);

    let res = http.get(&favicon_url).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(res.bytes().await?, favicon);

    let res = http
        .put(&favicon_url)
        .headers(auth_headers.clone())
        .multipart(image_form(FAVICON_SVG, "favicon.svg", "image/svg+xml"))
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http.get(&logo_url).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(res.bytes().await?, logo);

    let res = http
        .delete(&favicon_url)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    let res = http.get(&favicon_url).send().await?;
    expect_status!(res, 404);

    let res = http.get(&logo_url).send().await?;
    let res = expect_status!(res, 200);
    assert_eq!(res.bytes().await?, logo);

    let res = http.get(&authorize_url).send().await?;
    let html = expect_status!(res, 200).text().await?;
    assert!(!template_value(&html, "tpl_client_logo_updated").is_empty());
    assert!(template_value(&html, "tpl_client_favicon_updated").is_empty());

    let res = http
        .delete(&client_url)
        .headers(auth_headers)
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

/// A `dark` logo is optional, independent of the default one, and falls back to it.
#[tokio::test]
async fn test_themed_logos() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    let client_id = format!("test_{}", new_store_id());
    create_client(
        &http,
        &auth_headers,
        &NewClientRequest {
            id: client_id.clone(),
            secret: None,
            name: Some("Themed Logo Client".to_string()),
            confidential: false,
            redirect_uris: vec!["http://logo.client.io/callback".to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    let authorize_url = format!(
        "{backend_url}/oidc/authorize?client_id={client_id}\
         &redirect_uri=http://logo.client.io/callback\
         &response_type=code&code_challenge=test&code_challenge_method=S256"
    );

    let issuer = format!("https://{}.example.com", new_store_id().to_lowercase());
    let res = http
        .post(format!("{backend_url}/providers/create"))
        .headers(auth_headers.clone())
        .json(&json!({
            "name": "Themed Logo Provider",
            "typ": "custom",
            "enabled": true,
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "userinfo_endpoint": format!("{issuer}/userinfo"),
            "use_pkce": true,
            "client_secret_basic": false,
            "client_secret_post": false,
            "auto_onboarding": false,
            "auto_link": false,
            "hide_login": false,
            "client_id": "rauthy",
            "scope": "openid",
        }))
        .send()
        .await?;
    let provider = expect_status_json!(res, 200, Value);
    let provider_id = provider["id"].as_str().unwrap().to_string();

    // what the login page uses for cache-busting
    let client_updated = async || -> Result<(i64, Option<i64>), Box<dyn Error>> {
        let res = http.get(&authorize_url).send().await?;
        let html = expect_status!(res, 200).text().await?;
        Ok((
            template_value(&html, "tpl_client_logo_updated")
                .parse()
                .unwrap_or_default(),
            template_value(&html, "tpl_client_logo_updated_dark")
                .parse()
                .ok(),
        ))
    };
    let provider_updated = async || -> Result<(i64, Option<i64>), Box<dyn Error>> {
        let res = http.get(&authorize_url).send().await?;
        let html = expect_status!(res, 200).text().await?;
        let providers: Vec<Value> =
            serde_json::from_str(template_value(&html, "tpl_auth_providers"))?;
        let provider = providers
            .iter()
            .find(|p| p["id"].as_str() == Some(&provider_id))
            .expect("the provider in the template");
        Ok((
            provider["updated"].as_i64().expect("the light timestamp"),
            provider["updated_dark"].as_i64(),
        ))
    };

    for url in [
        format!("{backend_url}/clients/{client_id}/logo"),
        format!("{backend_url}/providers/{provider_id}/img"),
    ] {
        let is_client = url.ends_with("/logo");
        let updated = async || {
            if is_client {
                client_updated().await
            } else {
                provider_updated().await
            }
        };
        let url_dark = format!("{url}?theme=dark");
        let get = async |url: &str| -> Result<Vec<u8>, Box<dyn Error>> {
            let res = http.get(url).send().await?;
            Ok(expect_status!(res, 200, "{url}").bytes().await?.to_vec())
        };
        let upload = async |url: &str, image: &'static [u8]| -> Result<(), Box<dyn Error>> {
            let res = http
                .put(url)
                .headers(auth_headers.clone())
                .multipart(image_form(image, "logo.png", "image/png"))
                .send()
                .await?;
            expect_status!(res, 200, "{url}");
            Ok(())
        };
        let delete = async |url: &str| -> Result<(), Box<dyn Error>> {
            let res = http
                .delete(url)
                .headers(auth_headers.clone())
                .send()
                .await?;
            expect_status!(res, 200, "{url}");
            Ok(())
        };

        upload(&url, LOGO).await?;
        let light = get(&url).await?;
        assert_eq!(get(&url_dark).await?, light, "{url}");
        assert_eq!(get(&format!("{url}?theme=light")).await?, light, "{url}");
        let (updated_light, updated_dark) = updated().await?;
        assert!(updated_light > 0, "{url}");
        assert_eq!(updated_dark, None, "{url}");

        // must be another millisecond for a new timestamp
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        upload(&url_dark, FAVICON).await?;
        let dark = get(&url_dark).await?;
        assert_ne!(dark, light, "{url}");
        assert_eq!(get(&url).await?, light, "{url}");
        // each theme has its own timestamp
        let (light_ts, dark_ts) = updated().await?;
        assert_eq!(light_ts, updated_light, "{url}");
        assert!(dark_ts.is_some_and(|ts| ts > updated_light), "{url}");

        // replacing or deleting one of them does not touch the other one
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        upload(&url, LOGO).await?;
        assert_eq!(get(&url_dark).await?, dark, "{url}");
        let (updated_light, updated_dark) = updated().await?;
        assert_eq!(updated_dark, dark_ts, "{url}");
        assert!(Some(updated_light) > updated_dark, "{url}");

        let res = http.delete(&url_dark).send().await?;
        expect_status!(res, 401);
        delete(&url_dark).await?;
        assert_eq!(get(&url_dark).await?, light, "{url}");
        assert_eq!(updated().await?, (updated_light, None), "{url}");

        upload(&url_dark, FAVICON).await?;
        delete(&url).await?;
        assert_eq!(get(&url_dark).await?, dark, "{url}");
        let (light_ts, dark_ts) = updated().await?;
        assert_eq!(light_ts, 0, "{url}");
        assert!(dark_ts.is_some(), "{url}");

        let res = http.get(format!("{url}?theme=blue")).send().await?;
        expect_status!(res, 400);
    }

    let res = http
        .delete(format!("{backend_url}/providers/{provider_id}"))
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    delete_client(&auth_headers, &client_id).await?;

    Ok(())
}

/// `POST /clients/{id}/secret` returns the cleartext secret and is idempotent, `PUT` rotates it.
///
/// The rotation happens on a client this test creates and deletes: the seeded `init_client` keeps
/// its bootstrap secret, so every other test can keep logging in with `common::CLIENT_SECRET`.
#[tokio::test]
async fn test_client_secret() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();

    // the seeded client's secret is the one the test config was bootstrapped with
    let url = format!("{}/clients/init_client/secret", backend_url);
    let res = http.post(&url).headers(auth_headers.clone()).send().await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert_eq!(resp.id, "init_client");
    assert_eq!(resp.confidential, true);
    assert_eq!(resp.secret.unwrap(), CLIENT_SECRET);

    // from here on, everything runs on a client of its own
    let client_id = format!("test_{}", new_store_id());
    create_client(
        &http,
        &auth_headers,
        &NewClientRequest {
            id: client_id.clone(),
            secret: None,
            name: Some("Secret Test".to_string()),
            confidential: true,
            redirect_uris: vec!["http://test.client.io/callback".to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    // a fresh client only gets the `authorization_code` flow, enable the one we log in with
    put_client_claims(
        &auth_headers,
        &client_id,
        vec![GrantType::ClientCredentials],
        None,
        false,
    )
    .await?;
    let url = format!("{backend_url}/clients/{client_id}/secret");
    let url_token = format!("{backend_url}/oidc/token");

    // get the current client secret
    let res = http.post(&url).headers(auth_headers.clone()).send().await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert_eq!(resp.id, client_id);
    assert_eq!(resp.confidential, true);
    let secret = resp.secret.expect("a confidential client to have a secret");

    // be sure that this endpoint is idempotent
    let res = http.post(&url).headers(auth_headers.clone()).send().await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert!(resp.secret.is_some());
    assert_eq!(resp.secret.unwrap(), secret);

    // try to get a token with the credentials
    let mut token_req = TokenRequest {
        grant_type: GrantType::ClientCredentials,
        client_id: Some(client_id.clone()),
        client_secret: Some(secret.clone()),
        ..Default::default()
    };
    let res = http.post(&url_token).form(&token_req).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    assert!(!ts.access_token.is_empty());

    // generate a new secret
    let res = http
        .put(&url)
        .headers(auth_headers.clone())
        .header(CONTENT_TYPE, APPLICATION_JSON)
        .send()
        .await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert!(resp.secret.is_some());
    let secret_new = resp.secret.unwrap();
    assert_ne!(secret_new, secret);

    // make sure we cannot login anymore with the old secret
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 401);

    // but we should be able to log in with the new one
    token_req.client_secret = Some(secret_new.clone());
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 200);

    // make sure we get the same secret back
    let res = http.post(&url).headers(auth_headers.clone()).send().await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert!(resp.secret.is_some());
    assert_eq!(resp.secret.unwrap(), secret_new);

    // rotate secret gracefully and cache the current one
    let payload = ClientSecretRequest {
        cache_current_hours: Some(1),
        secret: None,
    };
    let res = http
        .put(&url)
        .headers(auth_headers.clone())
        .json(&payload)
        .send()
        .await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert!(resp.secret.is_some());
    let secret_rotated = resp.secret.unwrap();
    assert_ne!(secret_rotated, secret_new);

    // we should be able to use both secrets (for 1 hour) to log in
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 200);

    token_req.client_secret = Some(secret_rotated);
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 200);

    // apply an externally provisioned secret
    let external_secret =
        "2AwTN5qqXkO51gbJmJAGcxIoicF63eMb4MZRu8U9GoxwnU20w5TTruxf75vOSyHr".to_string();
    let payload = ClientSecretRequest {
        cache_current_hours: None,
        secret: Some(external_secret.clone()),
    };
    let res = http
        .put(&url)
        .headers(auth_headers.clone())
        .json(&payload)
        .send()
        .await?;
    let resp = expect_status_json!(res, 200, ClientSecretResponse);
    assert_eq!(resp.secret.unwrap(), external_secret);

    // the old secret does not work anymore, the external one does
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 401);

    token_req.client_secret = Some(external_secret.clone());
    let res = http.post(&url_token).form(&token_req).send().await?;
    expect_status!(res, 200);

    // a too short externally provisioned secret is rejected by the payload validation
    let payload = ClientSecretRequest {
        cache_current_hours: None,
        secret: Some("too_short".to_string()),
    };
    let res = http
        .put(&url)
        .headers(auth_headers.clone())
        .json(&payload)
        .send()
        .await?;
    expect_status!(res, 400);

    delete_client(&auth_headers, &client_id).await?;

    Ok(())
}

#[tokio::test]
async fn test_client_credentials_custom_claims() -> Result<(), Box<dyn Error>> {
    let auth_headers = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let client = reqwest::Client::new();

    let client_id = format!("test_{}", new_store_id());
    let url_id = format!("{}/clients/{}", backend_url, client_id);
    let url_secret = format!("{}/clients/{}/secret", backend_url, client_id);
    let url_token = format!("{}/oidc/token", backend_url);

    // create a dedicated confidential client for the `client_credentials` flow
    let new_client = NewClientRequest {
        id: client_id.clone(),
        secret: None,
        name: Some("Claims Client".to_string()),
        confidential: true,
        redirect_uris: vec!["http://claims.client.io/callback".to_string()],
        post_logout_redirect_uris: None,
        consent: None,
    };
    let res = client
        .post(format!("{}/clients", backend_url))
        .headers(auth_headers.clone())
        .json(&new_client)
        .send()
        .await?;
    expect_status!(res, 200);

    // set custom claims + enable the client_credentials flow
    let claims = json!({
        "tenant": "acme",
        "tier": "gold",
        "level": 3,
    });
    let resp = put_client_claims(
        &auth_headers,
        &client_id,
        vec![GrantType::ClientCredentials],
        Some(claims.clone()),
        false,
    )
    .await?;
    // the value round-trips through the response
    assert_eq!(resp.claims.as_ref(), Some(&claims));
    assert!(!resp.claims_at_root);

    // grab the client secret in cleartext
    let res = client
        .post(&url_secret)
        .headers(auth_headers.clone())
        .send()
        .await?;
    let secret = res
        .json::<ClientSecretResponse>()
        .await?
        .secret
        .expect("a confidential client to have a secret");

    let token_req = TokenRequest {
        grant_type: GrantType::ClientCredentials,
        client_id: Some(client_id.clone()),
        client_secret: Some(secret),
        ..Default::default()
    };
    let res = client.post(&url_token).form(&token_req).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);

    // the access token carries the client's custom claims nested under `custom`
    let bytes = extract_raw_claims(&ts.access_token);
    let access = serde_json::from_slice::<JwtAccessClaims>(&bytes).unwrap();
    let custom = access.custom.expect("client claims emitted under `custom`");
    assert_eq!(custom.get("tenant").unwrap(), &Value::from("acme"));
    assert_eq!(custom.get("tier").unwrap(), &Value::from("gold"));
    assert_eq!(custom.get("level").unwrap(), &Value::from(3));
    // nested-only: the claims live under `custom`, never promoted to the token root
    let raw = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert!(raw.get("custom").is_some());
    assert!(raw.get("tenant").is_none());
    assert!(raw.get("tier").is_none());
    assert!(raw.get("level").is_none());
    // this grant authenticates the client only, so there is no authentication context
    assert!(raw.get("auth_time").is_none());
    assert!(raw.get("amr").is_none());

    // `claims_at_root`: the same claims are now emitted flattened at the token
    // root instead of nested under `custom`
    let resp = put_client_claims(
        &auth_headers,
        &client_id,
        vec![GrantType::ClientCredentials],
        Some(claims.clone()),
        true,
    )
    .await?;
    assert!(resp.claims_at_root);

    let res = client.post(&url_token).form(&token_req).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    let bytes = extract_raw_claims(&ts.access_token);
    let raw = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert_eq!(raw.get("tenant").unwrap(), &Value::from("acme"));
    assert_eq!(raw.get("tier").unwrap(), &Value::from("gold"));
    assert_eq!(raw.get("level").unwrap(), &Value::from(3));
    assert!(
        raw.get("custom").is_none(),
        "no nested `custom` expected when claims are promoted to the root"
    );

    // a root-promoted claim that collides with a reserved claim must fail issuance
    put_client_claims(
        &auth_headers,
        &client_id,
        vec![GrantType::ClientCredentials],
        Some(json!({ "iss": "evil" })),
        true,
    )
    .await?;
    let res = client.post(&url_token).form(&token_req).send().await?;
    assert_ne!(
        res.status(),
        200,
        "issuance must fail when a root-promoted claim shadows a reserved claim"
    );

    // back-compat / clearing: a client without claims emits no `custom` at all
    let resp = put_client_claims(
        &auth_headers,
        &client_id,
        vec![GrantType::ClientCredentials],
        None,
        false,
    )
    .await?;
    assert!(resp.claims.is_none());

    let res = client.post(&url_token).form(&token_req).send().await?;
    let ts = expect_status_json!(res, 200, TokenSet);
    let bytes = extract_raw_claims(&ts.access_token);
    let access = serde_json::from_slice::<JwtAccessClaims>(&bytes).unwrap();
    assert!(
        access.custom.is_none(),
        "no `custom` expected when the client has no claims"
    );

    // cleanup
    let res = client
        .delete(&url_id)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    Ok(())
}

// ---- client dashboard ----

/// The session guard of the dashboard is process-wide config (`CLIENTS_DASHBOARD_SESSION_GUARD` or
/// `[clients_dashboard] session_guard`, default `true`), so one backend run only ever observes one
/// mode, and every dashboard test branches on it here. Both modes need their own backend run to
/// be verified: `CLIENTS_DASHBOARD_SESSION_GUARD=true just test-hiqlite ... clients::` and
/// `CLIENTS_DASHBOARD_SESSION_GUARD=false just test-hiqlite ... clients::`.
fn dashboard_guard_enabled() -> bool {
    match env::var("CLIENTS_DASHBOARD_SESSION_GUARD") {
        Ok(value) => value != "false",
        Err(_) => true,
    }
}

/// The JSON endpoint returns public rows without a session only when the guard is disabled.
/// The HTML route keeps the session guard.
#[tokio::test]
async fn test_dashboard_session_guard() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let data_url = format!("{}/dashboard_data", get_backend_url());
    let html_url = format!("{}/dashboard", get_backend_url());
    let disabled = matches!(
        env::var("CLIENTS_DASHBOARD_DISABLE"),
        Ok(value) if value == "true"
    );

    if disabled {
        for url in [&data_url, &html_url] {
            let res = http.get(url.as_str()).send().await?;
            expect_status!(res, 404);
        }
        return Ok(());
    }

    if dashboard_guard_enabled() {
        let res = http.get(&data_url).send().await?;
        expect_status!(res, 401);

        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_static("__Host-RauthySession=not-a-valid-session"),
        );
        let res = http.get(&data_url).headers(headers.clone()).send().await?;
        expect_status!(res, 401);

        let res = http.get(&html_url).send().await?;
        expect_status!(res, 401);
        let res = http.get(&html_url).headers(headers).send().await?;
        expect_status!(res, 401);

        let user = TestUser::new("Dashboard Guard", USER_PASSWORD).await?;
        let headers = session_headers_with(&user.user.email, USER_PASSWORD).await;
        for url in [&data_url, &html_url] {
            let res = http
                .get(url.as_str())
                .headers(headers.clone())
                .send()
                .await?;
            expect_status!(res, 200);
        }

        user.delete().await?;
    } else {
        let res = http.get(&data_url).send().await?;
        expect_status!(res, 200);
        let res = http.get(&html_url).send().await?;
        expect_status!(res, 200);
    }

    Ok(())
}

/// The root redirect only targets the dedicated dashboard when access is allowed.
#[tokio::test]
async fn test_root_dashboard_redirect() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let root_url = format!("{}/", get_backend_url().replace("/auth/v1", ""));
    let redirect = matches!(
        env::var("CLIENTS_DASHBOARD_ROOT_REDIRECT"),
        Ok(value) if value == "true"
    );
    let disabled = matches!(
        env::var("CLIENTS_DASHBOARD_DISABLE"),
        Ok(value) if value == "true"
    );
    let guard = dashboard_guard_enabled();

    let res = http.get(&root_url).send().await?;
    let res = expect_status!(res, 301);
    let location = res.headers()[header::LOCATION].to_str()?.to_string();
    let expected = if redirect && !disabled && !guard {
        "/auth/v1/dashboard"
    } else {
        "/auth/v1/"
    };
    assert_eq!(location, expected, "root redirect without a session");

    let mut authenticated_location = None;
    if guard && redirect && !disabled {
        let user = TestUser::new("Dashboard Root Redirect", USER_PASSWORD).await?;
        let headers = session_headers_with(&user.user.email, USER_PASSWORD).await;
        let res = http.get(&root_url).headers(headers).send().await?;
        let res = expect_status!(res, 301);
        authenticated_location = Some(res.headers()[header::LOCATION].to_str()?.to_string());
        user.delete().await?;
    }

    if let Some(location) = authenticated_location {
        assert_eq!(
            location, "/auth/v1/dashboard",
            "root redirect with a valid session"
        );
    }

    Ok(())
}

async fn set_dashboard_user_groups(
    http: &reqwest::Client,
    admin: &HeaderMap,
    user: &TestUser,
    groups: Vec<String>,
) -> Result<(), Box<dyn Error>> {
    let res = http
        .put(format!("{}/users/{}", get_backend_url(), user.user.id))
        .headers(admin.clone())
        .json(&UpdateUserRequest {
            email: user.user.email.clone(),
            given_name: user.user.given_name.clone(),
            family_name: user.user.family_name.clone(),
            language: Some(user.user.language),
            password: None,
            roles: user.user.roles.clone(),
            groups: Some(groups),
            enabled: user.user.enabled,
            email_verified: user.user.email_verified,
            user_expires: user.user.user_expires,
            user_values: None,
        })
        .send()
        .await?;
    expect_status!(res, 200);
    Ok(())
}

/// Creates a client of its own for the dashboard tests with the given `client_uri` and `enabled`,
/// so a test can verify which clients the dashboard lists.
async fn create_dashboard_client(
    http: &reqwest::Client,
    admin: &HeaderMap,
    id: &str,
    name: &str,
    client_uri: Option<&str>,
    enabled: bool,
) -> Result<(), Box<dyn Error>> {
    create_client(
        http,
        admin,
        &NewClientRequest {
            id: id.to_string(),
            secret: None,
            name: Some(name.to_string()),
            confidential: false,
            redirect_uris: vec!["http://dashboard.client.io/callback".to_string()],
            post_logout_redirect_uris: None,
            consent: None,
        },
    )
    .await?;
    put_client(
        http,
        admin,
        id,
        &UpdateClientRequest {
            client_uri: client_uri.map(String::from),
            enabled,
            ..update_request(get_client(admin, id).await?)
        },
    )
    .await?;
    Ok(())
}

/// Only enabled clients with a non-empty `client_uri` are listed, each with `id` and
/// `client_uri`, plus `name` and the logo timestamp. Both optional values are omitted while
/// they have no value.
#[tokio::test]
async fn test_dashboard_clients() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend_url = get_backend_url();

    let id_uri = format!("test_{}", new_store_id());
    let id_nouri = format!("test_{}", new_store_id());
    let id_disabled = format!("test_{}", new_store_id());
    let id_logo = format!("test_{}", new_store_id());
    create_dashboard_client(
        &http,
        &admin,
        &id_uri,
        "Dashboard With Uri",
        Some("https://dashboard-uri.example.com"),
        true,
    )
    .await?;
    create_dashboard_client(&http, &admin, &id_nouri, "Dashboard No Uri", None, true).await?;

    let mut empty_uri_req = update_request(get_client(&admin, &id_nouri).await?);
    empty_uri_req.client_uri = Some(String::new());
    let res = http
        .put(format!("{backend_url}/clients/{id_nouri}"))
        .headers(admin.clone())
        .json(&empty_uri_req)
        .send()
        .await?;
    expect_status!(res, 400);

    // Populate the response cache before changing both a client and its logo.
    let res = http
        .get(format!("{backend_url}/dashboard_data"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    let mut renamed_req = update_request(get_client(&admin, &id_uri).await?);
    renamed_req.name = Some("Dashboard Renamed".to_string());
    put_client(&http, &admin, &id_uri, &renamed_req).await?;
    create_dashboard_client(
        &http,
        &admin,
        &id_disabled,
        "Dashboard Disabled",
        Some("https://dashboard-disabled.example.com"),
        false,
    )
    .await?;
    create_dashboard_client(
        &http,
        &admin,
        &id_logo,
        "Dashboard Logo",
        Some("https://dashboard-logo.example.com"),
        true,
    )
    .await?;

    let res = http
        .put(format!("{backend_url}/clients/{id_logo}/logo"))
        .headers(admin.clone())
        .multipart(image_form(LOGO, "logo.png", "image/png"))
        .send()
        .await?;
    expect_status!(res, 200);

    let authorize_url = format!(
        "{backend_url}/oidc/authorize?client_id={id_logo}\
         &redirect_uri=http://dashboard.client.io/callback\
         &response_type=code&code_challenge=test&code_challenge_method=S256"
    );
    let res = http.get(&authorize_url).send().await?;
    let html = expect_status!(res, 200).text().await?;
    let logo_ts = template_value(&html, "tpl_client_logo_updated");
    assert!(
        !logo_ts.is_empty(),
        "the logo upload must set a logo timestamp"
    );

    let user = if dashboard_guard_enabled() {
        Some(TestUser::new("Dashboard Content", USER_PASSWORD).await?)
    } else {
        None
    };
    let mut headers = HeaderMap::new();
    if let Some(user) = &user {
        headers = session_headers_with(&user.user.email, USER_PASSWORD).await;
    }

    let res = http
        .get(format!("{backend_url}/dashboard_data"))
        .headers(headers)
        .send()
        .await?;
    let items = expect_status_json!(res, 200, Vec<Value>);
    let by_id = |id: &str| {
        items
            .iter()
            .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
    };

    assert!(
        by_id("rauthy").is_none(),
        "the Rauthy client must not be listed on its own dashboard: {items:?}"
    );

    let with_uri = by_id(&id_uri).unwrap_or_else(|| panic!("{id_uri} missing: {items:?}"));
    assert_eq!(
        with_uri.get("name").and_then(|v| v.as_str()),
        Some("Dashboard Renamed")
    );
    assert_eq!(
        with_uri.get("client_uri").and_then(|v| v.as_str()),
        Some("https://dashboard-uri.example.com")
    );
    assert!(
        with_uri.get("logo_updated").is_none_or(Value::is_null),
        "a client without a custom logo must have no logo timestamp"
    );

    assert!(
        by_id(&id_disabled).is_none(),
        "a disabled client must not be listed: {items:?}"
    );
    assert!(
        by_id(&id_nouri).is_none(),
        "a client without `client_uri` must not be listed: {items:?}"
    );

    let logo = by_id(&id_logo).unwrap_or_else(|| panic!("{id_logo} missing: {items:?}"));
    let expected_logo_ts = logo_ts.parse::<i64>()?;
    assert_eq!(
        logo.get("logo_updated").and_then(Value::as_i64),
        Some(expected_logo_ts),
        "the custom logo timestamp must match the authorize page"
    );

    if let Some(user) = &user {
        user.delete().await?;
    }
    delete_client(&admin, &id_uri).await?;
    delete_client(&admin, &id_nouri).await?;
    delete_client(&admin, &id_disabled).await?;
    delete_client(&admin, &id_logo).await?;

    Ok(())
}

/// Authenticated sessions get the accessible subset from the same cached rows.
#[tokio::test]
async fn test_dashboard_group_prefix() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;
    let backend_url = get_backend_url();
    let group_name = format!("dashboard_{}", new_store_id());
    let res = http
        .post(format!("{backend_url}/groups"))
        .headers(admin.clone())
        .json(&GroupRequest {
            group: group_name.clone(),
            meta: None,
        })
        .send()
        .await?;
    let group = expect_status_json!(res, 200, Value);
    let group_id = group["id"].as_str().ok_or("missing group id")?.to_string();
    let id_public = format!("test_{}", new_store_id());
    let id_restricted = format!("test_{}", new_store_id());

    for (id, name) in [
        (&id_public, "Dashboard Public"),
        (&id_restricted, "Dashboard Restricted"),
    ] {
        create_dashboard_client(
            &http,
            &admin,
            id,
            name,
            Some("https://dashboard-group.example.com"),
            true,
        )
        .await?;
    }

    let mut restricted_req = update_request(get_client(&admin, &id_restricted).await?);
    restricted_req.restrict_group_prefix = Some(group_name.clone());
    put_client(&http, &admin, &id_restricted, &restricted_req).await?;

    let allowed = TestUser::new("Dashboard Allowed", USER_PASSWORD).await?;
    let denied = TestUser::new("Dashboard Denied", USER_PASSWORD).await?;
    set_dashboard_user_groups(&http, &admin, &allowed, vec![group_name.clone()]).await?;
    set_dashboard_user_groups(&http, &admin, &denied, vec![]).await?;
    let allowed_headers = session_headers_with(&allowed.user.email, USER_PASSWORD).await;
    let denied_headers = session_headers_with(&denied.user.email, USER_PASSWORD).await;

    let allowed_items = {
        let res = http
            .get(format!("{backend_url}/dashboard_data"))
            .headers(allowed_headers)
            .send()
            .await?;
        expect_status_json!(res, 200, Vec<Value>)
    };
    let denied_items = {
        let res = http
            .get(format!("{backend_url}/dashboard_data"))
            .headers(denied_headers)
            .send()
            .await?;
        expect_status_json!(res, 200, Vec<Value>)
    };

    let contains = |items: &[Value], id: &str| {
        items
            .iter()
            .any(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
    };
    assert!(
        contains(&allowed_items, &id_public),
        "public client missing: {allowed_items:?}"
    );
    assert!(
        contains(&allowed_items, &id_restricted),
        "matching group must receive restricted client: {allowed_items:?}"
    );
    assert!(
        contains(&denied_items, &id_public),
        "public client missing: {denied_items:?}"
    );
    assert!(
        !contains(&denied_items, &id_restricted),
        "non-matching group must not receive restricted client: {denied_items:?}"
    );
    assert!(
        allowed_items
            .iter()
            .all(|c| c.get("restrict_group_prefix").is_none()),
        "the response must not expose the group restriction prefix: {allowed_items:?}"
    );

    if dashboard_guard_enabled() {
        let res = http
            .get(format!("{backend_url}/dashboard_data"))
            .send()
            .await?;
        expect_status!(res, 401);
    } else {
        let public_items = {
            let res = http
                .get(format!("{backend_url}/dashboard_data"))
                .send()
                .await?;
            expect_status_json!(res, 200, Vec<Value>)
        };
        assert!(
            contains(&public_items, &id_public),
            "public client missing: {public_items:?}"
        );
        assert!(
            !contains(&public_items, &id_restricted),
            "anonymous response must not contain restricted clients: {public_items:?}"
        );
    }

    allowed.delete().await?;
    denied.delete().await?;
    let res = http
        .delete(format!("{backend_url}/groups/{group_id}"))
        .headers(admin.clone())
        .send()
        .await?;
    expect_status!(res, 200);
    delete_client(&admin, &id_public).await?;
    delete_client(&admin, &id_restricted).await?;

    Ok(())
}

/// The SSR index HTML and the dev template resolver both expose whether the dashboard is enabled
/// as `tpl_dashboard_enabled`.
#[tokio::test]
async fn test_dashboard_ssr_template() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let expected = if matches!(
        env::var("CLIENTS_DASHBOARD_DISABLE"),
        Ok(value) if value == "true"
    ) {
        "false"
    } else {
        "true"
    };

    let res = http.get(format!("{}/", get_backend_url())).send().await?;
    let html = expect_status!(res, 200).text().await?;
    assert_eq!(template_value(&html, "tpl_dashboard_enabled"), expected);

    let res = http
        .get(format!(
            "{}/template/tpl_dashboard_enabled",
            get_backend_url()
        ))
        .send()
        .await?;
    let body = expect_status!(res, 200).text().await?;
    assert_eq!(body, expected);

    Ok(())
}

/// Pins the unchanged authorization of the admin clients endpoint: `401` without a session and
/// `403` for a normal-user session, whose response shape `test_clients` already pins.
#[tokio::test]
async fn test_clients_admin_authorization_unchanged() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let url = format!("{}/clients", get_backend_url());

    let res = http.get(&url).send().await?;
    expect_status!(res, 401);

    let user = TestUser::new("Clients Admin Check", USER_PASSWORD).await?;
    let headers = session_headers_with(&user.user.email, USER_PASSWORD).await;
    let res = http.get(&url).headers(headers).send().await?;
    expect_status!(res, 403);
    user.delete().await?;

    Ok(())
}
