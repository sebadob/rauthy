use crate::rauthy_config::{GeoDbType, RauthyConfig};
use actix_web::HttpRequest;
use actix_web::http::header::HeaderMap;
use rauthy_error::Error;
use std::fmt::{Display, Formatter};
use std::net::IpAddr;

pub mod ip2location;
pub mod maxmind;

#[derive(Debug)]
pub struct LookupResponse {
    pub alpha_2_code: String,
    pub country: String,
    pub city: Option<String>,
}

impl Display for LookupResponse {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}, {}", self.alpha_2_code, self.country)?;

        if let Some(city) = self.city.as_ref() {
            write!(f, ", {city}")?;
        }

        Ok(())
    }
}

#[must_use]
pub fn country_code_from_alpha_2(value: &str) -> Option<[u8; 2]> {
    let bytes = value.as_bytes();
    if bytes.len() == 2 && bytes.iter().all(u8::is_ascii_alphabetic) {
        Some([bytes[0].to_ascii_uppercase(), bytes[1].to_ascii_uppercase()])
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Geolocation {
    alpha_2: Option<[u8; 2]>,
}

impl Geolocation {
    #[must_use]
    pub fn from_alpha_2(value: &str) -> Self {
        Self {
            alpha_2: country_code_from_alpha_2(value),
        }
    }

    #[must_use]
    pub fn alpha_2(&self) -> Option<&[u8; 2]> {
        self.alpha_2.as_ref()
    }
}

impl Display for Geolocation {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self.alpha_2 {
            Some(code) => write!(f, "{}{}", char::from(code[0]), char::from(code[1])),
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
pub fn get_location(req: &HttpRequest, ip: IpAddr) -> Result<Option<String>, Error> {
    // TODO maybe check upfront if it's a private IP and skip the lookup?

    if let Some(loc) = location_from_header(req.headers()) {
        return Ok(Some(match country_code_from_alpha_2(&loc) {
            Some(code) => String::from_utf8(code.to_vec()).expect("validated ASCII country code"),
            None => loc,
        }));
    }

    if maxmind::is_configured() {
        let data = maxmind::get_location(ip)?;
        return Ok(data.map(|d| d.to_string()));
    }

    let data = ip2location::get_location(ip)?;
    Ok(data.map(|d| d.to_string()))
}

/// Returns only the Alpha2-ISO code for the country, normalized to uppercase.
#[inline]
pub fn get_location_alpha2(headers: &HeaderMap, ip: IpAddr) -> Result<Option<String>, Error> {
    // TODO maybe check upfront if it's a private IP and skip the lookup?

    if let Some(loc) = location_from_header(headers) {
        return Ok(country_code_from_alpha_2(&loc)
            .map(|code| String::from_utf8(code.to_vec()).expect("validated ASCII country code")));
    }

    if maxmind::is_configured() {
        let data = maxmind::get_location(ip)?;
        return Ok(data.map(|d| d.alpha_2_code));
    }

    let data = ip2location::get_location(ip)?;
    Ok(data.map(|d| d.alpha_2_code))
}

#[inline]
pub fn get_location_from_db(ip: IpAddr) -> Result<Option<String>, Error> {
    if maxmind::is_configured() {
        let data = maxmind::get_location(ip)?;
        return Ok(data.map(|d| d.to_string()));
    }

    let data = ip2location::get_location(ip)?;
    Ok(data.map(|d| d.to_string()))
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

    #[test]
    fn geolocation_alpha2_is_validated() {
        let geo = Geolocation::from_alpha_2("de");
        assert_eq!(geo.alpha_2().copied(), Some(*b"DE"));
        assert_eq!(geo.to_string(), "DE");

        for invalid in ["", "D", "DEU", "D1"] {
            let geo = Geolocation::from_alpha_2(invalid);
            assert!(geo.alpha_2().is_none());
            assert_eq!(geo.to_string(), "-");
        }
    }
}
