use crate::database::DB;
use crate::entity::jwk::Jwk;
use hiqlite::macros::params;
use rauthy_common::is_hiqlite;
use rauthy_error::ErrorResponse;
use tracing::{debug, info};

mod api_key;
mod clients;
pub mod generated_secrets;
mod groups;
mod jwks;
mod prune;
mod rauthy_admin;
mod roles;
mod scopes;
mod types;
mod user_attrs;
mod users;

macro_rules! bootstrap_data {
    ($type:ty, $e:expr) => {{
        use validator::Validate;

        let path = format!(
            "{}/{}.json",
            crate::rauthy_config::RauthyConfig::get()
                .vars
                .bootstrap
                .bootstrap_dir,
            $e
        );
        let Ok(content) = tokio::fs::read(&path).await else {
            tracing::debug!("No file for bootstrapping '{}'", path);
            return Ok(Default::default());
        };
        if content.is_empty() {
            tracing::debug!("Empty file for bootstrapping '{}'", path);
            return Ok(Default::default());
        }
        let data = serde_json::from_slice::<Vec<$type>>(&content)?;
        if data.is_empty() {
            tracing::debug!("Empty data for bootstrapping '{}'", path);
            return Ok(Default::default());
        }

        for d in &data {
            if let Err(err) = d.validate() {
                panic!(
                    "Validation error when bootstrapping data from '{}':\n\n{:?}\n\n{:?}\n",
                    path, d, err
                );
            }
        }

        data
    }};
}

pub(crate) use bootstrap_data;

pub async fn purge_expired_generated_secrets() -> Result<(), ErrorResponse> {
    let path = &crate::rauthy_config::RauthyConfig::get()
        .vars
        .bootstrap
        .generated_secrets_file;
    generated_secrets::purge_if_expired(path.as_ref()).await?;
    Ok(())
}

/// Initializes an empty production database for a new deployment
pub async fn migrate_init_prod() -> Result<(), ErrorResponse> {
    // check if the database is un-initialized by looking at the jwks table, which should be empty
    let sql = "SELECT * FROM JWKS";
    let jwks: Vec<Jwk> = if is_hiqlite() {
        DB::hql().query_as(sql, params!()).await?
    } else {
        DB::pg_query(sql, &[], 8).await?
    };

    if !jwks.is_empty() {
        if crate::rauthy_config::RauthyConfig::get()
            .vars
            .bootstrap
            .reconcile
        {
            reconcile().await?;
        }
        return Ok(());
    }

    info!("Initializing empty production database");

    // Validate the bootstrap clients' redirect URIs before the first write, so that an invalid
    // one fails before anything is changed. This does not make the whole init atomic: once JWKs
    // exist, it never runs again, and any other failure later on can still leave a partially
    // initialized database behind.
    validate_additional_data().await?;

    // For initializing a prod database, we need to:
    // - delete init_admin and client
    // - set new random password for admin and log to console with the first startup
    // - generate a new set of JWKs
    // - possibly bootstrap additional, optional data

    // cleanup
    let sql_1 = "DELETE FROM clients WHERE id = 'init_client'";
    let sql_2 = "DELETE FROM users WHERE email IN ('init_admin@localhost', 'test_admin@localhost')";

    if is_hiqlite() {
        DB::hql().execute(sql_1, params!()).await?;
        DB::hql().execute(sql_2, params!()).await?;
    } else {
        DB::pg_execute(sql_1, &[]).await?;
        DB::pg_execute(sql_2, &[]).await?;
    }

    rauthy_admin::bootstrap().await?;
    jwks::bootstrap().await?;
    bootstrap_additional_data_validated().await?;

    info!("Production database initialized successfully");

    Ok(())
}

/// Re-applies the bootstrap groups, roles, scopes and clients against an already initialized
/// database. Missing entries are created, changed ones updated. Entries listed in `managed.json`
/// that are gone from their data file are deleted afterward.
async fn reconcile() -> Result<(), ErrorResponse> {
    info!("Reconciling bootstrap data");

    // Parse and validate all files before the first write. References between them (client ->
    // scope, scope -> user attribute) are still checked while applying, like during bootstrap.
    let groups = groups::load().await?;
    let roles = roles::load().await?;
    let scopes = scopes::load().await?;
    let clients = clients::load().await?;
    let prune = prune::load()
        .await?
        .map(|managed| managed.to_prune(&clients, &groups, &roles, &scopes));

    groups::reconcile(groups).await?;
    roles::reconcile(roles).await?;
    scopes::reconcile(scopes).await?;
    clients::reconcile(clients).await?;

    if let Some(prune) = prune {
        prune.execute().await?;
    }

    Ok(())
}

/// Finds the existing entry for a bootstrap entry: by `id` if one is given, otherwise by `name`.
fn find_existing_entry<'a, T>(
    existing: &'a [T],
    id: Option<&str>,
    name: &str,
    key: impl Fn(&T) -> (&str, &str),
) -> Option<&'a T> {
    existing.iter().find(|e| {
        let (e_id, e_name) = key(e);
        match id {
            Some(id) => e_id == id,
            None => e_name == name,
        }
    })
}

// We want to be able to call this during DEV as well to always be sure that it works.
#[cold]
pub async fn bootstrap_additional_data() -> Result<(), ErrorResponse> {
    validate_additional_data().await?;
    bootstrap_additional_data_validated().await
}

/// Checks the bootstrap data that cannot be validated by `bootstrap_data!` alone, before
/// anything is written.
async fn validate_additional_data() -> Result<(), ErrorResponse> {
    clients::validate().await
}

async fn bootstrap_additional_data_validated() -> Result<(), ErrorResponse> {
    debug!("Bootstrapping additional data");

    api_key::bootstrap().await?;
    groups::bootstrap().await?;
    roles::bootstrap().await?;
    user_attrs::bootstrap().await?;
    scopes::bootstrap().await?;
    clients::bootstrap().await?;
    users::bootstrap().await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::find_existing_entry;

    #[test]
    fn test_find_existing_entry() {
        fn key<'a>(e: &'a (&str, &str)) -> (&'a str, &'a str) {
            (e.0, e.1)
        }

        let existing = [("id1", "admin"), ("id2", "user")];

        // by id, also when the name changed -> a rename
        assert_eq!(
            find_existing_entry(&existing, Some("id1"), "renamed", key),
            Some(&("id1", "admin"))
        );
        // by name when no id is given
        assert_eq!(
            find_existing_entry(&existing, None, "user", key),
            Some(&("id2", "user"))
        );
        // a given id never falls back to the name
        assert_eq!(
            find_existing_entry(&existing, Some("id3"), "user", key),
            None
        );
        assert_eq!(find_existing_entry(&existing, None, "missing", key), None);
    }
}
