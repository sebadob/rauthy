use crate::common::{
    TestUser, USER_PASSWORD, get_auth_headers, get_backend_url, prepare_login, session_headers,
};
use crate::expect_status;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};

/// The scrape endpoint at the host root, next to the same exposition under `/auth/v1/metrics`.
fn metrics_url() -> String {
    format!("{}/metrics", get_backend_url().trim_end_matches("/auth/v1"))
}

#[tokio::test]
async fn metrics_requires_auth() -> Result<(), Box<dyn std::error::Error>> {
    let res = reqwest::Client::new().get(metrics_url()).send().await?;
    expect_status!(res, 401);
    Ok(())
}

#[tokio::test]
async fn metrics_rejects_wrong_bearer() -> Result<(), Box<dyn std::error::Error>> {
    let res = reqwest::Client::new()
        .get(metrics_url())
        .header(AUTHORIZATION, "Bearer not-the-token")
        .send()
        .await?;
    expect_status!(res, 401);
    Ok(())
}

#[tokio::test]
async fn metrics_bearer_token_ok() -> Result<(), Box<dyn std::error::Error>> {
    let res = reqwest::Client::new()
        .get(metrics_url())
        .header(AUTHORIZATION, "Bearer integration_metrics_token")
        .send()
        .await?;
    let res = expect_status!(res, 200);

    let content_type = res
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(
        content_type.starts_with("text/plain"),
        "unexpected content type: {content_type}"
    );

    let body = res.text().await?;
    assert!(body.contains("build_info"), "missing build info");
    assert!(body.contains("# TYPE"), "missing any metric family");
    assert_eq!(
        metric_value(&body, "db_healthy"),
        1,
        "the db health gauge is missing or reports unhealthy"
    );
    assert_eq!(
        metric_value(&body, "cache_healthy"),
        1,
        "the cache health gauge is missing or reports unhealthy"
    );
    Ok(())
}

#[tokio::test]
async fn metrics_scoped_path_requires_auth() -> Result<(), Box<dyn std::error::Error>> {
    let res = reqwest::Client::new()
        .get(format!("{}/metrics", get_backend_url()))
        .send()
        .await?;
    expect_status!(res, 401);
    Ok(())
}

#[tokio::test]
async fn metrics_scoped_path_serves_the_exposition() -> Result<(), Box<dyn std::error::Error>> {
    let res = reqwest::Client::new()
        .get(format!("{}/metrics", get_backend_url()))
        .header(AUTHORIZATION, "Bearer integration_metrics_token")
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let body = res.text().await?;
    assert!(body.contains("build_info"), "missing build info");
    assert!(
        body.contains("# TYPE db_healthy gauge"),
        "missing db health gauge"
    );
    Ok(())
}

#[tokio::test]
async fn metrics_admin_session_ok() -> Result<(), Box<dyn std::error::Error>> {
    let headers = get_auth_headers().await?;
    let res = reqwest::Client::new()
        .get(metrics_url())
        .headers(headers)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let body = res.text().await?;
    assert!(body.contains("# TYPE users gauge"), "missing users gauge");
    Ok(())
}

#[tokio::test]
async fn metrics_records_route_requests() -> Result<(), Box<dyn std::error::Error>> {
    // Hit a recorded (non-excluded) endpoint first, so the route group has at least one request.
    let _ = reqwest::Client::new()
        .get(format!("{}/oidc/certs", get_backend_url()))
        .send()
        .await?;

    let headers = get_auth_headers().await?;
    let res = reqwest::Client::new()
        .get(metrics_url())
        .headers(headers)
        .send()
        .await?;
    let res = expect_status!(res, 200);
    let body = res.text().await?;
    assert!(
        body.contains("requests_total"),
        "route requests were not recorded"
    );
    Ok(())
}

/// Scrapes `/metrics` with the bearer token and returns the exposition body.
async fn scrape_body(client: &reqwest::Client) -> Result<String, Box<dyn std::error::Error>> {
    let res = client
        .get(metrics_url())
        .header(AUTHORIZATION, "Bearer integration_metrics_token")
        .send()
        .await?;
    let res = expect_status!(res, 200);
    Ok(res.text().await?)
}

/// The value of one exact series line, `0` when the series is absent.
fn metric_value(body: &str, series: &str) -> i64 {
    body.lines()
        .find_map(|line| line.strip_prefix(series)?.rsplit(' ').next()?.parse().ok())
        .unwrap_or(0)
}

#[tokio::test]
async fn metrics_records_client_errors_in_their_status_class()
-> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let before = scrape_body(&client).await?;

    // One unauthenticated admin request, which the handler answers with a 401 error.
    let res = client
        .get(format!("{}/groups", get_backend_url()))
        .send()
        .await?;
    expect_status!(res, 401);

    let after = scrape_body(&client).await?;
    let series = "responses_total{status_class=\"4xx\"}";
    assert!(
        metric_value(&after, series) > metric_value(&before, series),
        "the 401 was not recorded in the 4xx response class"
    );
    Ok(())
}

#[tokio::test]
async fn metrics_counts_interactive_password_logins() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let before = scrape_body(&client).await?;

    // A full interactive authorization code login, which counts as a password login.
    let (_headers, _tokens) = session_headers().await;

    let after = scrape_body(&client).await?;
    let series = "login_success_total{method=\"password\"}";
    assert!(
        metric_value(&after, series) > metric_value(&before, series),
        "the interactive login did not count as a password login success"
    );
    let complete_series = "login_complete_total{method=\"password\"}";
    assert!(
        metric_value(&after, complete_series) > metric_value(&before, complete_series),
        "the interactive login did not count as a completed password login"
    );
    Ok(())
}

#[tokio::test]
async fn metrics_counts_invalid_passwords() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let test_user = TestUser::new("InvalidPwd", USER_PASSWORD).await?;
    let before = scrape_body(&client).await?;

    // A wrong password for an existing user reaches the hash comparison and fails there.
    let res = prepare_login(&test_user.user.email, "NotTheRightPassword1!")
        .await
        .response()
        .await;
    // The authorize handler normalizes a wrong password to InvalidCredentials to not leak account
    // existence, so the rejection is a 400 rather than the underlying 401.
    expect_status!(res, 400);

    let after = scrape_body(&client).await?;
    let series = "password_invalid_total";
    assert!(
        metric_value(&after, series) > metric_value(&before, series),
        "a wrong-password login did not count as an invalid password"
    );

    let failed = "login_failed_total";
    assert!(
        metric_value(&after, failed) > metric_value(&before, failed),
        "a wrong-password login did not count as a failed login"
    );
    test_user.delete().await?;
    Ok(())
}

#[tokio::test]
async fn metrics_records_origin_class() -> Result<(), Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let before = scrape_body(&client).await?;

    // A tracked endpoint reached with an external `Origin` header, which the metrics middleware
    // classifies as cross-origin since it differs from the server's own origin.
    let res = client
        .get(format!("{}/oidc/certs", get_backend_url()))
        .header("Origin", "http://not-the-backend")
        .send()
        .await?;
    expect_status!(res, 200);

    let after = scrape_body(&client).await?;
    let series = "requests_origin_total{origin=\"cross_site\"}";
    assert!(
        metric_value(&after, series) > metric_value(&before, series),
        "an external-Origin request did not count as cross_site"
    );
    Ok(())
}
