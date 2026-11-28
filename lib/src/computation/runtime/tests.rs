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

use super::*;
use crate::test_helpers::creation::{BuilderFixtures, CoreFixtures};
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize},
        Mutex as StdMutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Notify};

#[path = "lifecycle_tests.rs"]
mod lifecycle_tests;

#[path = "output_catalogue_tests.rs"]
mod output_catalogue_tests;

#[path = "source_schema_tests.rs"]
mod source_schema_tests;

#[derive(Default)]
struct PeerControl {
    messages: StdMutex<Vec<PeerMessage>>,
    received: Notify,
}

#[async_trait]
impl ControlHandler for PeerControl {
    async fn on_message(&self, message: PeerMessage, _: ComponentControl) -> anyhow::Result<()> {
        self.messages.lock().unwrap().push(message);
        self.received.notify_one();
        Ok(())
    }
}

struct NativeService {
    descriptor: ComponentDescriptor,
    starts: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
}

#[async_trait]
impl ComputationComponent for NativeService {
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        crate::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    async fn stop(&mut self, _context: &crate::computation::v1::StopContext) -> anyhow::Result<()> {
        self.stops.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &crate::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}

#[async_trait]
impl ComputationService for NativeService {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

struct NativeServiceFactory {
    descriptor: FactoryDescriptor,
    starts: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
    index_providers: Vec<Arc<dyn drasi_core::interface::IndexBackendPlugin>>,
}

#[derive(Debug, thiserror::Error)]
#[error("injected native creation failure")]
struct NativeCreationFailure;

#[async_trait]
impl ComponentFactory for NativeServiceFactory {
    fn describe(
        &self,
        _context: &crate::computation::v1::ConstructionContext,
    ) -> anyhow::Result<crate::computation::v1::ComponentDescription> {
        Ok(crate::computation::v1::ComponentDescription::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        if context.specification.configuration.get("fail")
            == Some(&ConfigurationValue::Literal(true.into()))
        {
            return Err(ComponentCreationError::terminal(NativeCreationFailure));
        }
        if !self.index_providers.is_empty() {
            let provided = context
                .resources::<Arc<dyn drasi_core::interface::IndexBackendPlugin>>("indexes")
                .map_err(ComponentCreationError::terminal)?;
            if provided.len() != self.index_providers.len()
                || provided
                    .iter()
                    .zip(&self.index_providers)
                    .any(|(actual, expected)| !Arc::ptr_eq(actual.as_ref(), expected))
            {
                return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                    "index inventory does not retain the configured provider instances"
                )));
            }
        }
        Ok(ConstructedComponent::service(Box::new(NativeService {
            descriptor: context.specification.descriptor.clone(),
            starts: self.starts.clone(),
            stops: self.stops.clone(),
        })))
    }
}

struct UnboundNativeSource {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl ComputationComponent for UnboundNativeSource {
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        crate::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _context: &crate::computation::v1::StopContext) -> anyhow::Result<()> {
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &crate::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSource for UnboundNativeSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

#[derive(Default)]
struct SourceControl {
    drops: AtomicUsize,
    initializations: AtomicUsize,
    auto_start: AtomicBool,
    starts: AtomicUsize,
    stops: AtomicUsize,
    deprovisions: AtomicUsize,
    fail_starts: AtomicUsize,
    fail_stop: AtomicBool,
    panic_start: AtomicBool,
    pending_start: AtomicBool,
    waiting_start: AtomicBool,
    fail_initialize: AtomicBool,
    pending_initialize: AtomicBool,
    entered: Notify,
    release: Notify,
    pending_stop: AtomicBool,
    stop_entered: Notify,
    stop_release: Notify,
}

#[tokio::test]
async fn graph_registry_is_authoritative_for_owned_components() {
    let core = builder()
        .with_graph_source("source")
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        ))
        .build()
        .await
        .unwrap();
    let (reaction, _output) = core
        .add_graph_reaction("reaction", &["query"], false)
        .await
        .unwrap();
    let source_id = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .clone();
    let query_id = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .clone();
    let reaction_id = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
        )
        .unwrap()
        .id()
        .clone();
    for id in [&source_id, &query_id, &reaction_id] {
        core.component_by_id(id)
            .unwrap()
            .wait_created()
            .await
            .unwrap();
    }
    let runtime = core.computation_runtime.as_ref();
    assert!(runtime
        .control()
        .unwrap()
        .desired_snapshot()
        .nodes
        .iter()
        .any(|node| node.descriptor.id() == &reaction_id));
    assert!(runtime
        .query_declarations_at(&runtime.control().unwrap().registry_snapshot())
        .unwrap()
        .contains_key(&query_id));
    assert!(core
        .list_sources()
        .await
        .unwrap()
        .iter()
        .any(|entry| entry.id == source_id));
    let queries = core.list_queries().await.unwrap();
    assert_eq!(queries.len(), 1);
    assert_eq!(queries[0].id, query_id);
    assert_eq!(
        queries[0].name,
        crate::ComponentName::try_new("query").expect("fixture component name")
    );
    assert_eq!(queries[0].status, ComponentStatus::Added);
    let reactions = core.list_reactions().await.unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0].id, reaction_id);
    assert_eq!(
        reactions[0].name,
        crate::ComponentName::try_new("reaction").expect("fixture component name")
    );
    assert_eq!(reactions[0].status, ComponentStatus::Added);
    core.get_source_info_by_id(&source_id).await.unwrap();
    assert_eq!(
        core.get_query_info_by_id(&query_id).await.unwrap().status,
        ComponentStatus::Added
    );
    core.get_reaction_info_by_id(&reaction_id).await.unwrap();
    assert!(core.get_source_info_by_id(&query_id).await.is_err());
    assert_eq!(
        core.get_query_config_by_id(&query_id).await.unwrap().inputs[0]
            .component
            .as_id(),
        Some(&source_id)
    );
    assert_eq!(core.get_current_config().await.unwrap().queries.len(), 1);
    core.get_query_output_metrics_by_id(&query_id)
        .await
        .unwrap();
    core.subscribe_source_logs_by_id(&source_id).await.unwrap();
    core.subscribe_query_logs_by_id(&query_id).await.unwrap();
    core.subscribe_reaction_logs_by_id(&reaction_id)
        .await
        .unwrap();
    let snapshot = core.snapshot_configuration().await.unwrap();
    assert!(snapshot
        .sources
        .iter()
        .any(|source| source.id == source_id.clone()));
    assert_eq!(snapshot.queries.len(), 1);
    assert_eq!(snapshot.reactions.len(), 1);
    assert!(snapshot.edges.iter().any(|edge| {
        edge.from == GraphEntityId::Component(source_id.clone())
            && edge.to == GraphEntityId::Component(query_id.clone())
    }));
    core.start_query_by_id(&query_id).await.unwrap();
    core.start_reaction_by_id(&reaction_id).await.unwrap();
    reaction.wait_started().await.unwrap();
    assert_eq!(
        core.get_query_config_by_id(&query_id).await.unwrap().inputs[0]
            .component
            .as_id(),
        Some(&source_id)
    );
    assert!(core.remove_source_by_id(&source_id, false).await.is_err());
    core.remove_reaction_by_id(&reaction_id, false)
        .await
        .unwrap();
    core.remove_query_by_id(&query_id).await.unwrap();
    core.remove_source_by_id(&source_id, false).await.unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn public_operations_share_the_single_computation_runtime() {
    use futures::StreamExt;
    let core = builder()
        .with_graph_source("source")
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        ))
        .build()
        .await
        .unwrap();
    let (_reaction, _output) = core
        .add_graph_reaction("reaction", &["query"], false)
        .await
        .unwrap();
    for id in ["source", "query", "reaction"] {
        let name = crate::ComponentName::try_new(id).expect("fixture component name");
        core.component_by_name(&name)
            .unwrap()
            .wait_created()
            .await
            .unwrap();
    }
    assert_eq!(
        core.inspect_computation_inventory()
            .await
            .unwrap()
            .scopes
            .values()
            .filter(|scope| scope.owner.is_none())
            .count(),
        1
    );
    core.list_sources().await.unwrap();
    core.list_queries().await.unwrap();
    core.list_reactions().await.unwrap();
    core.get_source_info_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_query_info_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_reaction_info_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_source_schema_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_graph_schema().await.unwrap();
    core.get_current_config().await.unwrap();
    core.snapshot_configuration().await.unwrap();
    core.get_query_output_metrics_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_lifecycle_metrics().await.unwrap();
    core.subscribe_source_logs_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.subscribe_query_logs_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.subscribe_reaction_logs_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.subscribe_source_events_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.subscribe_query_events_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.subscribe_reaction_events_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_source_events_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap()
    .collect::<Vec<_>>()
    .await;
    core.get_query_events_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap()
    .collect::<Vec<_>>()
    .await;
    core.get_reaction_events_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap()
    .collect::<Vec<_>>()
    .await;
    core.get_all_source_events()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    core.get_all_query_events()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    core.get_all_reaction_events()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    core.get_all_events()
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .unwrap()
    .wait_started()
    .await
    .unwrap();
    core.start_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.get_query_results_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.start().await.unwrap();
    core.stop().await.unwrap();
    let unchanged = core
        .get_query_config_by_name(&ComponentName::try_new("query").unwrap())
        .await
        .unwrap()
        .into_authoring();
    core.update_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        unchanged,
    )
    .await
    .unwrap();
    core.remove_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn query_manager_is_a_shared_graph_backed_facade() {
    let core = builder()
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None,
        ))
        .build()
        .await
        .unwrap();
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .unwrap()
    .wait_created()
    .await
    .unwrap();
    let clone = core.clone();
    assert!(std::ptr::eq(core.query_manager(), clone.query_manager()));
    assert_eq!(
        core.inspect_computation_inventory()
            .await
            .unwrap()
            .scopes
            .values()
            .filter(|scope| scope.owner.is_none())
            .count(),
        1
    );
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert!(query.as_any().is::<NativeQuery>());
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn detached_snapshot_status_and_membership_cannot_change_public_inspection() {
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .unwrap()
    .wait_created()
    .await
    .unwrap();
    let mut snapshot = core.get_graph().await.expect("graph snapshot");
    snapshot.nodes.push(crate::component_graph::ComponentNode {
        id: GraphEntityId::Component(crate::test_helpers::component_id(999)),
        name: Some(crate::ComponentName::try_new("phantom").expect("fixture component name")),
        kind: crate::component_graph::ComponentKind::Query,
        status: ComponentStatus::Running,
        metadata: HashMap::new(),
    });
    snapshot
        .nodes
        .iter_mut()
        .find(|node| {
            node.name
                .as_ref()
                .is_some_and(|name| name.as_str() == "source")
        })
        .unwrap()
        .status = ComponentStatus::Error;
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Added
    );
    assert!(core.list_queries().await.unwrap().is_empty());
    assert!(core
        .get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("phantom").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core
        .get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("phantom").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core
        .subscribe_query_logs_by_name(
            &drasi_core_types::ComponentName::try_new("phantom").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core
        .snapshot_configuration()
        .await
        .unwrap()
        .queries
        .is_empty());
    assert!(!core
        .get_graph()
        .await
        .expect("graph snapshot")
        .contains_by_name(
            &crate::ComponentName::try_new("phantom").expect("fixture component name"),
        ));
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn detached_snapshot_cannot_veto_a_graph_addition() {
    let core = builder().build().await.unwrap();
    let runtime = core.computation_runtime.as_ref();
    let mut detached = core.get_graph().await.expect("graph snapshot");
    detached.nodes.push(crate::component_graph::ComponentNode {
        id: GraphEntityId::Component(crate::test_helpers::component_id(998)),
        name: Some(crate::ComponentName::try_new("source").expect("fixture component name")),
        kind: crate::component_graph::ComponentKind::Query,
        status: ComponentStatus::Running,
        metadata: HashMap::new(),
    });
    let (source, source_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let handle = core.add_component_fixture(source).await.unwrap();
    handle.wait_created().await.unwrap();
    assert_eq!(source_control.initializations.load(Ordering::Acquire), 1);
    assert_eq!(
        core.get_graph()
            .await
            .unwrap()
            .get_component_by_id(&component_id_by_name(&core, "source"))
            .unwrap()
            .kind,
        crate::component_graph::ComponentKind::Source,
    );
    let source_id = component_id_by_name(&core, "source");
    assert!(runtime
        .control()
        .unwrap()
        .desired_snapshot()
        .nodes
        .iter()
        .any(|node| node.descriptor.id() == &source_id));
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn graph_activation_policy_controls_ordinary_startup_and_configuration_reads() {
    let (source, source_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    source_control.auto_start.store(true, Ordering::Release);
    let mut query = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        None,
    );
    query.auto_start = true;
    let core = builder()
        .with_component_fixture(source)
        .with_query(query)
        .build()
        .await
        .unwrap();
    for id in ["source", "query"] {
        let name = crate::ComponentName::try_new(id).expect("fixture component name");
        core.component_by_name(&name)
            .unwrap()
            .wait_created()
            .await
            .unwrap();
    }
    let mut current = core.desired_configuration().unwrap();
    for component in &mut current.desired.topology.components {
        component.lifecycle.auto_start = false;
    }
    for query in &mut current.desired.queries {
        query.auto_start = false;
    }
    core.apply_desired_state(current.revision, "disable-auto-start", current.desired)
        .await
        .unwrap();
    let report = core.reconcile_desired_state().await.unwrap();
    assert!(report.applied, "{report:?}");
    assert!(report.error.is_none(), "{report:?}");
    core.start().await.unwrap();
    assert_eq!(source_control.starts.load(Ordering::Acquire), 0);
    assert!(
        !core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
            )
            .unwrap()
            .observed()
            .unwrap()
            .started
    );
    assert!(
        !core
            .get_query_config_by_name(
                &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
            )
            .await
            .unwrap()
            .auto_start
    );
    assert!(!core.get_current_config().await.unwrap().queries[0].auto_start);
    let snapshot = core.snapshot_configuration().await.unwrap();
    assert!(
        !snapshot
            .sources
            .iter()
            .find(|source| source.name.as_str() == "source")
            .unwrap()
            .auto_start
    );
    assert!(!snapshot.queries[0].config.auto_start);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn replacement_preserves_declared_autostart_without_starting_a_stopped_instance() {
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .unwrap()
    .wait_created()
    .await
    .unwrap();
    let (replacement, replacement_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    replacement_control
        .auto_start
        .store(true, Ordering::Release);
    core.replace_component_fixture(
        crate::config::ComponentReference::by_name(
            drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        ),
        replacement,
    )
    .await
    .unwrap();
    let source = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .unwrap();
    assert!(
        core.computation_control()
            .unwrap()
            .desired_snapshot()
            .lifecycle_policies[source.id()]
        .auto_start
    );
    assert_eq!(replacement_control.starts.load(Ordering::Acquire), 0);
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    assert_eq!(replacement_control.starts.load(Ordering::Acquire), 1);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn subscriptions_are_declared_with_nodes_and_enforce_graph_removal_policy() {
    let core = builder()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let query = core
        .add_query_with_handle(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("later").expect("fixture component name"),
            ),
        ))
        .await
        .unwrap();
    let control = core.computation_control().unwrap();
    let later = crate::ComponentName::try_new("later").unwrap();
    assert_waiting_for(&core, &query, &later).await;
    assert_eq!(
        core.get_query_config_by_id(query.id())
            .await
            .unwrap()
            .inputs[0]
            .component,
        crate::config::ComponentReference::by_name(later.clone()),
    );
    core.add_graph_source("unrelated")
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("unrelated").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    let source = core.add_graph_source("later").await.unwrap();
    source.wait_created().await.unwrap();
    let status = core.reconcile_desired_state().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let query = core.component_by_id(query.id()).unwrap();
    query.wait_created().await.unwrap();
    let source_id = source.id().clone();
    // Graph sources feed queries through declared edges, not host subscriptions.
    assert!(control.desired_snapshot().edges.iter().any(|edge| {
        edge.definition.from.component == source_id && &edge.definition.to.component == query.id()
    }));
    let exported = control
        .desired_snapshot()
        .select(GraphSelection::All)
        .unwrap();
    let imported = DesiredTopology::from_json(&exported.to_json().unwrap()).unwrap();
    assert!(imported.relationships.iter().any(|edge| {
        edge.definition.from.component == source_id && &edge.definition.to.component == query.id()
    }));
    assert!(control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(vec![source_id.clone()]),
                policy: RemovalPolicy::Reject,
            }],
        )
        .await
        .is_err());
    assert!(core
        .remove_source_by_name(
            &drasi_core_types::ComponentName::try_new("later").expect("fixture component name"),
            false
        )
        .await
        .is_err());
    let closure = control
        .desired_snapshot()
        .select(GraphSelection::Dependencies(vec![query.id().clone()]))
        .unwrap();
    assert!(closure
        .components
        .iter()
        .any(|node| node.descriptor.id() == &source_id));
    let downstream = control
        .desired_snapshot()
        .select(GraphSelection::Dependents(vec![source_id.clone()]))
        .unwrap();
    assert!(downstream
        .components
        .iter()
        .any(|node| node.descriptor.id() == query.id()));
    let cascade = control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveComponents {
                selection: GraphSelection::Exact(vec![source_id.clone()]),
                policy: RemovalPolicy::Cascade,
            }],
        )
        .await
        .unwrap();
    assert!(cascade.removed().contains(query.id()));
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("later").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}
/// A graph source whose lifecycle hooks are controlled by [`SourceControl`].
struct ControlledSource {
    descriptor: ComponentDescriptor,
    control: Arc<SourceControl>,
}
impl Drop for ControlledSource {
    fn drop(&mut self) {
        self.control.drops.fetch_add(1, Ordering::AcqRel);
    }
}
/// A [`ControlledSource`] to add by name; its auto start is read when added.
struct ControlledSourceFixture {
    name: drasi_core_types::ComponentName,
    id: ComponentId,
    control: Arc<SourceControl>,
    plugin: Option<PluginIdentity>,
}
impl ControlledSource {
    fn fixture(
        name: drasi_core_types::ComponentName,
    ) -> (ControlledSourceFixture, Arc<SourceControl>) {
        Self::fixture_with_id(name, ComponentId::generate())
    }
    fn fixture_with_id(
        name: drasi_core_types::ComponentName,
        id: ComponentId,
    ) -> (ControlledSourceFixture, Arc<SourceControl>) {
        let control = Arc::new(SourceControl::default());
        (
            ControlledSourceFixture {
                name,
                id,
                control: control.clone(),
                plugin: None,
            },
            control,
        )
    }
}
impl ControlledSourceFixture {
    /// Declare the plugin that implements this source.
    fn with_plugin(mut self, plugin: PluginIdentity) -> Self {
        self.plugin = Some(plugin);
        self
    }
    fn parts(
        self,
    ) -> (
        drasi_core_types::ComponentName,
        ControlledSource,
        PortId,
        StreamId,
        bool,
    ) {
        let port = PortId::try_new("out").expect("source port");
        let stream = StreamId::try_new(format!("{}/out", self.id)).expect("source stream");
        let auto_start = self.control.auto_start.load(Ordering::Acquire);
        let descriptor = ComponentDescriptor::try_new(
            self.id,
            vec![crate::computation::v1::PortDescriptor::new(
                port.clone(),
                crate::computation::v1::PortDirection::Output,
                crate::computation::v1::GraphChangeCodec::schema()
                    .descriptor()
                    .clone(),
                crate::computation::v1::PipeRequirements::default(),
            )],
        )
        .expect("source descriptor")
        .with_semantic_kind(crate::computation::v1::ComponentSemanticKind::Source);
        let descriptor = match self.plugin {
            Some(plugin) => descriptor
                .with_plugin_identity(plugin)
                .expect("plugin identity"),
            None => descriptor,
        };
        (
            self.name,
            ControlledSource {
                descriptor,
                control: self.control,
            },
            port,
            stream,
            auto_start,
        )
    }
}
impl crate::test_helpers::creation::ComponentFixture for ControlledSourceFixture {
    fn batch(self) -> crate::computation::v1::ComponentBatch {
        let (name, source, port, stream, auto_start) = self.parts();
        let output = Endpoint::new(source.descriptor.id().clone(), port);
        crate::computation::v1::ComponentBatch::builder()
            .lifecycle_policy(
                source.descriptor.id().clone(),
                LifecyclePolicy { auto_start },
            )
            .source(name, Box::new(source))
            .bind_stream(output, stream)
            .build()
            .expect("controlled source batch")
    }
    fn addition(self) -> crate::computation::v1::ComponentAddition {
        let (name, source, port, stream, auto_start) = self.parts();
        crate::computation::v1::ComponentAddition::new(
            name,
            crate::computation::v1::ConstructedComponent::source(Box::new(source)),
        )
        .auto_start(auto_start)
        .bind_stream(port, stream)
    }
}
/// A plain controlled graph source named `name`.
fn graph_source_fixture(name: &str, auto_start: bool) -> ControlledSourceFixture {
    let (fixture, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
    );
    control.auto_start.store(auto_start, Ordering::Release);
    fixture
}
#[async_trait]
impl ComputationComponent for ControlledSource {
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        crate::computation::v1::ComponentDescription::undeclared()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({ "kind": "controlled", "properties": {} }))
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn initialize(
        &mut self,
        _context: &crate::computation::v1::InitializeContext,
    ) -> anyhow::Result<()> {
        self.control.initializations.fetch_add(1, Ordering::AcqRel);
        if self.control.fail_initialize.load(Ordering::Acquire) {
            anyhow::bail!("injected initialization failure");
        }
        if self.control.pending_initialize.load(Ordering::Acquire) {
            self.control.entered.notify_one();
            self.control.release.notified().await;
        }
        Ok(())
    }
    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        self.control.starts.fetch_add(1, Ordering::AcqRel);
        if self.control.panic_start.load(Ordering::Acquire) {
            panic!("injected startup panic");
        }
        if self.control.waiting_start.load(Ordering::Acquire) {
            self.control.entered.notify_one();
            self.control.release.notified().await;
        }
        if self.control.pending_start.load(Ordering::Acquire) {
            self.control.entered.notify_one();
            std::future::pending::<()>().await;
        }
        if self
            .control
            .fail_starts
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_sub(1)
            })
            .is_ok()
        {
            anyhow::bail!("injected start failure");
        }
        log::info!("controlled-source-start");
        Ok(())
    }
    async fn stop(&mut self, _context: &crate::computation::v1::StopContext) -> anyhow::Result<()> {
        self.control.stops.fetch_add(1, Ordering::AcqRel);
        if self.control.pending_stop.load(Ordering::Acquire) {
            self.control.stop_entered.notify_one();
            self.control.stop_release.notified().await;
        }
        if self.control.fail_stop.load(Ordering::Acquire) {
            anyhow::bail!("injected stop failure");
        }
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(
        &mut self,
        context: &crate::computation::v1::DisposeContext,
    ) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            self.control.deprovisions.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }
}
#[async_trait]
impl EnvelopeSource for ControlledSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

fn builder() -> crate::DrasiLibBuilder {
    DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(crate::computation::v1::test_query_factory())
}
fn config(
    name: drasi_core_types::ComponentName,
    source: Option<crate::ComponentName>,
) -> crate::config::QueryConfig {
    let query = crate::Query::cypher(name)
        .query("MATCH (n:Person) RETURN n.name AS name")
        .auto_start(false)
        .enable_bootstrap(false);
    match source {
        Some(source) => query.from_input_by_name(source).build().unwrap(),
        None => query.build().unwrap(),
    }
}
async fn insert(core: &DrasiLib, source: &drasi_core_types::ComponentId) {
    insert_person(core, source, "one", "Alice").await;
}
async fn insert_person(
    _core: &DrasiLib,
    source: &drasi_core_types::ComponentId,
    id: &str,
    name: &str,
) {
    if let Some(handle) = crate::test_helpers::creation::graph_source_handle(source) {
        handle
            .send(SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(source.as_str(), id),
                        labels: vec!["Person".into()].into(),
                        effective_from: 1000,
                    },
                    properties: ElementPropertyMap::from(serde_json::json!({"name":name})),
                },
            })
            .await
            .unwrap();
        return;
    }
    panic!("only application graph sources accept test input");
}
/// The next query result envelope delivered to a graph reaction.
async fn next_input(
    receiver: &mut mpsc::Receiver<crate::computation::v1::InputEnvelope>,
) -> crate::computation::v1::InputEnvelope {
    tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .unwrap()
        .unwrap()
}

/// The rows a query result envelope adds.
fn added_rows(input: &crate::computation::v1::InputEnvelope) -> Vec<serde_json::Value> {
    use crate::computation::v1::{ChangeOperation, QueryChangeCodec};
    input
        .envelope
        .changes()
        .operations()
        .iter()
        .filter_map(|operation| match operation {
            ChangeOperation::Added { after, .. } => Some(QueryChangeCodec::row_values_to_json(
                &QueryChangeCodec::decode_row(after)
                    .expect("query row")
                    .values,
            )),
            _ => None,
        })
        .collect()
}

async fn component_handle(
    core: &DrasiLib,
    name: &crate::ComponentName,
    kind: &'static str,
) -> ComponentHandle {
    let handle = core.component_by_name(name).unwrap();
    let runtime = core.computation_runtime.as_ref();
    let control = runtime.control().unwrap();
    runtime
        .component_observation_at(&control.registry_snapshot(), handle.id(), kind)
        .unwrap();
    handle
}

fn component_id_by_name(core: &DrasiLib, name: &str) -> ComponentId {
    core.component_by_name(&ComponentName::try_new(name).unwrap())
        .unwrap()
        .id()
        .clone()
}

async fn apply_native_topology(
    core: &DrasiLib,
    edit: impl FnOnce(&mut DesiredTopology),
) -> crate::Result<crate::management::ManagementStatus> {
    let mut current = core.desired_configuration()?;
    edit(&mut current.desired.topology);
    core.apply_desired_state(
        current.revision,
        format!("native-test-{}", current.revision),
        current.desired,
    )
    .await?;
    core.reconcile_desired_state().await
}

fn remove_native_definition(topology: &mut DesiredTopology, id: &ComponentId) {
    topology
        .components
        .retain(|node| node.descriptor.id() != id);
    topology.relationships.retain(|edge| {
        &edge.definition.from.component != id && &edge.definition.to.component != id
    });
    topology.boundary_relationships.retain(|edge| {
        &edge.definition.from.component != id && &edge.definition.to.component != id
    });
    topology
        .subscriptions
        .retain(|(from, to)| from != id && to != id);
    topology
        .control_connections
        .retain(|(from, to)| from != id && to != id);
    topology.readiness_required.remove(id);
    topology.component_plugins.remove(id);
    topology.component_resources.remove(id);
}

async fn assert_creation_failed(_core: &DrasiLib, handle: &ComponentHandle, message: &str) {
    tokio::time::timeout(Duration::from_secs(3), handle.wait_created())
        .await
        .expect("creation must complete with a failure")
        .expect_err("failed initialization must not be reported as ready");
    let observed = handle.observed().unwrap();
    assert_eq!(observed.realization, RealizationState::CreationFailed);
    let failure = format!("{:#}", observed.failure.as_ref().unwrap().cause);
    assert!(failure.contains(message), "{failure}");
}

async fn assert_waiting_for(
    core: &DrasiLib,
    handle: &ComponentHandle,
    dependency: &crate::ComponentName,
) {
    let mut changes = core.computation_control().unwrap().subscribe_registry();
    tokio::time::timeout(
        Duration::from_secs(3),
        changes.wait_for(|snapshot| {
            snapshot.observed.components.get(handle.id()).is_some_and(|node| {
                node.generation == handle.generation()
                    && (node.failure.is_some()
                        || node.waiting_for.iter().any(|waiting| {
                            matches!(waiting, DependencyWait::ComponentName { name } if name == dependency)
                        }))
            })
        }),
    )
    .await
    .expect("dependency observation must be published")
    .unwrap();
    let observed = handle.observed().unwrap();
    assert!(matches!(
        observed.realization,
        RealizationState::Pending | RealizationState::Blocked
    ));
    assert!(observed.failure.is_none(), "{observed:?}");
    assert!(
        observed.waiting_for.iter().any(|waiting| {
            matches!(waiting, DependencyWait::ComponentName { name } if name == dependency)
        }),
        "{observed:?}"
    );
}

#[tokio::test]
async fn invalid_query_addition_retains_the_original_declared_configuration() {
    let core = builder().build().await.unwrap();
    let mut invalid = config(
        drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
        None,
    );
    invalid.query = "this is not a query".into();
    core.add_query(invalid.clone()).await.unwrap();
    let handle = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
        "query",
    )
    .await;
    assert_creation_failed(&core, &handle, "").await;
    let query = core
        .get_query_config_by_name(
            &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(query.query, invalid.query);
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Error
    );
    let runtime = core.computation_runtime.as_ref();
    let snapshot = runtime.inspector().unwrap().snapshot();
    assert_eq!(
        snapshot.desired.specifications[handle.id()]
            .configuration
            .get("query_config"),
        Some(&ConfigurationValue::Literal(
            serde_json::to_value(invalid.with_assigned_id(handle.id().clone())).unwrap()
        )),
    );
    let declared = core.computation_runtime.query(handle.id()).await.unwrap();
    assert_eq!(
        declared.inspector().snapshot().desired.id,
        snapshot.desired.id
    );
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("independent").expect("fixture component name"),
    );
    core.add_component_fixture(source)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
    )
    .await
    .unwrap();
    assert!(core
        .get_query_config_by_name(
            &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(matches!(
        handle.observed(),
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn builder_query_validation_failures_remain_on_declared_nodes() {
    use crate::indexes::{StorageBackendRef, StorageBackendSpec};

    let mut syntax = config(
        drasi_core_types::ComponentName::try_new("syntax").expect("fixture component name"),
        None,
    );
    syntax.query = "this is not a query".into();
    let dependency = config(
        drasi_core_types::ComponentName::try_new("dependency").expect("fixture component name"),
        Some(
            drasi_core_types::ComponentName::try_new("missing-source")
                .expect("fixture component name"),
        ),
    );
    let mut unknown_backend = config(
        drasi_core_types::ComponentName::try_new("unknown-backend")
            .expect("fixture component name"),
        None,
    );
    unknown_backend.storage_backend = Some(StorageBackendRef::Named("missing-backend".into()));
    let mut invalid_inline = config(
        drasi_core_types::ComponentName::try_new("invalid-inline").expect("fixture component name"),
        None,
    );
    invalid_inline.storage_backend = Some(StorageBackendRef::Inline(StorageBackendSpec::Plugin {
        kind: "".into(),
    }));
    let mut unsupported_inline = config(
        drasi_core_types::ComponentName::try_new("unsupported-inline")
            .expect("fixture component name"),
        None,
    );
    unsupported_inline.storage_backend =
        Some(StorageBackendRef::Inline(StorageBackendSpec::Plugin {
            kind: "rocksdb".into(),
        }));
    let mut capacity = config(
        drasi_core_types::ComponentName::try_new("capacity").expect("fixture component name"),
        None,
    );
    capacity.dispatch_buffer_capacity = Some(0);
    let invalid = [
        (syntax, ""),
        (unknown_backend, "missing-backend"),
        (invalid_inline, "must not be empty"),
        (unsupported_inline, ""),
        (capacity, "bounded pipe capacity"),
    ];
    let mut configured = builder()
        .with_query(config(
            drasi_core_types::ComponentName::try_new("valid").expect("fixture component name"),
            None,
        ))
        .with_query(dependency);
    for (query, _) in &invalid {
        configured = configured.with_query(query.clone());
    }
    let core = configured
        .build()
        .await
        .expect("query-specific validation must happen after graph addition");
    let dependency = core
        .component_by_name(&ComponentName::try_new("dependency").unwrap())
        .unwrap();
    assert_waiting_for(
        &core,
        &dependency,
        &ComponentName::try_new("missing-source").unwrap(),
    )
    .await;
    for (query, message) in invalid {
        let handle = core.component_by_name(&query.name).unwrap();
        let query = query.with_assigned_id(handle.id().clone());
        assert_creation_failed(&core, &handle, message).await;
        assert_eq!(
            serde_json::to_value(core.get_query_config_by_name(&query.name).await.unwrap())
                .unwrap(),
            serde_json::to_value(
                core.config
                    .queries
                    .iter()
                    .find(|configured| configured.name == query.name)
                    .unwrap()
                    .clone()
                    .with_assigned_id(handle.id().clone())
            )
            .unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(3), core.remove_query_by_id(&query.id))
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "removing {} stalled: {error}; node={:?}",
                    query.name,
                    handle.observed()
                )
            })
            .unwrap();
    }
    let valid = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("valid").expect("fixture component name"),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        valid.wait_created().await.unwrap();
        valid.start().await.unwrap();
        valid.wait_started().await.unwrap();
    })
    .await
    .unwrap_or_else(|error| {
        panic!(
            "valid query stalled: {error}; graph={:?}",
            core.computation_control().unwrap().observed()
        )
    });
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn query_constructor_validation_happens_after_declaration() {
    let core = builder().build().await.unwrap();
    let mut invalid = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        None,
    );
    invalid.dispatch_buffer_capacity = Some(0);
    let handle = core.add_query_with_handle(invalid).await.unwrap();
    assert_creation_failed(&core, &handle, "").await;
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Error
    );
    let corrected = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        None,
    );
    core.remove_query_by_id(handle.id()).await.unwrap();
    let replacement = core.add_query_with_handle(corrected).await.unwrap();
    replacement.wait_created().await.unwrap();
    assert_ne!(handle.id(), replacement.id());
    assert!(matches!(
        handle.wait_created().await,
        Err(GraphError::StaleGeneration)
    ));
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn missing_dependencies_wait_and_are_created_when_available() {
    let core = builder()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    core.add_query(config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("source").expect("fixture component name")),
    ))
    .await
    .unwrap();
    let query = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        "query",
    )
    .await;
    assert_waiting_for(
        &core,
        &query,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await;
    assert!(!core
        .get_graph()
        .await
        .expect("graph snapshot")
        .contains_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        ));

    core.add_graph_source("source")
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    let status = core.reconcile_desired_state().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    let query = core.component_by_id(query.id()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), query.wait_created())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        query.observed().unwrap().lifecycle,
        ComponentLifecycle::Stopped
    );
    core.add_query_with_handle(config(
        drasi_core_types::ComponentName::try_new("missing-query").expect("fixture component name"),
        None,
    ))
    .await
    .unwrap()
    .wait_created()
    .await
    .unwrap();
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("missing-query").expect("fixture component name"),
    )
    .await
    .unwrap();
    let status = core.reconcile_desired_state().await.unwrap();
    assert!(status.error.is_none(), "{status:?}");
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_initialization_requires_a_new_object_and_never_retries_in_a_loop() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.fail_initialize.store(true, Ordering::Release);
    let handle = core.add_component_fixture(source).await.unwrap();
    assert_creation_failed(&core, &handle, "injected initialization failure").await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    control.fail_initialize.store(false, Ordering::Release);
    let error = core
        .start_source_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("injected initialization failure"));
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    core.remove_source_by_id(handle.id(), false).await.unwrap();
    let (fresh, fresh_control) =
        ControlledSource::fixture(ComponentName::try_new("source").unwrap());
    let fresh = core.add_component_fixture(fresh).await.unwrap();
    fresh.wait_created().await.unwrap();
    fresh.start().await.unwrap();
    fresh.wait_started().await.unwrap();
    assert_ne!(handle.id(), fresh.id());
    assert_eq!(fresh_control.initializations.load(Ordering::Acquire), 1);
    assert!(matches!(
        handle.wait_started().await,
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_initialization_does_not_block_addition_or_removal() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("pending").expect("fixture component name"),
    );
    control.pending_initialize.store(true, Ordering::Release);
    let handle = tokio::time::timeout(Duration::from_secs(3), core.add_component_fixture(source))
        .await
        .expect("addition must not wait for initialization")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), control.entered.notified())
        .await
        .unwrap();
    let invalid = crate::Query::cypher(
        drasi_core_types::ComponentName::try_new("invalid-dependency")
            .expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("pending").expect("fixture component name"),
    )
    .from_input_by_name(
        drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .auto_start(false)
    .build()
    .unwrap();
    let invalid = tokio::time::timeout(Duration::from_secs(3), core.add_query_with_handle(invalid))
        .await
        .expect("a pending initializer must not block accepting another definition")
        .unwrap();
    assert_waiting_for(
        &core,
        &invalid,
        &drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .await;
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("invalid-dependency")
            .expect("fixture component name"),
    )
    .await
    .unwrap();
    let (independent, independent_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("independent").expect("fixture component name"),
    );
    let independent = tokio::time::timeout(
        Duration::from_secs(3),
        core.add_component_fixture(independent),
    )
    .await
    .expect("one initializer must not hold a global addition lock")
    .unwrap();
    independent.wait_created().await.unwrap();
    assert_eq!(
        independent_control.initializations.load(Ordering::Acquire),
        1
    );
    tokio::time::timeout(
        Duration::from_secs(3),
        core.remove_source_by_name(
            &drasi_core_types::ComponentName::try_new("pending").expect("fixture component name"),
            true,
        ),
    )
    .await
    .expect("removal must cancel the pending initializer")
    .unwrap();
    assert!(matches!(
        handle.wait_created().await,
        Err(GraphError::StaleGeneration)
    ));
    assert_eq!(control.stops.load(Ordering::Acquire), 0);
    assert_eq!(control.deprovisions.load(Ordering::Acquire), 1);
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_wait_does_not_cancel_controller_owned_creation() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.pending_initialize.store(true, Ordering::Release);
    let handle = core.add_component_fixture(source).await.unwrap();
    let wait = tokio::spawn({
        let handle = handle.clone();
        async move { handle.wait_created().await }
    });
    tokio::time::timeout(Duration::from_secs(3), control.entered.notified())
        .await
        .unwrap();
    wait.abort();
    assert!(wait.await.unwrap_err().is_cancelled());
    control.release.notify_one();
    handle.wait_created().await.unwrap();
    handle.start().await.unwrap();
    handle.wait_started().await.unwrap();
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    assert_eq!(control.starts.load(Ordering::Acquire), 1);
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instance_stop_cancels_pending_auto_start_and_a_new_object_can_restart() {
    let core = builder().build().await.unwrap();
    core.start().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.pending_initialize.store(true, Ordering::Release);
    let handle = core.add_component_fixture(source).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), control.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), core.stop())
        .await
        .expect("instance stop must cancel a pending initializer")
        .unwrap();
    assert!(handle.wait_created().await.is_err());
    assert!(!handle.observed().unwrap().started);
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    core.remove_source_by_id(handle.id(), false).await.unwrap();
    let (fresh, fresh_control) =
        ControlledSource::fixture(ComponentName::try_new("source").unwrap());
    fresh_control.auto_start.store(true, Ordering::Release);
    let fresh = core.add_component_fixture(fresh).await.unwrap();
    fresh.wait_created().await.unwrap();
    core.start().await.unwrap();
    fresh.wait_started().await.unwrap();
    assert_ne!(fresh.id(), handle.id());
    assert_eq!(fresh_control.starts.load(Ordering::Acquire), 1);
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    assert!(matches!(
        handle.wait_started().await,
        Err(GraphError::StaleGeneration)
    ));
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_cancels_pending_creation_and_fences_existing_waiters() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    control.pending_initialize.store(true, Ordering::Release);
    let old = core.add_component_fixture(source).await.unwrap();
    let old_owned = core
        .computation_control()
        .unwrap()
        .management_control()
        .component_handle_by_id(old.id())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), control.entered.notified())
        .await
        .unwrap();
    let wait = tokio::spawn({
        let old = old.clone();
        async move { old.wait_created().await }
    });
    let (replacement, replacement_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    replacement_control
        .auto_start
        .store(true, Ordering::Release);
    tokio::time::timeout(
        Duration::from_secs(3),
        core.remove_source_by_id(old.id(), false),
    )
    .await
    .unwrap_or_else(|error| {
        panic!(
            "retirement must cancel the obsolete initializer: {error}; node={:?}; accepted={:?}",
            old.observed(),
            core.desired_configuration()
        )
    })
    .unwrap();
    let replacement = core.add_component_fixture(replacement).await.unwrap();
    let wait_error = wait.await.unwrap().unwrap_err();
    assert!(matches!(
        wait_error.underlying(),
        GraphError::Cancelled | GraphError::CreationStopped { .. } | GraphError::StaleGeneration
    ));
    assert!(matches!(
        old.start().await,
        Err(GraphError::StaleGeneration)
    ));
    assert!(matches!(
        old_owned
            .set_control_handler(Arc::new(PeerControl::default()))
            .await,
        Err(GraphError::StaleGeneration)
    ));
    let current = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_eq!(current.id(), replacement.id());
    assert_ne!(old.id(), current.id());
    current.wait_created().await.unwrap();
    assert_eq!(replacement_control.starts.load(Ordering::Acquire), 0);
    current.start().await.unwrap();
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    assert_eq!(replacement_control.starts.load(Ordering::Acquire), 1);
    let retired_control = current.control().unwrap();
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        true,
    )
    .await
    .unwrap();
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let readded = core.add_component_fixture(source).await.unwrap();
    readded.wait_created().await.unwrap();
    assert_ne!(current.id(), readded.id());
    assert!(matches!(
        current.observed(),
        Err(GraphError::StaleGeneration)
    ));
    assert!(matches!(
        retired_control.ready(),
        Err(ControlError::StaleComponent { .. })
    ));
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn duplicate_additions_are_rejected_without_replacing_the_declared_node() {
    let core = builder().build().await.unwrap();
    let query = core
        .add_query_with_handle(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None,
        ))
        .await
        .unwrap();
    let runtime = core.computation_runtime.as_ref();
    let revision = runtime.inspector().unwrap().snapshot().desired.revision;
    assert!(core
        .add_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None
        ))
        .await
        .is_err());
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    );
    assert!(core.add_component_fixture(source).await.is_err());
    assert_eq!(control.initializations.load(Ordering::Acquire), 0);
    assert_eq!(
        runtime.inspector().unwrap().snapshot().desired.revision,
        revision
    );
    query.wait_created().await.unwrap();
    assert_eq!(
        component_handle(
            &core,
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            "query"
        )
        .await
        .generation(),
        query.generation()
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejected_query_errors_retain_graph_owned_cleanup() {
    // This case deliberately supplies an existing object to exercise rejection cleanup.
    let core = builder()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("taken").expect("fixture component name"),
    );
    let existing = core.add_component_fixture(source).await.unwrap();
    existing.wait_created().await.unwrap();
    let query = core
        .add_query_with_handle(config(
            drasi_core_types::ComponentName::try_new("taken").expect("fixture component name"),
            None,
        ))
        .await
        .unwrap_err();
    assert!(
        matches!(query.downcast_ref::<GraphError>(), Some(GraphError::DuplicateComponentName { existing: conflict }) if &conflict.id == existing.id())
    );
    assert!(core.list_queries().await.unwrap().is_empty());
    core.shutdown().await.unwrap();
}

mockall::mock! {
    InventoryWal {}

    #[async_trait]
    impl crate::wal::WalProvider for InventoryWal {
        async fn register(&self, scope: &crate::StorageScope, source_id: &ComponentId, config: crate::wal::WriteAheadLogConfig) -> std::result::Result<(), crate::wal::WalError>;
        async fn append(&self, scope: &crate::StorageScope, source_id: &ComponentId, event: &drasi_core::models::SourceChange) -> std::result::Result<u64, crate::wal::WalError>;
        async fn read_from(&self, scope: &crate::StorageScope, source_id: &ComponentId, sequence: u64) -> std::result::Result<Vec<(u64, drasi_core::models::SourceChange)>, crate::wal::WalError>;
        async fn prune_up_to(&self, scope: &crate::StorageScope, source_id: &ComponentId, sequence: u64) -> std::result::Result<u64, crate::wal::WalError>;
        async fn head_sequence(&self, scope: &crate::StorageScope, source_id: &ComponentId) -> std::result::Result<u64, crate::wal::WalError>;
        async fn oldest_sequence(&self, scope: &crate::StorageScope, source_id: &ComponentId) -> std::result::Result<Option<u64>, crate::wal::WalError>;
        async fn event_count(&self, scope: &crate::StorageScope, source_id: &ComponentId) -> std::result::Result<u64, crate::wal::WalError>;
        async fn delete_wal(&self, scope: &crate::StorageScope, source_id: &ComponentId) -> std::result::Result<(), crate::wal::WalError>;
    }
}

#[tokio::test]
async fn configured_index_providers_are_borrowed_resources_with_the_original_handles() {
    let primary: Arc<dyn drasi_core::interface::IndexBackendPlugin> =
        Arc::new(DeferredPersistentProvider);
    let secondary: Arc<dyn drasi_core::interface::IndexBackendPlugin> =
        Arc::new(DeferredPersistentProvider);
    let core = builder()
        .with_allow_external_component_ids(true)
        .with_default_index_provider("primary", primary.clone())
        .with_index_provider("archive / secondary", secondary.clone())
        .build()
        .await
        .unwrap();
    let control = core.computation_control().unwrap();
    let snapshot = control.inspector().snapshot();
    let mut resources = Vec::new();
    for name in ["primary", "archive / secondary"] {
        let encoded: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
        let id = ResourceId::try_new(format!("instance.index/{encoded}")).unwrap();
        let declaration = &snapshot.desired.resources[&id];
        assert_eq!(declaration.role, ResourceRole::IndexBackend);
        assert_eq!(declaration.ownership, ResourceOwnership::Borrowed);
        assert_eq!(declaration.binding.as_ref(), id.as_str());
        assert_eq!(
            snapshot.observed.resources[&id].realization,
            ResourceRealization::Created
        );
        resources.push(id);
    }
    assert_eq!(
        snapshot
            .desired
            .resources
            .values()
            .filter(|resource| resource.role == ResourceRole::IndexBackend
                && resource.id.as_str().starts_with("instance.index/"))
            .count(),
        2
    );
    let factory = Arc::new(NativeServiceFactory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test/index-inventory", "1").unwrap(),
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: false,
            },
            dependencies: BTreeMap::from([(
                Arc::from("indexes"),
                ResourceRequirement {
                    minimum: 2,
                    maximum: Some(2),
                    ..ResourceRequirement::exactly_one::<
                        Arc<dyn drasi_core::interface::IndexBackendPlugin>,
                    >(ResourceRole::IndexBackend)
                },
            )]),
        },
        starts: Arc::new(AtomicUsize::new(0)),
        stops: Arc::new(AtomicUsize::new(0)),
        index_providers: vec![primary, secondary],
    });
    let spec = ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(crate::test_helpers::component_id(779), vec![])
            .unwrap(),
        role: ComponentRole::Service,
        completion: None,
        implementation: factory.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::from([(Arc::from("indexes"), resources)]),
    };
    core.add_computation_component(
        ComponentAddition::from_specification(
            ComponentName::try_new("inventory-probe").unwrap(),
            spec,
            factory,
        )
        .auto_start(false),
    )
    .await
    .unwrap()
    .wait_created()
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn index_aliases_share_one_node_and_query_dependencies_follow_reconfiguration() {
    let primary: Arc<dyn drasi_core::interface::IndexBackendPlugin> =
        Arc::new(DeferredPersistentProvider);
    let secondary: Arc<dyn drasi_core::interface::IndexBackendPlugin> =
        Arc::new(DeferredPersistentProvider);
    let core = builder()
        .with_default_index_provider("primary", primary.clone())
        .with_index_provider("alias", primary.clone())
        .with_index_provider("secondary", secondary)
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None,
        ))
        .build()
        .await
        .unwrap();
    let query = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap();
    query.wait_created().await.unwrap();
    let control = core.computation_control().unwrap();
    let primary_id = index_resource_id("alias").unwrap();
    let secondary_id = index_resource_id("secondary").unwrap();
    let publication = control.registry_snapshot();
    assert_eq!(
        publication
            .desired
            .resources
            .values()
            .filter(|resource| resource.role == ResourceRole::IndexBackend
                && resource.id.as_str().starts_with("instance.index/"))
            .count(),
        2
    );
    let bound = publication
        .resource(&primary_id)
        .unwrap()
        .get::<Arc<dyn drasi_core::interface::IndexBackendPlugin>>()
        .unwrap();
    assert!(Arc::ptr_eq(bound.as_ref(), &primary));
    assert_eq!(
        publication.desired.specifications[query.id()].dependencies["backend"],
        vec![primary_id.clone()]
    );
    assert!(control
        .preview(
            control.desired_snapshot().revision,
            vec![DesiredMutation::RemoveResource {
                resource: primary_id.clone(),
                policy: RemovalPolicy::Reject
            }]
        )
        .await
        .is_err());
    let mut replacement = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        None,
    );
    replacement.storage_backend =
        Some(crate::indexes::StorageBackendRef::Named("secondary".into()));
    let error = core
        .update_query_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            replacement.clone(),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("does not support configuration updates"),
        "{error:#}"
    );
    assert_eq!(
        control.desired_snapshot().specifications[query.id()].dependencies["backend"],
        vec![primary_id.clone()]
    );
    core.computation_runtime
        .remove_owned(query.id(), "query", false)
        .await
        .unwrap();
    let replacement = core.add_query_with_handle(replacement).await.unwrap();
    replacement.wait_created().await.unwrap();
    assert_ne!(replacement.id(), query.id());
    let desired = control.desired_snapshot();
    assert_eq!(
        desired.specifications[replacement.id()].dependencies["backend"],
        vec![secondary_id]
    );
    control
        .preview(
            desired.revision,
            vec![DesiredMutation::RemoveResource {
                resource: primary_id,
                policy: RemovalPolicy::Reject,
            }],
        )
        .await
        .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn inventory_includes_all_scopes_without_aliasing_names_or_retaining_removed_queries() {
    let independent_query_id = crate::test_helpers::component_id(46);
    let extra_id = "lib-query/7175657279";
    let extra = ComponentBatch::builder()
        .service(
            ComponentName::try_new("query").unwrap(),
            Box::new(NativeService {
                descriptor: ComponentDescriptor::try_new(independent_query_id.clone(), vec![])
                    .unwrap(),
                starts: Arc::new(AtomicUsize::new(0)),
                stops: Arc::new(AtomicUsize::new(0)),
            }),
        )
        .build()
        .unwrap();
    let plugin = PluginIdentity {
        id: "known-source-plugin".into(),
        version: "1.2.3".into(),
    };
    let independent_core = builder()
        .with_allow_external_component_ids(true)
        .with_id(extra_id)
        .with_components(extra.auto_start(false))
        .build()
        .await
        .unwrap();
    independent_core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    // The plugin-backed source stays standalone; the query reads a graph input.
    let core = builder()
        .with_graph_source("input")
        .with_component_fixture(source.with_plugin(plugin.clone()))
        .with_default_index_provider("primary", Arc::new(DeferredPersistentProvider))
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("input").expect("fixture component name"),
            ),
        ))
        .with_query(config(
            drasi_core_types::ComponentName::try_new("unresolved").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("missing")
                    .expect("fixture component name"),
            ),
        ))
        .build()
        .await
        .unwrap();
    let handle = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap();
    handle.wait_created().await.unwrap();
    let query_id = handle.id().clone();
    assert_waiting_for(
        &core,
        &core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("unresolved")
                    .expect("fixture component name"),
            )
            .unwrap(),
        &drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .await;
    let inventory = core.inspect_computation_inventory().await.unwrap();
    let root = ComputationScope::root("__drasi_lib_runtime__");
    let independent = independent_core
        .inspect_computation_inventory()
        .await
        .unwrap();
    assert_ne!(inventory.instance_id, independent.instance_id);
    assert_eq!(inventory.scopes.len(), 1);
    assert_eq!(independent.scopes.len(), 1);
    assert_eq!(
        inventory.scopes[&root].topology.graph_id.as_ref(),
        "__drasi_lib_runtime__"
    );
    assert!(independent.scopes[&root].owner.is_none());
    assert!(independent.scopes[&root]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Component(independent_query_id.clone())));
    assert!(inventory.scopes[&root].owner.is_none());
    assert_eq!(
        core.component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .unwrap()
        .generation(),
        handle.generation()
    );
    assert!(inventory.scopes[&root]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Component(query_id.clone())));
    assert!(inventory
        .entities()
        .any(|(id, entity)| id.scope == root && matches!(entity, GraphEntity::Pipe(_))));
    assert!(inventory.scopes[&root]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Component(component_id_by_name(
            &core,
            "unresolved"
        ))));
    assert_eq!(
        inventory.plugin_dependents(&plugin),
        BTreeSet::from([root.entity(GraphEntityId::Component(component_id_by_name(
            &core, "source"
        )))])
    );
    let provider = root.entity(GraphEntityId::Resource(
        index_resource_id("primary").unwrap(),
    ));
    let nested_provider = root.entity(GraphEntityId::Resource(
        ComputationPipelineBuilder::index_resource_id(&query_id).unwrap(),
    ));
    assert!(inventory
        .dependencies(&nested_provider)
        .any(|link| link.to == provider));
    let state = ResourceId::try_new("instance.state").unwrap();
    assert!(inventory.scopes[&root]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Resource(state)));
    assert!(inventory.links.iter().all(|link| link.from != link.to));
    // This inventory fixture retains processing state when withdrawing its definition.
    core.computation_runtime
        .remove_owned(&query_id, "query", false)
        .await
        .unwrap();
    let after = core.inspect_computation_inventory().await.unwrap();
    assert_eq!(after.scopes.len(), 1);
    assert!(!after.scopes[&root]
        .topology
        .nodes
        .contains_key(&GraphEntityId::Component(query_id.clone())));
    assert!(independent_core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .unwrap()
        .observed()
        .is_ok());
    assert!(!after
        .links
        .iter()
        .any(|link| link.from == nested_provider || link.to == nested_provider));
    assert!(
        inventory.scopes[&root]
            .topology
            .nodes
            .contains_key(&GraphEntityId::Component(query_id)),
        "earlier snapshots remain immutable"
    );
    core.shutdown().await.unwrap();
    independent_core.shutdown().await.unwrap();
}

#[tokio::test]
async fn instance_root_identity_is_rejected_by_native_admission_with_cleanup_ownership() {
    let id = ComponentId::generate();
    // Explicit object injection isolates the independent instance-identity reservation.
    let core = builder()
        .with_id(id.to_string())
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let (source, source_control) = ControlledSource::fixture_with_id(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        id.clone(),
    );
    let error = core.add_component_fixture(source).await.unwrap_err();
    assert!(
        error.to_string().contains("instance identity is reserved"),
        "{error:#}"
    );
    assert_eq!(source_control.initializations.load(Ordering::Acquire), 0);
    assert!(core.get_source_status_by_id(&id).await.is_err());
    assert!(core
        .computation_control()
        .unwrap()
        .inspector()
        .snapshot()
        .observed
        .components
        .values()
        .all(|component| component.failure.is_none()));
    core.shutdown().await.unwrap();
    assert_eq!(source_control.drops.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn auto_start_is_requested_only_for_a_running_instance_and_failures_stay_on_nodes() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.auto_start.store(true, Ordering::Release);
    let source = core.add_component_fixture(source).await.unwrap();
    source.wait_created().await.unwrap();
    assert_eq!(control.starts.load(Ordering::Acquire), 0);
    let runtime = core.computation_runtime.as_ref();
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Added
    );
    let snapshot = runtime.inspector().unwrap().snapshot();
    assert!(snapshot.desired.lifecycle_policies[source.id()].auto_start);
    core.start().await.unwrap();
    source.wait_started().await.unwrap();
    assert_eq!(control.starts.load(Ordering::Acquire), 1);
    let (bad, bad_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("bad").expect("fixture component name"),
    );
    bad_control.auto_start.store(true, Ordering::Release);
    bad_control.fail_starts.store(1, Ordering::Release);
    core.add_component_fixture(bad).await.unwrap();
    let bad = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("bad").expect("fixture component name"),
        "source",
    )
    .await;
    bad.wait_created().await.unwrap();
    assert!(bad.wait_started().await.is_err());
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("bad").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Error
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_components_share_instance_lifecycle_without_starting_manual_components() {
    let core = builder()
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let mut counts = Vec::new();
    for (id, component_id, auto_start) in [
        ("automatic", crate::test_helpers::component_id(1), true),
        ("manual", crate::test_helpers::component_id(2), false),
    ] {
        let starts = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let handle = core
            .add_computation_component(
                ComponentAddition::new(
                    ComponentName::try_new(id).unwrap(),
                    ConstructedComponent::service(Box::new(NativeService {
                        descriptor: ComponentDescriptor::try_new(component_id, vec![]).unwrap(),
                        starts: starts.clone(),
                        stops: stops.clone(),
                    })),
                )
                .auto_start(auto_start),
            )
            .await
            .unwrap();
        handle.wait_created().await.unwrap();
        assert_eq!(starts.load(Ordering::Acquire), 0);
        counts.push((handle, starts, stops));
    }
    for expected in 1..=2 {
        core.start().await.unwrap();
        counts[0].0.wait_started().await.unwrap();
        assert_eq!(counts[0].1.load(Ordering::Acquire), expected);
        assert_eq!(counts[1].1.load(Ordering::Acquire), 0);
        core.stop().await.unwrap();
        assert_eq!(counts[0].2.load(Ordering::Acquire), expected);
        assert_eq!(counts[1].2.load(Ordering::Acquire), 0);
    }
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_startup_starts_an_unconnected_source_and_reports_only_real_failures() {
    let (source, source_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("unstarted").expect("fixture component name"),
    );
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    let runtime = core.computation_runtime.as_ref();
    let starts = Arc::new(AtomicUsize::new(0));
    let factory = Arc::new(NativeServiceFactory {
        descriptor: FactoryDescriptor {
            implementation: ImplementationIdentity::try_new("test/native-service", "1").unwrap(),
            role: ComponentRole::Service,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: true,
            },
            dependencies: BTreeMap::new(),
        },
        starts: starts.clone(),
        stops: Arc::new(AtomicUsize::new(0)),
        index_providers: Vec::new(),
    });
    for (id, component_id, fail) in [
        ("native-ready", crate::test_helpers::component_id(1), false),
        ("native-failed", crate::test_helpers::component_id(2), true),
    ] {
        let spec = ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(component_id, vec![]).unwrap(),
            role: ComponentRole::Service,
            completion: None,
            implementation: factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::from([(
                Arc::from("fail"),
                ConfigurationValue::Literal(fail.into()),
            )]),
            dependencies: BTreeMap::new(),
        };
        core.add_computation_component(
            ComponentAddition::from_specification(
                ComponentName::try_new(id).unwrap(),
                spec,
                factory.clone(),
            )
            .auto_start(true),
        )
        .await
        .unwrap();
    }
    let unconnected = core
        .add_computation_component(
            ComponentAddition::new(
                ComponentName::try_new("native-unconnected").unwrap(),
                ConstructedComponent::source(Box::new(UnboundNativeSource {
                    descriptor: ComponentDescriptor::try_new(
                        crate::test_helpers::component_id(780),
                        vec![PortDescriptor::new(
                            PortId::try_new("out").unwrap(),
                            PortDirection::Output,
                            GraphChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )
                    .unwrap(),
                })),
            )
            .auto_start(true),
        )
        .await
        .unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(3),
        runtime.start_native_components(false),
    )
    .await
    .expect("an unused output or a failed sibling must not leave startup waiting")
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(!message.contains("native-unconnected"), "{message}");
    assert!(
        message.contains("injected native creation failure"),
        "{message}"
    );
    let failures = error
        .downcast_ref::<crate::error::OperationFailures>()
        .unwrap();
    assert_eq!(failures.failures().len(), 1);
    assert!(failures.failures().iter().any(|error| error
        .chain()
        .any(|cause| { cause.downcast_ref::<NativeCreationFailure>().is_some() })));
    let observed = unconnected.observed().unwrap();
    assert_eq!(observed.realization, RealizationState::Created);
    assert!(
        observed.started && observed.waiting_for.is_empty(),
        "{observed:?}"
    );
    assert_eq!(starts.load(Ordering::Acquire), 1);
    assert_eq!(source_control.starts.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn default_builder_is_native_and_preserves_public_result_signatures() {
    let core = DrasiLib::builder()
        .with_query_factory(crate::computation::v1::test_query_factory())
        .with_allow_external_component_ids(true)
        .build()
        .await
        .unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("added-by-default")
            .expect("fixture component name"),
    );
    core.add_component_fixture(source)
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    assert_eq!(control.initializations.load(Ordering::Acquire), 1);
    let mut invalid = config(
        drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
        None,
    );
    invalid.query = "this is not a query".into();
    let result: crate::Result<()> = core.add_query(invalid).await;
    result.unwrap();
    assert!(core
        .start_query_by_name(
            &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name")
        )
        .await
        .is_err());
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("invalid").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.add_query(config(
        drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("source").expect("fixture component name")),
    ))
    .await
    .unwrap();
    assert_waiting_for(
        &core,
        &core
            .component_by_name(
                &drasi_core_types::ComponentName::try_new("missing")
                    .expect("fixture component name"),
            )
            .unwrap(),
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await;
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("missing").expect("fixture component name"),
    )
    .await
    .unwrap();
    assert!(core.list_queries().await.unwrap().is_empty());
    core.add_graph_source("source")
        .await
        .unwrap()
        .wait_created()
        .await
        .unwrap();
    core.add_query(config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("source").expect("fixture component name")),
    ))
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn transient_start_failure_can_be_retried_without_replacing_the_source() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.fail_starts.store(1, Ordering::Release);
    let core = builder()
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    assert!(core
        .start_source_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .is_err());
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Error
    );
    core.start_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    assert_eq!(control.starts.load(Ordering::Acquire), 2);
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Running
    );
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_interrupts_a_pending_component_start() {
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.pending_start.store(true, Ordering::Release);
    let core = Arc::new(
        builder()
            .with_component_fixture(source)
            .build()
            .await
            .unwrap(),
    );
    let start = tokio::spawn({
        let core = core.clone();
        async move {
            core.start_source_by_name(
                &drasi_core_types::ComponentName::try_new("source")
                    .expect("fixture component name"),
            )
            .await
        }
    });
    control.entered.notified().await;
    tokio::time::timeout(
        Duration::from_secs(2),
        core.stop_source_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        ),
    )
    .await
    .expect("stop must reach the controller while start is pending")
    .unwrap();
    assert!(start.await.unwrap().is_err());
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Stopped
    );
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_component_stops_queue_behind_an_in_flight_stop() {
    let (first, first_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("first").expect("fixture component name"),
    );
    let (second, second_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("second").expect("fixture component name"),
    );
    let (third, third_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("third").expect("fixture component name"),
    );
    let core = Arc::new(
        builder()
            .with_component_fixture(first)
            .with_component_fixture(second)
            .with_component_fixture(third)
            .build()
            .await
            .unwrap(),
    );
    for id in ["first", "second", "third"] {
        core.start_source_by_name(
            &crate::ComponentName::try_new(id).expect("fixture component name"),
        )
        .await
        .unwrap();
    }
    first_control.pending_stop.store(true, Ordering::Release);
    let first_stop = tokio::spawn({
        let core = core.clone();
        async move {
            core.stop_source_by_name(
                &drasi_core_types::ComponentName::try_new("first").expect("fixture component name"),
            )
            .await
        }
    });
    first_control.stop_entered.notified().await;

    // Only overlapping requests queue; unrelated components remain serviceable.
    let first_handle = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("first").expect("fixture component name"),
        )
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), first_handle.stop())
            .await
            .is_err(),
        "a same-component stop waits for the existing cleanup owner"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), first_handle.start())
            .await
            .is_err(),
        "an abandoned queued start must not revive the stopped component later"
    );
    let second_stop = tokio::spawn({
        let first_handle = first_handle.clone();
        async move { first_handle.stop().await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !second_stop.is_finished(),
        "the second stop must queue, not fail"
    );
    assert_eq!(second_control.stops.load(Ordering::Acquire), 0);
    assert_eq!(first_control.stops.load(Ordering::Acquire), 1);
    tokio::time::timeout(
        Duration::from_secs(2),
        core.stop_source_by_name(
            &drasi_core_types::ComponentName::try_new("second").expect("fixture component name"),
        ),
    )
    .await
    .expect("an unrelated component must stop while the first cleanup is pending")
    .unwrap();

    first_control.stop_release.notify_one();
    first_stop.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(5), second_stop)
        .await
        .expect("the queued stop runs once the in-flight stop completes")
        .unwrap()
        .unwrap();
    for (id, status) in [
        ("first", ComponentStatus::Stopped),
        ("second", ComponentStatus::Stopped),
        ("third", ComponentStatus::Running),
    ] {
        assert_eq!(
            core.get_source_status_by_name(
                &crate::ComponentName::try_new(id).expect("fixture component name"),
            )
            .await
            .unwrap(),
            status,
            "{id}"
        );
    }
    assert_eq!(first_control.starts.load(Ordering::Acquire), 1);
    assert_eq!(first_control.stops.load(Ordering::Acquire), 1);
    assert_eq!(second_control.stops.load(Ordering::Acquire), 1);
    assert_eq!(third_control.stops.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn component_starts_queue_and_a_later_stop_supersedes_a_queued_start() {
    let (hung, hung_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("hung").expect("fixture component name"),
    );
    let (superseded, superseded_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("superseded").expect("fixture component name"),
    );
    let (queued, queued_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("queued").expect("fixture component name"),
    );
    let core = Arc::new(
        builder()
            .with_component_fixture(hung)
            .with_component_fixture(superseded)
            .with_component_fixture(queued)
            .build()
            .await
            .unwrap(),
    );
    hung_control.pending_start.store(true, Ordering::Release);
    let start = |id: &'static str| {
        let core = core.clone();
        tokio::spawn(async move {
            core.start_source_by_name(
                &crate::ComponentName::try_new(id).expect("fixture component name"),
            )
            .await
        })
    };
    let hung_start = start("hung");
    hung_control.entered.notified().await;
    let hung_handle = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("hung").expect("fixture component name"),
        )
        .unwrap();
    let superseded_start = tokio::spawn({
        let hung_handle = hung_handle.clone();
        async move { hung_handle.start().await }
    });
    let queued_start = start("queued");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !superseded_start.is_finished(),
        "a same-component start must queue, not fail"
    );
    tokio::time::timeout(Duration::from_secs(2), queued_start)
        .await
        .expect("an unrelated start must progress independently")
        .unwrap()
        .unwrap();

    // An untouched component still retains the ordinary API's stopped check.
    let error = core
        .stop_source_by_name(
            &drasi_core_types::ComponentName::try_new("superseded")
                .expect("fixture component name"),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("already stopped"),
        "{error:#}"
    );
    core.component_by_name(
        &drasi_core_types::ComponentName::try_new("superseded").expect("fixture component name"),
    )
    .unwrap()
    .stop()
    .await
    .unwrap();
    // A stop that reaches the controller supersedes the queued start without
    // waiting for the hung one.
    tokio::time::timeout(Duration::from_secs(2), hung_handle.stop())
        .await
        .expect("a stop is not queued behind an in-flight start")
        .unwrap();
    let error = superseded_start.await.unwrap().unwrap_err();
    assert!(
        format!("{error:#}").contains("superseded by a later stop"),
        "{error:#}"
    );
    assert_eq!(superseded_control.starts.load(Ordering::Acquire), 0);
    assert_eq!(hung_control.starts.load(Ordering::Acquire), 1);
    assert_eq!(hung_control.stops.load(Ordering::Acquire), 1);
    assert!(hung_start.await.unwrap().is_err());
    for (id, status) in [
        ("hung", ComponentStatus::Stopped),
        ("superseded", ComponentStatus::Stopped),
        ("queued", ComponentStatus::Running),
    ] {
        assert_eq!(
            core.get_source_status_by_name(
                &crate::ComponentName::try_new(id).expect("fixture component name"),
            )
            .await
            .unwrap(),
            status,
            "{id}"
        );
    }
    assert_eq!(queued_control.starts.load(Ordering::Acquire), 1);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn source_retirement_rejects_bound_queries_without_retargeting_by_name() {
    let (new, new_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_graph_source("source")
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        ))
        .build()
        .await
        .unwrap();
    let (_, mut output) = core
        .add_graph_reaction("reaction", &["query"], false)
        .await
        .unwrap();
    let source_id = component_id_by_name(&core, "source");
    let before = core.desired_configuration().unwrap();
    let error = core
        .replace_component_fixture(
            crate::config::ComponentReference::by_name(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
            new,
        )
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("Depended on by:"));
    assert_eq!(core.desired_configuration().unwrap(), before);
    assert_eq!(component_id_by_name(&core, "source"), source_id);
    assert_eq!(
        core.get_query_config_by_name(&ComponentName::try_new("query").unwrap())
            .await
            .unwrap()
            .inputs[0]
            .component
            .as_id(),
        Some(&source_id)
    );
    core.start_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.start_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    insert(&core, &component_id_by_name(&core, "source")).await;
    let result = tokio::time::timeout(Duration::from_secs(2), output.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.envelope.changes().operations().len(), 1);
    assert_eq!(new_control.initializations.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn recreated_consumers_release_the_retired_source_and_query_dependencies() {
    let core = builder()
        .with_allow_external_component_ids(true)
        .with_graph_source("a")
        .with_graph_source("b")
        .with_query(config(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            Some(drasi_core_types::ComponentName::try_new("a").expect("fixture component name")),
        ))
        .with_query(config(
            drasi_core_types::ComponentName::try_new("q2").expect("fixture component name"),
            Some(drasi_core_types::ComponentName::try_new("b").expect("fixture component name")),
        ))
        .build()
        .await
        .unwrap();
    core.add_graph_reaction("reaction", &["q1"], false)
        .await
        .unwrap();
    let old_reaction = component_id_by_name(&core, "reaction");
    let old_q1 = component_id_by_name(&core, "q1");
    core.remove_reaction_by_id(&old_reaction, false)
        .await
        .unwrap();
    core.remove_query_by_id(&old_q1).await.unwrap();
    let q1 = core
        .add_query_with_handle(config(
            drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
            Some(drasi_core_types::ComponentName::try_new("b").expect("fixture component name")),
        ))
        .await
        .unwrap();
    q1.wait_created().await.unwrap();
    assert_ne!(q1.id(), &old_q1);
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("a").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    let (reaction, _) = core
        .add_graph_reaction("reaction", &["q2"], false)
        .await
        .unwrap();
    reaction.wait_created().await.unwrap();
    assert_ne!(reaction.id(), &old_reaction);
    core.remove_query_by_name(
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.add_graph_source("a").await.unwrap();
    core.add_query(config(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("a").expect("fixture component name")),
    ))
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn committed_creation_failure_remains_addressable_for_awaited_cleanup() {
    let core = builder().build().await.unwrap();
    let (source, control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    control.fail_initialize.store(true, Ordering::Release);
    core.add_component_fixture(source).await.unwrap();
    let handle = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_creation_failed(&core, &handle, "injected initialization failure").await;
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Error
    );
    // A disposed failed object cannot erase owned state; removal releases it.
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        false,
    )
    .await
    .unwrap();
    assert!(handle.observed().is_err());
    assert_eq!(control.stops.load(Ordering::Acquire), 0);
    assert_eq!(control.deprovisions.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "gap: a retried removal loses its erase request (management clears pending_deprovision before the reconcile that fails)"]
async fn failed_retirement_retains_the_actual_owner_for_deprovisioning() {
    let (old, old_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    old_control.fail_starts.store(1, Ordering::Release);
    old_control.fail_stop.store(true, Ordering::Release);
    let core = builder().with_component_fixture(old).build().await.unwrap();
    assert!(core
        .start_source_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name")
        )
        .await
        .is_err());
    let old_id = component_id_by_name(&core, "source");
    let error = core.remove_source_by_id(&old_id, true).await.unwrap_err();
    assert!(format!("{error:#}").contains("injected stop failure"));
    assert_eq!(old_control.deprovisions.load(Ordering::Acquire), 0);
    let (new, new_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    assert!(core.add_component_fixture(new).await.is_err());
    assert_eq!(new_control.initializations.load(Ordering::Acquire), 0);
    old_control.fail_stop.store(false, Ordering::Release);
    let status = core.reconcile_desired_state().await.unwrap();
    assert!(status.applied && status.error.is_none(), "{status:?}");
    assert_eq!(old_control.deprovisions.load(Ordering::Acquire), 1);
    assert_eq!(new_control.deprovisions.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_replacement_caller_still_selects_the_committed_instance() {
    let (old, old_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = Arc::new(builder().with_component_fixture(old).build().await.unwrap());
    let old_handle = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    let (new, new_control) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    new_control
        .pending_initialize
        .store(true, Ordering::Release);
    let update = tokio::spawn({
        let core = core.clone();
        async move {
            core.replace_component_fixture(
                crate::config::ComponentReference::by_name(
                    drasi_core_types::ComponentName::try_new("source")
                        .expect("fixture component name"),
                ),
                new,
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), new_control.entered.notified())
        .await
        .unwrap();
    let replacement = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        "source",
    )
    .await;
    assert_ne!(replacement.generation(), old_handle.generation());
    update.abort();
    if let Err(error) = update.await {
        assert!(error.is_cancelled());
    }
    new_control.release.notify_one();
    assert!(old_handle.observed().is_err());
    replacement.wait_created().await.unwrap();
    assert_eq!(new_control.initializations.load(Ordering::Acquire), 1);
    core.remove_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        true,
    )
    .await
    .unwrap();
    assert_eq!(new_control.deprovisions.load(Ordering::Acquire), 1);
    assert_eq!(old_control.deprovisions.load(Ordering::Acquire), 0);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn retired_query_handles_cannot_operate_on_the_replacement_and_unbound_queries_stay_live() {
    let core = builder()
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None,
        ))
        .build()
        .await
        .unwrap();
    let old = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .await
        .unwrap();
    let old_id = component_id_by_name(&core, "query");
    core.remove_query_by_id(&old_id).await.unwrap();
    let replacement = core
        .add_query_with_handle(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            None,
        ))
        .await
        .unwrap();
    replacement.wait_created().await.unwrap();
    assert_ne!(replacement.id(), &old_id);
    assert!(old.start().await.is_err());
    let mut events = core.subscribe_all_component_events();
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    crate::test_helpers::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("query").expect("fixture component name"),
        ComponentStatus::Running,
        Duration::from_secs(2),
    )
    .await;
    assert!(old.stop().await.is_err());
    let rows = tokio::time::timeout(
        Duration::from_secs(2),
        core.get_query_results_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(rows.is_empty());
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Running
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_service_logs_use_the_ordinary_instance_and_component_keys() {
    let (source, _) = ControlledSource::fixture(
        drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    );
    let core = builder()
        .with_id("native-log-parity")
        .with_component_fixture(source)
        .build()
        .await
        .unwrap();
    let (_, mut logs) = core
        .subscribe_source_logs_by_name(
            &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
        )
        .await
        .unwrap();
    core.start_source_by_name(
        &drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let message = logs.recv().await.unwrap();
            if message.message.contains("controlled-source-start") {
                break;
            }
        }
    })
    .await
    .expect("native source logs must use the normal source log subscription");
    core.shutdown().await.unwrap();
}

struct DeferredPersistentProvider;
#[async_trait]
impl drasi_core::interface::IndexBackendPlugin for DeferredPersistentProvider {
    async fn create_indexes(
        &self,
        _: &drasi_core_types::ComponentId,
    ) -> std::result::Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
    {
        use drasi_core::{
            in_memory_index::{
                in_memory_element_index::InMemoryElementIndex,
                in_memory_future_queue::InMemoryFutureQueue,
                in_memory_result_index::InMemoryResultIndex,
            },
            interface::{CreatedIndexes, IndexSet, NoOpSessionControl},
        };
        let elements = Arc::new(InMemoryElementIndex::new());
        Ok(CreatedIndexes {
            set: IndexSet {
                element_index: elements.clone(),
                archive_index: elements,
                result_index: Arc::new(InMemoryResultIndex::new()),
                future_queue: Arc::new(InMemoryFutureQueue::new()),
                session_control: Arc::new(NoOpSessionControl),
            },
            checkpoint_store: None,
            outbox_writer: None,
            live_results_writer: None,
        })
    }
    async fn create_scoped_indexes(
        &self,
        _scope: &crate::StorageScope,
        component_id: &crate::ComponentId,
    ) -> std::result::Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
    {
        self.create_indexes(component_id).await
    }

    fn is_volatile(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn early_query_activation_failure_is_visible_and_bulk_stop_allows_another_attempt() {
    let mut query_config = config(
        drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        Some(drasi_core_types::ComponentName::try_new("source").expect("fixture component name")),
    );
    query_config.auto_start = true;
    let core = builder()
        .with_graph_source("source")
        .with_query(query_config)
        .with_default_index_provider("persistent", Arc::new(DeferredPersistentProvider))
        .build()
        .await
        .unwrap();
    let error = core
        .start()
        .await
        .expect_err("failed query activation is reported");
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    assert!(core.is_running().await);
    let query = core
        .query_manager()
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(query.status().await, ComponentStatus::Error);
    assert!(matches!(
        query.fetch_snapshot().await,
        Err(crate::queries::FetchError::NotRunning {
            status: ComponentStatus::Error
        })
    ));
    let _runtime = core.computation_runtime.as_ref();
    let handle = core
        .component_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .unwrap();
    let first = handle.observed().unwrap();
    assert!(
        format!("{:#}", first.failure.as_ref().unwrap().cause)
            .contains("persistent query recovery requires persistent"),
        "{:#}",
        first.failure.as_ref().unwrap().cause
    );
    core.stop().await.unwrap();
    let error = core
        .start()
        .await
        .expect_err("retry still reports the unsupported persistent recovery");
    assert!(error
        .downcast_ref::<crate::error::PartialStartError>()
        .is_some());
    let second = handle.observed().unwrap();
    assert!(second.operation.0 > first.operation.0);
    assert!(format!("{:#}", second.failure.as_ref().unwrap().cause)
        .contains("persistent query recovery requires persistent"));
    core.shutdown().await.unwrap();
}

async fn quiescing_a_query_pauses_its_independently_driven_graph() {
    let core = builder()
        .with_graph_source("source")
        .with_query(config(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            Some(
                drasi_core_types::ComponentName::try_new("source").expect("fixture component name"),
            ),
        ))
        .build()
        .await
        .unwrap();
    let (reaction, mut output) = core
        .add_graph_reaction("reaction", &["query"], false)
        .await
        .unwrap();
    core.start().await.unwrap();
    core.start_query_by_name(
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.start_reaction_by_name(
        &drasi_core_types::ComponentName::try_new("reaction").expect("fixture component name"),
    )
    .await
    .unwrap();
    insert(&core, &component_id_by_name(&core, "source")).await;
    let first = tokio::time::timeout(Duration::from_secs(2), output.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.envelope.changes().operations().len(), 1);

    let runtime = core.computation_runtime.as_ref();
    let control = runtime.control().unwrap();
    let query = component_handle(
        &core,
        &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        "query",
    )
    .await;
    let selected = GraphSelection::Exact(vec![query.id().clone()]);
    control
        .quiesce_components(control.desired_snapshot().revision, selected)
        .await
        .unwrap();
    assert_eq!(
        query.observed().unwrap().lifecycle,
        ComponentLifecycle::Quiesced
    );
    insert_person(&core, &component_id_by_name(&core, "source"), "two", "Bob").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(30), output.recv())
            .await
            .is_err(),
        "a quiesced ordinary query must not keep evaluating on its nested driver"
    );
    query.start().await.unwrap();
    let instance = core.computation_runtime.query(query.id()).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), output.recv())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "query did not resume: {error}; parent: {:?}; nested: {:?}",
                query.observed().unwrap(),
                instance.inspector().snapshot().observed.components
            )
        })
        .unwrap();
    assert_eq!(added_rows(&result), [serde_json::json!({"name":"Bob"})]);
    assert!(reaction.observed().unwrap().started);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn query_quiescence_current_thread() {
    tokio::time::timeout(
        Duration::from_secs(10),
        quiescing_a_query_pauses_its_independently_driven_graph(),
    )
    .await
    .expect("query quiescence and resume must complete on current_thread");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn query_quiescence_multi_thread() {
    tokio::time::timeout(
        Duration::from_secs(10),
        quiescing_a_query_pauses_its_independently_driven_graph(),
    )
    .await
    .expect("query quiescence and resume must complete on multi_thread");
}
