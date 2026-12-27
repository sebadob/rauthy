use aws_lc_rs::digest;
use chrono::Utc;
use cryptr::utils::secure_random_alnum;
use rauthy_api_types::oidc::{ActClaim, Audience, JktClaim, TokenType};
use rauthy_common::constants::REFRESH_TOKEN_VALIDATION_LEN;
use rauthy_common::utils::base64_url_no_pad_encode;
use rauthy_data::acr::Acr;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::issued_tokens::IssuedToken;
use rauthy_data::entity::jwk::{JwkKeyPair, JwkKeyPairAlg};
use rauthy_data::entity::refresh_tokens::{RefreshToken, RefreshTokenGrant};
use rauthy_data::entity::refresh_tokens_devices::RefreshTokenDevice;
use rauthy_data::entity::scopes::Scope;
use rauthy_data::entity::user_attr::UserAttrValueEntity;
use rauthy_data::entity::users::User;
use rauthy_data::entity::users_values::UserValues;
use rauthy_data::entity::webids::WebId;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::{
    JwtAccessClaims, JwtAmrValue, JwtCommonClaims, JwtIdClaims, JwtIdJagClaims, JwtTokenType,
    validate_no_reserved_collision,
};
use rauthy_jwt::token::{JwtHeaderType, JwtToken};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Add;
use std::str::FromStr;
use std::time::Duration;
use utoipa::ToSchema;

pub struct AccessTokenJti(String);

/// The hash of the `alg` that signed the ID token, which builds the OIDC Core 3.1.3.6 `at_hash`.
/// The RSA sets use their own SHA-2 hash, and everything else uses the hash its signature is
/// computed over: SHA-512 for EdDSA, and the 64 byte SHAKE256 of FIPS 204 for ML-DSA.
#[derive(Clone, Copy)]
pub enum AtHashAlg {
    Sha256,
    Sha384,
    Sha512,
    Shake256,
}

impl FromStr for AtHashAlg {
    type Err = ErrorResponse;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let slf = match value {
            "RS256" => Self::Sha256,
            "RS384" => Self::Sha384,
            "RS512" | "EdDSA" | "Ed25519" => Self::Sha512,
            "ML-DSA-44" | "ML-DSA-65" | "ML-DSA-87" => Self::Shake256,
            _ => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Internal,
                    format!("Cannot build AtHashAlg from '{value}'"),
                ));
            }
        };
        Ok(slf)
    }
}

pub struct AtHash(pub String);

impl AtHash {
    #[must_use]
    pub fn build(access_token: &[u8], alg: AtHashAlg) -> Self {
        let mut buf = [0u8; 64];
        let len = match alg {
            AtHashAlg::Sha256 => {
                buf[..32].copy_from_slice(digest::digest(&digest::SHA256, access_token).as_ref());
                32
            }
            AtHashAlg::Sha384 => {
                buf[..48].copy_from_slice(digest::digest(&digest::SHA384, access_token).as_ref());
                48
            }
            AtHashAlg::Sha512 => {
                buf.copy_from_slice(digest::digest(&digest::SHA512, access_token).as_ref());
                64
            }
            // RFC 9964 signs with SHAKE256, and `aws_lc_rs::digest` has no SHAKE at all, so this
            // one comes from RustCrypto. Its 64 byte output is the one FIPS 204 hashes with.
            AtHashAlg::Shake256 => {
                let mut ctx = shake::Shake256::default();
                shake::digest::Update::update(&mut ctx, access_token);
                let mut reader = shake::digest::ExtendableOutput::finalize_xof(ctx);
                shake::digest::XofReader::read(&mut reader, &mut buf);
                64
            }
        };
        let (left_bits, _) = buf.split_at(len / 2);
        Self(base64_url_no_pad_encode(left_bits))
    }

    /// OIDC Core 3.1.3.6: `at_hash` uses the hash of the ID token's `alg`.
    pub fn for_client(access_token: &[u8], client: &Client) -> Result<Self, ErrorResponse> {
        Ok(Self::build(
            access_token,
            AtHashAlg::from_str(client.id_token_alg.as_str())?,
        ))
    }
}

#[derive(Debug, PartialEq)]
pub enum AuthCodeFlow {
    Yes,
    No,
}

/// Whether the issued refresh token requires the user's consent grant (with `consent.enable`):
/// it is only written while the grant exists, and a refresh of it is checked against the grant.
/// `Exempt` for grants without a consent step (password, device code), carried through rotation
/// in the refresh token claims.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConsentCheck {
    Required,
    Exempt,
}

#[derive(Debug, Clone)]
pub struct AuthTime(i64);

impl AuthTime {
    #[inline]
    #[must_use]
    pub fn now() -> Self {
        Self(Utc::now().timestamp())
    }

    #[inline]
    #[must_use]
    pub fn given(ts: i64) -> Self {
        Self(ts)
    }

    #[inline]
    #[must_use]
    pub fn get(&self) -> i64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DeviceCodeFlow {
    Yes(String, Option<String>),
    No,
}

#[derive(Clone)]
pub struct DpopFingerprint(pub String);
#[derive(Clone)]
pub struct SessionId(pub String);
pub struct TokenNonce(pub String);

/// Contains the scopes as a single String separated by `\s`
pub struct TokenScopes<'a>(pub Cow<'a, str>);

impl<'a> TokenScopes<'a> {
    #[inline]
    pub fn new(scopes: impl Into<Cow<'a, str>>) -> Self {
        Self(scopes.into())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TokenSet {
    pub access_token: String,
    pub token_type: JwtTokenType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    pub expires_in: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Granted scope, RFC 6749 §5.1; always equals the access token's `scope` claim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// RFC 8693 §2.2.1, only set for a token exchange.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issued_token_type: Option<TokenType>,
}

impl TokenSet {
    /// Builds the access token for a user after all validation has been successful
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub async fn build_access_token(
        user: Option<&User>,
        client: &Client,
        dpop_fingerprint: Option<DpopFingerprint>,
        lifetime: i64,
        scope: TokenScopes<'_>,
        scope_customs: Option<(Vec<&Scope>, &Option<HashMap<String, Vec<u8>>>)>,
        sid: Option<SessionId>,
        resource: Option<&str>,
        act: Option<ActClaim<'_>>,
        device_code_flow: DeviceCodeFlow,
        auth_time: Option<i64>,
        amr: Option<&[JwtAmrValue]>,
        acr: Option<Acr>,
    ) -> Result<(AccessTokenJti, String), ErrorResponse> {
        let (did, device_code_hash) = match device_code_flow {
            DeviceCodeFlow::Yes(did, hash) => (Some(did), hash),
            DeviceCodeFlow::No => (None, None),
        };
        let scope = scope.0;

        let email = if scope.contains("email") {
            user.as_ref().map(|u| u.email.as_str())
        } else {
            None
        };
        let email_verified = if scope.contains("email") {
            user.as_ref().map(|u| u.email_verified)
        } else {
            None
        };
        let roles = user.map(|u| u.roles_iter().collect());
        let groups = if scope.contains("groups") {
            user.map(|u| u.groups_iter().collect())
        } else {
            None
        };

        let user_id = user.map(|u| u.id.as_str());
        let now = Utc::now().timestamp();
        let exp = now + lifetime;

        let issued_token =
            IssuedToken::create(user_id, did.as_deref(), sid.map(|sid| sid.0), exp).await?;

        let sub = if let Some(user) = user {
            Some(user.id.as_str())
        } else if RauthyConfig::get().vars.access.client_credentials_map_sub {
            Some(client.id.as_str())
        } else {
            None
        };

        // RFC 8707: with a granted `resource`, the audience is restricted to it plus the
        // always-on `default_aud` entries - the client itself moves to its dedicated
        // `client_id` claim. Without one, the audience stays the client plus `default_aud`
        // (de-duplicated).
        let mut auds: Vec<Cow<'_, str>> = Vec::with_capacity(2);
        if resource.is_none() {
            auds.push(Cow::Borrowed(client.id.as_str()));
        }
        for a in client.default_aud_iter() {
            if !auds.iter().any(|x| x.as_ref() == a) {
                auds.push(Cow::Borrowed(a));
            }
        }
        if let Some(resource) = resource
            && !auds.iter().any(|x| x.as_ref() == resource)
        {
            auds.push(Cow::Borrowed(resource));
        }
        let aud = Audience::from_values(auds);

        let mut claims_new_impl = JwtAccessClaims {
            common: JwtCommonClaims {
                iat: now,
                nbf: now,
                exp,
                iss: &RauthyConfig::get().issuer,
                jti: Some(&issued_token.jti),
                aud,
                sub,
                auth_time,
                amr: amr.map(|amr| amr.iter().map(JwtAmrValue::as_str).collect()),
                acr: acr.map(Acr::as_u8),
                typ: JwtTokenType::Bearer,
                azp: &client.id,
                scope: Some(scope),
                did: did.as_deref(),
                cnf: dpop_fingerprint
                    .as_ref()
                    .map(|jkt| JktClaim { jkt: &jkt.0 }),
            },
            allowed_origins: None,
            client_id: client.id.as_str(),
            email,
            email_verified,
            roles,
            groups,
            custom: None,
            act,
            custom_flattened: None,
        };

        if let Some((cust, user_attrs)) = scope_customs {
            let user_attrs = user_attrs.as_ref().unwrap();
            // Attributes of scopes flagged `claims_at_root` go to the token root
            // (flattened); all others stay nested under `custom`. Routing is
            // per-scope, so a single token can mix nested and root-level claims.
            let mut nested = HashMap::new();
            let mut flattened = HashMap::new();
            for c in cust {
                if let Some(csv) = &c.attr_include_access {
                    let target = if c.claims_at_root {
                        &mut flattened
                    } else {
                        &mut nested
                    };
                    for cust_name in csv.split(',') {
                        if let Some(value) = user_attrs.get(cust_name) {
                            let json = serde_json::from_slice(value.as_slice()).map_err(|err| {
                                ErrorResponse::new(
                                    ErrorResponseType::Internal,
                                    format!("Converting cust user id attr to json: {err}"),
                                )
                            })?;
                            target.insert(cust_name.to_string(), json);
                        }
                    }
                }
            }
            if !nested.is_empty() {
                claims_new_impl.custom = Some(nested);
            }
            if !flattened.is_empty() {
                // Fail issuance rather than emit a token that shadows a reserved claim.
                validate_no_reserved_collision(&flattened)?;
                claims_new_impl.custom_flattened = Some(flattened);
            }
        }

        // `client_credentials` tokens have no user (`user.is_none()`), so they
        // carry the client's admin-defined custom claims. Routed to the token root
        // (flattened) or nested under `custom` by the client's `claims_at_root`
        // flag, mirroring the per-scope routing above without the scope checks.
        // Only the admin API / UI can set these; the dynamic client registration
        // path never populates `client.claims`.
        if user.is_none()
            && let Some(claims) = &client.claims
        {
            let value: serde_json::Value = serde_json::from_slice(claims)?;
            if let serde_json::Value::Object(map) = value {
                if client.claims_at_root {
                    let flattened = map.into_iter().collect::<HashMap<_, _>>();
                    // Fail issuance rather than emit a token that shadows a reserved claim.
                    validate_no_reserved_collision(&flattened)?;
                    claims_new_impl
                        .custom_flattened
                        .get_or_insert_with(HashMap::new)
                        .extend(flattened);
                } else {
                    claims_new_impl
                        .custom
                        .get_or_insert_with(HashMap::new)
                        .extend(map);
                }
            }
        }

        if let Some(hash) = device_code_hash {
            let flattened = claims_new_impl
                .custom_flattened
                .get_or_insert_with(HashMap::new);
            if flattened.contains_key("device_code_hash") {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Internal,
                    "device_code_hash claim collision".to_string(),
                ));
            }
            flattened.insert(
                "device_code_hash".to_string(),
                serde_json::Value::String(hash),
            );
        }

        let key_pair_alg = JwkKeyPairAlg::from_str(&client.access_token_alg)?;
        let kp = JwkKeyPair::find_latest(key_pair_alg).await?;
        let token = JwtToken::build(&kp, &claims_new_impl, JwtHeaderType::AtJwt)?;

        Ok((AccessTokenJti(issued_token.jti), token))
    }

    /// Builds the id token for a user after all validation has been successful
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub async fn build_id_token(
        user: &User,
        client: &Client,
        auth_time: AuthTime,
        dpop_fingerprint: Option<DpopFingerprint>,
        at_hash: AtHash,
        lifetime: i64,
        nonce: Option<TokenNonce>,
        scope: &str,
        scope_customs: Option<(Vec<&Scope>, &Option<HashMap<String, Vec<u8>>>)>,
        sid: Option<SessionId>,
        amr: &[JwtAmrValue],
        acr: Option<Acr>,
    ) -> Result<String, ErrorResponse> {
        let config = RauthyConfig::get();

        // Solid-OIDC ephemeral clients additionally carry the `solid` audience.
        let aud = if client.is_ephemeral() && config.vars.ephemeral_clients.enable_solid_aud {
            Audience::Multiple(vec![
                Cow::Borrowed(client.id.as_str()),
                Cow::Borrowed("solid"),
            ])
        } else {
            Audience::single(client.id.as_str())
        };

        let user_values = UserValues::find(&user.id).await?;

        let webid = (config.vars.ephemeral_clients.enable_web_id && scope.contains("webid"))
            .then(|| Cow::from(WebId::resolve_webid_uri(&user.id)));

        let now = Utc::now().timestamp();
        let mut claims = JwtIdClaims {
            common: JwtCommonClaims {
                iat: now,
                nbf: now,
                exp: now + lifetime,
                iss: &config.issuer,
                jti: None,
                aud,
                sub: Some(user.id.as_str()),
                auth_time: Some(auth_time.get()),
                amr: Some(amr.iter().map(JwtAmrValue::as_str).collect()),
                acr: acr.map(Acr::as_u8),
                typ: JwtTokenType::Id,
                azp: &client.id,
                scope: Some(Cow::Borrowed(scope)),
                did: None,
                cnf: dpop_fingerprint
                    .as_ref()
                    .map(|jkt| JktClaim { jkt: &jkt.0 }),
            },
            at_hash: at_hash.0.as_str(),
            sid: sid.as_ref().map(|sid| sid.0.as_str()),
            email: None,
            email_verified: None,
            preferred_username: None,
            name: None,
            given_name: None,
            family_name: None,
            address: None,
            birthdate: None,
            picture: None,
            locale: None,
            nonce: nonce.as_ref().map(|n| n.0.as_str()),
            phone_number: None,
            phone_number_verified: None,
            roles: user.get_roles(),
            groups: None,
            custom: None,
            custom_flattened: None,
            webid,
            zoneinfo: None,
        };

        if scope.contains("email") {
            claims.email = Some(user.email.as_str());
            claims.email_verified = Some(user.email_verified);
        }
        if scope.contains("profile") {
            claims.given_name = Some(user.given_name.as_str());
            claims.family_name = user.family_name.as_deref();

            let name = user.full_name();
            if !name.is_empty() {
                claims.name = Some(name);
            }

            claims.locale = Some(user.language.as_str());

            if let Some(uv) = &user_values {
                if let Some(username) = &uv.preferred_username {
                    claims.preferred_username = Some(username);
                }

                if let Some(birthdate) = &uv.birthdate {
                    claims.birthdate = Some(birthdate.as_str());
                }

                if let Some(zone) = &uv.tz {
                    claims.zoneinfo = Some(zone);
                }
            }

            if config.vars.user_values.preferred_username.email_fallback
                && claims.preferred_username.is_none()
            {
                claims.preferred_username = Some(user.email.as_str());
            }

            claims.picture = user.picture_uri().map(Cow::from);
        }
        if scope.contains("address")
            && let Some(values) = &user_values
        {
            claims.address = rauthy_jwt::claims::AddressClaim::try_build(user, values);
        }
        if scope.contains("phone")
            && let Some(values) = &user_values
            && let Some(phone) = &values.phone
        {
            claims.phone_number = Some(phone.as_str());
            // Note: Rauthy does not have a mechanism to send SMS and therefore verify a number.
            claims.phone_number_verified = Some(false);
        }
        if scope.contains("groups") {
            claims.groups = Some(user.get_groups());
        }

        if let Some((cust, user_attrs)) = scope_customs {
            let user_attrs = user_attrs.as_ref().unwrap();
            // See `build_access_token`: per-scope routing to root vs nested `custom`.
            let mut nested = HashMap::new();
            let mut flattened = HashMap::new();
            for c in cust {
                if let Some(csv) = &c.attr_include_id {
                    let target = if c.claims_at_root {
                        &mut flattened
                    } else {
                        &mut nested
                    };
                    for cust_name in csv.split(',') {
                        if let Some(value) = user_attrs.get(cust_name) {
                            let json = serde_json::from_slice(value.as_slice()).map_err(|err| {
                                ErrorResponse::new(
                                    ErrorResponseType::Internal,
                                    format!("Converting cust user id attr to json: {err}"),
                                )
                            })?;
                            target.insert(cust_name.to_string(), json);
                        }
                    }
                }
            }
            if !nested.is_empty() {
                claims.custom = Some(nested);
            }
            if !flattened.is_empty() {
                // Fail issuance rather than emit a token that shadows a reserved claim.
                validate_no_reserved_collision(&flattened)?;
                claims.custom_flattened = Some(flattened);
            }
        }

        let key_pair_alg = JwkKeyPairAlg::from_str(&client.id_token_alg)?;
        let kp = JwkKeyPair::find_latest(key_pair_alg).await?;
        JwtToken::build(&kp, &claims, JwtHeaderType::Jwt)
    }

    /// Builds the refresh token for a user after all validation has been successful
    #[allow(clippy::too_many_arguments)]
    pub async fn build_refresh_token(
        user: &User,
        dpop_fingerprint: Option<DpopFingerprint>,
        client: &Client,
        auth_time: AuthTime,
        amr: &[JwtAmrValue],
        acr: Option<Acr>,
        access_token_lifetime: Duration,
        scope: Option<TokenScopes<'_>>,
        is_mfa: bool,
        device_code_flow: DeviceCodeFlow,
        sid: Option<SessionId>,
        resource: Option<&str>,
        jti: AccessTokenJti,
        consent_check: ConsentCheck,
    ) -> Result<String, ErrorResponse> {
        let did = if let DeviceCodeFlow::Yes(device_id, _) = device_code_flow {
            Some(device_id)
        } else {
            None
        };

        let config = RauthyConfig::get();
        let lifetimes = &config.vars.lifetimes;
        let now = Utc::now();
        let nbf = if config.vars.access.disable_refresh_token_nbf {
            now
        } else {
            lifetimes.refresh_token_nbf(now, access_token_lifetime)
        };
        // The configured lifetime runs from the access token's `exp`, so the refresh token
        // stays valid for its lifetime beyond the access token's expiry, whatever the
        // skews move its `nbf` to.
        let access_exp = now.add(access_token_lifetime);
        let exp = if did.is_some() {
            access_exp.add(config.vars.device_grant.refresh_token_lifetime)
        } else {
            access_exp.add(lifetimes.refresh_token_lifetime)
        }
        .timestamp();

        let token = {
            let jti = secure_random_alnum(8);

            let claims = rauthy_jwt::claims::JwtRefreshClaims {
                common: JwtCommonClaims {
                    iat: now.timestamp(),
                    nbf: nbf.timestamp(),
                    exp,
                    iss: &config.issuer,
                    // jti is not really used for any validation, it just exists
                    // to bring a bit more randomness into the claims
                    jti: Some(&jti),
                    aud: Audience::single(client.id.as_str()),
                    sub: None,
                    auth_time: Some(auth_time.get()),
                    amr: Some(amr.iter().map(JwtAmrValue::as_str).collect()),
                    acr: acr.map(Acr::as_u8),
                    typ: JwtTokenType::Refresh,
                    azp: &client.id,
                    scope: None,
                    did: did.as_deref(),
                    cnf: dpop_fingerprint
                        .as_ref()
                        .map(|jkt| JktClaim { jkt: &jkt.0 }),
                },
                uid: &user.id,
                resource,
                consent_exempt: consent_check == ConsentCheck::Exempt,
            };

            let kp = JwkKeyPair::find_latest(JwkKeyPairAlg::default()).await?;
            JwtToken::build(&kp, &claims, JwtHeaderType::Jwt)?
        };

        // only save the last 50 characters for validation
        let validation_string =
            String::from(&token).split_off(token.len() - REFRESH_TOKEN_VALIDATION_LEN);

        if let Some(device_id) = did {
            RefreshTokenDevice::create(
                validation_string,
                device_id,
                user.id.clone(),
                nbf.timestamp(),
                exp,
                scope.map(|s| s.0.into_owned()),
                Some(jti.0),
            )
            .await?;
        } else {
            RefreshToken::create(
                validation_string,
                user.id.clone(),
                nbf.timestamp(),
                exp,
                scope.map(|s| s.0.into_owned()),
                is_mfa,
                sid.map(|s| s.0),
                Some(jti.0),
                client,
                if config.vars.consent.enable && consent_check == ConsentCheck::Required {
                    RefreshTokenGrant::Required { resource }
                } else {
                    RefreshTokenGrant::Unchecked
                },
            )
            .await?;
        }

        Ok(token)
    }

    pub async fn for_client_credentials(
        client: &Client,
        dpop_fingerprint: Option<DpopFingerprint>,
        resource: Option<&str>,
    ) -> Result<Self, ErrorResponse> {
        let token_type = if dpop_fingerprint.is_some() {
            JwtTokenType::DPoP
        } else {
            JwtTokenType::Bearer
        };
        let scope = client.default_scopes.replace(',', " ");
        let (_jti, access_token) = Self::build_access_token(
            None,
            client,
            dpop_fingerprint,
            i64::from(client.access_token_lifetime),
            TokenScopes::new(scope.as_str()),
            None,
            None,
            resource,
            None,
            DeviceCodeFlow::No,
            // this grant authenticates the client only, so there is no auth context
            None,
            None,
            None,
        )
        .await?;

        Ok(Self {
            access_token,
            token_type,
            id_token: None,
            expires_in: client.access_token_lifetime,
            refresh_token: None,
            scope: Some(scope),
            issued_token_type: None,
        })
    }

    /// Builds the token set for an RFC 8693 token exchange. Deliberately never contains a
    /// refresh token: a refresh must come from the client that owns the original token, with a
    /// fresh exchange on top. There is no id token either, because an exchanged token is meant
    /// for a resource server and not for authenticating an end user.
    #[allow(clippy::too_many_arguments)]
    pub async fn for_token_exchange(
        user: Option<&User>,
        client: &Client,
        lifetime: i64,
        dpop_fingerprint: Option<DpopFingerprint>,
        scope: TokenScopes<'_>,
        sid: Option<SessionId>,
        resource: Option<&str>,
        act: Option<ActClaim<'_>>,
        auth_time: Option<i64>,
        amr: Option<Vec<JwtAmrValue>>,
        acr: Option<Acr>,
    ) -> Result<Self, ErrorResponse> {
        let token_type = if dpop_fingerprint.is_some() {
            JwtTokenType::DPoP
        } else {
            JwtTokenType::Bearer
        };

        // Custom scope mappings are resolved the same way as in `from_user`, so an exchanged
        // token carries the same custom claims a directly issued one would for these scopes.
        let cust = Scope::extract_custom(&scope.0);
        let scps;
        let attrs;
        let customs_access = if let Some(user) = user
            && !cust.is_empty()
        {
            scps = Some(Scope::find_all().await?);
            let mut customs_access = Vec::with_capacity(cust.len());
            for s in scps.as_ref().unwrap() {
                if cust.contains(s.name.as_str()) && s.attr_include_access.is_some() {
                    customs_access.push(s);
                }
            }

            attrs = if customs_access.is_empty() {
                None
            } else {
                let attrs = UserAttrValueEntity::find_for_user_with_defaults(&user.id).await?;
                let mut res = HashMap::with_capacity(attrs.len());
                for a in attrs {
                    res.insert(a.key, a.value);
                }
                Some(res)
            };

            if customs_access.is_empty() {
                None
            } else {
                Some((customs_access, &attrs))
            }
        } else {
            None
        };

        // The exchanged token carries the authentication context of its subject, as far as
        // the subject token provides it.
        let (_jti, access_token) = Self::build_access_token(
            user,
            client,
            dpop_fingerprint,
            lifetime,
            TokenScopes::new(scope.0.as_ref()),
            customs_access,
            sid,
            resource,
            act,
            DeviceCodeFlow::No,
            auth_time,
            amr.as_deref(),
            acr,
        )
        .await?;

        Ok(Self {
            access_token,
            token_type,
            id_token: None,
            expires_in: lifetime as i32,
            refresh_token: None,
            scope: Some(scope.0.into_owned()),
            issued_token_type: Some(TokenType::AccessToken),
        })
    }

    /// Builds the ID-JAG for a token exchange. The `email` is only added if the `subject`
    /// ID token carried it, and only while it is verified. Always signed with RS256, the only
    /// algorithm every Resource Authorization Server must support.
    #[allow(clippy::too_many_arguments)]
    pub async fn for_id_jag(
        user: &User,
        client: &Client,
        exp: i64,
        dpop_fingerprint: Option<DpopFingerprint>,
        subject: &JwtIdClaims<'_>,
        sid: String,
        audience: &str,
        alg: JwkKeyPairAlg,
        resource: Option<&str>,
        scope: Option<&str>,
    ) -> Result<Self, ErrorResponse> {
        let now = Utc::now().timestamp();
        let issued = IssuedToken::create(Some(&user.id), None, Some(sid), exp).await?;
        // Id tokens issued by Rauthy always carry both claims, so this can only fail for
        // a malformed 'subject_token'.
        let auth_time = subject.common.auth_time.ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                "subject id token without 'auth_time' claim",
            )
        })?;
        let amr = subject.common.amr.as_ref().ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                "subject id token without 'amr' claim",
            )
        })?;
        let claims = JwtIdJagClaims {
            iss: &RauthyConfig::get().issuer,
            sub: &user.id,
            aud: audience,
            client_id: &client.id,
            jti: &issued.jti,
            iat: now,
            exp,
            resource,
            scope,
            auth_time,
            amr: amr.as_slice(),
            acr: subject.common.acr,
            email: (subject.email.is_some() && user.email_verified).then_some(user.email.as_str()),
            cnf: dpop_fingerprint
                .as_ref()
                .map(|jkt| JktClaim { jkt: &jkt.0 }),
        };

        let kp = JwkKeyPair::find_latest(alg).await?;
        let token = JwtToken::build(&kp, &claims, JwtHeaderType::IdJag)?;

        Ok(Self {
            access_token: token,
            token_type: JwtTokenType::NA,
            id_token: None,
            expires_in: (exp - now) as i32,
            refresh_token: None,
            scope: scope.map(String::from),
            issued_token_type: Some(TokenType::IdJag),
        })
    }

    // too many arguments is not an issue - params cannot be mistaken because of typed wrappers
    #[allow(clippy::too_many_arguments)]
    pub async fn from_user(
        user: &User,
        client: &Client,
        auth_time: AuthTime,
        acr: Option<Acr>,
        amr: Option<Vec<JwtAmrValue>>,
        dpop_fingerprint: Option<DpopFingerprint>,
        nonce: Option<TokenNonce>,
        scopes: Option<TokenScopes<'_>>,
        sid: Option<SessionId>,
        resource: Option<String>,
        auth_code_flow: AuthCodeFlow,
        device_code_flow: DeviceCodeFlow,
        consent_check: ConsentCheck,
    ) -> Result<Self, ErrorResponse> {
        let scopes = scopes.map(|s| s.0);
        let scope = match scopes.as_deref() {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Owned(client.default_scopes.replace(',', " ")),
        };

        // check for any non-custom scopes and prepare data
        let cust = Scope::extract_custom(&scope);

        let scps;
        let attrs;
        let (customs_access, customs_id) = if !cust.is_empty() {
            scps = Some(Scope::find_all().await?);

            let mut customs_access = Vec::with_capacity(cust.len());
            let mut customs_id = Vec::with_capacity(cust.len());

            for s in scps.as_ref().unwrap() {
                if cust.contains(s.name.as_str()) {
                    if s.attr_include_access.is_some() {
                        customs_access.push(s);
                    }
                    if s.attr_include_id.is_some() {
                        customs_id.push(s);
                    }
                }
            }

            // if there was any custom mapping, we need the additional user attributes
            attrs = if !customs_access.is_empty() || !customs_id.is_empty() {
                let attrs = UserAttrValueEntity::find_for_user_with_defaults(&user.id).await?;
                let mut res = HashMap::with_capacity(attrs.len());
                for a in attrs {
                    res.insert(a.key, a.value);
                }
                Some(res)
            } else {
                None
            };

            // prepare the result
            let access = if customs_access.is_empty() {
                None
            } else {
                Some((customs_access, &attrs))
            };
            let id = if customs_id.is_empty() {
                None
            } else {
                Some((customs_id, &attrs))
            };

            (access, id)
        } else {
            (None, None)
        };

        // set the correct lifetime
        let lifetime = if let Some(ts) = user.user_expires {
            let now = Utc::now().timestamp();
            let diff = ts - now;
            if diff < 1 {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "User has expired",
                ));
            }

            let client_lt = i64::from(client.access_token_lifetime.unsigned_abs());
            if client_lt < diff { client_lt } else { diff }
        } else {
            i64::from(client.access_token_lifetime.unsigned_abs())
        };

        let token_type = if dpop_fingerprint.is_some() {
            JwtTokenType::DPoP
        } else {
            JwtTokenType::Bearer
        };

        // The assurance level reflects the security strength of the account, not only this
        // session: with `optional_select_mfa` a user can choose between OTP and a passkey at
        // login, so anyone else could log in with a plain OTP no matter how strong this session
        // proved, and the claims must never exceed that weakest path. The ceiling is applied at
        // every issuance and revalidated on every refresh - a refresh never upgrades `acr`, it
        // can only downgrade it.
        let vars = &RauthyConfig::get().vars.mfa;
        let allow_select_mfa =
            !(user.is_admin() && vars.admin_passkey_only) && vars.optional_select_mfa;
        let should_cap_acr = allow_select_mfa && user.has_otp_enabled().await;
        let acr: Option<Acr> = if should_cap_acr {
            acr.map(|level| level.min(Acr::otp()))
        } else {
            acr
        };

        let amr = if let Some(amr) = amr {
            if let Some(acr) = acr
                && should_cap_acr
            {
                // If the security for this account was lowered since the last issued token, we
                // want to communicate that. We NEVER upgrade, only downgrade.
                downgrade_amr(acr, amr)
            } else {
                amr
            }
        } else {
            match acr {
                Some(acr) => acr
                    .amr()
                    .iter()
                    .map(|v| JwtAmrValue::from_str(v).unwrap())
                    .collect::<Vec<_>>(),
                None => {
                    if auth_code_flow == AuthCodeFlow::Yes {
                        let has_otp = user.has_otp_enabled().await;
                        let amr = if vars.optional_select_mfa && has_otp {
                            // Account security is capped by OTP in that case, even when a passkey
                            // exists.
                            JwtAmrValue::Otp
                        } else if user.has_webauthn_enabled() {
                            JwtAmrValue::Passkey
                        } else if has_otp {
                            JwtAmrValue::Otp
                        } else {
                            JwtAmrValue::Pwd
                        };
                        vec![amr]
                    } else {
                        vec![JwtAmrValue::Pwd]
                    }
                }
            }
        };

        let (jti, access_token) = Self::build_access_token(
            Some(user),
            client,
            dpop_fingerprint.clone(),
            lifetime,
            TokenScopes::new(scope.as_ref()),
            customs_access,
            sid.clone(),
            resource.as_deref(),
            None,
            device_code_flow.clone(),
            Some(auth_time.get()),
            Some(&amr),
            acr,
        )
        .await?;

        let at_hash = AtHash::for_client(access_token.as_bytes(), client)?;
        let id_token = Self::build_id_token(
            user,
            client,
            auth_time.clone(),
            dpop_fingerprint.clone(),
            at_hash,
            lifetime,
            nonce,
            &scope,
            customs_id,
            sid.clone(),
            &amr,
            acr,
        )
        .await?;
        let scope = scope.into_owned();
        let refresh_token = if client.allow_refresh_token() {
            Some(
                Self::build_refresh_token(
                    user,
                    dpop_fingerprint,
                    client,
                    auth_time,
                    &amr,
                    acr,
                    Duration::from_secs(lifetime as u64),
                    scopes.map(TokenScopes::new),
                    user.has_webauthn_enabled(),
                    device_code_flow,
                    sid,
                    resource.as_deref(),
                    jti,
                    consent_check,
                )
                .await?,
            )
        } else {
            None
        };

        Ok(Self {
            access_token,
            token_type,
            id_token: Some(id_token),
            expires_in: client.access_token_lifetime,
            refresh_token,
            scope: Some(scope),
            issued_token_type: None,
        })
    }
}

fn downgrade_amr(acr: Acr, amr: Vec<JwtAmrValue>) -> Vec<JwtAmrValue> {
    let has = |value| amr.contains(&value);
    let level = if has(JwtAmrValue::Passkey) {
        Some(match (has(JwtAmrValue::Uv), has(JwtAmrValue::Hwk)) {
            (false, false) => Acr::Three,
            (true, false) => Acr::Four,
            (false, true) => Acr::Five,
            (true, true) => Acr::Six,
        })
    } else if has(JwtAmrValue::Pwd) && (has(JwtAmrValue::Otp) || has(JwtAmrValue::Mfa)) {
        Some(Acr::Two)
    } else if has(JwtAmrValue::Pwd) {
        Some(Acr::One)
    } else {
        None
    };
    if level.is_some_and(|level| level > acr) {
        acr.amr()
            .iter()
            .map(|v| JwtAmrValue::from_str(v).unwrap())
            .collect()
    } else {
        amr
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_downgrade_amr_never_upgrades() {
        let weak = vec![JwtAmrValue::Pwd];
        assert_eq!(downgrade_amr(Acr::Two, weak.clone()), weak);
        let strong = vec![
            JwtAmrValue::Mfa,
            JwtAmrValue::Passkey,
            JwtAmrValue::Hwk,
            JwtAmrValue::Uv,
        ];
        assert_eq!(
            downgrade_amr(Acr::Two, strong),
            vec![JwtAmrValue::Pwd, JwtAmrValue::Otp]
        );
        let generic = vec![JwtAmrValue::Pwd, JwtAmrValue::Mfa];
        assert_eq!(downgrade_amr(Acr::Two, generic.clone()), generic);
    }

    #[test]
    fn test_at_hash() {
        let ref_token =
            b"YmJiZTAwYmYtMzgyOC00NzhkLTkyOTItNjJjNDM3MGYzOWIy9sFhvH8K_x8UIHj1osisS57f5DduL";

        let sha256 = AtHash::build(ref_token, AtHashAlg::Sha256);
        assert_eq!(&sha256.0, "xsZZrUssMXjL3FBlzoSh2g");

        let sha384 = AtHash::build(ref_token, AtHashAlg::Sha384);
        assert_eq!(&sha384.0, "adt46pcdiB-l6eTNifgoVM-5AIJAxq84");

        let sha512 = AtHash::build(ref_token, AtHashAlg::Sha512);
        assert_eq!(&sha512.0, "p2LHG4H-8pYDc0hyVOo3iIHvZJUqe9tbj3jESOuXbkY");

        // the first 32 of the 64 bytes of `hashlib.shake_256(ref_token)`
        let shake256 = AtHash::build(ref_token, AtHashAlg::Shake256);
        assert_eq!(&shake256.0, "sB_U72jyb0WgtX8TsVoqJnm6CD295W9gfSDRxkilB3I");
    }

    #[test]
    fn test_at_hash_uses_id_token_alg() {
        let cases = [
            ("EdDSA", AtHashAlg::Sha512),
            ("ML-DSA-65", AtHashAlg::Shake256),
        ];
        for (id_token_alg, expected) in cases {
            let client = Client {
                access_token_alg: "RS256".to_string(),
                id_token_alg: id_token_alg.to_string(),
                ..Default::default()
            };
            let at_hash = AtHash::for_client(b"token", &client).unwrap();
            assert_eq!(
                at_hash.0,
                AtHash::build(b"token", expected).0,
                "{id_token_alg}"
            );
        }
    }
}
