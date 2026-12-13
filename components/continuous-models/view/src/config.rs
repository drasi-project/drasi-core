// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The view's configuration.

use anyhow::{Context, Result};
use drasi_middleware_common::{Mode, Pipeline};
use drasi_plugin_sdk::continuous_model;
use drasi_plugin_sdk::contracts::StreamId;
use drasi_plugin_sdk::types::models::SourceMiddlewareConfig;
use serde::Deserialize;

/// The view's own configuration; the runtime parses its shared options.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Configuration {
    pub(crate) stream: StreamId,
    pub(crate) middleware: Vec<SourceMiddlewareConfig>,
    pub(crate) pipeline: Vec<String>,
}

impl Configuration {
    pub(crate) fn parse(configuration: &serde_json::Value) -> Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("view configuration must be an object")?
            .clone();
        for field in continuous_model::configuration_fields() {
            fields.remove(field.name());
        }
        Ok(serde_json::from_value(serde_json::Value::Object(fields))?)
    }

    /// Returns the complete-image mapping pipeline this configuration declares.
    pub(crate) fn mapper(&self) -> Result<Pipeline> {
        Pipeline::new(Mode::Images, &self.middleware, &self.pipeline)
    }
}
