use crate::database::{Cache, DB};
use crate::entity::password::PasswordPolicy;
use crate::entity::users::User;
use crate::fido_mds::mds_entry::MdsEntrySimple;
use crate::rauthy_config::RauthyConfig;
use hiqlite::Params;
use hiqlite::macros::{FromRow, params, sql, sql_map};
use jiff::Timestamp;
use rauthy_api_types::users::PasskeyResponse;
use rauthy_common::constants::IDX_WEBAUTHN;
use rauthy_common::is_hiqlite;
use rauthy_derive::FromPgRow;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::fmt::{Debug, Formatter};
use std::ops::Add;
use webauthn_rs::prelude::{Credential, CredentialID, Passkey, Uuid};

#[derive(Clone, Deserialize, Serialize, FromRow, FromPgRow)]
pub struct PasskeyEntity {
    pub user_id: String,
    pub name: String,
    pub passkey_user_id: String,
    pub passkey: String,
    pub credential_id: Vec<u8>,
    pub registered: i64,
    pub last_used: i64,
    pub user_verified: Option<bool>,
    pub resident_key: Option<bool>,
    pub aaguid: Option<Vec<u8>>,
}

impl Debug for PasskeyEntity {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let aaguid = self.aaguid.as_deref().map_or_default(hex::encode);
        write!(
            f,
            "PasskeyEntity {{ user_id: {}, name: {}, passkey_user_id: {}, passkey: <hidden>, \
        credential_id: <hidden>, registered: {}, last_used: {}, user_verified: {:?}, \
        resident_key: {:?}, aaguid: {} }}",
            self.user_id,
            self.name,
            self.passkey_user_id,
            self.registered,
            self.last_used,
            self.user_verified,
            self.resident_key,
            aaguid,
        )
    }
}

// CRUD
impl PasskeyEntity {
    /// If the `User` is `Some(_)`, a `User::save()` will be included in the `txn`
    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        user_id: String,
        user: Option<User>,
        passkey_user_id: Uuid,
        name: String,
        pk: Passkey,
        user_verified: bool,
        resident_key: Option<bool>,
        aaguid: Option<Vec<u8>>,
    ) -> Result<(), ErrorResponse> {
        // json, because bincode does not support deserialize from any, which would be the case here
        let passkey = serde_json::to_string(&pk)?;
        let now = Timestamp::now().as_second();

        let entity = Self {
            user_id,
            name,
            passkey_user_id: passkey_user_id.to_string(),
            passkey,
            credential_id: pk.cred_id().clone(),
            registered: now,
            last_used: now,
            user_verified: Some(user_verified),
            resident_key,
            aaguid,
        };

        let user_email = user.as_ref().map(|u| u.email.clone());
        let client = DB::hql();

        let sql = sql!(
            r"
INSERT INTO passkeys (
    user_id, name, passkey_user_id, passkey, credential_id, registered, last_used, user_verified,
    resident_key, aaguid
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"
        );

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(2);

            if let Some(user) = user {
                debug_assert!(user.webauthn_user_id.is_some());
                user.save_txn_append(&mut txn);
            }

            txn.push((
                sql,
                params!(
                    &entity.user_id,
                    entity.name,
                    entity.passkey_user_id,
                    entity.passkey,
                    entity.credential_id,
                    now,
                    now,
                    entity.user_verified,
                    entity.resident_key,
                    entity.aaguid
                ),
            ));

            client.txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            if let Some(user) = user {
                debug_assert!(user.webauthn_user_id.is_some());
                user.save_txn(&txn).await?;
            }
            DB::pg_txn_append(
                &txn,
                sql,
                &[
                    &entity.user_id,
                    &entity.name,
                    &entity.passkey_user_id,
                    &entity.passkey,
                    &entity.credential_id,
                    &now,
                    &now,
                    &entity.user_verified,
                    &entity.resident_key,
                    &entity.aaguid,
                ],
            )
            .await?;

            txn.commit().await?;
        }

        if let Some(email) = user_email {
            User::invalidate_cache(&entity.user_id, &email).await?;
        }
        client
            .delete(Cache::Webauthn, Self::cache_idx_user(&entity.user_id))
            .await?;
        client
            .delete(
                Cache::Webauthn,
                Self::cache_idx_user_with_uv(&entity.user_id),
            )
            .await?;
        client
            .delete(Cache::Webauthn, Self::cache_idx_creds(&entity.user_id))
            .await?;

        Ok(())
    }

    pub async fn count_for_user(user_id: String) -> Result<i64, ErrorResponse> {
        let sql = sql!("SELECT COUNT (*) AS count FROM passkeys WHERE user_id = $1");
        let count: i64 = if is_hiqlite() {
            DB::hql()
                .query_raw_one(sql, params!(user_id))
                .await?
                .get("count")
        } else {
            DB::pg_query_one_row(sql, &[&user_id]).await?.get("count")
        };

        Ok(count)
    }

    pub async fn delete(user_id: String, name: String) -> Result<(), ErrorResponse> {
        // if we delete a passkey, we must check if this is the last existing one for the user
        let pk_count = Self::count_for_user(user_id.clone()).await?;

        let mut user_to_save: Option<User> = None;
        let mut user_email: Option<String> = None;

        if pk_count < 2 {
            let mut user = User::find(user_id.clone()).await?;
            user.webauthn_user_id = None;

            // We need to check against the current password policy
            // if the password should expire again.
            let policy = PasswordPolicy::find().await?;
            if let Some(valid_days) = policy.valid_days {
                if user.password.is_some() {
                    user.password_expires = Some(
                        Timestamp::now()
                            .add(jiff::SignedDuration::from_hours(i64::from(valid_days) * 24))
                            .as_second(),
                    );
                } else {
                    user.password_expires = None;
                }
            }

            user_email = Some(user.email.clone());
            user_to_save = Some(user);
        }

        if is_hiqlite() {
            let mut txn = Vec::with_capacity(2);

            Self::delete_by_id_name_append(user_id.clone(), name.clone(), &mut txn);
            if let Some(user) = user_to_save {
                user.save_txn_append(&mut txn);
            }

            DB::hql().txn(txn).await?;
        } else {
            let mut cl = DB::pg().await?;
            let txn = cl.transaction().await?;

            Self::delete_by_id_name(&user_id, &name, &txn).await?;
            if let Some(user) = user_to_save {
                user.save_txn(&txn).await?;
            }

            txn.commit().await?;
        }

        Self::clear_caches_by_id_name(&user_id, user_email, &name).await?;

        Ok(())
    }

    /// MUST call `PasskeyEntity::clear_caches_by_id_name()` after txn commit!
    async fn delete_by_id_name(
        user_id: &str,
        name: &str,
        txn: &deadpool_postgres::Transaction<'_>,
    ) -> Result<(), ErrorResponse> {
        DB::pg_txn_append(
            txn,
            "DELETE FROM passkeys WHERE user_id = $1 AND name = $2",
            &[&user_id, &name],
        )
        .await?;
        Ok(())
    }

    /// MUST call `PasskeyEntity::clear_caches_by_id_name()` after txn commit!
    fn delete_by_id_name_append(user_id: String, name: String, txn: &mut Vec<(&str, Params)>) {
        txn.push((
            "DELETE FROM passkeys WHERE user_id = $1 AND name = $2",
            params!(user_id, name),
        ));
    }

    async fn clear_caches_by_id_name(
        user_id: &str,
        user_email: Option<String>,
        name: &str,
    ) -> Result<(), ErrorResponse> {
        let client = DB::hql();

        if let Some(email) = user_email {
            User::invalidate_cache(user_id, &email).await?;
        }

        client
            .delete(Cache::Webauthn, Self::cache_idx_single(user_id, name))
            .await?;
        client
            .delete(Cache::Webauthn, Self::cache_idx_user(user_id))
            .await?;
        client
            .delete(Cache::Webauthn, Self::cache_idx_user_with_uv(user_id))
            .await?;
        client
            .delete(Cache::Webauthn, Self::cache_idx_creds(user_id))
            .await?;

        Ok(())
    }

    pub async fn find(user_id: &str, name: &str) -> Result<Self, ErrorResponse> {
        let idx = Self::cache_idx_single(user_id, name);
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::Webauthn, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(
            PasskeyEntity,
            "SELECT * FROM passkeys WHERE user_id = $1 AND name = $2"
        );
        let slf = if is_hiqlite() {
            client.query_map_one(sql, params!(user_id, name)).await?
        } else {
            DB::pg_query_one(sql, &[&user_id, &name]).await?
        };

        let ttl = Some(RauthyConfig::get().vars.webauthn.req_exp.as_secs() as i64);
        client.put(Cache::Webauthn, idx, &slf, ttl).await?;

        Ok(slf)
    }

    pub async fn find_rk_by_cred_id(cred_id: &[u8]) -> Result<Self, ErrorResponse> {
        let sql = sql_map!(
            PasskeyEntity,
            r"
SELECT * FROM passkeys WHERE credential_id = $1 AND resident_key = true"
        );

        let slf = if is_hiqlite() {
            DB::hql()
                .query_map_one(sql, params!(cred_id))
                .await
                .map_err(|_| {
                    ErrorResponse::new(ErrorResponseType::NotFound, "Unknown Resident Key")
                })?
        } else {
            DB::pg_query_one(sql, &[&cred_id]).await.map_err(|_| {
                ErrorResponse::new(ErrorResponseType::NotFound, "Unknown Resident Key")
            })?
        };

        Ok(slf)
    }

    pub async fn find_cred_ids_for_user(user_id: &str) -> Result<Vec<CredentialID>, ErrorResponse> {
        let idx = Self::cache_idx_creds(user_id);
        let client = DB::hql();

        let opt: Option<Vec<Vec<u8>>> = client.get(Cache::Webauthn, &idx).await?;
        if let Some(bytes) = opt {
            return Ok(bytes);
        }

        let sql = sql!("SELECT credential_id FROM passkeys WHERE user_id = $1");
        let creds = if is_hiqlite() {
            client
                .query_raw(sql, params!(user_id))
                .await?
                .into_iter()
                .map(|mut r| r.get::<Vec<u8>>("credential_id"))
                .collect::<Vec<_>>()
        } else {
            DB::pg_query_rows(sql, &[&user_id], 2)
                .await?
                .into_iter()
                .map(|r| r.get::<_, Vec<u8>>("credential_id"))
                .collect::<Vec<_>>()
        };

        let ttl = Some(RauthyConfig::get().vars.webauthn.req_exp.as_secs() as i64);
        client.put(Cache::Webauthn, idx, &creds, ttl).await?;

        Ok(creds)
    }

    pub async fn find_for_user(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let idx = Self::cache_idx_user(user_id);
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::Webauthn, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(PasskeyEntity, "SELECT * FROM passkeys WHERE user_id = $1");
        let pks = if is_hiqlite() {
            client.query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 2).await?
        };

        let ttl = Some(RauthyConfig::get().vars.webauthn.req_exp.as_secs() as i64);
        client.put(Cache::Webauthn, idx, &pks, ttl).await?;

        Ok(pks)
    }

    pub async fn find_for_user_with_uv(user_id: &str) -> Result<Vec<Self>, ErrorResponse> {
        let idx = Self::cache_idx_user_with_uv(user_id);
        let client = DB::hql();

        if let Some(slf) = client.get(Cache::Webauthn, &idx).await? {
            return Ok(slf);
        }

        let sql = sql_map!(
            PasskeyEntity,
            r"
SELECT * FROM passkeys WHERE user_id = $1 AND user_verified = true"
        );

        let pks = if is_hiqlite() {
            client.query_map(sql, params!(user_id)).await?
        } else {
            DB::pg_query(sql, &[&user_id], 2).await?
        };

        let ttl = Some(RauthyConfig::get().vars.webauthn.req_exp.as_secs() as i64);
        client.put(Cache::Webauthn, idx, &pks, ttl).await?;

        Ok(pks)
    }

    pub async fn find_for_user_with_details(
        user_id: &str,
    ) -> Result<Vec<PasskeyResponse>, ErrorResponse> {
        let passkeys = Self::find_for_user(user_id).await?;
        let mut res = Vec::with_capacity(passkeys.len());

        for pk in passkeys {
            let mut resp = PasskeyResponse {
                name: pk.name,
                registered: pk.registered,
                last_used: pk.last_used,
                user_verified: pk.user_verified,
                resident_key: pk.resident_key,
                aaguid: pk.aaguid.as_deref().map(format_aaguid),
                description: None,
            };

            if let Some(aaguid) = &pk.aaguid {
                // Doing these as single lookups instead of DB joins is fast. All the MDS entries
                // are cached.
                let mds = MdsEntrySimple::find(aaguid).await?;
                resp.description = Some(mds.description);
            }

            res.push(resp);
        }

        Ok(res)
    }

    pub async fn update_passkey(&self) -> Result<(), ErrorResponse> {
        let client = DB::hql();

        let sql = sql!(
            r"
UPDATE passkeys
SET passkey = $1, last_used = $2
WHERE user_id = $3 AND name = $4"
        );

        if is_hiqlite() {
            client
                .execute(
                    sql,
                    params!(&self.passkey, self.last_used, &self.user_id, &self.name),
                )
                .await?;
        } else {
            DB::pg_execute(
                sql,
                &[&self.passkey, &self.last_used, &self.user_id, &self.name],
            )
            .await?;
        }

        let ttl = Some(RauthyConfig::get().vars.webauthn.req_exp.as_secs() as i64);
        client
            .put(
                Cache::Webauthn,
                Self::cache_idx_single(&self.user_id, &self.name),
                self,
                ttl,
            )
            .await?;

        client
            .delete(Cache::Webauthn, Self::cache_idx_user(&self.user_id))
            .await?;
        client
            .delete(Cache::Webauthn, Self::cache_idx_user_with_uv(&self.user_id))
            .await?;

        Ok(())
    }
}

impl PasskeyEntity {
    #[inline]
    #[must_use]
    pub fn get_pk(&self) -> Passkey {
        // Passkeys cannot be serialized with bincode -> no support for deserialize from any
        serde_json::from_str(&self.passkey).unwrap()
    }

    /// Returns whether this credential may be backed up or synchronized.
    #[must_use]
    pub fn backup_eligible(&self) -> bool {
        let credential: Credential = self.get_pk().into();
        credential.backup_eligible
    }

    /// Returns the authenticator AAGUID in its canonical string form.
    #[must_use]
    pub fn aaguid_string(&self) -> Option<String> {
        self.aaguid.as_deref().map(format_aaguid)
    }

    /// Index for a single passkey for a user
    #[inline]
    fn cache_idx_single(user_id: &str, name: &str) -> String {
        format!("{IDX_WEBAUTHN}{user_id}{name}")
    }

    /// Index for all passkeys a user has
    #[inline]
    fn cache_idx_user(user_id: &str) -> String {
        format!("{IDX_WEBAUTHN}{user_id}")
    }

    /// Index for all passkeys a user has
    #[inline]
    fn cache_idx_user_with_uv(user_id: &str) -> String {
        format!("{IDX_WEBAUTHN}_UV_{user_id}")
    }

    /// Index for credentials for a user
    #[inline]
    fn cache_idx_creds(user_id: &str) -> String {
        format!("{IDX_WEBAUTHN}{user_id}_creds")
    }
}

/// Formats a 16-byte AAGUID as a canonical lowercase UUID-style string
/// (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`). Any other length is returned as plain hex.
fn format_aaguid(aaguid: &[u8]) -> String {
    let hex = hex::encode(aaguid);
    if hex.len() == 32 {
        format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )
    } else {
        hex
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webauthn_rs::prelude::{Credential, ParsedAttestationData};

    // Payloads generated with webauthn-rs 0.5.5 to verify stored passkeys stay readable on upgrade.
    const V05_PASSKEY_PLAIN: &str = r#"{"cred":{"cred_id":"AQIDBA","cred":{"type_":"ES256","key":{"EC_EC2":{"curve":"SECP256R1","x":"ERERERERERERERERERERERERERERERERERERERERERE","y":"IiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiI"}}},"counter":42,"transports":["internal","hybrid"],"user_verified":true,"backup_eligible":true,"backup_state":false,"registration_policy":"required","extensions":{"cred_protect":"NotRequested","hmac_create_secret":"NotRequested","appid":"NotRequested","cred_props":"NotRequested"},"attestation":{"data":"None","metadata":"None"},"attestation_format":"none"}}"#;
    const V05_PASSKEY_ATTESTED: &str = r#"{"cred":{"cred_id":"BQYHCA","cred":{"type_":"ES256","key":{"EC_EC2":{"curve":"SECP256R1","x":"ERERERERERERERERERERERERERERERERERERERERERE","y":"IiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiIiI"}}},"counter":7,"transports":["usb"],"user_verified":true,"backup_eligible":false,"backup_state":false,"registration_policy":"required","extensions":{"cred_protect":"NotRequested","hmac_create_secret":"NotRequested","appid":"NotRequested","cred_props":"NotRequested"},"attestation":{"data":{"Basic":["MIIC3jCCAj-gAwIBAgIGAOq0AAACMAoGCCqGSM49BAMEMIGRMQswCQYDVQQGEwJVUzELMAkGA1UECAwCVkExDzANBgNVBAcMBlJlc3RvbjEtMCsGA1UECgwkSURFTUlBIElkZW50aXR5IGFuZCBTZWN1cml0eSBVU0EgTExDMTUwMwYDVQQDDCxJREVNSUEgSWRlbnRpdHkgYW5kIFNlY3VyaXR5IFVTQSBMTEMgUm9vdCBDQTAgFw0yNDA5MTgyMjAwMDBaGA8yMDY0MDkxOTIxNTk1OVowgZExCzAJBgNVBAYTAlVTMQswCQYDVQQIDAJWQTEPMA0GA1UEBwwGUmVzdG9uMS0wKwYDVQQKDCRJREVNSUEgSWRlbnRpdHkgYW5kIFNlY3VyaXR5IFVTQSBMTEMxNTAzBgNVBAMMLElERU1JQSBJZGVudGl0eSBhbmQgU2VjdXJpdHkgVVNBIExMQyBSb290IENBMIGbMBAGByqGSM49AgEGBSuBBAAjA4GGAAQAlcTYsCV2LxuwK8Q5PK-03_wSAPSpQZR6k12P2pqfB1p7M3JUfUwvemitohKJY2EepPLadIiwz2gVarPB6MFc_H4BRmv5ycUYhWwJyPiRfqFJQrcnOr2QmGUm7n_GZhQKVz5ur8L7NOpnonvxcuhceujee1xHpIU-WryCo2hpNfXoYiKjPDA6MB0GA1UdDgQWBBQ7VjlL3agSTXvVAFyKb4GIEcp0wzALBgNVHQ8EBAMCAP8wDAYDVR0TBAUwAwEB_zAKBggqhkjOPQQDBAOBjAAwgYgCQgE-fbbJFcXiFgQZbZr3xQdUWSngg1hNrkHFHh5Q6REHXHEXayx-Imf00iPoNpAE6c9mCSTVeWBsGOqDS4B36RVQoQJCAbXwMD-l1F_LsxRBe4-0MHhwr20v6hkm-s2KOVUr2n-IAz2cghCClLOTdXXvQGl4653XX3vwX9VpgyRSUT1thiex"]},"metadata":{"Packed":{"aaguid":"aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"}}},"attestation_format":"packed"}}"#;

    #[test]
    fn passkey_v05_json_compatibility() {
        let plain: Passkey = serde_json::from_str(V05_PASSKEY_PLAIN).unwrap();
        assert_eq!(plain.cred_id().as_slice(), &[1, 2, 3, 4]);
        let plain_roundtrip = serde_json::to_string(&plain).unwrap();
        let plain_cred =
            Credential::from(serde_json::from_str::<Passkey>(&plain_roundtrip).unwrap());
        assert!(plain_cred.user_verified);
        assert!(plain_cred.backup_eligible);
        assert_eq!(plain_cred.counter, 42);
        assert!(matches!(
            plain_cred.attestation.data,
            ParsedAttestationData::None
        ));

        let attested: Passkey = serde_json::from_str(V05_PASSKEY_ATTESTED).unwrap();
        assert_eq!(attested.cred_id().as_slice(), &[5, 6, 7, 8]);
        let attested_roundtrip = serde_json::to_string(&attested).unwrap();
        let attested_cred =
            Credential::from(serde_json::from_str::<Passkey>(&attested_roundtrip).unwrap());
        assert!(attested_cred.user_verified);
        assert!(!attested_cred.backup_eligible);
        assert_eq!(attested_cred.counter, 7);
        assert!(matches!(
            &attested_cred.attestation.data,
            ParsedAttestationData::Basic(certs) if certs.len() == 1
        ));
    }
}
