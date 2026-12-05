//! ML-DSA (FIPS 204 / RFC 9964) signing: published `AKP` keys, the `skip_akp` escape hatch, and
//! tokens issued with an ML-DSA algorithm. Needs `access.pqc_signatures_enabled = true` in the test
//! config.

use crate::common::{
    TestClientSetup, USER_PASSWORD, create_login_user, create_test_client, delete_client,
    delete_user, get_auth_headers, get_backend_url, get_client, password_token_set_for, put_client,
    update_request,
};
use crate::{expect_status, expect_status_json};
use pretty_assertions::assert_eq;
use rauthy_api_types::oidc::{GrantType, JwkKeyPairAlg, TokenValidationRequest};
use rauthy_common::utils::{base64_url_no_pad_decode, new_store_id};
use reqwest::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CACHE_CONTROL, CONTENT_ENCODING, ETAG, IF_NONE_MATCH, VARY,
};
use serde_json::Value;
use std::error::Error;

/// The only `redirect_uri` of the client this test creates.
const REDIRECT_URI: &str = "http://localhost/callback";

/// The parameter sets Rauthy generates. ML-DSA-87 is accepted for validation only.
const ISSUED_ALGS: [&str; 2] = ["ML-DSA-44", "ML-DSA-65"];

/// RFC 9964 § 5: the exact `pkEncode` length of every parameter set.
fn pub_len(alg: &str) -> usize {
    match alg {
        "ML-DSA-44" => 1312,
        "ML-DSA-65" => 1952,
        "ML-DSA-87" => 2592,
        other => panic!("no FIPS 204 public key length for {other}"),
    }
}

async fn certs(query: &str) -> Result<Value, Box<dyn Error>> {
    let url = format!("{}/oidc/certs{}", get_backend_url(), query);
    let res = reqwest::Client::new().get(&url).send().await?;
    Ok(expect_status_json!(res, 200, Value))
}

fn keys_of<'a>(jwks: &'a Value, kty: &str) -> Vec<&'a Value> {
    jwks["keys"]
        .as_array()
        .expect("JWKS response to have a `keys` array")
        .iter()
        .filter(|k| k["kty"] == kty)
        .collect()
}

/// Decodes one base64url part of a `<header>.<claims>.<sig>` JWS token.
fn jwt_json<T: AsRef<str>>(token: &T, part: usize) -> Result<Value, Box<dyn Error>> {
    let encoded = token
        .as_ref()
        .split('.')
        .nth(part)
        .expect("a JWS token part");
    let decoded = base64_url_no_pad_decode(encoded).expect("a base64url JWS part");
    Ok(serde_json::from_slice(&decoded)?)
}

#[tokio::test]
async fn test_certs_publishes_akp_keys() -> Result<(), Box<dyn Error>> {
    let jwks = certs("").await?;

    for alg in ISSUED_ALGS {
        let keys: Vec<&Value> = jwks["keys"]
            .as_array()
            .expect("JWKS response to have a `keys` array")
            .iter()
            .filter(|k| k["kty"] == "AKP" && k["alg"] == alg)
            .collect();
        assert!(!keys.is_empty(), "no {alg} key published");

        for key in keys {
            // RFC 9964 § 3: an AKP key carries `pub` and none of the RSA / OKP members.
            assert!(key.get("n").is_none(), "{alg} key must not have `n`");
            assert!(key.get("e").is_none(), "{alg} key must not have `e`");
            assert!(key.get("x").is_none(), "{alg} key must not have `x`");
            assert!(key.get("crv").is_none(), "{alg} key must not have `crv`");

            let pub_key = key["pub"].as_str().expect("AKP key must have `pub`");
            let decoded = base64_url_no_pad_decode(pub_key).expect("a base64url `pub` member");
            assert_eq!(decoded.len(), pub_len(alg), "published `pub` for {alg}");
        }
    }

    Ok(())
}

/// The `skip_*` switches of the collection response. `skip_akp` defaults to the inverse of
/// `access.pqc_signatures_enabled`, which the test config enables, so the unfiltered request has to
/// publish the `AKP` keys.
#[tokio::test]
async fn test_certs_skip_params() -> Result<(), Box<dyn Error>> {
    let all = certs("").await?;
    assert!(!keys_of(&all, "AKP").is_empty());
    assert!(!keys_of(&all, "RSA").is_empty());
    assert!(!keys_of(&all, "OKP").is_empty());

    let skipped = certs("?skip_akp=true").await?;
    assert!(keys_of(&skipped, "AKP").is_empty());
    assert!(!keys_of(&skipped, "RSA").is_empty(), "skip_akp keeps RSA");
    assert!(!keys_of(&skipped, "OKP").is_empty(), "skip_akp keeps OKP");

    // The request wins over the default, which follows `access.pqc_signatures_enabled`.
    let explicit = certs("?skip_akp=false").await?;
    assert!(
        !keys_of(&explicit, "AKP").is_empty(),
        "skip_akp=false serves the AKP keys"
    );

    let rsa_only = certs("?skip_okp=true&skip_akp=true").await?;
    assert!(keys_of(&rsa_only, "AKP").is_empty());
    assert!(keys_of(&rsa_only, "OKP").is_empty());
    assert!(!keys_of(&rsa_only, "RSA").is_empty());

    Ok(())
}

#[tokio::test]
async fn test_cert_by_kid_ignores_skip_params() -> Result<(), Box<dyn Error>> {
    let jwks = certs("").await?;
    let kid = keys_of(&jwks, "AKP")
        .first()
        .expect("an AKP key to be published")["kid"]
        .as_str()
        .expect("published key to have a `kid`")
        .to_string();

    // `skip_*` shapes the collection only: a key that is addressed by `kid` is always served.
    let url = format!("{}/oidc/certs/{kid}?skip_akp=true", get_backend_url());
    let res = reqwest::Client::new().get(&url).send().await?;
    let key = expect_status_json!(res, 200, Value, format!("kid {kid} with skip_akp"));
    assert_eq!(key["kty"], "AKP");
    assert_eq!(key["kid"], kid);

    let key = certs(&format!("/{kid}")).await?;
    assert_eq!(key["kty"], "AKP");
    assert_eq!(key["kid"], kid);

    Ok(())
}

/// Signs and validates a whole token set with ML-DSA keys, on a client and a user of its own.
#[tokio::test]
async fn test_mldsa_token_roundtrip() -> Result<(), Box<dyn Error>> {
    let backend_url = get_backend_url();
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;

    let suffix = new_store_id();
    let email = format!("mldsa_{}@localhost", suffix.to_lowercase());
    let user = create_login_user(&http, &admin, &email, "ML-DSA", USER_PASSWORD).await?;

    let setup = TestClientSetup {
        name: format!("mldsa test client {suffix}"),
        flows: vec![GrantType::Password],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    };
    let client = create_test_client(&setup).await?;

    // A new client is created with the defaults, then switched to ML-DSA.
    let mut c = get_client(&admin, &client.id).await?;
    c.access_token_alg = JwkKeyPairAlg::MlDsa65;
    c.id_token_alg = JwkKeyPairAlg::MlDsa44;
    put_client(&http, &admin, &client.id, &update_request(c)).await?;

    let ts = password_token_set_for(&http, &client, &user.email, USER_PASSWORD).await;

    // The header of each token names the configured ML-DSA set.
    let access_header = jwt_json(&ts.access_token, 0)?;
    assert_eq!(access_header["alg"], "ML-DSA-65");
    assert_eq!(access_header["typ"], "at+jwt");

    let id_token = ts.id_token.expect("an id_token");
    let id_header = jwt_json(&id_token, 0)?;
    assert_eq!(id_header["alg"], "ML-DSA-44");

    // OIDC Core 3.1.3.6: the `at_hash` in the ID token is the left half of the hash of the
    // `id_token_alg`, which is the 64 byte SHAKE256 of FIPS 204 for ML-DSA. Half of it is 32 bytes,
    // which is 43 base64url characters.
    let id_claims = jwt_json(&id_token, 1)?;
    let at_hash = id_claims["at_hash"].as_str().expect("an `at_hash` claim");
    assert_eq!(at_hash.len(), 43, "at_hash of a SHAKE256 digest: {at_hash}");

    // The signing key is a published AKP key.
    let jwks = certs("").await?;
    let kid = access_header["kid"].as_str().expect("header `kid`");
    let published = keys_of(&jwks, "AKP")
        .into_iter()
        .filter(|k| k["kid"] == kid)
        .count();
    assert_eq!(published, 1, "access token kid {kid} in the JWKS");

    // A Bearer token with a 4412 character signature is far above the old 4096 default, and the
    // backend accepts and validates it - that is what the raised `token_len_limit` is for.
    assert!(
        ts.access_token.len() > 4096,
        "ML-DSA-65 token length {}",
        ts.access_token.len()
    );

    let res = http
        .post(format!("{backend_url}/oidc/introspect"))
        .header(AUTHORIZATION, format!("Bearer {}", ts.access_token))
        .form(&TokenValidationRequest {
            token: ts.access_token.clone(),
        })
        .send()
        .await?;
    let info = expect_status_json!(res, 200, Value);
    assert_eq!(info["active"], true, "ML-DSA signed token introspection");
    assert_eq!(info["client_id"], client.id, "introspection of the client");

    delete_client(&admin, &client.id).await?;
    delete_user(&admin, &user.email).await?;

    Ok(())
}

/// The `ETag` of one `/oidc/certs` request shape.
async fn certs_etag(query: &str) -> Result<String, Box<dyn Error>> {
    let url = format!("{}/oidc/certs{}", get_backend_url(), query);
    let res = reqwest::Client::new().get(&url).send().await?;
    let res = expect_status!(res, 200, format!("certs {query}"));
    Ok(res
        .headers()
        .get(ETAG)
        .expect("an `ETag`")
        .to_str()?
        .to_string())
}

/// Every shape of `/oidc/certs` is cached under a key of its own: a repeat of the same shape is
/// served from its own cached body, and the shapes that change the key set have distinct `ETag`s.
#[tokio::test]
async fn test_certs_etag_per_request_shape() -> Result<(), Box<dyn Error>> {
    let queries = [
        "",
        "?skip_okp=true",
        "?skip_akp=true",
        "?skip_okp=true&skip_akp=true",
        "?rfc_9864=true",
        // `skip_okp` removes the only key `rfc_9864` would rewrite, so this body is the same as
        // the shape before it, and it is a cache entry of its own.
        "?skip_okp=true&skip_akp=true&rfc_9864=true",
    ];

    let mut tags = Vec::with_capacity(queries.len());
    for query in queries {
        let first = certs_etag(query).await?;
        let second = certs_etag(query).await?;
        assert_eq!(
            first, second,
            "`{query}` is served from its own cache entry"
        );
        tags.push(first);
    }

    let mut distinct = tags[..5].to_vec();
    distinct.sort();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        5,
        "every shape of the set has its own `ETag`"
    );

    Ok(())
}

/// `ML-DSA-87` is validated only: no key set is ever generated for it, so it cannot become a
/// client's signing algorithm.
#[tokio::test]
async fn test_mldsa87_is_not_a_signing_alg() -> Result<(), Box<dyn Error>> {
    let http = reqwest::Client::new();
    let admin = get_auth_headers().await?;

    let setup = TestClientSetup {
        name: format!("mldsa87 test client {}", new_store_id()),
        flows: vec![GrantType::Password],
        redirect_uri: REDIRECT_URI.to_string(),
        post_logout_redirect_uris: vec![],
        backchannel_logout_uri: None,
    };
    let client = create_test_client(&setup).await?;

    let mut c = get_client(&admin, &client.id).await?;
    c.access_token_alg = JwkKeyPairAlg::MlDsa44;
    c.id_token_alg = JwkKeyPairAlg::MlDsa44;
    put_client(&http, &admin, &client.id, &update_request(c)).await?;

    let mut c = get_client(&admin, &client.id).await?;
    c.access_token_alg = JwkKeyPairAlg::MlDsa87;
    let res = http
        .put(format!("{}/clients/{}", get_backend_url(), client.id))
        .headers(admin.clone())
        .json(&update_request(c))
        .send()
        .await?;
    expect_status!(res, 400, "ML-DSA-87 as `access_token_alg`");

    // The rejected write left the working algorithm in place.
    let c = get_client(&admin, &client.id).await?;
    assert_eq!(c.access_token_alg, JwkKeyPairAlg::MlDsa44);

    delete_client(&admin, &client.id).await?;

    Ok(())
}
/// The `ETag` of `/oidc/certs`: a matching `If-None-Match` returns an empty `304`, and every
/// `Accept-Encoding` shape is served from its cached body with the same `ETag`.
///
/// Automatic decompression is off on this client: it both rewrites `Accept-Encoding` and removes
/// the `Content-Encoding` of what it decodes, which is exactly what must stay observable here.
#[tokio::test]
async fn test_certs_etag_and_compression() -> Result<(), Box<dyn Error>> {
    let url = format!("{}/oidc/certs", get_backend_url());
    let http = reqwest::Client::builder()
        .brotli(false)
        .build()
        .expect("a client without automatic decompression");

    let res = http
        .get(&url)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await?;
    let res = expect_status!(res, 200, "the JWKS without `If-None-Match`");
    let etag = res
        .headers()
        .get(ETAG)
        .expect("an `ETag` on the JWKS")
        .to_str()?
        .to_string();
    assert_eq!(
        res.headers()
            .get(CONTENT_ENCODING)
            .expect("a `Content-Encoding`")
            .to_str()?,
        "identity",
        "an identity request is uncompressed"
    );
    let json = res.json::<Value>().await?;
    assert!(
        !json["keys"].as_array().expect("a `keys` array").is_empty(),
        "the JWKS has at least one key"
    );

    let res = http.get(&url).header(IF_NONE_MATCH, &etag).send().await?;
    let res = expect_status!(res, 304, format!("matching `If-None-Match` {etag}"));
    assert!(
        res.headers().get(CONTENT_ENCODING).is_none(),
        "a `304` describes no payload, so it carries no `Content-Encoding`"
    );
    assert!(res.bytes().await?.is_empty(), "a `304` has no body");

    let res = http
        .get(&url)
        .header(IF_NONE_MATCH, "\"not-the-etag\"")
        .send()
        .await?;
    expect_status!(res, 200, "a non-matching `If-None-Match`");

    let res = http
        .get(&url)
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .await?;
    let res = expect_status!(res, 200, "the JWKS body");
    assert_eq!(
        res.headers()
            .get(CACHE_CONTROL)
            .expect("a `Cache-Control`")
            .to_str()?,
        "public, max-age=0, must-revalidate",
        "revalidation is required on every request"
    );

    // Each encoding has its own cached body, and the `ETag` describes the body itself, never its
    // compression. The second request of each is served from the cache.
    //
    // The weights are the point: RFC 9110 § 12.5.3 accepts every coding above `q = 0` and picks
    // the highest, so a client that ranks `gzip` first gets it, even though this server would
    // rather compress with `br`.
    for (encoding, accept) in [
        ("gzip", "gzip"),
        ("br", "br"),
        ("br", "br, gzip"),
        ("br", "gzip;q=0.5, br;q=0.9"),
        ("gzip", "gzip;q=1, br;q=0.5"),
        ("gzip", "br;q=0, gzip"),
    ] {
        let mut bodies: Vec<Vec<u8>> = Vec::with_capacity(2);
        for i in 0..2 {
            let res = http
                .get(&url)
                .header(ACCEPT_ENCODING, accept)
                .send()
                .await?;
            let res = expect_status!(res, 200, format!("the JWKS as {encoding} #{i}"));
            let headers = res.headers();
            assert_eq!(
                headers
                    .get(CONTENT_ENCODING)
                    .expect("a `Content-Encoding`")
                    .to_str()?,
                encoding,
                "the body is compressed as requested"
            );
            assert_eq!(
                headers.get(VARY).expect("a `Vary`").to_str()?,
                "Accept-Encoding",
                "the cache has to key on the request header that selected this body"
            );
            assert_eq!(
                headers.get(ETAG).expect("an `ETag`").to_str()?,
                etag,
                "every encoding shares the `ETag` of the body"
            );
            bodies.push(res.bytes().await?.to_vec());
        }
        assert_eq!(
            bodies[0], bodies[1],
            "the cached {encoding} body is served unchanged"
        );
    }

    Ok(())
}
