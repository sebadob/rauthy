use super::{SsfActor, SsfEventTarget};
use jiff::Timestamp;
use rauthy_data::acr::Acr;
use rauthy_data::database::{Cache, DB};
use rauthy_data::entity::one_time_password::OneTimePassword;
use rauthy_data::entity::sessions::{Session, SessionState};
use rauthy_data::entity::users::{User, UserMembershipChange};
use rauthy_data::entity::users_values::UserValues;
use rauthy_data::entity::webauthn::passkey::PasskeyEntity;
use rauthy_data::fido_mds::masks::AttachmentHint;
use rauthy_data::fido_mds::mds_entry::MdsEntrySimple;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::AddressClaim;
use rauthy_jwt::ssf::{
    AssuranceChangeDirection, AssuranceLevelChangeEvent, AssuranceNamespace, CaepOptionalClaims,
    CredentialChangeEvent, CredentialChangeType, CredentialType, SessionEstablishedEvent,
    SessionPresentedEvent, SessionRevokedEvent, SsfClaims, SsfEvent, TokenClaimsChangeEvent,
    map_acr_to_nist_aal, new_claims,
};
use serde_json::Value;
use std::cmp::Ordering;
use tracing::{error, warn};

const SESSION_EVENT_CACHE_PREFIX: &str = "ssf_ev_";
const SESSION_EVENT_THROTTLE_SECS: i64 = 10;

/// ACR and the backup-eligibility evidence used for its CAEP assurance mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsfAssuranceLevel {
    pub acr: Acr,
    pub backup_eligible: Option<bool>,
}

impl SsfAssuranceLevel {
    /// Finds the assurance level and conservative backup evidence for a user.
    ///
    /// # Errors
    ///
    /// Returns an error when the user's passkeys cannot be loaded.
    pub async fn find_for_user(user: &User, acr: Acr) -> Result<Self, ErrorResponse> {
        let passkeys = if acr == Acr::Six {
            PasskeyEntity::find_for_user(&user.id).await?
        } else {
            Vec::new()
        };
        Ok(Self::from_passkeys(acr, &passkeys))
    }

    #[must_use]
    pub(crate) fn from_passkeys(acr: Acr, passkeys: &[PasskeyEntity]) -> Self {
        let backup_eligible = if acr == Acr::Six {
            let mut evidence = None;
            let mut has_evidence = false;
            for passkey in passkeys {
                let current = passkey.backup_eligible();
                if !has_evidence {
                    evidence = Some(current);
                    has_evidence = true;
                } else if evidence != Some(current) {
                    evidence = None;
                    break;
                }
            }
            if has_evidence { evidence } else { None }
        } else {
            None
        };
        Self {
            acr,
            backup_eligible,
        }
    }
}

impl SsfActor {
    /// Emits an event for a user without a more specific session subject.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    async fn emit_user(user_id: String, event: SsfEvent) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::emit(SsfEventTarget::User { user_id }, event).await
    }

    /// Emits an event for one user session.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    async fn emit_session(
        user_id: String,
        session_id: String,
        event: SsfEvent,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::emit(
            SsfEventTarget::Session {
                user_id,
                session_id,
            },
            event,
        )
        .await
    }

    /// Emits `session-revoked` for all sessions of a user or for one explicit session.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn session_revoked(
        user_id: String,
        session_id: Option<String>,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        let event = Self::session_revoked_event();
        match session_id {
            Some(session_id) => Self::emit_session(user_id, session_id, event).await,
            None => Self::emit_user(user_id, event).await,
        }
    }

    /// Emits `session-revoked` for the sessions associated with one device.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn session_revoked_for_device(
        user_id: String,
        device_id: String,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::emit(
            SsfEventTarget::Device { user_id, device_id },
            Self::session_revoked_event(),
        )
        .await
    }

    /// Emits `token-claims-change` with the new values of the changed claims.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn token_claims_change(
        user_id: String,
        claims: SsfClaims,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() || claims.is_empty() {
            return Ok(());
        }
        let event = SsfEvent::TokenClaimsChange(TokenClaimsChangeEvent {
            common: CaepOptionalClaims {
                event_timestamp: Some(Timestamp::now().as_second()),
                ..Default::default()
            },
            claims,
        });
        Self::emit_user(user_id, event).await
    }

    /// Emits the token-claim and session changes caused by a user update.
    ///
    /// # Errors
    ///
    /// Returns an error when claim serialization, event persistence, or local actor notification
    /// fails.
    pub async fn user_updated(
        previous: &User,
        current: &User,
        previous_values: Option<&UserValues>,
        current_values: Option<&UserValues>,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        let mut claims = new_claims();
        push_claim(&mut claims, "email", &previous.email, current.email.clone());
        push_claim(
            &mut claims,
            "name",
            &name_claim(previous),
            name_claim(current),
        );
        push_claim(
            &mut claims,
            "given_name",
            &previous.given_name,
            current.given_name.clone(),
        );
        push_claim(
            &mut claims,
            "family_name",
            &previous.family_name,
            current.family_name.clone(),
        );
        push_str_claim(
            &mut claims,
            "locale",
            previous.language.as_str(),
            current.language.as_str(),
        );
        push_claim(
            &mut claims,
            "email_verified",
            &previous.email_verified,
            current.email_verified,
        );
        push_iter_claim(
            &mut claims,
            "roles",
            roles_claim_values(previous),
            roles_claim_values(current),
        );
        push_iter_claim(
            &mut claims,
            "groups",
            groups_claim_values(previous),
            groups_claim_values(current),
        );
        if previous.picture_id != current.picture_id {
            claims.insert(
                "picture".to_string(),
                current.picture_uri().map_or(Value::Null, Value::String),
            );
        }

        let previous_address = address_claim(previous, previous_values)?;
        let current_address = address_claim(current, current_values)?;
        push_claim(&mut claims, "address", &previous_address, current_address);
        push_opt_str_claim(
            &mut claims,
            "birthdate",
            previous_values.and_then(|values| values.birthdate.as_deref()),
            current_values.and_then(|values| values.birthdate.as_deref()),
        );
        push_opt_str_claim(
            &mut claims,
            "phone_number",
            previous_values.and_then(|values| values.phone.as_deref()),
            current_values.and_then(|values| values.phone.as_deref()),
        );
        push_opt_str_claim(
            &mut claims,
            "preferred_username",
            preferred_username_claim(previous, previous_values),
            preferred_username_claim(current, current_values),
        );
        push_opt_str_claim(
            &mut claims,
            "zoneinfo",
            previous_values.and_then(|values| values.tz.as_deref()),
            current_values.and_then(|values| values.tz.as_deref()),
        );

        if !claims.is_empty() {
            Self::token_claims_change(current.id.clone(), claims).await?;
        }

        let now = Timestamp::now().as_second();
        let should_revoke = previous.email != current.email
            || (previous.enabled && !current.enabled)
            || (previous.is_admin() && !current.is_admin())
            || (previous.user_expires != current.user_expires
                && current.user_expires.is_some_and(|expiry| expiry <= now));
        if should_revoke {
            Self::session_revoked(current.id.clone(), None).await?;
        }
        Ok(())
    }

    /// Emits token-claims-change for users affected by a group rename or deletion.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn group_membership_changes(
        membership_changes: Vec<UserMembershipChange>,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        for change in membership_changes {
            let UserMembershipChange { previous, current } = change;
            if previous.groups == current.groups {
                continue;
            }
            let mut claims = new_claims();
            claims.insert("groups".to_string(), Value::from(current.groups));
            if let Err(err) = Self::token_claims_change(current.id, claims).await {
                error!(
                    ?err,
                    "Could not emit SSF token-claims-change for group membership"
                );
            }
        }
        Ok(())
    }

    /// Emits token-claims-change and session revocation for affected role members.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn role_membership_changes(
        membership_changes: Vec<UserMembershipChange>,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        for change in membership_changes {
            let UserMembershipChange { previous, current } = change;
            let roles_changed = previous.roles != current.roles;
            let should_revoke = previous.is_admin && !current.is_admin;
            if roles_changed {
                let mut claims = new_claims();
                claims.insert("roles".to_string(), Value::from(current.roles));
                if should_revoke {
                    let token_user_id = current.id.clone();
                    if let Err(err) = Self::token_claims_change(token_user_id, claims).await {
                        error!(
                            ?err,
                            "Could not emit SSF token-claims-change for role membership"
                        );
                    }
                    if let Err(err) = Self::session_revoked(current.id, None).await {
                        error!(
                            ?err,
                            "Could not emit SSF session-revoked for admin role removal"
                        );
                    }
                } else if let Err(err) = Self::token_claims_change(current.id, claims).await {
                    error!(
                        ?err,
                        "Could not emit SSF token-claims-change for role membership"
                    );
                }
            } else if should_revoke && let Err(err) = Self::session_revoked(current.id, None).await
            {
                error!(
                    ?err,
                    "Could not emit SSF session-revoked for admin role removal"
                );
            }
        }
        Ok(())
    }

    /// Emits assurance and session events after an OTP or WebAuthn login ceremony.
    ///
    /// # Errors
    ///
    /// Returns an error when the user or session cannot be loaded, or when the session has no ACR
    /// during an assurance transition.
    pub async fn mfa_login_events(
        previous_session: Option<Session>,
        user_id: String,
        session_id: String,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        let previous_acr = previous_session.as_ref().and_then(Session::acr);
        let is_new_session = previous_session
            .as_ref()
            .is_some_and(|session| session.state == SessionState::Init);
        if previous_acr.is_none()
            && (!is_new_session || !RauthyConfig::get().vars.ssf.session_events)
        {
            return Ok(());
        }

        let user = User::find(user_id).await?;
        let session = Session::find(session_id).await?;
        if let Some(previous_acr) = previous_acr {
            let current_acr = session.acr().ok_or_else(|| {
                ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Authenticated session {} has no ACR", session.id),
                )
            })?;
            let passkeys = if previous_acr == Acr::Six || current_acr == Acr::Six {
                PasskeyEntity::find_for_user(&user.id).await?
            } else {
                Vec::new()
            };
            let previous = SsfAssuranceLevel::from_passkeys(previous_acr, &passkeys);
            let current = SsfAssuranceLevel::from_passkeys(current_acr, &passkeys);
            if let Err(err) =
                Self::assurance_level_change(user.id.clone(), Some(previous), current).await
            {
                error!(
                    ?err,
                    "Could not emit SSF assurance-level-change after MFA login"
                );
            }
        }
        if is_new_session && let Err(err) = Self::session_established(&user, &session).await {
            error!(
                ?err,
                "Could not emit SSF session-established after MFA login"
            );
        }
        Ok(())
    }

    /// Emits `credential-change` with the supplied credential details.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn credential_change(
        user_id: String,
        mut event: CredentialChangeEvent,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        event
            .common
            .event_timestamp
            .get_or_insert_with(|| Timestamp::now().as_second());
        Self::emit_user(user_id, SsfEvent::CredentialChange(event)).await
    }

    /// Emits `credential-change` for an app-based OTP credential.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn otp_credential_change(
        otp: &OneTimePassword,
        change_type: CredentialChangeType,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::credential_change(
            otp.user_id.clone(),
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type: CredentialType::App,
                change_type,
                friendly_name: otp.name.clone(),
                fido2_aaguid: None,
            },
        )
        .await
    }

    /// Emits `credential-change` for a passkey with MDS-backed credential metadata.
    ///
    /// Unknown or mixed attachment hints are skipped because they do not identify a single CAEP
    /// credential type.
    ///
    /// # Errors
    ///
    /// Returns an error when MDS lookup, event persistence, or local actor notification fails.
    pub async fn passkey_credential_change(
        passkey: &PasskeyEntity,
        change_type: CredentialChangeType,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        let Some(credential_type) = find_passkey_credential_type(passkey).await? else {
            warn!(
                user_id = passkey.user_id,
                passkey = passkey.name,
                "Skipping SSF passkey credential event with unknown attachment type"
            );
            return Ok(());
        };
        Self::credential_change(
            passkey.user_id.clone(),
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type,
                change_type,
                friendly_name: Some(passkey.name.clone()),
                fido2_aaguid: passkey.aaguid_string(),
            },
        )
        .await
    }

    /// Emits `assurance-level-change` when the ACR or its mapped assurance level changes.
    ///
    /// # Errors
    ///
    /// Returns an error when event persistence or local actor notification fails.
    pub async fn assurance_level_change(
        user_id: String,
        previous: Option<SsfAssuranceLevel>,
        current: SsfAssuranceLevel,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        let Some(event) = build_assurance_level_change(previous, current) else {
            return Ok(());
        };
        Self::emit_user(user_id, SsfEvent::AssuranceLevelChange(event)).await
    }

    /// Emits `session-established` after a session has been authenticated.
    ///
    /// This event is globally opt-in and shares the per-user 10-second session-event window with
    /// `session-presented`.
    ///
    /// # Errors
    ///
    /// Returns an error when the session has no assurance level, the cache claim fails, or event
    /// persistence or local actor notification fails.
    pub async fn session_established(user: &User, session: &Session) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() || !RauthyConfig::get().vars.ssf.session_events {
            return Ok(());
        }
        let acr = session.acr().ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("Authenticated session {} has no ACR", session.id),
            )
        })?;
        Self::session_established_with_target(
            user,
            SsfEventTarget::Session {
                user_id: user.id.clone(),
                session_id: session.id.clone(),
            },
            Some(acr),
            Some(session.id.clone()),
        )
        .await
    }

    /// Emits `session-established` for an authentication flow without a session entity.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache claim fails, or event persistence or local actor
    /// notification fails.
    pub(crate) async fn session_established_for_user(
        user: &User,
        acr: Acr,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::session_established_with_target(
            user,
            SsfEventTarget::User {
                user_id: user.id.clone(),
            },
            Some(acr),
            None,
        )
        .await
    }

    /// Emits `session-established` for a device-code flow.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache claim fails, or event persistence or local actor
    /// notification fails.
    pub(crate) async fn session_established_for_device(
        user: &User,
        device_id: String,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() {
            return Ok(());
        }
        Self::session_established_with_target(
            user,
            SsfEventTarget::Device {
                user_id: user.id.clone(),
                device_id: device_id.clone(),
            },
            None,
            Some(device_id),
        )
        .await
    }

    /// Emits `session-presented` at a deliberate session observation point.
    ///
    /// This event is globally opt-in and shares the per-user 10-second session-event window with
    /// `session-established`.
    ///
    /// # Errors
    ///
    /// Returns an error when the cache claim fails, or event persistence or local actor
    /// notification fails.
    pub async fn session_presented(user: &User, session: &Session) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() || !RauthyConfig::get().vars.ssf.session_events {
            return Ok(());
        }
        if !Self::claim_session_event(&user.id).await? {
            return Ok(());
        }
        let event = SsfEvent::SessionPresented(SessionPresentedEvent {
            common: CaepOptionalClaims {
                event_timestamp: Some(Timestamp::now().as_second()),
                ..Default::default()
            },
            fp_ua: None,
            ext_id: Some(session.id.clone()),
        });
        Self::emit_session(user.id.clone(), session.id.clone(), event).await
    }

    /// Emits `session-presented` when a session ID is available from a validated token.
    ///
    /// # Errors
    ///
    /// Returns an error when the session cannot be loaded, the cache claim fails, or event
    /// persistence or local actor notification fails.
    pub(crate) async fn session_presented_by_id(
        user: &User,
        session_id: String,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() || !RauthyConfig::get().vars.ssf.session_events {
            return Ok(());
        }
        match Session::find(session_id).await {
            Ok(session) => {
                let is_same_user = session.user_id.as_deref() == Some(user.id.as_str());
                debug_assert!(
                    is_same_user,
                    "SSF session user mismatch: session {}, token user {}",
                    session.id, user.id
                );
                if is_same_user {
                    Self::session_presented(user, &session).await
                } else {
                    Ok(())
                }
            }
            Err(err) if err.error == ErrorResponseType::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    async fn session_established_with_target(
        user: &User,
        target: SsfEventTarget,
        acr: Option<Acr>,
        ext_id: Option<String>,
    ) -> Result<(), ErrorResponse> {
        if !SsfActor::is_active() || !RauthyConfig::get().vars.ssf.session_events {
            return Ok(());
        }
        if !Self::claim_session_event(&user.id).await? {
            return Ok(());
        }
        let event = SsfEvent::SessionEstablished(build_session_established_event(acr, ext_id));
        Self::emit(target, event).await
    }

    fn session_revoked_event() -> SsfEvent {
        SsfEvent::SessionRevoked(SessionRevokedEvent {
            common: CaepOptionalClaims {
                event_timestamp: Some(Timestamp::now().as_second()),
                ..Default::default()
            },
        })
    }

    async fn claim_session_event(user_id: &str) -> Result<bool, ErrorResponse> {
        let key = format!("{SESSION_EVENT_CACHE_PREFIX}{user_id}");
        let client = DB::hql();
        Ok(!(client.get_bytes(Cache::Session, &key).await?.is_some()
            || client
                .replace_bytes(
                    Cache::Session,
                    &key,
                    Vec::default(),
                    Some(SESSION_EVENT_THROTTLE_SECS),
                )
                .await?
                .is_some()))
    }
}

fn build_assurance_level_change(
    previous: Option<SsfAssuranceLevel>,
    current: SsfAssuranceLevel,
) -> Option<AssuranceLevelChangeEvent> {
    let current_level = map_acr_to_nist_aal(current.acr, current.backup_eligible);
    let previous_level =
        previous.map(|level| map_acr_to_nist_aal(level.acr, level.backup_eligible));
    let acr_changed = previous.is_some_and(|level| level.acr != current.acr);
    let level_changed = previous_level != Some(current_level);
    if !acr_changed && !level_changed {
        return None;
    }
    let change_direction = previous.and_then(|level| match level.acr.cmp(&current.acr) {
        Ordering::Less => Some(AssuranceChangeDirection::Increase),
        Ordering::Greater => Some(AssuranceChangeDirection::Decrease),
        Ordering::Equal => None,
    });
    Some(AssuranceLevelChangeEvent {
        common: CaepOptionalClaims {
            event_timestamp: Some(Timestamp::now().as_second()),
            ..Default::default()
        },
        namespace: AssuranceNamespace::NistAal,
        current_level: current_level.as_str().to_string(),
        previous_level: previous_level.map(|level| level.as_str().to_string()),
        change_direction,
    })
}

fn build_session_established_event(
    acr: Option<Acr>,
    ext_id: Option<String>,
) -> SessionEstablishedEvent {
    SessionEstablishedEvent {
        common: CaepOptionalClaims {
            event_timestamp: Some(Timestamp::now().as_second()),
            ..Default::default()
        },
        fp_ua: None,
        acr: acr.map(|acr| acr.as_u8().to_string()),
        amr: acr.map(|acr| acr.amr().iter().map(|value| (*value).to_string()).collect()),
        ext_id,
    }
}

fn push_claim<T>(claims: &mut SsfClaims, name: &str, previous: &T, current: T)
where
    T: PartialEq + Into<Value>,
{
    if previous != &current {
        claims.insert(name.to_string(), current.into());
    }
}

fn push_str_claim(claims: &mut SsfClaims, name: &str, previous: &str, current: &str) {
    if previous != current {
        claims.insert(name.to_string(), Value::String(current.to_string()));
    }
}

fn push_opt_str_claim(
    claims: &mut SsfClaims,
    name: &str,
    previous: Option<&str>,
    current: Option<&str>,
) {
    if previous != current {
        claims.insert(
            name.to_string(),
            current.map_or(Value::Null, |value| Value::String(value.to_string())),
        );
    }
}

fn push_iter_claim<'a, 'b, I, J>(claims: &mut SsfClaims, name: &str, previous: I, current: J)
where
    I: Iterator<Item = &'a str> + Clone,
    J: Iterator<Item = &'b str> + Clone,
{
    if previous.eq(current.clone()) {
        return;
    }
    let values = current
        .map(|value| Value::String(value.to_string()))
        .collect();
    claims.insert(name.to_string(), Value::Array(values));
}

fn roles_claim_values(user: &User) -> impl Iterator<Item = &str> + Clone + '_ {
    let roles = user.roles.as_str();
    roles
        .split(',')
        .filter(move |_| !roles.is_empty())
        .map(str::trim)
}

fn groups_claim_values(user: &User) -> impl Iterator<Item = &str> + Clone + '_ {
    user.groups
        .as_deref()
        .into_iter()
        .flat_map(|groups| groups.split(','))
}

fn name_claim(user: &User) -> Option<String> {
    let name = user.full_name();
    if name.is_empty() { None } else { Some(name) }
}

fn preferred_username_claim<'a>(user: &'a User, values: Option<&'a UserValues>) -> Option<&'a str> {
    if let Some(username) = values.and_then(|values| values.preferred_username.as_deref()) {
        Some(username)
    } else if RauthyConfig::get()
        .vars
        .user_values
        .preferred_username
        .email_fallback
    {
        Some(user.email.as_str())
    } else {
        None
    }
}

fn address_claim(user: &User, values: Option<&UserValues>) -> Result<Value, ErrorResponse> {
    let Some(values) = values else {
        return Ok(Value::Null);
    };
    let Some(claim) = AddressClaim::try_build(user, values) else {
        return Ok(Value::Null);
    };
    Ok(serde_json::to_value(claim)?)
}

async fn find_passkey_credential_type(
    passkey: &PasskeyEntity,
) -> Result<Option<CredentialType>, ErrorResponse> {
    let Some(aaguid) = passkey.aaguid.as_deref() else {
        return Ok(None);
    };
    let entry = match MdsEntrySimple::find(aaguid).await {
        Ok(entry) => entry,
        Err(err) if err.error == ErrorResponseType::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let unknown = entry.attachment_hint.contains(AttachmentHint::Unknown);
    let internal = !unknown && entry.attachment_hint.contains(AttachmentHint::Internal);
    let external = !unknown && entry.attachment_hint.contains(AttachmentHint::External);
    match (internal, external) {
        (true, false) => Ok(Some(CredentialType::Fido2Platform)),
        (false, true) => Ok(Some(CredentialType::Fido2Roaming)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assurance_events_describe_direction_and_guard_aal3() {
        let password = SsfAssuranceLevel {
            acr: Acr::One,
            backup_eligible: None,
        };
        let otp = SsfAssuranceLevel {
            acr: Acr::Two,
            backup_eligible: None,
        };
        let event = build_assurance_level_change(Some(password), otp)
            .expect("password to OTP must emit an assurance change");
        assert_eq!(event.current_level, "nist-aal2");
        assert_eq!(event.previous_level.as_deref(), Some("nist-aal1"));
        assert_eq!(
            event.change_direction,
            Some(AssuranceChangeDirection::Increase)
        );
        assert!(build_assurance_level_change(Some(otp), otp).is_none());

        let hardware = SsfAssuranceLevel {
            acr: Acr::Six,
            backup_eligible: Some(false),
        };
        let event = build_assurance_level_change(Some(hardware), password)
            .expect("hardware passkey removal must emit a decrease");
        assert_eq!(event.previous_level.as_deref(), Some("nist-aal3"));
        assert_eq!(
            event.change_direction,
            Some(AssuranceChangeDirection::Decrease)
        );
    }

    #[test]
    fn session_established_payload_contains_the_session_acr() {
        let event = build_session_established_event(Some(Acr::Six), Some("session-1".to_string()));
        assert_eq!(event.acr.as_deref(), Some("6"));
        assert_eq!(
            event.amr,
            Some(vec![
                "mfa".to_string(),
                "passkey".to_string(),
                "hwk".to_string(),
                "uv".to_string(),
            ])
        );
        assert_eq!(event.ext_id.as_deref(), Some("session-1"));

        let device = build_session_established_event(None, Some("device-1".to_string()));
        assert!(device.acr.is_none());
        assert!(device.amr.is_none());
        assert_eq!(device.ext_id.as_deref(), Some("device-1"));
    }

    #[test]
    fn claim_diff_contains_only_changed_values() {
        let mut claims = new_claims();
        push_claim(
            &mut claims,
            "roles",
            &vec!["user".to_string()],
            vec!["user".to_string()],
        );
        assert!(claims.is_empty());

        push_claim(
            &mut claims,
            "roles",
            &vec!["user".to_string()],
            vec!["admin".to_string()],
        );
        assert_eq!(claims.len(), 1);
        assert_eq!(
            claims.get("roles"),
            Some(&Value::from(vec!["admin".to_string()]))
        );
    }
}
