use crate::database::DB;
use hiqlite::macros::params;
use rauthy_common::is_hiqlite;

pub mod api_keys;
pub mod app_version;
pub mod atproto;
pub mod auth_codes;
pub mod auth_provider_apple;
pub mod auth_provider_cust_impls;
pub mod auth_provider_custom_data;
pub mod auth_providers;
pub mod browser_id;
pub mod ca_self_signed;
pub mod clients;
pub mod clients_dyn;
pub mod clients_scim;
pub mod config;
pub mod consent_sources;
pub mod continuation_token;
pub mod cred_stuff_detect;
pub mod db_version;
pub mod devices;
pub mod dpop_proof;
pub mod email_jobs;
pub mod email_rate_limit;
pub mod failed_backchannel_logout;
pub mod failed_login_counter;
pub mod failed_scim_tasks;
pub mod fed_cm;
pub mod forward_auth;
pub mod groups;
pub mod ip_blacklist;
pub mod ip_rate_limit;
pub mod issued_tokens;
pub mod jwk;
pub mod jwk_token_validation;
pub mod kv;
pub mod login_locations;
pub mod logos;
pub mod magic_links;
pub mod mfa_cookie;
pub mod mfa_mod_token;
pub mod one_time_password;
pub mod pam;
pub mod password;
pub mod pictures;
pub mod pow;
pub mod principal;
pub mod pwd_exp_mails;
pub mod refresh_tokens;
pub mod refresh_tokens_devices;
pub mod roles;
pub mod scim_types;
pub mod scopes;
pub mod sessions;
pub mod sponsor_reminder;
pub mod theme;
pub mod tos;
pub mod tos_user_accept;
pub mod user_attr;
pub mod user_consents;
pub mod user_login_states;
pub mod user_revoke;
pub mod users;
pub mod users_values;
pub mod webauthn;
pub mod webids;
pub mod well_known;

#[inline]
pub async fn is_db_alive() -> bool {
    if is_hiqlite() {
        DB::hql().is_healthy_db().await.is_ok()
            && DB::hql().query_raw_one("SELECT 1", params!()).await.is_ok()
    } else {
        DB::pg_query_one_row("SELECT 1", &[]).await.is_ok()
    }
}
