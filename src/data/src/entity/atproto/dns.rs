// Copyright 2026 Sebastian Dobe <sebastiandobe@mailbox.org>

use crate::database::{Cache, DB};
use hickory_resolver::proto::rr::RData;
use hickory_resolver::{Resolver, TokioResolver};
use rauthy_common::constants::CACHE_TTL_ATPROTO;
use rauthy_error::{ErrorResponse, ErrorResponseType};
use std::sync::LazyLock;

static DNS_RESOLVER: LazyLock<TokioResolver> = LazyLock::new(|| {
    let builder =
        Resolver::builder_tokio().expect("failed to build the DNS resolver for ATProto logins");
    builder
        .build()
        .expect("failed to build the DNS resolver for ATProto logins")
});

/// Looks up the TXT records of `query`, used to resolve a handle to its DID via the
/// `_atproto.<handle>` record.
pub async fn resolve_txt(query: &str) -> Result<Vec<String>, ErrorResponse> {
    let key = format!("dns_txt:{query}");
    if let Some(cached) = DB::hql()
        .get::<_, _, Vec<String>>(Cache::Atproto, key.as_str())
        .await?
    {
        return Ok(cached);
    }

    let lookup = DNS_RESOLVER.txt_lookup(query).await.map_err(|err| {
        ErrorResponse::new(
            ErrorResponseType::Connection,
            format!("DNS lookup failed: {err}"),
        )
    })?;
    let records: Vec<String> = lookup
        .answers()
        .iter()
        .filter_map(|record| match &record.data {
            RData::TXT(txt) => Some(txt.to_string()),
            _ => None,
        })
        .collect();

    DB::hql()
        .put(Cache::Atproto, key.as_str(), &records, CACHE_TTL_ATPROTO)
        .await?;
    Ok(records)
}
