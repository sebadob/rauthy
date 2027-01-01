use crate::entity::db_version::DbVersion;
use crate::fido_mds::dataset::MdsDataset;
use crate::migration::db_migrate_dev::migrate_dev_data;
use crate::migration::{anti_lockout, bootstrap, db_migrate};
use crate::rauthy_config::RauthyConfig;
use crate::shutdown;
use futures_util::StreamExt;
use hiqlite::macros::CacheVariants;
use hiqlite::macros::embed::*;
use rauthy_common::constants::CACHE_INVALIDATION_DELAY;
use rauthy_common::{is_hiqlite, is_postgres};
use rauthy_error::ErrorResponse;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use semver::Version;
use std::env;
use std::ops::DerefMut;
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;
use tokio::pin;
use tokio::time::sleep;
use tokio_postgres::NoTls;
use tokio_postgres::config::{LoadBalanceHosts, SslMode};
use tracing::{debug, error, info, warn};

pub type PgClient = deadpool_postgres::Object;

static HIQLITE_CLIENT: OnceLock<hiqlite::Client> = OnceLock::new();
static PG_POOL: OnceLock<deadpool_postgres::Pool> = OnceLock::new();
static TLS_PROVIDER: LazyLock<Arc<rustls::crypto::CryptoProvider>> =
    LazyLock::new(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));

/// How often the initial Postgres connection is tried at startup before giving up
const PG_CONNECT_ATTEMPTS: u32 = 10;
const PG_CONNECT_BACKOFF_START: Duration = Duration::from_secs(1);
const PG_CONNECT_BACKOFF_MAX: Duration = Duration::from_secs(10);

mod migrations_postgres {
    refinery::embed_migrations!("../../migrations/postgres");
}

#[derive(Embed)]
#[folder = "../../migrations/hiqlite"]
struct MigrationsHiqlite;

/// Cache Index for the `hiqlite` cache layer
///
/// CAUTION: DO NOT change the order when adding new entries to now have false-positive
/// during updates for already existing environments. Caches are not indexed via String / Name,
/// but via u32 internally.
#[derive(Debug, Clone, Copy, CacheVariants)]
pub enum Cache {
    Atproto,
    App,
    AuthCode,
    DeviceCode,
    AuthProviderCallback,
    ClientDynamic,
    ClientEphemeral,
    ClientSecret,
    DPoPNonce,
    JwksRemote,
    ThemeTs,
    Html,
    IpBlacklist,
    IpRateLimit,
    Session,
    PoW,
    User,
    Webauthn,
    PAM,
    ToS,
    EmailRateLimit,
    CredStuffDetect,
    OneTimePassword,
    ConsentContent,
}

pub struct DB;

impl DB {
    /// Builds the NodeConfig and starts the Hiqlite node
    pub async fn init(config: hiqlite::NodeConfig) -> Result<(), ErrorResponse> {
        if HIQLITE_CLIENT.get().is_some() {
            panic!("DB::init() must only be called once at startup");
        }

        // Note: At the time of writing, I have not included the option to not start the DB
        // layer when the feature is enabled, as this would mean many adoptions and additional
        // checks in the Hiqlite code.
        // This means, even if Postgres is configured, this will still create and start the Hiqlite
        // DB, but it simply won't do anything else than heartbeats between the nodes.
        let client = hiqlite::start_node_with_cache::<Cache>(config).await?;
        // From here on, a fatal error must go through `shutdown::fatal()` or be returned to
        // `main()`, so the node is shut down cleanly before the process exits.
        shutdown::init(client.clone());

        if is_postgres() {
            Self::init_connect_postgres().await?;
        } else {
            client.wait_until_healthy_db().await;
            let mut metrics = client.metrics_db().await?;
            while metrics.state.is_learner() {
                info!("Waiting to become a full Raft member");
                sleep(Duration::from_secs(1)).await;
                metrics = client.metrics_db().await?;
            }
        }

        let _ = HIQLITE_CLIENT.set(client);

        Ok(())
    }

    /// Returns the static handle to the Hiqlite client
    #[inline]
    pub fn hql() -> &'static hiqlite::Client {
        HIQLITE_CLIENT
            .get()
            .expect("cache::start_cache() must be called at startup")
    }

    /// Deletes cache entries after a database write.
    ///
    /// Sleeps [`CACHE_INVALIDATION_DELAY`] before it deletes: a concurrent fill reads the
    /// database and only then puts its snapshot, and that put can land after this write has
    /// invalidated. The delay orders these deletes after the put of any fill that read before
    /// the write, which is what removes that stale snapshot.
    ///
    /// `(Cache, None)` wipes that entire cache, for writes that cannot name every affected
    /// key. One call sleeps once, which keeps the delay at one [`CACHE_INVALIDATION_DELAY`]
    /// per request.
    pub async fn cache_delete_delayed<K, E>(entries: E) -> Result<(), ErrorResponse>
    where
        K: Into<String>,
        E: IntoIterator<Item = (Cache, Option<K>)>,
    {
        sleep(CACHE_INVALIDATION_DELAY).await;

        let client = Self::hql();
        for (cache, key) in entries {
            match key {
                Some(key) => client.delete(cache, key).await?,
                None => client.clear_cache(cache).await?,
            }
        }
        Ok(())
    }

    /// Returns a client from the Postgres connection pool
    #[inline]
    pub async fn pg() -> Result<PgClient, ErrorResponse> {
        PG_POOL
            .get()
            .expect("Database not initialized")
            .get()
            .await
            .map_err(ErrorResponse::from)
    }

    #[inline]
    pub async fn pg_txn_append(
        txn: &deadpool_postgres::Transaction<'_>,
        stmt: &str,
        params: &[&(dyn postgres_types::ToSql + Sync)],
    ) -> Result<u64, ErrorResponse> {
        let st = txn.prepare_cached(stmt).await?;
        let rows_affected = txn.execute(&st, params).await?;
        Ok(rows_affected)
    }

    pub async fn connect_postgres(
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        db_name: &str,
        db_max_conn: u16,
    ) -> Result<deadpool_postgres::Pool, ErrorResponse> {
        let vars = &RauthyConfig::get().vars.database;

        // let mut config: tokio_postgres::Config = db_host.parse().expect("invalid database url");
        let mut config: tokio_postgres::Config = tokio_postgres::Config::default();
        config.host(host);
        config.port(port);
        config.user(user);
        config.password(password);
        config.dbname(db_name);
        config.application_name("Rauthy");
        config.connect_timeout(Duration::from_secs(10));
        config.keepalives_idle(Duration::from_secs(30));
        config.load_balance_hosts(LoadBalanceHosts::Random);
        config.ssl_mode(vars.pg_tls);

        let mgr = if vars.pg_tls == SslMode::Disable {
            config.ssl_mode(SslMode::Disable);
            deadpool_postgres::Manager::new(config, NoTls)
        } else {
            let tls_config = if vars.pg_tls_no_verify {
                rustls::ClientConfig::builder_with_provider(TLS_PROVIDER.clone())
                    .with_safe_default_protocol_versions()
                    .expect("aws-lc-rs supports the safe default protocol versions")
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(NoTlsVerifier {}))
                    .with_no_client_auth()
            } else if let Some(root_ca) = &vars.pg_tls_root_ca {
                let mut root_store = rustls::RootCertStore::empty();

                for res in CertificateDer::pem_slice_iter(root_ca.as_bytes()) {
                    match res {
                        Ok(cert) => {
                            if let Err(err) = root_store.add(cert) {
                                shutdown::fatal(format!(
                                    "Invalid `database.pg_tls_root_ca`: {err}"
                                ))
                                .await;
                            }
                        }
                        Err(err) => {
                            shutdown::fatal(format!(
                                "Cannot parse `database.pg_tls_root_ca`: {err:?}"
                            ))
                            .await;
                        }
                    }
                }

                rustls::ClientConfig::builder_with_provider(TLS_PROVIDER.clone())
                    .with_safe_default_protocol_versions()
                    .expect("aws-lc-rs supports the safe default protocol versions")
                    .with_root_certificates(root_store)
                    .with_no_client_auth()
            } else {
                let root_store = rustls::RootCertStore {
                    roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
                };
                rustls::ClientConfig::builder_with_provider(TLS_PROVIDER.clone())
                    .with_safe_default_protocol_versions()
                    .expect("aws-lc-rs supports the safe default protocol versions")
                    .with_root_certificates(root_store)
                    .with_no_client_auth()
            };
            let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config);

            deadpool_postgres::Manager::new(config, tls)
        };

        let pool: deadpool_postgres::Pool = deadpool_postgres::Pool::builder(mgr)
            .max_size(db_max_conn as usize)
            .create_timeout(Some(Duration::from_secs(10)))
            .recycle_timeout(Some(Duration::from_hours(1)))
            .runtime(deadpool::Runtime::Tokio1)
            .build()?;

        // check that we have a stable connection, retrying for a while: at startup, Postgres
        // may not be reachable yet, e.g. when both are started at the same time. Permanent
        // errors, e.g. bad credentials or an unknown database, fail immediately.
        let mut backoff = PG_CONNECT_BACKOFF_START;
        for attempt in 1..=PG_CONNECT_ATTEMPTS {
            let res: Result<(), deadpool_postgres::PoolError> = async {
                let client = pool.get().await?;
                client.simple_query("SELECT 1").await?;
                Ok(())
            }
            .await;

            match res {
                Ok(()) => break,
                // only a backend error carries a SQLSTATE; a pool timeout or a broken pool is
                // a connection level issue and therefore transient
                Err(deadpool_postgres::PoolError::Backend(pg_err))
                    if !is_transient_pg_err(&pg_err) =>
                {
                    error!(
                        "Permanent error connecting to Postgres at {host}:{port}, giving up: {pg_err}"
                    );
                    return Err(pg_err.into());
                }
                Err(err) if attempt < PG_CONNECT_ATTEMPTS => {
                    warn!(
                        "Cannot connect to Postgres at {host}:{port} (attempt \
                        {attempt}/{PG_CONNECT_ATTEMPTS}), retrying in {}s: {err}",
                        backoff.as_secs(),
                    );
                    sleep(backoff).await;
                    backoff = (backoff * 2).min(PG_CONNECT_BACKOFF_MAX);
                }
                Err(err) => {
                    error!(
                        "Cannot connect to Postgres at {host}:{port} after {PG_CONNECT_ATTEMPTS} \
                        attempts, giving up"
                    );
                    return Err(err.into());
                }
            }
        }

        info!("Database Connection Pool created successfully");

        Ok(pool)
    }

    async fn init_connect_postgres() -> Result<(), ErrorResponse> {
        let cfg = &RauthyConfig::get().vars.database;
        let host = cfg.pg_host.as_ref().expect("PG_HOST is not set");
        let user = cfg.pg_user.as_ref().expect("PG_USER is not set");
        let password = cfg.pg_password.as_ref().expect("PG_PASSWORD is not set");
        let db_name = cfg.pg_db_name.as_ref();

        let pool =
            Self::connect_postgres(host, cfg.pg_port, user, password, db_name, cfg.pg_max_conn)
                .await?;

        PG_POOL
            .set(pool)
            .expect("DB::init_postgres() must only be called once at startup");

        Ok(())
    }

    /// Runs the Postgres migrations, retrying on errors that go away once the database has
    /// finished starting up, e.g. pgactive refusing DDL until it knows its peer nodes.
    /// Any other error is fatal immediately.
    async fn migrate_postgres() -> Result<(), ErrorResponse> {
        let mut attempt = 1;
        let mut backoff = PG_CONNECT_BACKOFF_START;
        loop {
            // fetch a fresh client each time, a transient error may have broken the last one
            let mut client = DB::pg().await?;
            let res = migrations_postgres::migrations::runner()
                .run_async(client.deref_mut().deref_mut())
                .await;
            drop(client);

            match res {
                Ok(report) => {
                    debug!(?report, "Database Migration Report");
                    return Ok(());
                }
                Err(err) if attempt < PG_CONNECT_ATTEMPTS && is_transient_migration_err(&err) => {
                    warn!(
                        "Postgres is not ready for migrations yet (attempt \
                        {attempt}/{PG_CONNECT_ATTEMPTS}), retrying in {}s: {err}",
                        backoff.as_secs(),
                    );
                    sleep(backoff).await;
                    backoff = (backoff * 2).min(PG_CONNECT_BACKOFF_MAX);
                    attempt += 1;
                }
                Err(err) => {
                    panic!("Error applying Postgres database migrations: {err:?}");
                }
            }
        }
    }

    /// Applies migrations and returns the pre-migration DB version.
    pub async fn migrate() -> Result<Option<Version>, ErrorResponse> {
        // before we do any db migrations, we need to check the current DB version
        // for compatibility
        let db_version = DbVersion::check_app_version().await?;

        if is_hiqlite() {
            Self::hql().migrate::<MigrationsHiqlite>().await?;
        } else {
            debug!("Migrating data from ../../migrations/postgres");
            Self::migrate_postgres().await?;
        }

        // seed the embedded FIDO MDS dataset when its tables are still empty (fresh instance or
        // an existing one upgrading into this version)
        MdsDataset::seed_embedded().await?;

        // migrate dynamic DB data
        let config = RauthyConfig::get();
        if !config.vars.dev.dev_mode && config.is_primary_node {
            bootstrap::migrate_init_prod().await?;
        }

        if let Ok(from) = env::var("MIGRATE_DB_FROM") {
            warn!(
                r"

    Migrating data from 'MIGRATE_DB_FROM'
    This will overwrite possibly existing data in the current database!
    Make sure that 'MIGRATE_DB_FROM' was created with the same Rauthy version

    Proceeding in 10 seconds...

                "
            );

            sleep(Duration::from_secs(10)).await;

            if from.starts_with("sqlite:") {
                if let Err(err) = db_migrate::migrate_from_sqlite(&from).await {
                    panic!("Error during db migration: {err:?}");
                }
            } else if from.starts_with("postgres") {
                if let Err(err) = db_migrate::migrate_from_postgres().await {
                    panic!("Error during db migration: {err:?}");
                }
            } else {
                panic!("You provided an unknown database type, please check the MIGRATE_DB_FROM");
            }
        } else if config.vars.dev.dev_mode && config.is_primary_node {
            migrate_dev_data().await.expect("Migrating DEV DATA");
        }

        if let Err(err) = anti_lockout::anti_lockout().await {
            error!(?err, "applying anti-lockout check");
        }

        // update the DbVersion after successful pool creation and migrations
        DbVersion::upsert(db_version.clone()).await?;

        Ok(db_version)
    }
}

/// Returns `true` if a Postgres error is caused by Postgres (or an extension like pgactive)
/// still starting up, so that retrying a bit later will most likely succeed. Any server-side
/// error with a SQLSTATE that is not known to be transient, e.g. bad credentials or an unknown
/// database, is permanent.
fn is_transient_pg_err(err: &tokio_postgres::Error) -> bool {
    use std::error::Error;
    use tokio_postgres::error::SqlState;

    if err.is_closed() {
        return true;
    }
    match err.code() {
        // pgactive: "no peer nodes or peer node count unknown, cannot acquire global lock"
        Some(code) if *code == SqlState::OBJECT_NOT_IN_PREREQUISITE_STATE => true,
        // "the database system is starting up"
        Some(code) if *code == SqlState::CANNOT_CONNECT_NOW => true,
        Some(_) => false,
        // no SQLSTATE at all means an IO / connection level error
        None => matches!(err.source(), Some(e) if e.is::<std::io::Error>()),
    }
}

/// Returns `true` if a migration error is caused by Postgres (or an extension like pgactive)
/// still starting up, so that retrying a bit later will most likely succeed.
fn is_transient_migration_err(err: &refinery::Error) -> bool {
    let refinery::error::Kind::Connection(_, source) = err.kind() else {
        return false;
    };
    source
        .downcast_ref::<tokio_postgres::Error>()
        .is_some_and(is_transient_pg_err)
}

// Postgres helpers
impl DB {
    /// Helper function to reduce boilerplate when doing raw postgres streaming queries.
    /// This is needed to make postgres `query_raw()` work easily.
    #[inline]
    pub fn params_iter<'a>(
        s: &'a [&'a (dyn postgres_types::ToSql + Sync)],
    ) -> impl ExactSizeIterator<Item = &'a dyn postgres_types::ToSql> + 'a {
        s.iter().map(|s| *s as _)
    }

    #[inline]
    pub async fn pg_execute(
        stmt: &str,
        params: &[&(dyn postgres_types::ToSql + Sync)],
    ) -> Result<usize, ErrorResponse> {
        let cl = Self::pg().await?;
        let st = cl.prepare_cached(stmt).await?;
        let rows_affected = cl.execute(&st, params).await?;
        // cast to usize for a uniform interface with Hiqlite
        Ok(rows_affected as usize)
    }

    #[inline]
    pub async fn pg_query_one<T: From<tokio_postgres::Row>>(
        stmt: &str,
        params: &[&(dyn postgres_types::ToSql + Sync)],
    ) -> Result<T, ErrorResponse> {
        let cl = Self::pg().await?;
        let st = cl.prepare_cached(stmt).await?;
        let row = cl.query_one(&st, params).await?;
        Ok(T::from(row))
    }

    #[inline]
    pub async fn pg_query_one_row(
        stmt: &str,
        params: &[&(dyn postgres_types::ToSql + Sync)],
    ) -> Result<tokio_postgres::Row, ErrorResponse> {
        let cl = Self::pg().await?;
        let st = cl.prepare_cached(stmt).await?;
        let row = cl.query_one(&st, params).await?;
        Ok(row)
    }

    #[inline]
    pub async fn pg_query_opt<T: From<tokio_postgres::Row>>(
        stmt: &str,
        params: &[&(dyn postgres_types::ToSql + Sync)],
    ) -> Result<Option<T>, ErrorResponse> {
        let cl = Self::pg().await?;
        let st = cl.prepare_cached(stmt).await?;

        let row = cl.query_opt(&st, params).await?;
        match row {
            None => Ok(None),
            Some(row) => Ok(Some(T::from(row))),
        }
    }

    /// If you can estimate how many rows would be returned from the given query, provide a
    /// proper `expected_rows_size_hint` to reserve memory in advance. This will provide a small
    /// performance boost.
    #[inline]
    pub async fn pg_query<'a, T: From<tokio_postgres::Row>>(
        stmt: &str,
        params: &'a [&'a (dyn postgres_types::ToSql + Sync)],
        expected_rows_size_hint: usize,
    ) -> Result<Vec<T>, ErrorResponse> {
        Self::pg_query_map_with(&Self::pg().await?, stmt, params, expected_rows_size_hint).await
    }

    #[inline]
    pub async fn pg_query_map_with<'a, T: From<tokio_postgres::Row>>(
        client: &PgClient,
        stmt: &str,
        params: &'a [&'a (dyn postgres_types::ToSql + Sync)],
        expected_rows_size_hint: usize,
    ) -> Result<Vec<T>, ErrorResponse> {
        let st = client.prepare_cached(stmt).await?;
        let s = client.query_raw(&st, Self::params_iter(params)).await?;
        pin!(s);

        let mut res: Vec<T> = Vec::with_capacity(expected_rows_size_hint);
        while let Some(row) = s.next().await {
            res.push(T::from(row?));
        }

        Ok(res)
    }

    /// If you can estimate how many rows would be returned from the given query, provide a
    /// proper `expected_rows_size_hint` to reserve memory in advance. This will provide a small
    /// performance boost.
    #[inline]
    pub async fn pg_query_rows<'a>(
        stmt: &str,
        params: &'a [&'a (dyn postgres_types::ToSql + Sync)],
        expected_rows_size_hint: usize,
    ) -> Result<Vec<tokio_postgres::Row>, ErrorResponse> {
        let cl = Self::pg().await?;
        Self::pg_query_rows_with(&cl, stmt, params, expected_rows_size_hint).await
    }

    #[inline]
    pub async fn pg_query_rows_with<'a>(
        client: &PgClient,
        stmt: &str,
        params: &'a [&'a (dyn postgres_types::ToSql + Sync)],
        expected_rows_size_hint: usize,
    ) -> Result<Vec<tokio_postgres::Row>, ErrorResponse> {
        let st = client.prepare_cached(stmt).await?;
        let s = client.query_raw(&st, Self::params_iter(params)).await?;
        pin!(s);

        let mut res: Vec<tokio_postgres::Row> = Vec::with_capacity(expected_rows_size_hint);
        while let Some(row) = s.next().await {
            res.push(row?);
        }

        Ok(res)
    }
}

/// Be very careful when you use this verifier. It will make any TLS connection work but does NOT
/// VALIDATE any certificates. Use is discouraged and it should only be done for testing.
#[derive(Debug)]
struct NoTlsVerifier {}

impl rustls::client::danger::ServerCertVerifier for NoTlsVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::ED25519,
            rustls::SignatureScheme::ED448,
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
            rustls::SignatureScheme::RSA_PKCS1_SHA384,
            rustls::SignatureScheme::RSA_PKCS1_SHA512,
            rustls::SignatureScheme::RSA_PSS_SHA256,
            rustls::SignatureScheme::RSA_PSS_SHA384,
            rustls::SignatureScheme::RSA_PSS_SHA512,
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
            rustls::SignatureScheme::ECDSA_NISTP521_SHA512,
            rustls::SignatureScheme::ML_DSA_44,
            rustls::SignatureScheme::ML_DSA_65,
            rustls::SignatureScheme::ML_DSA_87,
        ]
    }
}

/// A fresh schema `<prefix>_..` on `RAUTHY_TEST_PG_URL` with all Postgres migrations, set as the
/// `search_path` of the returned connection. Drop the returned schema at the end of the test.
///
/// Not for new tests, [`pg_test_pool`] and [`pg_test_conn`] included: a test that touches a DB is
/// an integration test in `src/bin/tests/` against a running backend, via the public API, or via
/// dev handlers when the public API cannot reach the case. These helpers only serve the existing
/// unit tests that open Postgres from a `#[cfg(test)]` module, which are to be removed in the long
/// run.
#[cfg(test)]
pub(crate) async fn pg_test_schema(prefix: &str) -> (PgClient, String) {
    let (pool, schema) = pg_test_pool(prefix).await;
    (pg_test_conn(&pool, &schema).await, schema)
}

/// [`pg_test_schema`] for tests that need more than one connection, see [`pg_test_conn`].
#[cfg(test)]
pub(crate) async fn pg_test_pool(prefix: &str) -> (deadpool_postgres::Pool, String) {
    use deadpool_postgres::{Config, Runtime};
    use tokio_postgres::NoTls;

    let url = env::var("RAUTHY_TEST_PG_URL").expect("RAUTHY_TEST_PG_URL is not set");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("{prefix}_{}_{nanos}", std::process::id());
    let cfg = Config {
        url: Some(url),
        ..Default::default()
    };
    let pool = cfg.create_pool(Some(Runtime::Tokio1), NoTls).unwrap();

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations/postgres");
    let mut files = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| {
            let name = p.file_name().unwrap().to_str().unwrap();
            let nr: u32 = name[1..].split("__").next().unwrap().parse().unwrap();
            (nr, p)
        })
        .collect::<Vec<_>>();
    files.sort();

    let cl = pool.get().await.unwrap();
    cl.batch_execute(&format!(
        "CREATE SCHEMA {schema}; SET search_path TO {schema};"
    ))
    .await
    .unwrap();
    for (_, path) in files {
        cl.batch_execute(&std::fs::read_to_string(path).unwrap())
            .await
            .unwrap();
    }
    (pool, schema)
}

/// A connection of `pool` with `schema` as its `search_path`.
#[cfg(test)]
pub(crate) async fn pg_test_conn(pool: &deadpool_postgres::Pool, schema: &str) -> PgClient {
    let cl = pool.get().await.unwrap();
    cl.batch_execute(&format!("SET search_path TO {schema}"))
        .await
        .unwrap();
    cl
}

/// Sets the database type to Postgres and connects `DB::pg()` to a fresh schema from
/// [`pg_test_pool`], for tests that call functions which take their connection from there. Only
/// once per process. Drop the returned schema at the end of the test.
#[cfg(test)]
pub(crate) async fn init_test_postgres(prefix: &str) -> String {
    use deadpool_postgres::{Config, Runtime};

    let (_, schema) = pg_test_pool(prefix).await;
    let cfg = Config {
        url: env::var("RAUTHY_TEST_PG_URL").ok(),
        options: Some(format!("-c search_path={schema}")),
        ..Default::default()
    };
    let pool = cfg.create_pool(Some(Runtime::Tokio1), NoTls).unwrap();
    assert!(PG_POOL.set(pool).is_ok(), "Postgres is already connected");
    rauthy_common::DB_TYPE
        .set(rauthy_common::DbType::Postgres)
        .expect("the database type is already set");
    schema
}

/// Starts a single hiqlite node with all migrations for the tests of this crate, once per test
/// binary, and sets the database type to hiqlite. The node runs on a runtime of its own, so that
/// it outlives the runtime of the test that started it.
#[cfg(test)]
pub(crate) fn init_test_hiqlite() {
    static INIT: std::sync::Once = std::sync::Once::new();

    INIT.call_once(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let _ = rauthy_common::DB_TYPE.set(rauthy_common::DbType::Hiqlite);

                // `nextest` runs each test in its own process, so the PID keeps parallel nodes
                // apart. The range is below the ephemeral ports, which the OS may
                // assign to any other socket before hiqlite binds them.
                let port_raft = 20_000 + (std::process::id() % 5_000) * 2;
                let port_api = port_raft + 1;
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos();
                let data_dir = env::temp_dir()
                    .join(format!("rauthy_data_test_{}_{nanos}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string();
                let config = hiqlite::NodeConfig {
                    node_id: 1,
                    nodes: vec![hiqlite::Node {
                        id: 1,
                        addr_raft: format!("127.0.0.1:{port_raft}"),
                        addr_api: format!("127.0.0.1:{port_api}"),
                    }],
                    listen_addr_api: "127.0.0.1".into(),
                    listen_addr_raft: "127.0.0.1".into(),
                    data_dir: data_dir.into(),
                    cache_storage_disk: false,
                    secret_raft: "test_secret_raft_1234".to_string(),
                    secret_api: "test_secret_api_12345".to_string(),
                    enc_keys: cryptr::EncKeys::generate().unwrap(),
                    ..Default::default()
                };

                let client = hiqlite::start_node_with_cache::<Cache>(config)
                    .await
                    .unwrap();
                client.wait_until_healthy_db().await;
                client.migrate::<MigrationsHiqlite>().await.unwrap();
                let _ = HIQLITE_CLIENT.set(client);
                tx.send(()).unwrap();

                std::future::pending::<()>().await;
            });
        });
        rx.recv().unwrap();
    });
}
