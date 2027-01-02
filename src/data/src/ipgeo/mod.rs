use crate::database::{Cache, DB};
use crate::rauthy_config::{GeoDbType, RauthyConfig};
use actix_web::HttpRequest;
use actix_web::http::header::HeaderMap;
use rauthy_common::utils::is_private_ip;
use rauthy_error::Error;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::net::IpAddr;

pub mod ip2location;
pub mod maxmind;

#[derive(Debug, Serialize, Deserialize)]
pub struct LookupResponse {
    pub alpha_2_code: [char; 2],
    pub country: String,
    pub city: Option<String>,
}

const GEO_CACHE_TTL: i64 = 3600;

impl Display for LookupResponse {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}{}, {}",
            self.alpha_2_code[0], self.alpha_2_code[1], self.country
        )?;

        if let Some(city) = self.city.as_ref() {
            write!(f, ", {city}")?;
        }

        Ok(())
    }
}

#[must_use]
pub fn country_code_from_alpha_2(value: &str) -> Option<[char; 2]> {
    let mut chars = value.chars();
    let first = chars.next()?;
    let second = chars.next()?;
    if chars.next().is_some() || !first.is_ascii_alphabetic() || !second.is_ascii_alphabetic() {
        return None;
    }
    Some([first.to_ascii_uppercase(), second.to_ascii_uppercase()])
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Geolocation {
    alpha_2: Option<[char; 2]>,
}

impl Geolocation {
    #[must_use]
    pub fn from_country_code(code: [char; 2]) -> Self {
        debug_assert!(code.iter().all(char::is_ascii_alphabetic));
        Self {
            alpha_2: Some(code),
        }
    }

    #[must_use]
    pub fn from_alpha_2(value: &str) -> Self {
        Self {
            alpha_2: country_code_from_alpha_2(value),
        }
    }

    #[must_use]
    pub fn alpha_2(&self) -> Option<&[char; 2]> {
        self.alpha_2.as_ref()
    }
}

impl Display for Geolocation {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.alpha_2 {
            Some(code) => write!(f, "{}{}", code[0], code[1]),
            None => write!(f, "-"),
        }
    }
}

pub async fn init_geo() {
    let geo = &RauthyConfig::get().vars.geo;
    match geo.db_type {
        GeoDbType::Maxmind => {
            if let (Some(acc), Some(key)) = (
                geo.maxmind_account_id.clone(),
                geo.maxmind_license_key.clone(),
            ) {
                maxmind::init(geo.maxmind_db_dir.as_ref(), acc, key)
                    .await
                    .expect("Error initializing Maxmind IP Geolocation Database");
            }
        }
        GeoDbType::Ip2LocationLite | GeoDbType::Ip2Location => {
            let res = if let Some(db_path) = geo.ip2location_db_path.as_deref() {
                ip2location::init_from_path(db_path).await
            } else {
                ip2location::init_auto().await
            };
            res.expect("Error initializing IP2Location IP Geolocation Database");
        }
    }
}

#[inline]
pub async fn get_location(req: &HttpRequest, ip: IpAddr) -> Result<Option<String>, Error> {
    if let Some(loc) = location_from_header(req.headers()) {
        return Ok(Some(match country_code_from_alpha_2(&loc) {
            Some(code) => format!("{}{}", code[0], code[1]),
            None => loc,
        }));
    }

    Ok(get_location_from_db(ip).await?.map(|d| d.to_string()))
}

/// Returns only the Alpha2-ISO code for the country, normalized to uppercase.
#[inline]
pub async fn get_location_alpha2(
    headers: &HeaderMap,
    ip: IpAddr,
) -> Result<Option<[char; 2]>, Error> {
    if let Some(loc) = location_from_header(headers) {
        return Ok(country_code_from_alpha_2(&loc));
    }

    Ok(get_location_from_db(ip).await?.map(|d| d.alpha_2_code))
}

#[inline]
pub async fn get_location_from_db(ip: IpAddr) -> Result<Option<LookupResponse>, Error> {
    if is_private_ip(ip) {
        return Ok(None);
    }

    let key = format!("geo_{ip}");
    if let Some(cached) = DB::hql().get(Cache::App, &key).await? {
        return Ok(cached);
    }

    let res = if maxmind::is_configured() {
        maxmind::get_location(ip)?
    } else {
        ip2location::get_location(ip)?
    };

    DB::hql()
        .put(Cache::App, key, &res, Some(GEO_CACHE_TTL))
        .await?;

    Ok(res)
}

#[inline]
fn location_from_header(headers: &HeaderMap) -> Option<String> {
    let vars = &RauthyConfig::get().vars;

    if !vars.server.proxy_mode {
        return None;
    }

    // Just extracting from the header alone is unsafe, because we don't check if the
    // direct peer IP is a trusted proxy here. However, this function is only called from
    // the other 2 `get_location` fns here, which requires the `IpAddr` to be given as well.
    // This ip is extracted in other parts of the code, but no matter from where it comes,
    // it's always extracted via the `real_ip_from_req()` fns, which validate the trusted proxy,
    // if `proxy_mode` is enabled. This prevents spoofing this header, if an attacker would
    // know it somehow.
    // Doing another trusted proxy check here would be a waste of resources.
    if let Some(val) = &vars.geo.country_header
        && let Some(value) = headers.get(val)
    {
        let s = value.to_str().unwrap_or_default();
        if !s.is_empty() {
            return Some(s.to_string());
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::init_test_hiqlite;

    #[test]
    fn geolocation_alpha2_is_validated() {
        let geo = Geolocation::from_alpha_2("de");
        assert_eq!(geo.alpha_2().copied(), Some(['D', 'E']));
        assert_eq!(geo.to_string(), "DE");

        for invalid in ["", "D", "DEU", "D1"] {
            let geo = Geolocation::from_alpha_2(invalid);
            assert!(geo.alpha_2().is_none());
            assert_eq!(geo.to_string(), "-");
        }
    }

    #[tokio::test]
    async fn private_ip_skips_db_lookup() {
        for ip in ["192.168.1.1", "::1", "::ffff:192.168.1.1"] {
            let ip: IpAddr = ip.parse().unwrap();
            assert!(get_location_from_db(ip).await.unwrap().is_none(), "{ip}");
        }
    }

    #[tokio::test]
    async fn geo_cache_reuses_optional_results() {
        init_test_hiqlite();
        assert_eq!(GEO_CACHE_TTL, 3600);

        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let key = format!("geo_{ip}");
        let none = Option::<LookupResponse>::None;
        DB::hql()
            .put(Cache::App, key.clone(), &none, Some(GEO_CACHE_TTL))
            .await
            .unwrap();

        assert!(get_location_from_db(ip).await.unwrap().is_none());
        let cached: Option<Option<LookupResponse>> = DB::hql().get(Cache::App, &key).await.unwrap();
        assert!(cached.is_some());

        let response = LookupResponse {
            alpha_2_code: ['D', 'E'],
            country: "Germany".into(),
            city: None,
        };
        DB::hql()
            .put(Cache::App, key, &Some(response), Some(GEO_CACHE_TTL))
            .await
            .unwrap();

        let cached = get_location_from_db(ip).await.unwrap().unwrap();
        assert_eq!(cached.alpha_2_code, ['D', 'E']);
    }
}
