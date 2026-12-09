//! The operator page (hermit 3.11). The contract only says it exists, is read-only and holds no message contents;
//! the snapshot's content is the implementation's (a deployment's monitor fields are guarded by its hermit's own tests).

use serde::{Deserialize, Serialize};

/// `GET|HEAD /ops/snapshot?tz=<IANA zone>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotQuery {
    #[serde(default)]
    pub tz: Option<String>,
}

/// One label/value row inside an [`OpsExtraSection`] card on the operator page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpsExtraRow {
    pub label: String,
    pub value: String,
    /// Optional status tone (`ok`, `warming`, `watch`, `blind`, `problem`, `none`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
}

/// An optional deployment-supplied card rendered on the operator page's "Now" column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpsExtraSection {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<OpsExtraRow>,
}

/// Optional extension payload (`extraSections`) for operator snapshots; omitted when empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpsExtra {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_sections: Vec<OpsExtraSection>,
}
