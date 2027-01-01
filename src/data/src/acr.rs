//! The authentication assurance level of a session and its tokens, as the OIDC `acr` claim.

use crate::fido_mds::masks::{KeyProtection, MdsCertLevel};
use crate::fido_mds::mds_entry::MdsEntrySimple;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};

/// The authentication assurance level of a session, emitted as the OIDC `acr` claim.
///
/// Level 1 is a password-only login, 2 adds a one-time password, and 3 to 6 are passkey levels
/// that user verification and registration-attested hardware keys raise further. The integer forms
/// exist only at the JWT claim boundary (`as_u8`) and the database boundary (`as_i32` / [`TryFrom`]
/// for `i32`); business logic always carries this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Acr {
    One = 1,
    Two = 2,
    Three = 3,
    Four = 4,
    Five = 5,
    Six = 6,
}

impl Acr {
    /// The `amr` claim values of this level. `mfa` stays alongside `passkey` on every
    /// multi-factor level as the transition compatibility value.
    #[must_use]
    pub fn amr(&self) -> &'static [&'static str] {
        match self {
            Self::One => &["pwd"],
            Self::Two => &["pwd", "otp"],
            Self::Three => &["mfa", "passkey"],
            Self::Four => &["mfa", "passkey", "uv"],
            Self::Five => &["mfa", "passkey", "hwk"],
            Self::Six => &["mfa", "passkey", "hwk", "uv"],
        }
    }

    /// Whether this level includes a second factor.
    #[must_use]
    pub fn is_mfa(self) -> bool {
        match self {
            Self::One => false,
            Self::Two | Self::Three | Self::Four | Self::Five | Self::Six => true,
        }
    }

    /// The integer form of this level at the JWT claim boundary.
    #[must_use]
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    /// The integer form of this level at the database boundary.
    #[must_use]
    pub fn as_i32(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub fn from_provider_amr(amr: &serde_json::Value) -> Self {
        let serde_json::Value::Array(arr) = amr else {
            return Self::One;
        };

        let has = |value: &str| arr.iter().any(|entry| entry.as_str() == Some(value));
        if has("passkey") {
            match (has("uv"), has("hwk")) {
                (false, false) => Self::Three,
                (true, false) => Self::Four,
                (false, true) => Self::Five,
                (true, true) => Self::Six,
            }
        } else if has("otp") || has("mfa") || has("2fa") {
            Self::Two
        } else {
            Self::One
        }
    }

    /// Returns the correct `Acr` for OTP.
    #[must_use]
    pub fn otp() -> Self {
        Self::Two
    }

    /// Returns the correct `Acr` for Password-only accounts.
    #[must_use]
    pub fn password() -> Self {
        Self::One
    }
}

/// How strong an authentication was, or how strong it must be to log in to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assurance {
    pub acr: Acr,
    /// The FIDO certification level of the attested passkey. `NotCertified` for everything else,
    /// and as a requirement, it means that no certification is necessary.
    pub cert_level: MdsCertLevel,
}

impl From<Acr> for Assurance {
    fn from(acr: Acr) -> Self {
        Self {
            acr,
            cert_level: MdsCertLevel::NotCertified,
        }
    }
}

impl Assurance {
    /// Builds the assurance from WebAuthn user verification and registration attestation.
    pub(crate) async fn from_webauthn(
        user_verified: bool,
        aaguid: Option<&[u8]>,
    ) -> Result<Self, ErrorResponse> {
        let (is_hardware, cert_level) = if let Some(aaguid) = aaguid {
            let mds = MdsEntrySimple::find(aaguid).await?;
            (
                mds.key_protection.contains(KeyProtection::Hardware),
                mds.cert_level,
            )
        } else {
            (false, MdsCertLevel::NotCertified)
        };
        let acr = match (is_hardware, user_verified) {
            (true, true) => Acr::Six,
            (true, false) => Acr::Five,
            (false, true) => Acr::Four,
            (false, false) => Acr::Three,
        };
        Ok(Self { acr, cert_level })
    }

    #[must_use]
    pub fn meets(self, required: Self) -> bool {
        self.acr >= required.acr && self.cert_level >= required.cert_level
    }

    /// Whether only a passkey can meet this requirement.
    #[must_use]
    pub fn requires_passkey(self) -> bool {
        self.acr >= Acr::Three || self.cert_level > MdsCertLevel::NotCertified
    }

    /// Returns an error if `actual` does not meet this requirement. `None` is a session without a
    /// completed authentication, which never does.
    pub fn validate(self, actual: Option<Self>) -> Result<(), ErrorResponse> {
        if actual.is_some_and(|a| a.meets(self)) {
            return Ok(());
        }
        // The UI does string matching after the 406 to select the correct message to show.
        Err(ErrorResponse::new(
            ErrorResponseType::MfaRequired,
            if self.requires_passkey() {
                "A stronger login is required for this client"
            } else {
                "MFA is required for this client"
            },
        ))
    }
}

impl TryFrom<i32> for Acr {
    type Error = ErrorResponse;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            3 => Ok(Self::Three),
            4 => Ok(Self::Four),
            5 => Ok(Self::Five),
            6 => Ok(Self::Six),
            _ => Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("invalid 'acr' level '{value}'"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    /// The acr -> amr table for every level: `mfa` stays alongside `passkey` on every multi-factor
    /// level as the transition compatibility value.
    #[rstest]
    #[case(Acr::One, vec!["pwd"])]
    #[case(Acr::Two, vec!["pwd", "otp"])]
    #[case(Acr::Three, vec!["mfa", "passkey"])]
    #[case(Acr::Four, vec!["mfa", "passkey", "uv"])]
    #[case(Acr::Five, vec!["mfa", "passkey", "hwk"])]
    #[case(Acr::Six, vec!["mfa", "passkey", "hwk", "uv"])]
    fn test_acr_amr_table(#[case] acr: Acr, #[case] expected: Vec<&str>) {
        assert_eq!(acr.amr(), expected, "amr table of level {acr:?}");
    }

    /// The claim and DB boundaries: every level round-trips through its `u8` claim form and derives
    /// back through `TryFrom<i32>` at the database boundary.
    #[test]
    fn test_acr_round_trips_through_the_boundaries() {
        for (level, value) in [
            (Acr::One, 1u8),
            (Acr::Two, 2),
            (Acr::Three, 3),
            (Acr::Four, 4),
            (Acr::Five, 5),
            (Acr::Six, 6),
        ] {
            assert_eq!(level.as_u8(), value, "as_u8 of {level:?}");
            assert_eq!(level.as_i32(), i32::from(value), "as_i32 of {level:?}");
            assert_eq!(
                Acr::try_from(i32::from(value)).unwrap(),
                level,
                "try_from of {value}"
            );
        }
    }

    #[test]
    fn test_acr_try_from_i32_rejects_out_of_range() {
        // 0 is the unauthenticated init session value: not a valid level, and the session accessor
        // maps it to None instead of carrying a bogus level
        for value in [i32::MIN, -1, 0, 7, i32::MAX] {
            assert!(
                Acr::try_from(value).is_err(),
                "value {value} is not a valid level"
            );
        }
    }

    #[test]
    fn test_assurance_meets_needs_both_levels() {
        let key = Assurance {
            acr: Acr::Six,
            cert_level: MdsCertLevel::L1,
        };
        assert!(key.meets(key));
        assert!(key.meets(Acr::One.into()));
        assert!(!key.meets(Assurance {
            acr: Acr::Three,
            cert_level: MdsCertLevel::L2
        }));
        assert!(!Assurance::from(Acr::Five).meets(Acr::Six.into()));
        assert!(!Assurance::from(Acr::Six).meets(key));
    }

    #[test]
    fn test_assurance_validate() {
        let password = Some(Assurance::from(Acr::password()));
        let otp = Some(Assurance::from(Acr::otp()));

        assert!(Assurance::from(Acr::One).validate(password).is_ok());
        assert!(Assurance::from(Acr::One).validate(None).is_err());
        assert!(Assurance::from(Acr::Two).validate(otp).is_ok());

        let err = Assurance::from(Acr::Two).validate(password).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::MfaRequired);
        assert_eq!(err.message, "MFA is required for this client");
        let err = Assurance::from(Acr::Three).validate(otp).unwrap_err();
        assert_eq!(err.error, ErrorResponseType::MfaRequired);
        assert_eq!(err.message, "A stronger login is required for this client");
    }

    #[test]
    fn test_assurance_requires_passkey() {
        assert!(!Assurance::from(Acr::Two).requires_passkey());
        assert!(Assurance::from(Acr::Three).requires_passkey());
        assert!(
            Assurance {
                acr: Acr::One,
                cert_level: MdsCertLevel::Certified
            }
            .requires_passkey()
        );
    }
}
