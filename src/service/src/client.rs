use crate::ssf::SsfActor;
use crate::ssf::config::validate_stream_request;
use cryptr::EncValue;
use rauthy_api_types::clients::{
    ClientSecretResponse, SsfStreamRequestResponse, UpdateClientRequest,
};
use rauthy_api_types::oidc::GrantType;
use rauthy_common::validation::validate_redirect_uri;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_scim::ClientScim;
use rauthy_data::entity::ssf::stream::{SsfStream, SsfStreamNew};
use rauthy_data::rauthy_config::{RauthyConfig, VarsSsf};
use rauthy_error::{ErrorResponse, ErrorResponseType};

enum SsfStreamUpdate {
    Preserve,
    Delete,
    Upsert(SsfStreamNew),
}

fn ssf_update_action(
    vars: &VarsSsf,
    client_id: String,
    request: Option<SsfStreamRequestResponse>,
) -> Result<SsfStreamUpdate, ErrorResponse> {
    if !vars.enable {
        return if request.is_some() {
            Err(ErrorResponse::new(
                ErrorResponseType::Disabled,
                "SSF is disabled",
            ))
        } else {
            Ok(SsfStreamUpdate::Preserve)
        };
    }
    match request {
        Some(request) => {
            validate_stream_request(&request)?;
            let SsfStreamRequestResponse {
                push_uri,
                is_push,
                credentials,
            } = request;
            let (push_uri, credentials) = if is_push {
                (push_uri.trim().to_string(), credentials.trim().to_string())
            } else {
                (String::new(), String::new())
            };
            Ok(SsfStreamUpdate::Upsert(SsfStreamNew {
                client_id,
                push_uri,
                is_push,
                credentials,
            }))
        }
        None => Ok(SsfStreamUpdate::Delete),
    }
}

/// Returns `true` inside `Option<(ClientScim, bool)>` if `ClientScim`
/// has been updated and therefore needs a full sync.
pub async fn update_client(
    id: String,
    client_req: UpdateClientRequest,
) -> Result<(Client, Option<(ClientScim, bool)>), ErrorResponse> {
    Client::validate_token_alg(&client_req.access_token_alg)?;
    Client::validate_token_alg(&client_req.id_token_alg)?;

    let mut client = Client::find(id).await?;

    client.name = client_req.name;
    if client_req.confidential {
        // only set a new secret if this value has been changed
        if !client.confidential {
            let (_, enc) = Client::generate_new_secret()?;
            client.secret = Some(enc);
        }
    } else {
        client.secret = None;
    }
    client.confidential = client_req.confidential;

    for uri in &client_req.redirect_uris {
        validate_redirect_uri(uri, true, true)?;
    }
    for uri in client_req.post_logout_redirect_uris.iter().flatten() {
        validate_redirect_uri(uri, true, true)?;
    }
    client.redirect_uris = client_req.redirect_uris.join(",");
    client.post_logout_redirect_uris = client_req.post_logout_redirect_uris.map(|u| u.join(","));
    client.allowed_origins = client_req.allowed_origins.map(|o| o.join(","));

    client.enabled = client_req.enabled;
    client.flows_enabled = GrantType::csv(&client_req.flows_enabled);

    client.access_token_alg = client_req.access_token_alg.to_string();
    client.id_token_alg = client_req.id_token_alg.to_string();

    client.auth_code_lifetime = client_req.auth_code_lifetime;
    client.access_token_lifetime = client_req.access_token_lifetime;

    let scopes_before = client.scopes;
    client.scopes = Client::sanitize_scopes(client_req.scopes).await?;
    let default_scopes_before = client.default_scopes;
    client.default_scopes = Client::sanitize_scopes(client_req.default_scopes).await?;
    let scopes_diff =
        scopes_before != client.scopes || default_scopes_before != client.default_scopes;

    client.challenge = client_req.challenges.map(|c| c.join(","));
    client.force_mfa = client_req.force_mfa;

    client.contacts = client_req.contacts.map(|c| c.join(","));
    client.client_uri = client_req.client_uri;
    client.backchannel_logout_uri = client_req.backchannel_logout_uri;
    client.restrict_group_prefix = client_req.restrict_group_prefix;
    // serialized as bytes, see `Client.claims`; validated on the request as a
    // size-capped JSON object via `validate_claims`
    client.claims = match client_req.claims {
        Some(claims) => Some(serde_json::to_vec(&claims)?),
        None => None,
    };
    client.claims_at_root = client_req.claims_at_root;
    client.actor_same_client = client_req.actor_same_client;
    client.allowed_resources = client_req
        .allowed_resources
        .map(|r| r.join(","))
        .filter(|r| !r.is_empty());
    client.default_aud = client_req
        .default_aud
        .map(|a| a.join(","))
        .filter(|a| !a.is_empty());
    client.consent = Client::validate_consent(client_req.consent)?;

    let ssf_update = ssf_update_action(
        &RauthyConfig::get().vars.ssf,
        client.id.clone(),
        client_req.ssf,
    )?;

    client.save().await?;

    let scim = if let Some(scim_req) = client_req.scim {
        let base_uri = scim_req
            .base_uri
            .strip_suffix("/")
            .map(String::from)
            .unwrap_or(scim_req.base_uri);

        if let Some(scim_before) = ClientScim::find_opt(client.id.clone()).await? {
            let scim_new = ClientScim {
                client_id: scim_before.client_id.clone(),
                bearer_token: scim_req.bearer_token.clone(),
                base_uri,
                sync_groups: scim_req.sync_groups,
                group_sync_prefix: scim_req.group_sync_prefix.clone(),
            };
            let needs_sync = scim_new != scim_before;

            if needs_sync {
                ClientScim::upsert(
                    scim_before.client_id,
                    &scim_req.bearer_token,
                    scim_new.base_uri.clone(),
                    scim_req.sync_groups,
                    scim_req.group_sync_prefix.clone(),
                )
                .await?;
            }

            Some((scim_new, needs_sync || scopes_diff))
        } else {
            ClientScim::upsert(
                client.id.clone(),
                &scim_req.bearer_token,
                base_uri.clone(),
                scim_req.sync_groups,
                scim_req.group_sync_prefix.clone(),
            )
            .await?;

            let scim_new = ClientScim {
                client_id: client.id.clone(),
                bearer_token: scim_req.bearer_token,
                base_uri,
                sync_groups: scim_req.sync_groups,
                group_sync_prefix: scim_req.group_sync_prefix,
            };

            Some((scim_new, true))
        }
    } else {
        ClientScim::delete(client.id.clone()).await?;
        None
    };

    let has_ssf_changed = match ssf_update {
        SsfStreamUpdate::Preserve => false,
        SsfStreamUpdate::Delete => {
            SsfStream::delete(&client.id).await?;
            true
        }
        SsfStreamUpdate::Upsert(input) => {
            SsfStream::upsert(input).await?;
            true
        }
    };
    if has_ssf_changed {
        SsfActor::sync_local_streams(&client.id).await?;
    }

    Ok((client, scim))
}

/// Returns the clients secret in cleartext.
pub async fn get_client_secret(id: String) -> Result<ClientSecretResponse, ErrorResponse> {
    let client = Client::find(id).await?;

    if !client.confidential {
        return Err(ErrorResponse::new(
            ErrorResponseType::NotFound,
            format!("'{}' is a public client", client.id),
        ));
    }
    let secret = client.get_secret_cleartext()?;

    Ok(ClientSecretResponse {
        id: client.id,
        confidential: client.confidential,
        secret,
    })
}

pub async fn generate_new_secret(
    id: String,
    cache_current_hours: Option<u8>,
    plain_secret: Option<String>,
) -> Result<ClientSecretResponse, ErrorResponse> {
    let mut client = Client::find(id).await?;

    client.cache_current_secret(cache_current_hours).await?;

    let (clear, enc) = if let Some(plain) = plain_secret {
        // an externally provisioned secret is applied the same way as a bootstrap `Plain` secret
        let enc = EncValue::encrypt(plain.as_bytes())?.into_bytes().to_vec();
        (plain, enc)
    } else {
        Client::generate_new_secret()?
    };
    client.confidential = true;
    client.secret = Some(enc);
    client.save().await?;

    Ok(ClientSecretResponse {
        id: client.id,
        confidential: true,
        secret: Some(clear),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn vars(enable: bool) -> VarsSsf {
        VarsSsf {
            enable,
            session_events: false,
            sweep_interval: Duration::from_secs(1),
            retry_interval: Duration::from_secs(1),
        }
    }

    fn request() -> SsfStreamRequestResponse {
        SsfStreamRequestResponse {
            push_uri: "https://push.example.com/events".to_string(),
            is_push: true,
            credentials: "secret".to_string(),
        }
    }

    #[test]
    fn test_ssf_update_action_rejects_config_when_globally_disabled() {
        let Err(err) = ssf_update_action(&vars(false), "client".to_string(), Some(request()))
        else {
            panic!("disabled SSF must reject configuration");
        };
        assert_eq!(err.error, ErrorResponseType::Disabled);
        assert_eq!(err.message, "SSF is disabled");

        let action = ssf_update_action(&vars(false), "client".to_string(), None)
            .expect("ordinary client updates preserve the stream");
        assert!(matches!(action, SsfStreamUpdate::Preserve));
    }

    #[test]
    fn test_ssf_update_action_when_enabled() {
        let action = ssf_update_action(&vars(true), "client".to_string(), Some(request()))
            .expect("valid push stream");
        assert!(matches!(action, SsfStreamUpdate::Upsert(_)));

        let action = ssf_update_action(&vars(true), "client".to_string(), None)
            .expect("stream deletion needs no validation");
        assert!(matches!(action, SsfStreamUpdate::Delete));
    }

    #[test]
    fn test_ssf_update_action_validates_delivery_fields() {
        let mut push = request();
        push.credentials.clear();
        assert!(
            ssf_update_action(&vars(true), "client".to_string(), Some(push)).is_err(),
            "push streams must require credentials"
        );

        let poll = SsfStreamRequestResponse {
            push_uri: "https://legacy.example.com/events".to_string(),
            is_push: false,
            credentials: "legacy-credentials".to_string(),
        };
        let action = ssf_update_action(&vars(true), "client".to_string(), Some(poll))
            .expect("poll streams use client_credentials tokens");
        let SsfStreamUpdate::Upsert(stream) = action else {
            panic!("expected a poll stream upsert");
        };
        assert!(stream.push_uri.is_empty());
        assert!(stream.credentials.is_empty());
    }
}
