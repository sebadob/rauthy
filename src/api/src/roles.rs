use crate::ReqPrincipal;
use actix_web::web::Json;
use actix_web::{HttpResponse, delete, get, post, put, web};
use rauthy_api_types::roles::{RoleRequest, RoleResponse};
use rauthy_api_types::users::UserResponseSimple;
use rauthy_data::entity::api_keys::{AccessGroup, AccessRights};
use rauthy_data::entity::roles::Role;
use rauthy_data::entity::users::{MembershipChangeTracking, User};
use rauthy_error::ErrorResponse;
use rauthy_service::ssf::SsfActor;
use tracing::error;
use validator::Validate;

/// Returns all existing roles
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    get,
    path = "/roles",
    tag = "roles",
    responses(
        (status = 200, description = "Ok", body = [RoleResponse]),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[get("/roles")]
pub async fn get_roles(principal: ReqPrincipal) -> Result<HttpResponse, ErrorResponse> {
    // group admins need to read the role list so the user management UI works
    principal.validate_api_key_or_group_admin(AccessGroup::Roles, AccessRights::Read)?;

    let roles = Role::find_all()
        .await?
        .into_iter()
        .map(RoleResponse::from)
        .collect::<Vec<_>>();

    Ok(HttpResponse::Ok().json(roles))
}

/// Adds a new role to the database
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    post,
    path = "/roles",
    tag = "roles",
    request_body = RoleRequest,
    responses(
        (status = 200, description = "Ok", body = RoleResponse),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[post("/roles")]
pub async fn post_role(
    Json(payload): Json<RoleRequest>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Roles, AccessRights::Create)?;
    payload.validate()?;

    Role::create(payload)
        .await
        .map(|r| HttpResponse::Ok().json(RoleResponse::from(r)))
}

/// Modifies a roles name
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    put,
    path = "/roles/{id}",
    tag = "roles",
    request_body = RoleRequest,
    responses(
        (status = 200, description = "Ok", body = Role),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[put("/roles/{id}")]
pub async fn put_role(
    id: web::Path<String>,
    Json(payload): Json<RoleRequest>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Roles, AccessRights::Update)?;
    payload.validate()?;

    let old_name = id.into_inner();
    let tracking = if SsfActor::is_active() {
        MembershipChangeTracking::Enabled
    } else {
        MembershipChangeTracking::Disabled
    };
    let update = Role::update(old_name.clone(), payload.role, payload.meta, tracking).await?;
    let role = update.role;
    if old_name != role.name
        && let Err(err) = SsfActor::role_membership_changes(update.membership_changes).await
    {
        error!(?err, "Could not emit SSF events for role rename");
    }
    Ok(HttpResponse::Ok().json(RoleResponse::from(role)))
}

/// Deletes a role
///
/// It will be deleted from all currently assigned users too and this operation cannot be reverted.
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    delete,
    path = "/roles/{id}",
    tag = "roles",
    responses(
        (status = 200, description = "Ok"),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
    ),
)]
#[delete("/roles/{id}")]
pub async fn delete_role(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_admin_session(AccessGroup::Roles, AccessRights::Delete)?;

    let role_name = id.into_inner();
    let tracking = if SsfActor::is_active() {
        MembershipChangeTracking::Enabled
    } else {
        MembershipChangeTracking::Disabled
    };
    let membership_changes = Role::delete(&role_name, tracking).await?;
    if let Err(err) = SsfActor::role_membership_changes(membership_changes).await {
        error!(?err, "Could not emit SSF events for role deletion");
    }
    Ok(HttpResponse::Ok().finish())
}

/// Returns all users that are assigned to this role
///
/// **Permissions**
/// - rauthy_admin
#[utoipa::path(
    get,
    path = "/roles/{id}/users",
    tag = "roles",
    responses(
        (status = 200, description = "Ok", body = [UserResponseSimple]),
        (status = 401, description = "Unauthorized", body = ErrorResponse),
        (status = 403, description = "Forbidden", body = ErrorResponse),
        (status = 404, description = "NotFound", body = ErrorResponse),
    ),
)]
#[get("/roles/{id}/users")]
pub async fn get_role_users(
    id: web::Path<String>,
    principal: ReqPrincipal,
) -> Result<HttpResponse, ErrorResponse> {
    principal.validate_api_key_or_group_admin(AccessGroup::Users, AccessRights::Read)?;

    let role = Role::find(&id.into_inner()).await?;

    let users = User::find_with_role(&role.name)
        .await?
        .into_iter()
        .map(UserResponseSimple::from)
        .collect::<Vec<_>>();

    Ok(HttpResponse::Ok().json(users))
}
