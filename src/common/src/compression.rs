//! The values for static and dynamic compression were found by benchmarking the implementations
//! using a rather simple HTML file. The highest values are definitely NOT the best! The "static"
//! compression functions here are used for cached assets that only need to be compressed rarely.
//! The `*_dyn` ones are of e.g. /authroize, which needs to be dynamically compressed for each
//! single request. The very low compressions levels already provide quite a bit of benefit without
//! needing too many resources.
//!
//! For dynamic compression, lower levels of gzip actually have an advantage.
//!
//! Compression Benchmark:
//! Algorithm  | Level      |  Time (us) |      Ratio
//! --------------------------------------------------
//! Brotli     | 1          |         18 |       3.17x
//! Gzip       | 1          |         25 |       3.15x
//! ----------------------------------------------------
//! Brotli     | 2          |         24 |       3.31x
//! Gzip       | 2          |         19 |       3.45x
//! ----------------------------------------------------
//! Brotli     | 3          |         29 |       3.37x
//! Gzip       | 3          |         21 |       3.52x
//! ----------------------------------------------------
//! Brotli     | 4          |         41 |       3.64x
//! Gzip       | 4          |         24 |       3.57x
//! ----------------------------------------------------
//! Brotli     | 5          |         56 |       3.97x
//! Gzip       | 5          |         27 |       3.58x
//! ----------------------------------------------------
//! Brotli     | 6          |         68 |       3.97x
//! Gzip       | 6          |         38 |       3.59x
//! ----------------------------------------------------
//! Brotli     | 7          |        118 |       3.98x
//! Gzip       | 7          |         47 |       3.59x
//! ----------------------------------------------------
//! Brotli     | 8          |        181 |       3.98x
//! Gzip       | 8          |         59 |       3.60x
//! ----------------------------------------------------
//! Brotli     | 9          |        719 |       3.99x
//! Gzip       | 9          |         71 |       3.60x
//! ----------------------------------------------------
//! Brotli     | 10         |       2093 |       4.23x
//! Gzip       | 10         |         71 |       3.60x
//! ----------------------------------------------------
//! Brotli     | 11         |       5393 |       4.31x
//! Gzip       | 11         |         71 |       3.60x
//! ---------------------------------------------------
//!
//! This benchmark shows that there is basically nothing happening between brotli level 5 and 10,
//! apart from higher resource consumption, and the small improvements at level 10 are tiny compared
//! to the additional time taken. For gzip, level 2 is the best for speed, and it does not make any
//! sense to go higher than 5 for static content.
//! When it's about the best value overall, gzip level 2 wins easily.
use actix_web::body::{BodyStream, BoxBody};
use actix_web::http::header::HeaderValue;
use async_compression::brotli;
use async_compression::tokio::bufread::{BrotliEncoder, GzipEncoder};
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::path::Path;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio_util::io::ReaderStream;

/// The `Content-Encoding` a response body is served with, and the compression that produces it.
///
/// [`Self::Br`] and [`Self::Gzip`] use the static quality levels of this module, which are for
/// bodies that are compressed once, cached, and then served many times.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub enum ContentEncoding {
    Identity,
    Br,
    Gzip,
}

impl ContentEncoding {
    /// The `Content-Encoding` header value for this encoding.
    #[must_use]
    pub fn header(&self) -> HeaderValue {
        match self {
            Self::Identity => HeaderValue::from_static("identity"),
            Self::Br => HeaderValue::from_static("br"),
            Self::Gzip => HeaderValue::from_static("gzip"),
        }
    }

    /// The short code of this encoding inside a cache key.
    #[inline]
    #[must_use]
    pub fn cache_code(&self) -> &'static str {
        match self {
            Self::Identity => "id",
            Self::Br => "br",
            Self::Gzip => "gz",
        }
    }

    /// Compresses `input` with the quality of this encoding, [`Self::Identity`] being a copy.
    pub async fn compress(&self, input: &[u8]) -> Result<Vec<u8>, ErrorResponse> {
        match self {
            Self::Identity => Ok(input.to_vec()),
            Self::Br => compress_br(input).await,
            Self::Gzip => compress_gzip(input).await,
        }
    }
}

/// Brotli compression with good quality for static content
#[inline]
pub async fn compress_br(input: &[u8]) -> Result<Vec<u8>, ErrorResponse> {
    let level = async_compression::Level::Precise(5);

    let buf_reader = BufReader::new(Cursor::new(input));
    let params = brotli::EncoderParams::default().quality(level);
    let mut compressor = BrotliEncoder::with_params(buf_reader, params);

    let mut bytes = Vec::with_capacity(input.len() / 3);
    tokio::io::copy(&mut compressor, &mut bytes).await?;

    Ok(bytes)
}

/// Brotli compression with quality for dynamic content compression.
/// Provides a balance between compression ratio and CPU usage.
#[inline]
#[must_use]
pub fn compress_br_dyn(input: String) -> BoxBody {
    let level = async_compression::Level::Precise(1);

    let buf_reader = BufReader::new(Cursor::new(input));
    let params = brotli::EncoderParams::default().quality(level);
    let compressor = BrotliEncoder::with_params(buf_reader, params);

    BoxBody::new(BodyStream::new(ReaderStream::new(compressor)))
}

#[inline]
pub async fn compress_gzip(input: &[u8]) -> Result<Vec<u8>, ErrorResponse> {
    let level = async_compression::Level::Precise(5);

    let buf_reader = BufReader::new(Cursor::new(input));
    let mut compressor = GzipEncoder::with_quality(buf_reader, level);

    let mut bytes = Vec::with_capacity(input.len() / 3);
    tokio::io::copy(&mut compressor, &mut bytes).await?;

    Ok(bytes)
}

/// Streams the file at `src` into a gzip file at `dest` without loading it into memory.
pub async fn compress_file_gzip(src: &Path, dest: &Path) -> Result<(), ErrorResponse> {
    let mut src_file = tokio::fs::File::open(src).await?;
    let dest_file = tokio::fs::File::create(dest.with_added_extension("~")).await?;

    let level = async_compression::Level::Precise(5);
    let mut compressor =
        async_compression::tokio::write::GzipEncoder::with_quality(dest_file, level);
    tokio::io::copy(&mut src_file, &mut compressor).await?;
    compressor.shutdown().await?;

    tokio::fs::rename(dest.with_added_extension("~"), dest).await?;

    Ok(())
}

#[inline]
#[must_use]
pub fn compress_gzip_dyn(input: String) -> BoxBody {
    let level = async_compression::Level::Precise(2);

    let buf_reader = BufReader::new(Cursor::new(input));
    let compressor = GzipEncoder::with_quality(buf_reader, level);

    BoxBody::new(BodyStream::new(ReaderStream::new(compressor)))
}
