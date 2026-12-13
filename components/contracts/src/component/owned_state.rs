// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! External state a kind keeps outside DrasiLib's stores, keyed by component
//! ID (a replication slot, journal tables, cursor rows, a mapping file), as
//! the kind's optional inventory lists it for orphan pruning.

use serde::{Deserialize, Serialize};

use crate::ComponentId;

/// One unit of external state a kind can erase: its key in the kind's own
/// terms, and its owner when the kind can name it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedStateEntry {
    /// What the kind erases, for example a slot prefix or a table row owner.
    pub key: String,
    /// The component the state belongs to, when the kind can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<ComponentId>,
}

/// What an inventory of external state is asked: the orphans reachable with
/// one live component's settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedStateQuery {
    /// Every component of the graph that is configured now. State of these
    /// is never listed.
    pub live: Vec<ComponentId>,
    /// Owners DrasiLib knows held state and no longer exist. A kind that
    /// cannot tell its graph's state apart from another graph's lists only
    /// these.
    pub candidates: Vec<ComponentId>,
}

impl OwnedStateEntry {
    /// An entry whose owner the kind names.
    pub fn owned(key: impl Into<String>, owner: ComponentId) -> Self {
        Self {
            key: key.into(),
            owner: Some(owner),
        }
    }
}
