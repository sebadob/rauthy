//! SSF subjects, CAEP events, and Security Event Token claims.

use crate::token::{JwtHeaderType, JwtToken};
use ahash::{HashMap, HashMapExt};
use jiff::Timestamp;
use language_tags::LanguageTag;
use rauthy_common::utils::{base64_url_no_pad_decode_buf, new_store_id};
use rauthy_data::acr::Acr;
use rauthy_data::entity::jwk::{JwkKeyPair, JwkKeyPairAlg};
use rauthy_error::ErrorResponse;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::net::IpAddr;

/// A localized administrative or end-user message keyed by BCP47 language tag.
pub type LocalizedReason = HashMap<String, String>;

/// The audience of a SET, represented as a string or an array of strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SsfAudience {
    Single(String),
    Multiple(Vec<String>),
}

impl SsfAudience {
    /// Creates a single-valued audience.
    #[must_use]
    pub fn single(value: impl Into<String>) -> Self {
        Self::Single(value.into())
    }

    /// Creates a multi-valued audience.
    #[must_use]
    pub fn multiple(values: Vec<String>) -> Self {
        Self::Multiple(values)
    }

    /// Validates that the audience contains at least one non-empty value.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty audience or an empty audience value.
    pub fn validate(&self) -> Result<(), ErrorResponse> {
        match self {
            Self::Single(audience) => validate_nonempty(audience, "aud"),
            Self::Multiple(audiences) => {
                if audiences.is_empty() {
                    return Err(ErrorResponse::bad_request("SSF `aud` must not be empty"));
                }
                for audience in audiences {
                    validate_nonempty(audience, "aud")?;
                }
                Ok(())
            }
        }
    }
}

/// A simple subject identifier from RFC 9493 or the SSF extensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "format")]
pub enum SsfSubjectIdentifier {
    #[serde(rename = "account")]
    Account { uri: String },
    #[serde(rename = "email")]
    Email { email: String },
    #[serde(rename = "iss_sub")]
    IssSub { iss: Cow<'static, str>, sub: String },
    #[serde(rename = "opaque")]
    Opaque { id: String },
    #[serde(rename = "phone_number")]
    PhoneNumber { phone_number: String },
    #[serde(rename = "did")]
    Did { url: String },
    #[serde(rename = "uri")]
    Uri { uri: String },
    #[serde(rename = "aliases")]
    Aliases {
        identifiers: Vec<SsfSubjectIdentifier>,
    },
    #[serde(rename = "jwt_id")]
    JwtId { iss: String, jti: String },
    #[serde(rename = "ip-addresses")]
    IpAddresses {
        #[serde(rename = "ip-addresses")]
        ip_addresses: Vec<String>,
    },
}

impl SsfSubjectIdentifier {
    fn validate(&self) -> Result<(), ErrorResponse> {
        match self {
            Self::Account { uri } | Self::Uri { uri } => validate_nonempty(uri, "uri"),
            Self::Email { email } => validate_nonempty(email, "email"),
            Self::IssSub { iss, sub } => {
                validate_nonempty(iss, "iss")?;
                validate_nonempty(sub, "sub")
            }
            Self::Opaque { id } => validate_nonempty(id, "id"),
            Self::PhoneNumber { phone_number } => validate_nonempty(phone_number, "phone_number"),
            Self::Did { url } => validate_nonempty(url, "url"),
            Self::Aliases { identifiers } => {
                if identifiers.is_empty() {
                    return Err(ErrorResponse::bad_request(
                        "SSF `aliases` must contain at least one identifier",
                    ));
                }
                if identifiers
                    .iter()
                    .any(|identifier| matches!(identifier, Self::Aliases { .. }))
                {
                    return Err(ErrorResponse::bad_request(
                        "SSF `aliases` must not contain nested aliases",
                    ));
                }
                for identifier in identifiers {
                    identifier.validate()?;
                }
                Ok(())
            }
            Self::JwtId { iss, jti } => {
                validate_nonempty(iss, "iss")?;
                validate_nonempty(jti, "jti")
            }
            Self::IpAddresses { ip_addresses } => {
                if ip_addresses.is_empty() {
                    return Err(ErrorResponse::bad_request(
                        "SSF `ip-addresses` must not be empty",
                    ));
                }
                for address in ip_addresses {
                    if address.parse::<IpAddr>().is_err() {
                        return Err(ErrorResponse::bad_request(
                            "SSF `ip-addresses` contains an invalid IP address",
                        ));
                    }
                }
                Ok(())
            }
        }
    }
}

/// The format tag of a complex subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SsfComplexSubjectFormat {
    #[serde(rename = "complex")]
    Complex,
}

/// The supported members of a complex subject.
///
/// Unknown member names are ignored during deserialization, as required for additional SSF
/// members. Rauthy does not model tenant, organizational unit, or group members.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SsfComplexSubject {
    pub format: SsfComplexSubjectFormat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<SsfSubjectIdentifier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<SsfSubjectIdentifier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<SsfSubjectIdentifier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<SsfSubjectIdentifier>,
}

impl SsfComplexSubject {
    fn validate(&self) -> Result<(), ErrorResponse> {
        let members = [&self.user, &self.device, &self.session, &self.application];
        if members.iter().all(|member| member.is_none()) {
            return Err(ErrorResponse::bad_request(
                "SSF complex subject must contain at least one member",
            ));
        }
        for member in members.into_iter().flatten() {
            member.validate()?;
        }
        Ok(())
    }

    fn is_match(&self, other: &Self) -> bool {
        member_matches(self.user.as_ref(), other.user.as_ref())
            && member_matches(self.device.as_ref(), other.device.as_ref())
            && member_matches(self.session.as_ref(), other.session.as_ref())
            && member_matches(self.application.as_ref(), other.application.as_ref())
    }
}

/// A simple or complex SSF subject.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SsfSubject {
    Simple(SsfSubjectIdentifier),
    Complex(SsfComplexSubject),
}

impl SsfSubject {
    /// Validates the subject identifier and all complex subject members.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty required value, an empty alias list, nested aliases, an
    /// invalid IP address, or a complex subject without members.
    pub fn validate(&self) -> Result<(), ErrorResponse> {
        match self {
            Self::Simple(identifier) => identifier.validate(),
            Self::Complex(subject) => subject.validate(),
        }
    }

    /// Returns whether two subjects match using SSF simple and complex subject rules.
    #[must_use]
    pub fn is_match(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Simple(left), Self::Simple(right)) => left == right,
            (Self::Complex(left), Self::Complex(right)) => left.is_match(right),
            _ => false,
        }
    }
}

fn member_matches(
    left: Option<&SsfSubjectIdentifier>,
    right: Option<&SsfSubjectIdentifier>,
) -> bool {
    match (left, right) {
        (None, _) | (_, None) => true,
        (Some(left), Some(right)) => left == right,
    }
}

/// Optional claims shared by all CAEP event types.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CaepOptionalClaims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_timestamp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiating_entity: Option<InitiatingEntity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_admin: Option<LocalizedReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_user: Option<LocalizedReason>,
}

impl CaepOptionalClaims {
    fn validate(&self) -> Result<(), ErrorResponse> {
        validate_reason(self.reason_admin.as_ref(), "reason_admin")?;
        validate_reason(self.reason_user.as_ref(), "reason_user")
    }
}

/// The entity that initiated a CAEP event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InitiatingEntity {
    Admin,
    User,
    Policy,
    System,
}

/// The type of a credential in a credential-change event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialType {
    #[serde(rename = "password")]
    Password,
    #[serde(rename = "pin")]
    Pin,
    #[serde(rename = "x509")]
    X509,
    #[serde(rename = "fido2-platform")]
    Fido2Platform,
    #[serde(rename = "fido2-roaming")]
    Fido2Roaming,
    #[serde(rename = "fido-u2f")]
    FidoU2f,
    #[serde(rename = "verifiable-credential")]
    VerifiableCredential,
    #[serde(rename = "phone-voice")]
    PhoneVoice,
    #[serde(rename = "phone-sms")]
    PhoneSms,
    #[serde(rename = "app")]
    App,
}

/// The operation performed on a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CredentialChangeType {
    Create,
    Revoke,
    Update,
    Delete,
}

/// The namespace of assurance levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssuranceNamespace {
    #[serde(rename = "RFC8176")]
    Rfc8176,
    #[serde(rename = "RFC6711")]
    Rfc6711,
    #[serde(rename = "ISO-IEC-29115")]
    IsoIec29115,
    #[serde(rename = "NIST-IAL")]
    NistIal,
    #[serde(rename = "NIST-AAL")]
    NistAal,
    #[serde(rename = "NIST-FAL")]
    NistFal,
}

/// A NIST authenticator assurance level used by CAEP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NistAal {
    #[serde(rename = "nist-aal1")]
    Aal1,
    #[serde(rename = "nist-aal2")]
    Aal2,
    #[serde(rename = "nist-aal3")]
    Aal3,
}

impl NistAal {
    /// The CAEP string representation of this assurance level.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aal1 => "nist-aal1",
            Self::Aal2 => "nist-aal2",
            Self::Aal3 => "nist-aal3",
        }
    }
}

/// Maps Rauthy's ACR to the NIST AAL values used by CAEP.
///
/// ACR 6 falls back to AAL2 unless the caller supplies evidence that the credential is not
/// backup-eligible. For a locally verified WebAuthn credential, pass `Some(backup_eligible)` even
/// when the BE bit is unset. `None` is reserved for unknown or non-WebAuthn evidence. For an AAL3
/// result, the caller must also apply the remaining authenticator and session checks before
/// emission.
#[must_use]
pub fn map_acr_to_nist_aal(acr: Acr, backup_eligible: Option<bool>) -> NistAal {
    match acr {
        Acr::One => NistAal::Aal1,
        Acr::Six if backup_eligible == Some(false) => NistAal::Aal3,
        Acr::Two | Acr::Three | Acr::Four | Acr::Five | Acr::Six => NistAal::Aal2,
    }
}

/// The direction of an assurance-level change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssuranceChangeDirection {
    Increase,
    Decrease,
}

/// The compliance status of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceComplianceStatus {
    #[serde(rename = "compliant")]
    Compliant,
    #[serde(rename = "not-compliant")]
    NotCompliant,
}

/// The principal type in a risk-level-change event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RiskPrincipal {
    User,
    Device,
    Session,
}

/// The risk level in a risk-level-change event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

/// The session-revoked event payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionRevokedEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
}

/// The changed claims of a `token-claims-change` event.
pub type SsfClaims = HashMap<String, serde_json::Value>;

const SSF_CLAIMS_INITIAL_CAPACITY: usize = 16;

/// Creates a claim map with capacity for the expected initial claim count.
#[must_use]
pub fn new_claims() -> SsfClaims {
    HashMap::with_capacity(SSF_CLAIMS_INITIAL_CAPACITY)
}

/// The token-claims-change event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenClaimsChangeEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    pub claims: SsfClaims,
}

/// The credential-change event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CredentialChangeEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    pub credential_type: CredentialType,
    pub change_type: CredentialChangeType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friendly_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fido2_aaguid: Option<String>,
}

/// The assurance-level-change event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssuranceLevelChangeEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    pub namespace: AssuranceNamespace,
    pub current_level: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_direction: Option<AssuranceChangeDirection>,
}

/// The device-compliance-change event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceComplianceChangeEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    pub previous_status: DeviceComplianceStatus,
    pub current_status: DeviceComplianceStatus,
}

/// The session-established event payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionEstablishedEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fp_ua: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amr: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
}

/// The session-presented event payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionPresentedEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fp_ua: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ext_id: Option<String>,
}

/// The risk-level-change event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskLevelChangeEvent {
    #[serde(flatten)]
    pub common: CaepOptionalClaims,
    pub principal: RiskPrincipal,
    pub current_level: RiskLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_level: Option<RiskLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_reason: Option<String>,
}

/// A CAEP event and its event-type URI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SsfEvent {
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/session-revoked")]
    SessionRevoked(SessionRevokedEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/token-claims-change")]
    TokenClaimsChange(TokenClaimsChangeEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/credential-change")]
    CredentialChange(CredentialChangeEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/assurance-level-change")]
    AssuranceLevelChange(AssuranceLevelChangeEvent),
    #[serde(
        rename = "https://schemas.openid.net/secevent/caep/event-type/device-compliance-change"
    )]
    DeviceComplianceChange(DeviceComplianceChangeEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/session-established")]
    SessionEstablished(SessionEstablishedEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/session-presented")]
    SessionPresented(SessionPresentedEvent),
    #[serde(rename = "https://schemas.openid.net/secevent/caep/event-type/risk-level-change")]
    RiskLevelChange(RiskLevelChangeEvent),
}

impl SsfEvent {
    fn validate(&self) -> Result<(), ErrorResponse> {
        match self {
            Self::SessionRevoked(event) => event.common.validate(),
            Self::TokenClaimsChange(event) => {
                event.common.validate()?;
                if event.claims.is_empty() {
                    return Err(ErrorResponse::bad_request(
                        "CAEP `claims` must contain at least one claim",
                    ));
                }
                Ok(())
            }
            Self::CredentialChange(event) => {
                event.common.validate()?;
                validate_opt(event.friendly_name.as_deref(), "friendly_name")?;
                validate_opt(event.fido2_aaguid.as_deref(), "fido2_aaguid")
            }
            Self::AssuranceLevelChange(event) => {
                event.common.validate()?;
                validate_nonempty(&event.current_level, "current_level")?;
                validate_opt(event.previous_level.as_deref(), "previous_level")
            }
            Self::DeviceComplianceChange(event) => event.common.validate(),
            Self::SessionEstablished(event) => {
                event.common.validate()?;
                validate_opt(event.fp_ua.as_deref(), "fp_ua")?;
                validate_opt(event.acr.as_deref(), "acr")?;
                validate_opt(event.ext_id.as_deref(), "ext_id")
            }
            Self::SessionPresented(event) => {
                event.common.validate()?;
                validate_opt(event.fp_ua.as_deref(), "fp_ua")?;
                validate_opt(event.ext_id.as_deref(), "ext_id")
            }
            Self::RiskLevelChange(event) => {
                event.common.validate()?;
                validate_opt(event.risk_reason.as_deref(), "risk_reason")
            }
        }
    }
}

/// A borrowed SET with one audience, used to serialize fan-out payloads.
#[derive(Serialize)]
pub struct SsfSetRef<'a> {
    pub iss: &'a str,
    pub jti: &'a str,
    pub iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txn: Option<&'a str>,
    pub aud: &'a str,
    pub sub_id: &'a SsfSubject,
    pub events: &'a SsfEvent,
}

impl SsfSetRef<'_> {
    /// Validates the borrowed SET profile and its CAEP event.
    ///
    /// # Errors
    ///
    /// Returns an error for empty required values or invalid subjects and events.
    pub fn validate(&self) -> Result<(), ErrorResponse> {
        validate_nonempty(self.iss, "iss")?;
        validate_nonempty(self.jti, "jti")?;
        validate_opt(self.txn, "txn")?;
        validate_nonempty(self.aud, "aud")?;
        self.sub_id.validate()?;
        self.events.validate()
    }

    /// Signs an already serialized borrowed SET with the latest JWK.
    ///
    /// # Errors
    ///
    /// Returns an error when validation, key lookup, or signing fails.
    pub async fn into_token_from_json(
        self,
        alg: JwkKeyPairAlg,
        claims_json: &str,
    ) -> Result<String, ErrorResponse> {
        self.validate()?;
        let kp = JwkKeyPair::find_latest(alg).await?;
        JwtToken::build_from_json(&kp, claims_json, JwtHeaderType::SeceventJwt)
    }
}

/// The claims of an SSF Security Event Token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SsfSet {
    pub iss: String,
    pub jti: String,
    pub iat: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txn: Option<String>,
    pub aud: SsfAudience,
    pub sub_id: SsfSubject,
    pub events: SsfEvent,
    #[serde(flatten)]
    additional: HashMap<String, serde_json::Value>,
}

impl SsfSet {
    /// Creates a SET with a fresh identifier and issuance time.
    #[must_use]
    pub fn new(
        iss: impl Into<String>,
        aud: SsfAudience,
        sub_id: SsfSubject,
        events: SsfEvent,
    ) -> Self {
        Self {
            iss: iss.into(),
            jti: new_store_id(),
            iat: Timestamp::now().as_second(),
            txn: None,
            aud,
            sub_id,
            events,
            additional: HashMap::new(),
        }
    }

    /// Validates the SSF SET profile and its event-specific claims.
    ///
    /// # Errors
    ///
    /// Returns an error for forbidden `sub` or `exp` claims, empty required values, invalid
    /// subjects, or invalid CAEP event payloads.
    pub fn validate(&self) -> Result<(), ErrorResponse> {
        for forbidden in ["sub", "exp"] {
            if self.additional.contains_key(forbidden) {
                return Err(ErrorResponse::bad_request(format!(
                    "SSF SET must not contain the `{forbidden}` claim"
                )));
            }
        }
        validate_nonempty(&self.iss, "iss")?;
        validate_nonempty(&self.jti, "jti")?;
        validate_opt(self.txn.as_deref(), "txn")?;
        self.aud.validate()?;
        self.sub_id.validate()?;
        self.events.validate()
    }

    /// Signs the SET with the latest JWK for the given algorithm.
    ///
    /// # Errors
    ///
    /// Returns an error if the SET is invalid or no suitable signing key is available.
    pub async fn into_token(self, alg: JwkKeyPairAlg) -> Result<String, ErrorResponse> {
        let kp = JwkKeyPair::find_latest(alg).await?;
        self.into_token_with_kp(&kp)
    }

    /// Signs an already serialized SET with the latest JWK.
    ///
    /// # Errors
    ///
    /// Returns an error when validation, key lookup, or signing fails.
    pub async fn into_token_from_json(
        self,
        alg: JwkKeyPairAlg,
        claims_json: &str,
    ) -> Result<String, ErrorResponse> {
        self.validate()?;
        let kp = JwkKeyPair::find_latest(alg).await?;
        JwtToken::build_from_json(&kp, claims_json, JwtHeaderType::SeceventJwt)
    }

    /// Signs the SET with the given JWK.
    ///
    /// # Errors
    ///
    /// Returns an error if the SET is invalid or signing fails.
    pub fn into_token_with_kp(self, kp: &JwkKeyPair) -> Result<String, ErrorResponse> {
        self.validate()?;
        JwtToken::build(kp, &self, JwtHeaderType::SeceventJwt)
    }

    /// Verifies a SET signature and validates its header and claims.
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed token, an invalid signature, an unexpected header, or
    /// invalid claims.
    pub fn from_str_validated(token: &str, kp: &JwkKeyPair) -> Result<Self, ErrorResponse> {
        let (header, claims) = Self::parse(token)?;
        if header.kid.as_str() != kp.kid.as_str() {
            return Err(ErrorResponse::bad_request(
                "SET `kid` does not match the validation key",
            ));
        }
        if !kp.typ.is_compatible_with(&header.alg) {
            return Err(ErrorResponse::bad_request(
                "SET `alg` does not match the validation key",
            ));
        }
        let mut buf = Vec::new();
        kp.verify_token(token, &mut buf)?;
        claims.validate()?;
        Ok(claims)
    }

    fn parse(token: &str) -> Result<(SsfHeader, Self), ErrorResponse> {
        let mut split = token.split('.');
        let (Some(header), Some(claims), Some(signature), None) =
            (split.next(), split.next(), split.next(), split.next())
        else {
            return Err(ErrorResponse::bad_request("Invalid SET token format"));
        };
        if signature.is_empty() {
            return Err(ErrorResponse::bad_request("SET signature is empty"));
        }

        let mut buf = Vec::with_capacity(256);
        base64_url_no_pad_decode_buf(header, &mut buf)?;
        let header = serde_json::from_slice::<SsfHeader>(&buf)?;
        if header.typ != JwtHeaderType::SeceventJwt.as_str() {
            return Err(ErrorResponse::bad_request("Invalid SET header `typ`"));
        }
        if header.kid.is_empty() {
            return Err(ErrorResponse::bad_request("SET header `kid` is empty"));
        }

        buf.clear();
        base64_url_no_pad_decode_buf(claims, &mut buf)?;
        let claims = serde_json::from_slice(&buf)?;
        Ok((header, claims))
    }
}

#[derive(Debug, Deserialize)]
struct SsfHeader {
    alg: JwkKeyPairAlg,
    kid: String,
    typ: String,
}

fn validate_nonempty(value: &str, field: &str) -> Result<(), ErrorResponse> {
    if value.is_empty() {
        return Err(ErrorResponse::bad_request(format!(
            "SSF claim `{field}` must not be empty"
        )));
    }
    Ok(())
}

fn validate_opt(value: Option<&str>, field: &str) -> Result<(), ErrorResponse> {
    if let Some(value) = value {
        validate_nonempty(value, field)?;
    }
    Ok(())
}

fn validate_reason(reason: Option<&LocalizedReason>, field: &str) -> Result<(), ErrorResponse> {
    if let Some(reason) = reason
        && (reason.is_empty()
            || reason.iter().any(|(language, message)| {
                LanguageTag::parse(language).is_err() || message.is_empty()
            }))
    {
        return Err(ErrorResponse::bad_request(format!(
            "CAEP `{field}` must contain valid BCP47 language tags and non-empty messages"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rauthy_common::utils::base64_url_no_pad_decode_buf;
    use serde_json::{Value, json};

    const EVENT_SESSION_REVOKED: &str =
        "https://schemas.openid.net/secevent/caep/event-type/session-revoked";
    const EVENT_TOKEN_CLAIMS_CHANGE: &str =
        "https://schemas.openid.net/secevent/caep/event-type/token-claims-change";
    const EVENT_CREDENTIAL_CHANGE: &str =
        "https://schemas.openid.net/secevent/caep/event-type/credential-change";
    const EVENT_ASSURANCE_LEVEL_CHANGE: &str =
        "https://schemas.openid.net/secevent/caep/event-type/assurance-level-change";
    const EVENT_DEVICE_COMPLIANCE_CHANGE: &str =
        "https://schemas.openid.net/secevent/caep/event-type/device-compliance-change";
    const EVENT_SESSION_ESTABLISHED: &str =
        "https://schemas.openid.net/secevent/caep/event-type/session-established";
    const EVENT_SESSION_PRESENTED: &str =
        "https://schemas.openid.net/secevent/caep/event-type/session-presented";
    const EVENT_RISK_LEVEL_CHANGE: &str =
        "https://schemas.openid.net/secevent/caep/event-type/risk-level-change";

    fn key_pair() -> JwkKeyPair {
        let kp = ed25519_compact::KeyPair::generate();
        JwkKeyPair {
            kid: "test-kid".to_string(),
            typ: JwkKeyPairAlg::EdDSA,
            bytes: kp.sk.to_der(),
        }
    }

    fn subject() -> SsfSubject {
        SsfSubject::Simple(SsfSubjectIdentifier::IssSub {
            iss: "https://idp.example.com".into(),
            sub: "user-1".to_string(),
        })
    }

    fn session_revoked() -> SsfEvent {
        SsfEvent::SessionRevoked(SessionRevokedEvent::default())
    }

    fn set() -> SsfSet {
        let mut set = SsfSet::new(
            "https://idp.example.com",
            SsfAudience::single("client-1"),
            subject(),
            session_revoked(),
        );
        set.jti = "set-1".to_string();
        set.iat = 1_700_000_000;
        set.txn = Some("txn-1".to_string());
        set
    }

    #[test]
    fn set_token_has_ssf_shape_and_validates() -> Result<(), ErrorResponse> {
        let kp = key_pair();
        let token = set().into_token_with_kp(&kp)?;
        let validated = SsfSet::from_str_validated(&token, &kp)?;
        assert_eq!(validated.jti, "set-1");

        let mut buf = Vec::new();
        base64_url_no_pad_decode_buf(token.split('.').next().expect("SET header"), &mut buf)?;
        let header: Value = serde_json::from_slice(&buf)?;
        assert_eq!(header["typ"], "secevent+jwt");

        let claims = serde_json::to_value(validated)?;
        assert!(claims.get("sub").is_none(), "{claims}");
        assert!(claims.get("exp").is_none(), "{claims}");
        assert_eq!(claims["sub_id"]["format"], "iss_sub");
        assert_eq!(claims["txn"], "txn-1");
        assert!(claims["events"].get(EVENT_SESSION_REVOKED).is_some());
        Ok(())
    }

    #[test]
    fn borrowed_set_validates_and_signs_existing_json() -> Result<(), ErrorResponse> {
        let set = set();
        let payload = serde_json::to_string(&set)?;
        let SsfAudience::Single(audience) = &set.aud else {
            panic!("test SET must have a single audience");
        };
        let set_ref = SsfSetRef {
            iss: &set.iss,
            jti: &set.jti,
            iat: set.iat,
            txn: set.txn.as_deref(),
            aud: audience,
            sub_id: &set.sub_id,
            events: &set.events,
        };
        set_ref.validate()?;

        let kp = key_pair();
        let token = JwtToken::build_from_json(&kp, &payload, JwtHeaderType::SeceventJwt)?;
        assert_eq!(SsfSet::from_str_validated(&token, &kp)?, set);
        Ok(())
    }

    #[test]
    fn set_validation_checks_the_key_id() -> Result<(), ErrorResponse> {
        let kp = key_pair();
        let token = set().into_token_with_kp(&kp)?;
        let mut other = kp;
        other.kid = "other-kid".to_string();
        assert!(SsfSet::from_str_validated(&token, &other).is_err());
        Ok(())
    }

    #[test]
    fn set_validation_rejects_forbidden_claims() -> Result<(), ErrorResponse> {
        for forbidden in ["sub", "exp"] {
            let mut value = serde_json::to_value(set())?;
            value[forbidden] = json!("forbidden");
            let claims: SsfSet = serde_json::from_value(value)?;
            assert!(claims.validate().is_err(), "{forbidden} must be rejected");
        }
        Ok(())
    }

    #[test]
    fn subject_formats_round_trip() -> Result<(), ErrorResponse> {
        let subjects = vec![
            SsfSubject::Simple(SsfSubjectIdentifier::Account {
                uri: "acct:user@example.com".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::Email {
                email: "user@example.com".to_string(),
            }),
            subject(),
            SsfSubject::Simple(SsfSubjectIdentifier::Opaque {
                id: "opaque-id".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::PhoneNumber {
                phone_number: "+12065550100".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::Did {
                url: "did:example:123456".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::Uri {
                uri: "https://user.example.com/".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::Aliases {
                identifiers: vec![
                    SsfSubjectIdentifier::Email {
                        email: "user@example.com".to_string(),
                    },
                    SsfSubjectIdentifier::PhoneNumber {
                        phone_number: "+12065550100".to_string(),
                    },
                ],
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::JwtId {
                iss: "https://idp.example.com".to_string(),
                jti: "token-1".to_string(),
            }),
            SsfSubject::Simple(SsfSubjectIdentifier::IpAddresses {
                ip_addresses: vec!["192.0.2.1".to_string(), "2001:db8::1".to_string()],
            }),
            SsfSubject::Complex(SsfComplexSubject {
                format: SsfComplexSubjectFormat::Complex,
                user: Some(SsfSubjectIdentifier::IssSub {
                    iss: "https://idp.example.com".into(),
                    sub: "user-1".to_string(),
                }),
                device: Some(SsfSubjectIdentifier::Opaque {
                    id: "device-1".to_string(),
                }),
                session: None,
                application: None,
            }),
        ];

        for subject in subjects {
            subject.validate()?;
            let value = serde_json::to_value(&subject)?;
            let decoded: SsfSubject = serde_json::from_value(value)?;
            assert_eq!(decoded, subject);
        }
        Ok(())
    }

    #[test]
    fn subject_matching_uses_exact_simple_and_wildcard_complex_rules() {
        let simple = subject();
        assert!(simple.is_match(&simple));
        let other = SsfSubject::Simple(SsfSubjectIdentifier::IssSub {
            iss: "https://idp.example.com".into(),
            sub: "user-2".to_string(),
        });
        assert!(!simple.is_match(&other));

        let user = SsfSubjectIdentifier::IssSub {
            iss: "https://idp.example.com".into(),
            sub: "user-1".to_string(),
        };
        let device = SsfSubjectIdentifier::Opaque {
            id: "device-1".to_string(),
        };
        let left = SsfSubject::Complex(SsfComplexSubject {
            format: SsfComplexSubjectFormat::Complex,
            user: Some(user.clone()),
            device: None,
            session: None,
            application: None,
        });
        let right = SsfSubject::Complex(SsfComplexSubject {
            format: SsfComplexSubjectFormat::Complex,
            user: Some(user),
            device: Some(device),
            session: None,
            application: None,
        });
        assert!(left.is_match(&right));

        let different_user = SsfSubject::Complex(SsfComplexSubject {
            format: SsfComplexSubjectFormat::Complex,
            user: Some(SsfSubjectIdentifier::Opaque {
                id: "user-2".to_string(),
            }),
            device: None,
            session: None,
            application: None,
        });
        assert!(!left.is_match(&different_user));
        assert!(!left.is_match(&simple));
    }

    #[test]
    fn subject_validation_rejects_invalid_identifiers() {
        let empty_aliases = SsfSubject::Simple(SsfSubjectIdentifier::Aliases {
            identifiers: Vec::new(),
        });
        assert!(empty_aliases.validate().is_err());

        let nested_aliases = SsfSubject::Simple(SsfSubjectIdentifier::Aliases {
            identifiers: vec![SsfSubjectIdentifier::Aliases {
                identifiers: vec![SsfSubjectIdentifier::Opaque {
                    id: "id".to_string(),
                }],
            }],
        });
        assert!(nested_aliases.validate().is_err());

        let invalid_ip = SsfSubject::Simple(SsfSubjectIdentifier::IpAddresses {
            ip_addresses: vec!["not-an-ip".to_string()],
        });
        assert!(invalid_ip.validate().is_err());

        let empty_complex = SsfSubject::Complex(SsfComplexSubject {
            format: SsfComplexSubjectFormat::Complex,
            user: None,
            device: None,
            session: None,
            application: None,
        });
        assert!(empty_complex.validate().is_err());
    }

    #[test]
    fn acr_mapping_guards_aal3() {
        assert_eq!(map_acr_to_nist_aal(Acr::One, None), NistAal::Aal1);
        for acr in [Acr::Two, Acr::Three, Acr::Four, Acr::Five] {
            assert_eq!(map_acr_to_nist_aal(acr, None), NistAal::Aal2, "ACR {acr:?}");
        }
        assert_eq!(map_acr_to_nist_aal(Acr::Six, Some(false)), NistAal::Aal3);
        for backup_eligible in [Some(true), None] {
            assert_eq!(
                map_acr_to_nist_aal(Acr::Six, backup_eligible),
                NistAal::Aal2,
                "backup eligibility {backup_eligible:?}"
            );
        }
    }

    #[test]
    fn nist_aal_wire_values_round_trip() -> Result<(), ErrorResponse> {
        for (level, expected) in [
            (NistAal::Aal1, "nist-aal1"),
            (NistAal::Aal2, "nist-aal2"),
            (NistAal::Aal3, "nist-aal3"),
        ] {
            assert_eq!(level.as_str(), expected);
            let decoded: NistAal = serde_json::from_value(json!(expected))?;
            assert_eq!(decoded, level);
        }
        Ok(())
    }

    #[test]
    fn all_caep_events_round_trip() -> Result<(), ErrorResponse> {
        let common = CaepOptionalClaims {
            event_timestamp: Some(1_700_000_000),
            initiating_entity: Some(InitiatingEntity::User),
            reason_admin: Some(HashMap::from_iter([(
                "en".to_string(),
                "admin".to_string(),
            )])),
            reason_user: None,
        };
        let events = vec![
            SsfEvent::SessionRevoked(SessionRevokedEvent {
                common: common.clone(),
            }),
            SsfEvent::TokenClaimsChange(TokenClaimsChangeEvent {
                common: common.clone(),
                claims: HashMap::from_iter([("role".to_string(), json!("admin"))]),
            }),
            SsfEvent::CredentialChange(CredentialChangeEvent {
                common: common.clone(),
                credential_type: CredentialType::Fido2Roaming,
                change_type: CredentialChangeType::Create,
                friendly_name: Some("USB authenticator".to_string()),
                fido2_aaguid: Some("accced6a-63f5-490a-9eea-e59bc1896cfc".to_string()),
            }),
            SsfEvent::AssuranceLevelChange(AssuranceLevelChangeEvent {
                common: common.clone(),
                namespace: AssuranceNamespace::NistAal,
                current_level: "nist-aal2".to_string(),
                previous_level: Some("nist-aal1".to_string()),
                change_direction: Some(AssuranceChangeDirection::Increase),
            }),
            SsfEvent::DeviceComplianceChange(DeviceComplianceChangeEvent {
                common: common.clone(),
                previous_status: DeviceComplianceStatus::Compliant,
                current_status: DeviceComplianceStatus::NotCompliant,
            }),
            SsfEvent::SessionEstablished(SessionEstablishedEvent {
                common: common.clone(),
                fp_ua: Some("fingerprint".to_string()),
                acr: Some("AAL2".to_string()),
                amr: Some(vec!["otp".to_string()]),
                ext_id: Some("external-session".to_string()),
            }),
            SsfEvent::SessionPresented(SessionPresentedEvent {
                common: common.clone(),
                fp_ua: Some("fingerprint".to_string()),
                ext_id: Some("external-session".to_string()),
            }),
            SsfEvent::RiskLevelChange(RiskLevelChangeEvent {
                common,
                principal: RiskPrincipal::User,
                current_level: RiskLevel::Low,
                previous_level: Some(RiskLevel::High),
                risk_reason: Some("PASSWORD_FOUND_IN_DATA_BREACH".to_string()),
            }),
        ];
        let expected_uris = [
            EVENT_SESSION_REVOKED,
            EVENT_TOKEN_CLAIMS_CHANGE,
            EVENT_CREDENTIAL_CHANGE,
            EVENT_ASSURANCE_LEVEL_CHANGE,
            EVENT_DEVICE_COMPLIANCE_CHANGE,
            EVENT_SESSION_ESTABLISHED,
            EVENT_SESSION_PRESENTED,
            EVENT_RISK_LEVEL_CHANGE,
        ];

        for (event, uri) in events.into_iter().zip(expected_uris) {
            let value = serde_json::to_value(&event)?;
            assert!(value.get(uri).is_some(), "{value}");
            let decoded: SsfEvent = serde_json::from_value(value)?;
            assert_eq!(decoded, event);
        }
        Ok(())
    }

    #[test]
    fn caep_reason_claims_are_validated() {
        for reason in [
            HashMap::from_iter([("en".to_string(), String::new())]),
            HashMap::from_iter([("not a tag!!".to_string(), "message".to_string())]),
        ] {
            let mut set = set();
            set.events = SsfEvent::SessionRevoked(SessionRevokedEvent {
                common: CaepOptionalClaims {
                    reason_admin: Some(reason),
                    ..CaepOptionalClaims::default()
                },
            });
            assert!(set.validate().is_err());
        }
    }

    #[test]
    fn caep_required_claims_are_validated() -> Result<(), ErrorResponse> {
        let event = SsfEvent::TokenClaimsChange(TokenClaimsChangeEvent {
            common: CaepOptionalClaims::default(),
            claims: HashMap::new(),
        });
        let mut set = set();
        set.events = event;
        assert!(set.validate().is_err());

        let event = SsfEvent::CredentialChange(CredentialChangeEvent {
            common: CaepOptionalClaims::default(),
            credential_type: CredentialType::X509,
            change_type: CredentialChangeType::Update,
            friendly_name: None,
            fido2_aaguid: None,
        });
        let value = serde_json::to_value(event)?;
        assert!(value.get("x509_issuer").is_none());
        assert!(value.get("x509_serial").is_none());
        Ok(())
    }
}
