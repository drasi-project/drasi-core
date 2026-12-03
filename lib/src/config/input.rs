// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::PortId;
use serde::{Deserialize, Serialize};

use super::{ComponentId, ComponentName, ComponentReference};

/// One input of a query declaration: an upstream component and how to read it.
///
/// In configuration, a string selects a component by name and
/// `{"id":"UUID"}` by identity. Execution settings contain only resolved
/// component identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryInputConfig {
    /// The upstream component, by name or UUID.
    pub component: ComponentReference,
    /// Whether this input loads initial state; `None` follows the query.
    pub enable_bootstrap: Option<bool>,
    /// The upstream output port; `None` selects its primary output.
    pub port: Option<PortId>,
    /// The node labels the query reads from this input.
    pub nodes: Vec<String>,
    /// The relation labels the query reads from this input.
    pub relations: Vec<String>,
    /// The names of the query middleware applied to this input, in order.
    pub pipeline: Vec<String>,
}

impl QueryInputConfig {
    /// Returns an input reading `component`'s primary output.
    pub fn new(component: ComponentReference) -> Self {
        Self {
            component,
            enable_bootstrap: None,
            port: None,
            nodes: Vec::new(),
            relations: Vec::new(),
            pipeline: Vec::new(),
        }
    }

    /// Returns an input reading the named component's primary output.
    pub fn by_name(name: ComponentName) -> Self {
        Self::new(ComponentReference::by_name(name))
    }

    /// Returns an input reading the primary output of the component with this UUID.
    pub fn by_id(id: ComponentId) -> Self {
        Self::new(ComponentReference::by_id(id))
    }

    /// Reads this output port instead of the primary output.
    pub fn with_port(mut self, port: PortId) -> Self {
        self.port = Some(port);
        self
    }

    /// Returns whether this input loads initial state when the query's
    /// bootstrap is `query_enabled`.
    ///
    /// A live-only input opts out even when the query initializes its other
    /// inputs. No input overrides a query-wide disable.
    pub fn loads_initial_state(&self, query_enabled: bool) -> bool {
        query_enabled && self.enable_bootstrap.unwrap_or(true)
    }

    /// Applies these query middleware, in order, to this input.
    pub fn with_pipeline(mut self, pipeline: Vec<String>) -> Self {
        self.pipeline = pipeline;
        self
    }

    /// Checks the label and pipeline names.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidConfig`] for an invalid name.
    pub fn validate(&self) -> crate::error::Result<()> {
        drasi_contracts::validate_query_input_annotations(
            &self.nodes,
            &self.relations,
            &self.pipeline,
        )
        .map_err(crate::DrasiError::invalid_config_cause)
    }

    pub(crate) fn id(&self) -> anyhow::Result<&ComponentId> {
        self.component
            .as_id()
            .ok_or_else(|| anyhow::anyhow!("unresolved {}", self.component))
    }

    /// Cross into the evaluator/plugin settings contract only after name binding.
    pub fn to_execution_input(&self) -> crate::error::Result<drasi_contracts::QueryInputConfig> {
        Ok(drasi_contracts::QueryInputConfig {
            component: self
                .id()
                .map_err(crate::DrasiError::invalid_config_cause)?
                .clone(),
            enable_bootstrap: self.enable_bootstrap,
            port: self.port.clone(),
            nodes: self.nodes.clone(),
            relations: self.relations.clone(),
            pipeline: self.pipeline.clone(),
        })
    }

    /// Import an execution input, whose component field must be a UUID.
    pub fn from_execution(input: drasi_contracts::QueryInputConfig) -> Self {
        Self {
            component: ComponentReference::by_id(input.component),
            enable_bootstrap: input.enable_bootstrap,
            port: input.port,
            nodes: input.nodes,
            relations: input.relations,
            pipeline: input.pipeline,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpandedInput {
    component: ComponentReference,
    #[serde(
        default,
        rename = "enableBootstrap",
        skip_serializing_if = "Option::is_none"
    )]
    enable_bootstrap: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<PortId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    relations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pipeline: Vec<String>,
}

impl Serialize for QueryInputConfig {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        if self.enable_bootstrap.is_none()
            && self.port.is_none()
            && self.nodes.is_empty()
            && self.relations.is_empty()
            && self.pipeline.is_empty()
        {
            return self.component.serialize(serializer);
        }
        ExpandedInput {
            component: self.component.clone(),
            enable_bootstrap: self.enable_bootstrap,
            port: self.port.clone(),
            nodes: self.nodes.clone(),
            relations: self.relations.clone(),
            pipeline: self.pipeline.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for QueryInputConfig {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Reference(ComponentReference),
            Expanded(ExpandedInput),
        }
        Ok(match Input::deserialize(deserializer)? {
            Input::Reference(reference) => Self::new(reference),
            Input::Expanded(input) => Self {
                component: input.component,
                enable_bootstrap: input.enable_bootstrap,
                port: input.port,
                nodes: input.nodes,
                relations: input.relations,
                pipeline: input.pipeline,
            },
        })
    }
}
