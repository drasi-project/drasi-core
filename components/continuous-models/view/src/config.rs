// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The view's configuration.

use anyhow::{Context, Result};
use drasi_middleware_common::{Mode, Pipeline};
use drasi_plugin_sdk::config::Schema;
use drasi_plugin_sdk::continuous_model;
use drasi_plugin_sdk::contracts::StreamId;
use drasi_plugin_sdk::types::models::SourceMiddlewareConfig;
use serde::Deserialize;

/// The view's own configuration; the runtime parses its shared options.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewConfig {
    pub(crate) stream: StreamId,
    pub(crate) middleware: Vec<SourceMiddlewareConfig>,
    pub(crate) pipeline: Vec<String>,
}

impl ViewConfig {
    /// The view's own settings, without the runtime's shared options.
    pub(crate) fn parse(configuration: &serde_json::Value) -> Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("view configuration must be an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        Ok(serde_json::from_value(serde_json::Value::Object(fields))?)
    }

    /// Returns the complete-image mapping pipeline this configuration declares.
    pub(crate) fn mapper(&self) -> Result<Pipeline> {
        Pipeline::new(Mode::Images, &self.middleware, &self.pipeline)
    }
}

/// The view's published configuration: the pipeline's options and the
/// runtime's shared options.
pub(crate) fn definition() -> Schema {
    Schema::new(
        Mode::Images
            .options()
            .into_iter()
            .chain(continuous_model::configuration_fields(
                continuous_model::OutputRetention::default(),
            )),
    )
}
