use crate::{ReqPrincipal, content_len_limit};
use actix_web::http::StatusCode;
use actix_web::http::header::{ACCEPT, HeaderName, HeaderValue, LOCATION, VARY};
use actix_web::mime::TEXT_HTML;
use actix_web::web::{Json, Query};
use actix_web::{HttpRequest, HttpResponse, ResponseError, delete, get, patch, post, put, web};
use jiff::Timestamp;
use rauthy_api_types::PatchOp;
use rauthy_api_types::generic::{PaginationParams, PasswordPolicyResponse};
use rauthy_api_types::oidc::PasswordResetResponse;
use rauthy_api_types::users::*;
use rauthy_common::constants::{
    COOKIE_MFA, HEADER_ALLOW_ALL_ORIGINS, HEADER_HTML, HEADER_JSON, PWD_CSRF_HEADER,
    PWD_RESET_COOKIE, RAUTHY_ADMIN_ROLE, TEXT_TURTLE, VARY_LOCALE,
};
use rauthy_common::language::Language;
use rauthy_common::utils::real_ip_from_req;
use rauthy_data::acr::Acr;
use rauthy_data::api_cookie::ApiCookie;
use rauthy_data::email::email_registered_already::send_email_registered_already;
use rauthy_data::email::notification::send_email_passkey_removed;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::browser_id::BrowserId;
use rauthy_data::entity::clients::Client;
use rauthy_data::entity::clients_scim::ClientScim;
use rauthy_data::entity::continuation_token::ContinuationToken;
use rauthy_data::entity::devices::DeviceEntity;
use rauthy_data::entity::email_rate_limit::EmailRateLimit;
use rauthy_data::entity::groups::Group;
use rauthy_data::entity::login_locations::LoginLocation;
use rauthy_data::entity::mfa_mod_token::MfaModToken;
use rauthy_data::entity::one_time_password::{
    self, OneTimePassword, OtpAdditionalData, OtpServiceReq,
};
use rauthy_data::entity::password::PasswordPolicy;
use rauthy_data::entity::pictures::{PICTURE_STORAGE_TYPE, PictureStorage, UserPicture};
use rauthy_data::entity::pow::PowEntity;
use rauthy_data::entity::principal::Principal;
use rauthy_data::entity::refresh_tokens::RefreshToken;
use rauthy_data::entity::sessions::Session;
use rauthy_data::entity::theme::ThemeCssFull;
use rauthy_data::entity::tos::ToS;
use rauthy_data::entity::tos_user_accept::ToSUserAccept;
use rauthy_data::entity::user_attr::{UserAttrConfigEntity, UserAttrValueEntity};
use rauthy_data::entity::user_consents::{ConsentRevoked, UserConsent};
use rauthy_data::entity::user_revoke::UserRevoke;
use rauthy_data::entity::users::{AccountType, User};
use rauthy_data::entity::users_values::UserValues;
use rauthy_data::entity::webauthn;
use rauthy_data::entity::webauthn::auth_data::WebauthnAdditionalData;
use rauthy_data::entity::webauthn::auth_req::WebauthnServiceReq;
use rauthy_data::entity::webauthn::passkey::PasskeyEntity;
use rauthy_data::entity::webids::WebId;
use rauthy_data::events::event::{ConsentRevokedBy, ConsentTarget, Event};
use rauthy_data::html::HtmlCached;
use rauthy_data::html::templates::{Error3Html, ErrorHtml, UserRevokeHtml};
use rauthy_data::ipgeo;
use rauthy_data::ipgeo::get_location;
use rauthy_data::rauthy_config::{RauthyConfig, UserValueConfigValue, VarsUserValuesConfig};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_jwt::claims::{JwtCommonClaims, JwtTokenType};
use rauthy_jwt::ssf::{
    CaepOptionalClaims, CredentialChangeEvent, CredentialChangeType, CredentialType, SsfClaims,
    new_claims,
};
use rauthy_jwt::token::JwtToken;
use rauthy_metrics::{AuthFlow, LOGIN_COMPLETE, LOGIN_SUCCESS, LoginMethod, POW_SOLVE_DURATION};
use rauthy_service::oidc::helpers::get_bearer_token_from_header;
use rauthy_service::oidc::logout;
use rauthy_service::password_reset;
use rauthy_service::ssf::{SsfActor, SsfAssuranceLevel};
use rauthy_service::user_values_validator::UserValuesValidator;
use spow::pow::Pow;
use std::cmp::max;
use std::collections::HashMap;
use std::net::IpAddr;
use std::str::FromStr;
use std::time::Duration;
use tokio::task;
use tracing::{debug, error, info, warn};
use validator::Validate;

/// Returns all existing users
///
/// This endpoint will switch from simply returning all existing users to a server side pagination
/// dynamically, depending on the threshold set via `SSP_THRESHOLD`.
/// If the response contains all existing users, the status code will be an HTTP 200.
/// If the backend is in server side pagination mode, it will return an HTTP 206.
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    get,
    path = "/users",
    tag = "users",
    params(PaginationParams),
    responses(
        (status = 200, description = "Ok", body = [UserResponseSimple]),
        (status = 206, description = "PartialContent", body = [UserResponse]),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
    ),
)]
#[get("/users")]
pub async fn get_users(
    principal: ReqPrincipal,
    Query(params): Query<PaginationParams>,
) -> Result<HttpResponse, ErrorResponse> {
    // Group admins see the full (minified) user list as well. The
    // per-user write scoping is enforced on the individual modify endpoints, never
    // here, so list visibility intentionally does not imply mutate permission.
    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Read)?;
    params.validate()?;

    let user_count = User::count().await?;
    let ssp_threshold = RauthyConfig::get().vars.server.ssp_threshold;
    if user_count >= i64::from(ssp_threshold) {
        let page_size = i64::from(max(params.page_size.unwrap_or(20), ssp_threshold));
        let offset = i64::from(params.offset.unwrap_or(0));
        let backwards = params.backwards.unwrap_or(false);
        let continuation_token = if let Some(token) = &params.continuation_token {
            Some(ContinuationToken::from_str(token.as_str())?)
        } else {
            None
        };

        let (users, continuation_token) =
            User::find_paginated(continuation_token, page_size, offset, backwards).await?;
        let x_page_count = (user_count as f64 / page_size as f64).ceil() as u32;

        if let Some(token) = continuation_token {
            Ok(HttpResponse::PartialContent()
                .insert_header(("x-user-count", user_count))
                .insert_header(("x-page-count", x_page_count))
                .insert_header(("x-page-size", page_size as u32))
                .insert_header(token.into_header_pair())
                .json(users))
        } else {
            Ok(HttpResponse::PartialContent()
                .insert_header(("x-user-count", user_count))
                .insert_header(("x-page-count", x_page_count))
                .insert_header(("x-page-size", page_size as u32))
                .json(users))
        }
    } else {
        let users = User::find_all_simple().await?;
        Ok(HttpResponse::Ok()
            .insert_header(("x-user-count", user_count))
            .json(users))
    }
}

/// Adds a new user to the database
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    post,
    path = "/users",
    tag = "users",
    request_body = NewUserRequest,
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
    ),
)]
#[post("/users")]
pub async fn post_users(
    req: HttpRequest,
    principal: ReqPrincipal,
    Json(payload): Json<NewUserRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Create)?;
    payload.validate()?;
    // A group admin may create users too, but only without any role and into at least
    // one group it manages, so the new account stays within its scope.
    principal.validate_group_admin_user_create(&payload.roles, payload.groups.as_deref())?;
    // We are not using the UserValuesValidator on purpose here.
    // When an admin registers a new user, the user details view will be shown immediately anyway,
    // and an admin may have good reason to not set some values, like e.g. the preferred username.

    let user = User::create_from_new(payload).await?;

    RauthyConfig::get()
        .tx_events
        .send_async(Event::new_user(
            user.email.clone(),
            real_ip_from_req(&req)?.to_string(),
        ))
        .await
        .unwrap();
    if user.is_admin() {
        RauthyConfig::get()
            .tx_events
            .send_async(Event::new_rauthy_admin(
                user.email.clone(),
                real_ip_from_req(&req)?.to_string(),
            ))
            .await
            .unwrap();
    }

    let cloned = user.clone();
    task::spawn(async move {
        let email = cloned.email.clone();
        if let Err(err) = ClientScim::create_update_user(cloned).await {
            error!(
                "Error during SCIM Client user create for {}: {:?}",
                email, err
            );
        }
    });

    Ok(HttpResponse::Ok().json(user.into_response(None)))
}

/// Get the configured / allowed additional custom user attribute
#[utoipa::path(
    get,
    path = "/users/attr",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserAttrConfigResponse),
        (status = 403, description = "Forbidden"),
    ),
)]
#[get("/users/attr")]
pub async fn get_cust_attr(principal: ReqPrincipal) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Read)?;

    UserAttrConfigEntity::find_all().await.map(|values| {
        HttpResponse::Ok().json(UserAttrConfigResponse {
            values: values.into_iter().map(Into::into).collect(),
        })
    })
}

/// Create a new allowed additional custom user attribute
#[utoipa::path(
    post,
    path = "/users/attr",
    tag = "users",
    request_body = UserAttrConfigRequest,
    responses(
        (status = 200, description = "Ok", body = UserAttrConfigValueResponse),
        (status = 403, description = "Forbidden"),
    ),
)]
#[post("/users/attr")]
pub async fn post_cust_attr(
    principal: ReqPrincipal,
    Json(payload): Json<UserAttrConfigRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    principal
        .validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Create)?;
    payload.validate()?;

    UserAttrConfigEntity::create(payload)
        .await
        .map(|attr| HttpResponse::Ok().json(UserAttrConfigValueResponse::from(attr)))
}

/// Update an additional custom user attribute
#[utoipa::path(
    put,
    path = "/users/attr/{name}",
    tag = "users",
    request_body = UserAttrConfigRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 403, description = "Forbidden"),
    ),
)]
#[put("/users/attr/{name}")]
pub async fn put_cust_attr(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Json(payload): Json<UserAttrConfigRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    principal
        .validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Update)?;
    payload.validate()?;

    // Note: Even though in the Admin UI, a change from user-editable back to non-editable is
    // not allowed at all, we do not check this condition here on purpose. The only reason is that
    // we want to have at least the possibility to do this via an API call. The reason we only leave
    // this option for direct API calls is that it should only be done with intention and not easily
    // by clicking a button without thinking twice about the risks and implications.

    let entity = UserAttrConfigEntity::update(path.into_inner(), payload).await?;

    let clients_scim = ClientScim::find_with_attr_mapping(&entity.name).await?;
    if !clients_scim.is_empty() {
        let groups = Group::find_all().await?;
        tokio::spawn(async move {
            let mut groups_remote = HashMap::with_capacity(groups.len());
            for scim in clients_scim {
                if let Err(err) = scim.sync_users(None, &groups, &mut groups_remote).await {
                    error!("{}", err);
                }
            }
        });
    }

    Ok(HttpResponse::Ok().json(UserAttrConfigValueResponse::from(entity)))
}

/// Delete an additional custom user attribute
#[utoipa::path(
    delete,
    path = "/users/attr/{name}",
    tag = "users",
    responses(
        (status = 204, description = "NoContent"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "NotFound"),
    ),
)]
#[delete("/users/attr/{name}")]
pub async fn delete_cust_attr(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal
        .validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Delete)?;

    let attr_name = path.into_inner();

    let clients_scim = ClientScim::find_with_attr_mapping(&attr_name).await?;
    if !clients_scim.is_empty() {
        let groups = Group::find_all().await?;
        tokio::spawn(async move {
            let mut groups_remote = HashMap::with_capacity(groups.len());
            for scim in clients_scim {
                if let Err(err) = scim.sync_users(None, &groups, &mut groups_remote).await {
                    error!("{}", err);
                }
            }
        });
    }

    UserAttrConfigEntity::delete(attr_name).await?;
    Ok(HttpResponse::Ok().finish())
}

/// GET backend config for user picture uploads
#[utoipa::path(
    get,
    path = "/users/picture_config",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserPictureConfig),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[get("/users/picture_config")]
pub async fn get_user_picture_config(
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    if let Err(err) = principal.validate_session_auth()
        && principal
            .validate_api_key(AccessGroup::Users, AccessRights::Read)
            .is_err()
    {
        return Err(err);
    }

    Ok(HttpResponse::Ok().json(UserPictureConfig {
        upload_allowed: *PICTURE_STORAGE_TYPE != PictureStorage::Disabled,
        content_len_limit: u32::from(RauthyConfig::get().vars.user_pictures.upload_limit_mb)
            * 1024
            * 1024,
    }))
}

/// Get the HTML Page for the User Registration
#[utoipa::path(
    get,
    path = "/users/register",
    tag = "users",
    request_body = NewUserRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 403, description = "Forbidden: Open registration may be not allowed via config"),
    ),
)]
#[get("/users/register")]
pub async fn get_users_register(req: HttpRequest) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.user_registration.enable {
        return Ok(HttpResponse::NotFound().finish());
    }
    HtmlCached::UserRegistration
        .handle(req, ThemeCssFull::find_theme_ts_rauthy().await?, true)
        .await
}

/// Creates a new user with almost all values set to default
///
/// This is the endpoint for the possibly allowed open user registration endpoint and can be
/// accessed by anyone, if configured.<br>
/// A Proof of Work (PoW) must be computed by the client to fight automatic bots and spammers.
#[utoipa::path(
    post,
    path = "/users/register",
    tag = "users",
    request_body = NewUserRegistrationRequest,
    responses(
        (status = 204, description = "NoContent"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/register")]
pub async fn post_users_register(
    req: HttpRequest,
    Json(payload): Json<NewUserRegistrationRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    post_users_register_handle(req, payload).await
}

// extracted to be usable from `post_dev_only_endpoints()`
#[inline(always)]
pub async fn post_users_register_handle(
    req: HttpRequest,
    mut payload: NewUserRegistrationRequest,
) -> Result<HttpResponse, ErrorResponse> {
    if !RauthyConfig::get().vars.user_registration.enable {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Open User Registration is disabled",
        ));
    }

    payload.validate()?;
    UserValuesValidator {
        given_name: payload.given_name.as_deref(),
        family_name: payload.family_name.as_deref(),
        preferred_username: payload.preferred_username.as_deref(),
        user_values: payload.user_values.as_ref(),
    }
    .validate()?;

    let reg = &RauthyConfig::get().vars.user_registration;

    reg.validate_email_domain(&payload.email)?;
    reg.validate_email_name(&payload.email)?;

    // Only the deployment config can initialize an account from a password. A password from the
    // request is dropped when the flag is off, which keeps the Magic Link the only proof of control
    // over an E-Mail address for every deployment that did not harden itself.
    let init_pwd = if reg.danger_reg_acc_init_immediate {
        match payload.password.take() {
            Some(pwd) => Some(pwd),
            None => {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "The user registration requires a password",
                ));
            }
        }
    } else {
        None
    };

    // Note: Always keep the PoW validation BEFORE any other expensive checks with DB access.
    let challenge = Pow::validate(&payload.pow)?;
    if let Some(dur_ms) = payload.pow_solve_dur_ms
        && dur_ms >= 0
    {
        POW_SOLVE_DURATION.record(u64::try_from(dur_ms).unwrap_or(u64::MAX));
    }
    PowEntity::check_prevent_reuse(challenge.to_string()).await?;

    if let Some(redirect_uri) = &payload.redirect_uri
        && !reg.allow_open_redirect
    {
        validate_reg_redirect_uri(redirect_uri).await?;
    }

    let lang = Language::try_from(&req).unwrap_or_default();
    let email = payload.email.clone();
    let user = match User::create_from_reg(payload, lang, init_pwd).await {
        Ok(u) => u,
        Err(err) => {
            // email is probably registered already.
            if let Ok(user) = User::find_by_email(email).await {
                let ip = real_ip_from_req(&req)?;
                info!("User registration request for already registered account from {ip}");

                let rate_limit = EmailRateLimit::RegisteredAlready {
                    email: user.email.clone(),
                };
                if rate_limit.is_limited().await? {
                    warn!("Already rate-limited try to register exiting E-Mail from {ip}");
                } else {
                    send_email_registered_already(&user).await;
                    rate_limit.limit().await?;
                }

                return Ok(HttpResponse::NoContent()
                    .insert_header(HEADER_ALLOW_ALL_ORIGINS)
                    .finish());
            }

            return Err(err);
        }
    };

    RauthyConfig::get()
        .tx_events
        .send_async(Event::new_user(
            user.email.clone(),
            real_ip_from_req(&req)?.to_string(),
        ))
        .await
        .unwrap();

    if let Some(tos) = ToS::find_latest().await? {
        let ip = real_ip_from_req(&req)?;
        let loc = get_location(&req, ip)?;
        ToSUserAccept::create(user.id.clone(), tos.ts, ip, loc).await?;
    }

    task::spawn(async move {
        let email = user.email.clone();
        if let Err(err) = ClientScim::create_update_user(user).await {
            error!(
                "Error during SCIM Client user create for {}: {:?}",
                email, err
            );
        }
    });

    Ok(HttpResponse::NoContent()
        .insert_header(HEADER_ALLOW_ALL_ORIGINS)
        .finish())
}

/// A `client_uri` can only serve as a prefix anchor for a `redirect_uri` if it carries a
/// non-empty host part. Otherwise, the remainder of `redirect_uri` could supply the host itself:
/// e.g. a stored `client_uri` of `"https://"` (or `"/"`) would allow any absolute URL to pass,
/// and the WHATWG parser resolves `https:///evil.com/x` with host `evil.com`.
fn client_uri_has_non_empty_host(uri: &str) -> bool {
    let authority_start = uri.find("//").map_or(0, |i| i + 2);
    let Some(authority) = uri.get(authority_start..) else {
        return false;
    };
    let host = authority
        .split(|c: char| ['/', '?', '#'].contains(&c))
        .next()
        .unwrap_or("");
    !host.is_empty()
}

/// Returns `true` if `redirect_uri` equals `client_uri` or continues it at a path, query or
/// fragment boundary. The prefix must carry a non-empty host (see
/// [`client_uri_has_non_empty_host`]), otherwise the remainder of `redirect_uri` could supply
/// the host itself (open redirect).
pub(crate) fn redirect_uri_matches_client(redirect_uri: &str, client_uri: &str) -> bool {
    if !client_uri_has_non_empty_host(client_uri) {
        return false;
    }
    match redirect_uri.strip_prefix(client_uri) {
        None => false,
        Some(rest) => {
            rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('?')
                || rest.starts_with('#')
        }
    }
}

/// Validates a registration or password-reset redirect URI against configured clients.
#[inline]
pub(super) async fn validate_reg_redirect_uri(redirect_uri: &str) -> Result<(), ErrorResponse> {
    for uri in Client::find_all_client_uris().await? {
        if redirect_uri_matches_client(redirect_uri, &uri) {
            return Ok(());
        }
    }

    Err(ErrorResponse::new(
        ErrorResponseType::BadRequest,
        "given `redirect_uri` not allowed",
    ))
}

/// Returns a single user by its *id*
#[utoipa::path(
    get,
    path = "/users/{id}",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[get("/users/{id}")]
pub async fn get_user_by_id(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let id = path.into_inner();

    // principal must be an admin, a group admin, or the user itself
    let elevated = principal
        .validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Read)
        .is_ok();
    if !elevated {
        principal.validate_session_auth()?;
        principal.is_user(&id)?;
    }

    let user = User::find(id).await?;
    // a group admin only gets the full details of a user it manages; for anyone else it
    // only sees the minified entry from the user list. The view gate returns a
    // `428` (instead of a `403`) for an ordinary, not-yet-managed user, so the Admin UI can
    // offer to add the user to one of the admin's groups; an admin target stays a `403`.
    // A group admin may always view its own account though (it is an admin, so the gate would
    // otherwise reject it), which the account dashboard relies on for self-management.
    if principal.is_session_group_admin() && principal.user_id() != Ok(user.id.as_str()) {
        principal.validate_group_admin_can_view(user.roles_iter(), user.groups_iter())?;
    }
    let values = UserValues::find(&user.id).await?;

    Ok(HttpResponse::Ok().json(user.into_response(values)))
}

/// Returns the additional custom attributes for the given user id
#[utoipa::path(
    get,
    path = "/users/{id}/attr",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserAttrValuesResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/attr")]
pub async fn get_user_attr(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Read)?;

    let values = UserAttrValueEntity::find_for_user(&path.into_inner())
        .await?
        .drain(..)
        .map(UserAttrValueResponse::from)
        .collect::<Vec<UserAttrValueResponse>>();

    Ok(HttpResponse::Ok().json(UserAttrValuesResponse { values }))
}

/// Returns the additional custom attributes for the given user id that are user-editable
#[utoipa::path(
    get,
    path = "/users/{id}/attr/editable",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserAttrValuesResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/attr/editable")]
pub async fn get_user_attr_editable(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    let user_id = path.into_inner();
    if user_id != principal.user_id()? {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "mismatch between path and Principal `id`",
        ));
    }

    let configs = UserAttrConfigEntity::find_all_user_editable().await?;
    let mut values = UserAttrValueEntity::find_for_user(&user_id).await?;

    let mut combined = Vec::with_capacity(configs.len());
    for config in configs {
        let default_value = if let Some(default) = config.default_value {
            Some(serde_json::from_slice(&default)?)
        } else {
            None
        };

        let value = if let Some(pos) = values.iter().position(|v| v.key == config.name) {
            let value = values.swap_remove(pos);
            Some(serde_json::from_slice(&value.value)?)
        } else {
            None
        };

        combined.push(UserEditableAttrResponse {
            name: config.name,
            desc: config.desc,
            default_value,
            typ: config.typ,
            value,
        });
    }

    Ok(HttpResponse::Ok().json(UserEditableAttrsResponse { values: combined }))
}

/// Updates the additional custom attributes for the given user id
#[utoipa::path(
    put,
    path = "/users/{id}/attr",
    tag = "users",
    request_body = UserAttrValuesUpdateRequest,
    responses(
        (status = 204, description = "NoContent"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[put("/users/{id}/attr")]
pub async fn put_user_attr(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Json(mut payload): Json<UserAttrValuesUpdateRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    if principal
        .validate_api_key_or_admin_session(AccessGroup::UserAttributes, AccessRights::Update)
        .is_err()
    {
        principal.validate_session_auth()?;
        if user_id != principal.user_id()? {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "mismatch between path and Principal `id`",
            ));
        }

        // For all non-admins, we want to make sure the payload
        // only contains those keys, that are actually user-editable
        let allowed_keys = UserAttrConfigEntity::find_all_user_editable()
            .await?
            .into_iter()
            .map(|c| c.name)
            .collect::<Vec<_>>();
        payload.values.retain(|v| allowed_keys.contains(&v.key));
    }
    payload.validate()?;

    let user = User::find(user_id).await?;
    let mut claims = None;
    if SsfActor::is_active() {
        let previous_values = UserAttrValueEntity::find_for_user(&user.id).await?;
        let mut previous = HashMap::with_capacity(previous_values.len());
        for value in previous_values {
            previous.insert(
                value.key,
                serde_json::from_slice::<serde_json::Value>(&value.value)?,
            );
        }
        let mut changed = new_claims();
        for value in &payload.values {
            let is_delete =
                value.value.is_null() || value.value.as_str().is_some_and(str::is_empty);
            let previous_value = previous.get(&value.key);
            if (is_delete && previous_value.is_none()) || previous_value == Some(&value.value) {
                continue;
            }
            changed.insert(
                value.key.clone(),
                if is_delete {
                    serde_json::Value::Null
                } else {
                    value.value.clone()
                },
            );
        }
        claims = Some(changed);
    }

    let values = UserAttrValueEntity::upsert_for_user(&user.id, payload)
        .await?
        .drain(..)
        .map(UserAttrValueResponse::from)
        .collect::<Vec<UserAttrValueResponse>>();
    if SsfActor::is_active()
        && let Some(claims) = claims
        && let Err(err) = SsfActor::token_claims_change(user.id.clone(), claims).await
    {
        error!(
            ?err,
            "Could not emit SSF token-claims-change for custom attributes"
        );
    }

    task::spawn(async move {
        let email = user.email.clone();
        if let Err(err) = ClientScim::create_update_user(user).await {
            error!(
                "Error during SCIM Client user attr update for {}: {:?}",
                email, err
            );
        }
    });

    Ok(HttpResponse::Ok().json(UserAttrValuesResponse { values }))
}

/// Retrieve an `MfaModToken` to be able to modify MFA keys
///
/// This endpoint is for password-only. If the user already has registered Passkeys, the token can
/// be retrieved via a Webauthn-Flow.
#[utoipa::path(
    post,
    path = "/users/{id}/mfa_token",
    tag = "users",
    request_body = MfaModTokenRequest,
    responses(
        (status = 200, description = "Ok", body = MfaModTokenResponse),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/mfa_token")]
pub async fn post_user_mfa_token(
    path: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<MfaModTokenRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    payload.validate()?;

    let user_id = principal.user_id()?;
    if path.into_inner() != user_id {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "mismatch between path and Principal `id`",
        ));
    }

    let user = User::find(user_id.to_string()).await?;

    if let Some(password) = payload.password {
        if user.has_webauthn_enabled()
            || (RauthyConfig::get().vars.otp.enable && user.has_otp_enabled().await)
        {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "must provide `mfa_code` instead of `password`",
            ));
        }
        if user.validate_password(password).await.is_err() {
            // we don't want to return 401 on purpose to not trigger a redirect to login
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid password",
            ));
        }
    } else if let Some(code) = payload.mfa_code {
        if user.has_webauthn_enabled() {
            let svc_req = WebauthnServiceReq::find_remove(code).await?;
            if svc_req.user_id != user.id {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "mismatch in UserID",
                ));
            }
        } else if RauthyConfig::get().vars.otp.enable && user.has_otp_enabled().await {
            let svc_req = OtpServiceReq::find_remove(code).await?;
            if svc_req.user_id != user.id {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "mismatch in UserID",
                ));
            }
        } else {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "must provide `password`",
            ));
        }
    } else if user.account_type() == AccountType::Federated {
        // This is a special case. If the account is federated only, it means that the user has
        // neither a password nor a passkey. In this situation, we cannot request authentication,
        // because the user has no option to provide any. To make everything work, for the very
        // first MFA key added, we allow fetching a mod token without any further authentication.
        //
        // This could be improved in the future by requesting a "special" OTP via E-Mail without
        // the user even having registered any, but this would require quite a bit of rework and
        // special case handling in lots of situations. For now, we grant the token without any
        // further validation.
        debug!(
            "MFA Mod Token request from federated-only user - granting token without further authentication"
        );
    } else {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "empty payload",
        ));
    }

    let ip = real_ip_from_req(&req)?;
    let token = MfaModToken::new(user_id.to_string(), ip).await?;

    Ok(HttpResponse::Ok().json(MfaModTokenResponse::from(token)))
}

/// Upload a user picture
///
/// Returns the new `picture_id` as the text body.
#[utoipa::path(
    get,
    path = "/users/{user_id}/picture",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = String),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
    ),
)]
#[put("/users/{user_id}/picture")]
pub async fn put_user_picture(
    path: web::Path<String>,
    req: HttpRequest,
    principal: ReqPrincipal,
    payload: actix_multipart::Multipart,
) -> Result<HttpResponse, ErrorResponse> {
    if *PICTURE_STORAGE_TYPE == PictureStorage::Disabled {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "user picture upload is disabled",
        ));
    }

    let user_id = path.into_inner();
    if let Err(err) = principal.validate_user_or_admin(&user_id)
        && principal
            .validate_api_key(AccessGroup::Users, AccessRights::Update)
            .is_err()
    {
        // the only remaining allowed caller is a delegated group admin managing this user
        principal.validate_group_admin_session().map_err(|_| err)?;
        let target = User::find(user_id.clone()).await?;
        principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
    }

    content_len_limit(&req, RauthyConfig::get().vars.user_pictures.upload_limit_mb)?;

    let previous_picture = if SsfActor::is_active() {
        Some(User::find(user_id.clone()).await?.picture_uri())
    } else {
        None
    };
    let resp = UserPicture::upload(user_id.clone(), payload).await?;

    let user = User::find(user_id).await?;
    if SsfActor::is_active()
        && let Some(previous_picture) = previous_picture
    {
        let current_picture = user.picture_uri();
        if previous_picture != current_picture {
            let value = current_picture.map_or(serde_json::Value::Null, serde_json::Value::String);
            let claims = SsfClaims::from_iter([("picture".to_string(), value)]);
            if let Err(err) = SsfActor::token_claims_change(user.id.clone(), claims).await {
                error!(
                    ?err,
                    "Could not emit SSF token-claims-change for picture upload"
                );
            }
        }
    }
    task::spawn(async move {
        let email = user.email.clone();
        if let Err(err) = ClientScim::create_update_user(user).await {
            error!(
                "Error during SCIM Client user update (picture) for {}: {:?}",
                email, err
            );
        }
    });

    Ok(resp)
}

/// GET / download the user picture
#[utoipa::path(
    get,
    path = "/users/{user_id}/picture/{picture_id}",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/users/{user_id}/picture/{picture_id}")]
pub async fn get_user_picture(
    path: web::Path<(String, String)>,
    req: HttpRequest,
    principal: Option<ReqPrincipal>,
) -> Result<HttpResponse, ErrorResponse> {
    let (user_id, picture_id) = path.into_inner();

    let cors_header = if !RauthyConfig::get().vars.user_pictures.public {
        validate_user_picture_access(&req, principal, &user_id).await?
    } else {
        None
    };

    {
        let user = User::find(user_id).await?;
        if user.picture_id.as_deref() != Some(picture_id.as_str()) {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "invalid picture_id for user",
            ));
        }
    }

    UserPicture::download(picture_id, cors_header).await
}

#[inline]
async fn validate_user_picture_access(
    req: &HttpRequest,
    principal: Option<ReqPrincipal>,
    user_id: &str,
) -> Result<Option<(HeaderName, HeaderValue)>, ErrorResponse> {
    if let Some(principal) = principal {
        if principal.validate_user_or_admin(user_id).is_ok() {
            return Ok(None);
        }
        if principal
            .validate_api_key(AccessGroup::Users, AccessRights::Read)
            .is_ok()
        {
            return Ok(None);
        }
        // a delegated group admin may view the picture of a user it manages
        if principal.validate_group_admin_session().is_ok() {
            let user = User::find(user_id.to_string()).await?;
            if principal
                .validate_group_admin_can_manage(user.roles_iter(), user.groups_iter())
                .is_ok()
            {
                return Ok(None);
            }
        }
    }

    if let Ok(bearer) = get_bearer_token_from_header(req.headers()) {
        let mut buf = Vec::with_capacity(512);
        if JwtToken::validate_claims_into(&bearer, None, Duration::from_secs(0), &mut buf, false)
            .await
            .is_ok()
        {
            let claims: JwtCommonClaims = serde_json::from_slice(&buf)?;
            debug!("token claims are ok: {:?}", claims);
            if (claims.typ == JwtTokenType::Bearer || claims.typ == JwtTokenType::Id)
                && claims.sub == Some(user_id)
                && claims.scope.unwrap_or_default().contains("profile")
            {
                let client = Client::find(claims.azp.to_string()).await?;
                let cors = client.get_validated_origin_header(req)?;
                return Ok(cors);
            }
        }
    }

    Err(ErrorResponse::new(
        ErrorResponseType::Unauthorized,
        "you don't have access to this user picture",
    ))
}

/// DELETE the user picture
#[utoipa::path(
    get,
    path = "/users/{user_id}/picture/{picture_id}",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[delete("/users/{user_id}/picture/{picture_id}")]
pub async fn delete_user_picture(
    path: web::Path<(String, String)>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let (user_id, picture_id) = path.into_inner();

    if let Err(err) = principal.validate_user_or_admin(&user_id)
        && principal
            .validate_api_key(AccessGroup::Users, AccessRights::Delete)
            .is_err()
    {
        // the only remaining allowed caller is a delegated group admin managing this user
        principal.validate_group_admin_session().map_err(|_| err)?;
        let target = User::find(user_id.clone()).await?;
        principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
    }

    let previous_picture = if SsfActor::is_active() {
        Some(User::find(user_id.clone()).await?.picture_uri())
    } else {
        None
    };
    UserPicture::remove(picture_id, user_id.clone()).await?;

    let user = User::find(user_id).await?;
    if SsfActor::is_active()
        && let Some(previous_picture) = previous_picture
    {
        let current_picture = user.picture_uri();
        if previous_picture != current_picture {
            let value = current_picture.map_or(serde_json::Value::Null, serde_json::Value::String);
            let claims = SsfClaims::from_iter([("picture".to_string(), value)]);
            if let Err(err) = SsfActor::token_claims_change(user.id.clone(), claims).await {
                error!(
                    ?err,
                    "Could not emit SSF token-claims-change for picture deletion"
                );
            }
        }
    }
    task::spawn(async move {
        let email = user.email.clone();
        if let Err(err) = ClientScim::create_update_user(user).await {
            error!(
                "Error during SCIM Client user update (delete picture_id) for {}: {:?}",
                email, err
            );
        }
    });

    Ok(HttpResponse::Ok().finish())
}

/// Authorizes DeviceEntity access for a scoped Users API key or the existing session path.
/// A key without the requested right is rejected even when a session is also present.
fn validate_device_access(
    principal: &Principal,
    user_id: &str,
    rights: AccessRights,
) -> Result<(), ErrorResponse> {
    match principal.validate_api_key(AccessGroup::Users, rights) {
        Err(err) if err.error == ErrorResponseType::Unauthorized => {}
        res => return res,
    }

    principal.validate_user_or_admin(user_id)
}

/// GET all devices for this user linked via the `device_code` flow
///
/// **Permissions**
/// - The user session for their own devices, or a rauthy_admin session.
/// - An API key with `users: read` access.
#[utoipa::path(
    get,
    path = "/users/{id}/devices",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = [DeviceResponse]),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/devices")]
pub async fn get_user_devices(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_device_access(&principal, &user_id, AccessRights::Read)?;

    let resp = DeviceEntity::find_for_user(&user_id)
        .await?
        .into_iter()
        .map(DeviceResponse::from)
        .collect::<Vec<DeviceResponse>>();

    Ok(HttpResponse::Ok().json(resp))
}

/// Rename a device for this user linked via the `device_code` flow
///
/// **Permissions**
/// - The user session for their own devices, or a rauthy_admin session.
/// - An API key with `users: update` access.
#[utoipa::path(
    put,
    path = "/users/{id}/devices",
    tag = "users",
    request_body = DeviceRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[put("/users/{id}/devices")]
pub async fn put_user_device_name(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Json(payload): Json<DeviceRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_device_access(&principal, &user_id, AccessRights::Update)?;
    payload.validate()?;

    if let Some(name) = &payload.name {
        DeviceEntity::update_name(&payload.device_id, &user_id, name).await?;
    }

    Ok(HttpResponse::Ok().finish())
}

/// DELETE all existing refresh tokens for a user device
///
/// **Permissions**
/// - The user session for their own devices, or a rauthy_admin session.
/// - An API key with `users: delete` access.
///
/// This does NOT revoke already existing access tokens, since they are stateless!
#[utoipa::path(
    delete,
    path = "/users/{id}/devices",
    tag = "users",
    request_body = DeviceRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}/devices")]
pub async fn delete_user_device(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Json(payload): Json<DeviceRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_device_access(&principal, &user_id, AccessRights::Delete)?;
    payload.validate()?;

    let device = DeviceEntity::find(&payload.device_id).await?;
    if device.user_id.as_deref() != Some(user_id.as_str()) {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "You don't have access to this device".to_string(),
        ));
    }

    DeviceEntity::delete_refresh_tokens(&payload.device_id).await?;
    if SsfActor::is_active()
        && let Err(err) = SsfActor::session_revoked_for_device(user_id, device.id).await
    {
        error!(
            ?err,
            "Could not emit SSF session-revoked for device deletion"
        );
    }

    Ok(HttpResponse::Ok().finish())
}

/// GET all consents this user has given to clients
///
/// `resource` filters by resource, an empty value returns consents without a resource.
///
/// **Permissions**
/// - rauthy_admin
/// - a group admin, for a user it manages
/// - the user itself
/// - an API key with `users: read`
#[utoipa::path(
    get,
    path = "/users/{id}/consents",
    tag = "users",
    params(UserConsentsParams),
    responses(
        (status = 200, description = "Ok", body = [UserConsentResponse]),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/consents")]
pub async fn get_user_consents(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Query(params): Query<UserConsentsParams>,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_consent_access(&principal, &user_id, AccessRights::Read).await?;
    params.validate()?;

    let consents = UserConsent::find_for_user(&user_id, params.resource.as_deref()).await?;
    let mut resp = Vec::with_capacity(consents.len());
    for consent in consents {
        // the client may be gone or ephemeral
        let client_name = match Client::find(consent.client_id.clone()).await {
            Ok(client) => client.name,
            Err(err) if err.error == ErrorResponseType::NotFound => None,
            Err(err) => return Err(err),
        };
        resp.push(consent.into_response(client_name));
    }

    Ok(HttpResponse::Ok().json(resp))
}

/// DELETE a consent and the refresh tokens of this user for the client, and log the user out of it
///
/// `resource` is left out for a consent without a resource. The user is logged out of the client
/// with a backchannel logout, and stays logged in everywhere else. The `rauthy` client is Rauthy
/// itself: revoking its consent deletes all sessions of the user, with a backchannel logout for all
/// clients. Refresh tokens are revoked for the client as a whole, independent of `resource`. With
/// `consent.enable` on, the user's legacy refresh tokens issued without a `client_id` are deleted
/// as well; with it off, they are kept. Only the access token of each deleted refresh token, the
/// one issued with its latest rotation, is revoked. Access tokens from earlier rotations and access
/// tokens issued without a refresh token stay valid until they expire. With `consent.enable` off,
/// an authorization code issued before the revoke can still be exchanged within its lifetime.
///
/// The request is idempotent: `consent_deleted` is `false` when there was no consent to delete.
///
/// **Permissions**
/// - rauthy_admin
/// - a group admin, for a user it manages
/// - the user itself
/// - an API key with `users: delete`
#[utoipa::path(
    delete,
    path = "/users/{id}/consents",
    tag = "users",
    params(UserConsentDeleteParams),
    responses(
        (status = 200, description = "Ok", body = UserConsentDeleteResponse),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}/consents")]
pub async fn delete_user_consent(
    path: web::Path<String>,
    principal: ReqPrincipal,
    Query(params): Query<UserConsentDeleteParams>,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_consent_access(&principal, &user_id, AccessRights::Delete).await?;
    params.validate()?;

    let user = User::find(user_id).await?;
    let admin_email = find_consent_revoker_email(&principal, &user).await?;
    let revoked_by = consent_revoked_by(&principal, admin_email.as_deref());

    let target = ConsentTarget {
        client_id: &params.client_id,
        resource: params.resource.as_deref(),
    };
    let ConsentRevoked {
        consent_deleted,
        refresh_tokens_deleted,
    } = delete_consent(&user, target, revoked_by, real_ip_from_req(&req)?).await?;

    if params.client_id == "rauthy" {
        Session::invalidate_for_user(&user.id).await?;
        if SsfActor::is_active()
            && let Err(err) = SsfActor::session_revoked(user.id.clone(), None).await
        {
            error!(
                ?err,
                "Could not emit SSF session-revoked for consent revocation"
            );
        }
        logout::execute_backchannel_logout(None, Some(user.id)).await?;
    } else if consent_deleted || refresh_tokens_deleted > 0 {
        logout::execute_backchannel_logout_by_client_user(&params.client_id, &user.id).await?;
    }

    Ok(HttpResponse::Ok().json(UserConsentDeleteResponse {
        consent_deleted,
        refresh_tokens_deleted,
    }))
}

/// DELETE all consents of this user, the refresh tokens of the user for each of their clients, and
/// all sessions of the user
///
/// Each consent is revoked like with `DELETE /users/{id}/consents`, with its own event. All
/// sessions of the user are deleted, with a backchannel logout, also when the user has no consent.
///
/// **Permissions**
/// - rauthy_admin
/// - a group admin, for a user it manages
/// - the user itself
/// - an API key with `users: delete`
#[utoipa::path(
    delete,
    path = "/users/{id}/consents/all",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserConsentsDeleteResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}/consents/all")]
pub async fn delete_user_consents_all(
    path: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
) -> Result<HttpResponse, ErrorResponse> {
    let user_id = path.into_inner();
    validate_consent_access(&principal, &user_id, AccessRights::Delete).await?;

    let user = User::find(user_id).await?;
    let admin_email = find_consent_revoker_email(&principal, &user).await?;
    let revoked_by = consent_revoked_by(&principal, admin_email.as_deref());

    let ip = real_ip_from_req(&req)?;
    let mut resp = UserConsentsDeleteResponse {
        consents_deleted: 0,
        refresh_tokens_deleted: 0,
    };
    for consent in UserConsent::find_for_user(&user.id, None).await? {
        let target = ConsentTarget {
            client_id: &consent.client_id,
            resource: (!consent.resource.is_empty()).then_some(consent.resource.as_str()),
        };
        let revoked = delete_consent(&user, target, revoked_by, ip).await?;
        resp.consents_deleted += usize::from(revoked.consent_deleted);
        resp.refresh_tokens_deleted += revoked.refresh_tokens_deleted;
    }

    Session::invalidate_for_user(&user.id).await?;
    if SsfActor::is_active()
        && let Err(err) = SsfActor::session_revoked(user.id.clone(), None).await
    {
        error!(
            ?err,
            "Could not emit SSF session-revoked for consent revocation"
        );
    }
    logout::execute_backchannel_logout(None, Some(user.id)).await?;

    Ok(HttpResponse::Ok().json(resp))
}

/// The email of the admin or group admin session that revokes the consents of `user`, `None` for
/// the user itself and for an API key, which authorized the request even with a session, see
/// `validate_consent_access`.
async fn find_consent_revoker_email(
    principal: &Principal,
    user: &User,
) -> Result<Option<String>, ErrorResponse> {
    match (&principal.api_key, principal.user_id()) {
        (None, Ok(id)) if id != user.id => Ok(Some(User::find(id.to_string()).await?.email)),
        _ => Ok(None),
    }
}

fn consent_revoked_by<'a>(
    principal: &'a Principal,
    admin_email: Option<&'a str>,
) -> ConsentRevokedBy<'a> {
    match (&principal.api_key, admin_email) {
        (Some(key), _) => ConsentRevokedBy::ApiKey(&key.name),
        (None, Some(email)) => ConsentRevokedBy::Admin(email),
        (None, None) => ConsentRevokedBy::User,
    }
}

/// Revokes a consent with [`UserConsent::revoke`] and sends the event when it deleted anything.
async fn delete_consent(
    user: &User,
    target: ConsentTarget<'_>,
    revoked_by: ConsentRevokedBy<'_>,
    ip: IpAddr,
) -> Result<ConsentRevoked, ErrorResponse> {
    let revoked = UserConsent::revoke(&user.id, target.client_id, target.resource).await?;

    // the revoke is committed at this point, a failing event must not turn it into an error
    if (revoked.consent_deleted || revoked.refresh_tokens_deleted > 0)
        && let Err(err) = Event::consent_revoked(&user.email, target, revoked_by, ip)
            .send()
            .await
    {
        error!(?err, "Cannot send the consent revoked event");
    }
    Ok(revoked)
}

/// An API key with `rights` on users, else the user itself, an admin session or a group admin
/// session that manages the user. A key without these rights is rejected even with a valid
/// session. Admin and group admin sessions pass the `admin_force_mfa` gate.
async fn validate_consent_access(
    principal: &Principal,
    user_id: &str,
    rights: AccessRights,
) -> Result<(), ErrorResponse> {
    match principal.validate_api_key(AccessGroup::Users, rights) {
        Err(err) if err.error == ErrorResponseType::Unauthorized => {}
        res => return res,
    }

    match consent_session_role(principal, user_id)? {
        ConsentSessionRole::Owner => Ok(()),
        ConsentSessionRole::Admin => principal.validate_admin_session(),
        ConsentSessionRole::GroupAdmin => {
            principal.validate_group_admin_session()?;
            let target = User::find(user_id.to_string()).await?;
            principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())
        }
    }
}

/// The role a session acts in on the consents of `user_id`, checked in this order.
#[derive(Debug, PartialEq)]
enum ConsentSessionRole {
    /// The user itself, also when it is an admin or a group admin
    Owner,
    /// A full admin
    Admin,
    /// A group admin, which may only access a user it manages
    GroupAdmin,
}

fn consent_session_role(
    principal: &Principal,
    user_id: &str,
) -> Result<ConsentSessionRole, ErrorResponse> {
    principal.validate_session_auth()?;
    if principal.is_user(user_id).is_ok() {
        Ok(ConsentSessionRole::Owner)
    } else if principal.is_admin() {
        Ok(ConsentSessionRole::Admin)
    } else if principal.is_group_admin() {
        Ok(ConsentSessionRole::GroupAdmin)
    } else {
        Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Access is forbidden with this user",
        ))
    }
}

/// Endpoint for resetting passwords
///
/// The `id` is the user id and `reset_id` is a random 64 character long string sent via E-Mail for
/// a pre-authenticated request.
#[utoipa::path(
    get,
    path = "/users/{id}/email_confirm/{confirm_id}",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/email_confirm/{confirm_id}")]
pub async fn get_user_email_confirm(
    path: web::Path<(String, String)>,
    req: HttpRequest,
) -> HttpResponse {
    let lang = Language::try_from(&req).unwrap_or_default();
    let (user_id, confirm_id) = path.into_inner();
    let ssf_active = SsfActor::is_active();
    let previous = if ssf_active {
        User::find(user_id.clone()).await.ok()
    } else {
        None
    };
    let previous_values = if ssf_active {
        UserValues::find(&user_id).await.ok().flatten()
    } else {
        None
    };
    match User::confirm_email_address(req, user_id.clone(), confirm_id).await {
        Ok(html) => {
            if let Some(previous) = previous
                && let Ok(current) = User::find(user_id.clone()).await
            {
                let current_values = UserValues::find(&user_id).await.ok().flatten();
                if let Err(err) = SsfActor::user_updated(
                    &previous,
                    &current,
                    previous_values.as_ref(),
                    current_values.as_ref(),
                )
                .await
                {
                    error!(?err, "Could not emit SSF events for email confirmation");
                }
            }
            HttpResponse::Ok()
                .insert_header(HEADER_HTML)
                .insert_header((VARY, VARY_LOCALE))
                .body(html)
        }
        Err(err) => {
            let status = err.status_code();
            let body = Error3Html::build(
                &lang,
                ThemeCssFull::find_theme_ts_rauthy()
                    .await
                    .unwrap_or_else(|_| Timestamp::now().as_second()),
                status,
                err.message,
            );
            ErrorHtml::response(body, status)
        }
    }
}

/// Endpoint for resetting passwords
///
/// The `id` is the user id and `reset_id` is a random 64 character long string sent via E-Mail for
/// a pre-authenticated request.
#[utoipa::path(
    get,
    path = "/users/{id}/reset/{reset_id}",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = PasswordResetResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/reset/{reset_id}")]
pub async fn get_user_password_reset(
    path: web::Path<(String, String)>,
    req: HttpRequest,
) -> HttpResponse {
    let (user_id, reset_id) = path.into_inner();
    let lang = Language::try_from(&req).unwrap_or_default();
    let accept = req
        .headers()
        .get(ACCEPT)
        .map_or("text/html", |v| v.to_str().unwrap_or("text/html"));
    let no_html = accept == "application/json";

    match password_reset::handle_get_pwd_reset(req, user_id, reset_id, no_html).await {
        Ok((content, cookie)) => {
            if no_html {
                let password_policy = match PasswordPolicy::find().await {
                    Ok(policy) => PasswordPolicyResponse::from(policy),
                    Err(err) => {
                        let status = err.status_code();
                        let body = Error3Html::build(
                            &lang,
                            ThemeCssFull::find_theme_ts_rauthy()
                                .await
                                .unwrap_or_else(|_| Timestamp::now().as_second()),
                            status,
                            err.message,
                        );
                        return ErrorHtml::response(body, status);
                    }
                };

                HttpResponse::Ok()
                    .cookie(cookie)
                    .insert_header(HEADER_JSON)
                    .json(PasswordResetResponse {
                        csrf_token: content,
                        password_policy,
                    })
            } else {
                HttpResponse::Ok()
                    .cookie(cookie)
                    .insert_header(HEADER_HTML)
                    .insert_header((VARY, VARY_LOCALE))
                    .body(content)
            }
        }
        Err(err) => {
            debug!("Error during get_user_password_reset: {:?}", err);
            let status = err.status_code();
            let body = Error3Html::build(
                &lang,
                ThemeCssFull::find_theme_ts_rauthy()
                    .await
                    .unwrap_or_else(|_| Timestamp::now().as_second()),
                status,
                err.message,
            );
            ErrorHtml::response(body, status)
        }
    }
}

/// Endpoint for resetting passwords
///
/// On this endpoint, a password reset can be submitted. This only works with a valid
/// `PWD_RESET_COOKIE` + CSRF token.
///
/// Expects the CSRF token to be provided with an HTTP Header called `PWD_CSRF_HEADER`
///
/// **Permissions**
/// - pre-authenticated with pwd-reset cookie from `GET /auth/v1/users/{id}/reset/{reset_id}`
#[utoipa::path(
    put,
    path = "/users/{id}/reset",
    tag = "users",
    request_body = PasswordResetRequest,
    responses(
        (status = 202, description = "Accepted"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[put("/users/{id}/reset")]
pub async fn put_user_password_reset(
    path: web::Path<String>,
    req: HttpRequest,
    Json(payload): Json<PasswordResetRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    password_reset::handle_put_user_password_reset(req, path.into_inner(), payload)
        .await
        .map(|(cookie, location)| {
            debug!("user reset redirect uri loc: {location:?}");
            if let Some(loc) = location {
                HttpResponse::Ok()
                    .insert_header((LOCATION, loc))
                    .cookie(cookie)
                    .status(StatusCode::ACCEPTED)
                    .finish()
            } else {
                HttpResponse::Ok()
                    .cookie(cookie)
                    .status(StatusCode::ACCEPTED)
                    .finish()
            }
        })
}

/// Revoke a "Login from unknown location"
#[utoipa::path(
    get,
    path = "/users/{id}/revoke/{code}",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/revoke/{code}")]
pub async fn get_user_revoke(
    path: web::Path<(String, String)>,
    req: HttpRequest,
    Query(params): Query<UserRevokeParams>,
) -> HttpResponse {
    let (user_id, code) = path.into_inner();

    let lang = Language::try_from(&req).unwrap_or_default();
    let theme_ts = ThemeCssFull::find_theme_ts_rauthy()
        .await
        .unwrap_or_default();

    let html = match user_revoke_handle(user_id, code, params.ip).await {
        Ok(()) => UserRevokeHtml::build(&lang, theme_ts),
        Err(err) => {
            debug!("Error during user revoke: {err}");
            Error3Html::build(&lang, theme_ts, err.status_code(), "Code not found")
        }
    };

    HttpResponse::Ok()
        .insert_header((VARY, VARY_LOCALE))
        .content_type(TEXT_HTML)
        .body(html)
}

#[inline]
async fn user_revoke_handle(
    user_id: String,
    code: String,
    bad_ip: IpAddr,
) -> Result<(), ErrorResponse> {
    let revoke = UserRevoke::find(user_id).await?;
    if revoke.code != code {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "invalid revoke code",
        ));
    }

    Session::invalidate_for_user(&revoke.user_id).await?;
    RefreshToken::invalidate_for_user(&revoke.user_id).await?;
    if SsfActor::is_active()
        && let Err(err) = SsfActor::session_revoked(revoke.user_id.clone(), None).await
    {
        error!(
            ?err,
            "Could not emit SSF session-revoked for suspicious login"
        );
    }
    LoginLocation::delete_for_user(revoke.user_id.clone()).await?;
    logout::execute_backchannel_logout(None, Some(revoke.user_id.clone())).await?;

    let user = User::find(revoke.user_id).await?;
    UserRevoke::delete(user.id).await?;

    {
        let location = ipgeo::get_location_from_db(bad_ip)?;
        Event::user_login_revoke(&user.email, bad_ip, location.as_deref())
    }
    .send()
    .await?;

    Ok(())
}

/// Get status of all registered OTP of a user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
/// - authenticated and logged in admin
#[utoipa::path(
    get,
    path = "/users/{id}/otp",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = [OtpGetResponse]),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/otp")]
pub async fn get_user_otps(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    if !&RauthyConfig::get().vars.otp.enable {
        warn!("Request to get OTPs but `otp.enable` is set to `false`");
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "feature disabled",
        ));
    }

    if principal
        .validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Read)
        .is_err()
    {
        principal.validate_session_auth()?;
        if principal.is_user(&id).is_err() {
            principal.validate_group_admin_session()?;
            let target = User::find(id.clone()).await?;
            principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
        }
    }

    let user_id = id.into_inner();

    let resp = OneTimePassword::find_for_user(&user_id)
        .await?
        .into_iter()
        .map(OtpGetResponse::from)
        .collect::<Vec<OtpGetResponse>>();

    Ok(HttpResponse::Ok().json(resp))
}

/// Create a new OTP
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    post,
    path = "/users/{id}/otp",
    tag = "users",
    request_body = OtpCreateRequest,
    responses(
        (status = 201, description = "Created", body = OtpGetResponse),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 406, description = "NotAcceptable", body = ErrorResponse),
    )
)]
#[post("/users/{id}/otp")]
pub async fn post_user_otp(
    id: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<OtpCreateRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    if !&RauthyConfig::get().vars.otp.enable {
        warn!("Request to create an OTP but `otp.enable` is set to `false`");
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "feature disabled",
        ));
    }
    payload.validate()?;

    let user_id: String = id.into_inner();
    principal.validate_user_session(&user_id)?;

    let token = MfaModToken::find(&payload.mfa_mod_token_id).await?;
    let ip = real_ip_from_req(&req)?;
    token.validate(principal.user_id()?, ip)?;

    // Prevents users from having multiple OTPs of the same kind, except for time-base OTPs.
    let mut otp = if payload.otp_kind.ne(&OtpKind::Time)
        && let Ok(mut otp) = OneTimePassword::find_kind_for_user(&payload.otp_kind, &user_id).await
    {
        if otp.is_active {
            return Err(ErrorResponse::new(
                ErrorResponseType::NotAccepted,
                "otp already exist",
            ));
        }
        // reuse the existing inactive row, but keep the name requested in this call
        otp.name = payload.otp_name;
        otp
    } else {
        OneTimePassword::create(user_id, payload.otp_name, payload.otp_kind).await?
    };
    otp.request_otp().await?;
    if let Err(err) = SsfActor::otp_credential_change(&otp, CredentialChangeType::Create).await {
        error!(
            ?err,
            "Could not emit SSF credential-change for OTP creation"
        );
    }
    let resp: OtpGetResponse = otp.into();
    Ok(HttpResponse::Created().json(resp))
}

/// Activate an OTP
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    put,
    path = "/users/{id}/otp",
    tag = "users",
    request_body = OtpActivateRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    )
)]
#[put("/users/{id}/otp")]
pub async fn put_user_otp(
    id: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<OtpActivateRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    if !&RauthyConfig::get().vars.otp.enable {
        warn!("Request to activate an OTP but `otp.enable` is set to `false`");
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "feature disabled",
        ));
    }
    payload.validate()?;

    let user_id: String = id.into_inner();
    principal.validate_user_session(&user_id)?;
    let previous_acr = if principal.is_user(&user_id).is_ok() {
        principal.session.as_ref().and_then(Session::acr)
    } else {
        None
    };

    let token = MfaModToken::find(&payload.mfa_mod_token_id).await?;
    let ip = real_ip_from_req(&req)?;
    token.validate(principal.user_id()?, ip)?;

    let mut otp = OneTimePassword::find_by_id_for_user(&payload.otp_id, &user_id).await?;
    otp.validate(&payload.otp_code)?;
    otp.activate().await?;
    if let Err(err) = SsfActor::otp_credential_change(&otp, CredentialChangeType::Update).await {
        error!(
            ?err,
            "Could not emit SSF credential-change for OTP activation"
        );
    }
    if SsfActor::is_active()
        && let Some(previous_acr) = previous_acr.filter(|acr| *acr < Acr::otp())
    {
        let user = User::find(user_id.clone()).await?;
        let previous = SsfAssuranceLevel::find_for_user(&user, previous_acr).await?;
        let current = SsfAssuranceLevel {
            acr: Acr::otp(),
            backup_eligible: None,
        };
        if let Err(err) =
            SsfActor::assurance_level_change(user.id.clone(), Some(previous), current).await
        {
            error!(
                ?err,
                "Could not emit SSF assurance-level-change for OTP activation"
            );
        }
    }
    Ok(HttpResponse::Ok().finish())
}

/// Delete an OTP
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
/// - authenticated and logged in admin
#[utoipa::path(
    delete,
    path = "/users/{id}/otp",
    tag = "users",
    request_body = OtpDeleteRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    )
)]
#[delete("/users/{id}/otp")]
pub async fn delete_user_otp(
    id: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<OtpDeleteRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    if !&RauthyConfig::get().vars.otp.enable {
        warn!("Request to delete an OTP but `otp.enable` is set to `false`");
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "Feature disabled",
        ));
    }
    payload.validate()?;

    let user_id: String = id.into_inner();
    let previous_acr = if principal.is_user(&user_id).is_ok() {
        principal.session.as_ref().and_then(Session::acr)
    } else {
        None
    };

    if principal
        .validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Delete)
        .is_ok()
    {
        if principal.is_admin() {
            warn!(
                "Otp delete request from admin for user {} for otp {}",
                user_id, payload.otp_id
            );
        } else {
            warn!(
                "Otp delete request from API for user {} for otp {}",
                user_id, payload.otp_id
            );
        }
    } else {
        principal.validate_session_auth()?;

        if principal.is_user(&user_id).is_ok() {
            let Some(token_id) = payload.mfa_mod_token_id else {
                return Err(ErrorResponse::new(
                    ErrorResponseType::BadRequest,
                    "missing `mfa_mod_token_id`",
                ));
            };
            let token = MfaModToken::find(&token_id).await?;
            let ip = real_ip_from_req(&req)?;
            token.validate(principal.user_id()?, ip)?;
            warn!(
                "Otp delete request from user {} for otp {}",
                user_id, payload.otp_id
            );
        } else {
            principal.validate_group_admin_session()?;
            let target = User::find(user_id.clone()).await?;
            principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
            warn!(
                "Otp delete from group admin for user {} for otp {}",
                user_id, payload.otp_id
            );
        }
    }

    let otp = OneTimePassword::find_by_id_for_user(&payload.otp_id, &user_id).await?;
    OneTimePassword::delete(&otp.id).await?;
    if let Err(err) = SsfActor::otp_credential_change(&otp, CredentialChangeType::Delete).await {
        error!(
            ?err,
            "Could not emit SSF credential-change for OTP deletion"
        );
    }
    if SsfActor::is_active()
        && previous_acr == Some(Acr::otp())
        && OneTimePassword::find_for_user(&user_id).await?.is_empty()
        && PasskeyEntity::find_for_user(&user_id).await?.is_empty()
    {
        let user = User::find(user_id.clone()).await?;
        let previous = SsfAssuranceLevel::find_for_user(&user, Acr::otp()).await?;
        let current = SsfAssuranceLevel {
            acr: Acr::password(),
            backup_eligible: None,
        };
        if let Err(err) =
            SsfActor::assurance_level_change(user.id.clone(), Some(previous), current).await
        {
            error!(
                ?err,
                "Could not emit SSF assurance-level-change for OTP removal"
            );
        }
    }
    // make sure to delete any existing MFA cookie when a key is deleted
    let cookie = ApiCookie::build(COOKIE_MFA, "", 0);
    Ok(HttpResponse::Ok().cookie(cookie).finish())
}

/// Starts the authentication process using OTP for this user. This only works during
/// the login. Service requests need to use the user-specific endpoint.
#[utoipa::path(
    post,
    path = "/users/otp_start",
    tag = "mfa",
    request_body = OtpAuthStartRequest,
    responses(
        (status = 200, description = "Ok", body = OtpAuthStartResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/otp_start")]
pub async fn post_otp_auth_start_login(
    principal: ReqPrincipal,
    Json(payload): Json<OtpAuthStartRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;
    let id = match payload.purpose {
        MfaPurpose::Login(_) => {
            // During Login, the session is allowed to be in init-only state. Realistically, the
            // session middleware will not accept an init-session on this path, only authenticated
            // ones, but we keep the logic here correct.
            principal.validate_session_auth_or_init()?;
            // The user.id might not exist in the session yet at this point. However, it's stored
            // inside the Otp login data. The `start_start()` will take care of it.
            None
        }
        MfaPurpose::PasswordReset => {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Password requests must use the user-specific otp start endpoint",
            ));
        }
        _ => {
            // for all other purposes, we need an authenticated session
            principal.validate_session_auth()?;
            Some(principal.user_id()?.to_string())
        }
    };
    one_time_password::auth_start(id, &payload)
        .await
        .map(|res| HttpResponse::Ok().json(res))
}

/// Request another send of an active code in the authentication process for this user.
///
/// *Permissions**
/// - authenticated and logged in user
#[utoipa::path(
    post,
    path = "/users/otp_resend",
    tag = "mfa",
    request_body = OtpAuthResendRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    )
)]
#[post("/users/otp_resend")]
pub async fn post_otp_auth_resend(
    Json(payload): Json<OtpAuthResendRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // We do not need to validate the principal here.
    // All of this is done at the /start endpoint.
    // This here will simply fail, if the secret code from the /start does not exist
    // -> indirect validation through existing code.
    one_time_password::auth_resend(payload).await?;
    Ok(HttpResponse::Ok().finish())
}

/// Finishes the authentication process using OTP for this user.
///
/// **Permissions**
/// - authenticated and logged in user
#[utoipa::path(
    post,
    path = "/users/otp_finish",
    tag = "mfa",
    request_body = OtpAuthFinishRequest,
    responses(
        (status = 200, description = "Ok", body = OtpAdditionalData),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/otp_finish")]
pub async fn post_otp_auth_finish_login(
    req: HttpRequest,
    browser_id: BrowserId,
    principal: ReqPrincipal,
    Json(payload): Json<OtpAuthFinishRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // We do not need to further validate the principal here.
    // All of this is done at the /start endpoint.
    // This here will simply fail, if the secret code from the /start does not exist
    // -> indirect validation through existing code.

    let principal = principal.into_inner();
    let previous_session = principal.session.clone();
    let res = one_time_password::auth_finish(&req, browser_id, principal.session, payload).await?;
    if let OtpAdditionalData::Login(login) = &res {
        if SsfActor::is_active()
            && let Err(err) = SsfActor::mfa_login_events(
                previous_session,
                login.user_id.clone(),
                login.session_id.clone(),
            )
            .await
        {
            error!(?err, "Could not observe MFA login for SSF");
        }
        LOGIN_SUCCESS.fetch_add(LoginMethod::Otp, AuthFlow::AuthorizationCode);
        LOGIN_COMPLETE.fetch_add(LoginMethod::Otp, AuthFlow::AuthorizationCode);
    }
    Ok(res.into_response())
}

/// Get all registered Webauthn Passkeys for a user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
/// - authenticated and logged in admin
#[utoipa::path(
    get,
    path = "/users/{id}/webauthn",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = [PasskeyResponse]),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/webauthn")]
pub async fn get_user_webauthn_passkeys(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let id = id.into_inner();

    if principal
        .validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Read)
        .is_err()
    {
        // make sure a non-admin can only access its own information
        principal.validate_session_auth()?;
        if principal.is_user(&id).is_err() {
            // a group admin may view the MFA devices of a user it manages (the MFA tab in
            // the Admin UI, mirroring `delete_webauthn`); the cheap group-admin check runs
            // before the DB lookup
            principal.validate_group_admin_session()?;
            let target = User::find(id.clone()).await?;
            principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
        }
    }

    let pks = PasskeyEntity::find_for_user_with_details(&id).await?;

    Ok(HttpResponse::Ok().json(pks))
}

/// Starts the authentication process for a WebAuthn Device for this user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    post,
    path = "/users/{id}/webauthn/auth/start",
    tag = "mfa",
    request_body = WebauthnAuthStartRequest,
    responses(
        (status = 200, description = "Ok", body = WebauthnAuthStartResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/webauthn/auth/start")]
pub async fn post_webauthn_auth_start(
    id: web::Path<String>,
    // The principal here must be optional to make cases like user password reset in a
    // fully new / different browser which does not have any lefter data or cookies
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<WebauthnAuthStartRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let id = match payload.purpose {
        MfaPurpose::Login(_) => {
            // A Login should never be done via this endpoint to never possibly leak a `user_id`.
            // Logins must use the user id agnostic endpoint.
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Invalid endpoint for Webauthn auth ceremony",
            ));
        }

        MfaPurpose::PasswordReset => {
            // A password reset webauthn req can be opened without any session at all.
            // This is mandatory to make password reset flows fully work, even with an old
            // account with linked Passkeys.
            match ApiCookie::from_req(&req, PWD_RESET_COOKIE) {
                None => {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        "You are not allowed to do this operation without an active binding cookie"
                            .to_string(),
                    ));
                }
                Some(c) => {
                    if c.len() != 48 {
                        return Err(ErrorResponse::new(
                            ErrorResponseType::BadRequest,
                            "Malformed magic link binding cookie".to_string(),
                        ));
                    }
                }
            }

            id.into_inner()
        }

        _ => {
            // for all other purposes, we need an authenticated session
            principal.validate_session_auth()?;

            // make sure the principal is this very user
            let id = id.into_inner();
            principal.is_user(&id)?;
            id
        }
    };

    webauthn::authenticate::auth_start(Some(id), payload.purpose)
        .await
        .map(|res| HttpResponse::Ok().json(res))
}

/// Finishes the authentication process for a WebAuthn Device for this user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    post,
    path = "/users/{id}/webauthn/auth/finish",
    tag = "mfa",
    request_body = WebauthnAuthFinishRequest,
    responses(
        (status = 200, description = "Ok", body = WebauthnAdditionalData),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/webauthn/auth/finish")]
pub async fn post_webauthn_auth_finish(
    _id: web::Path<String>,
    req: HttpRequest,
    browser_id: BrowserId,
    principal: ReqPrincipal,
    Json(payload): Json<WebauthnAuthFinishRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // We do not need to further validate the principal here.
    // All of this is done at the /start endpoint.
    // This here will simply fail if the secret code from the /start does not exist
    // -> indirect validation through existing code.

    let principal = principal.into_inner();
    let res =
        webauthn::authenticate::auth_finish(&req, browser_id, principal.session, payload).await?;
    Ok(res.into_response())
}

/// Starts the authentication process for a WebAuthn Device for this user. This only works during
/// the login. Service requests need to use the user-specific endpoint.
#[utoipa::path(
    post,
    path = "/users/webauthn_start",
    tag = "mfa",
    request_body = WebauthnAuthStartRequest,
    responses(
        (status = 200, description = "Ok", body = WebauthnAuthStartResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/webauthn_start")]
pub async fn post_webauthn_auth_start_login(
    principal: ReqPrincipal,
    Json(payload): Json<WebauthnAuthStartRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let (id, is_discover) = match payload.purpose {
        MfaPurpose::Login(_) => {
            // During Login, the session is allowed to be in init-only state. Realistically, the
            // session middleware will not accept an init-session on this path, only authenticated
            // ones, but we keep the logic here correct.
            principal.validate_session_auth_or_init()?;
            // The user.id might not exist in the session yet at this point. However, it's stored
            // inside the webauthn login data. The `start_start()` will take care of it.
            (None, false)
        }

        MfaPurpose::Discover => {
            principal.validate_session_auth_or_init()?;
            (None, true)
        }

        MfaPurpose::PasswordReset => {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "Password requests must use the user-specific webauthn start endpoint",
            ));
        }

        _ => {
            // for all other purposes, we need an authenticated session
            principal.validate_session_auth()?;
            (Some(principal.user_id()?.to_string()), false)
        }
    };

    if is_discover {
        webauthn::authenticate_rk::auth_start_discover().await
    } else {
        webauthn::authenticate::auth_start(id, payload.purpose).await
    }
    .map_err(|err| {
        error!("Webauthn Auth Start error: {err:?}");
        ErrorResponse::new(
            ErrorResponseType::Unauthorized,
            "Error during Webauthn auth start ceremony",
        )
    })
    .map(|res| HttpResponse::Ok().json(res))
}

/// Finishes the authentication process for a WebAuthn Device for this user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    post,
    path = "/users/webauthn_finish",
    tag = "mfa",
    request_body = WebauthnAuthFinishRequest,
    responses(
        (status = 200, description = "Ok", body = WebauthnAdditionalData),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/webauthn_finish")]
pub async fn post_webauthn_auth_finish_login(
    req: HttpRequest,
    browser_id: BrowserId,
    principal: ReqPrincipal,
    Json(payload): Json<WebauthnAuthFinishRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // We do not need to further validate the principal here.
    // All of this is done at the /start endpoint.
    // This here will simply fail, if the secret code from the /start does not exist
    // -> indirect validation through existing code.

    let principal = principal.into_inner();
    let previous_session = principal.session.clone();
    let res = webauthn::authenticate::auth_finish(&req, browser_id, principal.session, payload)
        .await
        .map_err(|err| {
            error!("Webauthn Auth Finish error: {err:?}");

            // It's important to forward the 406 as-is. The UI is matching on that status to show
            // the correctly translated error message. This only happens when the passkey does not
            // meet attestation requirements.
            if err.error == ErrorResponseType::NotAccepted {
                err
            } else {
                ErrorResponse::new(
                    ErrorResponseType::Unauthorized,
                    "Error during Webauthn auth finish ceremony",
                )
            }
        })?;
    if let WebauthnAdditionalData::Login(login) = &res {
        if SsfActor::is_active()
            && let Err(err) = SsfActor::mfa_login_events(
                previous_session,
                login.user_id.clone(),
                login.session_id.clone(),
            )
            .await
        {
            error!(?err, "Could not observe WebAuthn login for SSF");
        }
        LOGIN_SUCCESS.fetch_add(LoginMethod::Webauthn, AuthFlow::AuthorizationCode);
        LOGIN_COMPLETE.fetch_add(LoginMethod::Webauthn, AuthFlow::AuthorizationCode);
    }
    Ok(res.into_response())
}

/// Deletes the WebAuthn Device for this user in the given slot
///
/// **Permissions**
/// - rauthy_admin
/// - API key with Users + Delete
/// - group admin for a user it manages
/// - authenticated and logged in user for this very {id}
///
/// API keys are administrative principals. Any deletion by someone other than the user itself
/// triggers an informational email to the affected user.
#[utoipa::path(
    delete,
    path = "/users/{id}/webauthn/delete/{name}",
    tag = "mfa",
    request_body = WebauthnDeleteRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}/webauthn/delete/{name}")]
pub async fn delete_webauthn(
    path: web::Path<(String, String)>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<WebauthnDeleteRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let (id, name) = path.into_inner();
    let ip = real_ip_from_req(&req)?;

    // If this deletion is triggered via the Account Dashboard, no matter if it's an admin or not,
    // the payload will always carry an MFA Mod Token. In this case, *this* user must match the
    // path. If no MFA Mod Token is present, we must validate for an admin-triggered action, and
    // send a notification to the target user.
    let notify_user = if let Some(token_id) = payload.mfa_mod_token_id {
        principal.is_user(&id)?;
        let token = MfaModToken::find(&token_id).await?;
        token.validate(principal.user_id()?, ip)?;
        warn!("Passkey delete for user {} for key {}", id, name);
        None
    } else {
        if principal
            .validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Delete)
            .is_err()
        {
            principal.validate_group_admin_session()?;
        }
        let target = User::find(id.clone()).await?;
        principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
        warn!(
            "Passkey delete from admin for user {} for key {} from {}",
            id, name, ip
        );
        Some(target)
    };

    let ssf_active = SsfActor::is_active();
    let previous_acr = if principal.is_user(&id).is_ok() {
        principal.session.as_ref().and_then(Session::acr)
    } else {
        None
    };
    let previous_assurance = if ssf_active {
        let target_user = User::find(id.clone()).await?;
        match previous_acr {
            Some(acr) => Some(SsfAssuranceLevel::find_for_user(&target_user, acr).await?),
            None => None,
        }
    } else {
        None
    };
    let passkey = if ssf_active {
        match PasskeyEntity::find(&id, &name).await {
            Ok(passkey) => Some(passkey),
            Err(err) if err.error == ErrorResponseType::NotFound => None,
            Err(err) => return Err(err),
        }
    } else {
        None
    };
    PasskeyEntity::delete(id.clone(), name.clone()).await?;
    if ssf_active && let Some(passkey) = passkey {
        if let Err(err) =
            SsfActor::passkey_credential_change(&passkey, CredentialChangeType::Delete).await
        {
            error!(
                ?err,
                "Could not emit SSF credential-change for passkey deletion"
            );
        }
        if PasskeyEntity::find_for_user(&id).await?.is_empty() {
            let new_acr = if OneTimePassword::find_for_user(&id).await?.is_empty() {
                Acr::password()
            } else {
                Acr::otp()
            };
            if previous_acr.is_some_and(|acr| acr > new_acr) {
                let current = SsfAssuranceLevel {
                    acr: new_acr,
                    backup_eligible: None,
                };
                if let Err(err) =
                    SsfActor::assurance_level_change(id.clone(), previous_assurance, current).await
                {
                    error!(
                        ?err,
                        "Could not emit SSF assurance-level-change for passkey removal"
                    );
                }
            }
        }
    }

    let mut resp = HttpResponse::Ok().finish();

    if let Some(user) = notify_user {
        send_email_passkey_removed(&user, &name).await;
    } else {
        // Make sure to delete any existing MFA cookie when a key is deleted, but only when this was
        // a self-delete via the account dashboard.
        let cookie = ApiCookie::build(COOKIE_MFA, "", 0);
        if let Err(err) = resp.add_cookie(&cookie) {
            error!("Error deleting MFA cookie in post_webauthn_delete: {}", err);
        }
    }

    Ok(resp)
}

/// Starts the registration process for a new WebAuthn Device for this user
///
/// **Permissions**
/// - authenticated and logged in user for this very {id}
#[utoipa::path(
    post,
    path = "/users/{id}/webauthn/register/start",
    tag = "mfa",
    request_body = WebauthnRegStartRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/webauthn/register/start")]
pub async fn post_webauthn_reg_start(
    id: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<WebauthnRegStartRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // If we have a magic link ID in the payload, we do not validate the active session / principal.
    // This is mandatory to make registering a passkey for a completely new account work.
    if payload.magic_link_id.is_some() && req.headers().get(PWD_CSRF_HEADER).is_some() {
        password_reset::handle_put_user_passkey_start(req, id.into_inner(), payload).await
    } else {
        principal.validate_session_auth()?;
        // this endpoint is a CSRF check exception inside the Principal Middleware -> check here!
        principal.validate_session_csrf_exception(&req)?;

        if payload.mfa_mod_token_id.is_none() {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "missing `mfa_mod_token_id`",
            ));
        }
        let mod_token = MfaModToken::find(payload.mfa_mod_token_id.as_ref().unwrap()).await?;
        let ip = real_ip_from_req(&req)?;
        mod_token.validate(principal.user_id()?, ip)?;

        // validate that Principal matches the user
        let id = id.into_inner();
        principal.is_user(&id)?;

        webauthn::register::reg_start(id, payload)
            .await
            .map(|ccr| HttpResponse::Ok().json(ccr))
    }
}

/// Finishes the registration process for a new WebAuthn Device for this user
///
/// **Permissions**
/// - authenticated and logged-in user for this very {id}
/// - valid MagicLink code during password reset
#[utoipa::path(
    post,
    path = "/users/{id}/webauthn/register/finish",
    tag = "mfa",
    request_body = WebauthnRegFinishRequest,
    responses(
        (status = 201, description = "Created"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/webauthn/register/finish")]
pub async fn post_webauthn_reg_finish(
    id: web::Path<String>,
    principal: ReqPrincipal,
    req: HttpRequest,
    Json(payload): Json<WebauthnRegFinishRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    // If we have a magic link ID in the payload, we do not validate the active session / principal.
    // This is mandatory to make registering a passkey for a completely new account work.
    if payload.magic_link_id.is_some() {
        password_reset::handle_put_user_passkey_finish(req, id.into_inner(), payload).await
    } else {
        principal.validate_session_auth()?;
        // this endpoint is a CSRF check exception inside the Principal Middleware -> check here!
        principal.validate_session_csrf_exception(&req)?;

        // validate that Principal matches the user
        let id = id.into_inner();
        principal.is_user(&id)?;

        let ssf_active = SsfActor::is_active();
        let previous_assurance = if ssf_active {
            let previous_user = User::find(id.clone()).await?;
            match principal.session.as_ref().and_then(Session::acr) {
                Some(acr) => Some(SsfAssuranceLevel::find_for_user(&previous_user, acr).await?),
                None => None,
            }
        } else {
            None
        };
        let passkey_name = payload.passkey_name.clone();
        let acr = webauthn::register::reg_finish(id.clone(), payload, false).await?;
        if ssf_active {
            let passkey = PasskeyEntity::find(&id, &passkey_name).await?;
            if let Err(err) =
                SsfActor::passkey_credential_change(&passkey, CredentialChangeType::Create).await
            {
                error!(
                    ?err,
                    "Could not emit SSF credential-change for passkey registration"
                );
            }
        }

        // The registration ceremony is a fresh proof of possession for this very session, and
        // starting it already required an `MfaModToken`. Upgrade the session in place so the user
        // does not need a logout / login round-trip to satisfy `admin_force_mfa`.
        //
        // The session lookup is deliberately graceful: the passkey has already been persisted at
        // this point, so a flow that gets here without a session (during an initial account setup,
        // for instance) must never have its successful registration turned into an error.
        let principal = principal.into_inner();
        if let Some(mut session) = principal.session
            && should_update_acr(&session, acr)
        {
            session.set_acr(acr).await?;
            if ssf_active && previous_assurance.is_some() {
                let user = User::find(id.clone()).await?;
                let current = SsfAssuranceLevel::find_for_user(&user, acr).await?;
                if let Err(err) =
                    SsfActor::assurance_level_change(id.clone(), previous_assurance, current).await
                {
                    error!(
                        ?err,
                        "Could not emit SSF assurance-level-change after passkey registration"
                    );
                }
            }
        }

        Ok(HttpResponse::Created().finish())
    }
}

/// Returns a user's webid document, if enabled
///
/// Note: The way the SwaggerUI is set up currently, the path will not be correct for this single
/// endpoint. It is an absolute path: `/auth/webid/{id}/profile`
#[utoipa::path(
    get,
    path = "/auth/{id}/profile",
    tag = "webid",
    responses(
        (status = 200, description = "Ok", body = WebIdResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
        (status = 405, description = "MethodNotAllowed"),
    ),
)]
#[get("/{id}/profile")]
pub async fn get_user_webid(id: web::Path<String>) -> Result<HttpResponse, ErrorResponse> {
    // check if webid's are enabled globally
    if !RauthyConfig::get().vars.ephemeral_clients.enable_web_id {
        return Ok(HttpResponse::MethodNotAllowed().finish());
    }

    let id = id.into_inner();
    let webid = WebId::find(id).await?;
    let user = User::find(webid.user_id.clone()).await?;

    let resp = WebIdResponse {
        webid: webid.into(),
        issuer: RauthyConfig::get().issuer.clone(),
        email: user.email,
        given_name: if user.given_name.is_empty() {
            None
        } else {
            Some(user.given_name)
        },
        family_name: user.family_name,
        language: user.language,
    };

    WebId::try_into_turtle(resp)
        .map(|content| HttpResponse::Ok().content_type(TEXT_TURTLE).body(content))
}

/// Returns data and options set by the user for the `webid` preferences
#[utoipa::path(
    get,
    path = "/users/{id}/webid/data",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = WebId),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
        (status = 405, description = "MethodNotAllowed"),
    ),
)]
#[get("/users/{id}/webid/data")]
pub async fn get_user_webid_data(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    // check if webid's are enabled globally
    if !RauthyConfig::get().vars.ephemeral_clients.enable_web_id {
        return Ok(HttpResponse::MethodNotAllowed().finish());
    }

    // check auth
    principal.validate_session_auth()?;

    let id = id.into_inner();
    if principal.is_user(&id).is_err() {
        // if the user id does not match, check if the principal is an admin
        principal.validate_admin_session()?;
    }

    // request is valid -> either the user requests own data, or it is an admin
    let webid = WebId::find(id).await?;

    Ok(HttpResponse::Ok().json(webid))
}

/// Returns data and options set by the user for the `webid` preferences. Data must be serialized
/// in ntriples.
#[utoipa::path(
    put,
    path = "/users/{id}/webid/data",
    tag = "users",
    request_body = WebIdRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 405, description = "MethodNotAllowed"),
    ),
)]
#[put("/users/{id}/webid/data")]
pub async fn put_user_webid_data(
    id: web::Path<String>,
    principal: ReqPrincipal,
    Json(payload): Json<WebIdRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    let vars = &RauthyConfig::get().vars;
    if !vars.ephemeral_clients.enable_web_id {
        return Ok(HttpResponse::MethodNotAllowed().finish());
    }
    payload.validate()?;

    // check auth
    principal.validate_session_auth()?;
    let id = id.into_inner();
    principal.is_user(&id)?;

    let web_id = WebId::try_new(
        id,
        payload.custom_triples.as_deref(),
        payload.expose_email,
        vars.server.pub_url.as_str(),
    )
    .map_err(|e| {
        ErrorResponse::new(
            ErrorResponseType::BadRequest,
            format!("Invalid custom data. {e}"),
        )
    })?;

    WebId::upsert(web_id).await?;

    Ok(HttpResponse::Ok().finish())
}

/// Request a password reset
///
/// This Endpoint will always return an `OK` to not provide any additional attack surface.
/// Only if the provided E-Mail exists in the Database, a password reset E-Mail will be sent out,
/// otherwise it will just be ignored but still return an `OK`.
#[utoipa::path(
    post,
    path = "/users/request_reset",
    tag = "users",
    request_body = RequestResetRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
    ),
)]
#[post("/users/request_reset")]
pub async fn post_user_password_request_reset(
    req: HttpRequest,
    Json(payload): Json<RequestResetRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    info!(
        "Password reset request for '{}' from IP {}",
        payload.email,
        real_ip_from_req(&req)?
    );
    let challenge = Pow::validate(&payload.pow)?;
    if let Some(dur_ms) = payload.pow_solve_dur_ms
        && dur_ms >= 0
    {
        POW_SOLVE_DURATION.record(u64::try_from(dur_ms).unwrap_or(u64::MAX));
    }
    PowEntity::check_prevent_reuse(challenge.to_string()).await?;

    // Keep password-reset redirects on the configured client allow-list.
    if let Some(redirect_uri) = &payload.redirect_uri
        && !RauthyConfig::get()
            .vars
            .user_registration
            .allow_open_redirect
    {
        validate_reg_redirect_uri(redirect_uri).await?;
    }
    debug!("Reset requested with uri: {:?}", payload.redirect_uri);

    match User::find_by_email(payload.email).await {
        Ok(user) => user
            .request_password_reset(payload.redirect_uri)
            .await
            .map(|()| HttpResponse::Ok().status(StatusCode::OK).finish()),
        Err(_) => {
            // always return OK, no matter what, for username enumeration prevention
            Ok(HttpResponse::Ok().status(StatusCode::OK).finish())
        }
    }
}

/// Returns a single user by its *email*
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    get,
    path = "/users/email/{email}",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/users/email/{email}")]
pub async fn get_user_by_email(
    path: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Read)?;

    let user = User::find_by_email(path.into_inner()).await?;
    // same per-target view gate as get_user_by_id: a group admin only gets the full details of
    // a user it manages, otherwise this endpoint would leak any user's profile by email.
    if principal.is_session_group_admin() && principal.user_id() != Ok(user.id.as_str()) {
        principal.validate_group_admin_can_view(user.roles_iter(), user.groups_iter())?;
    }
    let values = UserValues::find(&user.id).await?;

    Ok(HttpResponse::Ok().json(user.into_response(values)))
}

/// Modifies a user
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    put,
    path = "/users/{id}",
    tag = "users",
    request_body = UpdateUserRequest,
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[put("/users/{id}")]
pub async fn put_user_by_id(
    id: web::Path<String>,
    req: HttpRequest,
    principal: ReqPrincipal,
    Json(payload): Json<UpdateUserRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    UserValuesValidator {
        given_name: payload.given_name.as_deref(),
        family_name: payload.family_name.as_deref(),
        // has its own endpoint for updates
        preferred_username: None,
        user_values: payload.user_values.as_ref(),
    }
    .validate()?;

    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Update)?;

    let id = id.into_inner();
    let target = User::find(id.clone()).await?;
    // a group admin may only modify a managed, non-admin user, and within that may not
    // change roles or group memberships outside its prefix. It may always manage
    // itself though (the admin-target guard would otherwise reject the self-edit), so the
    // per-target manage check is skipped for self; the role / group guards still apply.
    if principal.user_id() != Ok(target.id.as_str()) {
        principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
    }
    principal.validate_group_admin_user_change(
        target.roles_iter(),
        target.groups_iter(),
        &payload.roles,
        payload.groups.as_deref().unwrap_or_default(),
    )?;

    let preferred_username = UserValues::find_preferred_username(&id).await?;
    handle_put_user_by_id(id, req, principal, payload, preferred_username).await
}

/// Modifies a user via a patch operation
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    patch,
    path = "/users/{id}",
    tag = "users",
    request_body = PatchOp,
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[patch("/users/{id}")]
pub async fn patch_user(
    id: web::Path<String>,
    req: HttpRequest,
    principal: ReqPrincipal,
    Json(payload): Json<PatchOp>,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Update)?;

    let user_id = id.into_inner();
    let target = User::find(user_id.clone()).await?;
    // a group admin may always manage itself: it reaches its own detail view from the account
    // dashboard, and the admin-target guards below would otherwise reject the self-edit (it is
    // a `rauthy_admin:*` itself). The role / group guards still apply, so it cannot escalate.
    let is_self = principal.user_id() == Ok(target.id.as_str());

    let (mut upd_req, has_preferred_username) = User::patch(user_id.clone(), payload).await?;

    // A group admin may also patch an as-yet-unmanaged ordinary user to add it to one of its
    // groups (the "add to my groups" flow). In that case the admin never saw the
    // user's existing memberships, so the submitted groups are scoped: out-of-scope
    // memberships are preserved and only in-scope additions are applied, instead of replacing
    // the whole set. This is a no-op for users the admin already manages (the UI submits the
    // full set there) and for full admins / ApiKeys / self-edits.
    if principal.is_session_group_admin()
        && !is_self
        && !principal.group_admin_can_manage(target.roles_iter(), target.groups_iter())
    {
        let submitted = upd_req.groups.take().unwrap_or_default();
        upd_req.groups =
            Some(principal.group_admin_scoped_groups(target.groups_iter(), &submitted));
    }

    upd_req.validate()?;

    let new_groups = upd_req.groups.as_deref().unwrap_or_default();
    // only managed groups may be changed and roles may never be touched (applies to self too) ...
    principal.validate_group_admin_user_change(
        target.roles_iter(),
        target.groups_iter(),
        &upd_req.roles,
        new_groups,
    )?;
    // ... and the admin must be able to manage the user either before or after the change, so
    // a patch that brings a previously unmanaged user into scope is allowed. A group admin may
    // always manage itself, so this gate is skipped for the self-edit.
    if !is_self {
        principal.validate_group_admin_can_manage_change(
            target.roles_iter(),
            target.groups_iter(),
            &upd_req.roles,
            new_groups,
        )?;
    }

    handle_put_user_by_id(user_id, req, principal, upd_req, has_preferred_username).await
}

#[inline]
async fn handle_put_user_by_id(
    user_id: String,
    req: HttpRequest,
    principal: ReqPrincipal,
    payload: UpdateUserRequest,
    preferred_username: Option<String>,
) -> Result<HttpResponse, ErrorResponse> {
    let actor_id = principal.user_id();
    if actor_id.is_err() && principal.api_key.is_none() {
        return Err(ErrorResponse::new(
            ErrorResponseType::Forbidden,
            "No authenticated user or API key for user update",
        ));
    }
    let is_self_update = actor_id == Ok(user_id.as_str());
    let password_reset_by = if payload.password.is_some() && !is_self_update {
        Some(match actor_id {
            Ok(actor_id) => User::find(actor_id.to_string()).await?.email,
            Err(err) => {
                let api_key = principal.api_key.as_ref().ok_or(err)?;
                format!("API key {}", api_key.name)
            }
        })
    } else {
        None
    };
    let previous = if SsfActor::is_active() {
        let previous = User::find(user_id.clone()).await?;
        let previous_values = UserValues::find(&user_id).await?;
        Some((previous, previous_values))
    } else {
        None
    };
    let password_changed = payload.password.is_some();
    let (user, user_values, is_new_admin) = User::update(
        user_id,
        payload,
        None,
        preferred_username,
        is_self_update,
        password_reset_by.as_deref(),
    )
    .await?;

    if SsfActor::is_active()
        && password_changed
        && let Err(err) = SsfActor::credential_change(
            user.id.clone(),
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type: CredentialType::Password,
                change_type: CredentialChangeType::Update,
                friendly_name: None,
                fido2_aaguid: None,
            },
        )
        .await
    {
        error!(
            ?err,
            "Could not emit SSF credential-change for password update"
        );
    }
    if let Some((previous, previous_values)) = previous
        && let Err(err) = SsfActor::user_updated(
            &previous,
            &user,
            previous_values.as_ref(),
            user_values.as_ref(),
        )
        .await
    {
        error!(?err, "Could not emit SSF events for user update");
    }

    if is_new_admin {
        RauthyConfig::get()
            .tx_events
            .send_async(Event::new_rauthy_admin(
                user.email.clone(),
                real_ip_from_req(&req)?.to_string(),
            ))
            .await
            .unwrap();
    }

    let cloned = user.clone();
    task::spawn(async move {
        let email = cloned.email.clone();
        if let Err(err) = ClientScim::create_update_user(cloned).await {
            error!(
                "Error during SCIM Client user update for {}: {:?}",
                email, err
            );
        }
    });

    Ok(HttpResponse::Ok().json(user.into_response(user_values)))
}

/// Allows modification of specific user values from the user himself
///
/// **Permissions**
/// - authenticated user
#[utoipa::path(
    put,
    path = "/users/{id}/self",
    tag = "users",
    request_body = UpdateUserSelfRequest,
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 202, description = "E-Mail change accepted", body = UserResponse),
        (status = 400, description = "E-Mail change denied", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[put("/users/{id}/self")]
pub async fn put_user_self(
    id: web::Path<String>,
    principal: ReqPrincipal,
    Json(payload): Json<UpdateUserSelfRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;
    payload.validate()?;

    // make sure the logged-in user can only update itself
    let id = id.into_inner();
    principal.is_user(&id)?;

    // the payload replaces the stored values, omitted `user_values` delete them
    let (stored, preferred_username) = User::upd_req_from_db(id.clone()).await?;
    UserValuesValidator {
        given_name: payload.given_name.as_deref(),
        family_name: payload.family_name.as_deref(),
        preferred_username: preferred_username.as_deref(),
        user_values: payload.user_values.as_ref(),
    }
    .validate_update(&UserValuesValidator::from_update_req(
        &stored,
        preferred_username.as_deref(),
    ))?;

    let previous = if SsfActor::is_active() {
        let previous = User::find(id.clone()).await?;
        let previous_values = UserValues::find(&id).await?;
        Some((previous, previous_values))
    } else {
        None
    };
    let password_changed = payload.password_new.is_some();
    let (user, user_values, email_updated) = User::update_self_req(id.clone(), payload).await?;

    if SsfActor::is_active()
        && password_changed
        && let Err(err) = SsfActor::credential_change(
            user.id.clone(),
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type: CredentialType::Password,
                change_type: CredentialChangeType::Update,
                friendly_name: None,
                fido2_aaguid: None,
            },
        )
        .await
    {
        error!(
            ?err,
            "Could not emit SSF credential-change for self password update"
        );
    }
    if let Some((previous, previous_values)) = previous
        && let Err(err) = SsfActor::user_updated(
            &previous,
            &user,
            previous_values.as_ref(),
            user_values.as_ref(),
        )
        .await
    {
        error!(?err, "Could not emit SSF events for self user update");
    }

    let cloned = user.clone();
    task::spawn(async move {
        let email = cloned.email.clone();
        if let Err(err) = ClientScim::create_update_user(cloned).await {
            error!(
                "Error during SCIM Client user update (self) for {}: {:?}",
                email, err
            );
        }
    });

    if email_updated {
        Ok(HttpResponse::Accepted().json(user.into_response(user_values)))
    } else {
        Ok(HttpResponse::Ok().json(user.into_response(user_values)))
    }
}

/// Check if user self-deletion is allowed.
///
/// Self-deletion is forbidden, if the user is assigned to the `rauthy_admin` rule as part of the
/// anti-lockout rules.
///
/// **Permissions**
/// - authenticated user
#[utoipa::path(
    get,
    path = "/users/{id}/self/delete",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 406, description = "NotAccepted", body = ErrorResponse),
    ),
)]
#[get("/users/{id}/self/delete")]
pub async fn get_user_self_delete_config(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;

    if !RauthyConfig::get().vars.user_delete.enable_self_delete {
        return Err(ErrorResponse::new(
            ErrorResponseType::NotAccepted,
            "User self-delete is disabled",
        ));
    }

    // make sure the logged-in user can only delete itself
    let id = id.into_inner();
    principal.is_user(&id)?;

    let user = User::find(id).await?;
    if user.roles_iter().any(|r| r == RAUTHY_ADMIN_ROLE) {
        Err(ErrorResponse::new(
            ErrorResponseType::NotAccepted,
            "A `rauthy_admin` cannot be self-deleted",
        ))
    } else {
        Ok(HttpResponse::Accepted().finish())
    }
}

/// DELETE for a user by self-service, if enabled
///
/// This endpoint always deletes this very user the session is valid for.
///
/// **Permissions**
/// - authenticated user
#[utoipa::path(
    delete,
    path = "/users/{id}/self/delete",
    tag = "users",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 406, description = "NotAccepted", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}/self/delete")]
pub async fn delete_user_self(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_session_auth()?;

    if !RauthyConfig::get().vars.user_delete.enable_self_delete {
        return Err(ErrorResponse::new(
            ErrorResponseType::NotAccepted,
            "User self-delete is disabled",
        ));
    }

    // make sure the logged-in user can only delete itself
    let id = id.into_inner();
    principal.is_user(&id)?;

    let user = User::find(id).await?;
    if user.roles_iter().any(|r| r == RAUTHY_ADMIN_ROLE) {
        return Err(ErrorResponse::new(
            ErrorResponseType::NotAccepted,
            "A `rauthy_admin` cannot be self-deleted",
        ));
    }

    handle_user_delete(user).await
}

async fn handle_user_delete(user: User) -> Result<HttpResponse, ErrorResponse> {
    logout::execute_backchannel_logout(None, Some(user.id.clone())).await?;

    // sessions and other tables have a cascading FK to the users table
    user.delete().await?;
    if SsfActor::is_active()
        && let Err(err) = SsfActor::session_revoked(user.id.clone(), None).await
    {
        error!(?err, "Could not emit SSF session-revoked for user deletion");
    }

    let clients_scim = ClientScim::find_all().await?;
    task::spawn(async move {
        let email = user.email.clone();

        for client_scim in clients_scim {
            if let Err(err) = client_scim.delete_user(&user).await {
                error!(
                    "Error during SCIM Client user delete for {}: {:?}",
                    email, err
                );
            }
        }
    });

    Ok(HttpResponse::NoContent().finish())
}

/// Allows an authenticated and logged-in user to convert his account to passkey only
///
/// **Permissions**
/// - authenticated user
#[utoipa::path(
    post,
    path = "/users/{id}/self/convert_passkey",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = UserResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/users/{id}/self/convert_passkey")]
pub async fn post_user_self_convert_passkey(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    let id = id.into_inner();
    principal.validate_user_session(&id)?;

    User::convert_to_passkey(id.clone()).await?;
    if SsfActor::is_active()
        && let Err(err) = SsfActor::credential_change(
            id,
            CredentialChangeEvent {
                common: CaepOptionalClaims::default(),
                credential_type: CredentialType::Password,
                change_type: CredentialChangeType::Delete,
                friendly_name: None,
                fido2_aaguid: None,
            },
        )
        .await
    {
        error!(
            ?err,
            "Could not emit SSF credential-change for passkey conversion"
        );
    }
    Ok(HttpResponse::Ok().finish())
}

/// Retrieve the UserValues config.
///
/// This is the same config as the one being inserted into the HTML `<template>` during registration
/// or user values editing.
#[utoipa::path(
    get,
    path = "/users/values_config",
    tag = "users",
    responses(
        (status = 200, description = "Ok", body = VarsUserValuesConfig),
    ),
)]
#[get("/users/values_config")]
pub async fn get_user_values_config(
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    // Open registration exposes this config in the registration page.
    if !RauthyConfig::get().vars.user_registration.enable {
        principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Read)?;
    }
    Ok(HttpResponse::Ok().json(&RauthyConfig::get().vars.user_values))
}

/// Allows modification of specific user values from the user himself
///
/// **Permissions**
/// - authenticated user
#[utoipa::path(
    put,
    path = "/users/{id}/self/preferred_username",
    tag = "users",
    request_body = PreferredUsernameRequest,
    responses(
        (status = 200, description = "Ok"),
        (status = 400, description = "BadRequest", body = ErrorResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 406, description = "NotAccepted", body = ErrorResponse),
    ),
)]
#[put("/users/{id}/self/preferred_username")]
pub async fn put_user_self_preferred_username(
    id: web::Path<String>,
    principal: ReqPrincipal,
    payload: Json<PreferredUsernameRequest>,
) -> Result<HttpResponse, ErrorResponse> {
    payload.validate()?;

    let id = id.into_inner();
    let payload = payload.into_inner();
    let ssf_active = SsfActor::is_active();
    let previous_username = if ssf_active {
        UserValues::find(&id)
            .await?
            .and_then(|values| values.preferred_username)
    } else {
        None
    };
    let new_username = payload.preferred_username.clone();
    let username_changed = ssf_active && previous_username != new_username;
    let force_overwrite = payload.force_overwrite == Some(true);

    if principal
        .validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Update)
        .is_err()
    {
        // neither an ApiKey nor a full admin: force-overwrite is reserved for full admins,
        // whether the caller is the user itself or a delegated group admin
        if force_overwrite {
            return Err(ErrorResponse::new(
                ErrorResponseType::Forbidden,
                "Only a full admin can 'force_overwrite' the 'preferred_username'",
            ));
        }
        // not the logged-in user updating its own username: then it must be a group admin
        // that manages the target, and it may only set the name while it is still empty
        if principal.validate_user_session(&id).is_err() {
            principal.validate_group_admin_session()?;
            let target = User::find(id.clone()).await?;
            principal.validate_group_admin_can_manage(target.roles_iter(), target.groups_iter())?;
            if UserValues::find(&id)
                .await?
                .and_then(|v| v.preferred_username)
                .is_some()
            {
                return Err(ErrorResponse::new(
                    ErrorResponseType::Forbidden,
                    "Group admins cannot overwrite an existing 'preferred_username'",
                ));
            }
        }
    }

    let config = &RauthyConfig::get().vars.user_values.preferred_username;
    let is_empty =
        payload.preferred_username.is_none() || payload.preferred_username.as_deref() == Some("");

    if is_empty {
        if config.preferred_username == UserValueConfigValue::Required {
            return Err(ErrorResponse::new(
                ErrorResponseType::BadRequest,
                "The 'preferred_username' is required and must not be empty",
            ));
        }
    } else if config.blacklist.contains(
        &payload
            .preferred_username
            .as_ref()
            .unwrap()
            .to_lowercase()
            .into(),
    ) {
        return Err(ErrorResponse::new(
            ErrorResponseType::NotAccepted,
            format!(
                "username '{}' is blacklisted",
                payload.preferred_username.as_ref().unwrap()
            ),
        ));
    }

    if !force_overwrite
        && config.immutable
        && let Some(values) = UserValues::find(&id).await?
        && values.preferred_username.is_some()
    {
        return Err(ErrorResponse::new(
            ErrorResponseType::BadRequest,
            "The 'preferred_username' is immutable",
        ));
    }

    if is_empty {
        UserValues::delete_preferred_username(id.clone()).await?;
    } else {
        UserValues::upsert_preferred_username(id.clone(), payload.preferred_username.unwrap())
            .await?;
    }
    if SsfActor::is_active() && username_changed {
        let value = new_username.map_or(serde_json::Value::Null, serde_json::Value::String);
        let claims = SsfClaims::from_iter([("preferred_username".to_string(), value)]);
        if let Err(err) = SsfActor::token_claims_change(id, claims).await {
            error!(
                ?err,
                "Could not emit SSF token-claims-change for preferred username"
            );
        }
    }

    Ok(HttpResponse::Ok().finish())
}

/// Deletes a user
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    delete,
    path = "/users/{id}",
    tag = "users",
    responses(
        (status = 204, description = "NoContent"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[delete("/users/{id}")]
pub async fn delete_user_by_id(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Users, AccessRights::Delete)?;
    let user = User::find(id.into_inner()).await?;
    handle_user_delete(user).await
}

fn should_update_acr(session: &Session, new: Acr) -> bool {
    session.acr().is_none_or(|current| new > current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rauthy_data::entity::sessions::SessionState;
    #[test]
    fn test_passkey_registration_upgrades_existing_mfa_session() {
        let session = session_principal("alice", &[], true).session.unwrap();
        assert!(
            should_update_acr(&session, Acr::Four),
            "ACR 4 must upgrade ACR 2"
        );
        assert!(
            !should_update_acr(&session, Acr::One),
            "weaker ACR must not upgrade"
        );
    }
    fn session_principal(user_id: &str, roles: &[&str], is_mfa: bool) -> Principal {
        let now = Timestamp::now().as_second();
        Principal {
            session: Some(Session {
                id: "session_id_0123".to_string(),
                csrf_token: "csrf_token_0123".to_string(),
                user_id: Some(user_id.to_string()),
                roles: Some(roles.join(",")),
                groups: None,
                acr: if is_mfa { 2 } else { 1 },
                state: SessionState::Auth,
                exp: now + 3600,
                last_seen: now,
                remote_ip: None,
            }),
            api_key: None,
            roles: roles.iter().map(ToString::to_string).collect(),
        }
    }

    #[tokio::test]
    async fn test_consent_access_plain_user_gets_the_user_error() {
        let user = session_principal("alice", &["user"], true);
        let err = validate_consent_access(&user, "bob", AccessRights::Read)
            .await
            .unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Forbidden);
        assert_eq!(err.message, "Access is forbidden with this user");
    }

    #[test]
    fn test_consent_session_role() {
        // a full admin on another user's consents must go through the admin session gate,
        // which enforces `admin_force_mfa`
        let admin = session_principal("admin", &[RAUTHY_ADMIN_ROLE], false);
        assert_eq!(
            consent_session_role(&admin, "bob").unwrap(),
            ConsentSessionRole::Admin
        );
        // own consents, also for admins and group admins
        assert_eq!(
            consent_session_role(&admin, "admin").unwrap(),
            ConsentSessionRole::Owner
        );
        let ga = session_principal("ga", &["rauthy_admin:dev"], false);
        assert_eq!(
            consent_session_role(&ga, "ga").unwrap(),
            ConsentSessionRole::Owner
        );
        assert_eq!(
            consent_session_role(&ga, "bob").unwrap(),
            ConsentSessionRole::GroupAdmin
        );
        let user = session_principal("alice", &["user"], false);
        assert_eq!(
            consent_session_role(&user, "alice").unwrap(),
            ConsentSessionRole::Owner
        );
        let err = consent_session_role(&user, "bob").unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Forbidden);
        assert_eq!(err.message, "Access is forbidden with this user");
        // no session at all
        let err = consent_session_role(&Principal::default(), "bob").unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Unauthorized);
    }

    #[test]
    fn test_redirect_uri_matches_client() {
        // Host-locked prefixes match themselves and continuations at a boundary.
        assert!(redirect_uri_matches_client(
            "https://app.example.com",
            "https://app.example.com"
        ));
        assert!(redirect_uri_matches_client(
            "https://app.example.com/callback?x=1#f",
            "https://app.example.com"
        ));
        assert!(redirect_uri_matches_client(
            "app.example.com/x",
            "app.example.com"
        ));
        assert!(redirect_uri_matches_client(
            "https://app.example.com/cb/",
            "https://app.example.com/cb/"
        ));

        // Boundary violations must not match.
        assert!(!redirect_uri_matches_client(
            "https://app.example.com.evil.com/x",
            "https://app.example.com"
        ));
        assert!(!redirect_uri_matches_client(
            "https://evil.com/app.example.com/",
            "https://app.example.com/"
        ));

        // Degenerate `client_uri`s without a non-empty host must never match, no matter what
        // the remainder of `redirect_uri` is (open redirect).
        for bad in ["https://", "http://", "/", "//", "///", "?x=1", "#f", ""] {
            assert!(
                !redirect_uri_matches_client("https://evil.com/phish", bad),
                "client_uri={bad:?}"
            );
            assert!(
                !redirect_uri_matches_client("javascript:alert(1)//x", bad),
                "client_uri={bad:?}"
            );
        }

        // A `javascript:` prefix still locks the final URL to itself (the resolved URL is
        // unparseable, and the frontend normalizes it before navigating), so only its own
        // continuations may match.
        assert!(redirect_uri_matches_client(
            "javascript:alert(1)//x",
            "javascript:alert(1)/"
        ));
        assert!(!redirect_uri_matches_client(
            "https://evil.com/phish",
            "javascript:alert(1)/"
        ));
    }
}
