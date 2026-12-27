use jiff::tz::{TimeZone, TimeZoneDatabase};
use std::sync::LazyLock;

/// The time zones compiled into the binary, because a container image may come without any
/// zoneinfo.
static TZ_DB: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);

/// Finds a time zone by its exact IANA name. The lookup of `jiff` ignores the case, but the name
/// ends up in the `zoneinfo` claim, where other applications may not.
#[must_use]
pub fn find_time_zone(name: &str) -> Option<TimeZone> {
    TZ_DB
        .get(name)
        .ok()
        .filter(|tz| tz.iana_name() == Some(name))
}

/// The names of all time zones a user can choose from.
#[must_use]
pub fn time_zone_names() -> Vec<String> {
    TZ_DB
        .available()
        .map(|name| name.to_string())
        // a placeholder in the tzdb for a system without a configured time zone
        .filter(|name| name != "Factory")
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_listed_time_zone() {
        let names = time_zone_names();
        assert!(names.len() > 500, "only {} time zones", names.len());
        for name in names {
            assert!(find_time_zone(&name).is_some(), "{name}");
        }
    }

    #[test]
    fn finds_exact_names_only() {
        assert!(find_time_zone("UTC").is_some());
        assert!(find_time_zone("Europe/Berlin").is_some());

        for name in [
            "",
            "utc",
            "europe/berlin",
            "Europe/Nowhere",
            "Etc/Unknown",
            "+02:00",
        ] {
            assert!(find_time_zone(name).is_none(), "{name}");
        }
    }
}
