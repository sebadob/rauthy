// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::entity::atproto::dpop;
use rauthy_api_types::atproto::{OAuthAuthorizationServerMetadata, OAuthTokenResponse};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use reqwest::header::{CONTENT_TYPE, HeaderValue};

/// The scopes requested for every ATProto login, including the email transition scope that
/// makes the PDS return the user's email in `getSession`.
pub const SCOPES: [&str; 3] = ["transition:email", "atproto", "transition:generic"];

/// Educated guess for the encoded size of a PAR / token form so building it avoids reallocs. The
/// largest fields are the client id (the metadata URL) and the code / verifier. A too small value
/// only costs a realloc, so this is a hint, not a correctness bound.
const FORM_CAPACITY: usize = 512;

/// The parameters of one pushed authorization request (RFC 9126).
pub struct ParRequest<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub state: &'a str,
    pub code_challenge: &'a str,
    pub login_hint: Option<&'a str>,
}

/// The parameters of one authorization code token exchange (RFC 6749 § 4.1.3).
pub struct TokenRequest<'a> {
    pub client_id: &'a str,
    pub redirect_uri: &'a str,
    pub code: &'a str,
    pub code_verifier: &'a str,
}

/// Pushes the authorization request parameters to the server and returns the `request_uri`
/// to redirect the user to.
///
/// # Errors
///
/// For a server without a PAR endpoint, an unsupported client auth method, or a failed request.
pub async fn pushed_authorization_request(
    metadata: &OAuthAuthorizationServerMetadata,
    dpop_key: &[u8],
    req: ParRequest<'_>,
) -> Result<String, ErrorResponse> {
    let endpoint = metadata
        .pushed_authorization_request_endpoint
        .as_ref()
        .ok_or_else(|| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                "the server requires PAR but provides no endpoint",
            )
        })?;
    validate_public_auth(metadata)?;

    let mut form = form_urlencoded::Serializer::new(String::with_capacity(FORM_CAPACITY));
    form.append_pair("client_id", req.client_id);
    form.append_pair("response_type", "code");
    form.append_pair("redirect_uri", req.redirect_uri);
    form.append_pair("state", req.state);
    form.append_pair("scope", &SCOPES.join(" "));
    form.append_pair("code_challenge", req.code_challenge);
    form.append_pair("code_challenge_method", "S256");
    if let Some(login_hint) = req.login_hint {
        form.append_pair("login_hint", login_hint);
    }

    let response = dpop::send(
        post_form(endpoint, form.finish())?,
        dpop_key,
        req.state,
        true,
    )
    .await?;
    if response.status != 201 {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!(
                "PAR failed with status {}: {}",
                response.status,
                String::from_utf8_lossy(&response.body),
            ),
        ));
    }

    let parsed: ParResponse = serde_json::from_slice(&response.body)?;
    Ok(parsed.request_uri)
}

/// Exchanges the authorization code for the token response.
///
/// # Errors
///
/// For an unsupported client auth method or a failed token request.
pub async fn exchange_code(
    metadata: &OAuthAuthorizationServerMetadata,
    dpop_key: &[u8],
    nonce_key: &str,
    req: TokenRequest<'_>,
) -> Result<OAuthTokenResponse, ErrorResponse> {
    validate_public_auth(metadata)?;

    let mut form = form_urlencoded::Serializer::new(String::with_capacity(FORM_CAPACITY));
    form.append_pair("client_id", req.client_id);
    form.append_pair("grant_type", "authorization_code");
    form.append_pair("code", req.code);
    form.append_pair("redirect_uri", req.redirect_uri);
    form.append_pair("code_verifier", req.code_verifier);

    let response = dpop::send(
        post_form(&metadata.token_endpoint, form.finish())?,
        dpop_key,
        nonce_key,
        true,
    )
    .await?;
    if response.status != 200 {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            format!(
                "token exchange failed with status {}: {}",
                response.status,
                String::from_utf8_lossy(&response.body),
            ),
        ));
    }

    Ok(serde_json::from_slice(&response.body)?)
}

/// Rauthy is a public client and authenticates with `none`, which the server must support.
fn validate_public_auth(metadata: &OAuthAuthorizationServerMetadata) -> Result<(), ErrorResponse> {
    let supported = metadata
        .token_endpoint_auth_methods_supported
        .as_ref()
        .is_some_and(|methods| methods.iter().any(|method| method == "none"));
    if !supported {
        return Err(ErrorResponse::new(
            ErrorResponseType::Internal,
            "unsupported token endpoint auth method",
        ));
    }
    Ok(())
}

fn post_form(url: &str, body: String) -> Result<reqwest::Request, ErrorResponse> {
    rauthy_common::http_client()
        .post(url)
        .header(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        )
        .body(body)
        .build()
        .map_err(|err| {
            ErrorResponse::new(
                ErrorResponseType::Internal,
                format!("failed to build request: {err}"),
            )
        })
}

#[derive(serde::Deserialize)]
struct ParResponse {
    request_uri: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rauthy_api_types::atproto::OAuthAuthorizationServerMetadata;

    /// A server that requires PAR but offers no endpoint must fail cleanly, never panic.
    #[tokio::test]
    async fn test_par_without_endpoint_is_an_error() {
        let metadata = OAuthAuthorizationServerMetadata {
            issuer: "https://as.example.com".to_string(),
            authorization_endpoint: "https://as.example.com/authorize".to_string(),
            token_endpoint: "https://as.example.com/token".to_string(),
            pushed_authorization_request_endpoint: None,
            authorization_response_iss_parameter_supported: None,
            token_endpoint_auth_methods_supported: Some(vec!["none".to_string()]),
            dpop_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
            protected_resources: None,
        };

        let err = pushed_authorization_request(
            &metadata,
            &[],
            ParRequest {
                client_id: "rauthy",
                redirect_uri: "https://app.example.com/callback",
                state: "state",
                code_challenge: "challenge",
                login_hint: None,
            },
        )
        .await
        .expect_err("PAR without an endpoint must be an error");
        assert!(err.message.contains("PAR"), "{}", err.message);
    }
}
