use crate::database::{Cache, DB};
use crate::entity::auth_providers::AuthProviderTemplate;
use actix_web::web;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use image::imageops::FilterType;
use image::{DynamicImage, EncodableLayout, ImageFormat};
use jiff::Timestamp;
use rauthy_api_types::generic::LogoTheme;
use rauthy_common::constants::{
    CACHE_TTL_APP, CONTENT_TYPE_WEBP, IDX_AUTH_PROVIDER_LOGO, IDX_CLIENT_DASHBOARD, IDX_CLIENT_LOGO,
};
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use svg_hush::data_url_filter;
use tracing::debug;

// The default height a client logo will be resized to
const RES_CLIENT_LOGO: u32 = 84;
// The max `width / height` ratio a client logo can have. Wider logos will be scaled down further.
const CLIENT_LOGO_MAX_RATIO: u32 = 4;
// The favicon size served on authorize pages
const RES_CLIENT_FAVICON: u32 = 32;
// The default height an auth provider logo will be resized to
const RES_PROVIDER_LOGO: u32 = 20;
// The default height for any logo how it will be saved for possible later use
const RES_LATER_USE: u32 = 128;
const MAX_SIZE_SVG: usize = 16 * 1024;

#[derive(Debug, PartialEq, Serialize, Deserialize, postgres_types::FromSql)]
#[serde(rename_all = "lowercase")]
#[postgres(rename_all = "lowercase")]
pub enum LogoRes {
    Small,
    Medium,
    Large,
    Custom,
    Svg,
    Favicon,
}

impl From<String> for LogoRes {
    fn from(value: String) -> Self {
        match value.as_str() {
            "small" => Self::Small,
            "medium" => Self::Medium,
            "large" => Self::Large,
            "svg" => Self::Svg,
            "favicon" => Self::Favicon,
            _ => Self::Custom,
        }
    }
}

impl LogoRes {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            LogoRes::Small => "small",
            LogoRes::Medium => "medium",
            LogoRes::Large => "large",
            LogoRes::Svg => "svg",
            LogoRes::Custom => "custom",
            LogoRes::Favicon => "favicon",
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum LogoType {
    Client,
    AuthProvider,
}

#[derive(Debug, Serialize, Deserialize, FromRow, FromPgRow)]
pub struct Logo {
    pub id: String,
    #[column(from_string)]
    pub res: LogoRes,
    #[column(from_i32)]
    pub theme: LogoTheme,
    pub content_type: String,
    pub data: Vec<u8>,
    pub updated: i64,
}

impl Logo {
    pub async fn delete(id: &str, typ: &LogoType, theme: LogoTheme) -> Result<(), ErrorResponse> {
        let theme_i32 = theme as i32;
        match typ {
            LogoType::Client => {
                let sql = sql!("DELETE FROM client_logos WHERE client_id = $1 AND theme = $2");
                if is_hiqlite() {
                    DB::hql().execute(sql, params!(id, theme_i32)).await?;
                } else {
                    DB::pg_execute(sql, &[&id, &theme_i32]).await?;
                }
            }
            LogoType::AuthProvider => {
                let sql = sql!(
                    "DELETE FROM auth_provider_logos WHERE auth_provider_id = $1 AND theme = $2"
                );
                if is_hiqlite() {
                    DB::hql().execute(sql, params!(id, theme_i32)).await?;
                } else {
                    DB::pg_execute(sql, &[&id, &theme_i32]).await?;
                }
            }
        }

        let mut entries = vec![
            (Cache::App, Some(Self::cache_idx(typ, id, theme))),
            (Cache::App, Some(Self::cache_idx_updated(typ, id, theme))),
        ];
        if typ == &LogoType::Client {
            entries.push((Cache::App, Some(IDX_CLIENT_DASHBOARD.to_owned())));
        }
        DB::cache_delete_delayed(entries).await?;

        Ok(())
    }

    pub async fn delete_client_logo(id: &str, theme: LogoTheme) -> Result<(), ErrorResponse> {
        let theme_i32 = theme as i32;
        let favicon = LogoRes::Favicon.as_str();
        let sql =
            sql!("DELETE FROM client_logos WHERE client_id = $1 AND theme = $2 AND res != $3");
        if is_hiqlite() {
            DB::hql()
                .execute(sql, params!(id, theme_i32, favicon))
                .await?;
        } else {
            DB::pg_execute(sql, &[&id, &theme_i32, &favicon]).await?;
        }

        DB::cache_delete_delayed([
            (
                Cache::App,
                Some(Self::cache_idx(&LogoType::Client, id, theme)),
            ),
            (
                Cache::App,
                Some(Self::cache_idx_updated(&LogoType::Client, id, theme)),
            ),
            (Cache::App, Some(IDX_CLIENT_DASHBOARD.to_owned())),
        ])
        .await?;

        Ok(())
    }

    /// The favicon is independent of any theme.
    pub async fn delete_client_favicon(id: &str) -> Result<(), ErrorResponse> {
        let res = LogoRes::Favicon.as_str();
        let sql = sql!("DELETE FROM client_logos WHERE client_id = $1 AND res = $2");
        if is_hiqlite() {
            DB::hql().execute(sql, params!(id, res)).await?;
        } else {
            DB::pg_execute(sql, &[&id, &res]).await?;
        }

        Ok(())
    }

    pub async fn upsert(
        id: String,
        logo: Vec<u8>,
        content_type: mime::Mime,
        typ: LogoType,
        theme: LogoTheme,
    ) -> Result<(), ErrorResponse> {
        // for an insert, we will do a few steps:
        // - if the content_type is not svg, try to parse it into a DynamicImage
        // - resize down to `RES_LATER_USE`px height and a smaller version depending on `typ`
        // - convert both versions back to bytes
        // - save both resolutions, `RES_LATER_USE`px for possible later use, smaller for login page

        // To make the upsert not fail if a switch between svg and jpg/png happens, we will
        // technically not do an upsert, but actually delete + insert.

        match content_type.as_ref() {
            "image/svg+xml" => {
                Self::upsert_svg(
                    id,
                    logo,
                    content_type.to_string(),
                    &typ,
                    LogoRes::Svg,
                    theme,
                )
                .await
            }
            "image/jpeg" | "image/png" => Self::upsert_jpg_png(id, logo, typ, theme).await,
            _ => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid mime type for image asset",
            )),
        }
    }

    pub async fn upsert_client_favicon(
        id: String,
        logo: Vec<u8>,
        content_type: mime::Mime,
    ) -> Result<(), ErrorResponse> {
        match content_type.as_ref() {
            "image/svg+xml" => {
                Self::upsert_svg(
                    id,
                    logo,
                    content_type.to_string(),
                    &LogoType::Client,
                    LogoRes::Favicon,
                    LogoTheme::Light,
                )
                .await
            }
            "image/jpeg" | "image/png" => Self::upsert_favicon_jpg_png(id, logo).await,
            _ => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid mime type for client favicon",
            )),
        }
    }

    async fn upsert_svg(
        id: String,
        mut logo: Vec<u8>,
        content_type: String,
        typ: &LogoType,
        res: LogoRes,
        theme: LogoTheme,
    ) -> Result<(), ErrorResponse> {
        // SVG's don't have a resolution, sanitize and validate them before replacing an asset.
        let slf = Self {
            id,
            res,
            theme,
            content_type,
            data: Self::sanitize_svg(logo.as_mut_slice())?,
            updated: Timestamp::now().as_millisecond(),
        };

        match typ {
            LogoType::Client => {
                if slf.res == LogoRes::Favicon {
                    Self::delete_client_favicon(&slf.id).await?;
                } else {
                    Self::delete_client_logo(&slf.id, theme).await?;
                }
            }
            LogoType::AuthProvider => Self::delete(&slf.id, typ, theme).await?,
        }

        slf.upsert_self(typ, slf.res != LogoRes::Favicon).await
    }

    async fn upsert_jpg_png(
        id: String,
        logo: Vec<u8>,
        typ: LogoType,
        theme: LogoTheme,
    ) -> Result<(), ErrorResponse> {
        // we will save jpg / png in 2 downscaled and optimized resolutions:
        // - `RES_LATER_USE`px for possible later use
        // - smaller for the login page
        let size_small = match &typ {
            LogoType::Client => RES_CLIENT_LOGO,
            LogoType::AuthProvider => RES_PROVIDER_LOGO,
        };
        // Client logos keep their aspect ratio, auth provider logos are always shown as a square.
        let keep_ratio = typ == LogoType::Client;
        let resize = move |img: &DynamicImage, height: u32| {
            if keep_ratio {
                img.resize(height * CLIENT_LOGO_MAX_RATIO, height, FilterType::Lanczos3)
            } else {
                img.resize_to_fill(height, height, FilterType::Lanczos3)
            }
        };

        // Decode and resize before deleting the existing asset. Image processing can be expensive,
        // so keep all of it off the main thread.
        let (slf_medium, slf_small) = web::block(move || {
            let img = image::load_from_memory(&logo)?;
            debug!(
                "current logo width: {}, height: {}",
                img.width(),
                img.height()
            );

            if img.height() < size_small {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("size must be at least {size_small} px"),
                ));
            }

            let (image_medium, logo_res) =
                if img.height() < RES_LATER_USE && img.width() < RES_LATER_USE {
                    // if the image is smaller than our later use size, we take it as it is
                    (img, LogoRes::Custom)
                } else {
                    (resize(&img, RES_LATER_USE), LogoRes::Medium)
                };

            let mut buf = Cursor::new(Vec::with_capacity(48 * 1024));
            image_medium.write_to(&mut buf, ImageFormat::WebP)?;
            let slf_medium = Self {
                id: id.clone(),
                res: logo_res, /* will not always be `Medium`, if the given size is smaller than
                                * that */
                theme,
                content_type: CONTENT_TYPE_WEBP.to_string(),
                data: buf.into_inner(),
                updated: Timestamp::now().as_millisecond(),
            };

            let img_small = resize(&image_medium, size_small);
            let mut buf = Cursor::new(Vec::with_capacity(8 * 1024));
            img_small.write_to(&mut buf, ImageFormat::WebP)?;
            let slf_small = Self {
                id,
                res: LogoRes::Small,
                theme,
                content_type: CONTENT_TYPE_WEBP.to_string(),
                data: buf.into_inner(),
                updated: Timestamp::now().as_millisecond(),
            };

            Ok::<(Self, Self), ErrorResponse>((slf_medium, slf_small))
        })
        .await??;

        match typ {
            LogoType::Client => Self::delete_client_logo(&slf_medium.id, theme).await?,
            LogoType::AuthProvider => Self::delete(&slf_medium.id, &typ, theme).await?,
        }

        slf_medium.upsert_self(&typ, false).await?;
        slf_small.upsert_self(&typ, true).await
    }

    async fn upsert_favicon_jpg_png(id: String, logo: Vec<u8>) -> Result<(), ErrorResponse> {
        let slf = web::block(move || {
            let img = image::load_from_memory(&logo)?;
            let size_small = RES_CLIENT_FAVICON;

            debug!(
                "current logo width: {}, height: {}",
                img.width(),
                img.height()
            );

            if img.height() < size_small {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    format!("size must be at least {size_small} px"),
                ));
            }

            let img_small = img.resize_to_fill(size_small, size_small, FilterType::Lanczos3);
            let mut buf = Cursor::new(Vec::with_capacity(8 * 1024));
            img_small.write_to(&mut buf, ImageFormat::WebP)?;

            Ok::<Self, ErrorResponse>(Self {
                id,
                res: LogoRes::Favicon,
                theme: LogoTheme::Light,
                content_type: CONTENT_TYPE_WEBP.to_string(),
                data: buf.into_inner(),
                updated: Timestamp::now().as_millisecond(),
            })
        })
        .await??;

        Self::delete_client_favicon(&slf.id).await?;
        slf.upsert_self(&LogoType::Client, false).await
    }

    async fn upsert_self(&self, typ: &LogoType, with_cache: bool) -> Result<(), ErrorResponse> {
        let res = self.res.as_str();
        let theme = self.theme as i32;

        let sql = match typ {
            LogoType::Client => {
                sql!(
                    r"
INSERT INTO client_logos (client_id, res, theme, content_type, data, updated)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT(client_id, res, theme) DO UPDATE
SET content_type = $4, data = $5, updated = $6"
                )
            }
            LogoType::AuthProvider => {
                sql!(
                    r"
INSERT INTO auth_provider_logos (auth_provider_id, res, theme, content_type, data, updated)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT(auth_provider_id, res, theme) DO UPDATE
SET content_type = $4, data = $5, updated = $6"
                )
            }
        };

        if is_hiqlite() {
            DB::hql()
                .execute(
                    sql,
                    params!(
                        self.id.clone(),
                        res,
                        theme,
                        self.content_type.clone(),
                        self.data.clone(),
                        self.updated
                    ),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[
                    &self.id,
                    &res,
                    &theme,
                    &self.content_type,
                    &self.data,
                    &self.updated,
                ],
            )
            .await?;
        }

        if typ == &LogoType::Client && (self.res == LogoRes::Small || self.res == LogoRes::Svg) {
            DB::cache_delete_delayed([(Cache::App, Some(IDX_CLIENT_DASHBOARD.to_owned()))]).await?;
        }

        if with_cache {
            DB::hql()
                .put(
                    Cache::App,
                    Self::cache_idx(typ, &self.id, self.theme),
                    self,
                    CACHE_TTL_APP,
                )
                .await?;
            DB::hql()
                .put(
                    Cache::App,
                    Self::cache_idx_updated(typ, &self.id, self.theme),
                    &Some(self.updated),
                    CACHE_TTL_APP,
                )
                .await?;

            if typ == &LogoType::AuthProvider {
                AuthProviderTemplate::update_cache().await?;
            }
        }

        Ok(())
    }

    pub async fn find_client_favicon(id: &str) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(
            Logo,
            r"
SELECT client_id AS id, res, theme, content_type, data, updated
FROM client_logos
WHERE client_id = $1 AND res = $2"
        );

        let res = LogoRes::Favicon.as_str();
        let slf = if is_hiqlite() {
            DB::hql().query_map_one(sql, params!(id, res)).await?
        } else {
            DB::pg_query_one(sql, &[&id, &res]).await?
        };

        Ok(slf)
    }

    /// Finds the small logo or the SVG for exactly this `theme`.
    async fn find_small(id: &str, typ: &LogoType, theme: LogoTheme) -> Result<Self, ErrorResponse> {
        let sql = match typ {
            LogoType::Client => sql_map!(
                Logo,
                r"
SELECT client_id AS id, res, theme, content_type, data, updated
FROM client_logos
WHERE client_id = $1 AND theme = $2 AND (res = $3 OR res = $4)"
            ),
            LogoType::AuthProvider => sql_map!(
                Logo,
                r"
SELECT auth_provider_id AS id, res, theme, content_type, data, updated
FROM auth_provider_logos
WHERE auth_provider_id = $1 AND theme = $2 AND (res = $3 OR res = $4)"
            ),
        };

        let theme = theme as i32;
        let small = LogoRes::Small.as_str();
        let svg = LogoRes::Svg.as_str();
        let slf = if is_hiqlite() {
            DB::hql()
                .query_map_one(sql, params!(id, theme, small, svg))
                .await?
        } else {
            DB::pg_query_one(sql, &[&id, &theme, &small, &svg]).await?
        };

        Ok(slf)
    }

    /// special fn because we only want to cache the small logos
    async fn find_small_cached(
        id: &str,
        typ: &LogoType,
        theme: LogoTheme,
    ) -> Result<Self, ErrorResponse> {
        let client = DB::hql();
        let idx = Self::cache_idx(typ, id, theme);
        if let Some(slf) = client.get(Cache::App, idx.clone()).await? {
            return Ok(slf);
        }

        let slf = Self::find_small(id, typ, theme).await?;
        client.put(Cache::App, idx, &slf, CACHE_TTL_APP).await?;

        Ok(slf)
    }

    /// Finds the small logo for this `theme`, and falls back to the `Light` one.
    pub async fn find_cached(
        id: &str,
        typ: &LogoType,
        theme: LogoTheme,
    ) -> Result<Self, ErrorResponse> {
        if theme != LogoTheme::Light {
            match Self::find_small_cached(id, typ, theme).await {
                Err(err) if err.error == ErrorResponseType::NotFound => {}
                res => return res,
            }
        }
        Self::find_small_cached(id, typ, LogoTheme::Light).await
    }

    /// The timestamp of the logo for exactly this `theme`, used for cache-busting.
    pub async fn find_updated(
        id: &str,
        typ: &LogoType,
        theme: LogoTheme,
    ) -> Result<Option<i64>, ErrorResponse> {
        let client = DB::hql();
        let idx = Self::cache_idx_updated(typ, id, theme);
        if let Some(updated) = client.get(Cache::App, idx.clone()).await? {
            return Ok(updated);
        }

        let sql = match typ {
            LogoType::Client => sql!(
                r"
SELECT updated FROM client_logos
WHERE client_id = $1 AND theme = $2 AND (res = $3 OR res = $4)"
            ),
            LogoType::AuthProvider => sql!(
                r"
SELECT updated FROM auth_provider_logos
WHERE auth_provider_id = $1 AND theme = $2 AND (res = $3 OR res = $4)"
            ),
        };

        let theme = theme as i32;
        let small = LogoRes::Small.as_str();
        let svg = LogoRes::Svg.as_str();
        let updated = if is_hiqlite() {
            DB::hql()
                .query_raw(sql, params!(id, theme, small, svg))
                .await?
                .first_mut()
                .map(|r| r.get::<i64>("updated"))
        } else {
            DB::pg_query_rows(sql, &[&id, &theme, &small, &svg], 1)
                .await?
                .first()
                .map(|r| r.get::<_, i64>("updated"))
        };

        client.put(Cache::App, idx, &updated, CACHE_TTL_APP).await?;

        Ok(updated)
    }

    pub async fn find_client_favicon_updated(id: &str) -> Result<Option<i64>, ErrorResponse> {
        let sql = sql!("SELECT updated FROM client_logos WHERE client_id = $1 AND res = $2");
        let res = LogoRes::Favicon.as_str();
        let updated = if is_hiqlite() {
            DB::hql()
                .query_raw(sql, params!(id, res))
                .await?
                .first_mut()
                .map(|r| r.get::<i64>("updated"))
        } else {
            DB::pg_query_rows(sql, &[&id, &res], 1)
                .await?
                .first()
                .map(|r| r.get::<_, i64>("updated"))
        };

        Ok(updated)
    }
}

impl Logo {
    #[inline]
    fn cache_idx(typ: &LogoType, id: &str, theme: LogoTheme) -> String {
        let theme = theme as i32;
        match typ {
            LogoType::Client => format!("{IDX_CLIENT_LOGO}_{theme}_{id}"),
            LogoType::AuthProvider => format!("{IDX_AUTH_PROVIDER_LOGO}_{theme}_{id}"),
        }
    }

    #[inline]
    fn cache_idx_updated(typ: &LogoType, id: &str, theme: LogoTheme) -> String {
        let theme = theme as i32;
        match typ {
            LogoType::Client => format!("{IDX_CLIENT_LOGO}_{theme}_{id}_updated"),
            LogoType::AuthProvider => format!("{IDX_AUTH_PROVIDER_LOGO}_{theme}_{id}_updated"),
        }
    }

    pub fn sanitize_svg(source: &mut [u8]) -> Result<Vec<u8>, ErrorResponse> {
        if source.len() > MAX_SIZE_SVG {
            return Err(ErrorResponse::bad_request(format!(
                "SVG size limit is {MAX_SIZE_SVG}"
            )));
        }

        let mut filter = svg_hush::Filter::new();
        filter.set_data_url_filter(data_url_filter::allow_standard_images);

        let mut sanitized = Vec::with_capacity(source.len());
        filter.filter(&mut source.as_bytes(), &mut sanitized)?;

        Ok(sanitized)
    }
}
