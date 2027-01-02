// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use serde::{Deserialize, Serialize};

use super::DesiredInstance;

/// Authoring changes accepted atomically by the instance configuration owner.
///
/// `desired` addresses existing assigned members and may remove them by omission.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfigurationRequest {
    /// Optional replacement for the existing saved definition. `None` retains it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desired: Option<DesiredInstance>,
}
