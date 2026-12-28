use crate::ipgeo::LookupResponse;
use crate::rauthy_config::RauthyConfig;
use arc_swap::ArcSwap;
use flate2::bufread;
use maxminddb::geoip2;
use rauthy_common::http_client;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use tokio::{fs, task};
use tracing::{debug, error, info, warn};

const DOWNLOAD_URL_TOKEN: &str = "https://www.ip2location.com/download";
const DOWNLOAD_INFO_URL: &str = "https://www.ip2location.com/download-info";
const DOWNLOAD_URL_LITE: &str = "https://download.ip2location.com/lite/ip2location";

static BASE_DIR: OnceLock<String> = OnceLock::new();
static GEO_DB: OnceLock<ArcSwap<maxminddb::Reader<Vec<u8>>>> = OnceLock::new();
/// Set when the database is downloaded and updated by Rauthy itself, instead of being read from
/// a manually managed `ip2location_db_path`.
static AUTO_UPDATE: OnceLock<bool> = OnceLock::new();

/// An IP2Location database that can be downloaded automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ip2LocationDb {
    /// IP2Location LITE DB1 (country), download code `DB1LITEMMDB`
    LiteDb1,
    /// IP2Location LITE DB11 (country + city), download code `DB11LITEMMDB`
    LiteDb11,
    /// Commercial IP2Location DB1 (country), download code `DB1MMDB`
    Db1,
    /// Commercial IP2Location DB11 (country + city), download code `DB11MMDB`
    Db11,
}

impl Ip2LocationDb {
    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "DB1LITEMMDB" => Some(Self::LiteDb1),
            "DB11LITEMMDB" => Some(Self::LiteDb11),
            "DB1MMDB" => Some(Self::Db1),
            "DB11MMDB" => Some(Self::Db11),
            _ => None,
        }
    }

    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::LiteDb1 => "DB1LITEMMDB",
            Self::LiteDb11 => "DB11LITEMMDB",
            Self::Db1 => "DB1MMDB",
            Self::Db11 => "DB11MMDB",
        }
    }

    #[must_use]
    pub fn is_lite(&self) -> bool {
        matches!(self, Self::LiteDb1 | Self::LiteDb11)
    }

    /// Direct download URL of the LITE database, which does not need a token.
    fn lite_url(self) -> Option<String> {
        let dir = match self {
            Self::LiteDb1 => "db1",
            Self::LiteDb11 => "db11",
            Self::Db1 | Self::Db11 => return None,
        };
        Some(format!(
            "{DOWNLOAD_URL_LITE}/{dir}/IP2LOCATION-LITE-{}.MMDB.ZIP",
            dir.to_uppercase()
        ))
    }
}

#[derive(Debug)]
enum DownloadSource {
    /// Form POST to `https://www.ip2location.com/download` (redirects to a presigned download URL)
    Token { token: String, db: Ip2LocationDb },
    /// Direct LITE download without a token
    LiteDirect(Ip2LocationDb),
}

impl DownloadSource {
    fn db(&self) -> Ip2LocationDb {
        match self {
            Self::Token { db, .. } | Self::LiteDirect(db) => *db,
        }
    }
}

/// Loads a manually managed database file from `ip2location_db_path`.
pub(super) async fn init_from_path(db_path: &str) -> Result<(), ErrorResponse> {
    info!("Initializing IP2Location DB from {db_path}");

    let reader = build_reader(db_path.to_string()).await?;
    GEO_DB.set(ArcSwap::new(Arc::new(reader))).unwrap();
    AUTO_UPDATE.set(false).ok();

    Ok(())
}

/// Downloads the configured database into `ip2location_db_dir` and keeps it updated.
pub(super) async fn init_auto() -> Result<(), ErrorResponse> {
    let source = download_source()?;
    info!(
        "Initializing IP2Location DB {} with automatic updates",
        source.db().code()
    );

    let db_dir = RauthyConfig::get().vars.geo.ip2location_db_dir.as_ref();
    let base_dir = format!("{db_dir}/ipgeo");
    fs::create_dir_all(&base_dir).await?;
    BASE_DIR.set(base_dir).unwrap();
    AUTO_UPDATE.set(true).ok();

    if let Err(err) = update_db().await {
        // A failed download should not stop the startup if a previously downloaded DB exists.
        let db_file = db_file_path();
        if fs::try_exists(&db_file).await? {
            warn!(
                ?err,
                "Error updating IP2Location DB - using the existing file {db_file}"
            );
            let reader = build_reader(db_file).await?;
            GEO_DB.set(ArcSwap::new(Arc::new(reader))).unwrap();
        } else {
            return Err(err);
        }
    }

    Ok(())
}

pub fn auto_update_enabled() -> bool {
    AUTO_UPDATE.get().copied().unwrap_or(false)
}

fn download_source() -> Result<DownloadSource, ErrorResponse> {
    let geo = &RauthyConfig::get().vars.geo;
    let db = Ip2LocationDb::from_code(&geo.ip2location_db_code).ok_or_else(|| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!(
                "Unsupported geolocation.ip2location_db_code '{}'",
                geo.ip2location_db_code
            ),
        )
    })?;

    match geo.ip2location_download_token.as_deref() {
        Some(token) if !token.is_empty() => Ok(DownloadSource::Token {
            token: token.to_string(),
            db,
        }),
        _ if db.is_lite() => Ok(DownloadSource::LiteDirect(db)),
        _ => Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!(
                "geolocation.ip2location_download_token is required to download {}",
                db.code()
            ),
        )),
    }
}

fn db_file_path() -> String {
    format!("{}/db.mmdb", BASE_DIR.get().unwrap())
}

fn version_file_path() -> String {
    format!("{}/version", BASE_DIR.get().unwrap())
}

pub async fn update_db() -> Result<(), ErrorResponse> {
    let source = download_source()?;
    info!("Updating IP2Location DB {}", source.db().code());

    let db_file = db_file_path();
    let version_path = version_file_path();

    // before downloading, check the version
    if fs::try_exists(&db_file).await? {
        debug!("IP2Location DB already exists");
        let version = fs::read_to_string(&version_path).await.unwrap_or_default();
        debug!("Current IP2Location DB version: {version}");

        if !version.is_empty()
            && let Some(remote) = remote_version(&source).await?
            && version == remote
        {
            info!("IP2Location DB is up to date");

            if GEO_DB.get().is_none() {
                match build_reader(db_file.clone()).await {
                    Ok(reader) => {
                        GEO_DB.set(ArcSwap::new(Arc::new(reader))).unwrap();
                        return Ok(());
                    }
                    Err(err) => {
                        error!(?err, "Error opening IP2Location DB - starting new download");
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    info!("Downloading IP2Location DB {}", source.db().code());

    let (archive, etag) = download_archive(http_client(), DOWNLOAD_URL_TOKEN, &source).await?;

    let version = match &source {
        DownloadSource::LiteDirect(_) => etag,
        DownloadSource::Token { .. } => remote_version(&source).await.unwrap_or_default(),
    };

    let base_dir = BASE_DIR.get().unwrap().clone();
    let db_file_clone = db_file.clone();
    task::spawn_blocking(move || extract_mmdb(&archive, &base_dir, &db_file_clone))
        .await
        .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))??;

    if let Some(version) = version.filter(|v| !v.is_empty()) {
        fs::write(&version_path, version).await?;
    } else {
        let _ = fs::remove_file(&version_path).await;
    }

    let reader = build_reader(db_file).await?;
    if let Some(db) = GEO_DB.get() {
        db.store(Arc::new(reader));
    } else {
        GEO_DB.set(ArcSwap::new(Arc::new(reader))).unwrap();
    }
    info!("IP2Location DB updated");

    Ok(())
}

/// Downloads the database ZIP archive.
///
/// For token downloads, sends `token` and `file` in an `application/x-www-form-urlencoded` POST
/// body so the token never appears in a URL. The server responds with a 302 redirect to a
/// short-lived presigned download URL without the token, which `reqwest` follows as a GET.
async fn download_archive(
    client: &reqwest::Client,
    token_url: &str,
    source: &DownloadSource,
) -> Result<(Vec<u8>, Option<String>), ErrorResponse> {
    let res = match source {
        DownloadSource::Token { token, db } => {
            client
                .post(token_url)
                .form(&[("token", token.as_str()), ("file", db.code())])
                .send()
                .await
        }
        DownloadSource::LiteDirect(db) => client.get(db.lite_url().unwrap()).send().await,
    }
    .map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error downloading IP2Location DB: {}", err.without_url()),
        )
    })?;

    if !res.status().is_success() {
        return Err(ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error downloading IP2Location DB: HTTP {}", res.status()),
        ));
    }

    let etag = res
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim_matches('"').to_string());

    let is_text = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/"));

    let archive = res.bytes().await.map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error downloading IP2Location DB: {}", err.without_url()),
        )
    })?;

    // The download endpoint answers with HTTP 200 and a text body (often `text/html`) when the
    // token is invalid, lacks permission, or hits the 5 downloads per 24 hours limit.
    if is_text || !archive.starts_with(b"PK\x03\x04") {
        let msg = String::from_utf8_lossy(&archive[..archive.len().min(200)]);
        let msg = msg.trim();
        let detail = if msg.is_empty() {
            "unexpected non-ZIP response"
        } else {
            msg
        };
        return Err(ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("Error downloading IP2Location DB: {detail}"),
        ));
    }

    Ok((archive.to_vec(), etag))
}

/// Returns a value that changes when a new version of the database is published, or `None` if it
/// cannot be determined. For direct LITE downloads this is the ETag of the ZIP file, for token
/// downloads the database version reported by `download-info`.
async fn remote_version(source: &DownloadSource) -> Result<Option<String>, ErrorResponse> {
    match source {
        DownloadSource::LiteDirect(db) => {
            let res = http_client()
                .head(db.lite_url().unwrap())
                .send()
                .await
                .map_err(|err| {
                    ErrorResponse::new(ErrorResponseType::Connection, err.without_url().to_string())
                })?;
            if !res.status().is_success() {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Connection,
                    format!(
                        "Error checking IP2Location DB version: HTTP {}",
                        res.status()
                    ),
                ));
            }
            Ok(res
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim_matches('"').to_string())
                .filter(|v| !v.is_empty()))
        }
        DownloadSource::Token { token, db } => {
            let res = http_client()
                .post(DOWNLOAD_INFO_URL)
                .form(&[("token", token.as_str()), ("productcode", db.code())])
                .send()
                .await
                .map_err(|err| {
                    ErrorResponse::new(ErrorResponseType::Connection, err.without_url().to_string())
                })?;
            if !res.status().is_success() {
                return Ok(None);
            }
            let body = res.text().await.unwrap_or_default();
            // `OK;<expiry date>;<database version>;...`
            let mut parts = body.trim().split(';');
            if parts.next() == Some("OK") {
                let version = parts.nth(1).unwrap_or_default().trim();
                if !version.is_empty() && version != "0" {
                    return Ok(Some(version.to_string()));
                }
            } else {
                debug!("IP2Location download-info response: {}", body.trim());
            }
            Ok(None)
        }
    }
}

/// CAUTION: Blocking!
/// Extracts the `.mmdb` entry from the downloaded ZIP archive and writes it to `db_file`.
fn extract_mmdb(archive: &[u8], base_dir: &str, db_file: &str) -> Result<(), ErrorResponse> {
    let err = |msg: String| ErrorResponse::new(ErrorResponseType::Internal, msg);

    let (offset, compressed_size, uncompressed_size, method) = find_mmdb_entry(archive)
        .map_err(|e| err(format!("Invalid IP2Location ZIP archive: {e}")))?;

    let mut reader = Cursor::new(archive);
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| err(e.to_string()))?;
    let mut header = [0u8; 30];
    reader
        .read_exact(&mut header)
        .map_err(|e| err(format!("Invalid IP2Location ZIP archive: {e}")))?;
    if header[..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err(err(
            "Invalid IP2Location ZIP archive: bad local header".into()
        ));
    }
    let name_len = i64::from(u16::from_le_bytes([header[26], header[27]]));
    let extra_len = i64::from(u16::from_le_bytes([header[28], header[29]]));
    reader
        .seek(SeekFrom::Current(name_len + extra_len))
        .map_err(|e| err(e.to_string()))?;
    let mut data = reader.take(compressed_size);

    let tmp_file = format!("{base_dir}/db.mmdb.tmp");
    let mut out = std::fs::File::create(&tmp_file)?;
    let written = match method {
        0 => std::io::copy(&mut data, &mut out)?,
        8 => std::io::copy(
            &mut bufread::DeflateDecoder::new(BufReader::new(data)),
            &mut out,
        )?,
        m => {
            return Err(err(format!(
                "Invalid IP2Location ZIP archive: unsupported compression method {m}"
            )));
        }
    };
    out.sync_all()?;
    drop(out);

    if written != uncompressed_size {
        let _ = std::fs::remove_file(&tmp_file);
        return Err(err(
            "Invalid IP2Location ZIP archive: unexpected size of the extracted database".into(),
        ));
    }

    // Make sure the extracted file is a database the reader can open before replacing the old one.
    if let Err(e) = maxminddb::Reader::open_readfile(&tmp_file) {
        let _ = std::fs::remove_file(&tmp_file);
        return Err(err(format!(
            "Downloaded IP2Location DB cannot be opened: {e}"
        )));
    }

    std::fs::rename(&tmp_file, db_file)?;
    debug!("Extracted IP2Location DB to {db_file}");

    Ok(())
}

/// Reads the ZIP central directory and returns (local header offset, compressed size,
/// uncompressed size, compression method) of the `.mmdb` entry.
fn find_mmdb_entry(archive: &[u8]) -> Result<(u64, u64, u64, u16), String> {
    let len = archive.len();
    if len < 22 {
        return Err("file too small".into());
    }

    // end of central directory record, searched from the end (comment up to 65535 bytes)
    let search_start = len.saturating_sub(22 + 65535);
    let eocd = (search_start..=len - 22)
        .rev()
        .find(|&i| archive[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("end of central directory not found")?;

    let entries = u16::from_le_bytes([archive[eocd + 10], archive[eocd + 11]]) as usize;
    let mut pos = u32::from_le_bytes([
        archive[eocd + 16],
        archive[eocd + 17],
        archive[eocd + 18],
        archive[eocd + 19],
    ]) as usize;

    let u16_at = |p: usize| u16::from_le_bytes([archive[p], archive[p + 1]]);
    let u32_at =
        |p: usize| u32::from_le_bytes([archive[p], archive[p + 1], archive[p + 2], archive[p + 3]]);

    for _ in 0..entries {
        if pos + 46 > len || archive[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("bad central directory".into());
        }
        let method = u16_at(pos + 10);
        let compressed_size = u32_at(pos + 20);
        let uncompressed_size = u32_at(pos + 24);
        let name_len = u16_at(pos + 28) as usize;
        let extra_len = u16_at(pos + 30) as usize;
        let comment_len = u16_at(pos + 32) as usize;
        let offset = u32_at(pos + 42);

        if pos + 46 + name_len > len {
            return Err("bad central directory entry".into());
        }
        let name = &archive[pos + 46..pos + 46 + name_len];
        if name.to_ascii_lowercase().ends_with(b".mmdb") {
            if compressed_size == u32::MAX || uncompressed_size == u32::MAX || offset == u32::MAX {
                return Err("ZIP64 archives are not supported".into());
            }
            return Ok((
                u64::from(offset),
                u64::from(compressed_size),
                u64::from(uncompressed_size),
                method,
            ));
        }

        pos += 46 + name_len + extra_len + comment_len;
    }

    Err("no .mmdb file found".into())
}

#[inline]
async fn build_reader(db_file: String) -> Result<maxminddb::Reader<Vec<u8>>, ErrorResponse> {
    task::spawn_blocking(move || {
        maxminddb::Reader::open_readfile(&db_file)
            .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))
    })
    .await
    .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))?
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

    #[test]
    fn ip2location_db_codes() {
        for code in ["DB1LITEMMDB", "DB11LITEMMDB", "DB1MMDB", "DB11MMDB"] {
            assert_eq!(Ip2LocationDb::from_code(code).unwrap().code(), code);
        }
        assert!(Ip2LocationDb::from_code("DB3LITEMMDB").is_none());
        assert!(Ip2LocationDb::LiteDb1.is_lite());
        assert!(!Ip2LocationDb::Db11.is_lite());
        assert_eq!(
            Ip2LocationDb::LiteDb11.lite_url().as_deref(),
            Some(
                "https://download.ip2location.com/lite/ip2location/db11/IP2LOCATION-LITE-DB11.MMDB.ZIP"
            )
        );
        assert_eq!(Ip2LocationDb::Db1.lite_url(), None);
    }

    #[test]
    fn ip2location_extract_zip() {
        let Ok(zip_path) = std::env::var("IP2LOCATION_DB1_MMDB_ZIP") else {
            return;
        };
        let archive = std::fs::read(&zip_path).unwrap();
        let dir = std::env::temp_dir().join(format!("rauthy-ip2location-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_file = dir.join("db.mmdb");

        extract_mmdb(&archive, dir.to_str().unwrap(), db_file.to_str().unwrap()).unwrap();
        let rdr = open(db_file.to_str().unwrap());
        assert_eq!(
            loc(&rdr, "8.8.8.8").as_deref(),
            Some("US, United States of America")
        );
        assert_eq!(loc(&rdr, "192.168.1.1"), None);

        // a truncated archive is rejected and does not replace the existing file
        let before = std::fs::read(&db_file).unwrap();
        assert!(
            extract_mmdb(
                &archive[..archive.len() / 2],
                dir.to_str().unwrap(),
                db_file.to_str().unwrap()
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&db_file).unwrap(), before);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn ip2location_post_redirect_download() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let secret_token = "test-secret-token-value";
        let fake_zip = b"PK\x03\x04fake-zip-payload";

        let server = tokio::spawn(async move {
            // 1. Expect POST /download with token in form body, NOT in the URL
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or_default();
            assert!(
                first_line.starts_with("POST /download HTTP/"),
                "{first_line}"
            );
            assert!(!first_line.contains(secret_token), "token leaked in URL");
            assert!(
                req.contains(&format!("token={secret_token}&file=DB1LITEMMDB")),
                "expected form body, got: {req}"
            );

            let redirect = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr}/presigned/db.zip?sig=abc\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(redirect.as_bytes()).await.unwrap();

            // 2. Expect reqwest to follow 302 as GET without the token
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or_default();
            assert!(
                first_line.starts_with("GET /presigned/db.zip?sig=abc HTTP/"),
                "{first_line}"
            );
            assert!(!req.contains(secret_token), "token leaked on redirect");

            let resp_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                fake_zip.len()
            );
            stream.write_all(resp_head.as_bytes()).await.unwrap();
            stream.write_all(fake_zip).await.unwrap();
        });

        let client = reqwest::Client::new();
        let source = DownloadSource::Token {
            token: secret_token.to_string(),
            db: Ip2LocationDb::LiteDb1,
        };
        let (bytes, etag) = download_archive(&client, &format!("http://{addr}/download"), &source)
            .await
            .unwrap();
        assert_eq!(bytes, fake_zip);
        assert_eq!(etag.as_deref(), Some("v1"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn ip2location_rate_limit_text_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = "THIS FILE CAN ONLY BE DOWNLOADED 5 TIMES WITHIN 24 HOURS";

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = stream.read(&mut buf).await.unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = reqwest::Client::new();
        let source = DownloadSource::Token {
            token: "tok".to_string(),
            db: Ip2LocationDb::LiteDb1,
        };
        let err = download_archive(&client, &format!("http://{addr}/download"), &source)
            .await
            .unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Connection);
        assert!(
            err.message.contains(body),
            "unexpected error: {}",
            err.message
        );
        server.await.unwrap();
    }
}
