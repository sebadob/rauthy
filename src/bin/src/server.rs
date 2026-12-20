use crate::logging::setup_logging;
use crate::{init_static_vars, logging, tls, version_migration};
use actix_web::rt::System;
use actix_web::{App, HttpServer, middleware, web};
use actix_web_prom::PrometheusMetricsBuilder;
use prometheus::Registry;
use rauthy_common::constants::{BUILD_TIME, RAUTHY_VERSION};
use rauthy_common::utils::UseDummyAddress;
use rauthy_common::{is_hiqlite, password_hasher};
use rauthy_data::database::{Cache, DB};
use rauthy_data::email::mailer;
use rauthy_data::email::mailer::EMail;
use rauthy_data::email::mailer_callback::EMailCallback;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::pictures::UserPicture;
use rauthy_data::events::health_watch::watch_health;
use rauthy_data::events::listener::EventListener;
use rauthy_data::events::notifier::EventNotifier;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_data::{ListenScheme, entity, shutdown};
use rauthy_handlers::openapi::ApiDoc;
use rauthy_handlers::swagger_ui::{OPENAPI_CONFIG, OPENAPI_JSON};
use rauthy_handlers::{
    api_keys, atproto, auth_providers, backup, blacklist, clients, cors_preflight, dev_only, email,
    events, fed_cm, generic, groups, html, i18n, kv, oidc, pam, roles, scopes, sessions,
    swagger_ui, themes, tos, users,
};
use rauthy_middlewares::csrf_protection::CsrfProtectionMiddleware;
use rauthy_middlewares::ip_blacklist::RauthyIpBlacklistMiddleware;
use rauthy_middlewares::logging::RauthyLoggingMiddleware;
use rauthy_middlewares::principal::RauthyPrincipalMiddleware;
use std::cmp::max;
use std::error::Error;
use std::net::Ipv4Addr;
#[cfg(not(target_os = "windows"))]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use std::{fs, thread};
use tokio::sync::mpsc;
use tokio::time;
use tracing::{debug, error, info, warn};

/// The ASCII art startup banner. It goes to stdout, and into the app log file when
/// `logging.log_file` is set.
const BANNER: &str = r#"
                                                  88
                                            ,d    88
                                            88    88
        8b,dPPYba, ,adPPYYba, 88       88 MM88MMM 88,dPPYba,  8b       d8
        88P'   "Y8 ""     `Y8 88       88   88    88P'    "8a `8b     d8'
        88         ,adPPPPP88 88       88   88    88       88  `8b   d8'
        88         88,    ,88 "8a,   ,a88   88,   88       88   `8b,d8'
        88         `"8bbdP"Y8  `"YbbdP'Y8   "Y888 88       88     Y88'
                                                                  d8'
                                                                 d8'
            "#;

/// Idle timeout for client connections outside proxy mode, matching common reverse proxy
/// defaults so pooled connections survive between requests, and more importantly during the
/// redirect dance for the auth code flow.
const CONNECTION_IDLE_TIMEOUT: Duration = Duration::from_secs(75);

/// Idle timeout for client connections behind a reverse proxy, where connections come from
/// long-lived pools and stay warm much longer.
const CONNECTION_IDLE_TIMEOUT_PROXY: Duration = Duration::from_secs(600);

pub async fn run(
    config_file: String,
    secrets_file: String,
    test_mode: bool,
) -> Result<(), Box<dyn Error>> {
    let (tx_email, rx_email) = mpsc::channel::<(EMail, EMailCallback)>(16);
    let (tx_events, rx_events) = flume::unbounded();
    let (tx_events_router, rx_events_router) = flume::unbounded();

    info!("Initializing Config");
    let (rauthy_config, node_config) = RauthyConfig::build(
        config_file,
        secrets_file,
        tx_email.clone(),
        tx_events.clone(),
        tx_events_router.clone(),
    )
    .await?;
    rauthy_config.init_static();
    init_static_vars::trigger().await;

    let log_level = setup_logging();

    if !logging::is_log_fmt_json() {
        if RauthyConfig::get().vars.logging.log_file.is_some() {
            info!("{BANNER}");
        } else {
            println!("{BANNER}");
            // On some terminals, the banner gets mixed up
            // with the first other logs without this short sleep.
            time::sleep(Duration::from_micros(10)).await;
        }
    }

    info!("Starting Rauthy v{RAUTHY_VERSION} ({})", *BUILD_TIME);
    info!("Log Level set to '{log_level}'");
    if test_mode {
        warn!("Application started in Integration Test Mode");
    }

    RauthyConfig::debug_logs();
    if let Err(err) = rauthy_data::migration::bootstrap::purge_expired_generated_secrets().await {
        warn!("Could not purge bootstrap generated-secret container: {err}");
    }

    // init BEFORE Hiqlite to avoid issues in case of misconfiguration
    rauthy_data::ipgeo::init_geo().await;

    // After `DB::init()`, any fatal error must go through `shutdown::fatal()` or be returned to
    // `main()`, which shuts down the database / cache layer cleanly before the process exits.
    if let Err(err) = DB::init(node_config).await {
        shutdown::fatal(format!("Error starting the database / cache layer: {err}")).await;
    }

    debug!("Starting E-Mail handler");
    tokio::spawn(mailer::sender(rx_email));

    // MUST start before we go into `DB::migrate()` - we may need it inside.
    debug!("Starting Password Hasher");
    tokio::spawn(password_hasher::run());

    debug!("Waiting for Raft-Node to be in sync with the cluster");
    if let Err(err) = DB::hql()
        .wait_for_cluster_sync_timeout(Duration::from_secs(30))
        .await
    {
        // This should never happen in reality. Syncs should even be done in ms rather than seconds.
        error!("Waiting for Raft-cluster sync timed out: {err}");
    }

    debug!("Applying database migrations");
    let previous_db_version = match DB::migrate().await {
        Ok(version) => version,
        Err(err) => shutdown::fatal(format!("Database migration error: {err}")).await,
    };

    debug!("Starting Events handler");
    if let Err(err) = EventNotifier::init_notifiers(tx_email).await {
        shutdown::fatal(format!("Cannot initialize the event notifiers: {err}")).await;
    }
    tokio::spawn(EventListener::listen(
        tx_events_router,
        rx_events_router,
        rx_events,
    ));

    debug!("Starting health watch");
    tokio::spawn(watch_health());

    // Loop, because you could get into a race condition when recovery a HA Leader after lost volume
    while let Err(err) =
        version_migration::manual_version_migrations(previous_db_version.clone()).await
    {
        error!("Error during version migration: {err:?}");
        time::sleep(Duration::from_secs(1)).await;
    }

    if let Err(err) = UserPicture::test_config().await {
        shutdown::fatal(format!("Invalid user picture configuration: {err}")).await;
    }

    // A client with an algorithm Rauthy has no key for is rejected on every write, and an
    // `[[id_jag.audiences]]` entry stops the node at startup. Flipping
    // `access.pqc_signatures_enabled` back to `false` is neither: the stored `ML-DSA` keys keep
    // signing, `rotate` stops generating new ones, and `jwks_cleanup` never deletes the newest set
    // of an algorithm, so every node names the clients that are affected.
    if !RauthyConfig::get().vars.access.pqc_signatures_enabled
        && let Ok(mut clients) = Client::find_all().await
    {
        clients.retain(|c| {
            c.access_token_alg.starts_with("ML-DSA") || c.id_token_alg.starts_with("ML-DSA")
        });
        for client in clients {
            warn!(
                "Client '{}' signs its `access_token` with {} and its `id_token` with {}, while \
                `access.pqc_signatures_enabled` is off - that key set keeps signing, is never \
                rotated, and each token request fails once it is gone",
                client.id, client.access_token_alg, client.id_token_alg
            );
        }
    }

    // We need to clear some caches
    DB::hql().clear_cache(Cache::Html).await?;
    // whole App cache to make sure config changes are always updated
    DB::hql().clear_cache(Cache::App).await?;
    // Ephemeral clients are cached as `Client`, an entry from an older version may not decode
    // anymore. They are rebuilt from their document on the next request.
    DB::hql().clear_cache(Cache::ClientEphemeral).await?;

    #[cfg(debug_assertions)]
    {
        DB::hql().clear_cache(Cache::Atproto).await?;
        DB::hql().clear_cache(Cache::DeviceCode).await?;
        DB::hql().clear_cache(Cache::ClientDynamic).await?;
        DB::hql().clear_cache(Cache::ClientSecret).await?;
        DB::hql().clear_cache(Cache::DPoPNonce).await?;
        DB::hql().clear_cache(Cache::JwksRemote).await?;
        DB::hql().clear_cache(Cache::ThemeTs).await?;
        DB::hql().clear_cache(Cache::IpBlacklist).await?;
        DB::hql().clear_cache(Cache::IpRateLimit).await?;
        DB::hql().clear_cache(Cache::Session).await?;
        DB::hql().clear_cache(Cache::PoW).await?;
        DB::hql().clear_cache(Cache::ToS).await?;
        DB::hql().clear_cache(Cache::User).await?;
        DB::hql().clear_cache(Cache::PAM).await?;
        DB::hql().clear_cache(Cache::ConsentContent).await?;
    }

    {
        let cfg = &RauthyConfig::get().vars.server;
        if cfg.swagger_ui_enable {
            OPENAPI_JSON.set(ApiDoc::build().to_json()?)?;
            let _ = *OPENAPI_CONFIG;
        }
    }

    if RauthyConfig::get().vars.atproto.enable
        && let Err(err) = entity::atproto::Client::init_provider().await
    {
        shutdown::fatal(format!("Failed to initialize the atproto provider: {err}")).await;
    }

    rauthy_schedulers::spawn();

    if RauthyConfig::get().vars.ldap.enable {
        let ldap = &RauthyConfig::get().vars.ldap;
        let tls = match (&ldap.key_path, &ldap.cert_path) {
            _ if ldap.plain_text => None,
            (Some(key), Some(cert)) => {
                Some(tls::load_server_config(key.clone(), cert.clone()).await)
            }
            _ => Some(tls::load_tls().await),
        };
        tokio::spawn(rauthy_ldap::run(tls.map(Arc::new)));
    }

    if RauthyConfig::get().vars.server.metrics_enable {
        server_with_metrics().await?;
    } else {
        server_without_metrics().await?;
    }

    DB::hql().shutdown().await?;

    Ok(())
}

// TODO Currently, we have some duplicated code in here for building the HttpServer.
// This is due to the strict typing from actix_web. We want to be able to conditionally `.wrap`
// the server with an optional prometheus metrics collector.
// The issue here is, that any additional `.wrap()` changes the auto-derived type for
// `actix_web::App` and we can't make it "pretty" easily, as we can do it for additional services.
//
// There is most probably a way to do this when we wrap it inside something like
// `Box<dyn ServiceFactory<_>>`, but I have not figured out the correct type for that yet.

async fn server_with_metrics() -> std::io::Result<()> {
    let listen_scheme = RauthyConfig::get().listen_scheme.clone();
    let listen_addr = RauthyConfig::get().vars.server.listen_address.to_string();

    let shared_registry = Registry::new();
    let metrics = PrometheusMetricsBuilder::new("api")
        .registry(shared_registry.clone())
        .endpoint("/metrics")
        .exclude("/favicon.ico")
        .exclude("/metrics")
        .build()
        .unwrap();

    thread::spawn(move || {
        let vars = &RauthyConfig::get().vars.server;
        if let Err(err) = Ipv4Addr::from_str(&vars.metrics_addr) {
            shutdown::trigger(format!("Error parsing METRICS_ADDR: {err}"));
            return;
        }
        let addr_full = format!("{}:{}", vars.metrics_addr, vars.metrics_port);

        info!("Metrics available on: http://{addr_full}/metrics");
        // TODO create single threaded runtime specifically -> probably use tokio
        let res = System::new().block_on(async move {
            HttpServer::new(move || App::new().wrap(metrics.clone()))
                .workers(1)
                .bind(addr_full)?
                .run()
                .await
        });
        if let Err(err) = res {
            shutdown::trigger(format!("Metrics server error: {err}"));
        }
    });

    let metrics_collector = PrometheusMetricsBuilder::new("rauthy")
        .registry(shared_registry)
        // no endpoint means it will not expose one, only collect data
        .exclude("/favicon.ico")
        .exclude("/metrics")
        // Requests that match no route (scans) as one label value, not
        // one series per path.
        .mask_unmatched_patterns("UNKNOWN")
        .build()
        .unwrap();

    let connection_idle_timeout = if RauthyConfig::get().vars.server.proxy_mode {
        CONNECTION_IDLE_TIMEOUT_PROXY
    } else {
        CONNECTION_IDLE_TIMEOUT
    };

    let server = HttpServer::new(move || {
        let mut app = App::new()
            .wrap(RauthyLoggingMiddleware)
            .wrap(RauthyPrincipalMiddleware)
            .wrap(CsrfProtectionMiddleware)
            .wrap(default_headers())
            // TODO currently, there is no nice way to conditionally add the public metrics
            // collecting, apart from specifying the whole server builder twice at this point.
            // This is due to the very strict typing. Maybe we can extract most builders into
            // separate functions somehow to get rid of it with disabled metrics.
            //
            // It is most probably possible to define `app` with some form of `Box<dyn ...>` to be
            // able to build 2 different versions of `app` at this point, but I have not figured
            // out the correct type yet.
            .wrap(metrics_collector.clone())
            // The mock ATProto server documents for the integration tests. Registered before the
            // well-known services, because the AS metadata route shadows rauthy's own document
            // in dev mode and serves that document whenever dev mode is off.
            .service(dev_only::get_did_json)
            .service(dev_only::get_oauth_protected_resource)
            .service(dev_only::get_oauth_authorization_server)
            .service(dev_only::get_get_session)
            .service(oidc::get_well_known)
            .service(oidc::get_well_known_oauth)
            .service(oidc::get_well_known_oauth_rfc8414)
            .service(oidc::get_well_known_oauth_rfc8414_trailing)
            .service(fed_cm::get_fed_cm_well_known)
            // Important: Do not move this middleware do need the least amount of computing
            // for blacklisted IPs -> middlewares are executed in reverse order -> this one first
            .wrap(RauthyIpBlacklistMiddleware)
            .service(api_services())
            // Register the catch-all for every standard HTTP method, so that non-GET scan
            // requests (POST/PUT/...) are also caught by the pre-blacklisting in `catch_all`
            // instead of just receiving a 405 Method Not Allowed.
            .service(
                web::resource("/{_:.*}")
                    .route(web::get().to(generic::catch_all))
                    .route(web::post().to(generic::catch_all))
                    .route(web::put().to(generic::catch_all))
                    .route(web::delete().to(generic::catch_all))
                    .route(web::head().to(generic::catch_all))
                    // no `web::options()` helper exists in actix-web, use the generic method route
                    .route(web::method(actix_web::http::Method::OPTIONS).to(generic::catch_all))
                    .route(web::patch().to(generic::catch_all)),
            );

        #[cfg(not(target_os = "windows"))]
        if matches!(
            &RauthyConfig::get().listen_scheme,
            ListenScheme::UnixHttp | ListenScheme::UnixHttps
        ) {
            app = app.app_data(UseDummyAddress);
        }

        app
    })
    // overwrites the number of worker threads -> default == available cpu cores
    .workers(workers())
    .shutdown_timeout(10)
    .keep_alive(connection_idle_timeout);

    match listen_scheme {
        ListenScheme::Http => {
            server
                .bind(format!(
                    "{listen_addr}:{}",
                    RauthyConfig::get().vars.server.port_http
                ))?
                .run()
                .await
        }

        ListenScheme::Https => {
            server
                .bind_rustls_0_23(
                    format!(
                        "{listen_addr}:{}",
                        RauthyConfig::get().vars.server.port_https
                    ),
                    tls::load_tls().await,
                )?
                .run()
                .await
        }

        ListenScheme::HttpHttps => {
            server
                .bind(format!(
                    "{listen_addr}:{}",
                    RauthyConfig::get().vars.server.port_http
                ))?
                .bind_rustls_0_23(
                    format!(
                        "{listen_addr}:{}",
                        RauthyConfig::get().vars.server.port_https
                    ),
                    tls::load_tls().await,
                )?
                .run()
                .await
        }

        #[cfg(not(target_os = "windows"))]
        ListenScheme::UnixHttp | ListenScheme::UnixHttps => {
            prepare_uds_dir(&listen_addr).await?;

            let perms = RauthyConfig::get().vars.server.uds_permissions;
            let server = server.bind_uds(&listen_addr)?;
            tokio::fs::set_permissions(
                listen_addr,
                fs::Permissions::from_mode(perms.socket_mode()),
            )
            .await?;
            server.run().await
        }
    }
}

async fn server_without_metrics() -> std::io::Result<()> {
    let listen_scheme = RauthyConfig::get().listen_scheme.clone();
    let listen_addr = RauthyConfig::get().vars.server.listen_address.to_string();

    let connection_idle_timeout = if RauthyConfig::get().vars.server.proxy_mode {
        CONNECTION_IDLE_TIMEOUT_PROXY
    } else {
        CONNECTION_IDLE_TIMEOUT
    };

    let server = HttpServer::new(move || {
        let mut app = App::new()
            .wrap(RauthyLoggingMiddleware)
            .wrap(RauthyPrincipalMiddleware)
            .wrap(CsrfProtectionMiddleware)
            .wrap(default_headers())
            // The mock ATProto server documents for the integration tests. Registered before the
            // well-known services, because the AS metadata route shadows rauthy's own document
            // in dev mode and serves that document whenever dev mode is off.
            .service(dev_only::get_did_json)
            .service(dev_only::get_oauth_protected_resource)
            .service(dev_only::get_oauth_authorization_server)
            .service(dev_only::get_get_session)
            .service(oidc::get_well_known)
            .service(oidc::get_well_known_oauth)
            .service(oidc::get_well_known_oauth_rfc8414)
            .service(oidc::get_well_known_oauth_rfc8414_trailing)
            .service(fed_cm::get_fed_cm_well_known)
            // Important: Do not move this middleware do need the least amount of computing
            // for blacklisted IPs -> middlewares are executed in reverse order -> this one first
            .wrap(RauthyIpBlacklistMiddleware)
            .service(api_services())
            // Register the catch-all for every standard HTTP method, so that non-GET scan
            // requests (POST/PUT/...) are also caught by the pre-blacklisting in `catch_all`
            // instead of just receiving a 405 Method Not Allowed.
            .service(
                web::resource("/{_:.*}")
                    .route(web::get().to(generic::catch_all))
                    .route(web::post().to(generic::catch_all))
                    .route(web::put().to(generic::catch_all))
                    .route(web::delete().to(generic::catch_all))
                    .route(web::head().to(generic::catch_all))
                    // no `web::options()` helper exists in actix-web, use the generic method route
                    .route(web::method(actix_web::http::Method::OPTIONS).to(generic::catch_all))
                    .route(web::patch().to(generic::catch_all)),
            );

        #[cfg(not(target_os = "windows"))]
        if matches!(
            &RauthyConfig::get().listen_scheme,
            ListenScheme::UnixHttp | ListenScheme::UnixHttps
        ) {
            app = app.app_data(UseDummyAddress);
        }

        app
    })
    // overwrites the number of worker threads -> default == available cpu cores
    .workers(workers())
    .shutdown_timeout(10)
    .keep_alive(connection_idle_timeout);

    match listen_scheme {
        ListenScheme::Http => {
            server
                .bind(format!(
                    "{listen_addr}:{}",
                    RauthyConfig::get().vars.server.port_http
                ))?
                .run()
                .await
        }

        ListenScheme::Https => {
            server
                .bind_rustls_0_23(
                    format!(
                        "{listen_addr}:{}",
                        RauthyConfig::get().vars.server.port_https
                    ),
                    tls::load_tls().await,
                )?
                .run()
                .await
        }

        ListenScheme::HttpHttps => {
            server
                .bind(format!(
                    "{listen_addr}:{}",
                    RauthyConfig::get().vars.server.port_http
                ))?
                .bind_rustls_0_23(
                    format!(
                        "{listen_addr}:{}",
                        RauthyConfig::get().vars.server.port_https
                    ),
                    tls::load_tls().await,
                )?
                .run()
                .await
        }

        #[cfg(not(target_os = "windows"))]
        ListenScheme::UnixHttp | ListenScheme::UnixHttps => {
            prepare_uds_dir(&listen_addr).await?;

            let perms = RauthyConfig::get().vars.server.uds_permissions;
            let server = server.bind_uds(&listen_addr)?;
            tokio::fs::set_permissions(
                listen_addr,
                fs::Permissions::from_mode(perms.socket_mode()),
            )
            .await?;
            server.run().await
        }
    }
}

/// Creates the parent directory of a UNIX domain socket path if missing and applies the
/// configured `uds_permissions` preset to it.
#[cfg(not(target_os = "windows"))]
async fn prepare_uds_dir(path: impl AsRef<Path>) -> std::io::Result<()> {
    let path = path.as_ref();
    let perms = RauthyConfig::get().vars.server.uds_permissions;

    if let Some(parent) = path.parent() {
        // A bare filename has an empty parent component, and `.` would point at the working
        // directory, which must never be touched.
        if !parent.as_os_str().is_empty() && parent != Path::new(".") {
            tokio::fs::create_dir_all(parent).await?;
            tokio::fs::set_permissions(parent, fs::Permissions::from_mode(perms.dir_mode()))
                .await?;
        }
    }

    Ok(())
}

fn default_headers() -> middleware::DefaultHeaders {
    middleware::DefaultHeaders::new()
        .add(("x-frame-options", "DENY"))
        .add(("x-content-type-options", "nosniff"))
        .add((
            "strict-transport-security",
            "max-age=31536000;includeSubDomains",
        ))
        .add(("referrer-policy", "no-referrer"))
        .add(("x-robots-tag", "noindex, nofollow"))
        .add((
            "content-security-policy",
            "frame-ancestors 'none'; object-src 'none';",
        ))
        .add(("cache-control", "no-store"))
}

fn api_services() -> actix_web::Scope {
    web::scope("/auth")
        .service(generic::redirect_v1)
        .service(users::get_user_webid)
        .service(
            web::scope("/v1")
                .service(api_keys::get_api_keys)
                .service(api_keys::post_api_key)
                .service(api_keys::put_api_key)
                .service(api_keys::delete_api_key)
                .service(api_keys::get_api_key_test)
                .service(api_keys::put_api_key_secret)
                .service(atproto::get_atproto_client_metadata)
                .service(auth_providers::post_providers)
                .service(auth_providers::get_providers_minimal)
                .service(auth_providers::post_provider)
                .service(auth_providers::post_provider_login)
                .service(auth_providers::get_provider_delete_safe)
                .service(auth_providers::post_provider_lookup)
                .service(auth_providers::get_provider_callback_html)
                .service(auth_providers::post_provider_callback)
                .service(auth_providers::get_provider_redirect_uris)
                .service(auth_providers::post_provider_form_post)
                .service(auth_providers::delete_provider_link)
                .service(auth_providers::put_provider)
                .service(auth_providers::delete_provider)
                .service(auth_providers::get_provider_img)
                .service(auth_providers::put_provider_img)
                .service(auth_providers::delete_provider_img)
                .service(auth_providers::post_provider_link)
                .service(backup::get_backups)
                .service(backup::post_backup)
                .service(backup::get_backup_local)
                .service(backup::get_backup_s3)
                .service(blacklist::get_blacklist)
                .service(blacklist::post_blacklist)
                .service(blacklist::delete_blacklist)
                .service(cors_preflight::options_clients_dyn)
                .service(cors_preflight::options_authorize)
                .service(cors_preflight::options_certs)
                .service(cors_preflight::options_certs_by_kid)
                .service(cors_preflight::options_logout)
                .service(cors_preflight::options_token)
                .service(cors_preflight::options_token_revoke)
                .service(cors_preflight::options_introspect)
                .service(cors_preflight::options_userinfo)
                .service(cors_preflight::options_users_picture)
                .service(cors_preflight::options_users_register)
                .service(cors_preflight::options_atproto_metadata)
                .service(cors_preflight::options_openid_configuration)
                .service(email::get_email_jobs)
                .service(email::post_send_email)
                .service(email::post_email_job_cancel)
                .service(events::post_events)
                .service(events::sse_events)
                .service(events::post_event_test)
                .service(dev_only::get_template)
                .service(dev_only::get_dev_consent)
                .service(dev_only::post_dev_only_endpoints)
                .service(dev_only::get_atproto_authorize)
                .service(dev_only::post_atproto_mock)
                .service(dev_only::get_apple_authorize)
                .service(dev_only::post_apple_token)
                .service(dev_only::get_apple_keys)
                .service(dev_only::get_apple_keys_alt)
                .service(html::get_index)
                .service(html::get_account_html)
                .service(html::get_admin_html)
                .service(html::get_admin_api_keys_html)
                .service(html::get_admin_attr_html)
                .service(html::get_admin_blacklist_html)
                .service(html::get_admin_clients_html)
                .service(html::get_admin_config_argon2_html)
                .service(html::get_admin_config_backups_html)
                .service(html::get_admin_config_encryption_html)
                .service(html::get_admin_config_jwks_html)
                .service(html::get_admin_config_policy_html)
                .service(html::get_admin_config_tos_html)
                .service(html::get_admin_docs_html)
                .service(html::get_admin_events_html)
                .service(html::get_admin_groups_html)
                .service(html::get_admin_kv_html)
                .service(html::get_admin_roles_html)
                .service(html::get_admin_scopes_html)
                .service(html::get_admin_pam_html)
                .service(html::get_admin_providers_html)
                .service(html::get_admin_sessions_html)
                .service(html::get_admin_users_html)
                .service(html::get_device_html)
                .service(html::get_fed_cm_html)
                .service(generic::get_auth_check)
                .service(generic::get_auth_check_admin)
                .service(generic::get_keep_alive)
                .service(generic::get_timezones)
                .service(generic::post_update_language)
                .service(generic::get_version)
                .service(generic::get_instance_label)
                .service(generic::get_whoami)
                .service(kv::get_kv_ns)
                .service(kv::post_kv_ns)
                .service(kv::put_kv_ns)
                .service(kv::delete_kv_ns)
                .service(kv::get_kv_ns_access)
                .service(kv::post_kv_ns_access)
                .service(kv::put_kv_ns_access)
                .service(kv::delete_kv_ns_access)
                .service(kv::post_kv_ns_access_secret)
                .service(kv::get_kv_ns_values)
                .service(kv::post_kv_ns_values)
                .service(kv::put_kv_ns_values)
                .service(kv::delete_kv_ns_value)
                .service(kv::get_kv_pub_value)
                .service(kv::get_kv_keys_ext)
                .service(kv::get_kv_values_ext)
                .service(kv::put_kv_value_ext)
                .service(kv::get_kv_value_ext)
                .service(kv::delete_kv_value_ext)
                .service(kv::get_kv_access_test_ext)
                .service(oidc::get_authorize)
                .service(oidc::post_authorize)
                .service(oidc::post_authorize_refresh)
                .service(oidc::post_device_auth)
                .service(oidc::post_device_verify)
                .service(oidc::get_callback_html)
                .service(oidc::get_certs)
                .service(oidc::get_cert_by_kid)
                .service(oidc::get_logout)
                .service(oidc::post_logout)
                .service(oidc::rotate_jwk)
                .service(oidc::post_session)
                .service(oidc::get_session_info)
                .service(oidc::get_session_xsrf)
                .service(clients::get_clients)
                .service(clients::get_client_by_id)
                .service(clients::get_client_favicon)
                .service(clients::get_client_logo)
                .service(clients::put_client_favicon)
                .service(clients::put_client_logo)
                .service(clients::delete_client_favicon)
                .service(clients::delete_client_logo)
                .service(clients::get_client_secret)
                .service(clients::post_clients)
                .service(clients::put_clients)
                .service(clients::put_generate_client_secret)
                .service(clients::delete_client)
                .service(clients::post_clients_dyn)
                .service(clients::get_clients_dyn)
                .service(clients::put_clients_dyn)
                .service(clients::get_forward_auth_oidc)
                .service(clients::get_forward_auth_callback)
                .service(clients::post_client_validate_uri)
                .service(generic::get_login_time)
                .service(fed_cm::get_fed_cm_accounts)
                .service(fed_cm::get_fed_cm_config)
                .service(fed_cm::get_fed_cm_client_meta)
                .service(fed_cm::get_fed_cm_well_known)
                .service(fed_cm::post_fed_cm_token)
                .service(fed_cm::get_fed_client_config)
                .service(fed_cm::get_fed_cm_status)
                .service(pam::get_pam_emails_unlinked)
                .service(pam::get_pam_groups)
                .service(pam::post_pam_groups)
                .service(pam::delete_pam_group)
                .service(pam::get_pam_group_hosts_count)
                .service(pam::get_hosts)
                .service(pam::post_hosts)
                .service(pam::get_hosts_user_access)
                .service(pam::get_host_details)
                .service(pam::put_host)
                .service(pam::post_host_secret)
                .service(pam::put_host_secret)
                .service(pam::delete_host)
                .service(pam::post_host_whoami)
                .service(pam::post_getent)
                .service(pam::post_login)
                .service(pam::post_mfa_start)
                .service(pam::post_mfa_finish)
                .service(pam::post_preflight)
                .service(pam::get_pam_users)
                .service(pam::post_pam_users)
                .service(pam::post_pam_password)
                .service(pam::get_pam_user_self)
                .service(pam::post_pam_user_self_authorized_keys)
                .service(pam::delete_pam_user_self_authorized_keys)
                .service(pam::get_pam_users_authorized_keys)
                .service(pam::get_pam_user)
                .service(pam::put_pam_user)
                .service(pam::delete_pam_user)
                .service(pam::delete_pam_user_authorized_key)
                .service(pam::get_validate_user)
                .service(users::get_users)
                .service(users::get_users_register)
                .service(users::post_users_register)
                .service(html::get_user_password_reset_fixed)
                .service(users::get_user_values_config)
                .service(users::get_cust_attr)
                .service(users::post_cust_attr)
                .service(users::put_cust_attr)
                .service(users::delete_cust_attr)
                .service(users::get_user_picture_config)
                .service(users::get_user_by_id)
                .service(users::get_user_attr)
                .service(users::get_user_attr_editable)
                .service(users::put_user_attr)
                .service(users::post_user_mfa_token)
                .service(users::put_user_picture)
                .service(users::get_user_picture)
                .service(users::delete_user_picture)
                .service(users::get_user_devices)
                .service(users::put_user_device_name)
                .service(users::delete_user_device)
                .service(users::get_user_consents)
                .service(users::delete_user_consent)
                .service(users::delete_user_consents_all)
                .service(users::get_user_webid_data)
                .service(users::put_user_webid_data)
                .service(users::get_user_email_confirm)
                .service(users::post_user_self_convert_passkey)
                .service(users::put_user_self_preferred_username)
                .service(generic::post_password_hash_times)
                .service(sessions::get_sessions)
                .service(sessions::delete_sessions)
                .service(sessions::delete_session_by_id)
                .service(sessions::delete_sessions_for_user)
                .service(tos::get_tos)
                .service(tos::post_tos)
                .service(tos::get_tos_latest)
                .service(tos::get_tos_user_status)
                .service(tos::post_tos_accept)
                .service(tos::post_tos_deny)
                .service(users::get_user_password_reset)
                .service(users::put_user_password_reset)
                .service(users::get_user_by_email)
                .service(users::post_users)
                .service(users::put_user_by_id)
                .service(users::patch_user)
                .service(users::put_user_self)
                .service(users::get_user_self_delete_config)
                .service(users::delete_user_self)
                .service(users::delete_user_by_id)
                .service(users::post_user_password_request_reset)
                .service(users::get_user_revoke)
                .service(users::get_user_webauthn_passkeys)
                .service(users::post_webauthn_reg_start)
                .service(users::post_webauthn_reg_finish)
                .service(users::post_webauthn_auth_start)
                .service(users::post_webauthn_auth_start_login)
                .service(users::post_webauthn_auth_finish)
                .service(users::post_webauthn_auth_finish_login)
                .service(users::delete_webauthn)
                .service(generic::get_password_policy)
                .service(generic::put_password_policy)
                .service(generic::post_pow)
                .service(generic::get_search)
                .service(groups::get_groups)
                .service(groups::get_group_users)
                .service(groups::post_group)
                .service(groups::put_group)
                .service(groups::delete_group)
                .service(roles::get_roles)
                .service(roles::get_role_users)
                .service(roles::post_role)
                .service(roles::put_role)
                .service(roles::delete_role)
                .service(scopes::get_scopes)
                .service(scopes::post_scope)
                .service(scopes::put_scope)
                .service(scopes::delete_scope)
                .service(oidc::post_token)
                .service(oidc::post_token_revoke)
                .service(oidc::post_token_introspect)
                .service(oidc::get_userinfo)
                .service(oidc::post_userinfo)
                .service(oidc::get_forward_auth)
                .service(generic::get_enc_keys)
                .service(generic::post_migrate_enc_key)
                .service(generic::ping)
                .service(themes::get_theme)
                .service(themes::post_theme)
                .service(themes::put_theme)
                .service(themes::delete_theme)
                .service(oidc::get_well_known)
                .service(oidc::get_well_known_oauth)
                .service(generic::get_health)
                .service(generic::get_i18n_config)
                .service(i18n::get_i18n_common)
                .service(i18n::get_i18n_admin)
                .service(generic::get_ready)
                .service(swagger_ui::get_openapi_doc)
                .service(swagger_ui::get_swagger_ui)
                .service(users::get_user_otps)
                .service(users::post_user_otp)
                .service(users::put_user_otp)
                .service(users::delete_user_otp)
                .service(users::post_otp_auth_start_login)
                .service(users::post_otp_auth_resend)
                .service(users::post_otp_auth_finish_login)
                .service(html::get_static_assets), // catch-all GET routes
        )
}

fn workers() -> usize {
    let vars = &RauthyConfig::get().vars;
    let mut workers = vars.server.http_workers as usize;
    if workers == 0 {
        let cores = num_cpus::get();
        if cores < 4 {
            workers = 1;
        } else {
            let reserve = if is_hiqlite() { 2 } else { 1 };
            workers = max(
                2,
                cores as i64 - i64::from(vars.hashing.max_hash_threads) - reserve,
            ) as usize;
        }
    }
    workers
}
