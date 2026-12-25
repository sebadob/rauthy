use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(PartialEq, Serialize, Deserialize, ToSchema)]
pub enum SessionState {
    Init,
    Auth,
    LoggedOut,
    Unknown,
}

#[derive(Serialize, ToSchema)]
pub struct SessionResponse<'a> {
    pub id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<&'a str>,
    /// The authentication assurance level of this session: 0 is an unauthenticated init session,
    /// 1-6 are the levels the OIDC `acr` claim carries.
    pub acr: i32,
    pub state: SessionState,
    /// Unix timestamp in seconds
    pub exp: i64,
    /// Unix timestamp in seconds
    pub last_seen: i64,
    pub remote_ip: Option<&'a str>,
}
