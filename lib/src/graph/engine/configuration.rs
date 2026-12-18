// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::*;

/// Configuration captured while the component is exclusively owned at a
/// construction/reconfiguration boundary, never by interrupting data processing.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum CapturedComponentConfiguration {
    Declared {
        values: BTreeMap<Arc<str>, ConfigurationValue>,
    },
    Available {
        values: serde_json::Value,
    },
    Unavailable {
        reason: String,
    },
}

/// Privileged configuration export. Unlike public topology-as-data inspection,
/// this may contain sensitive properties returned by component implementations.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphConfigurationSnapshot {
    pub topology: DesiredTopology,
    pub configurations: BTreeMap<ComponentId, CapturedComponentConfiguration>,
}

impl GraphConfigurationSnapshot {
    /// Export desired factory configuration rather than observed object settings.
    /// References remain references; literals already present in the desired
    /// configuration are not redacted and still require privileged handling.
    ///
    /// Every component must have an explicit factory specification, every
    /// resource a declared recipe, and every pipe a reconstructible definition.
    /// Available factories, compatible versions and secret values are checked
    /// later by the owning graph, so unavailable implementations can still be
    /// restored as retryable declarations. Hosts must supply the recipe resolver.
    /// This does not capture or rewind processing state.
    pub fn reconstructible_topology(&self) -> GraphResult<DesiredTopology> {
        self.topology.validate_structure()?;
        for component in &self.topology.components {
            if !matches!(component.construction, ComponentConstruction::Factory(_)) {
                return Err(topology(format!(
                    "external component {} is inspectable but has no reconstruction factory",
                    component.descriptor.id()
                )));
            }
        }
        for resource in &self.topology.resources {
            if !self
                .topology
                .resource_configurations
                .contains_key(&resource.id)
            {
                return Err(topology(format!(
                    "resource {} has no reconstruction recipe; external bindings cannot be persisted or cloned",
                    resource.id
                )));
            }
        }
        if !self.topology.boundary_relationships.is_empty()
            || self
                .topology
                .relationships
                .iter()
                .any(|relationship| matches!(relationship.pipe, DesiredPipe::External { .. }))
        {
            return Err(topology(
                "external pipe or boundary bindings cannot be reconstructed; complete pipe definitions are required",
            ));
        }
        Ok(self.topology.clone())
    }
}

impl NodeObject {
    pub(super) fn capture_configuration(&self) -> anyhow::Result<CapturedComponentConfiguration> {
        let result = match self {
            Self::Source(component) => component.configuration(),
            Self::ContinuousModel(component) => component.configuration(),
            Self::Reaction(component) => component.configuration(),
            Self::Service(component) => component.configuration(),
            Self::BootstrapProvider(component) => component.configuration(),
            Self::Deferred { specification, .. } => {
                return Ok(CapturedComponentConfiguration::Declared {
                    values: specification.configuration.clone(),
                });
            }
            Self::Unresolved(definition) => match &definition.construction {
                ComponentConstruction::Factory(specification) => {
                    return Ok(CapturedComponentConfiguration::Declared {
                        values: specification.configuration.clone(),
                    });
                }
                ComponentConstruction::External { binding } => {
                    return Ok(CapturedComponentConfiguration::Unavailable {
                        reason: format!("external component binding {binding} is not supplied"),
                    });
                }
            },
        };
        Ok(match result {
            Ok(values) => CapturedComponentConfiguration::Available { values },
            Err(error)
                if error
                    .chain()
                    .take(64)
                    .any(|cause| cause.is::<super::super::ComponentPanic>()) =>
            {
                return Err(error);
            }
            Err(error) => CapturedComponentConfiguration::Unavailable {
                reason: format!(
                    "{chain_error}",
                    chain_error = drasi_contracts::ErrorChain(&error)
                ),
            },
        })
    }
}
