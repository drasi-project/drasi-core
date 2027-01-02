// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! What the first object of a component and a staged one have in common: the scope in which
//! their hooks run, the settings with their values, and the build.

use drasi_contracts::{
    contract::{graph_side::GraphSide, ComponentObject},
    sync::{Poisoned, RwLockExt},
};

use super::*;
use crate::graph::{
    component_stores::{
        made_with::{Configured, Part},
        ComponentStore,
    },
    component_type::{names_its_store, open_store, tell_store, ToBuild, TypeDescription},
    engine::{specification, ComponentSpecification, CreationCheck, ResourceHandle},
    ComponentCreationError, ResourceId, ResourceSpecification,
};

/// The log, the metrics and the trace of an operation on a component.
pub(super) struct OperationScope {
    observations: Arc<crate::observability::ComponentObservations>,
    execution: crate::observability::ExecutionScope,
    span: tracing::Span,
}

impl OperationScope {
    /// What the observations of the hooks have as their parent.
    pub(super) fn parent(&self) -> crate::observability::ExecutionContext {
        self.execution.context().clone()
    }

    /// Runs the operation in this scope, until `registration` is aborted.
    pub(super) async fn run<T>(
        self,
        future: BoxFuture<'static, T>,
        registration: futures::future::AbortRegistration,
    ) -> Result<T, Aborted> {
        let future = self.execution.scope(future.instrument(self.span));
        Abortable::new(self.observations.scope(future), registration).await
    }
}

/// What the graph gives to each build of an object of one component.
pub(super) struct BuildContext {
    node: NodeSnapshot,
    instance_id: Arc<str>,
    declarations: BTreeMap<ResourceId, ResourceSpecification>,
    resources: BTreeMap<ResourceId, ResourceHandle>,
    creation_check: Result<Option<Arc<dyn CreationCheck>>, Poisoned>,
    of_the_change: bool,
}

type Settings = BTreeMap<Arc<str>, serde_json::Value>;

/// The component at `index` with the configuration that the graph has for it now, for its
/// store. None for a component that the graph does not build.
pub(super) fn configured(graph: &Graph, index: usize) -> Option<Configured> {
    let node = &graph.nodes[index];
    let id = node.descriptor.id();
    let snapshot = &graph.snapshot;
    let entry = snapshot.specifications.get(id)?;
    let edges = snapshot.edges.iter().map(|edge| &edge.definition);
    let inputs =
        edges.filter(|edge| edge.to.component == *id && !snapshot.is_bootstrap_relationship(edge));
    let provider = match &entry.descriptor.flow().starts_from {
        drasi_contracts::StartsFrom::Provider(Some(provider)) => {
            let mut nodes = graph.nodes.iter();
            nodes.find(|node| node.descriptor.id() == provider)
        }
        _ => None,
    };
    let mut unbound = snapshot.unbound_relationships.iter();
    let beginning = snapshot.beginnings.get(id).cloned().unwrap_or_default();
    let group = beginning.group.as_deref();
    Some(Configured {
        part: Part::new(&graph.execution_scope, &snapshot.id, group),
        name: node.name.clone(),
        component_type: graph.component_types.get(&entry.implementation).cloned(),
        entry: entry.clone(),
        beginning: beginning.id,
        inputs: inputs.cloned().collect(),
        provider: provider.map(|node| node.name.clone()),
        waits: beginning.has_left
            || snapshot.awaiting.contains_key(id)
            || unbound.any(|edge| edge.definition.to.component == *id),
    })
}

impl BuildContext {
    pub(super) fn new(graph: &Graph, index: usize) -> Self {
        Self {
            node: graph.nodes[index].clone(),
            instance_id: graph.execution_scope.clone(),
            declarations: graph.snapshot.resources.clone(),
            resources: graph.resource_handles.clone(),
            creation_check: graph
                .creation_check
                .read_checked("creation check")
                .map(|check| check.clone()),
            // From the apply on, the graph has the configuration of the change.
            of_the_change: graph.open_change.as_ref().is_some_and(|open| {
                matches!(
                    open.phase,
                    OpenChangePhase::Applying | OpenChangePhase::Applied
                )
            }),
        }
    }

    /// The build is one of the open change, which is still prepared.
    pub(super) fn prepares_the_change(mut self) -> Self {
        self.of_the_change = true;
        self
    }

    fn failed(&self, error: ComponentCreationError) -> GraphError {
        GraphError::Creation {
            component: self.node.descriptor.id().clone(),
            disposition: error.disposition,
            source: error.source,
        }
    }

    /// The settings with the value of each reference, checked for a build.
    ///
    /// # Errors
    ///
    /// Returns the fault of the specification, a value that cannot be resolved until
    /// `deadline`, and what the component type or this process refuses.
    pub(super) async fn settings(
        &self,
        specification: &ComponentSpecification,
        component_type: &dyn TypeDescription,
        deadline: tokio::time::Instant,
        identity: &super::super::execution::Identity,
    ) -> GraphResult<Settings> {
        let id = self.node.descriptor.id();
        specification::validate_specification(
            specification,
            component_type,
            &self.declarations,
            &self.resources,
        )
        .map_err(|error| super::super::addition::validation_failure(id, error))?;
        let schema = &component_type.descriptor().configuration;
        let settings = tokio::time::timeout_at(
            deadline,
            schema.resolve_values(&specification.configuration, &self.resources),
        )
        .await
        .map_err(|_| identity.interrupted("configuration resolution timeout"))?
        .map_err(|error| self.failed(error))?;
        let refused = |source| GraphError::Creation {
            component: id.clone(),
            disposition: FailureDisposition::Terminal,
            source,
        };
        specification::check_for_build(specification, &settings, |settings| {
            component_type.check_settings(settings)
        })
        .map_err(|source| refused(source.context("the component type refuses the settings")))?;
        // Check point 2: what this process provides (5.5).
        let check = self.creation_check.as_ref();
        let check = check.map_err(|poisoned| refused((*poisoned).into()))?;
        if let Some(check) = check {
            check.check(id, self.of_the_change).map_err(refused)?;
        }
        Ok(settings)
    }

    /// Builds an object, and with `opens` opens the store of the component for it first. Says
    /// beside the object whether the data has stayed ([`open_store`]).
    ///
    /// # Errors
    ///
    /// Returns the error of the store or of the build, and one when both together take
    /// longer than until `deadline`.
    pub(super) async fn build(
        &self,
        component_type: &dyn TypeDescription,
        specification: &Arc<ComponentSpecification>,
        settings: Settings,
        graph_side: Option<Arc<dyn GraphSide>>,
        opens: Option<(&ComponentStore, &Configured)>,
        (deadline, limit): (tokio::time::Instant, std::time::Duration),
    ) -> GraphResult<(ComponentObject, bool)> {
        let mut waits_for_the_store = false;
        let built = async {
            let mut stays = true;
            if let Some((store, configured)) = opens {
                waits_for_the_store = true;
                stays = open_store(store, configured, &self.resources).await?;
                waits_for_the_store = false;
            }
            let built = component_type.build(ToBuild {
                instance_id: self.instance_id.clone(),
                name: self.node.name.clone(),
                specification: specification.clone(),
                settings,
                graph_side,
            });
            let built = built.await;
            // Without an object no `dispose` closes it.
            if let (Err(_), Some((store, _))) = (&built, opens) {
                if let Err(error) = store.close(false).await {
                    let id = self.node.descriptor.id();
                    log::error!("The store of {id} did not close: {error}");
                }
            }
            built.map(|object| (object, stays))
        };
        let built = tokio::time::timeout_at(deadline, built).await;
        built
            .map_err(|error| {
                let late = match waits_for_the_store {
                    true => format!(
                        "{} did not open within {limit:?}",
                        names_its_store(specification)
                    ),
                    false => format!("component construction exceeded {limit:?}"),
                };
                GraphError::Creation {
                    component: self.node.descriptor.id().clone(),
                    disposition: FailureDisposition::Retryable,
                    source: anyhow::Error::new(error).context(late),
                }
            })?
            .map_err(|error| self.failed(error))
    }
}

/// The kind of a component as one word, for the names of its metrics, its spans and its log
/// records: `drasi.continuous-model/query` is `drasi-continuous-model-query`. Without a kind
/// that makes a valid word it is `component`, because telemetry refuses an invalid one, and
/// then the component could not be built.
fn as_one_word(kind: Option<&str>) -> String {
    let words = kind.unwrap_or_default().chars();
    let word: String = words
        .map(|character| match character {
            'a'..='z' | '0'..='9' | '-' | '_' => character,
            _ => '-',
        })
        .collect();
    let longest = crate::observability::MAX_PLUGIN_KIND_BYTES;
    if word.starts_with(|first: char| first.is_ascii_lowercase()) && word.len() <= longest {
        word
    } else {
        "component".to_owned()
    }
}

impl BuildContext {
    /// The data of a component that starts is of what the graph has for it now. A part that it
    /// reads can have come since the store was opened. Its object goes on with its data when
    /// it `has_run` in this process: the graph has decided that. It begins again with no data
    /// when a sender of it is another component (B6). In a logged graph it has begun again by then,
    /// and only its record changes ([`Link::goes_on_with`]).
    ///
    /// # Errors
    ///
    /// Returns the error of the store.
    pub(super) async fn starts_with(
        &self,
        link: Option<&Link>,
        configured: &Configured,
        has_run: bool,
    ) -> GraphResult<()> {
        let Some(link) = link else { return Ok(()) };
        link.goes_on_with(configured)?;
        let Some(store) = link.store() else {
            return Ok(());
        };
        let starts = async {
            if !tell_store(&store, configured, has_run).await? {
                open_store(&store, configured, &self.resources).await?;
            }
            Ok(())
        };
        let starts: Result<(), ComponentCreationError> = starts.await;
        starts.map_err(|error| of_its_store(&self.node, error))
    }
}

/// The error of the store of a component that has an object.
pub(super) fn of_its_store(node: &NodeSnapshot, error: ComponentCreationError) -> GraphError {
    let cause = match error.disposition {
        FailureDisposition::Retryable => crate::graph::LifecycleError::retryable(error.source),
        FailureDisposition::Terminal => crate::graph::LifecycleError::terminal(error.source),
    };
    component_error(node, "open the store", cause.into())
}

impl Operations {
    /// The scope of `operation` on the object `generation` of the component at `index`.
    ///
    /// # Errors
    ///
    /// Returns an error when the telemetry cannot be bound.
    pub(super) fn scope(
        &self,
        graph: &Graph,
        index: usize,
        generation: ComponentGeneration,
        operation: Operation,
    ) -> GraphResult<OperationScope> {
        let slot = &graph.components[index];
        let node = &graph.nodes[index];
        let generation = generation.0;
        let telemetry = &graph.observability.telemetry;
        let specification = graph.snapshot.specifications.get(&slot.id);
        let kind = specification.map(|specification| specification.implementation.name.as_ref());
        let scoped =
            crate::observability::ScopedComponent::described(node.role, &node.descriptor, kind);
        let observations = match operation {
            Operation::Stage => telemetry.observations_beside(scoped.clone(), generation),
            Operation::Discard => telemetry.observations_of(scoped.clone(), generation),
            _ => telemetry.observations(scoped.clone(), generation),
        };
        if let Some(specification) = specification {
            observations
                .bind_implementation(&specification.implementation)
                .map_err(|error| {
                    component_error(node, "bind implementation telemetry", error.into())
                })?;
        }
        let of_the_graph = |operation| {
            crate::observability::TelemetryScope::graph(
                graph.execution_scope.clone(),
                graph.snapshot.id.clone(),
            )
            .map_err(|error| component_error(node, operation, error.into()))
        };
        let execution = crate::observability::ExecutionScope::new(
            self.lifecycle_contexts
                .get(&index)
                .cloned()
                .unwrap_or_else(crate::observability::ExecutionContext::current),
        )
        .with_component(
            of_the_graph("bind execution scope")?.scoped(scoped.clone()),
            generation,
        )
        .with_adapter(telemetry.context_adapter().cloned())
        .with_required_transport(telemetry.policy().distributed_tracing_required())
        .with_plugin_telemetry(Some(
            observations
                .plugin_binding(
                    of_the_graph("bind plugin scope")?.scoped(scoped),
                    &as_one_word(kind),
                    graph.observability.logging.clone(),
                )
                .map_err(|error| component_error(node, "bind plugin telemetry", error.into()))?,
        ));
        let span = tracing::info_span!("graph_component",
            instance_id = %graph.execution_scope,
            component_id = %slot.id,
            component_role = node.role.as_str(),
            generation);
        Ok(OperationScope {
            observations,
            execution,
            span,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::as_one_word;
    use crate::observability::MetricRegistration;

    #[test]
    fn a_kind_becomes_one_word() {
        let longest = format!("a.source/{}", "b".repeat(119));
        let too_long = format!("{longest}b");
        let cases = [
            (
                Some("drasi.continuous-model/query"),
                "drasi-continuous-model-query",
            ),
            (Some("acme.source/SQL_rows"), "acme-source----_rows"),
            (Some("Acme.source/rows"), "component"),
            (Some("3com.source/rows"), "component"),
            (Some(&longest), &longest.replace(['.', '/'], "-")),
            (Some(&too_long), "component"),
            (Some(""), "component"),
            (None, "component"),
        ];
        for (kind, word) in cases {
            assert_eq!(as_one_word(kind), word, "{kind:?}");
            let name = MetricRegistration::plugin_name(word, "live_results");
            assert_eq!(name, Ok(format!("drasi.plugin.{word}.live_results")));
        }
    }
}
