// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration both middleware kinds share, and their published schemas.

use anyhow::{Context, Result};
use drasi_middleware_common::{Mode, Pipeline};
use drasi_plugin_sdk::config::Schema;
use drasi_plugin_sdk::continuous_model;
use drasi_plugin_sdk::contracts::{RefusesSetting, StreamId};
use drasi_plugin_sdk::types::models::SourceMiddlewareConfig;
use serde::{Deserialize, Serialize};

/// The pipeline's configuration. The stateful kind's configuration also
/// carries the runtime's shared options, which the runtime parses.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MiddlewareConfig {
    pub(crate) stream: StreamId,
    pub(crate) middleware: Vec<SourceMiddlewareConfig>,
    pub(crate) pipeline: Vec<String>,
}

impl MiddlewareConfig {
    /// The stateless kind's configuration, with its pipeline built as
    /// construction builds it.
    pub(crate) fn parse(value: serde_json::Value) -> Result<Self> {
        let configuration: Self = serde_json::from_value(value)?;
        configuration.build().at_setting("middleware")?;
        Ok(configuration)
    }

    /// The stateful kind's own settings, without the runtime's shared options.
    pub(crate) fn parse_stateful(configuration: &serde_json::Value) -> Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("middleware configuration must be an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        Ok(serde_json::from_value(serde_json::Value::Object(fields))?)
    }

    /// Builds the declared pipeline over change events.
    pub(crate) fn build(&self) -> Result<Pipeline> {
        Pipeline::new(Mode::Events, &self.middleware, &self.pipeline)
    }

    /// The middleware steps the pipeline runs.
    pub(crate) fn steps(&self) -> impl Iterator<Item = &SourceMiddlewareConfig> + '_ {
        self.middleware
            .iter()
            .filter(|step| self.pipeline.iter().any(|name| name == step.name.as_ref()))
    }

    /// Whether the output's current state is the input's, transformed on
    /// read. An event map may create or delete unrelated identities.
    /// Selecting its insert rules alone cannot reconstruct the state of that
    /// history; the stateful middleware maintains that state instead.
    pub(crate) fn projectable(&self) -> bool {
        !self.steps().any(|step| step.kind.as_ref() == "map")
    }
}

/// The stateless kind's published configuration.
pub(crate) fn definition() -> Schema {
    Schema::new(Mode::Events.options())
}

/// The stateful kind's published configuration: the pipeline's options and
/// the runtime's shared options.
pub(crate) fn stateful_definition() -> Schema {
    Schema::new(
        Mode::Events
            .options()
            .into_iter()
            .chain(continuous_model::configuration_fields(
                continuous_model::OutputRetention::default(),
            )),
    )
}
