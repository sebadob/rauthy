use cryptr::utils::secure_random_alnum;
use rauthy_api_types::auth_providers::ProviderFormPostRequest;
use rauthy_common::regex::{RE_ALNUM, RE_URI, RE_USER_NAME};
use rauthy_data::entity::auth_providers::apple::AppleFormPost;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Deserialize;

const CALLBACK_PATH: &str = "/auth/v1/providers/callback";

#[derive(Default, Deserialize)]
struct AppleUser {
    #[serde(default)]
    name: AppleUserName,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppleUserName {
    first_name: Option<String>,
    last_name: Option<String>,
}

/// Takes the `form_post` authorization response from Apple and returns the location of the
/// callback page that finishes the login.
///
/// This request is cross-site and has no session, so nobody is logged in here. The response is
/// only stored for the login it names, and only the first one for it.
pub async fn form_post(payload: ProviderFormPostRequest) -> Result<String, ErrorResponse> {
    let code = payload.code.unwrap_or_default();
    let error = payload.error.unwrap_or_default();
    let is_valid = if error.is_empty() {
        code.len() <= 512 && RE_URI.is_match(&code)
    } else {
        error.len() <= 64 && error.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    if !is_valid || payload.state.len() != 32 || !RE_ALNUM.is_match(&payload.state) {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "invalid form_post response",
        ));
    }

    let Some(nonce) = AppleFormPost::accept(&payload.state).await? else {
        return Ok(format!("{CALLBACK_PATH}?error=callback_expired"));
    };
    if !error.is_empty() {
        return Ok(format!("{CALLBACK_PATH}?error={error}"));
    }

    let (given_name, family_name) = names(payload.user.as_deref());
    let post = AppleFormPost {
        ticket: secure_random_alnum(32),
        code,
        nonce,
        given_name,
        family_name,
    };
    post.save(&payload.state).await?;

    Ok(format!(
        "{}?state={}&code={}",
        CALLBACK_PATH, payload.state, post.ticket
    ))
}

/// The name comes from the browser and is not signed. An invalid part is dropped instead of
/// failing the login.
fn names(user: Option<&str>) -> (Option<String>, Option<String>) {
    let name = user
        .and_then(|user| serde_json::from_str::<AppleUser>(user).ok())
        .unwrap_or_default()
        .name;
    let valid = |part: Option<String>| part.filter(|part| RE_USER_NAME.is_match(part));

    (valid(name.first_name), valid(name.last_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_names() {
        let maria = Some("Maria".to_string());
        let ruiz = Some("Ruiz".to_string());

        let user = r#"{"name":{"firstName":"Maria","lastName":"Ruiz"},"email":"m@example.com"}"#;
        assert_eq!(names(Some(user)), (maria.clone(), ruiz.clone()));
        let user = r#"{"name":{"firstName":"Maria"}}"#;
        assert_eq!(names(Some(user)), (maria, None));
        let user = r#"{"name":{"firstName":"<script>","lastName":"Ruiz"}}"#;
        assert_eq!(names(Some(user)), (None, ruiz));

        assert_eq!(names(Some("not json")), (None, None));
        assert_eq!(names(None), (None, None));
    }
}
