use actix_web::Error;
use actix_web::dev::{Service, ServiceRequest, ServiceResponse, Transform, forward_ready};
use actix_web::http::Method;
use actix_web::http::header::HeaderMap;
use futures::future::LocalBoxFuture;
use rauthy_data::rauthy_config::RauthyConfig;
use rauthy_metrics::{
    HttpMethod, LatencyFamily, ORIGIN_CLASS, OriginClass, ROUTES, StatusClass, classify_origin,
    classify_route, is_hash_capable_path,
};
use std::future::{Ready, ready};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use tokio::time::Instant;

pub struct RauthyMetricsMiddleware;

// `S` - type of the next service
// `B` - type of response's body
impl<S, B> Transform<S, ServiceRequest> for RauthyMetricsMiddleware
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    type Transform = MetricsMiddleware<S>;
    type InitError = ();
    type Future = Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        ready(Ok(MetricsMiddleware {
            service: Rc::new(service),
        }))
    }
}

pub struct MetricsMiddleware<S> {
    service: Rc<S>,
}

impl<S, B> Service<ServiceRequest> for MetricsMiddleware<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    type Future = LocalBoxFuture<'static, Result<Self::Response, Self::Error>>;

    forward_ready!(service);

    fn call(&self, req: ServiceRequest) -> Self::Future {
        // Classify synchronously before the request is moved into the future, so the scrape
        // feedback loop is excluded and the hot path only pays the relaxed atomics below.
        let classification = classify_request(req.method(), req.uri().path());
        let origin_class = classification.map(|_| classify_origin_from_headers(req.headers()));
        let time_taken = Instant::now();
        let service = Rc::clone(&self.service);

        Box::pin(async move {
            let resp = service.call(req).await;
            if let Some((method, hashing)) = classification {
                let class = match &resp {
                    Ok(r) => status_class(r.status().as_u16()),
                    Err(e) => status_class(e.as_response_error().status_code().as_u16()),
                };
                let latency_us =
                    u64::try_from(time_taken.elapsed().as_micros()).unwrap_or(u64::MAX);
                let family = if hashing {
                    LatencyFamily::Hashing
                } else {
                    LatencyFamily::Normal
                };
                ROUTES.record(method, class, latency_us, family);
                if let Some(origin) = origin_class {
                    ORIGIN_CLASS[origin as usize].fetch_add(1, Ordering::Relaxed);
                }
            }
            resp
        })
    }
}

/// Maps the actix method onto the bounded label enum and checks whether the route is tracked.
/// Returns `None` for the `/metrics` scrape endpoint and for any untracked route.
#[inline]
fn classify_request(method: &Method, path: &str) -> Option<(HttpMethod, bool)> {
    if path == "/metrics" {
        return None;
    }
    let method = http_method(method);
    if !classify_route(method, path) {
        return None;
    }
    Some((method, is_hash_capable_path(method, path)))
}

/// Derives the declared origin relationship from the request headers. `Sec-Fetch-Site` takes
/// precedence, and the `Origin` header is compared against the server's own origin as a fallback.
#[inline]
fn classify_origin_from_headers(headers: &HeaderMap) -> OriginClass {
    let sec_fetch_site = headers.get("sec-fetch-site").and_then(|h| h.to_str().ok());
    let origin = headers.get("origin").and_then(|h| h.to_str().ok());
    let own_origin = RauthyConfig::get().pub_url_with_scheme.as_str();
    classify_origin(sec_fetch_site, origin, own_origin)
}

#[inline]
fn http_method(method: &Method) -> HttpMethod {
    match *method {
        Method::GET => HttpMethod::Get,
        Method::POST => HttpMethod::Post,
        Method::PUT => HttpMethod::Put,
        Method::PATCH => HttpMethod::Patch,
        Method::DELETE => HttpMethod::Delete,
        Method::HEAD => HttpMethod::Head,
        _ => HttpMethod::Other,
    }
}

#[inline]
fn status_class(code: u16) -> StatusClass {
    match code {
        200..=299 => StatusClass::C2xx,
        300..=399 => StatusClass::C3xx,
        400..=499 => StatusClass::C4xx,
        _ => StatusClass::C5xx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rauthy_error::{ErrorResponse, ErrorResponseType};

    #[test]
    fn metrics_path_is_excluded() {
        assert!(classify_request(&Method::GET, "/metrics").is_none());
    }

    #[test]
    fn method_mapping_covers_all_variants() {
        assert_eq!(http_method(&Method::GET), HttpMethod::Get);
        assert_eq!(http_method(&Method::POST), HttpMethod::Post);
        assert_eq!(http_method(&Method::PUT), HttpMethod::Put);
        assert_eq!(http_method(&Method::PATCH), HttpMethod::Patch);
        assert_eq!(http_method(&Method::DELETE), HttpMethod::Delete);
        assert_eq!(http_method(&Method::HEAD), HttpMethod::Head);
        assert_eq!(http_method(&Method::OPTIONS), HttpMethod::Other);
    }

    #[test]
    fn status_class_mapping() {
        assert_eq!(status_class(200), StatusClass::C2xx);
        assert_eq!(status_class(301), StatusClass::C3xx);
        assert_eq!(status_class(404), StatusClass::C4xx);
        assert_eq!(status_class(500), StatusClass::C5xx);
    }

    #[test]
    fn error_status_uses_the_response_error_status() {
        let err =
            actix_web::Error::from(ErrorResponse::new(ErrorResponseType::NotFound, "not found"));
        assert_eq!(
            status_class(err.as_response_error().status_code().as_u16()),
            StatusClass::C4xx
        );
    }
}
