use crate::acr::{Acr, CeremonyContext};
use crate::database::{Cache, DB};
use crate::entity::users::User;
use crate::entity::webauthn::aaguid::attested_aaguid;
use crate::entity::webauthn::ceremony::{RegistrationState, requires_uv};
use crate::entity::webauthn::passkey::PasskeyEntity;
use crate::entity::webauthn::{force_mds_attestation, mds_verified, verify_attestation};
use crate::fido_mds::authenticator::MdsAuthenticator;
use crate::rauthy_config::RauthyConfig;
use rauthy_api_types::users::{WebauthnRegFinishRequest, WebauthnRegStartRequest};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::cmp::min;
use std::str::FromStr;
use tracing::{error, info, warn};
use webauthn_rs::prelude::{Credential, Uuid, WebauthnError};
use webauthn_rs_proto::{CreationChallengeResponse, ExtnState};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WebauthnReg {
    pub user_id: String,
    pub passkey_user_id: Uuid,
    pub reg_state: String,
}

pub async fn reg_start(
    user_id: String,
    payload: WebauthnRegStartRequest,
) -> Result<CreationChallengeResponse, ErrorResponse> {
    let user = User::find(user_id).await?;
    let passkey_user_id = if let Some(id) = &user.webauthn_user_id {
        Uuid::from_str(id).expect("corrupted database: user.webauthn_user_id")
    } else {
        Uuid::new_v4()
    };
    let exclude_creds = {
        let pks = PasskeyEntity::find_cred_ids_for_user(&user.id).await?;
        if !pks.is_empty() { Some(pks) } else { None }
    };

    let cfg = &RauthyConfig::get().vars.webauthn;
    let allow_rk = payload.allow_rk.unwrap_or(false);
    if !cfg.is_passkey_reg_type_allowed(allow_rk) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "This Passkey Type is not allowed",
        ));
    }
    // New-user magic links may remove an initialized password at finish.
    let require_uv =
        requires_uv(user.account_type(), cfg.force_uv) || payload.magic_link_id.is_some();

    let attestation_ca_list = if cfg.optimistic_attestation || force_mds_attestation() {
        MdsAuthenticator::get_ca_list().await?
    } else {
        None
    };

    match RegistrationState::start(
        &RauthyConfig::get().webauthn,
        passkey_user_id,
        &user.email,
        exclude_creds,
        require_uv,
        allow_rk,
        attestation_ca_list,
    ) {
        Ok((mut ccr, reg_state)) => {
            // timeout expected in ms
            ccr.public_key.timeout =
                Some(min(cfg.req_exp.as_millis(), u128::from(u32::MAX)) as u32);

            let cache_idx = format!("reg_{:?}_{}", payload.passkey_name, user.id);
            let reg_data = WebauthnReg {
                user_id: user.id,
                passkey_user_id,
                // the reg_state cannot be serialized with bincode -> missing deserialize from Any
                reg_state: serde_json::to_string(&reg_state)?,
            };
            DB::hql()
                .put(
                    Cache::Webauthn,
                    cache_idx,
                    &reg_data,
                    Some(cfg.req_exp.as_secs() as i64),
                )
                .await?;

            Ok(ccr)
        }

        Err(err) => {
            error!(?err, "Webauthn challenge register");
            Err(ErrorResponse::new(
                ErrorResponseType::Internal,
                "Internal error with Webauthn Challenge Registration",
            ))
        }
    }
}

/// Finishes the registration ceremony and returns the [`Acr`] level of the registered key.
pub async fn reg_finish(
    id: String,
    payload: WebauthnRegFinishRequest,
    is_new_user: bool,
) -> Result<Acr, ErrorResponse> {
    let mut user = User::find(id).await?;

    let idx = format!("reg_{:?}_{}", payload.passkey_name, user.id);
    let Some(reg_data) = DB::hql()
        .get_remove::<_, _, WebauthnReg>(Cache::Webauthn, idx)
        .await?
    else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "Webauthn Registration Request not found",
        ));
    };

    let cfg = &RauthyConfig::get().vars.webauthn;
    let reg_state = serde_json::from_str::<RegistrationState>(&reg_data.reg_state)?;
    let mut with_attestation = matches!(
        reg_state,
        RegistrationState::AttestedPasskey(_) | RegistrationState::AttestedSecurityKey(_)
    );

    let res = if cfg.optimistic_attestation && with_attestation {
        match reg_state.finish(&RauthyConfig::get().webauthn, &payload.data) {
            Ok(pk) => Ok(pk),
            Err(err) => {
                if is_attestation_error(&err) {
                    warn!("Error during optimistic FIDO attestation: {err:?}");
                    with_attestation = false;
                    reg_state
                        .into_plain_fallback()
                        .finish(&RauthyConfig::get().webauthn, &payload.data)
                } else {
                    // in case of any non-attestation error, simply forward it
                    Err(err)
                }
            }
        }
    } else {
        reg_state.finish(&RauthyConfig::get().webauthn, &payload.data)
    };

    match res {
        Ok(pk) => {
            let cred = Credential::from(pk.clone());

            if (requires_uv(user.account_type(), cfg.force_uv) || is_new_user)
                && !cred.user_verified
            {
                warn!(
                    user.id,
                    "Webauthn Registration Ceremony without User Verification",
                );
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "User Presence only is not allowed - Verification is needed",
                ));
            }

            // webauthn-rs does not expose the AAGUID for all attestation formats, so we read
            // it from the raw attestation object ourselves. A stored AAGUID must always mean
            // "attested device", so this is a deliberate safety net.
            let aaguid = if with_attestation {
                let aaguid = attested_aaguid(
                    &cred.attestation.data,
                    &payload.data.response.attestation_object,
                )?;
                // We should deny the registration when the currently set requirements for
                // attestation are not met.
                if let Some(aaguid) = aaguid {
                    match verify_attestation(
                        Some(aaguid.as_slice()),
                        &user.id,
                        &payload.passkey_name,
                    )
                    .await
                    {
                        Ok(()) => Some(aaguid),
                        Err(err) => {
                            warn!("Cannot verify FIDO device attestation: {}", err.message);
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };

            if aaguid.is_none() && force_mds_attestation() {
                // Do NOT update this error message. If you need to, also update the check
                // in the acc dashboard -> frontend/src/lib/account/AccMFA.svelte
                // It grabs the `Missing attestation` from it.
                return Err(ErrorResponse::new(
                    ErrorResponseType::NotAccepted,
                    "The authenticator does not meet the security standards. Missing attestation.",
                ));
            }

            let user_id = user.id.clone();
            let create_user = if user.webauthn_user_id.is_none() {
                user.webauthn_user_id = Some(reg_data.passkey_user_id.to_string());

                // We need to check if the user is a possibly manually initialized one, and we
                // need to reset a password. This can happen when an admin adds a user, does a
                // manual init to prevent auto-removal, and then the initial password reset link
                // is used to add a passkey instead. In such a situation, the user would have a
                // random password but never logged in even once, and the Magic Link Usage is
                // NewUser.
                if is_new_user && user.password.is_some() && user.last_login.is_none() {
                    info!(
                        "Resetting manually initialized password for user {}",
                        user.email
                    );
                    user.password = None;
                    user.save(None).await?;
                }

                if user.password.is_none() || cfg.no_password_exp {
                    user.password_expires = None;
                }
                Some(user)
            } else {
                None
            };

            let is_rk = {
                let props = match cred.extensions.cred_props {
                    ExtnState::Set(props)
                    | ExtnState::Unsolicited(props)
                    | ExtnState::Unsigned(props) => props.rk,
                    ExtnState::NotRequested | ExtnState::Ignored => None,
                };
                if let Some(v) = props {
                    Some(v)
                } else {
                    // If the authenticator did not send any cred props, we fall back to other
                    // possibly known values. This improves compatibility for e.g. MacOS.
                    let fallback = payload.allow_rk_hint.unwrap_or(
                        RauthyConfig::get().vars.webauthn.passkey_reg_type_str() == "resident_key",
                    );
                    Some(fallback)
                }
            };

            PasskeyEntity::create(
                user_id.clone(),
                create_user,
                reg_data.passkey_user_id,
                payload.passkey_name,
                pk,
                cred.user_verified,
                is_rk,
                aaguid.map(|a| a.to_vec()),
            )
            .await?;

            info!(user_id, "New PasskeyEntity saved successfully");

            let level = Acr::from_ceremony(CeremonyContext {
                user_verified: cred.user_verified,
                hardware_key: aaguid.is_some(),
                mds_verified: mds_verified(aaguid.as_ref().map(|a| &a[..])).await,
                optimistic_attestation: cfg.optimistic_attestation,
            });
            Ok(level)
        }
        Err(err) => {
            error!(?err, "Webauthn Reg Finish");
            Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                format!("{err}"),
            ))
        }
    }
}

fn is_attestation_error(err: &WebauthnError) -> bool {
    matches!(
        err,
        WebauthnError::MissingAttestationCredentialData
            | WebauthnError::AttestationNotSupported
            | WebauthnError::AttestationStatementMapInvalid
            | WebauthnError::AttestationStatementResponseMissing
            | WebauthnError::AttestationStatementResponseInvalid
            | WebauthnError::AttestationStatementSigMissing
            | WebauthnError::AttestationStatementSigInvalid
            | WebauthnError::AttestationStatementVerMissing
            | WebauthnError::AttestationStatementVerInvalid
            | WebauthnError::AttestationStatementVerUnsupported
            | WebauthnError::AttestationStatementX5CMissing
            | WebauthnError::AttestationStatementX5CInvalid
            | WebauthnError::AttestationStatementAlgMissing
            | WebauthnError::AttestationStatementCertInfoMissing
            | WebauthnError::AttestationStatementMissingExtension
            | WebauthnError::AttestationStatementPubAreaMissing
            | WebauthnError::AttestationStatementAlgMismatch
            | WebauthnError::AttestationStatementAlgInvalid
            | WebauthnError::AttestationTrustFailure
            | WebauthnError::AttestationCertificateAAGUIDMismatch
            | WebauthnError::AttestationCertificateNonceMismatch
            | WebauthnError::AttestationTpmStInvalid
            | WebauthnError::AttestationTpmPubAreaMismatch
            | WebauthnError::AttestationTpmExtraDataInvalid
            | WebauthnError::AttestationTpmExtraDataMismatch
            | WebauthnError::AttestationTpmPubAreaHashUnknown
            | WebauthnError::AttestationTpmPubAreaHashInvalid
            | WebauthnError::AttestationTpmAttestCertifyInvalid
            | WebauthnError::AttestationCertificateRequirementsNotMet
            | WebauthnError::AttestationCertificateTrustStoreEmpty
            | WebauthnError::AttestationLeafCertMissing
            | WebauthnError::AttestationNotVerifiable
            | WebauthnError::AttestationUntrustedAaguid
            | WebauthnError::AttestationFormatMissingAaguid
            | WebauthnError::AttestationChainNotTrusted(_)
            | WebauthnError::AttestationCredentialSubjectKeyMismatch
            | WebauthnError::CertificatePublicKeyInvalid
            | WebauthnError::CertificatePublicKeyAlgorthimMismatch
            | WebauthnError::MissingAttestationCaList
            | WebauthnError::X509DerInvalid
    )
}
