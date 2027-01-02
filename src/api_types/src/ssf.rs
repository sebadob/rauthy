use serde::{Deserialize, Serialize};

/// The default subject behavior advertised by SSF discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SsfDefaultSubjects {
    #[serde(rename = "ALL")]
    All,
    #[serde(rename = "NONE")]
    None,
}

/// Transmitter configuration metadata advertised by SSF discovery.
#[derive(Debug, Serialize)]
pub struct SsfConfiguration {
    pub spec_version: &'static str,
    pub issuer: String,
    pub jwks_uri: String,
    pub delivery_methods_supported: [&'static str; 2],
    pub critical_subject_members: [&'static str; 4],
    pub default_subjects: SsfDefaultSubjects,
}
