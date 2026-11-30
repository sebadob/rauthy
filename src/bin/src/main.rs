// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::cli_args::Args;
use clap::Parser;
use std::env;
use std::error::Error;

#[cfg(all(
    not(feature = "profiling"),
    feature = "jemalloc",
    not(target_env = "msvc"),
    not(target_os = "openbsd"),
))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

mod cli_args;
mod dummy_data;
mod init_static_vars;
mod logging;
mod server;
mod tls;
mod utils;
mod version_migration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    dotenvy::dotenv().ok();

    // Both `ring` and `aws-lc-rs` are in the dependency tree, so rustls cannot pick a default on
    // its own. Hiqlite installs `ring` when it starts, but it is not started with Postgres + Redis.
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        eprintln!("A default rustls crypto provider has been installed already");
    }

    match Args::parse() {
        Args::Serve(args) => {
            let local_test = env::var("LOCAL_TEST")
                .unwrap_or_else(|_| "false".to_string())
                .parse::<bool>()
                .expect("Cannot parse LOCAL_TEST as bool");

            let res = if local_test {
                server::run(
                    "config-local-test.toml".to_string(),
                    args.secrets_file,
                    false,
                )
                .await
            } else {
                #[cfg(any(debug_assertions, feature = "profiling"))]
                let test_mode = args.test;
                #[cfg(not(any(debug_assertions, feature = "profiling")))]
                let test_mode = false;
                server::run(args.config_file, args.secrets_file, test_mode).await
            };
            if let Err(err) = res {
                // shuts down the database / cache layer cleanly, if it was started already
                rauthy_data::shutdown::fatal(err).await;
            }
        }
        Args::Bootstrap(args) => utils::bootstrap::run(args).await?,
        Args::GenerateConfig(args) => utils::gen_config::generate(args).await?,
        Args::ValidateConfig(args) => utils::validate_config::validate(args).await?,
        Args::GenerateEncKey(args) => utils::gen_enc_keys::generate(args)?,
        Args::GenerateSecrets => utils::gen_secrets::generate()?,
        Args::HashPassword(args) => utils::hash_password::hash(args).await?,
    }

    Ok(())
}
