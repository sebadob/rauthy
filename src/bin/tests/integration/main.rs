//! All integration tests live in this single test binary. One module per tested area, shared
//! fixtures and assertion helpers in `common`. A new area adds a file and one `mod` line.

#[allow(dead_code)]
mod common;

mod acr;
mod api_keys;
mod apple;
mod atproto;
mod auth_flow;
mod backchannel_logout;
mod bcl_logout_validation;
mod client_binding;
mod clients;
mod clients_dyn;
mod cust_attrs;
mod device_refresh;
mod device_scope;
mod events;
mod federated_email;
mod generic;
mod group_admin;
mod groups;
mod i18n;
mod idp_hint;
mod jwks_mldsa;
mod logout_redirect;
mod metrics;
mod mfa_account_state;
mod mfa_admin_assurance;
mod mfa_select;
mod otp_email_secret;
mod password_policy;
mod provider_callback;
mod provider_claim_mappings;
mod provider_hide_login;
mod provider_link;
mod provider_userinfo;
mod pwd_reset;
mod refresh_session_logout;
mod resource_indicators;
mod roles;
mod scim;
mod scopes;
mod ssf_foundation;
mod token_exchange;
mod totp;
mod users;
mod webauthn_requests;
