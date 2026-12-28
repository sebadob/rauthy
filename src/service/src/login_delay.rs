use jiff::Timestamp;
use rauthy_common::constants::IDX_LOGIN_TIME;
use rauthy_data::database::{Cache, DB};
use rauthy_data::entity::failed_login_counter::FailedLoginCounter;
use rauthy_data::entity::ip_blacklist::IpBlacklist;
use rauthy_data::events::event::Event;
use rauthy_data::html::templates::TooManyRequestsHtml;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::LOGIN_FAILED;
use std::cmp::{max, min};
use std::net::IpAddr;
use std::ops::Add;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Logs a server error and returns a generic response for clients.
#[must_use]
pub fn generic_server_error(error: &ErrorResponse) -> ErrorResponse {
    warn!("Server error during login: {:?}", error);
    ErrorResponse::internal("Internal server error")
}

/// Handles the login delay.
///
/// With every successful login, a new average login time is calculated for how
/// long it took for a successful login. If a login failed though, the answer will be delayed by the
/// current average for a successful login, to prevent things like username enumeration.
///
/// With `ip_checks = false`, the per-IP failed login counter is neither read nor touched and the IP
/// is never blacklisted. The delay then only grows with `user_failed_logins`. Server errors are
/// logged and returned as generic 500 responses without failed-login tracking.
pub async fn handle_login_delay<T>(
    peer_ip: IpAddr,
    start: Instant,
    res: Result<T, ErrorResponse>,
    has_password_been_hashed: bool,
    user_failed_logins: Option<i64>,
    ip_checks: bool,
) -> Result<T, ErrorResponse> {
    if let Err(err) = &res
        && err.is_server_error()
    {
        return Err(generic_server_error(err));
    }

    let client = DB::hql();
    let success_time: i64 = client
        .get(Cache::App, IDX_LOGIN_TIME)
        .await?
        .unwrap_or(2000);

    let delta = start.elapsed();

    match res {
        Ok(resp) => {
            if ip_checks {
                FailedLoginCounter::reset(peer_ip.to_string()).await?;
            }

            if has_password_been_hashed {
                let new_time = i64::midpoint(success_time, delta.as_millis() as i64);
                client
                    .put(Cache::App, IDX_LOGIN_TIME, &new_time, Some(i64::MAX))
                    .await?;
                debug!("New login_success_time: {new_time}");
            }

            Ok(resp)
        }
        Err(err) => {
            LOGIN_FAILED.fetch_add(1, Ordering::Relaxed);
            let counter = if ip_checks {
                FailedLoginCounter::increase(peer_ip.to_string()).await?
            } else {
                0
            };
            // When we combine the fails per IP with the fails from the user and use the higher
            // value, we not only get the limiting for brute-force from a single IP, but also for
            // multiple small tries from different IPs for the same user / email.
            let combined = max(counter, user_failed_logins.unwrap_or(0));
            let failed_logins = min(combined, i64::from(u32::MAX)) as u32;
            warn!("Failed Logins from {peer_ip}: {failed_logins}");

            RauthyConfig::get()
                .tx_events
                .send_async(Event::invalid_login(failed_logins, peer_ip.to_string()))
                .await
                .unwrap();

            let time_taken = delta.as_millis() as u64;
            let sleep_time_median = (success_time as u64).saturating_sub(time_taken);

            let sleep_time =
                match sleep_time(u64::from(failed_logins), sleep_time_median, ip_checks) {
                    Ok(ms) => ms,
                    Err(nbf_seconds) => return build_send_event(&peer_ip, nbf_seconds).await,
                };

            debug!("Failed login - sleeping for {sleep_time} ms now");
            tokio::time::sleep(Duration::from_millis(sleep_time)).await;

            Err(err)
        }
    }
}

/// Returns the delay in ms for `failed_logins`, or `Err(seconds)` to blacklist the IP for. Without
/// `blacklist`, the blacklist steps fall through to the next lower delay step.
fn sleep_time(failed_logins: u64, sleep_time_median: u64, blacklist: bool) -> Result<u64, u64> {
    let ms = match failed_logins {
        // n-th blacklist -> blocks for 24h with each invalid request
        t if t >= 25 && blacklist => return Err(86400),
        t if t > 20 => sleep_time_median + min(t, 24) * 20_000,
        20 if blacklist => return Err(3600),
        t if t > 15 => sleep_time_median + t * 15_000,
        15 if blacklist => return Err(900),
        t if t > 10 => sleep_time_median + t * 10_000,
        10 if blacklist => return Err(600),
        t if t > 7 => sleep_time_median + t * 5_000,
        7 if blacklist => return Err(60),
        t if t >= 5 => sleep_time_median + t * 3_000,
        t if t >= 3 => sleep_time_median + t * 2_000,
        _ => sleep_time_median,
    };
    Ok(ms)
}

async fn build_send_event<T>(peer_ip: &IpAddr, nbf_seconds: u64) -> Result<T, ErrorResponse> {
    let nbf = Duration::from_secs(nbf_seconds);
    let not_before = Timestamp::now().add(nbf);
    let ts = not_before.as_second();
    let html = TooManyRequestsHtml::build(peer_ip.to_string(), ts);

    RauthyConfig::get()
        .tx_events
        .send_async(Event::ip_blacklisted(not_before, peer_ip.to_string()))
        .await
        .unwrap();
    IpBlacklist::put(peer_ip.to_string(), nbf).await?;

    Err(ErrorResponse::new(
        ErrorResponseType::TooManyRequests(ts),
        html,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::ResponseError;
    use actix_web::http::StatusCode;

    #[test]
    fn sleep_time_blacklist_steps() {
        for (failed, nbf) in [
            (7, 60),
            (10, 600),
            (15, 900),
            (20, 3600),
            (25, 86400),
            (99, 86400),
        ] {
            assert_eq!(sleep_time(failed, 0, true), Err(nbf));
        }
        assert_eq!(sleep_time(2, 100, true), Ok(100));
        assert_eq!(sleep_time(8, 0, true), Ok(40_000));
    }

    #[test]
    fn sleep_time_without_blacklist() {
        assert_eq!(sleep_time(7, 0, false), Ok(21_000));
        assert_eq!(sleep_time(15, 0, false), Ok(150_000));
        assert_eq!(sleep_time(25, 0, false), Ok(480_000));
        assert_eq!(sleep_time(u64::from(u32::MAX), 0, false), Ok(480_000));
        for failed in 0..100 {
            assert!(sleep_time(failed, 0, false).is_ok());
        }
    }

    #[test]
    fn server_error_classification() {
        for typ in [
            ErrorResponseType::Connection,
            ErrorResponseType::Database,
            ErrorResponseType::DatabaseIo,
            ErrorResponseType::Internal,
            ErrorResponseType::Timeout,
        ] {
            let err = ErrorResponse::new(typ, "sensitive details");
            assert!(
                err.is_server_error(),
                "expected server error: {:?}",
                err.error
            );
        }

        for typ in [
            ErrorResponseType::BadRequest,
            ErrorResponseType::Forbidden,
            ErrorResponseType::NotFound,
            ErrorResponseType::Unauthorized,
            ErrorResponseType::PasswordExpired,
            ErrorResponseType::Disabled,
            ErrorResponseType::InvalidCredentials,
            ErrorResponseType::PasswordRequired,
            ErrorResponseType::PasswordRefresh,
            ErrorResponseType::ServiceUnavailable(0),
        ] {
            let err = ErrorResponse::new(typ, "sensitive details");
            assert!(
                !err.is_server_error(),
                "expected non-server error: {:?}",
                err.error
            );
        }
    }

    #[tokio::test]
    async fn server_errors_bypass_delay() -> Result<(), Box<dyn std::error::Error>> {
        let err = ErrorResponse::new(ErrorResponseType::Connection, "sensitive leader details");
        let result = handle_login_delay(
            "127.0.0.1".parse()?,
            std::time::Instant::now(),
            Err::<(), _>(err),
            true,
            None,
            true,
        )
        .await;

        let err = result.unwrap_err();
        assert_eq!(err.error, ErrorResponseType::Internal);
        assert_eq!(err.message, "Internal server error");
        assert_eq!(err.status_code(), StatusCode::INTERNAL_SERVER_ERROR);
        Ok(())
    }
}
