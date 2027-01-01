use crate::acr::Assurance;
use crate::database::{Cache, DB};
use crate::entity::user_consents::PendingConsent;
use crate::rauthy_config::RauthyConfig;
use rauthy_common::utils::get_rand;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebauthnLoginReq {
    pub code: String,
    pub user_id: String,
    pub header_loc: String,
    pub header_origin: Option<String>,
    pub tos_await_data: Option<WebauthnToSAwaitData>,
    pub needs_user_update: bool,
    pub session_id: String,
    /// The consent sent with the login request (`POST /authorize`, `/authorize/refresh` or a
    /// provider login), written as the user's grant once the ceremony verified the user.
    pub pending_consent: Option<PendingConsent>,
    /// What the client requires from this login. Validated when the ceremony finishes, because the
    /// level is only known then.
    #[schema(value_type = Object)]
    pub required: Assurance,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebauthnToSAwaitData {
    pub auth_code: String,
    pub auth_code_lifetime: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WebauthnServiceReq {
    pub code: String,
    pub user_id: String,
}

// Keep the large login payload inline to avoid an allocation on every login cache write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[allow(clippy::large_enum_variant)]
pub enum WebauthnCode {
    Login(WebauthnLoginReq),
    Service(WebauthnServiceReq),
}

// Borrowed variants avoid cloning large login payloads during cache writes.
#[derive(Debug, Serialize)]
enum WebauthnCodeRef<'a> {
    Login(&'a WebauthnLoginReq),
    Service(&'a WebauthnServiceReq),
}

impl TryFrom<WebauthnCode> for WebauthnLoginReq {
    type Error = ErrorResponse;

    fn try_from(req: WebauthnCode) -> Result<Self, Self::Error> {
        match req {
            WebauthnCode::Login(req) => Ok(req),
            WebauthnCode::Service(_) => Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Webauthn Login Request Data not found",
            )),
        }
    }
}

impl TryFrom<WebauthnCode> for WebauthnServiceReq {
    type Error = ErrorResponse;

    fn try_from(req: WebauthnCode) -> Result<Self, Self::Error> {
        match req {
            WebauthnCode::Service(req) => Ok(req),
            WebauthnCode::Login(_) => Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Webauthn Service Request Data not found",
            )),
        }
    }
}

// CRUD
impl WebauthnLoginReq {
    /// Removes the whole login. If `optional_select_mfa` is enabled, this also removes the
    /// `OtpLoginReq` offered with the same `code`.
    pub async fn find_remove(code: String) -> Result<Self, ErrorResponse> {
        if RauthyConfig::get().vars.mfa.optional_select_mfa {
            DB::hql()
                .delete(Cache::OneTimePassword, code.clone())
                .await?;
        }
        let res: Option<WebauthnCode> = DB::hql().get_remove(Cache::Webauthn, code).await?;
        match res {
            None => Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Webauthn Login Request Data not found",
            )),
            Some(res) => Self::try_from(res),
        }
    }

    pub async fn save(&self) -> Result<(), ErrorResponse> {
        let ttl = Some(RauthyConfig::get().vars.webauthn.data_exp.as_secs() as i64);
        let code = self.code.clone();
        let value = WebauthnCodeRef::Login(self);
        DB::hql().put(Cache::Webauthn, code, &value, ttl).await?;
        Ok(())
    }
}

// CRUD
impl WebauthnServiceReq {
    #[must_use]
    pub fn new(user_id: String) -> Self {
        Self {
            code: get_rand(48),
            user_id,
        }
    }

    /// Claims and removes the entry in a single raft log entry, so two concurrent requests
    /// cannot both consume the same service request.
    pub async fn find_remove(code: String) -> Result<Self, ErrorResponse> {
        let res: Option<WebauthnCode> = DB::hql().get_remove(Cache::Webauthn, code).await?;
        match res {
            None => Err(ErrorResponse::new(
                ErrorResponseType::NotFound,
                "Webauthn Service Request Data not found",
            )),
            Some(res) => Self::try_from(res),
        }
    }

    pub async fn save(&self) -> Result<(), ErrorResponse> {
        let ttl = Some(RauthyConfig::get().vars.webauthn.data_exp.as_secs() as i64);
        let code = self.code.clone();
        let value = WebauthnCodeRef::Service(self);
        DB::hql().put(Cache::Webauthn, code, &value, ttl).await?;
        Ok(())
    }
}
