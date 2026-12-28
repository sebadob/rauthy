use crate::common::{get_auth_headers, get_backend_url};
use crate::{expect_status, expect_status_json};
use rauthy_api_types::users::{NewUserRequest, UserResponse};
use rauthy_common::language::Language;
use rauthy_common::utils::new_store_id;
use rauthy_data::entity::groups::Group;
use rauthy_data::entity::roles::Role;
use reqwest::{Client, Response};
use serde_json::{Value, json};
use std::error::Error;
use std::time::Duration;
use tokio::time::timeout;

async fn expect_events(
    stream: &mut Response,
    mut pending: Vec<(&str, String)>,
) -> Result<(), Box<dyn Error>> {
    timeout(Duration::from_secs(15), async {
        // Keep partial frames (including split UTF-8 characters) across HTTP chunks.
        let mut frame = Vec::new();
        while let Some(chunk) = stream.chunk().await? {
            for byte in chunk {
                if byte == b'\r' {
                    continue;
                }
                frame.push(byte);
                if !frame.ends_with(b"\n\n") {
                    continue;
                }
                for line in std::str::from_utf8(&frame)?.lines() {
                    let Some(data) = line.strip_prefix("data:") else {
                        continue;
                    };
                    let event: Value = serde_json::from_str(data)?;
                    if let Some(index) = pending.iter().position(|(typ, text)| {
                        event["typ"] == *typ && event["text"] == text.as_str()
                    }) {
                        // `config-test.toml` keeps the default level for these event types.
                        assert_eq!(event["level"], "info");
                        pending.swap_remove(index);
                        if pending.is_empty() {
                            return Ok::<_, Box<dyn Error>>(());
                        }
                    }
                }
                frame.clear();
            }
        }
        Err(format!("Stream ended before receiving {pending:?}").into())
    })
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting for {pending:?}"))
}

#[tokio::test]
async fn group_and_role_changes() -> Result<(), Box<dyn Error>> {
    let base = get_backend_url();
    let client = Client::builder()
        .default_headers(get_auth_headers().await?)
        .build()?;
    let request = client
        .get(format!("{base}/events/stream?level=info"))
        .header("Accept", "text/event-stream");
    let res = timeout(Duration::from_secs(15), request.send()).await??;
    let mut stream = expect_status!(res, 200);
    let res = client.post(format!("{base}/events/test")).send().await?;
    expect_status!(res, 200);
    expect_events(&mut stream, vec![("Test", "This is a Test-Event".into())]).await?;

    let suffix = new_store_id().to_lowercase();
    let group = format!("group{suffix}");
    let role = format!("role{suffix}");
    let email = format!("events-{suffix}@localhost.de");
    let new_group = format!("{group}2");
    let new_role = format!("{role}2");

    let res = client
        .post(format!("{base}/groups"))
        .json(&json!({"group": group}))
        .send()
        .await?;
    let group_url = format!("{base}/groups/{}", expect_status_json!(res, 200, Group).id);
    let res = client
        .post(format!("{base}/roles"))
        .json(&json!({"role": role}))
        .send()
        .await?;
    let role_url = format!("{base}/roles/{}", expect_status_json!(res, 200, Role).id);
    let res = client
        .post(format!("{base}/users"))
        .json(&NewUserRequest {
            given_name: Some("Event".into()),
            family_name: Some("Test".into()),
            email: email.clone(),
            preferred_username: None,
            language: Language::En,
            roles: vec![role.clone()],
            groups: Some(vec![group.clone()]),
            user_expires: None,
            tz: None,
        })
        .send()
        .await?;
    let user = expect_status_json!(res, 200, UserResponse);
    let user_url = format!("{base}/users/{}", user.id);

    let res = client
        .put(&group_url)
        .json(&json!({"group": new_group}))
        .send()
        .await?;
    expect_status!(res, 200);
    let res = client
        .put(&role_url)
        .json(&json!({"role": new_role}))
        .send()
        .await?;
    expect_status!(res, 200);
    let res = client
        .patch(&user_url)
        .json(&json!({"put": [], "del": ["groups", "roles"]}))
        .send()
        .await?;
    expect_status!(res, 200);

    // Delete the fixtures before asserting on the stream so a missing event leaves no data.
    expect_status!(client.delete(group_url).send().await?, 200);
    expect_status!(client.delete(role_url).send().await?, 200);
    expect_status!(client.delete(user_url).send().await?, 204);

    expect_events(
        &mut stream,
        vec![
            ("GroupCreated", group.clone()),
            ("RoleCreated", role.clone()),
            ("UserGroupsChanged", format!("{email}: none -> {group}")),
            ("UserRolesChanged", format!("{email}: none -> {role}")),
            ("GroupUpdated", format!("{group} -> {new_group}")),
            ("RoleUpdated", format!("{role} -> {new_role}")),
            ("UserGroupsChanged", format!("{email}: {new_group} -> none")),
            ("UserRolesChanged", format!("{email}: {new_role} -> none")),
            ("GroupDeleted", new_group),
            ("RoleDeleted", new_role),
            ("UserDeleted", email),
        ],
    )
    .await
}
