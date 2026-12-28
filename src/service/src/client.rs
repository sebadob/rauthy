use cryptr::EncValue;
use rauthy_api_types::clients::{ClientSecretResponse, UpdateClientRequest};
use rauthy_api_types::oidc::GrantType;
use rauthy_common::validation::validate_redirect_uri;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_scim::ClientScim;
use rauthy_data::entity::ssf::stream::SsfStream;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};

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

    // Handle SSF stream: create, update, or delete based on the request
    if RauthyConfig::get().vars.ssf.enable {
        match client_req.ssf {
            Some(ssf_req) => {
                // Delete existing stream if present, then create new one
                if SsfStream::find_for_client(&client.id).await?.is_some() {
                    SsfStream::delete(&client.id).await?;
                }
                SsfStream::create(rauthy_data::entity::ssf::stream::SsfStreamNew {
                    client_id: client.id.clone(),
                    push_uri: ssf_req.push_uri,
                    is_push: ssf_req.is_push,
                    credentials: ssf_req.credentials,
                })
                .await?;
            }
            None => {
                // No SSF in request - delete existing stream
                SsfStream::delete(&client.id).await?;
            }
        }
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
