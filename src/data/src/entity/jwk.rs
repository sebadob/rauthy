use crate::database::{Cache, DB};
use crate::entity::auth_providers::AuthProvider;
use crate::events::event::Event;
use crate::rauthy_config::RauthyConfig;
use actix_web::web;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PublicKeyComponents, RsaParameters};
use aws_lc_rs::signature::{
    self, KeyPair, RSA_PKCS1_SHA256, RSA_PKCS1_SHA384, RSA_PKCS1_SHA512, RsaKeyPair,
    RsaSignatureEncoding, UnparsedPublicKey,
};
use cryptr::{EncKeys, EncValue};
use ed25519_compact::Noise;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use postgres_types::Type;
use rauthy_api_types::oidc::{JWKSCerts, JWKSPublicKeyCerts};
use rauthy_common::compression::ContentEncoding;
use rauthy_common::constants::{
    APPLICATION_JSON, CACHE_TTL_APP, IDX_JWK_KID, IDX_JWK_LATEST, IDX_JWKS, IDX_JWKS_CERTS,
    TOKEN_BEARER,
};
use rauthy_common::utils::{
    base64_url_encode, base64_url_no_pad_decode, base64_url_no_pad_decode_buf, get_rand,
};
use rauthy_common::validation::validate_https_url;
use rauthy_common::{http_client, is_hiqlite};
use rauthy_derive::FromPgRow;
use rauthy_error::Error;
use reqwest::header::{self, AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::min;
use std::default::Default;
use std::fmt::{Debug, Display, Formatter};
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;
use time::OffsetDateTime;
use tokio::fs;
use tokio::io::AsyncReadExt;
use tracing::{debug, error, info, warn};

/// The `Accept-Encoding` values `/oidc/certs` keeps a cached body for.
const ENCODINGS: u8 = 3;

/// The `/oidc/certs` request shapes: each of `skip_okp`, `skip_akp` and `rfc_9864` on or off.
const CERTS_SHAPES: u8 = 1 << 3;

/// The size limit of a remote JWKS document. Real ones take a few KiB, with embedded `x5c`
/// certificate chains up to a few hundred.
const REMOTE_JWKS_MAX_BYTES: usize = 1024 * 1024;

/// The size limit of a credential file for a JWKS endpoint. Kubernetes service account tokens take
/// 1 - 2 KiB, and most servers do not accept headers larger than this.
const JWKS_CREDENTIAL_MAX_BYTES: usize = 16 * 1024;

/// How long the keys of an upstream auth provider are cached. A key the provider has withdrawn is
/// accepted for up to this long.
const PROVIDER_JWKS_KEY_TTL: Duration = Duration::from_hours(3);

/// Every algorithm a key set exists for, and every one its cache entry is invalidated for.
const ALGS: [JwkKeyPairAlg; 7] = [
    JwkKeyPairAlg::RS256,
    JwkKeyPairAlg::RS384,
    JwkKeyPairAlg::RS512,
    JwkKeyPairAlg::EdDSA,
    JwkKeyPairAlg::Ed25519,
    JwkKeyPairAlg::MlDsa44,
    JwkKeyPairAlg::MlDsa65,
];

/// The Json Web Keys are saved encrypted inside the database. The encryption is the same as for a
/// Client secret -> *ChaCha20Poly1305*
#[derive(Serialize, Deserialize, FromRow, FromPgRow)]
pub struct Jwk {
    pub kid: String,
    pub created_at: i64,
    #[column(parse)]
    pub signature: JwkKeyPairAlg,
    pub enc_key_id: String,
    pub jwk: Vec<u8>,
}

impl Debug for Jwk {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Jwk {{ kid: {}, created_at: {}, signature: {:?}, enc_key_id: {}, jwk: <hidden> }}",
            self.kid, self.created_at, self.signature, self.enc_key_id,
        )
    }
}

// CRUD
impl Jwk {
    pub async fn save(&self) -> Result<(), Error> {
        let sig_str = self.signature.as_str();
        let sql = sql!(
            r"
INSERT INTO jwks (kid, created_at, signature, enc_key_id, jwk)
VALUES ($1, $2, $3, $4, $5)"
        );

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        self.kid.clone(),
                        self.created_at,
                        sig_str,
                        self.enc_key_id.clone(),
                        self.jwk.clone()
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &self.kid,
                    &self.created_at,
                    &sig_str,
                    &self.enc_key_id,
                    &self.jwk,
                ],
            )
            .await?;
        }

        Ok(())
    }
}

impl Jwk {
    #[must_use]
    pub fn new(
        kid: String,
        created_at: time::OffsetDateTime,
        signature: JwkKeyPairAlg,
        enc_key_id: String,
        jwk: Vec<u8>,
    ) -> Self {
        let ts = created_at.unix_timestamp();
        Self {
            kid,
            created_at: ts,
            signature,
            enc_key_id,
            jwk,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JWKS {
    pub keys: Vec<JWKSPublicKey>,
}

// CRUD
impl JWKS {
    pub async fn find_pk() -> Result<JWKS, Error> {
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::App, IDX_JWKS).await? {
            return Ok(slf);
        }

        let sql = sql_map!(Jwk, "SELECT * FROM jwks");
        let res: Vec<Jwk> = if is_hiqlite() {
            client.query_map(sql, params!()).await?
        } else {
            DB::pg_query(sql, &[], 8).await?
        };

        let mut jwks = JWKS::default();
        for cert in res {
            let jwk_decrypted = EncValue::try_from(cert.jwk)?.decrypt()?.to_vec();
            let kp = JwkKeyPair {
                kid: cert.kid.clone(),
                typ: cert.signature,
                bytes: jwk_decrypted,
            };
            jwks.add_jwk(&kp)?;
        }

        client
            .put(Cache::App, IDX_JWKS, &jwks, CACHE_TTL_APP)
            .await?;

        Ok(jwks)
    }

    /// The `/oidc/certs` response of one request shape, cached as its pre-compressed body.
    ///
    /// Every combination of the request flags is an entry of its own, and every key carries the
    /// release: the Hiqlite cache is replicated across the whole cluster and the serialized shape
    /// of [`JWKSPublicKey`] changes with releases, which is the same case the `.well-known`
    /// document covers with its versioned index.
    pub async fn find_certs_cached(
        encoding: ContentEncoding,
        shape: CertsShape,
    ) -> Result<JWKSCached, Error> {
        let idx = Self::certs_cache_key(encoding, shape);
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::App, &idx).await? {
            return Ok(slf);
        }

        let (etag, body) = Self::find_certs_body(shape).await?;
        let slf = JWKSCached {
            etag,
            encoding,
            data: encoding.compress(body.as_bytes()).await?,
        };

        client.put(Cache::App, &idx, &slf, CACHE_TTL_APP).await?;

        Ok(slf)
    }

    /// Every `/oidc/certs` cache key this build writes, for the key rotation and the cleanup
    /// scheduler. Each of them is built from the whole `jwks` table and is invalid with it.
    #[must_use]
    pub fn certs_cache_keys() -> Vec<String> {
        let mut keys = Vec::with_capacity((ENCODINGS * CERTS_SHAPES) as usize);
        for encoding in [
            ContentEncoding::Identity,
            ContentEncoding::Br,
            ContentEncoding::Gzip,
        ] {
            for flags in 0..CERTS_SHAPES {
                let shape = CertsShape {
                    skip_okp: flags & 0b001 != 0,
                    skip_akp: flags & 0b010 != 0,
                    rfc_9864: flags & 0b100 != 0,
                };
                keys.push(Self::certs_cache_key(encoding, shape));
            }
        }
        keys
    }

    fn certs_cache_key(encoding: ContentEncoding, shape: CertsShape) -> String {
        format!(
            "{}-{}{}{}-{}",
            IDX_JWKS_CERTS,
            u8::from(shape.skip_okp),
            u8::from(shape.skip_akp),
            u8::from(shape.rfc_9864),
            encoding.cache_code(),
        )
    }

    /// The `/oidc/certs` body for a single request shape as `(etag, body)`.
    ///
    /// The `ETag` is the SHA-256 of the body: a rotation always creates new random `kid`s, and
    /// every shape has its own serialization, so anything that would change what a client
    /// receives changes the tag.
    async fn find_certs_body(shape: CertsShape) -> Result<(String, String), Error> {
        let mut slf = Self::find_pk().await?;

        if shape.skip_okp {
            slf.keys.retain(|k| k.kty != JwkKeyPairType::OKP);
        }
        if shape.skip_akp {
            slf.keys.retain(|k| k.kty != JwkKeyPairType::AKP);
        }

        let body = serde_json::to_string(&slf.into_certs(shape.rfc_9864))
            .map_err(|err| Error::internal(format!("Cannot serialize JWKS: {err}")))?;
        let etag = base64_url_encode(hmac_sha256::Hash::hash(body.as_bytes()).as_slice());

        Ok((etag, body))
    }
}

/// A shape of the `/oidc/certs` collection response: which key types it contains, and how
/// `Ed25519` is serialized.
#[derive(Clone, Copy, Debug)]
pub struct CertsShape {
    pub skip_okp: bool,
    pub skip_akp: bool,
    pub rfc_9864: bool,
}

/// A `/oidc/certs` response that is stored in the cache pre-compressed, with everything the
/// handler needs to serve it as it is.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct JWKSCached {
    pub etag: String,
    pub encoding: ContentEncoding,
    pub data: Vec<u8>,
}

impl JWKS {
    /// Decodes the key set of another issuer key by key and keeps the usable ones. Issuers are free
    /// to publish keys of types and algorithms Rauthy does not support beside the ones it does.
    ///
    /// # Errors
    ///
    /// If `body` is not a key set at all, or does not contain a single usable key.
    fn from_remote(body: &[u8], url: &str) -> Result<Self, Error> {
        let mut jwks = serde_json::from_slice::<serde_json::Value>(body).map_err(|err| {
            error!(?err, url, "decoding remote JWKS");
            Error::connection("Error decoding remote JWKS")
        })?;
        let Some(serde_json::Value::Array(raw_keys)) =
            jwks.get_mut("keys").map(serde_json::Value::take)
        else {
            error!(url, "No `keys` array in remote JWKS");
            return Err(Error::connection("Error decoding remote JWKS"));
        };

        // clamped, the number of keys is controlled by the remote server
        let mut keys = Vec::with_capacity(min(raw_keys.len(), 16));
        for raw_key in raw_keys {
            let key = match serde_json::from_value::<JWKSPublicKey>(raw_key) {
                Ok(key) => key,
                Err(err) => {
                    debug!(?err, url, "Skipping unsupported key in remote JWKS");
                    continue;
                }
            };
            if let Err(err) = key.validate() {
                debug!(?err, kid = ?key.kid, url, "Skipping invalid key in remote JWKS");
                continue;
            }
            keys.push(key);
        }

        if keys.is_empty() {
            error!(url, "No usable key in remote JWKS");
            return Err(Error::connection("No usable key in remote JWKS"));
        }
        Ok(Self { keys })
    }

    pub fn add_jwk(&mut self, key_pair: &JwkKeyPair) -> Result<(), Error> {
        let pub_key = JWKSPublicKey::from_key_pair(key_pair)?;
        self.keys.push(pub_key);
        Ok(())
    }

    /// Rotates and generates a whole new Set of JWKs for signing JWT Tokens
    pub async fn rotate() -> Result<(), Error> {
        info!("Starting JWKS rotation - this might take some time");

        // let key = data.enc_keys.get(&data.enc_key_active).unwrap();
        let enc_key_active = &EncKeys::get_static().enc_key_active;

        // RS256
        let jwk_plain = web::block(|| generate_rsa_pkcs8(KeySize::Rsa2048)).await??;
        let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();
        let entity = Jwk {
            kid: get_rand(24),
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            signature: JwkKeyPairAlg::RS256,
            enc_key_id: enc_key_active.clone(),
            jwk,
        };
        entity.save().await?;

        // RS384
        let jwk_plain = web::block(|| generate_rsa_pkcs8(KeySize::Rsa3072)).await??;
        let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();
        let entity = Jwk {
            kid: get_rand(24),
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            signature: JwkKeyPairAlg::RS384,
            enc_key_id: enc_key_active.clone(),
            jwk,
        };
        entity.save().await?;

        // RSA512
        let jwk_plain = web::block(|| generate_rsa_pkcs8(KeySize::Rsa4096)).await??;
        let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();
        let entity = Jwk {
            kid: get_rand(24),
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            signature: JwkKeyPairAlg::RS512,
            enc_key_id: enc_key_active.clone(),
            jwk,
        };
        entity.save().await?;

        // Ed25519
        let jwk_plain = web::block(ed25519_compact::KeyPair::generate).await?;
        let jwk = EncValue::encrypt(jwk_plain.sk.to_der().as_slice())?
            .into_bytes()
            .to_vec();
        let entity = Jwk {
            kid: get_rand(24),
            created_at: OffsetDateTime::now_utc().unix_timestamp(),
            signature: JwkKeyPairAlg::EdDSA,
            enc_key_id: enc_key_active.clone(),
            jwk,
        };
        entity.save().await?;

        // ML-DSA-44 / ML-DSA-65, behind the same `access.pqc_signatures_enabled` switch as the
        // bootstrap.
        if RauthyConfig::get().vars.access.pqc_signatures_enabled {
            for alg in [JwkKeyPairAlg::MlDsa44, JwkKeyPairAlg::MlDsa65] {
                let jwk_plain = web::block(move || generate_mldsa_seed(alg)).await??;
                let jwk = EncValue::encrypt(&jwk_plain)?.into_bytes().to_vec();
                let entity = Jwk {
                    kid: get_rand(24),
                    created_at: OffsetDateTime::now_utc().unix_timestamp(),
                    signature: alg,
                    enc_key_id: enc_key_active.clone(),
                    jwk,
                };
                entity.save().await?;
            }
        }

        // clear all latest_jwk from cache, plus the all_certs / JWKS cache and the pre-compressed
        // `/oidc/certs` bodies
        //
        // The explicit `Cow<'static, str>` is what pins the keys to `'static`, which the
        // `jwks_auto_rotate` scheduler task needs for its spawned future.
        //
        // Every algorithm and every `/oidc/certs` shape is invalidated, also the ones that were not
        // generated above: the switch can be flipped in both directions, and a stale `find_latest`
        // entry must never outlive it.
        let certs_keys = Self::certs_cache_keys();
        let mut cache_entries: Vec<(Cache, Option<Cow<'static, str>>)> =
            Vec::with_capacity(1 + certs_keys.len() + ALGS.len());
        cache_entries.push((Cache::App, Some(Cow::Borrowed(IDX_JWKS))));
        cache_entries.extend(
            certs_keys
                .into_iter()
                .map(|key| (Cache::App, Some(Cow::Owned(key)))),
        );
        for alg in ALGS {
            cache_entries.push((
                Cache::App,
                Some(Cow::Owned(format!("{IDX_JWK_LATEST}{}", alg.as_str()))),
            ));
        }
        DB::cache_delete_delayed(cache_entries).await?;

        info!("Finished JWKS rotation");

        RauthyConfig::get()
            .tx_events
            .send_async(Event::jwks_rotated())
            .await
            .unwrap();

        Ok(())
    }

    #[inline]
    #[must_use]
    pub fn into_certs(self, fmt_rfc_9864: bool) -> JWKSCerts {
        let mut keys = Vec::with_capacity(self.keys.len());
        for k in self.keys {
            keys.push(k.into_pub_cert(fmt_rfc_9864));
        }
        JWKSCerts { keys }
    }
}

/// The JWKS of another issuer and how its keys are cached.
#[derive(Debug)]
pub struct RemoteJwks<'a> {
    /// A cached key is only ever returned for the owner it was fetched with, because different
    /// issuers may use the same `kid`.
    cache_owner: CacheOwner<'a>,
    key_ttl: Duration,
    /// The URL to fetch or the location of the file, also for logs. It may contain credentials and
    /// must not be put into a returned error.
    url: &'a str,
    source: JwksSource<'a>,
}

/// Whether a JWKS may be fetched with `http://`. The caller says whether the global HTTP client
/// allows plain HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainHttp {
    /// `http://...` is accepted as well, and a credential is sent unencrypted.
    Allowed,
    Denied,
}

/// Auth providers and trusted issuers choose their ids independently, so the same id must never
/// lead to the same cache key.
#[derive(Debug)]
enum CacheOwner<'a> {
    Provider(&'a str),
    Issuer(&'a str),
}

#[derive(Debug)]
enum JwksSource<'a> {
    /// Fetched from the `url` of the [`RemoteJwks`], with the credential if there is one.
    Http(Option<&'a JwksCredential>),
    File(&'a Path),
}

impl<'a> TryFrom<&'a AuthProvider> for RemoteJwks<'a> {
    type Error = Error;

    fn try_from(provider: &'a AuthProvider) -> Result<Self, Self::Error> {
        let Some(url) = &provider.jwks_endpoint else {
            return Err(Error::internal(
                "this provider has no configured `jwks_endpoint` for token validation",
            ));
        };
        Ok(Self {
            cache_owner: CacheOwner::Provider(&provider.id),
            key_ttl: PROVIDER_JWKS_KEY_TTL,
            url,
            source: JwksSource::Http(None),
        })
    }
}

/// The location of the JWKS of a trusted issuer, see [`RemoteJwks::from_location`].
#[derive(Debug, Clone, Copy)]
pub struct IssuerJwks<'a> {
    /// The unique id of the trusted issuer.
    pub issuer_id: &'a str,
    /// Either `https://...`, `http://...` if `plain_http` allows it, or `file:` with an absolute
    /// path.
    pub location: &'a str,
    /// Only for an HTTP location.
    pub credential: Option<&'a JwksCredential>,
    /// How long a fetched key is cached.
    pub key_ttl: Duration,
    pub plain_http: PlainHttp,
}

impl<'a> RemoteJwks<'a> {
    /// The JWKS of a trusted issuer. In a `file:` location, the path must be absolute and is taken
    /// literally, and `file:/path` is its only notation: in `file://path`, the first segment would
    /// be a host. In a cluster, the file must be the same on all nodes, because the keys are
    /// cached for the whole cluster. They are cached by the issuer id and the location, so issuers
    /// with the same location do not share keys, whatever their credential is, and keys from a
    /// location that was replaced under the same id, for example because it was compromised, are
    /// not trusted any longer.
    ///
    /// # Errors
    ///
    /// If the location is anything else, a URL with a username, a password or a fragment, or a
    /// file with a credential; `http://` is an error as well with [`PlainHttp::Denied`]. The
    /// message does not contain the location, because it may contain a password.
    pub fn from_location(params: IssuerJwks<'a>) -> Result<Self, Error> {
        let IssuerJwks {
            issuer_id,
            location,
            credential,
            key_ttl,
            plain_http,
        } = params;
        let source = if let Some(path) = location.strip_prefix("file:") {
            if !path.starts_with('/') || path.starts_with("//") {
                return Err(Error::bad_request(
                    "A JWKS file must be given with its absolute path: `file:/path/to/jwks.json`",
                ));
            }
            if credential.is_some() {
                return Err(Error::bad_request("A JWKS file cannot have a credential"));
            }
            JwksSource::File(Path::new(path))
        } else if let Some(rest) = location.strip_prefix("https://").or_else(|| {
            location
                .strip_prefix("http://")
                .filter(|_| plain_http == PlainHttp::Allowed)
        }) {
            // the URL parser drops these characters
            if rest.contains(['\t', '\n', '\r']) {
                return Err(Error::bad_request(
                    "The JWKS URL must not contain tabs or line breaks",
                ));
            }
            // the URL parser skips additional slashes and takes the first path segment as the host
            if rest.starts_with(['/', '\\']) {
                return Err(Error::bad_request("The JWKS URL has no host"));
            }
            // an `http://` URL gets the very same checks as its https variant
            validate_https_url(&format!("https://{rest}"))
                .map_err(|err| Error::bad_request(format!("Invalid JWKS URL: {err}")))?;
            JwksSource::Http(credential)
        } else {
            return Err(Error::bad_request(if plain_http == PlainHttp::Allowed {
                "The JWKS location must start with `https://`, `http://` or `file:`"
            } else {
                "The JWKS location must start with `https://` or `file:`"
            }));
        };

        Ok(Self {
            cache_owner: CacheOwner::Issuer(issuer_id),
            key_ttl,
            url: location,
            source,
        })
    }

    /// The key of the JWK with `kid`, or without one, of the claim on an inflight fetch.
    fn cache_key(&self, kid: Option<&str>) -> String {
        // The id and the location come with their length, so no other id, location or `kid` can
        // lead to the same key.
        let owner = match self.cache_owner {
            CacheOwner::Provider(id) => format!("provider_{}_{id}", id.len()),
            CacheOwner::Issuer(id) => {
                format!("issuer_{}_{id}_{}_{}", id.len(), self.url.len(), self.url)
            }
        };
        match kid {
            Some(kid) => format!("{owner}_kid_{kid}"),
            None => format!("{owner}_inflight"),
        }
    }

    async fn fetch(&self) -> Result<JWKS, Error> {
        use crate::http_client::ReqwestResponseExt;

        let url = self.url;
        let body = match self.source {
            JwksSource::Http(credential) => {
                // With the global HTTP client, plain HTTP and invalid certificates are accepted if
                // `http_client.danger_unencrypted` and `http_client.danger_insecure` say so. It
                // follows redirects. `reqwest` 0.13.5 drops the credential on the hop to another
                // host, but sends it again if that host redirects once more to itself.
                let mut req = http_client()
                    .get(url)
                    .header(CONTENT_TYPE, APPLICATION_JSON);
                if let Some(credential) = credential {
                    req = req.header(AUTHORIZATION, credential.authorization().await?);
                }

                let res = match req.send().await {
                    Ok(res) if res.status().is_success() => res,
                    Ok(res) => {
                        error!(
                            status = ?res.status(),
                            url = res.url().as_str(),
                            "fetching remote JWKS"
                        );
                        return Err(Error::connection("Error fetching remote JWKS"));
                    }
                    Err(err) => {
                        error!(?err, "fetching remote JWKS");
                        return Err(Error::connection("Error fetching remote JWKS"));
                    }
                };

                res.body_collect(url, REMOTE_JWKS_MAX_BYTES, "remote JWKS")
                    .await
                    .map_err(|err| Error::connection(err.message))?
            }
            JwksSource::File(path) => {
                read_file_bounded(path, REMOTE_JWKS_MAX_BYTES, "JWKS file").await?
            }
        };
        JWKS::from_remote(&body, url)
    }
}

/// The credential for a JWKS endpoint that only answers authenticated callers.
#[derive(Debug)]
pub struct JwksCredential(CredentialSource);

#[derive(Debug)]
enum CredentialSource {
    /// Marked as sensitive, which hides the value in `Debug`.
    Inline(header::HeaderValue),
    /// Read again for each fetch, because the file may be rotated.
    File { path: PathBuf, scheme: String },
}

impl JwksCredential {
    /// The `scheme` defaults to `Bearer`.
    ///
    /// # Errors
    ///
    /// If the `scheme` is not a single word, or the `secret` is empty or not valid in an HTTP
    /// header. The message does not contain the `secret`.
    pub fn from_inline(secret: &str, scheme: Option<&str>) -> Result<Self, Error> {
        let value = Self::header_value(Self::parse_scheme(scheme)?, secret.as_bytes())
            .map_err(|reason| Error::bad_request(format!("The inline JWKS credential {reason}")))?;
        Ok(Self(CredentialSource::Inline(value)))
    }

    /// The file is read again for each fetch. The `scheme` defaults to `Bearer`.
    ///
    /// # Errors
    ///
    /// If the `scheme` is not a single word.
    pub fn from_file(path: PathBuf, scheme: Option<&str>) -> Result<Self, Error> {
        let scheme = Self::parse_scheme(scheme)?.to_string();
        Ok(Self(CredentialSource::File { path, scheme }))
    }

    async fn authorization(&self) -> Result<header::HeaderValue, Error> {
        match &self.0 {
            CredentialSource::Inline(value) => Ok(value.clone()),
            CredentialSource::File { path, scheme } => {
                let secret =
                    read_file_bounded(path, JWKS_CREDENTIAL_MAX_BYTES, "JWKS credential file")
                        .await?;
                Self::header_value(scheme, &secret).map_err(|reason| {
                    error!(?path, reason, "invalid JWKS credential file");
                    Error::connection(format!("The JWKS credential file {reason}"))
                })
            }
        }
    }

    /// Only the token characters of RFC 9110 are allowed in a scheme.
    fn parse_scheme(scheme: Option<&str>) -> Result<&str, Error> {
        let scheme = scheme.unwrap_or(TOKEN_BEARER);
        let is_token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        if scheme.is_empty() || !scheme.bytes().all(is_token) {
            return Err(Error::bad_request(
                "The scheme of a JWKS credential must be a single word like `Bearer`",
            ));
        }
        Ok(scheme)
    }

    /// The sensitive `Authorization` value for `secret` without surrounding whitespace. The error
    /// is the reason only and never contains the secret.
    fn header_value(scheme: &str, secret: &[u8]) -> Result<header::HeaderValue, &'static str> {
        let secret = secret.trim_ascii();
        if secret.is_empty() {
            return Err("is empty");
        }
        let mut value = str::from_utf8(secret)
            .ok()
            .and_then(|secret| header::HeaderValue::try_from(format!("{scheme} {secret}")).ok())
            .ok_or("contains characters that are not allowed in an HTTP header")?;
        value.set_sensitive(true);
        Ok(value)
    }
}

/// Reads a file of at most `max_bytes`. The path is only logged and not part of an error.
async fn read_file_bounded(path: &Path, max_bytes: usize, what: &str) -> Result<Vec<u8>, Error> {
    let cannot_read = |err: io::Error| {
        error!(?err, ?path, what, "reading file");
        Error::connection(format!("Cannot read the {what}"))
    };

    let file = fs::File::open(path).await.map_err(cannot_read)?;
    let mut bytes = Vec::with_capacity(4096);
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(cannot_read)?;
    if bytes.len() > max_bytes {
        return Err(cannot_read(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("exceeds {max_bytes} bytes"),
        )));
    }
    Ok(bytes)
}

// Note: do not add `serde(skip_serializing_if = "Option::is_none")` here.
// This will lead to cache errors when deserializing the JWKS with bincode.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JWKSPublicKey {
    pub kty: JwkKeyPairType,
    pub alg: Option<JwkKeyPairAlg>,
    pub crv: Option<String>, // Ed25519
    pub kid: Option<String>,
    pub n: Option<String>,       // RSA
    pub e: Option<String>,       // RSA
    pub x: Option<String>,       // OKP
    pub pub_key: Option<String>, // AKP
}

impl JWKSPublicKey {
    #[inline]
    pub fn alg(&self) -> Result<&JwkKeyPairAlg, Error> {
        if let Some(alg) = &self.alg {
            Ok(alg)
        } else {
            Err(Error::internal("No 'alg' in JwkKeyPublicKey"))
        }
    }

    #[inline]
    pub fn n(&self) -> Result<Vec<u8>, Error> {
        if let Some(n) = &self.n {
            let mut decoded = base64_url_no_pad_decode(n)?;
            strip_leading_zeros(&mut decoded);
            Ok(decoded)
        } else {
            Err(Error::internal("No 'n' in JwkKeyPublicKey"))
        }
    }

    #[inline]
    pub fn e(&self) -> Result<Vec<u8>, Error> {
        if let Some(e) = &self.e {
            let mut decoded = base64_url_no_pad_decode(e)?;
            strip_leading_zeros(&mut decoded);
            Ok(decoded)
        } else {
            Err(Error::internal("No 'e' in JwkKeyPublicKey"))
        }
    }

    #[inline]
    pub fn x(&self) -> Result<Vec<u8>, Error> {
        if let Some(x) = &self.x {
            Ok(base64_url_no_pad_decode(x)?)
        } else {
            Err(Error::internal("No 'x' in JwkKeyPublicKey"))
        }
    }

    /// The decoded RFC 9964 `pub` member of an `AKP` key - the raw FIPS 204 `pkEncode`.
    #[inline]
    pub fn pub_key(&self) -> Result<Vec<u8>, Error> {
        if let Some(pk) = &self.pub_key {
            Ok(base64_url_no_pad_decode(pk)?)
        } else {
            Err(Error::internal("No 'pub' in JwkKeyPublicKey"))
        }
    }

    #[inline]
    pub fn from_key_pair(key_pair: &JwkKeyPair) -> Result<Self, Error> {
        let slf = match key_pair.typ {
            JwkKeyPairAlg::RS256 | JwkKeyPairAlg::RS384 | JwkKeyPairAlg::RS512 => {
                let key = RsaKeyPair::from_pkcs8(&key_pair.bytes)?;
                let pubkey = PublicKeyComponents::<Vec<u8>>::from(key.public_key());
                Self {
                    kty: JwkKeyPairType::RSA,
                    alg: Some(key_pair.typ),
                    crv: None,
                    kid: Some(key_pair.kid.clone()),
                    n: Some(base64_url_encode(&pubkey.n)),
                    e: Some(base64_url_encode(&pubkey.e)),
                    x: None,
                    pub_key: None,
                }
            }
            JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519 => {
                let key = ed25519_compact::SecretKey::from_der(&key_pair.bytes)?;
                let x = base64_url_encode(key.public_key().as_slice());
                Self {
                    kty: JwkKeyPairType::OKP,
                    alg: Some(key_pair.typ),
                    crv: Some("Ed25519".to_string()),
                    kid: Some(key_pair.kid.clone()),
                    n: None,
                    e: None,
                    x: Some(x),
                    pub_key: None,
                }
            }
            JwkKeyPairAlg::MlDsa44 | JwkKeyPairAlg::MlDsa65 | JwkKeyPairAlg::MlDsa87 => {
                let pub_key = mldsa_pub_key(&key_pair.bytes, key_pair.typ)?;
                Self {
                    kty: JwkKeyPairType::AKP,
                    alg: Some(key_pair.typ),
                    crv: None,
                    kid: Some(key_pair.kid.clone()),
                    n: None,
                    e: None,
                    x: None,
                    pub_key: Some(base64_url_encode(&pub_key)),
                }
            }
        };

        Ok(slf)
    }

    /// Returns the JWK with `kid` from the JWKS of `remote`, caching every valid key of
    /// a fetched set per kid. Concurrent requests that miss the kid cache wait on an inflight
    /// claim instead of fetching again and time out with a Connection error if the kid never
    /// appears. Failures are never cached, gating an outage to one retry per claim TTL.
    pub async fn fetch_remote(remote: &RemoteJwks<'_>, kid: &str) -> Result<Self, Error> {
        let client = DB::hql();

        let kid_key = remote.cache_key(Some(kid));
        if let Some(key) = client
            .get::<_, _, Self>(Cache::JwksRemote, &kid_key)
            .await?
        {
            return Ok(key);
        }

        let key_fetch = remote.cache_key(None);
        if client
            .get_bytes::<_, _>(Cache::JwksRemote, &key_fetch)
            .await?
            .is_some()
            || client
                .replace_bytes::<_, _>(Cache::JwksRemote, &key_fetch, Vec::default(), Some(10))
                .await?
                .is_some()
        {
            return Self::wait_for_kid(kid_key).await;
        }

        // This request owns the fetch. A failure writes nothing and leaves the claim to its
        // expiry, which gates outage retries to one takeover attempt per claim TTL.
        let jwks = remote.fetch().await?;

        let mut key_resp = None;
        for key in jwks.keys {
            let Some(key_kid) = &key.kid else {
                continue;
            };

            client
                .put(
                    Cache::JwksRemote,
                    remote.cache_key(Some(key_kid)),
                    &key,
                    Some(remote.key_ttl.as_secs() as i64),
                )
                .await?;

            if key_kid == kid {
                key_resp = Some(key);
            }
        }

        match key_resp {
            Some(k) => Ok(k),
            None => Err(Error::not_found("cannot find given `kid` in JWKS")),
        }
    }

    async fn wait_for_kid(kid_key: String) -> Result<JWKSPublicKey, Error> {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(key) = DB::hql()
                .get::<_, _, Self>(Cache::JwksRemote, &kid_key)
                .await?
            {
                return Ok(key);
            }
        }

        Err(Error::connection(
            "timeout while waiting for the remote JWKS fetch",
        ))
    }

    /// Creates a JWK thumbprint by https://datatracker.ietf.org/doc/html/rfc7638
    pub fn fingerprint(&self) -> Result<String, Error> {
        let s = match self.kty {
            JwkKeyPairType::RSA => {
                if self.e.is_none() || self.n.is_none() {
                    return Err(Error::internal(
                        "Incorrect format for RSA JWK: e / n missing",
                    ));
                }

                // mandatory keys for RSA are in order: e, kty, n
                let e = self.e.as_deref().unwrap();
                let n = self.n.as_deref().unwrap();
                format!(
                    "{{\"e\":\"{e}\",\"kty\":\"{}\",\"n\":\"{n}\"}}",
                    self.kty.as_str(),
                )
            }

            JwkKeyPairType::OKP => {
                if self.crv.is_none() || self.x.is_none() {
                    return Err(Error::internal(
                        "Incorrect format for OKP JWK: crv / x missing",
                    ));
                }

                // mandatory keys for OKP are in order: crv, kty, x
                let crv = self.crv.as_deref().unwrap();
                let x = self.x.as_deref().unwrap();
                format!(
                    "{{\"crv\":\"{crv}\",\"kty\":\"{}\",\"x\":\"{x}\"}}",
                    self.kty.as_str(),
                )
            }

            JwkKeyPairType::AKP => {
                let (Some(alg), Some(pub_key)) = (&self.alg, &self.pub_key) else {
                    return Err(Error::internal(
                        "Incorrect format for AKP JWK: alg / pub missing",
                    ));
                };

                // RFC 9964 § 6: mandatory keys for AKP are in order: alg, kty, pub
                format!(
                    "{{\"alg\":\"{alg}\",\"kty\":\"{}\",\"pub\":\"{pub_key}\"}}",
                    self.kty.as_str(),
                )
            }
        };

        let hash = hmac_sha256::Hash::hash(s.as_bytes());
        let b64 = base64_url_encode(hash.as_slice());
        Ok(b64)
    }

    /// Validates a reconstructed key from a remote location against Rauthy's supported values.
    pub fn validate(&self) -> Result<(), Error> {
        match &self.alg {
            None => Err(Error::bad_request("No 'alg' for JWK")),
            Some(alg) => {
                match self.kty {
                    JwkKeyPairType::RSA => {
                        if !matches!(
                            alg,
                            JwkKeyPairAlg::RS256 | JwkKeyPairAlg::RS384 | JwkKeyPairAlg::RS512
                        ) {
                            return Err(Error::bad_request(
                                "RSA kty must have an RS256 / RS384 / RS512 alg",
                            ));
                        }

                        if self.n.is_none() || self.e.is_none() {
                            return Err(Error::bad_request("No public key components for RSA key"));
                        }

                        if self.x.is_some() {
                            return Err(Error::bad_request(
                                "RSA key cannot have 'x' public key component",
                            ));
                        }
                    }

                    JwkKeyPairType::OKP => {
                        if alg != &JwkKeyPairAlg::EdDSA {
                            return Err(Error::bad_request("OKP kty must have EdDSA alg"));
                        }

                        if self.crv.is_none() {
                            return Err(Error::bad_request("OKP kty must have 'crv'"));
                        }
                        if let Some(crv) = &self.crv
                            && crv != "Ed25519"
                        {
                            return Err(Error::bad_request(
                                "Only 'Ed25519' for 'crv' is supported",
                            ));
                        }

                        if self.n.is_some() || self.e.is_some() {
                            return Err(Error::bad_request(
                                "EdDSA key cannot have 'n' or 'e' public key components",
                            ));
                        }

                        if self.x.is_none() {
                            return Err(Error::bad_request(
                                "OKP key must have 'x' public key component",
                            ));
                        }
                    }

                    JwkKeyPairType::AKP => {
                        let Some(pub_len) = alg.mldsa_pub_len() else {
                            return Err(Error::bad_request("AKP kty must have an ML-DSA alg"));
                        };

                        if self.n.is_some() || self.e.is_some() || self.x.is_some() {
                            return Err(Error::bad_request(
                                "AKP key cannot have 'n', 'e' or 'x' public key components",
                            ));
                        }

                        // RFC 9964 § 7.3: the length of `pub` is validated against the parameter
                        // set that `alg` claims.
                        let pub_key = self.pub_key()?;
                        if pub_key.len() != pub_len {
                            return Err(Error::bad_request(format!(
                                "Invalid 'pub' length for {alg}: expected {pub_len} bytes"
                            )));
                        }
                    }
                }

                Ok(())
            }
        }
    }

    #[must_use]
    pub fn into_pub_cert(self, fmt_rfc_9864: bool) -> JWKSPublicKeyCerts {
        let kty = match self.kty {
            JwkKeyPairType::RSA => rauthy_api_types::oidc::JwkKeyPairType::RSA,
            JwkKeyPairType::OKP => rauthy_api_types::oidc::JwkKeyPairType::OKP,
            JwkKeyPairType::AKP => rauthy_api_types::oidc::JwkKeyPairType::AKP,
        };
        let alg = match self.alg.unwrap_or_default() {
            JwkKeyPairAlg::RS256 => rauthy_api_types::oidc::JwkKeyPairAlg::RS256,
            JwkKeyPairAlg::RS384 => rauthy_api_types::oidc::JwkKeyPairAlg::RS384,
            JwkKeyPairAlg::RS512 => rauthy_api_types::oidc::JwkKeyPairAlg::RS512,
            JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519 => {
                if fmt_rfc_9864 {
                    rauthy_api_types::oidc::JwkKeyPairAlg::Ed25519
                } else {
                    rauthy_api_types::oidc::JwkKeyPairAlg::EdDSA
                }
            }
            JwkKeyPairAlg::MlDsa44 => rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa44,
            JwkKeyPairAlg::MlDsa65 => rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa65,
            JwkKeyPairAlg::MlDsa87 => rauthy_api_types::oidc::JwkKeyPairAlg::MlDsa87,
        };

        JWKSPublicKeyCerts {
            kty,
            _use: "sig",
            alg,
            crv: self.crv,
            kid: self.kid,
            n: self.n,
            e: self.e,
            x: self.x,
            pub_key: self.pub_key,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct JwkKeyPair {
    pub kid: String,
    pub typ: JwkKeyPairAlg,
    pub bytes: Vec<u8>,
}

impl Debug for JwkKeyPair {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "JwkKeyPair {{ kid: {}, typ: {}, bytes: <hidden> }}",
            self.kid, self.typ
        )
    }
}

impl JwkKeyPair {
    // Decrypts a Json Web Key which is in an encrypted format from inside the database
    pub fn decrypt(jwk_entity: &Jwk, key_pair_type: JwkKeyPairAlg) -> Result<Self, Error> {
        let jwk_decrypted = EncValue::try_from(jwk_entity.jwk.clone())?
            .decrypt()?
            .to_vec();

        Ok(Self {
            kid: jwk_entity.kid.clone(),
            typ: key_pair_type,
            bytes: jwk_decrypted,
        })
    }

    // Returns a JWK by a given Key Identifier (kid)
    pub async fn find(kid: String) -> Result<Self, Error> {
        let idx = format!("{IDX_JWK_KID}{kid}");
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::App, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(Jwk, "SELECT * FROM jwks WHERE kid = $1");
        let jwk: Jwk = if is_hiqlite() {
            client.query_map_one(sql, params!(kid)).await?
        } else {
            DB::pg_query_one(sql, &[&kid]).await?
        };

        let kp = JwkKeyPair::decrypt(&jwk, jwk.signature)?;
        client.put(Cache::App, idx, &kp, CACHE_TTL_APP).await?;

        Ok(kp)
    }

    // TODO add an index (signature, created_at) with the next round of DB migrations
    // Returns the latest JWK (especially important after a [JWK Rotation](crate::api::rotate_jwk)
    // by a given algorithm.
    pub async fn find_latest(key_pair_alg: JwkKeyPairAlg) -> Result<Self, Error> {
        let idx = format!("{}{}", IDX_JWK_LATEST, key_pair_alg.as_str());
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::App, &idx).await? {
            return Ok(slf);
        }

        let signature = match &key_pair_alg {
            // Ed25519 keys are always stored as EdDSA. They mean the same thing,
            // just different standards.
            JwkKeyPairAlg::Ed25519 => &JwkKeyPairAlg::EdDSA,
            alg => alg,
        }
        .as_str()
        .to_string();

        let sql = sql_map!(
            Jwk,
            r"
SELECT * FROM jwks
WHERE signature = $1
ORDER BY created_at DESC
LIMIT 1"
        );

        let jwk_latest: Jwk = if is_hiqlite() {
            client.query_map_one(sql, params!(signature)).await?
        } else {
            DB::pg_query_one(sql, &[&signature]).await?
        };

        let jwk = JwkKeyPair::decrypt(&jwk_latest, key_pair_alg)?;
        client.put(Cache::App, idx, &jwk, CACHE_TTL_APP).await?;

        Ok(jwk)
    }
}

impl JwkKeyPair {
    pub fn sign(&self, input: &[u8]) -> Result<Vec<u8>, Error> {
        match self.typ {
            JwkKeyPairAlg::RS256 => rsa_sign(&self.bytes, &RSA_PKCS1_SHA256, input),
            JwkKeyPairAlg::RS384 => rsa_sign(&self.bytes, &RSA_PKCS1_SHA384, input),
            JwkKeyPairAlg::RS512 => rsa_sign(&self.bytes, &RSA_PKCS1_SHA512, input),

            JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519 => {
                let key = ed25519_compact::SecretKey::from_der(&self.bytes)?;
                let sig = key.sign(input, Some(Noise::generate()));
                Ok(sig.to_vec())
            }

            JwkKeyPairAlg::MlDsa44 | JwkKeyPairAlg::MlDsa65 | JwkKeyPairAlg::MlDsa87 => {
                mldsa_sign(&self.bytes, self.typ, input)
            }
        }
    }

    /// Verify the signature for a JWT token.
    ///
    /// Returns the `<header>.<claims>` string  on success.
    ///
    /// Note: This function is a little bit of duplicated code from the
    /// `JWKSPublicKey::validate_token_signature()` which is almost the same. The reason of the
    /// duplicate is that the `JWKSPublicKey` contains the public key components b64 encoded
    /// and the conversion each time would be an unnecessary overhead. `JWKSPublicKey` should
    /// only be used for validation from remote JWKs.
    pub fn verify_token<'a>(&self, token: &'a str, buf: &mut Vec<u8>) -> Result<&'a str, Error> {
        debug_assert!(buf.is_empty());

        let (message, sig) = token
            .rsplit_once('.')
            .ok_or_else(|| Error::bad_request("Malformed token"))?;

        base64_url_no_pad_decode_buf(sig, buf)?;

        match self.typ {
            JwkKeyPairAlg::RS256 | JwkKeyPairAlg::RS384 | JwkKeyPairAlg::RS512 => {
                let key = RsaKeyPair::from_pkcs8(&self.bytes)?;
                let params = rsa_verify_params(self.typ);
                if UnparsedPublicKey::new(params, key.public_key().as_ref())
                    .verify(message.as_bytes(), buf)
                    .is_ok()
                {
                    return Ok(message);
                }
            }

            JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519 => {
                let skey = ed25519_compact::SecretKey::from_der(&self.bytes)?;
                let signature = ed25519_compact::Signature::from_slice(buf)?;
                if skey.public_key().verify(message, &signature).is_ok() {
                    return Ok(message);
                }
            }

            alg @ (JwkKeyPairAlg::MlDsa44 | JwkKeyPairAlg::MlDsa65 | JwkKeyPairAlg::MlDsa87) => {
                let pub_key = mldsa_pub_key(&self.bytes, alg)?;
                if mldsa_verify(&pub_key, alg, message, buf) {
                    return Ok(message);
                }
            }
        }

        warn!("JWT Token validation error");
        Err(Error::unauthorized("Invalid JWT Token signature"))
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub enum JwkKeyPairType {
    RSA,
    #[default]
    OKP,
    /// RFC 9964 § 3 "Algorithm Key Pair" - ML-DSA and future post-quantum algorithms.
    AKP,
}

impl JwkKeyPairType {
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            JwkKeyPairType::RSA => "RSA",
            JwkKeyPairType::OKP => "OKP",
            JwkKeyPairType::AKP => "AKP",
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum JwkKeyPairAlg {
    RS256,
    RS384,
    RS512,
    // This is the "old" or current notation for Ed25519
    #[default]
    EdDSA,
    // This is the newer, specific notation for EdDSA (RFC 9864).
    Ed25519,
    // FIPS 204 ML-DSA, registered as JOSE algorithms by RFC 9964 § 8.1.5.
    #[serde(rename = "ML-DSA-44")]
    MlDsa44,
    #[serde(rename = "ML-DSA-65")]
    MlDsa65,
    #[serde(rename = "ML-DSA-87")]
    MlDsa87,
}

impl From<String> for JwkKeyPairAlg {
    fn from(value: String) -> Self {
        match value.as_str() {
            "RS256" => JwkKeyPairAlg::RS256,
            "RS384" => JwkKeyPairAlg::RS384,
            "RS512" => JwkKeyPairAlg::RS512,
            "EdDSA" => JwkKeyPairAlg::EdDSA,
            "Ed25519" => JwkKeyPairAlg::Ed25519,
            "ML-DSA-44" => JwkKeyPairAlg::MlDsa44,
            "ML-DSA-65" => JwkKeyPairAlg::MlDsa65,
            "ML-DSA-87" => JwkKeyPairAlg::MlDsa87,
            _ => {
                debug_assert!(false, "unknown signature in database: {value}");
                JwkKeyPairAlg::default()
            }
        }
    }
}

impl postgres_types::FromSql<'_> for JwkKeyPairAlg {
    fn from_sql(_ty: &Type, raw: &[u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        let sig = String::from_utf8_lossy(raw);
        let slf = JwkKeyPairAlg::from_str(sig.as_ref()).expect("corrupted signature in database");
        Ok(slf)
    }

    fn accepts(ty: &Type) -> bool {
        // TEXT or VARCHAR
        ty.eq(&Type::from_oid(tokio_postgres::types::Oid::from(25u32)).unwrap())
            || ty.eq(&Type::from_oid(tokio_postgres::types::Oid::from(1043u32)).unwrap())
    }
}

impl JwkKeyPairAlg {
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            JwkKeyPairAlg::RS256 => "RS256",
            JwkKeyPairAlg::RS384 => "RS384",
            JwkKeyPairAlg::RS512 => "RS512",
            JwkKeyPairAlg::EdDSA => "EdDSA",
            JwkKeyPairAlg::Ed25519 => "Ed25519",
            JwkKeyPairAlg::MlDsa44 => "ML-DSA-44",
            JwkKeyPairAlg::MlDsa65 => "ML-DSA-65",
            JwkKeyPairAlg::MlDsa87 => "ML-DSA-87",
        }
    }

    /// The exact `pkEncode` length of an ML-DSA public key in bytes, `None` for every other
    /// algorithm. RFC 9964 § 7.3 makes validation of this length mandatory.
    #[inline]
    #[must_use]
    pub const fn mldsa_pub_len(&self) -> Option<usize> {
        match self {
            JwkKeyPairAlg::MlDsa44 => Some(1312),
            JwkKeyPairAlg::MlDsa65 => Some(1952),
            JwkKeyPairAlg::MlDsa87 => Some(2592),
            _ => None,
        }
    }

    /// Whether this algorithm may be used to verify a token whose header carries `other`.
    ///
    /// `EdDSA` (RFC 8812) and `Ed25519` (RFC 9864) name the same underlying OKP key family, so
    /// tokens carrying either spelling must validate against keys of that family. All other
    /// algorithms only match themselves exactly — no confusion between families is possible.
    /// Each ML-DSA set is a genuinely different key, so the three never cross-match.
    #[inline]
    #[must_use]
    pub fn is_compatible_with(&self, other: &Self) -> bool {
        match self {
            JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519 => {
                other == &Self::EdDSA || other == &Self::Ed25519
            }
            slf => slf == other,
        }
    }
}

impl Display for JwkKeyPairAlg {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

impl FromStr for JwkKeyPairAlg {
    type Err = Error;

    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "RS256" => Ok(JwkKeyPairAlg::RS256),
            "RS384" => Ok(JwkKeyPairAlg::RS384),
            "RS512" => Ok(JwkKeyPairAlg::RS512),
            "EdDSA" => Ok(JwkKeyPairAlg::EdDSA),
            "Ed25519" => Ok(JwkKeyPairAlg::Ed25519),
            "ML-DSA-44" => Ok(JwkKeyPairAlg::MlDsa44),
            "ML-DSA-65" => Ok(JwkKeyPairAlg::MlDsa65),
            "ML-DSA-87" => Ok(JwkKeyPairAlg::MlDsa87),
            _ => Err(Error::bad_request("Invalid JWT Token algorithm")),
        }
    }
}

impl From<JwkKeyPairAlg> for rauthy_api_types::oidc::JwkKeyPairAlg {
    #[inline]
    fn from(value: JwkKeyPairAlg) -> Self {
        match value {
            JwkKeyPairAlg::RS256 => Self::RS256,
            JwkKeyPairAlg::RS384 => Self::RS384,
            JwkKeyPairAlg::RS512 => Self::RS512,
            JwkKeyPairAlg::EdDSA => Self::EdDSA,
            JwkKeyPairAlg::Ed25519 => Self::Ed25519,
            JwkKeyPairAlg::MlDsa44 => Self::MlDsa44,
            JwkKeyPairAlg::MlDsa65 => Self::MlDsa65,
            JwkKeyPairAlg::MlDsa87 => Self::MlDsa87,
        }
    }
}

/// Generates a new RSA private key, PKCS#8 DER encoded.
pub(crate) fn generate_rsa_pkcs8(size: KeySize) -> Result<Vec<u8>, Error> {
    let key = RsaKeyPair::generate(size)?;
    Ok(key.as_der()?.as_ref().to_vec())
}

/// Generates a new ML-DSA key and returns only its seed.
///
/// # Errors
///
/// Returns an error if `alg` is not one of the ML-DSA parameter sets.
pub(crate) fn generate_mldsa_seed(alg: JwkKeyPairAlg) -> Result<Vec<u8>, Error> {
    use ml_dsa::Generate;

    let seed = match alg {
        JwkKeyPairAlg::MlDsa44 => ml_dsa::SigningKey::<ml_dsa::MlDsa44>::generate().to_seed(),
        JwkKeyPairAlg::MlDsa65 => ml_dsa::SigningKey::<ml_dsa::MlDsa65>::generate().to_seed(),
        _ => {
            return Err(Error::bad_request(format!("ML-DSA cannot sign with {alg}")));
        }
    };
    Ok(seed.to_vec())
}

fn rsa_sign(
    pkcs8: &[u8],
    encoding: &'static RsaSignatureEncoding,
    input: &[u8],
) -> Result<Vec<u8>, Error> {
    let key = RsaKeyPair::from_pkcs8(pkcs8)?;
    let mut sig = vec![0; key.public_modulus_len()];
    key.sign(encoding, &SystemRandom::new(), input, &mut sig)?;
    Ok(sig)
}

/// PKCS#1 v1.5 verification parameters for the given RSA algorithm.
pub(crate) fn rsa_verify_params(alg: JwkKeyPairAlg) -> &'static RsaParameters {
    match alg {
        JwkKeyPairAlg::RS384 => &signature::RSA_PKCS1_2048_8192_SHA384,
        JwkKeyPairAlg::RS512 => &signature::RSA_PKCS1_2048_8192_SHA512,
        _ => &signature::RSA_PKCS1_2048_8192_SHA256,
    }
}

/// `aws-lc-rs` rejects RSA public components with leading zero bytes, which some JWKS
/// endpoints emit.
fn strip_leading_zeros(bytes: &mut Vec<u8>) {
    let zeros = bytes.iter().take_while(|b| **b == 0).count();
    bytes.drain(..zeros);
}

/// RFC 9964 § 4: an ML-DSA private key is the 32-byte seed, never the expanded key, and the seed
/// has the same length for all three parameter sets.
fn mldsa_seed(bytes: &[u8]) -> Result<ml_dsa::Seed, Error> {
    ml_dsa::Seed::try_from(bytes)
        .map_err(|_| Error::bad_request("ML-DSA private key must be a 32 byte seed"))
}

fn mldsa_sign(seed: &[u8], alg: JwkKeyPairAlg, input: &[u8]) -> Result<Vec<u8>, Error> {
    let seed = mldsa_seed(seed)?;
    match alg {
        JwkKeyPairAlg::MlDsa44 => mldsa_sign_set::<ml_dsa::MlDsa44>(&seed, input),
        JwkKeyPairAlg::MlDsa65 => mldsa_sign_set::<ml_dsa::MlDsa65>(&seed, input),
        // Rauthy validates `ML-DSA-87` keys of other issuers, it never generates a key set for it,
        // and no token is ever signed with one.
        JwkKeyPairAlg::MlDsa87 => Err(Error::internal(
            "ML-DSA-87 is validated only - Rauthy never signs with it".to_string(),
        )),
        _ => Err(Error::bad_request("Not an ML-DSA algorithm")),
    }
}

/// RFC 9964 § 3: the `pub` member of an `AKP` key is the raw FIPS 204 `pkEncode` of the public key
/// that the stored seed expands to.
fn mldsa_pub_key(seed: &[u8], alg: JwkKeyPairAlg) -> Result<Vec<u8>, Error> {
    let seed = mldsa_seed(seed)?;
    match alg {
        JwkKeyPairAlg::MlDsa44 => Ok(mldsa_pub_key_set::<ml_dsa::MlDsa44>(&seed)),
        JwkKeyPairAlg::MlDsa65 => Ok(mldsa_pub_key_set::<ml_dsa::MlDsa65>(&seed)),
        JwkKeyPairAlg::MlDsa87 => Ok(mldsa_pub_key_set::<ml_dsa::MlDsa87>(&seed)),
        _ => Err(Error::bad_request("Not an ML-DSA algorithm")),
    }
}

pub(crate) fn mldsa_verify(pub_key: &[u8], alg: JwkKeyPairAlg, message: &str, sig: &[u8]) -> bool {
    match alg {
        JwkKeyPairAlg::MlDsa44 => mldsa_verify_set::<ml_dsa::MlDsa44>(pub_key, message, sig),
        JwkKeyPairAlg::MlDsa65 => mldsa_verify_set::<ml_dsa::MlDsa65>(pub_key, message, sig),
        JwkKeyPairAlg::MlDsa87 => mldsa_verify_set::<ml_dsa::MlDsa87>(pub_key, message, sig),
        _ => false,
    }
}

/// Signing expands the seed into the key on every call, the same way the RSA path re-parses its
/// PKCS#8 on every call. KeyGen is ~0.2 ms, which keeps `JwkKeyPair` a plain serializable struct.
fn mldsa_sign_set<P>(seed: &ml_dsa::Seed, input: &[u8]) -> Result<Vec<u8>, Error>
where
    P: ml_dsa::MlDsaParams,
{
    let key = ml_dsa::SigningKey::<P>::from_seed(seed);
    let sig = ml_dsa::Signer::try_sign(&key, input)
        .map_err(|err| Error::internal(format!("ML-DSA signing: {err}")))?;
    Ok(sig.encode().to_vec())
}

fn mldsa_pub_key_set<P>(seed: &ml_dsa::Seed) -> Vec<u8>
where
    P: ml_dsa::MlDsaParams,
{
    let key = ml_dsa::SigningKey::<P>::from_seed(seed);
    let vk = ml_dsa::Keypair::verifying_key(&key);
    ml_dsa::KeyExport::to_bytes(&vk).to_vec()
}

fn mldsa_verify_set<P>(pub_key: &[u8], message: &str, sig: &[u8]) -> bool
where
    P: ml_dsa::MlDsaParams,
{
    // An out-of-length `pub` is untrusted input from a remote JWKS and fails here, which is
    // RFC 9964 § 7.3 validation as well.
    let Ok(enc) = ml_dsa::EncodedVerifyingKey::<P>::try_from(pub_key) else {
        return false;
    };
    let Ok(sig) = ml_dsa::Signature::<P>::try_from(sig) else {
        return false;
    };
    let key = ml_dsa::VerifyingKey::<P>::decode(&enc);
    ml_dsa::Verifier::verify(&key, message.as_bytes(), &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use crate::entity::auth_providers::AuthProvider;
    use crate::entity::jwk::{
        CacheOwner, IssuerJwks, JWKS, JWKS_CREDENTIAL_MAX_BYTES, JWKSPublicKey, JwkKeyPair,
        JwkKeyPairAlg, JwkKeyPairType, JwksCredential, JwksSource, PlainHttp,
        REMOTE_JWKS_MAX_BYTES, RemoteJwks,
    };
    use aws_lc_rs::rsa::KeySize;
    use rauthy_common::HTTP_CLIENT;
    use rauthy_common::utils::{base64_url_encode, get_rand};
    use rauthy_error::ErrorResponseType;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use std::{env, fs};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const REMOTE_URL: &str = "https://issuer.example/jwks";
    const TTL: Duration = Duration::from_mins(5);
    const SECRET: &str = "s3cr3t-t0ken";
    const ISSUER_ID: &str = "k8s";
    /// What follows `https://` or `http://` in a location that is always rejected.
    const BAD_URL_RESTS: [&str; 14] = [
        "",
        "/jwks",
        "\\jwks",
        "\t/jwks",
        "\n/jwks",
        "\r/jwks",
        "issuer\t.example/jwks",
        "issuer.example/jw\nks",
        ":443/jwks",
        "s3cr3t-t0ken@issuer.example/jwks",
        "user:s3cr3t-t0ken@issuer.example/jwks",
        ":s3cr3t-t0ken@issuer.example/jwks",
        "user:s3cr3t-t0ken@",
        "issuer.example/jwks#fragment",
    ];
    const REMOTE_EC: &str = r#"{"kty":"EC","use":"sig","alg":"ES256","kid":"ec","crv":"P-256","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}"#;
    const REMOTE_RSA: &str = r#"{"kty":"RSA","use":"sig","alg":"RS256","kid":"rsa","n":"r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww","e":"AQAB"}"#;
    const REMOTE_OKP: &str = r#"{"kty":"OKP","use":"sig","alg":"EdDSA","crv":"Ed25519","kid":"okp","x":"suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ"}"#;

    /// The `kid`s that are left of a remote key set of `keys`.
    fn remote_kids(keys: &[&str]) -> Result<Vec<String>, rauthy_error::Error> {
        let body = format!(r#"{{"keys":[{}]}}"#, keys.join(","));
        let jwks = JWKS::from_remote(body.as_bytes(), REMOTE_URL)?;
        Ok(jwks.keys.into_iter().map(|k| k.kid.unwrap()).collect())
    }

    #[test]
    fn test_remote_jwks_skips_unusable_keys() {
        let all = [REMOTE_RSA, REMOTE_OKP];
        assert_eq!(remote_kids(&all).unwrap(), ["rsa", "okp"]);

        for unusable in [
            // unsupported type or algorithm
            REMOTE_EC,
            &REMOTE_RSA.replace("RS256", "RSA-OAEP"),
            &REMOTE_RSA.replace("RS256", "EdDSA"),
            &REMOTE_RSA.replace(r#""alg":"RS256","#, ""),
            // malformed
            &REMOTE_RSA.replace(r#""AQAB""#, "65537"),
            "42",
            "null",
            "{}",
        ] {
            assert_eq!(
                remote_kids(&[unusable, REMOTE_OKP]).unwrap(),
                ["okp"],
                "{unusable}"
            );
            assert_eq!(
                remote_kids(&[REMOTE_OKP, unusable]).unwrap(),
                ["okp"],
                "{unusable}"
            );
            assert!(remote_kids(&[unusable]).is_err(), "{unusable}");
        }

        // the last one of a duplicate member is used
        let duplicate = REMOTE_RSA.replace(r#""kid":"rsa""#, r#""kid":"rsa","kid":"rsa2""#);
        assert_eq!(remote_kids(&[&duplicate]).unwrap(), ["rsa2"]);
    }

    #[test]
    fn test_remote_jwks_without_usable_keys_is_an_error() {
        assert!(remote_kids(&[]).is_err());
        assert!(remote_kids(&[REMOTE_EC, REMOTE_EC]).is_err());
        for body in ["", "{}", "[]", r#"{"keys":{}}"#, r#"{"keys":["#, "<html>"] {
            assert!(
                JWKS::from_remote(body.as_bytes(), REMOTE_URL).is_err(),
                "{body}"
            );
        }
    }

    fn provider(id: &str) -> AuthProvider {
        serde_json::from_value::<AuthProvider>(serde_json::json!({
            "id": id, "name": "", "enabled": true, "typ": "custom", "issuer": "",
            "authorization_endpoint": "", "token_endpoint": "", "userinfo_endpoint": "",
            "jwks_endpoint": REMOTE_URL, "client_id": "", "scope": "", "use_pkce": true,
            "client_secret_basic": true, "client_secret_post": false, "auto_onboarding": false,
            "auto_link": false, "hide_login": false,
        }))
        .unwrap()
    }

    fn params(location: &str, plain_http: PlainHttp) -> IssuerJwks<'_> {
        IssuerJwks {
            issuer_id: ISSUER_ID,
            location,
            credential: None,
            key_ttl: TTL,
            plain_http,
        }
    }

    fn at<'a>(issuer_id: &'a str, location: &'a str) -> RemoteJwks<'a> {
        RemoteJwks::from_location(IssuerJwks {
            issuer_id,
            ..params(location, PlainHttp::Denied)
        })
        .unwrap()
    }

    fn issuer(id: &str) -> RemoteJwks<'_> {
        at(id, REMOTE_URL)
    }

    #[test]
    fn test_remote_jwks_from_auth_provider() {
        let mut provider = provider("provider_id");

        let remote = RemoteJwks::try_from(&provider).unwrap();
        assert!(matches!(
            remote.cache_owner,
            CacheOwner::Provider("provider_id")
        ));
        assert_eq!(remote.url, REMOTE_URL);
        assert_eq!(remote.key_ttl, Duration::from_hours(3));
        assert!(matches!(remote.source, JwksSource::Http(None)));

        // the location rules of a trusted issuer do not apply, and a provider never reads a file
        for url in ["http://issuer.example/jwks", "file:/etc/jwks.json"] {
            provider.jwks_endpoint = Some(url.to_string());
            let remote = RemoteJwks::try_from(&provider).unwrap();
            assert_eq!(remote.url, url);
            assert!(matches!(remote.source, JwksSource::Http(None)), "{url}");
        }

        provider.jwks_endpoint = None;
        assert!(RemoteJwks::try_from(&provider).is_err());
    }

    /// A file in the temp dir, deleted on drop.
    struct TestFile(PathBuf);

    impl TestFile {
        fn new(content: &str) -> Self {
            let path = env::temp_dir().join(format!("rauthy-jwks-{}", get_rand(16)));
            fs::write(&path, content).unwrap();
            Self(path)
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    async fn fetch_kid(location: &str) -> Result<String, String> {
        let remote = RemoteJwks::from_location(params(location, PlainHttp::Denied)).unwrap();
        match remote.fetch().await {
            Ok(jwks) => Ok(jwks.keys[0].kid.clone().unwrap()),
            Err(err) => Err(err.message.to_string()),
        }
    }

    #[test]
    fn test_remote_jwks_from_location_accepts() {
        for url in [REMOTE_URL, "https://10.0.0.1:6443/openid/v1/jwks"] {
            for plain_http in [PlainHttp::Denied, PlainHttp::Allowed] {
                let remote = RemoteJwks::from_location(params(url, plain_http)).unwrap();
                assert_eq!(remote.url, url);
                assert!(matches!(remote.cache_owner, CacheOwner::Issuer(ISSUER_ID)));
                assert_eq!(remote.key_ttl, TTL);
                assert!(matches!(remote.source, JwksSource::Http(None)), "{url}");
            }
        }

        let location = "file:/etc/my jwks%20.json";
        let remote = RemoteJwks::from_location(params(location, PlainHttp::Denied)).unwrap();
        assert_eq!(remote.url, location);
        assert!(matches!(remote.cache_owner, CacheOwner::Issuer(ISSUER_ID)));
        let JwksSource::File(path) = remote.source else {
            panic!("expected a file: {remote:?}");
        };
        assert_eq!(path, Path::new("/etc/my jwks%20.json"));
    }

    #[test]
    fn test_remote_jwks_from_location_rejects() {
        // the scheme is matched case-sensitive; only the fixed messages may quote `file:`
        let fixed = [
            "",
            "file:",
            "file:jwks.json",
            "file://etc/jwks.json",
            "file:///etc/jwks.json",
            "/etc/jwks.json",
            "issuer.example/jwks",
            " https://issuer.example/jwks",
            "HTTPS://issuer.example/jwks",
            "HTTP://issuer.example/jwks",
        ];
        // the checks of the URL are the same for both schemes
        let bad_urls = ["https://", "http://"].into_iter().flat_map(|scheme| {
            BAD_URL_RESTS
                .into_iter()
                .map(move |rest| (format!("{scheme}{rest}"), rest))
        });
        for plain_http in [PlainHttp::Denied, PlainHttp::Allowed] {
            for location in fixed {
                let err = RemoteJwks::from_location(params(location, plain_http)).unwrap_err();
                assert_eq!(err.error, ErrorResponseType::BadRequest, "{location:?}");
                assert!(!err.message.contains(SECRET), "{err}");
                if location.len() > "file:".len() {
                    assert!(!err.message.contains(location), "{location:?}: {err}");
                }
            }
            for (location, rest) in bad_urls.clone() {
                let err =
                    RemoteJwks::from_location(params(&location, plain_http)).expect_err(&location);
                assert_eq!(err.error, ErrorResponseType::BadRequest, "{location:?}");
                assert!(!err.message.contains(SECRET), "{err}");
                if !rest.is_empty() {
                    assert!(!err.message.contains(rest), "{location:?}: {err}");
                }
            }
        }
    }

    #[test]
    fn test_remote_jwks_from_location_plain_http() {
        let url = "http://127.0.0.1:8080/jwks";
        let err = RemoteJwks::from_location(params(url, PlainHttp::Denied)).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::BadRequest);
        assert!(err.message.contains("`https://`"), "{err}");
        assert!(!err.message.contains("`http://`"), "{err}");

        let remote = RemoteJwks::from_location(params(url, PlainHttp::Allowed)).unwrap();
        assert_eq!(remote.url, url);
        assert!(matches!(remote.source, JwksSource::Http(None)));
        let err =
            RemoteJwks::from_location(params("ftp://h/jwks", PlainHttp::Allowed)).unwrap_err();
        assert!(err.message.contains("`http://`"), "{err}");
    }

    #[test]
    fn test_remote_jwks_from_location_credential() {
        let credential = JwksCredential::from_inline(SECRET, None).unwrap();
        for (url, plain_http) in [
            (REMOTE_URL, PlainHttp::Denied),
            ("http://127.0.0.1:8080/jwks", PlainHttp::Allowed),
        ] {
            let remote = RemoteJwks::from_location(IssuerJwks {
                credential: Some(&credential),
                ..params(url, plain_http)
            })
            .unwrap();
            assert!(matches!(remote.source, JwksSource::Http(Some(_))), "{url}");
        }

        let err = RemoteJwks::from_location(IssuerJwks {
            credential: Some(&credential),
            ..params("file:/jwks", PlainHttp::Allowed)
        })
        .unwrap_err();
        assert_eq!(err.error, ErrorResponseType::BadRequest);
    }

    #[tokio::test]
    async fn test_remote_jwks_from_file() {
        let file = TestFile::new(&format!(r#"{{"keys":[{REMOTE_EC},{REMOTE_RSA}]}}"#));
        let location = format!("file:{}", file.0.display());
        assert_eq!(fetch_kid(&location).await.unwrap(), "rsa");

        // each fetch reads the file again
        let mut body = format!(r#"{{"keys":[{REMOTE_OKP}]}}"#);
        fs::write(&file.0, &body).unwrap();
        assert_eq!(fetch_kid(&location).await.unwrap(), "okp");

        body.push_str(&" ".repeat(REMOTE_JWKS_MAX_BYTES - body.len()));
        fs::write(&file.0, &body).unwrap();
        assert_eq!(fetch_kid(&location).await.unwrap(), "okp");
        body.push(' ');
        fs::write(&file.0, &body).unwrap();
        let err = fetch_kid(&location).await.unwrap_err();
        assert_eq!(err, "Cannot read the JWKS file");

        fs::write(&file.0, "{").unwrap();
        let err = fetch_kid(&location).await.unwrap_err();
        assert_eq!(err, "Error decoding remote JWKS");
        fs::write(&file.0, "{}").unwrap();
        let err = fetch_kid(&location).await.unwrap_err();
        assert_eq!(err, "Error decoding remote JWKS");
        fs::write(&file.0, r#"{"keys":[]}"#).unwrap();
        let err = fetch_kid(&location).await.unwrap_err();
        assert_eq!(err, "No usable key in remote JWKS");

        fs::remove_file(&file.0).unwrap();
        let remote = RemoteJwks::from_location(params(&location, PlainHttp::Denied)).unwrap();
        let err = remote.fetch().await.unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
        assert_eq!(err.message, "Cannot read the JWKS file");
    }

    #[tokio::test]
    async fn test_jwks_credential() {
        let file = TestFile::new("");
        let path = file.0.to_str().unwrap();
        let from_file = |scheme| JwksCredential::from_file(file.0.clone(), scheme).unwrap();

        for (scheme, expected) in [(None, "Bearer s3cr3t-t0ken"), (Some("X"), "X s3cr3t-t0ken")] {
            let padded = format!("\n {SECRET}\r\n");
            fs::write(&file.0, &padded).unwrap();
            for credential in [
                JwksCredential::from_inline(&padded, scheme).unwrap(),
                from_file(scheme),
            ] {
                let value = credential.authorization().await.unwrap();
                assert_eq!(value, expected);

                let remote = RemoteJwks::from_location(IssuerJwks {
                    credential: Some(&credential),
                    ..params(REMOTE_URL, PlainHttp::Denied)
                });
                let debug = format!("{value:?} {credential:?} {remote:?}");
                assert!(!debug.contains(SECRET), "{debug}");
            }
        }

        // a rotated file is read again
        let credential = from_file(None);
        fs::write(&file.0, "rotated").unwrap();
        assert_eq!(credential.authorization().await.unwrap(), "Bearer rotated");

        for (content, reason) in [
            (String::new(), "is empty"),
            (" \n".to_string(), "is empty"),
            (format!("{SECRET}\n{SECRET}"), "not allowed"),
            (format!("{SECRET}\u{7}"), "not allowed"),
            (format!("{SECRET}\u{fc}"), "not allowed"),
        ] {
            fs::write(&file.0, &content).unwrap();
            let err = credential.authorization().await.unwrap_err();
            assert_eq!(err.error, ErrorResponseType::Connection);
            assert!(err.message.contains(reason), "{err}");
            assert!(!err.message.contains(path), "{err}");
            assert!(!err.message.contains(SECRET), "{err}");

            let err = JwksCredential::from_inline(&content, None).unwrap_err();
            assert_eq!(err.error, ErrorResponseType::BadRequest);
            assert!(err.message.contains(reason), "{err}");
            assert!(!format!("{err:?}").contains(SECRET), "{err:?}");
        }

        let mut invalid_utf8 = SECRET.as_bytes().to_vec();
        invalid_utf8.push(0xff);
        fs::write(&file.0, invalid_utf8).unwrap();
        let err = credential.authorization().await.unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
        assert!(err.message.contains("not allowed"), "{err}");
        assert!(!err.message.contains(path), "{err}");
        assert!(!err.message.contains(SECRET), "{err}");

        fs::write(&file.0, SECRET.repeat(JWKS_CREDENTIAL_MAX_BYTES)).unwrap();
        let err = credential.authorization().await.unwrap_err();
        assert_eq!(err.message, "Cannot read the JWKS credential file");

        fs::remove_file(&file.0).unwrap();
        let err = credential.authorization().await.unwrap_err();
        assert_eq!(err.message, "Cannot read the JWKS credential file");

        // the fetch fails with the credential error and does not send the request without it
        HTTP_CLIENT.get_or_init(reqwest::Client::new);
        let remote = RemoteJwks::from_location(IssuerJwks {
            credential: Some(&credential),
            ..params(REMOTE_URL, PlainHttp::Denied)
        })
        .unwrap();
        let err = remote.fetch().await.unwrap_err();
        assert_eq!(err.message, "Cannot read the JWKS credential file");

        for scheme in [
            "",
            "Bearer ",
            "Be arer",
            "Bearer\n",
            "Bearer:",
            "\"Bearer\"",
        ] {
            assert!(JwksCredential::from_inline(SECRET, Some(scheme)).is_err());
            assert!(JwksCredential::from_file(file.0.clone(), Some(scheme)).is_err());
        }
    }

    /// Answers a single request with `body` and returns the head of the request.
    async fn fetch_head(credential: Option<&JwksCredential>, body: &str) -> (String, bool) {
        HTTP_CLIENT.get_or_init(reqwest::Client::new);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/jwks", listener.local_addr().unwrap());
        let remote = RemoteJwks {
            cache_owner: CacheOwner::Issuer(ISSUER_ID),
            key_ttl: TTL,
            url: &url,
            source: JwksSource::Http(credential),
        };

        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await.unwrap());
            }
            let len = body.len();
            let res = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n{body}");
            socket.write_all(res.as_bytes()).await.unwrap();
            String::from_utf8(head).unwrap()
        };
        let (head, res) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve, remote.fetch())
        })
        .await
        .expect("the fetch did not reach the server");
        (head, res.is_ok())
    }

    #[tokio::test]
    async fn test_jwks_credential_is_sent() {
        let body = format!(r#"{{"keys":[{REMOTE_RSA}]}}"#);
        let file = TestFile::new(&format!("{SECRET}\n"));
        let credential = JwksCredential::from_file(file.0.clone(), None).unwrap();

        let (head, is_ok) = fetch_head(Some(&credential), &body).await;
        assert!(is_ok);
        assert!(
            head.contains("authorization: Bearer s3cr3t-t0ken\r\n"),
            "{head}"
        );

        let (head, is_ok) = fetch_head(None, &body).await;
        assert!(is_ok);
        assert!(!head.contains("authorization"), "{head}");
    }

    #[test]
    fn test_remote_jwks_cache_key_is_unambiguous() {
        let a = issuer("a");
        let b = issuer("a_kid_b");
        assert_ne!(a.cache_key(Some("b_kid_x")), b.cache_key(Some("x")));
        assert_ne!(a.cache_key(Some("b_inflight")), b.cache_key(None));

        // an id that ends in the length and the start of another location
        let (long, short) = ("https://h/p_11_https://h/1", "https://h/1");
        let a = at("a", long);
        let b = at("a_26_https://h/p", short);
        assert_eq!(long.len(), 26);
        assert_ne!(a.cache_key(None), b.cache_key(None));

        let p = provider("a");
        let p = RemoteJwks::try_from(&p).unwrap();
        let i = issuer("a");
        assert_ne!(p.cache_key(Some("x")), i.cache_key(Some("x")));
        assert_ne!(p.cache_key(None), i.cache_key(None));
    }

    #[test]
    fn test_remote_jwks_cache_key_is_per_issuer() {
        let (a, b) = (issuer("a"), issuer("b"));
        assert_eq!(a.url, b.url);
        assert_ne!(a.cache_key(Some("kid")), b.cache_key(Some("kid")));
        assert_ne!(a.cache_key(None), b.cache_key(None));
        assert_eq!(a.cache_key(Some("kid")), issuer("a").cache_key(Some("kid")));
    }

    #[test]
    fn test_remote_jwks_cache_key_is_per_location() {
        let old = at("a", "https://old.example/jwks");
        let new = at("a", "https://new.example/jwks");
        assert_ne!(old.cache_key(Some("kid")), new.cache_key(Some("kid")));
        assert_ne!(old.cache_key(None), new.cache_key(None));
        let same = at("a", "https://old.example/jwks");
        assert_eq!(old.cache_key(Some("kid")), same.cache_key(Some("kid")));
        assert_eq!(old.cache_key(None), same.cache_key(None));

        // the location and the `kid` cannot be moved into each other
        let (a, b) = (at("a", "https://h/a"), at("a", "https://h/a_kid_b"));
        assert_ne!(a.cache_key(Some("b_inflight")), b.cache_key(None));
    }

    #[test]
    fn test_rsa_sign_verify_roundtrip() {
        let bytes = super::generate_rsa_pkcs8(KeySize::Rsa2048).unwrap();
        for typ in [
            JwkKeyPairAlg::RS256,
            JwkKeyPairAlg::RS384,
            JwkKeyPairAlg::RS512,
        ] {
            let kp = JwkKeyPair {
                kid: "test".to_string(),
                typ,
                bytes: bytes.clone(),
            };
            let message = "header.claims";
            let sig = kp.sign(message.as_bytes()).unwrap();
            let token = format!("{message}.{}", base64_url_encode(&sig));
            let mut buf = Vec::new();
            assert_eq!(kp.verify_token(&token, &mut buf).unwrap(), message);
        }
    }

    #[test]
    fn test_rsa_jwks_leading_zero_components() {
        let bytes = super::generate_rsa_pkcs8(KeySize::Rsa2048).unwrap();
        let kp = JwkKeyPair {
            kid: "test".to_string(),
            typ: JwkKeyPairAlg::RS256,
            bytes,
        };
        let message = "header.claims";
        let sig = kp.sign(message.as_bytes()).unwrap();
        let token = format!("{message}.{}", base64_url_encode(&sig));

        // Some JWKS endpoints emit `n` with a leading zero byte, which must still validate.
        let mut pk = JWKSPublicKey::from_key_pair(&kp).unwrap();
        let mut n = vec![0];
        n.extend(pk.n().unwrap());
        pk.n = Some(base64_url_encode(&n));
        pk.validate_token_signature(&token, &mut Vec::new())
            .unwrap();
    }

    fn mldsa_key_pair(typ: JwkKeyPairAlg) -> JwkKeyPair {
        JwkKeyPair {
            kid: "mldsa-test".to_string(),
            typ,
            bytes: vec![42u8; 32],
        }
    }

    #[test]
    fn test_mldsa_sign_verify_roundtrip() {
        for typ in [JwkKeyPairAlg::MlDsa44, JwkKeyPairAlg::MlDsa65] {
            let kp = mldsa_key_pair(typ);
            let message = "header.claims";
            let sig = kp.sign(message.as_bytes()).unwrap();
            let token = format!("{message}.{}", base64_url_encode(&sig));
            let mut buf = Vec::new();
            assert_eq!(kp.verify_token(&token, &mut buf).unwrap(), message, "{typ}");
        }

        // A `ML-DSA-87` token of another issuer is validated with its published `AKP` key, and
        // Rauthy never signs one.
        let kp = mldsa_key_pair(JwkKeyPairAlg::MlDsa87);
        let seed = super::mldsa_seed(&kp.bytes).unwrap();
        let sig = super::mldsa_sign_set::<ml_dsa::MlDsa87>(&seed, b"header.claims").unwrap();
        let token = format!("header.claims.{}", base64_url_encode(&sig));
        let pk = JWKSPublicKey::from_key_pair(&kp).unwrap();
        pk.validate_token_signature(&token, &mut Vec::new())
            .unwrap();
        assert!(kp.sign(b"header.claims").is_err(), "ML-DSA-87 never signs");
    }

    #[test]
    fn test_mldsa_seed_length_is_validated() {
        // A corrupted row is untrusted input, a seed is exactly 32 bytes for every set.
        for bytes in [Vec::new(), vec![1u8; 31], vec![1u8; 33]] {
            let kp = JwkKeyPair {
                kid: "mldsa-test".to_string(),
                typ: JwkKeyPairAlg::MlDsa65,
                bytes,
            };
            assert!(kp.sign(b"header.claims").is_err(), "{:?}", kp.bytes.len());
        }
    }

    #[test]
    fn test_mldsa_signing_is_deterministic() {
        // RFC 9964 § 5 signs with an empty context, which FIPS 204 signs deterministically.
        let kp = mldsa_key_pair(JwkKeyPairAlg::MlDsa65);
        let first = kp.sign(b"header.claims").unwrap();
        let second = kp.sign(b"header.claims").unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn test_mldsa_publish_validate_and_verify() {
        for typ in [
            JwkKeyPairAlg::MlDsa44,
            JwkKeyPairAlg::MlDsa65,
            JwkKeyPairAlg::MlDsa87,
        ] {
            let kp = mldsa_key_pair(typ);
            let pk = JWKSPublicKey::from_key_pair(&kp).unwrap();
            assert_eq!(pk.kty, JwkKeyPairType::AKP, "{typ}");
            assert_eq!(pk.alg.unwrap(), typ);
            assert!(pk.n.is_none() && pk.e.is_none() && pk.x.is_none() && pk.crv.is_none());

            // RFC 9964 § 7.3: the published `pub` has exactly the length of the parameter set.
            pk.validate().unwrap();
            let len = pk.pub_key().unwrap().len();
            assert_eq!(len, typ.mldsa_pub_len().unwrap(), "{typ}");
        }

        // The generated sets sign, and their published key validates the token.
        for typ in [JwkKeyPairAlg::MlDsa44, JwkKeyPairAlg::MlDsa65] {
            let kp = mldsa_key_pair(typ);
            let message = "header.claims";
            let sig = kp.sign(message.as_bytes()).unwrap();
            let token = format!("{message}.{}", base64_url_encode(&sig));

            let pk = JWKSPublicKey::from_key_pair(&kp).unwrap();
            pk.validate_token_signature(&token, &mut Vec::new())
                .unwrap();
        }
    }

    #[test]
    fn test_mldsa_cross_parameter_set_rejected() {
        // Same seed, different sets: the public keys differ, so a 44 key never validates a 65
        // token and the other way around.
        let kp44 = mldsa_key_pair(JwkKeyPairAlg::MlDsa44);
        let kp65 = mldsa_key_pair(JwkKeyPairAlg::MlDsa65);

        let sig = kp65.sign(b"header.claims").unwrap();
        let token = format!("header.claims.{}", base64_url_encode(&sig));
        let pk44 = JWKSPublicKey::from_key_pair(&kp44).unwrap();
        assert!(
            pk44.validate_token_signature(&token, &mut Vec::new())
                .is_err()
        );

        let sig = kp44.sign(b"header.claims").unwrap();
        let token = format!("header.claims.{}", base64_url_encode(&sig));
        assert!(kp65.verify_token(&token, &mut Vec::new()).is_err());
    }

    #[test]
    fn test_mldsa_generate_is_restricted_to_issued_sets() {
        assert!(super::generate_mldsa_seed(JwkKeyPairAlg::MlDsa44).is_ok());
        assert!(super::generate_mldsa_seed(JwkKeyPairAlg::MlDsa65).is_ok());
        assert!(super::generate_mldsa_seed(JwkKeyPairAlg::MlDsa87).is_err());
        assert!(super::generate_mldsa_seed(JwkKeyPairAlg::EdDSA).is_err());
    }

    #[test]
    fn test_alg_compatibility() {
        let algs = [
            JwkKeyPairAlg::RS256,
            JwkKeyPairAlg::RS384,
            JwkKeyPairAlg::RS512,
            JwkKeyPairAlg::EdDSA,
            JwkKeyPairAlg::Ed25519,
            JwkKeyPairAlg::MlDsa44,
            JwkKeyPairAlg::MlDsa65,
            JwkKeyPairAlg::MlDsa87,
        ];

        // EdDSA (RFC 8812) and Ed25519 (RFC 9864) name the same underlying OKP key family, so
        // they must be mutually compatible. Every other algorithm only matches itself — no
        // confusion between families is allowed.
        let okp =
            |alg: &JwkKeyPairAlg| matches!(alg, JwkKeyPairAlg::EdDSA | JwkKeyPairAlg::Ed25519);
        for a in &algs {
            for b in &algs {
                let expected = a == b || (okp(a) && okp(b));
                assert_eq!(a.is_compatible_with(b), expected, "{a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn test_fingerprint() {
        // example from RFC7638 https://datatracker.ietf.org/doc/html/rfc7638
        let tp = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: None,
            kid: Some("2011-04-29".to_string()),
            n: Some("0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.fingerprint().unwrap();
        assert_eq!(tp.as_str(), "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs");

        let tp = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS384),
            crv: None,
            kid: None,
            n: Some("0OJuIbD0k90-Xod2cnqcGWu0xP4Z3Eyfi3CXBxdzlEwFHSNat6Vjts2g5Uzbdvmgm2ys-UWUaCcw2zPEbn25dtcv0MVK26J71OV0Q38yB701SniEJqLXf3OehSR7lfd9HNasZF_-2u6oJMwvKLe10qlSGYLzeUCWIV4LDPDv7lxsWFx0WntgLlHpKfVmYuvW_AQ1Q8XSO53K4Xk3n84zzAXvCUyW8Z4tmE4tc3ibriHH63AYpKbB8oDR-zhbIoGHtZnDdRo02JvS11KNINLdmMOE2zre7hPgXVbgnYS9qbpz4nsc4sPCiGclM2c2faSkwyxI60Ng6272e3fIEkBTKtYidoaG00tM1j42kD-b7bNjWJIsY92F15SdRA4stpic2KcAnyphNrLeDMKd_c-h3PC22eR-a8pb5nE1VvDSagn9g8WE3TSMEJxEmAgVcOcldSV9EDpSz4uk2CqRdytwAZOnRDEwehnRQiLNiwgyNEygLAcaVWDR8ym8ARRLWCRL".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.fingerprint().unwrap();
        assert_eq!(tp.as_str(), "EunK2QL42BZ2Eb4urUxXiFFomdjus4UtGB9qJ8Vnjtw");

        let tp = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS512),
            crv: None,
            kid: None,
            n: Some("1UjNug4a3OEo8saHbM14jhEqpgRHvjMaQ0lB_1rRuK4yMNPLxhdes8PcMXfEuCOYrC4jxkeVb31QgM5OFwxRtyBT-T1SmiWCtXX2beFtRrvZcGYQrd_LooKLrcjww-P8atQBBYKgf82e9aqb5I-4BFYTBdDQ5lQKQtZDwiU-lUVYP103SphHQMkkWLKsC7oFcthN2m8IliQnJ3-XeqgYt9dc6AszDEjNTDZMeC-HWwRXI9JGYjIgNIZj_u0n6UgaqhdjR1sEHxRGI_t6xQX_L9zRecdDM6-e_lNxIaeROZJ2FU-t9GmZZWyyDWUHk7tk4dS1cU5CdtwvL75dXMHsmwyTs8QK9YUvCWmLeCp6JNPOpCalwyW8YcqJphINhKgonsMinxWLPlO4jtSXKzrpGDLxOF_8xVMW3gNmnIWuUY0_29p7-DzdVm44GEYhQRNNX7yh850uYpwoi42fFvXa5wXm6Hy5QHh_Aqv3tTZgG2f20xCKOzzGzWB28BdJJa9EPu2WLrxaPbn8Qi536979UvMhlZsnUc4fW3TSy20coMb1NIatZaJCDu-uQuGFz7FHBFWjJV6fjF7gqiNqu8cZTeOedGjMitdCnMtOjCz8SASphF12_opWTvtFjq0IMNo4kR8zgZQ24Kt2o2qDhH7fYJI1cLj0RBGDCUU3AlozG_U".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.fingerprint().unwrap();
        assert_eq!(tp.as_str(), "rSJa_34h-WFCVMoSG7ORvEvxhF45iCvcm1FRZlxSRio");

        let tp = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: None,
            x: Some("suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ".to_string()),
            pub_key: None,
        }
        .fingerprint()
        .unwrap();
        assert_eq!(tp.as_str(), "lVstH-NNQsIRpUp1nMmxD3cUoDS_dUbi4Or5awQ34EQ");

        // RFC 9964 § 6: the AKP prefixed string is `alg`, `kty`, `pub` in that order.
        let pub_key = "dW51eXlaVTBCQkFBQUFBQUFBQUFBQUE";
        let tp = JWKSPublicKey {
            kty: JwkKeyPairType::AKP,
            alg: Some(JwkKeyPairAlg::MlDsa44),
            crv: None,
            kid: None,
            n: None,
            e: None,
            x: None,
            pub_key: Some(pub_key.to_string()),
        }
        .fingerprint()
        .unwrap();
        let prefixed = format!("{{\"alg\":\"ML-DSA-44\",\"kty\":\"AKP\",\"pub\":\"{pub_key}\"}}");
        assert_eq!(
            tp,
            base64_url_encode(hmac_sha256::Hash::hash(prefixed.as_bytes()).as_slice())
        );
    }

    #[test]
    fn test_jwk_validate_self() {
        // these should be fine
        JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: None,
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate().unwrap();

        JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS384),
            crv: None,
            kid: None,
            n: Some("0OJuIbD0k90-Xod2cnqcGWu0xP4Z3Eyfi3CXBxdzlEwFHSNat6Vjts2g5Uzbdvmgm2ys-UWUaCcw2zPEbn25dtcv0MVK26J71OV0Q38yB701SniEJqLXf3OehSR7lfd9HNasZF_-2u6oJMwvKLe10qlSGYLzeUCWIV4LDPDv7lxsWFx0WntgLlHpKfVmYuvW_AQ1Q8XSO53K4Xk3n84zzAXvCUyW8Z4tmE4tc3ibriHH63AYpKbB8oDR-zhbIoGHtZnDdRo02JvS11KNINLdmMOE2zre7hPgXVbgnYS9qbpz4nsc4sPCiGclM2c2faSkwyxI60Ng6272e3fIEkBTKtYidoaG00tM1j42kD-b7bNjWJIsY92F15SdRA4stpic2KcAnyphNrLeDMKd_c-h3PC22eR-a8pb5nE1VvDSagn9g8WE3TSMEJxEmAgVcOcldSV9EDpSz4uk2CqRdytwAZOnRDEwehnRQiLNiwgyNEygLAcaVWDR8ym8ARRLWCRL".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate().unwrap();

        JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS512),
            crv: None,
            kid: None,
            n: Some("1UjNug4a3OEo8saHbM14jhEqpgRHvjMaQ0lB_1rRuK4yMNPLxhdes8PcMXfEuCOYrC4jxkeVb31QgM5OFwxRtyBT-T1SmiWCtXX2beFtRrvZcGYQrd_LooKLrcjww-P8atQBBYKgf82e9aqb5I-4BFYTBdDQ5lQKQtZDwiU-lUVYP103SphHQMkkWLKsC7oFcthN2m8IliQnJ3-XeqgYt9dc6AszDEjNTDZMeC-HWwRXI9JGYjIgNIZj_u0n6UgaqhdjR1sEHxRGI_t6xQX_L9zRecdDM6-e_lNxIaeROZJ2FU-t9GmZZWyyDWUHk7tk4dS1cU5CdtwvL75dXMHsmwyTs8QK9YUvCWmLeCp6JNPOpCalwyW8YcqJphINhKgonsMinxWLPlO4jtSXKzrpGDLxOF_8xVMW3gNmnIWuUY0_29p7-DzdVm44GEYhQRNNX7yh850uYpwoi42fFvXa5wXm6Hy5QHh_Aqv3tTZgG2f20xCKOzzGzWB28BdJJa9EPu2WLrxaPbn8Qi536979UvMhlZsnUc4fW3TSy20coMb1NIatZaJCDu-uQuGFz7FHBFWjJV6fjF7gqiNqu8cZTeOedGjMitdCnMtOjCz8SASphF12_opWTvtFjq0IMNo4kR8zgZQ24Kt2o2qDhH7fYJI1cLj0RBGDCUU3AlozG_U".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate().unwrap();

        JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: None,
            x: Some("suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ".to_string()),
            pub_key: None,
        }
        .validate()
        .unwrap();

        // now test bad keys
        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: None,
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }.validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: None,
            kid: None,
            n: None,
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: None,
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: None,
            x: None,
            pub_key: None,
        }
            .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::RS256),
            crv: None,
            kid: None,
            n: None,
            e: None,
            x: None,
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: None,
            x: None,
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: Some("n".to_string()),
            e: None,
            x: None,
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: Some("n".to_string()),
            e: None,
            x: Some("suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ".to_string()),
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::EdDSA),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: Some("e".to_string()),
            x: Some("suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ".to_string()),
            pub_key: None,
        }
        .validate();
        assert!(key.is_err());

        // AKP keys (RFC 9964)
        let kp = mldsa_key_pair(JwkKeyPairAlg::MlDsa65);
        let valid = JWKSPublicKey::from_key_pair(&kp).unwrap();
        valid.validate().unwrap();

        // A `pub` that is not exactly the length of the claimed parameter set is a tampering
        // signal, RFC 9964 § 7.3 rejects it.
        let mut short = valid.pub_key().unwrap();
        short.pop();
        let key = JWKSPublicKey {
            pub_key: Some(base64_url_encode(&short)),
            ..valid.clone()
        };
        assert!(key.validate().is_err());

        let key = JWKSPublicKey {
            pub_key: None,
            ..valid.clone()
        };
        assert!(key.validate().is_err());

        let key = JWKSPublicKey {
            n: Some("n".to_string()),
            ..valid.clone()
        };
        assert!(key.validate().is_err());

        // An `AKP` kty only carries ML-DSA algs, and an ML-DSA alg only lives on an `AKP` kty.
        let key = JWKSPublicKey {
            alg: Some(JwkKeyPairAlg::EdDSA),
            ..valid
        };
        assert!(key.validate().is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::RSA,
            alg: Some(JwkKeyPairAlg::MlDsa65),
            crv: None,
            kid: None,
            n: Some("r5Xn8yuwc7ekL5NLFnBw76cRUiYbIQqNgPq6XYw6_Mgle3BSJ-UTKTWjGLDoTSlFC7k2xCZNOt8pqix2R_qoGwlNo8kYXlgMpAEo00rSKoG1RO1PMj1M_--swijR8l1bnb-VfIPgT_kM3zv7RLPLEEjYHMuT7N5liFVq1Xh-So8i3X1UeWGHyJPHjF5koB_XO1vleYQCZQeGFaomJgrFJsxdmtFueJaMEMQ1-mPwuPjvSwOtMMAu0nO9DJm3-xwkygPqGmEbbDHLeEO1dEOlDdEYlYle5Pa70FGinCBqaAl7lDaJ1umAvpcLBUHtFOM7VBmt-xUjzOU7VDPareR6Ww".to_string()),
            e: Some("AQAB".to_string()),
            x: None,
            pub_key: None,
        };
        assert!(key.validate().is_err());

        let key = JWKSPublicKey {
            kty: JwkKeyPairType::OKP,
            alg: Some(JwkKeyPairAlg::MlDsa44),
            crv: Some("Ed25519".to_string()),
            kid: None,
            n: None,
            e: None,
            x: Some("suwfa9fyMHqS0yOh9T-Bsdkji0naFVRRGZFBNrGX_RQ".to_string()),
            pub_key: None,
        };
        assert!(key.validate().is_err());
    }
}
