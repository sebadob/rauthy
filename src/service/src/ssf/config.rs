//! SSF stream configuration protocol types.

use rauthy_api_types::clients::SsfStreamRequestResponse;
pub use rauthy_api_types::ssf::SsfDefaultSubjects;
use rauthy_common::regex::RE_URI;
use rauthy_common::validation::validate_https_url;
use rauthy_error::ErrorResponse;
use rauthy_jwt::ssf::SsfAudience;
use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};

/// The delivery configuration of an SSF stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum SsfDelivery {
    /// Push delivery over HTTP POST.
    #[serde(rename = "urn:ietf:rfc:8935")]
    Push {
        endpoint_url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        authorization_header: Option<String>,
    },
    /// Poll delivery through a transmitter-owned endpoint.
    #[serde(rename = "urn:ietf:rfc:8936")]
    Poll { endpoint_url: String },
}

impl SsfDelivery {
    fn validate(&self) -> Result<(), ErrorResponse> {
        match self {
            Self::Push {
                endpoint_url,
                authorization_header,
            } => {
                validate_endpoint_url(endpoint_url)?;
                if let Some(header) = authorization_header
                    && (header.is_empty() || HeaderValue::from_str(header).is_err())
                {
                    return Err(ErrorResponse::bad_request(
                        "SSF `authorization_header` must be a valid HTTP header value",
                    ));
                }
                Ok(())
            }
            Self::Poll { endpoint_url } => validate_endpoint_url(endpoint_url),
        }
    }
}

/// Validates the admin representation of the single client-owned stream.
/// Poll streams ignore and clear both push-only fields on write.
pub(crate) fn validate_stream_request(
    request: &SsfStreamRequestResponse,
) -> Result<(), ErrorResponse> {
    if !request.is_push {
        return Ok(());
    }

    let endpoint = request.push_uri.trim();
    let credentials = request.credentials.trim();

    if endpoint.is_empty() {
        return Err(ErrorResponse::bad_request(
            "SSF push streams require `push_uri`",
        ));
    }
    if !endpoint.is_empty() {
        validate_endpoint_url(endpoint)?;
    }

    if credentials.is_empty() {
        return Err(ErrorResponse::bad_request(
            "SSF push streams require `credentials`",
        ));
    }
    if !credentials.is_empty() {
        if !RE_URI.is_match(credentials) {
            return Err(ErrorResponse::bad_request(
                "SSF `credentials` contains invalid characters",
            ));
        }
        HeaderValue::from_str(&format!("Bearer {credentials}")).map_err(|_| {
            ErrorResponse::bad_request("SSF `credentials` must be a valid bearer credential")
        })?;
    }

    Ok(())
}

/// The SSF stream configuration object from section 8.1.1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SsfStreamConfig {
    pub stream_id: String,
    pub iss: String,
    pub aud: SsfAudience,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events_supported: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events_requested: Option<Vec<String>>,
    pub events_delivered: Vec<String>,
    pub delivery: SsfDelivery,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_verification_interval: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactivity_timeout: Option<u64>,
}

impl SsfStreamConfig {
    /// Validates stream identifiers, event sets, URLs, and delivery credentials.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid required values, non-HTTPS endpoints outside local development,
    /// invalid authorization headers, or event delivery outside the supported and requested sets.
    pub fn validate(&self) -> Result<(), ErrorResponse> {
        if self.stream_id.is_empty() {
            return Err(ErrorResponse::bad_request(
                "SSF `stream_id` must not be empty",
            ));
        }
        validate_issuer(&self.iss)?;
        self.aud.validate()?;
        self.delivery.validate()?;

        validate_event_list(&self.events_delivered, "events_delivered")?;
        if let Some(events) = &self.events_supported {
            validate_event_list(events, "events_supported")?;
            if self
                .events_delivered
                .iter()
                .any(|event| !events.contains(event))
            {
                return Err(ErrorResponse::bad_request(
                    "SSF `events_delivered` must be a subset of `events_supported`",
                ));
            }
        }
        if let Some(events) = &self.events_requested {
            validate_event_list(events, "events_requested")?;
            if self
                .events_delivered
                .iter()
                .any(|event| !events.contains(event))
            {
                return Err(ErrorResponse::bad_request(
                    "SSF `events_delivered` must be a subset of `events_requested`",
                ));
            }
        }
        Ok(())
    }
}

fn validate_event_list(events: &[String], field: &str) -> Result<(), ErrorResponse> {
    for event in events {
        if event.is_empty()
            || event.chars().any(char::is_whitespace)
            || reqwest::Url::parse(event).is_err()
        {
            return Err(ErrorResponse::bad_request(format!(
                "SSF `{field}` contains an invalid event type URI"
            )));
        }
    }
    Ok(())
}

fn validate_issuer(value: &str) -> Result<(), ErrorResponse> {
    validate_endpoint_url(value)?;
    let url = reqwest::Url::parse(value)
        .map_err(|_| ErrorResponse::bad_request("invalid SSF issuer URL"))?;
    if url.query().is_some() {
        return Err(ErrorResponse::bad_request(
            "SSF `iss` must not contain a query component",
        ));
    }
    Ok(())
}

fn validate_endpoint_url(value: &str) -> Result<(), ErrorResponse> {
    #[cfg(debug_assertions)]
    if is_local_http_url(value) {
        return Ok(());
    }
    validate_https_url(value)
        .map(|_| ())
        .map_err(|err| ErrorResponse::bad_request(format!("invalid SSF endpoint URL: {err}")))
}

#[cfg(debug_assertions)]
fn is_local_http_url(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT: &str = "https://schemas.openid.net/secevent/caep/event-type/session-revoked";

    fn config(delivery: SsfDelivery) -> SsfStreamConfig {
        SsfStreamConfig {
            stream_id: "stream-1".to_string(),
            iss: "https://idp.example.com".to_string(),
            aud: SsfAudience::single("client-1"),
            events_supported: Some(vec![EVENT.to_string()]),
            events_requested: Some(vec![EVENT.to_string()]),
            events_delivered: vec![EVENT.to_string()],
            delivery,
            min_verification_interval: None,
            description: None,
            inactivity_timeout: None,
        }
    }

    #[test]
    fn push_and_poll_configs_validate() {
        let push = config(SsfDelivery::Push {
            endpoint_url: "https://receiver.example.com/ssf".to_string(),
            authorization_header: Some("Bearer secret".to_string()),
        });
        push.validate().unwrap();

        let poll = config(SsfDelivery::Poll {
            endpoint_url: "https://idp.example.com/ssf/poll/stream-1".to_string(),
        });
        poll.validate().unwrap();
    }

    #[test]
    fn delivery_methods_round_trip() -> Result<(), ErrorResponse> {
        let push = SsfDelivery::Push {
            endpoint_url: "https://receiver.example.com/ssf".to_string(),
            authorization_header: Some("Bearer secret".to_string()),
        };
        let value = serde_json::to_value(&push)?;
        assert_eq!(value["method"], "urn:ietf:rfc:8935");
        let decoded: SsfDelivery = serde_json::from_value(value)?;
        assert_eq!(decoded, push);

        let poll = SsfDelivery::Poll {
            endpoint_url: "https://idp.example.com/ssf/poll/stream-1".to_string(),
        };
        let value = serde_json::to_value(&poll)?;
        assert_eq!(value["method"], "urn:ietf:rfc:8936");
        let decoded: SsfDelivery = serde_json::from_value(value)?;
        assert_eq!(decoded, poll);
        Ok(())
    }

    #[test]
    fn stream_config_rejects_invalid_delivery_and_event_sets() {
        let insecure = config(SsfDelivery::Push {
            endpoint_url: "http://receiver.example.com/ssf".to_string(),
            authorization_header: None,
        });
        assert!(insecure.validate().is_err());

        let invalid_header = config(SsfDelivery::Push {
            endpoint_url: "https://receiver.example.com/ssf".to_string(),
            authorization_header: Some("Bearer\nsecret".to_string()),
        });
        assert!(invalid_header.validate().is_err());

        let mut wrong_events = config(SsfDelivery::Poll {
            endpoint_url: "https://idp.example.com/ssf/poll/stream-1".to_string(),
        });
        wrong_events.events_delivered = vec![
            "https://schemas.openid.net/secevent/caep/event-type/credential-change".to_string(),
        ];
        assert!(wrong_events.validate().is_err());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn local_development_endpoint_is_explicitly_allowed() {
        let local = config(SsfDelivery::Push {
            endpoint_url: "http://127.0.0.1:8080/ssf".to_string(),
            authorization_header: None,
        });
        local.validate().unwrap();
    }
}
