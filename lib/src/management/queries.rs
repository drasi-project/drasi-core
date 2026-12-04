// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Reconstructible query authoring records. Core owns their interpretation:
//! the registered query factory compiles them into graph components.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    config::{AssignedQueryConfig, ComponentReference, QueryConfig, QuerySettings},
    graph::{ComponentConflict, ComponentId, ComponentName, ComponentSemanticKind},
};

/// A query declaration to accept, for [`crate::DrasiLib::create_managed_query`].
///
/// An omitted ID is assigned by the configuration owner. The assigned form,
/// [`QueryRecord`], is what is stored; it is not a restore permit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryDefinition {
    /// A caller-chosen UUID; accepted only when the instance allows external
    /// component IDs.
    pub id: Option<ComponentId>,
    /// The query's case-sensitive name.
    pub name: ComponentName,
    /// Whether the query starts with the instance.
    pub auto_start: bool,
    /// Query settings without `id`, `name` or `autoStart`; those belong to
    /// the enclosing definition.
    pub configuration: QuerySettings,
}

/// A query declaration with its assigned UUID, as stored in
/// [`crate::management::DesiredInstance::queries`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryRecord {
    /// The query's UUID.
    pub id: ComponentId,
    /// The query's case-sensitive name.
    pub name: ComponentName,
    /// Whether the query starts with the instance.
    pub auto_start: bool,
    /// Query settings without `id`, `name` or `autoStart`.
    pub configuration: QuerySettings,
}

impl QueryDefinition {
    /// Returns the definition of a query configuration built in Rust.
    ///
    /// # Errors
    ///
    /// Returns [`crate::DrasiError::InvalidConfig`] if the declaration is
    /// invalid (for example a repeated input).
    pub fn new(configuration: QueryConfig) -> crate::error::Result<Self> {
        configuration.validate_declarations()?;
        let id = configuration.id.clone();
        let name = configuration.name.clone();
        let auto_start = configuration.auto_start;
        Ok(Self {
            id,
            name,
            auto_start,
            configuration: configuration.into_settings(),
        })
    }

    /// Returns the record with this assigned UUID.
    ///
    /// Whether the instance accepts the UUID is still checked on acceptance.
    pub fn with_assigned_id(self, id: ComponentId) -> QueryRecord {
        QueryRecord {
            id,
            name: self.name,
            auto_start: self.auto_start,
            configuration: self.configuration,
        }
    }
}

impl QueryRecord {
    pub(crate) fn conflict(&self) -> ComponentConflict {
        ComponentConflict {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: ComponentSemanticKind::Query,
            implementation: None,
            plugin: None,
            realization: None,
            lifecycle: None,
        }
    }

    /// Returns the assigned query configuration, for a Host adapter. This is data conversion,
    /// not permission to adopt the recorded UUID through a creation API.
    pub fn query_configuration(&self) -> AssignedQueryConfig {
        self.configuration.clone().with_identity(
            self.id.clone(),
            self.name.clone(),
            self.auto_start,
        )
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        self.query_configuration().validate_declarations()?;
        let mut references = std::collections::BTreeSet::new();
        for reference in self.references() {
            anyhow::ensure!(
                reference.as_id() != Some(&self.id),
                "component {} cannot consume itself",
                self.id
            );
            anyhow::ensure!(
                references.insert(serde_json::to_string(&reference)?),
                "component {} has duplicate inputs",
                self.id
            );
        }
        Ok(())
    }

    /// The query's inputs and its bootstrap provider.
    pub(crate) fn references(&self) -> Vec<ComponentReference> {
        self.configuration
            .inputs
            .iter()
            .map(|input| input.component.clone())
            .chain(self.configuration.bootstrap_provider.clone())
            .collect()
    }

    pub(crate) fn bind_names(&mut self, names: &BTreeMap<ComponentName, ComponentId>) {
        let bind = |reference: &mut ComponentReference| {
            if let Some(id) = reference.as_name().and_then(|name| names.get(name)) {
                *reference = ComponentReference::by_id(id.clone());
            }
        };
        for input in &mut self.configuration.inputs {
            bind(&mut input.component);
        }
        if let Some(provider) = &mut self.configuration.bootstrap_provider {
            bind(provider);
        }
    }

    /// Validate bindings already recorded on the target. Looking up the original
    /// names again would let later name reuse retarget an unfinished update.
    pub(crate) fn matches_bound_definition(&self, target: &Self) -> bool {
        let declared = self.references();
        let bound = target.references();
        if declared.len() != bound.len() {
            return false;
        }
        let mut bindings = BTreeMap::new();
        for (declared, bound) in declared.iter().zip(&bound) {
            if declared == bound {
                continue;
            }
            let (Some(name), Some(id)) = (declared.as_name(), bound.as_id()) else {
                return false;
            };
            if bindings.insert(name.clone(), id.clone()).is_some() {
                return false;
            }
        }
        let mut resolved = self.clone();
        resolved.bind_names(&bindings);
        resolved.same_construction(target)
    }

    /// The same identity and query settings; the name and auto-start are not
    /// part of the constructed query.
    pub(crate) fn same_construction(&self, other: &Self) -> bool {
        self.id == other.id && self.configuration == other.configuration
    }
}
