// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! SSE template configuration types: the SSE reaction renders them through
//! `drasi-template-common`.

use serde::{Deserialize, Serialize};

/// The SSE extension of a route template: an optional event path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct SseExtension {
    /// Event-stream path for this template's frames, literal or templated;
    /// absent uses the configured base path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

pub(crate) type TemplateSpec = drasi_reaction_common::TemplateSpec<SseExtension>;
/// One route's operation templates with their SSE paths.
pub type SseRoute = drasi_reaction_common::RouteTemplates<SseExtension>;
