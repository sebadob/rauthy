use crate::entity::db_version::DbVersion;
use rauthy_error::ErrorResponse;
use semver::Version;

#[allow(clippy::unused_async)]
pub async fn apply_temp_migrations(
    previous_db_version: Option<Version>,
) -> Result<(), ErrorResponse> {
    let app_version = DbVersion::app_version();
    if let Some(prev) = previous_db_version
        && prev.major == app_version.major
        && prev.minor == app_version.minor
    {
        // This version was already started before - nothing to do.
        // This function never changes between patch releases.
        return Ok(());
    }

    Ok(())
}
