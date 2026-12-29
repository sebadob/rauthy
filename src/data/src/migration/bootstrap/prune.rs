//! Deletes the bootstrap entries that are listed in `managed.json`, but are gone from their data
//! file. Only runs with `bootstrap.reconcile`, after the reconcile itself.

use crate::entity::clients::Client as ClientEntity;
use crate::entity::clients_scim::ClientScim;
use crate::entity::failed_backchannel_logout::FailedBackchannelLogout;
use crate::entity::groups::Group as GroupEntity;
use crate::entity::roles::Role as RoleEntity;
use crate::entity::scopes::Scope as ScopeEntity;
use crate::entity::user_login_states::UserLoginState;
use crate::entity::users::MembershipChangeTracking;
use crate::migration::bootstrap::types::{Client, Group, Role, Scope};
use crate::rauthy_config::RauthyConfig;
use rauthy_common::constants::RAUTHY_ADMIN_ROLE;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use serde::Deserialize;
use tracing::{debug, info};

/// The entries the bootstrap files own: each one is deleted once it is removed from its data
/// file. Rauthy only reads this file and never writes it.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Managed {
    #[serde(default)]
    clients: Vec<String>,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    roles: Vec<String>,
    #[serde(default)]
    scopes: Vec<String>,
}

/// The managed entries that are gone from their data files.
#[derive(Debug, Default, PartialEq)]
pub struct Prune {
    clients: Vec<String>,
    groups: Vec<String>,
    roles: Vec<String>,
    scopes: Vec<String>,
}

fn path(file: &str) -> String {
    format!(
        "{}/{file}.json",
        RauthyConfig::get().vars.bootstrap.bootstrap_dir
    )
}

/// Reads and validates `managed.json`. Without the file, nothing is ever deleted.
pub async fn load() -> Result<Option<Managed>, ErrorResponse> {
    let path = path("managed");
    let Ok(content) = tokio::fs::read(&path).await else {
        debug!("No '{path}', nothing will be pruned");
        return Ok(None);
    };
    let managed = serde_json::from_slice::<Managed>(&content)?;
    if let Err(err) = managed.validate() {
        panic!("Validation error in '{path}': {err}");
    }

    // A missing data file is more likely a failed mount than the intent to delete every entry.
    for (file, entries) in [
        ("clients", &managed.clients),
        ("groups", &managed.groups),
        ("roles", &managed.roles),
        ("scopes", &managed.scopes),
    ] {
        if !entries.is_empty() && !tokio::fs::try_exists(self::path(file)).await? {
            panic!(
                "'{path}' lists {file}, but '{}' does not exist. To delete all of them, keep the \
                file with an empty array.",
                self::path(file)
            );
        }
    }

    Ok(Some(managed))
}

impl Managed {
    fn validate(&self) -> Result<(), String> {
        for (typ, entries) in [
            ("clients", &self.clients),
            ("groups", &self.groups),
            ("roles", &self.roles),
            ("scopes", &self.scopes),
        ] {
            if entries.iter().any(|e| e.trim().is_empty()) {
                return Err(format!("`{typ}` contains an empty entry"));
            }
        }

        // the same entries the API refuses to delete, plus the default OIDC scopes, which the
        // reconcile does not manage
        if self.clients.iter().any(|c| c == "rauthy") {
            return Err("the `rauthy` client must not be deleted".to_string());
        }
        if self.roles.iter().any(|r| r == RAUTHY_ADMIN_ROLE) {
            return Err(format!(
                "the `{RAUTHY_ADMIN_ROLE}` role must not be deleted"
            ));
        }
        if let Some(s) = self.scopes.iter().find(|s| !ScopeEntity::is_custom(s)) {
            return Err(format!("the default OIDC scope `{s}` must not be deleted"));
        }

        Ok(())
    }

    /// Finds the entries that are gone from the data files. An entry stays if it matches an `id`
    /// or a `name` in its file, so that a listed name never deletes an entry that is still
    /// declared with an `id`.
    pub fn to_prune(
        &self,
        clients: &[Client],
        groups: &[Group],
        roles: &[Role],
        scopes: &[Scope],
    ) -> Prune {
        Prune {
            clients: missing(
                &self.clients,
                clients.iter().map(|c| (Some(c.id.as_str()), "")),
            ),
            groups: missing(
                &self.groups,
                groups.iter().map(|g| (g.id.as_deref(), g.name.as_str())),
            ),
            roles: missing(
                &self.roles,
                roles.iter().map(|r| (r.id.as_deref(), r.name.as_str())),
            ),
            scopes: missing(
                &self.scopes,
                scopes.iter().map(|s| (s.id.as_deref(), s.name.as_str())),
            ),
        }
    }
}

fn missing<'a>(
    managed: &[String],
    declared: impl Iterator<Item = (Option<&'a str>, &'a str)>,
) -> Vec<String> {
    let declared = declared.collect::<Vec<_>>();
    managed
        .iter()
        .filter(|m| {
            !declared
                .iter()
                .any(|(id, name)| *id == Some(m.as_str()) || name == m)
        })
        .cloned()
        .collect()
}

/// Finds the database entry for a managed entry: by `id` first, then by `name`.
fn find_entry<'a, T>(
    existing: &'a [T],
    entry: &str,
    key: impl Fn(&T) -> (&str, &str),
) -> Option<&'a T> {
    existing
        .iter()
        .find(|e| key(e).0 == entry)
        .or_else(|| existing.iter().find(|e| key(e).1 == entry))
}

impl Prune {
    /// Deletes the entries, clients first, so that deleting a scope never updates a client that
    /// is deleted anyway.
    pub async fn execute(self) -> Result<(), ErrorResponse> {
        let mut deleted = 0;

        if !self.clients.is_empty() {
            let existing = ClientEntity::find_all().await?;
            for entry in self.clients {
                let Some(client) = existing.iter().find(|c| c.id == entry) else {
                    debug!("Managed client '{entry}' does not exist");
                    continue;
                };
                // Like the API, minus the backchannel logout: the client is removed on purpose,
                // and the logout lives in a higher layer.
                UserLoginState::delete_all_by_cid(client.id.clone()).await?;
                FailedBackchannelLogout::delete_all_by_client(client.id.clone()).await?;
                client.delete().await?;
                info!("Pruned client '{entry}', it was removed from clients.json");
                deleted += 1;
            }
        }

        if !self.scopes.is_empty() {
            let existing = ScopeEntity::find_all().await?;
            for entry in self.scopes {
                let Some(scope) = find_entry(&existing, &entry, |e| (&e.id, &e.name)) else {
                    debug!("Managed scope '{entry}' does not exist");
                    continue;
                };
                // a scope listed by id may still be a default one
                if !ScopeEntity::is_custom(&scope.name) {
                    return Err(ErrorResponse::new(
                        ErrorResponseType::BadRequest,
                        format!(
                            "the default OIDC scope `{}` must not be deleted",
                            scope.name
                        ),
                    ));
                }
                ScopeEntity::delete(&scope.id).await?;
                info!(
                    "Pruned scope '{}', it was removed from scopes.json",
                    scope.name
                );
                deleted += 1;
            }
        }

        if !self.roles.is_empty() {
            let existing = RoleEntity::find_all().await?;
            for entry in self.roles {
                let Some(role) = find_entry(&existing, &entry, |e| (&e.id, &e.name)) else {
                    debug!("Managed role '{entry}' does not exist");
                    continue;
                };
                // refuses `rauthy_admin`, also when it is listed by id
                RoleEntity::delete(&role.id, MembershipChangeTracking::Disabled).await?;
                info!(
                    "Pruned role '{}', it was removed from roles.json",
                    role.name
                );
                deleted += 1;
            }
        }

        if !self.groups.is_empty() {
            let existing = GroupEntity::find_all().await?;
            let scim_clients = ClientScim::find_all().await?;
            for entry in self.groups {
                let Some(group) = find_entry(&existing, &entry, |e| (&e.id, &e.name)) else {
                    debug!("Managed group '{entry}' does not exist");
                    continue;
                };
                for client in &scim_clients {
                    client.delete_group(group.clone(), None).await?;
                }
                GroupEntity::delete(group.id.clone(), MembershipChangeTracking::Disabled).await?;
                info!(
                    "Pruned group '{}', it was removed from groups.json",
                    group.name
                );
                deleted += 1;
            }
        }

        info!("Pruned {deleted} bootstrap entries.");

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: Option<&str>, name: &str) -> Group {
        Group {
            id: id.map(String::from),
            name: name.to_string(),
        }
    }

    fn managed(json: &str) -> Managed {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn test_managed_parse() {
        let m = managed(r#"{"groups": ["admins"]}"#);
        assert_eq!(m.groups, ["admins"]);
        assert!(m.clients.is_empty());
        assert!(serde_json::from_str::<Managed>(r#"{"group": ["admins"]}"#).is_err());
    }

    #[test]
    fn test_managed_validate() {
        assert!(
            managed(r#"{"clients": ["app"], "scopes": ["custom"]}"#)
                .validate()
                .is_ok()
        );
        assert!(managed(r#"{"clients": ["rauthy"]}"#).validate().is_err());
        assert!(
            managed(r#"{"roles": ["rauthy_admin"]}"#)
                .validate()
                .is_err()
        );
        assert!(
            managed(r#"{"roles": ["rauthy_admin:mygroup"]}"#)
                .validate()
                .is_ok()
        );
        assert!(managed(r#"{"scopes": ["openid"]}"#).validate().is_err());
        assert!(managed(r#"{"scopes": ["email"]}"#).validate().is_err());
        assert!(managed(r#"{"groups": [" "]}"#).validate().is_err());
    }

    #[test]
    fn test_to_prune() {
        let m = managed(r#"{"groups": ["admins", "old", "AbCdEfGhIjKlMnOpQrStUvWx", "renamed"]}"#);
        let groups = [
            group(None, "admins"),
            group(Some("AbCdEfGhIjKlMnOpQrStUvWx"), "devs"),
            // listed by its old name, but still declared with an id: must stay
            group(Some("XyXyXyXyXyXyXyXyXyXyXyXy"), "renamed"),
        ];
        let prune = m.to_prune(&[], &groups, &[], &[]);
        assert_eq!(prune.groups, ["old"]);
        assert!(prune.clients.is_empty());
    }

    #[test]
    fn test_to_prune_empty_file() {
        let m = managed(r#"{"roles": ["a", "b"]}"#);
        let prune = m.to_prune(&[], &[], &[], &[]);
        assert_eq!(prune.roles, ["a", "b"]);
    }

    #[test]
    fn test_find_entry() {
        fn key<'a>(e: &'a (&str, &str)) -> (&'a str, &'a str) {
            (e.0, e.1)
        }
        let existing = [("id1", "admins"), ("admins", "other")];
        // the id wins over a name that equals it
        assert_eq!(
            find_entry(&existing, "admins", key),
            Some(&("admins", "other"))
        );
        assert_eq!(find_entry(&existing, "id1", key), Some(&("id1", "admins")));
        assert_eq!(find_entry(&existing, "missing", key), None);
    }
}
