use cryptr::utils::secure_random_alnum;
use rauthy_api_types::auth_providers::ProviderFormPostRequest;
use rauthy_common::constants::UPSTREAM_AUTH_CALLBACK_ID_LEN;
use rauthy_common::regex::{RE_ALNUM, RE_OAUTH_ERROR, RE_URI, RE_USER_NAME};
use rauthy_data::entity::auth_provider_apple::{
    AuthProviderCallbackApple, AuthProviderCallbackApplePost,
};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// The callback page of the UI, which finishes every upstream login.
const CALLBACK_PATH: &str = "/auth/v1/providers/callback";
/// Upper bound in bytes for an authorization code. Apple's are far shorter.
const CODE_MAX_LEN: usize = 512;
/// Upper bound in bytes for the `user` JSON, which only carries a name and an email.
const USER_MAX_LEN: usize = 1024;
/// What the callback page shows when a response belongs to no open login: the login is unknown,
/// has expired, is no Apple login, or already got its response.
const ERROR_EXPIRED: &str = "callback_expired";

#[derive(Serialize)]
struct CallbackQuery<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

/// The `user` of an Apple `form_post`. The `email` in it is ignored on purpose: it is sent by
/// the browser, and only the `id_token` says which address belongs to the user.
#[derive(Deserialize)]
struct AppleUser<'a> {
    #[serde(borrow, default)]
    name: Option<AppleUserName<'a>>,
}

#[derive(Deserialize)]
struct AppleUserName<'a> {
    #[serde(borrow, default, rename = "firstName")]
    first_name: Option<Cow<'a, str>>,
    #[serde(borrow, default, rename = "lastName")]
    last_name: Option<Cow<'a, str>>,
}

/// Takes the `form_post` authorization response of an upstream provider and returns the location
/// of the callback page that finishes the login.
///
/// The browser sends this request cross-site, so it comes without any cookie and without a
/// session. Nothing is trusted here and no login is completed: the response is only stored for
/// the login it names, and only the first one for it. The authorization code stays on the
/// server, the browser gets a ticket for it instead.
///
/// # Errors
///
/// `BadRequest` with a fixed message for a malformed response. It never contains the code.
pub async fn form_post(payload: ProviderFormPostRequest) -> Result<String, ErrorResponse> {
    let invalid = || {
        ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "invalid form_post response",
        )
    };

    // The shape is checked before anything is looked up, so a malformed request can neither
    // use up the response of a login nor cause any work.
    if payload.state.len() != UPSTREAM_AUTH_CALLBACK_ID_LEN || !RE_ALNUM.is_match(&payload.state) {
        return Err(invalid());
    }
    let code = payload.code.as_deref().filter(|code| !code.is_empty());
    let error = payload.error.as_deref().filter(|error| !error.is_empty());
    match (code, error) {
        (Some(code), None) if code.len() <= CODE_MAX_LEN && RE_URI.is_match(code) => {}
        (None, Some(error)) if RE_OAUTH_ERROR.is_match(error) => {}
        _ => return Err(invalid()),
    }

    if !AuthProviderCallbackApple::delete_post_slot(&payload.state).await? {
        return callback_location(&CallbackQuery {
            state: None,
            code: None,
            error: Some(ERROR_EXPIRED),
        });
    }

    // A cancelled login has used up its response: nothing is stored, and a later response for
    // the same login finds no slot.
    let Some(code) = code else {
        return callback_location(&CallbackQuery {
            state: None,
            code: None,
            error,
        });
    };

    let (given_name, family_name) = names(payload.user.as_deref());
    let post = AuthProviderCallbackApplePost {
        ticket: secure_random_alnum(32),
        code: code.to_string(),
        given_name,
        family_name,
    };
    post.insert(&payload.state).await?;

    callback_location(&CallbackQuery {
        state: Some(&payload.state),
        code: Some(&post.ticket),
        error: None,
    })
}

fn callback_location(query: &CallbackQuery) -> Result<String, ErrorResponse> {
    let query = serde_urlencoded::to_string(query).map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Internal,
            format!("Cannot build the callback location: {err}"),
        )
    })?;
    Ok(format!("{CALLBACK_PATH}?{query}"))
}

/// The given and family name of the `user` JSON Apple sends on the first consent.
///
/// The value comes from the browser and is not signed by anyone, so it is treated as plain user
/// input: anything that is too big, no JSON or no valid name is dropped without failing the
/// login, and each part counts on its own.
fn names(user: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(name) = user
        .filter(|user| user.len() <= USER_MAX_LEN)
        .and_then(|user| serde_json::from_str::<AppleUser>(user).ok())
        .and_then(|user| user.name)
    else {
        return (None, None);
    };
    let valid = |part: Option<Cow<str>>| {
        part.map(|part| part.trim().to_string())
            .filter(|part| RE_USER_NAME.is_match(part))
    };

    (valid(name.first_name), valid(name.last_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_names() {
        let both = r#"{"name":{"firstName":"Maria","lastName":"Ruiz"},"email":"m@example.com"}"#;
        assert_eq!(
            names(Some(both)),
            (Some("Maria".to_string()), Some("Ruiz".to_string()))
        );

        // each part counts on its own
        assert_eq!(
            names(Some(r#"{"name":{"firstName":" Maria "}}"#)),
            (Some("Maria".to_string()), None)
        );
        assert_eq!(
            names(Some(r#"{"name":{"lastName":"Ruiz"}}"#)),
            (None, Some("Ruiz".to_string()))
        );
        // a part that is no valid name is dropped, the other one stays
        assert_eq!(
            names(Some(
                r#"{"name":{"firstName":"<script>alert(1)</script>","lastName":"Ruiz"}}"#
            )),
            (None, Some("Ruiz".to_string()))
        );
        assert_eq!(
            names(Some(r#"{"name":{"firstName":"","lastName":"Ruiz"}}"#)),
            (None, Some("Ruiz".to_string()))
        );

        for user in [
            None,
            Some(""),
            Some("not json"),
            Some("{}"),
            Some(r#"{"name":null}"#),
            Some(r#"{"name":"Maria Ruiz"}"#),
            Some(r#"{"email":"m@example.com"}"#),
        ] {
            assert_eq!(names(user), (None, None), "{user:?}");
        }

        let too_big = format!(
            r#"{{"name":{{"firstName":"Maria","lastName":"Ruiz"}},"email":"{}"}}"#,
            "a".repeat(USER_MAX_LEN)
        );
        assert_eq!(names(Some(&too_big)), (None, None));
    }

    #[test]
    fn test_callback_location() {
        let location = callback_location(&CallbackQuery {
            state: Some("State123"),
            code: Some("Ticket456"),
            error: None,
        })
        .unwrap();
        assert_eq!(
            location,
            "/auth/v1/providers/callback?state=State123&code=Ticket456"
        );

        let location = callback_location(&CallbackQuery {
            state: None,
            code: None,
            error: Some("user_cancelled_authorize"),
        })
        .unwrap();
        assert_eq!(
            location,
            "/auth/v1/providers/callback?error=user_cancelled_authorize"
        );
    }
}
