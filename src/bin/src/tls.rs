use rauthy_data::entity::ca_self_signed::SelfSignedCA;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_data::shutdown;
use rauthy_error::ErrorResponse;
use rauthy_metrics::{TLS_CERT_LDAP_METADATA, TLS_CERT_METADATA};
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;
use tls_hot_reload::CertifiedKeyWatched;
use tokio::{fs, task};
use tracing::{info, warn};

static SELF_SIGNED_DIR: &str = "tls";
static SELF_SIGNED_KEY: &str = "tls/self_signed_key.pem";
static SELF_SIGNED_CERT: &str = "tls/self_signed_cert.pem";

pub async fn load_tls() -> rustls::ServerConfig {
    let vars = &RauthyConfig::get().vars.tls;

    let (key_path, cert_path) = if vars.generate_self_signed {
        check_generate_tls().await;
        (SELF_SIGNED_KEY, SELF_SIGNED_CERT)
    } else {
        (
            vars.key_path.as_deref().unwrap_or("tls/tls.key"),
            vars.cert_path.as_deref().unwrap_or("tls/tls.crt"),
        )
    };

    let ck = load_certified_key(key_path, cert_path).await;
    TLS_CERT_METADATA.set(ck.metadata()).unwrap();
    server_config(ck)
}

/// Loads a hot-reloading TLS config for the LDAP server, with the poll watcher if
/// `tls.poll_watch_interval` is set.
pub async fn load_ldap_server_config(key_path: &str, cert_path: &str) -> rustls::ServerConfig {
    let ck = load_certified_key(key_path, cert_path).await;
    TLS_CERT_LDAP_METADATA.set(ck.metadata()).unwrap();
    server_config(ck)
}

async fn load_certified_key(key_path: &str, cert_path: &str) -> Arc<CertifiedKeyWatched> {
    let result = if let Some(interval) = RauthyConfig::get().vars.tls.poll_watch_interval {
        warn!(
            "Starting TLS hot-reload with the PollWatcher backend and interval {:?}",
            interval
        );
        CertifiedKeyWatched::new_polling(key_path, cert_path, interval).await
    } else {
        CertifiedKeyWatched::new(key_path, cert_path).await
    };

    match result {
        Ok(ck) => ck,
        Err(err) => {
            shutdown::fatal(format!(
                "Cannot load TLS key + cert from {key_path} / {cert_path}: {err}"
            ))
            .await
        }
    }
}

fn server_config(ck: Arc<CertifiedKeyWatched>) -> rustls::ServerConfig {
    rustls::ServerConfig::builder_with_provider(tls_hot_reload::crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("the aws-lc-rs provider always supports the safe default protocol versions")
        .with_no_client_auth()
        .with_cert_resolver(ck)
}

async fn check_generate_tls() {
    info!("Generating self-signed TLS certificates");

    let mut exp = match create_end_entity().await {
        Ok(exp) => exp,
        Err(err) => shutdown::fatal(format!("Cannot generate TLS certificates: {err}")).await,
    };

    task::spawn(async move {
        loop {
            let secs = exp.unix_timestamp() - OffsetDateTime::now_utc().unix_timestamp() - 3600;
            if secs > 0 {
                tokio::time::sleep(Duration::from_secs(secs as u64)).await;
            } else {
                shutdown::fatal("too short lifetime for self-signed end-entity TLS certificates")
                    .await;
            }

            exp = match create_end_entity().await {
                Ok(exp) => exp,
                Err(err) => {
                    shutdown::fatal(format!("Cannot renew the TLS certificates: {err}")).await
                }
            };
        }
    });
}

async fn create_end_entity() -> Result<OffsetDateTime, ErrorResponse> {
    let ca = SelfSignedCA::find_or_generate_new().await?;
    let end_entity = ca.create_end_entity().await?;

    fs::create_dir_all(SELF_SIGNED_DIR).await?;
    fs::write(SELF_SIGNED_KEY, end_entity.key_pem).await?;
    fs::write(SELF_SIGNED_CERT, end_entity.cert_chain_pem).await?;

    Ok(end_entity.exp)
}
