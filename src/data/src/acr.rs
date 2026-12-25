//! The authentication assurance level of a session and its tokens, as the OIDC `acr` claim.

use rauthy_error::{ErrorResponse, ErrorResponseType};

/// The authentication assurance level of a session, emitted as the OIDC `acr` claim.
///
/// Level 1 is a password-only login, 2 adds a one-time password, and 3 to 6 are passkey levels
/// that user verification and MDS-verified hardware raise further. The integer forms exist only
/// at the JWT claim boundary (`as_u8`) and the database boundary (`as_i32` / [`TryFrom`] for
/// `i32`); business logic always carries this type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Acr {
    One = 1,
    Two = 2,
    Three = 3,
    Four = 4,
    Five = 5,
    Six = 6,
}

/// The facts of a login ceremony that determine its [`Acr`] level.
#[derive(Debug, Clone, Copy)]
pub struct CeremonyContext {
    /// The authenticator performed user verification.
    pub user_verified: bool,
    /// The key is a hardware key with an attested AAGUID from registration.
    pub hardware_key: bool,
    /// The attestation was verified against the FIDO MDS dataset.
    pub mds_verified: bool,
    /// The `webauthn.optimistic_attestation` gate - off means levels 5 and 6 never appear.
    pub optimistic_attestation: bool,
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

    /// Derives the level of a login ceremony. Hardware only counts when the key is a hardware
    /// key, its attestation was MDS verified, and optimistic attestation is enabled.
    #[must_use]
    pub fn from_ceremony(ctx: CeremonyContext) -> Self {
        let hardware = ctx.hardware_key && ctx.mds_verified && ctx.optimistic_attestation;
        match (hardware, ctx.user_verified) {
            (true, true) => Self::Six,
            (true, false) => Self::Five,
            (false, true) => Self::Four,
            (false, false) => Self::Three,
        }
    }

    /// Derives the level from an upstream provider's `amr` claim. A passkey, `mfa` or `2fa` is
    /// the base level with `uv` / `hwk` raising it, `pwd` + `otp` is 2, plain `pwd` is 1, and
    /// nothing usable is `None`. The claim order does not matter.
    #[must_use]
    pub fn from_provider_amr(amr: &[String]) -> Option<Self> {
        let has = |value: &str| amr.iter().any(|entry| entry == value);
        if has("passkey") || has("mfa") || has("2fa") {
            Some(match (has("uv"), has("hwk")) {
                (false, false) => Self::Three,
                (true, false) => Self::Four,
                (false, true) => Self::Five,
                (true, true) => Self::Six,
            })
        } else if has("pwd") && has("otp") {
            Some(Self::Two)
        } else if has("pwd") {
            Some(Self::One)
        } else {
            None
        }
    }

    /// Caps the level at [`Acr::Four`], the highest level reachable without MDS-verified hardware
    /// attestation. The federated derivation applies this when the optimistic attestation gate is
    /// disabled, mirroring the hardware gate of [`Acr::from_ceremony`].
    #[must_use]
    pub fn cap_software(self) -> Self {
        if self > Self::Four { Self::Four } else { self }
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

    /// Upstream `amr` values as the provider heuristic receives them.
    fn amr(values: &[&str]) -> Vec<String> {
        values.iter().map(ToString::to_string).collect()
    }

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

    /// The ceremony-context extraction over the whole matrix of UV, hardware, MDS verification and
    /// the optimistic_attestation gate: UV raises a level, hardware only counts with an
    /// MDS-verified attestation, and the gate off means levels 5 / 6 can never appear.
    #[rstest]
    #[case(false, false, false, true, Acr::Three)]
    #[case(true, false, false, true, Acr::Four)]
    #[case(false, true, true, true, Acr::Five)]
    #[case(true, true, true, true, Acr::Six)]
    #[case(false, true, true, false, Acr::Three)]
    #[case(true, true, true, false, Acr::Four)]
    #[case(false, true, false, true, Acr::Three)]
    #[case(true, true, false, true, Acr::Four)]
    #[case(false, false, true, true, Acr::Three)]
    #[case(true, false, true, true, Acr::Four)]
    #[case(false, false, false, false, Acr::Three)]
    #[case(true, false, false, false, Acr::Four)]
    #[case(false, false, true, false, Acr::Three)]
    #[case(true, false, true, false, Acr::Four)]
    #[case(false, true, false, false, Acr::Three)]
    #[case(true, true, false, false, Acr::Four)]
    fn test_ceremony_context_derivation(
        #[case] user_verified: bool,
        #[case] hardware_key: bool,
        #[case] mds_verified: bool,
        #[case] optimistic_attestation: bool,
        #[case] expected: Acr,
    ) {
        let level = Acr::from_ceremony(CeremonyContext {
            user_verified,
            hardware_key,
            mds_verified,
            optimistic_attestation,
        });
        assert_eq!(
            level, expected,
            "uv={user_verified} hardware={hardware_key} mds={mds_verified} opt={optimistic_attestation}"
        );
    }

    /// The provider level derived from an upstream `amr` claim: `pwd`+`otp` is 2, plain `pwd` is 1,
    /// a passkey is 3 with `uv` / `hwk` raising it, bare `mfa` / `2fa` is 3, and nothing usable is
    /// `None`. The claim order does not matter.
    #[rstest]
    #[case(vec![], None)]
    #[case(vec!["pwd"], Some(Acr::One))]
    #[case(vec!["pwd", "otp"], Some(Acr::Two))]
    #[case(vec!["otp", "pwd"], Some(Acr::Two))]
    #[case(vec!["passkey"], Some(Acr::Three))]
    #[case(vec!["mfa"], Some(Acr::Three))]
    #[case(vec!["2fa"], Some(Acr::Three))]
    #[case(vec!["mfa", "passkey"], Some(Acr::Three))]
    #[case(vec!["passkey", "uv"], Some(Acr::Four))]
    #[case(vec!["passkey", "hwk"], Some(Acr::Five))]
    #[case(vec!["passkey", "hwk", "uv"], Some(Acr::Six))]
    fn test_provider_amr_derivation(#[case] values: Vec<&str>, #[case] expected: Option<Acr>) {
        let level = Acr::from_provider_amr(&amr(&values));
        assert_eq!(level, expected, "upstream amr {values:?}");
    }

    /// The gate-off cap of the federated derivation: hardware levels 5 and 6 never appear while
    /// optimistic attestation is disabled, they cap at level 4. Every lower level is untouched.
    #[rstest]
    #[case(Acr::One, Acr::One)]
    #[case(Acr::Two, Acr::Two)]
    #[case(Acr::Three, Acr::Three)]
    #[case(Acr::Four, Acr::Four)]
    #[case(Acr::Five, Acr::Four)]
    #[case(Acr::Six, Acr::Four)]
    fn test_gate_off_caps_hardware_levels(#[case] level: Acr, #[case] expected: Acr) {
        assert_eq!(level.cap_software(), expected, "gate-off cap of {level:?}");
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
}
