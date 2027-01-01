// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::acr::Assurance;
use crate::entity::sessions::Session;
use actix_web::http::header::{HeaderName, HeaderValue};
use rauthy_api_types::users::ActiveOtp;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::fmt::{Display, Formatter};
use std::ops::BitOrAssign;
use std::str::FromStr;

pub mod acr;
pub mod api_cookie;
pub mod database;
pub mod email;
pub mod entity;
pub mod events;
pub mod fido_mds;
pub mod html;
pub mod http_client;
pub mod ipgeo;
pub mod migration;
pub mod rauthy_config;
pub mod secrets;
pub mod shutdown;
pub mod temp_migrations;
pub mod vault_config;

/// Test encryption key IDs. Every unit test in this crate must init keys through
/// `init_test_enc_keys`, because `EncKeys::init` only succeeds once per process.
#[cfg(test)]
pub(crate) const TEST_ENC_KEY_ID: &str = "test";
#[cfg(test)]
pub(crate) const TEST_ENC_KEY_ID_ACTIVE: &str = "testactive";

/// Inits static `EncKeys` with two keys, where the active one is NOT `TEST_ENC_KEY_ID`.
#[cfg(test)]
pub(crate) fn init_test_enc_keys() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let mut keys = cryptr::EncKeys::generate_with_id(TEST_ENC_KEY_ID.to_string()).unwrap();
        // appending makes the new key the active one
        keys.append_new_random_with_id(TEST_ENC_KEY_ID_ACTIVE.to_string())
            .unwrap();
        keys.init().unwrap();
    });
}

/// A single second factor a user can authenticate with. The value is its bit in `MfaMethods`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MfaMethod {
    Webauthn = 0b01,
    Otp = 0b10,
}

impl MfaMethod {
    /// All methods, in the order `MfaMethods::iter()` yields them: Webauthn first.
    const ALL: [Self; 2] = [Self::Webauthn, Self::Otp];
}

/// The second factors a login may be completed with. An empty set means no MFA is required.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MfaMethods(u8);

impl MfaMethods {
    #[must_use]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, method: MfaMethod) -> bool {
        self.0 & method as u8 != 0
    }

    /// Removes the methods that can never meet the `required` assurance.
    #[must_use]
    pub fn filter_for(self, required: Assurance) -> Self {
        if required.requires_passkey() {
            Self(self.0 & MfaMethod::Webauthn as u8)
        } else {
            self
        }
    }

    /// The contained methods, always in the same order: Webauthn first.
    pub fn iter(self) -> impl Iterator<Item = MfaMethod> {
        MfaMethod::ALL
            .into_iter()
            .filter(move |m| self.contains(*m))
    }
}

impl BitOrAssign<MfaMethod> for MfaMethods {
    fn bitor_assign(&mut self, method: MfaMethod) {
        self.0 |= method as u8;
    }
}

pub enum AuthStep {
    LoggedIn(AuthStepLoggedIn),
    AwaitToSAccept(AwaitToSAccept),
    AwaitMfa(AuthStepAwaitMfa),
    ProviderLink,
}

pub struct AuthStepLoggedIn {
    pub user_id: String,
    pub email: String,
    pub header_loc: (HeaderName, HeaderValue),
    pub header_csrf: (HeaderName, HeaderValue),
    pub header_origin: Option<(HeaderName, HeaderValue)>,
    pub needs_user_update: bool,
}

pub struct AwaitToSAccept {
    pub code: String,
    pub header_csrf: (HeaderName, HeaderValue),
    pub header_origin: Option<(HeaderName, HeaderValue)>,
    pub user_id: String,
}

pub struct AuthStepAwaitMfa {
    pub code: String,
    pub header_csrf: (HeaderName, HeaderValue),
    pub header_origin: Option<(HeaderName, HeaderValue)>,
    pub email: String,
    pub mfa_methods: MfaMethods,
    pub active_otps: Vec<ActiveOtp>,
    pub session: Session,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenScheme {
    Http,
    Https,
    HttpHttps,
    #[cfg(not(target_os = "windows"))]
    UnixHttp,
    #[cfg(not(target_os = "windows"))]
    UnixHttps,
}

impl Display for ListenScheme {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ListenScheme::Http => write!(f, "http"),
            ListenScheme::Https => write!(f, "https"),
            ListenScheme::HttpHttps => write!(f, "{{http|https}}"),
            #[cfg(not(target_os = "windows"))]
            ListenScheme::UnixHttp => write!(f, "unix+http"),
            #[cfg(not(target_os = "windows"))]
            ListenScheme::UnixHttps => write!(f, "unix+https"),
        }
    }
}

/// Permission presets for a UNIX domain socket and its parent directory.
///
/// Write permission on a directory controls creating and deleting its entries, so only the owner
/// ever gets it on the socket directory. That is what stops another process from unlinking a stale
/// socket and binding a fake one at the same path while Rauthy is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UdsPermissions {
    Owner,
    OwnerGroup,
    #[default]
    Public,
}

impl UdsPermissions {
    #[must_use]
    pub fn socket_mode(&self) -> u32 {
        match self {
            Self::Owner => 0o600,
            Self::OwnerGroup => 0o660,
            Self::Public => 0o666,
        }
    }

    #[must_use]
    pub fn dir_mode(&self) -> u32 {
        match self {
            Self::Owner => 0o700,
            Self::OwnerGroup => 0o750,
            Self::Public => 0o755,
        }
    }
}

impl Display for UdsPermissions {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Owner => write!(f, "owner"),
            Self::OwnerGroup => write!(f, "owner_group"),
            Self::Public => write!(f, "public"),
        }
    }
}

impl FromStr for UdsPermissions {
    type Err = ErrorResponse;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Self::Owner),
            "owner_group" => Ok(Self::OwnerGroup),
            "public" => Ok(Self::Public),
            _ => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Cannot parse UdsPermissions",
            )),
        }
    }
}

#[cfg(test)]
mod uds_permissions_tests {
    use super::UdsPermissions;
    use std::str::FromStr;

    #[test]
    fn from_str_round_trips_through_display() {
        for value in ["owner", "owner_group", "public"] {
            let perms = UdsPermissions::from_str(value).unwrap();
            assert_eq!(perms.to_string(), value);
        }
    }

    #[test]
    fn invalid_value_is_rejected() {
        assert!(UdsPermissions::from_str("root").is_err());
    }

    #[test]
    fn dir_mode_never_grants_write_to_group_or_other() {
        // Write permission on a directory lets its entries be replaced, so only the owner may
        // ever have it. That is what prevents socket mocking while Rauthy is down.
        for perms in [
            UdsPermissions::Owner,
            UdsPermissions::OwnerGroup,
            UdsPermissions::Public,
        ] {
            assert_eq!(
                perms.dir_mode() & 0o022,
                0,
                "preset {perms} leaks dir write bits"
            );
        }
    }
}

#[cfg(test)]
mod mfa_methods_tests {
    use super::{MfaMethod, MfaMethods};

    #[test]
    fn empty_contains_nothing() {
        let methods = MfaMethods::empty();
        assert!(methods.is_empty());
        assert!(!methods.contains(MfaMethod::Webauthn));
        assert!(!methods.contains(MfaMethod::Otp));
        assert_eq!(methods.iter().count(), 0);
        assert_eq!(methods, MfaMethods::default());
    }

    #[test]
    fn insert_sets_only_that_method() {
        let mut methods = MfaMethods::empty();
        methods |= MfaMethod::Otp;
        assert!(!methods.is_empty());
        assert!(methods.contains(MfaMethod::Otp));
        assert!(!methods.contains(MfaMethod::Webauthn));
        assert_eq!(methods.iter().collect::<Vec<_>>(), [MfaMethod::Otp]);

        // inserting twice changes nothing
        let once = methods;
        methods |= MfaMethod::Otp;
        assert_eq!(methods, once);
    }

    #[test]
    fn iter_yields_webauthn_first() {
        let mut methods = MfaMethods::empty();
        methods |= MfaMethod::Otp;
        methods |= MfaMethod::Webauthn;
        assert_eq!(
            methods.iter().collect::<Vec<_>>(),
            [MfaMethod::Webauthn, MfaMethod::Otp]
        );
    }
}
