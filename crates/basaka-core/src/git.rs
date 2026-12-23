//! Git object metadata exposed to the rest of the system.
//!
//! These types are data carriers only; `basaka-core` performs no I/O.

use serde::{Deserialize, Serialize};

use crate::ids::{RefName, Sha};

/// Kind of a ref entry. HEAD is not a ref and never appears here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Branch,
    Tag,
    Remote,
}

/// One ref as reported by `git for-each-ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RefEntry {
    pub name: RefName,
    pub kind: RefKind,
    pub target_oid: Sha,
    pub peeled_oid: Option<Sha>,
}

/// One commit in the commit graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CommitInfo {
    pub oid: Sha,
    pub parents: Vec<Sha>,
    pub author_ts: i64,
    pub committer_ts: i64,
    pub subject: String,
    pub refs: Vec<RefName>,
}
