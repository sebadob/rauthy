use crate::{Error, ErrorResponseType};
use actix_multipart::MultipartError;
use actix_web::error::BlockingError;
use actix_web::http::header::{
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, InvalidHeaderValue,
    WWW_AUTHENTICATE,
};
use actix_web::http::{StatusCode, header};
use actix_web::{HttpResponse, HttpResponseBuilder, ResponseError, error};
use aws_lc_rs::error::{KeyRejected, Unspecified};
use cryptr::CryptrError;
use cryptr::utils::secure_random_alnum;
use css_color::ParseColorError;
use deadpool::managed::{BuildError, PoolError};
use image::ImageError;
use oxrdf::IriParseError;
use oxttl::TurtleSyntaxError;
use s3_simple::S3Error;
use spow::pow::PowError;
use std::borrow::Cow;
use std::string::FromUtf8Error;
use svg_hush::FError;
use time::OffsetDateTime;
use tracing::{debug, error};
use validator::ValidationError;

const APPLICATION_JSON: &str = "application/json";
const HEADER_DPOP_NONCE: &str = "DPoP-Nonce";
const HEADER_HTML: (&str, &str) = ("content-type", "text/html;charset=utf-8");
const HEADER_RETRY_NOT_BEFORE: &str = "x-retry-not-before";
/// Marks a 401 that was raised because the request had no session at all, which tells a login page
/// to restart its flow instead of showing an error. Changing the name breaks every consumer of it.
const HEADER_SESSION_EXPIRED: &str = "x-session-expired";

impl Error {
    pub fn new<C>(error: ErrorResponseType, message: C) -> Self
    where
        C: Into<Cow<'static, str>>,
    {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn with_message(mut self, message: impl Into<Cow<'static, str>>) -> Self {
        self.timestamp = OffsetDateTime::now_utc().unix_timestamp();
        self.message = message.into();
        self
    }

    pub fn bad_request(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::BadRequest,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Internal,
            message: message.into(),
        }
    }

    pub fn blocked(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Blocked,
            message: message.into(),
        }
    }

    pub fn connection(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Connection,
            message: message.into(),
        }
    }

    pub fn csrf_token_error(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::CSRFTokenError,
            message: message.into(),
        }
    }

    pub fn database(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Database,
            message: message.into(),
        }
    }

    pub fn database_io(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::DatabaseIo,
            message: message.into(),
        }
    }

    pub fn disabled(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Disabled,
            message: message.into(),
        }
    }

    pub fn dpop(header_origin: Option<String>, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::DPoP(header_origin),
            message: message.into(),
        }
    }

    pub fn encryption(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Encryption,
            message: message.into(),
        }
    }

    pub fn use_dpop_nonce(
        header_origin: Option<String>,
        nonce: String,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::UseDpopNonce((header_origin, nonce)),
            message: message.into(),
        }
    }

    pub fn forbidden(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Forbidden,
            message: message.into(),
        }
    }

    pub fn invalid_grant(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidGrant,
            message: message.into(),
        }
    }

    pub fn invalid_client_metadata(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidClientMetadata,
            message: message.into(),
        }
    }

    pub fn invalid_target(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidTarget,
            message: message.into(),
        }
    }

    pub fn jwt_token(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::JwtToken,
            message: message.into(),
        }
    }

    pub fn jose_error(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::JoseError,
            message: message.into(),
        }
    }

    pub fn mfa_required(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::MfaRequired,
            message: message.into(),
        }
    }

    pub fn no_session(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::NoSession,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::NotFound,
            message: message.into(),
        }
    }

    pub fn password_expired(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::PasswordExpired,
            message: message.into(),
        }
    }

    pub fn password_refresh(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::PasswordRefresh,
            message: message.into(),
        }
    }

    pub fn precondition_required(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::PreconditionRequired,
            message: message.into(),
        }
    }

    pub fn scim(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Scim,
            message: message.into(),
        }
    }

    pub fn session_expired(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::SessionExpired,
            message: message.into(),
        }
    }

    pub fn session_timeout(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::SessionTimeout,
            message: message.into(),
        }
    }

    pub fn timeout(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Timeout,
            message: message.into(),
        }
    }

    pub fn too_many_requests(
        not_before_timestamp: i64,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::TooManyRequests(not_before_timestamp),
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::Unauthorized,
            message: message.into(),
        }
    }

    pub fn not_accepted(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::NotAccepted,
            message: message.into(),
        }
    }

    pub fn www_authenticate(header: String, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::WWWAuthenticate(header),
            message: message.into(),
        }
    }

    pub fn consent_required(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::ConsentRequired,
            message: message.into(),
        }
    }

    pub fn invalid_request(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidRequest,
            message: message.into(),
        }
    }

    pub fn password_required(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::PasswordRequired,
            message: message.into(),
        }
    }

    pub fn invalid_credentials(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidCredentials,
            message: message.into(),
        }
    }

    pub fn invalid_scope(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::InvalidScope,
            message: message.into(),
        }
    }

    pub fn service_unavailable(
        not_before_timestamp: i64,
        message: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::ServiceUnavailable(not_before_timestamp),
            message: message.into(),
        }
    }

    pub fn jwt_token_not_valid_yet(message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            timestamp: OffsetDateTime::now_utc().unix_timestamp(),
            error: ErrorResponseType::JwtTokenNotValidYet,
            message: message.into(),
        }
    }

    /// Returns whether this error is already an HTTP 500 response.
    #[must_use]
    pub fn is_server_error(&self) -> bool {
        self.status_code() == StatusCode::INTERNAL_SERVER_ERROR
    }

    #[must_use]
    pub fn error_response_html(&self, body: String) -> HttpResponse {
        HttpResponseBuilder::new(self.status_code())
            .append_header(HEADER_HTML)
            .body(body)
    }
}

impl ResponseError for Error {
    fn status_code(&self) -> StatusCode {
        match self.error {
            ErrorResponseType::BadRequest
            | ErrorResponseType::ConsentRequired
            | ErrorResponseType::InvalidCredentials
            | ErrorResponseType::InvalidClientMetadata
            | ErrorResponseType::InvalidGrant
            | ErrorResponseType::InvalidRequest
            | ErrorResponseType::InvalidScope
            | ErrorResponseType::InvalidTarget
            | ErrorResponseType::PasswordRequired
            | ErrorResponseType::UseDpopNonce(_) => StatusCode::BAD_REQUEST,
            ErrorResponseType::Blocked
            | ErrorResponseType::Forbidden
            | ErrorResponseType::PasswordRefresh => StatusCode::FORBIDDEN,
            ErrorResponseType::MfaRequired | ErrorResponseType::NotAccepted => {
                StatusCode::NOT_ACCEPTABLE
            }
            ErrorResponseType::NotFound => StatusCode::NOT_FOUND,
            ErrorResponseType::PreconditionRequired => StatusCode::PRECONDITION_REQUIRED,
            ErrorResponseType::Disabled
            | ErrorResponseType::CSRFTokenError
            | ErrorResponseType::DPoP(_)
            | ErrorResponseType::JwtToken
            | ErrorResponseType::JwtTokenNotValidYet
            | ErrorResponseType::NoSession
            | ErrorResponseType::PasswordExpired
            | ErrorResponseType::SessionExpired
            | ErrorResponseType::SessionTimeout
            | ErrorResponseType::Unauthorized
            | ErrorResponseType::WWWAuthenticate(_) => StatusCode::UNAUTHORIZED,
            ErrorResponseType::TooManyRequests(_not_before_timestamp) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            ErrorResponseType::ServiceUnavailable(_not_before_timestamp) => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        let status = self.status_code();
        match &self.error {
            ErrorResponseType::Blocked => HttpResponseBuilder::new(status)
                .insert_header(HEADER_HTML)
                .body(self.message.clone()),

            ErrorResponseType::TooManyRequests(not_before_timestamp) => {
                HttpResponseBuilder::new(status)
                    .insert_header((HEADER_RETRY_NOT_BEFORE, *not_before_timestamp))
                    .insert_header(HEADER_HTML)
                    .body(self.message.clone())
            }

            ErrorResponseType::ServiceUnavailable(not_before_timestamp) => {
                // RFC 9110 delta-seconds, at least 1 so a past timestamp still asks for a pause
                let retry_after =
                    (*not_before_timestamp - OffsetDateTime::now_utc().unix_timestamp()).max(1);
                HttpResponseBuilder::new(status)
                    .insert_header((HEADER_RETRY_NOT_BEFORE, *not_before_timestamp))
                    .insert_header((header::RETRY_AFTER, retry_after))
                    .content_type(APPLICATION_JSON)
                    .body(serde_json::to_string(self).unwrap())
            }

            ErrorResponseType::DPoP(header_origin) => {
                if let Some(origin) = header_origin {
                    HttpResponseBuilder::new(status)
                        .insert_header((WWW_AUTHENTICATE, "DPoP error=invalid_dpop_proof"))
                        .content_type(APPLICATION_JSON)
                        .insert_header((ACCESS_CONTROL_ALLOW_ORIGIN, origin.as_str()))
                        .body(serde_json::to_string(&self).unwrap())
                } else {
                    HttpResponseBuilder::new(status)
                        .insert_header((WWW_AUTHENTICATE, "DPoP error=invalid_dpop_proof"))
                        .content_type(APPLICATION_JSON)
                        .body(serde_json::to_string(&self).unwrap())
                }
            }

            ErrorResponseType::UseDpopNonce((header_origin, value)) => {
                if let Some(origin) = header_origin {
                    HttpResponseBuilder::new(status)
                        .insert_header((WWW_AUTHENTICATE, "DPoP error=use_dpop_nonce"))
                        .insert_header((HEADER_DPOP_NONCE, value.as_str()))
                        .content_type(APPLICATION_JSON)
                        .insert_header((ACCESS_CONTROL_ALLOW_ORIGIN, origin.as_str()))
                        .insert_header((ACCESS_CONTROL_EXPOSE_HEADERS, HEADER_DPOP_NONCE))
                        .content_type(APPLICATION_JSON)
                        .body(serde_json::to_string(&self).unwrap())
                } else {
                    HttpResponseBuilder::new(status)
                        .insert_header((WWW_AUTHENTICATE, "DPoP error=use_dpop_nonce"))
                        .insert_header((HEADER_DPOP_NONCE, value.as_str()))
                        .content_type(APPLICATION_JSON)
                        .body(serde_json::to_string(&self).unwrap())
                }
            }

            ErrorResponseType::WWWAuthenticate(msg) => HttpResponseBuilder::new(status)
                .insert_header((WWW_AUTHENTICATE, msg.as_str()))
                .content_type(APPLICATION_JSON)
                .body(serde_json::to_string(self).unwrap()),

            // Only the header is the signal - the body stays the generic 401 of every other error.
            ErrorResponseType::NoSession => HttpResponseBuilder::new(status)
                .insert_header((HEADER_SESSION_EXPIRED, "true"))
                .append_header((WWW_AUTHENTICATE, "OAuth"))
                .content_type(APPLICATION_JSON)
                .body(serde_json::to_string(self).unwrap()),

            _ => {
                if status == StatusCode::UNAUTHORIZED {
                    HttpResponseBuilder::new(status)
                        .append_header((WWW_AUTHENTICATE, "OAuth"))
                        .content_type(APPLICATION_JSON)
                        .body(serde_json::to_string(self).unwrap())
                } else {
                    HttpResponseBuilder::new(status)
                        .content_type(APPLICATION_JSON)
                        .body(serde_json::to_string(self).unwrap())
                }
            }
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        debug!("{:?}", value);
        Error::bad_request(format!("IO Error: {value}"))
    }
}

impl From<actix_web::Error> for Error {
    fn from(err: actix_web::Error) -> Self {
        debug!("actix_web::Error: {:?}", err);
        Error::internal(format!("actix_web::Error: {err}"))
    }
}

impl From<actix_web::error::HttpError> for Error {
    fn from(err: actix_web::error::HttpError) -> Self {
        debug!("HttpError: {err:?}");
        Error::internal(format!("actix_web::error::HttpError: {err}"))
    }
}

impl From<argon2::Error> for Error {
    fn from(err: argon2::Error) -> Self {
        debug!("argon2::Error: {err:?}");
        Error::internal(format!("Argon2Id Error: {err}"))
    }
}

impl From<jiff::Error> for Error {
    fn from(value: jiff::Error) -> Self {
        debug!("jiff::Error: {value:?}");
        Error::bad_request("Unable to parse the correct DateTime")
    }
}

impl From<BlockingError> for Error {
    fn from(value: BlockingError) -> Self {
        debug!("BlockingError: {value:?}");
        Error::internal("Database Pool is gone, please re-try later")
    }
}

impl From<chacha20poly1305::Error> for Error {
    fn from(e: chacha20poly1305::Error) -> Self {
        error!("chacha20poly1305::Error: {e}");
        Error::internal("Internal Encryption Error")
    }
}

impl From<deadpool::managed::BuildError> for Error {
    fn from(e: BuildError) -> Self {
        debug!("deadpool::managed::BuildError: {e}");
        Error::database_io(e.to_string())
    }
}

impl From<deadpool::managed::PoolError<tokio_postgres::Error>> for Error {
    fn from(e: PoolError<tokio_postgres::Error>) -> Self {
        debug!("PoolError<tokio_postgres::Error>: {e}");
        Error::database_io(e.to_string())
    }
}

impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        debug!("tokio_postgres::Error: {e}");

        if let Some(code) = e.code() {
            let code = code.code();
            let msg = match code {
                // unique constraint violation, the message keeps the uppercase
                // `UNIQUE` keyword so callers can detect conflicts without leaking
                // schema details
                "23505" => Cow::from("UNIQUE constraint violation"),
                _ => Cow::from(e.to_string()),
            };

            error!("SqlState({code}) -> {msg}");
            match code {
                "23505" => Error::bad_request(msg),
                _ => Error::database(msg),
            }
        } else {
            let msg = e.to_string();

            // If we don't get a code, we can try to match by message.
            // This is usually quite brittle, but if these messages ever change, the integration
            // tests will catch them.
            if msg == "query returned an unexpected number of rows" {
                return Self::not_found("No results found");
            }

            let id = secure_random_alnum(6);
            error!("db-err-id({id}): {msg}");
            Self::database(format!(
                "Database error without inner error, check logs for:  db-err-id({id})"
            ))
        }
    }
}

impl From<hiqlite::Error> for Error {
    fn from(value: hiqlite::Error) -> Self {
        debug!("hiqlite::Error: {value:?}");

        let (error, msg) = match value {
            hiqlite::Error::BadRequest(err) => (ErrorResponseType::BadRequest, err),
            hiqlite::Error::CheckIsLeaderErrorDb(err) => {
                (ErrorResponseType::Connection, err.to_string().into())
            }
            hiqlite::Error::CheckIsLeaderErrorCache(err) => {
                (ErrorResponseType::Connection, err.to_string().into())
            }
            hiqlite::Error::ClientWriteErrorDb(err) => {
                (ErrorResponseType::Connection, err.to_string().into())
            }
            hiqlite::Error::ClientWriteErrorCache(err) => {
                (ErrorResponseType::Connection, err.to_string().into())
            }
            hiqlite::Error::Connect(err)
            | hiqlite::Error::Request(err)
            | hiqlite::Error::S3(err)
            | hiqlite::Error::Timeout(err)
            | hiqlite::Error::WebSocket(err) => (ErrorResponseType::Connection, err.into()),
            hiqlite::Error::ConstraintViolation(err) => (ErrorResponseType::BadRequest, err.into()),
            hiqlite::Error::LeaderChange(err) => {
                (ErrorResponseType::Connection, err.to_string().into())
            }
            hiqlite::Error::QueryReturnedNoRows(err) => {
                (ErrorResponseType::NotFound, err.to_string().into())
            }
            hiqlite::Error::Sqlite(err) => (ErrorResponseType::Database, err.to_string().into()),
            hiqlite::Error::Transaction(err) => {
                (ErrorResponseType::Database, err.to_string().into())
            }
            err => (ErrorResponseType::Database, err.to_string().into()),
        };

        match error {
            ErrorResponseType::BadRequest => Error::bad_request(msg),
            ErrorResponseType::Connection => Error::connection(msg),
            ErrorResponseType::NotFound => Error::not_found(msg),
            ErrorResponseType::Database => Error::database(msg),
            other => panic!("unexpected hiqlite error type: {other:?}"),
        }
    }
}

impl From<ParseColorError> for Error {
    fn from(value: ParseColorError) -> Self {
        debug!("ParseColorError: {value:?}");
        Error::bad_request("Cannot parse input to valid CSS color")
    }
}

impl From<actix_multipart::MultipartError> for Error {
    fn from(value: actix_multipart::MultipartError) -> Self {
        debug!("From<actix_multipart::MultipartError>: {value:?}");

        let text = match value {
            MultipartError::MissingField(_) => "MultipartError::MissingField",
            MultipartError::ContentDispositionMissing => {
                "MultipartError::ContentDispositionMissing"
            }
            MultipartError::ContentTypeIncompatible => "MultipartError::ContentTypeIncompatible",
            MultipartError::ContentDispositionNameMissing => {
                "MultipartError::ContentDispositionNameMissing"
            }
            MultipartError::ContentTypeMissing => "MultipartError::ContentTypeMissing",
            MultipartError::ContentTypeParse => "MultipartError::ContentTypeParse",
            MultipartError::BoundaryMissing => "MultipartError::BoundaryMissing",
            MultipartError::Nested => "MultipartError::Nested",
            MultipartError::Incomplete => "MultipartError::Incomplete",
            MultipartError::Parse(_) => "MultipartError::Parse",
            MultipartError::Payload(_) => "MultipartError::Payload",
            MultipartError::NotConsumed => "MultipartError::NotConsumed",
            MultipartError::Field { .. } => "MultipartError::Field",
            MultipartError::DuplicateField(_) => "MultipartError::DuplicateField",
            MultipartError::UnknownField(_) => "MultipartError::UnknownField",
            _ => "MultipartError::Unknown",
        };

        Error::bad_request(text)
    }
}

impl From<error::PayloadError> for Error {
    fn from(value: error::PayloadError) -> Self {
        debug!("PayloadError: {value:?}");
        Error::bad_request(value.to_string())
    }
}

impl From<FromUtf8Error> for Error {
    fn from(value: FromUtf8Error) -> Self {
        debug!("FromUtf8Error: {value:?}");
        Error::internal(value.to_string())
    }
}

impl From<validator::ValidationErrors> for Error {
    fn from(value: validator::ValidationErrors) -> Self {
        debug!("ValidationErrors: {value:?}");
        Error::bad_request(format!("Payload validation error: {value:?}"))
    }
}

impl From<validator::ValidationError> for Error {
    fn from(value: ValidationError) -> Self {
        debug!("ValidationError: {value:?}");
        Error::bad_request(format!("Payload validation error: {value:?}"))
    }
}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        debug!("serde_json::Error: {value:?}");
        Error::bad_request(format!("Payload deserialization error: {value:?}"))
    }
}

impl From<reqwest::header::ToStrError> for Error {
    fn from(value: reqwest::header::ToStrError) -> Self {
        debug!("reqwest::header::ToStrError: {value:?}");
        Error::bad_request(format!(
            "Request headers contained non ASCII characters: {value:?}"
        ))
    }
}

impl From<reqwest::Error> for Error {
    fn from(value: reqwest::Error) -> Self {
        debug!("reqwest::Error: {value:?}");
        Error::connection(format!("Cannot send out HTTP request: {value:?}"))
    }
}

impl From<TurtleSyntaxError> for Error {
    fn from(value: TurtleSyntaxError) -> Self {
        debug!("TurtleSyntaxError: {value:?}");
        Error::bad_request(format!("Cannot format / parse turtle data: {value:?}"))
    }
}

impl From<IriParseError> for Error {
    fn from(value: IriParseError) -> Self {
        debug!("IriParseError: {value:?}");
        Error::bad_request(format!("Invalid iri given: {value:?}"))
    }
}

impl From<CryptrError> for Error {
    fn from(value: CryptrError) -> Self {
        debug!("CryptrError: {value:?}");
        Error::encryption(value.to_string())
    }
}

impl From<PowError> for Error {
    fn from(value: PowError) -> Self {
        debug!("PowError: {value:?}");
        Error::forbidden(value.to_string())
    }
}

impl From<serde_urlencoded::de::Error> for Error {
    fn from(value: serde_urlencoded::de::Error) -> Self {
        debug!("serde_urlencoded::de::Error: {value:?}");
        Error::bad_request(format!("URL encoded error: {value}"))
    }
}

impl From<ImageError> for Error {
    fn from(value: ImageError) -> Self {
        debug!("ImageError: {value:?}");
        Error::bad_request(format!("Cannot parse the image data: {value}"))
    }
}

impl From<actix_web::http::header::ToStrError> for Error {
    fn from(value: actix_web::http::header::ToStrError) -> Self {
        debug!("ToStrError: {value:?}");
        Error::bad_request(format!(
            "Request headers contained non ASCII characters: {value:?}"
        ))
    }
}

impl From<header::InvalidHeaderValue> for Error {
    fn from(value: InvalidHeaderValue) -> Self {
        debug!("header::InvalidHeaderValue: {value:?}");
        Error::internal(format!("Cannot convert to HeaderValue: {value:?}"))
    }
}

impl From<std::fmt::Error> for Error {
    fn from(value: std::fmt::Error) -> Self {
        debug!("{value:?}");
        Error::internal(format!("fmt error: {value:?}"))
    }
}

impl From<svg_hush::FError> for Error {
    fn from(value: FError) -> Self {
        debug!("svg_hush::FError: {value:?}");
        Error::bad_request(format!("svg sanitization error: {value:?}"))
    }
}

impl From<s3_simple::S3Error> for Error {
    fn from(value: S3Error) -> Self {
        debug!("s3_simple::S3Error: {value:?}");
        Error::connection(format!("S3 error: {value:?}"))
    }
}

impl From<hiqlite::rusqlite::Error> for Error {
    fn from(value: hiqlite::rusqlite::Error) -> Self {
        debug!("rusqlite::Error: {value:?}");
        Error::database(format!("rusqlite error: {value:?}"))
    }
}

impl From<ed25519_compact::Error> for Error {
    fn from(value: ed25519_compact::Error) -> Self {
        debug!("ed25519_compact::Error: {value:?}");
        Error::bad_request(format!("ed25519 error: {value:?}"))
    }
}

impl From<aws_lc_rs::error::KeyRejected> for Error {
    fn from(value: KeyRejected) -> Self {
        debug!("aws_lc_rs::error::KeyRejected: {value:?}");
        Error::bad_request(format!("aws_lc_rs::error::KeyRejected: {value:?}"))
    }
}

impl From<aws_lc_rs::error::Unspecified> for Error {
    fn from(value: Unspecified) -> Self {
        debug!("aws_lc_rs::error::Unspecified: {value:?}");
        Error::bad_request(format!("aws_lc_rs::error::Unspecified: {value:?}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OIDC Core §3.1.2.6: `consent_required` is an authorization error response, a 400 like the
    /// other OAuth error codes.
    #[test]
    fn test_consent_required_status() {
        let err = Error::consent_required("consent required");
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(err.error_response().status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::to_value(&err.error).unwrap(),
            serde_json::json!("consent_required")
        );
    }

    /// Consent fetcher back pressure: a 503 that tells the client when to retry.
    #[test]
    fn test_service_unavailable_retry_header() {
        let err = Error::service_unavailable(1_700_000_000, "busy");
        let resp = err.error_response();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let retry = resp
            .headers()
            .get(HEADER_RETRY_NOT_BEFORE)
            .map(|v| v.to_str().unwrap());
        assert_eq!(retry, Some("1700000000"), "headers {:?}", resp.headers());
        let retry_after = |resp: &HttpResponse| {
            resp.headers()
                .get(header::RETRY_AFTER)
                .map(|v| v.to_str().unwrap().parse::<i64>().unwrap())
        };
        // a timestamp in the past still asks to wait at least a second
        assert_eq!(retry_after(&resp), Some(1), "headers {:?}", resp.headers());

        let not_before = OffsetDateTime::now_utc().unix_timestamp() + 30;
        let err = Error::service_unavailable(not_before, "busy");
        let resp = err.error_response();
        let secs = retry_after(&resp).expect("Retry-After header");
        assert!((29..=30).contains(&secs), "Retry-After {secs}");
    }

    /// bincode encodes the variant index. A new variant goes at the end to keep the indices
    /// stable, in case an error is ever cached with bincode: otherwise cached values would decode
    /// as another error after an upgrade.
    #[test]
    fn test_error_type_bincode_index() {
        let encode = |ty: ErrorResponseType| {
            bincode_next::serde::encode_to_vec(&ty, bincode_next::config::legacy()).unwrap()
        };
        assert_eq!(encode(ErrorResponseType::CSRFTokenError), [3, 0, 0, 0]);
        assert_eq!(encode(ErrorResponseType::NotFound), [19, 0, 0, 0]);
        assert_eq!(
            encode(ErrorResponseType::WWWAuthenticate(String::new())),
            [30, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(encode(ErrorResponseType::ConsentRequired), [31, 0, 0, 0]);
        assert_eq!(encode(ErrorResponseType::InvalidRequest), [32, 0, 0, 0]);
        assert_eq!(encode(ErrorResponseType::InvalidScope), [35, 0, 0, 0]);
    }
}
