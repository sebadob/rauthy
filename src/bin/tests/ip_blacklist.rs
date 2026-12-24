use crate::common::{get_auth_headers, get_backend_url};
use chrono::Utc;
use rauthy_api_types::blacklist::IpBlacklistRequest;
use reqwest::StatusCode;
use std::error::Error;
use std::net::IpAddr;
use std::ops::Add;
use std::time::Duration;

// The same helper module the `integration` target compiles, included by path instead of
// duplicated. `dead_code` is off here because this target only uses a part of it.
#[allow(dead_code, unused_imports)]
#[path = "integration/common.rs"]
mod common;

/// This test blacklists the IP the suite connects from for two seconds, which answers every
/// request from that source with a 429 while it runs, so it lives in a test target of its own:
/// Cargo runs test binaries one after another and cannot overlap that window with any other area.
#[tokio::test]
async fn test_ip_blacklist() -> Result<(), Box<dyn Error>> {
    let client = reqwest::Client::new();
    let auth_headers = get_auth_headers().await?;

    let url = format!("{}/blacklist", get_backend_url());
    // make sure we can GET blacklisted IPs
    let res = client
        .get(&url)
        .headers(auth_headers.clone())
        .send()
        .await?;
    expect_status!(res, 200);

    // get the IP with which we are coming in at the backend from this test
    let url_ip = format!("{}/whoami", get_backend_url());
    let res = client.get(&url_ip).send().await?;
    let res = expect_status!(res, 200);

    let text = res.text().await.unwrap();
    let (ip, _) = text.split_once('\n').unwrap();
    let ip = ip.parse::<IpAddr>().unwrap();
    println!("parsed ip: {:?}", ip);

    // let's blacklist ourselves
    // The blacklisting happens async and with second precision.
    // This means:
    // - blacklist for 2 seconds
    // - wait 1 second
    // - make sure we have no access
    // - wait 1 second
    // - we should have access again

    // Baseline scrape before blacklisting, so the window's effect on the route counters can be
    // compared afterwards.
    let metrics_before = scrape_metrics(&client).await?;

    // blacklist for 2 seconds
    let exp = Utc::now().add(chrono::Duration::seconds(2)).timestamp();
    let payload = IpBlacklistRequest { ip, exp };
    let res = client
        .post(&url)
        .headers(auth_headers.clone())
        .json(&payload)
        .send()
        .await?;
    expect_status!(res, 200);

    // - wait 1 second
    tokio::time::sleep(Duration::from_secs(1)).await;

    // make sure we have no access
    let res = client
        .get(&url)
        .headers(auth_headers.clone())
        .send()
        .await?;
    let html = expect_status!(res, StatusCode::TOO_MANY_REQUESTS)
        .text()
        .await?;
    assert!(html.contains("has been blocked"));
    assert!(html.contains("This incident has been reported"));

    // - wait 1 second
    tokio::time::sleep(Duration::from_secs(1)).await;

    // - we should have access again; the scrape doubles as the access check
    let metrics_after = scrape_metrics(&client).await?;

    // The blacklisted request above must not appear in the route counters: the blacklist
    // middleware runs before the metrics middleware and answers 429 for blacklisted sources.
    let series = series_line;
    assert_eq!(
        series(
            &metrics_after,
            "requests_total{group=\"admin\",method=\"get\"}"
        ),
        series(
            &metrics_before,
            "requests_total{group=\"admin\",method=\"get\"}"
        ),
        "a blacklisted request was counted in requests_total"
    );
    assert_eq!(
        series(
            &metrics_after,
            "responses_total{group=\"admin\",status_class=\"4xx\"}"
        ),
        series(
            &metrics_before,
            "responses_total{group=\"admin\",status_class=\"4xx\"}"
        ),
        "a blacklisted response was counted in responses_total"
    );

    Ok(())
}

/// Scrapes `/metrics` with the test bearer token from `config-test.toml`.
async fn scrape_metrics(client: &reqwest::Client) -> Result<String, Box<dyn Error>> {
    let url = format!("{}/metrics", get_backend_url().trim_end_matches("/auth/v1"));
    let res = client
        .get(&url)
        .header(
            reqwest::header::AUTHORIZATION,
            "Bearer integration_metrics_token",
        )
        .send()
        .await?;
    let res = expect_status!(res, 200);
    Ok(res.text().await?)
}

fn series_line<'a>(body: &'a str, prefix: &str) -> Option<&'a str> {
    body.lines().find(|line| line.starts_with(prefix))
}
