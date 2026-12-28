use crate::database::{Cache, DB};
use crate::entity::pam::users::PamUser;
use crate::entity::users::User;
use cryptr::utils::secure_random_alnum;
use jiff::Timestamp;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::{Debug, Formatter};
use std::ops::Add;
use utoipa::ToSchema;

// TODO we could think about a small daemon on each machine, have a shorter timeout, and the
//  possibility to refresh. This would require way more managing overhead though.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct PamToken {
    pub id: String,
    pub exp: i64,
    pub user_id: String,
    pub user_email: String,
    pub uid: u32,
    pub gid: u32,
    pub username: String,
    pub home_dir: String,
    pub roles: Vec<String>,
    pub groups: Vec<String>,
}

impl Debug for PamToken {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PamAuthToken {{ id: {}(...), exp: {}, user_id: {}, user_email: {}, \
            uid: {}, gid: {} username: {}, home_dir: {}, roles: {:?}, groups: {:?} }}",
            &self.id[..5],
            self.exp,
            self.user_id,
            self.user_email,
            self.username,
            self.home_dir,
            self.uid,
            self.gid,
            self.roles,
            self.groups,
        )
    }
}

// TODO update the Cache index once testing is done and we are about to merge it into main.
//  if should have a dedicated cache and not live inside Cache::AuthCode. Not yet done to not break
//  the existing patch level for stress-free testing. The current Rauthy version is still in the
//  patch-phase.
impl PamToken {
    pub async fn new(user: User, pam_user: PamUser) -> Result<Self, ErrorResponse> {
        let lifetime_secs = 300;
        // let lifetime_secs = 16 * 3600;

        let home_dir = pam_user.home_dir();
        let roles = user.get_roles();
        let groups = user.get_groups();

        let slf = Self {
            id: secure_random_alnum(48),
            exp: Timestamp::now()
                .add(jiff::SignedDuration::from_secs(lifetime_secs))
                .as_second(),
            user_id: user.id,
            user_email: user.email,
            uid: pam_user.id,
            gid: pam_user.gid,
            username: pam_user.name,
            home_dir,
            roles,
            groups,
        };

        DB::hql()
            .put(Cache::PAM, slf.id.clone(), &slf, Some(lifetime_secs))
            .await?;

        Ok(slf)
    }

    pub async fn find(id: String) -> Result<Self, ErrorResponse> {
        match DB::hql().get(Cache::PAM, id).await? {
            Some(slf) => Ok(slf),
            None => Err(ErrorResponse::new(
                ErrorResponseType::Unauthorized,
                "Invalid PAM token",
            )),
        }
    }

    pub async fn delete(self) -> Result<(), ErrorResponse> {
        DB::hql().delete(Cache::PAM, self.id).await?;
        Ok(())
    }
}
