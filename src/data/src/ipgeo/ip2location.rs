use crate::ipgeo::LookupResponse;
use arc_swap::ArcSwap;
use maxminddb::geoip2;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use tokio::task;
use tracing::info;

static GEO_DB: OnceLock<ArcSwap<maxminddb::Reader<Vec<u8>>>> = OnceLock::new();

pub(super) async fn init(db_path: &str) -> Result<(), ErrorResponse> {
    info!("Initializing IP2Location DB from {db_path}");

    let reader = build_reader(db_path).await?;
    GEO_DB.set(ArcSwap::new(Arc::new(reader))).unwrap();

    Ok(())
}

#[inline]
async fn build_reader(db_path: &str) -> Result<maxminddb::Reader<Vec<u8>>, ErrorResponse> {
    task::spawn_blocking({
        let db_path = db_path.to_string();
        move || {
            maxminddb::Reader::open_readfile(&db_path)
                .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))
        }
    })
    .await
    .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))?
}

#[inline]
pub(super) fn is_configured() -> bool {
    GEO_DB.get().is_some()
}

pub(super) fn get_location(ip: IpAddr) -> Result<Option<LookupResponse>, ErrorResponse> {
    let Some(rdr) = GEO_DB.get() else {
        return Ok(None);
    };

    lookup(&rdr.load(), ip)
}

fn lookup(
    rdr: &maxminddb::Reader<Vec<u8>>,
    ip: IpAddr,
) -> Result<Option<LookupResponse>, ErrorResponse> {
    let res = rdr
        .lookup(ip)
        .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))?;
    if !res.has_data() {
        return Ok(None);
    }
    let city: Option<geoip2::City> = res
        .decode()
        .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))?;

    if let Some(city) = city {
        let Some(alpha_2_code) = city.country.iso_code else {
            return Ok(None);
        };

        return Ok(Some(LookupResponse {
            alpha_2_code: alpha_2_code.to_string(),
            country: city.country.names.english.unwrap_or_default().to_string(),
            city: city.city.names.english.map(String::from),
        }));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(path: &str) -> maxminddb::Reader<Vec<u8>> {
        maxminddb::Reader::open_readfile(path).expect("cannot open IP2Location MMDB")
    }

    fn loc(rdr: &maxminddb::Reader<Vec<u8>>, ip: &str) -> Option<String> {
        lookup(rdr, ip.parse().unwrap())
            .unwrap()
            .map(|l| l.to_string())
    }

    #[test]
    fn ip2location_db1() {
        let Ok(path) = std::env::var("IP2LOCATION_DB1_MMDB") else {
            return;
        };
        let rdr = open(&path);

        assert_eq!(
            loc(&rdr, "8.8.8.8").as_deref(),
            Some("US, United States of America")
        );
        assert_eq!(loc(&rdr, "1.1.1.1").as_deref(), Some("AU, Australia"));
        assert_eq!(loc(&rdr, "203.106.62.34").as_deref(), Some("MY, Malaysia"));
        assert_eq!(
            loc(&rdr, "2a02:26f0:3500:1b::1724:a393").as_deref(),
            Some("DE, Germany")
        );

        for ip in ["192.168.1.1", "10.0.0.1", "127.0.0.1", "100.64.0.1", "::1"] {
            assert_eq!(loc(&rdr, ip), None, "{ip}");
        }
    }

    #[test]
    fn ip2location_db11() {
        let Ok(path) = std::env::var("IP2LOCATION_DB11_MMDB") else {
            return;
        };
        let rdr = open(&path);

        assert_eq!(
            loc(&rdr, "8.8.8.8").as_deref(),
            Some("US, United States of America, Mountain View")
        );
        assert_eq!(
            loc(&rdr, "1.1.1.1").as_deref(),
            Some("AU, Australia, Brisbane")
        );
        assert_eq!(
            loc(&rdr, "203.106.62.34").as_deref(),
            Some("MY, Malaysia, Kuala Lumpur")
        );
        assert_eq!(
            loc(&rdr, "2a02:26f0:3500:1b::1724:a393").as_deref(),
            Some("DE, Germany, Frankfurt am Main")
        );

        for ip in ["192.168.1.1", "10.0.0.1", "127.0.0.1", "100.64.0.1", "::1"] {
            assert_eq!(loc(&rdr, ip), None, "{ip}");
        }
    }
}
