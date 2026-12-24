// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

//! Custom Prometheus metrics for Rauthy, owned end to end.
//!
//! All metric state lives in this crate as per-instance atomics. Hot paths only do relaxed atomic
//! increments, the Prometheus text exposition is rendered manually on scrape, and no untrusted
//! value ever becomes a label, which keeps the series budget bounded by construction.

mod classify;
mod registry;
mod render;

pub use classify::{classify_origin, classify_route, is_hash_capable_path};
pub use registry::{
    BlacklistReason, CSRF_REJECTED, HttpMethod, IP_BLACKLISTED, LOGIN_COMPLETE, LOGIN_FAILED,
    LOGIN_SUCCESS, LatencyFamily, LoginMethod, ORIGIN_CLASS, OriginClass, PASSWORD_HASH_AWAIT_WARN,
    PASSWORD_HASH_DURATION, PASSWORD_HASH_QUEUE, PASSWORD_HASHED, PASSWORD_INVALID,
    PASSWORD_VERIFIED, POW_SERVED, POW_SOLVED, RATE_LIMITED, ROUTES, RouteMetrics,
    SUSPICIOUS_REQUESTS, StatusClass, TLS_CERT_PATH, TOKENS_ISSUED, TOKENS_REVOKED, TokenFlow,
};
pub use render::{BuildInfo, Gauges, render};
