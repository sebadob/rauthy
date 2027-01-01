use actix_web::dev::{Service, ServiceRequest, ServiceResponse, Transform, forward_ready};
use actix_web::{Error as ActixError, HttpMessage};
use futures::future::LocalBoxFuture;
use jiff::Timestamp;
use rauthy_common::utils::{RealIp, real_ip_from_req};
use rauthy_data::entity::ip_blacklist::IpBlacklist;
use rauthy_data::html::templates::{BlockedHtml, TooManyRequestsHtml};
use rauthy_data::ipgeo::{self, Geolocation};
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_error::Error;
use rauthy_metrics::{BlacklistReason, IP_BLACKLISTED};
use std::future::{Ready, ready};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use tracing::{info, warn};

pub struct RauthyIpBlacklistMiddleware;

// `S` - type of the next service
// `B` - type of response's body
impl<S, B> Transform<S, ServiceRequest> for RauthyIpBlacklistMiddleware
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = ActixError> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = ActixError;
    type Transform = IpBlacklistMiddleware<S>;
    type InitError = ();
    type Future = Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        ready(Ok(IpBlacklistMiddleware {
            service: Rc::new(service),
        }))
    }
}

pub struct IpBlacklistMiddleware<S> {
    service: Rc<S>,
}

impl<S, B> Service<ServiceRequest> for IpBlacklistMiddleware<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = ActixError> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = ActixError;
    type Future = LocalBoxFuture<'static, Result<Self::Response, Self::Error>>;

    forward_ready!(service);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        let service = Rc::clone(&self.service);

        Box::pin(async move {
            let config = &RauthyConfig::get().vars.geo;
            let ip = real_ip_from_req(&req)?;
            req.extensions_mut().insert(RealIp(ip));

            let geo = match ipgeo::get_location_alpha2(req.headers(), ip) {
                Ok(Some(code)) => Geolocation::from_alpha_2(&code),
                Ok(None) => Geolocation::default(),
                Err(err) => {
                    if config.block_is_whitelist.is_some() {
                        return Err(ActixError::from(err));
                    }
                    warn!(?err, "Cannot resolve geolocation for access log");
                    Geolocation::default()
                }
            };
            req.extensions_mut().insert(geo);

            // If the `block_is_whitelist` is `None`, Geoblocking is not configured at all
            if let Some(is_whitelist) = config.block_is_whitelist {
                // TODO does it make sense to also blacklist such an IP for faster lookups in case
                //  of following, concurrent requests?
                //  - measure time taken for the lookup vs memory overhead
                //  - maybe caching a looked up IP is the better approach with less overhead
                if let Some(alpha_2) = geo.alpha_2() {
                    let listed = config
                        .country_list
                        .iter()
                        .any(|code| code.as_bytes() == alpha_2.as_slice());
                    if is_whitelist && !listed {
                        info!(
                            "Denying access from non-whitelisted country '{}'",
                            String::from_utf8_lossy(alpha_2)
                        );
                        blocked_err()?;
                    } else if !is_whitelist && listed {
                        info!(
                            "Denying access from blacklisted country '{}'",
                            String::from_utf8_lossy(alpha_2)
                        );
                        blocked_err()?;
                    }
                } else if config.block_unknown {
                    info!("Denying access from unknown country");
                    blocked_err()?;
                }
            }

            if let Some(blacklisted) = IpBlacklist::get(ip.to_string()).await? {
                debug_assert_eq!(blacklisted.ip, ip.to_string());
                debug_assert!(blacklisted.exp >= Timestamp::now());
                IP_BLACKLISTED[BlacklistReason::Blacklisted as usize]
                    .fetch_add(1, Ordering::Relaxed);

                let ts = blacklisted.exp.as_second();
                return Err(ActixError::from(Error::too_many_requests(
                    ts,
                    TooManyRequestsHtml::build(ip.to_string(), ts),
                )));
            }

            service.call(req).await
        })
    }
}

#[inline]
fn blocked_err() -> Result<(), ActixError> {
    IP_BLACKLISTED[BlacklistReason::GeoBlock as usize].fetch_add(1, Ordering::Relaxed);
    Err(ActixError::from(Error::blocked(BlockedHtml::build())))
}
