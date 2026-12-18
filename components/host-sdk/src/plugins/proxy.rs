// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::sync::MutexExt;
use drasi_contracts::ClassifiedError;
use drasi_lib::graph::*;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::metadata::FactoryMetadata,
    __host::transport::{
        checked_table, take_reply, take_status, Failure, OperationCancellation, OperationFuture,
        ReceivedBytes,
    },
    wire::{self, InstanceMetadata, LifecycleRequest},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use super::library::PluginOwner;
use control::ControlBinding;
use drasi_plugin_sdk::__host::telemetry_transport;
use std::{
    future::Future,
    ops::Deref,
    pin::Pin,
    task::{Context, Poll},
};

pub(crate) mod control;
pub(crate) mod delivery_reaction;
pub(crate) mod transaction;
mod updates;

mod binding;
mod bootstrap_control;
mod failure;
mod lifecycle;
mod remote;
mod reply;
mod roles;
mod starting_state;
mod transactional;

use bootstrap_control::*;
pub(in crate::plugins) use failure::*;
pub(in crate::plugins) use remote::*;
pub(in crate::plugins) use reply::*;
pub(in crate::plugins) use roles::*;
pub(in crate::plugins) use transactional::*;

/// A graph component backed by a plugin component.
///
/// Role-specific calls are checked at both ends; a call to an interface the
/// plugin does not support returns an error.
pub struct PluginComponentProxy {
    pub(super) inner: Arc<RemoteComponent>,
    telemetry_binding: Option<super::telemetry::PluginTelemetryBinding>,
    descriptor: ComponentDescriptor,
    /// The relational facts of the plugin's own declaration for this
    /// instance (its factory's pure `declare`), with the Host's bootstrap
    /// port facts.
    description: drasi_lib::graph::ComponentDescription,
    /// The claims of the plugin's declaration, forwarded unchanged.
    claims: drasi_lib::graph::InstanceClaims,
    metadata: FactoryMetadata,
    creation_request: drasi_plugin_sdk::wire::CreateRequest,
    pub(super) codec: Arc<BinaryEnvelopeCodec>,
    schemas: Vec<Arc<Schema>>,
    pending: bool,
    activated: bool,
    construction_scope: Option<drasi_plugin_sdk::wire::Scope>,
    bindings: SourceBindings,
    input_bindings: Vec<InputBinding>,
    batching: Option<abi::batching::PluginBatching>,
    output_snapshots: Option<super::output::snapshots::OutputSnapshotsBinding>,
    processing: Option<super::processing::ProcessingBinding>,
    bootstrap: Option<Box<super::bootstrap::subscriber::BootstrapBinding>>,
    graph_bootstrap: Option<BootstrapPorts>,
    graph_bootstrap_bound: bool,
    /// A reaction's bootstrap inputs, one for each of its snapshot inputs.
    starting_state: Option<BootstrapPorts>,
    /// Where this activation's starting state cut each producer's output.
    starting_cuts: std::collections::BTreeMap<StreamId, OutputCursor>,
    /// An ordinary query's source-input bootstrap, bound at start together
    /// with any bootstrap edges from upstream components.
    query_bootstrap: Option<Arc<dyn SubscriberBootstrapProvider>>,
    bootstrap_relay: Option<Arc<BootstrapRelay>>,
    /// Serves this continuous model's committed output on its bootstrap output.
    snapshot_server: Option<Arc<BootstrapSnapshotServer>>,
    /// Whether this activation decided if live delivery waits for the first
    /// bootstrap boundary.
    live_hold_decided: bool,
    /// The source library's bootstrap coordinator, registered for paired
    /// provider nodes while this source exists, and stopped after disposal when
    /// this source created it.
    source_coordinator: Option<SourceCoordinator>,
    graph_control: Option<ComponentControl>,
    bootstrap_replay: std::collections::VecDeque<InputEnvelope>,
    source_schema: Option<Arc<super::services::source_schema::PluginSourceSchemaReader>>,
    output_reads: Option<super::output::reads::PluginOutputReads>,
    state_reads: std::collections::BTreeMap<PortId, drasi_plugin_sdk::wire::StateReadMode>,
    query_descriptions: std::collections::BTreeMap<PortId, drasi_contracts::QueryDescription>,
    query_api: Option<Arc<QueryApi>>,
    query_construction: Option<Box<super::factory::query::QueryBinding>>,
    /// The test clock of a controlled continuous model.
    test_clock: TestClockState,
    identity: Option<(
        Arc<super::IdentityResource>,
        drasi_plugin_sdk::ActivationCredentialContext,
    )>,
    /// On-demand credentials, open from START until STOP completes and
    /// during an erasing DISPOSE.
    credentials: Option<super::services::identity::CredentialBinding>,
    /// Durable component state; erased after an erasing DISPOSE succeeds.
    component_state: Option<super::services::component_state::ComponentStateBinding>,
    stop: tokio::sync::Mutex<StopState>,
    disposal: tokio::sync::Mutex<RetirementState>,
    update: tokio::sync::Mutex<Option<updates::UpdateState>>,
    /// Present only when the plugin exports management and this component's
    /// metadata declares it.
    management: Option<abi::management::PluginManagement>,
    /// The latest live assessment, whose fingerprint an accepted apply repeats.
    assessment: Mutex<Option<(drasi_plugin_sdk::wire::UpdateRequest, Assessment)>>,
}

/// The test clock of a controlled continuous model
/// (`drasi_lib::test_support::ContinuousModelTestControl`): a declared
/// query's, through its scheduling resource, or another continuous model's,
/// which the graph attaches by name at each start.
#[derive(Default)]
pub(super) struct TestClockState {
    /// A continuous model's own clock; a declared query takes its clock from
    /// its scheduling resource instead.
    clock: Option<drasi_lib::graph::TestClock>,
    /// The started component's connection to the control.
    session: Option<drasi_lib::graph::TestClockSession>,
    observer: Option<drasi_lib::graph::TestClockObservation>,
    /// Whether a drain request is in progress.
    draining: bool,
}

pub(super) struct SourceCoordinator {
    pub(super) coordinator: Arc<super::PluginSourceBootstrapResource>,
    pub(super) owned: bool,
    _registration: super::bootstrap::coordination::SourceCoordinatorRegistration,
}

impl SourceCoordinator {
    pub(super) fn new(
        coordinator: Arc<super::PluginSourceBootstrapResource>,
        owned: bool,
        graph: Option<drasi_lib::graph::OutputCatalogue>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            _registration: coordinator.register(graph)?,
            coordinator,
            owned,
        })
    }
}

struct StopState {
    operation: Option<PluginOperation>,
    completed: bool,
    cleanup_complete: bool,
}

impl Default for StopState {
    fn default() -> Self {
        Self {
            operation: None,
            completed: false,
            cleanup_complete: true,
        }
    }
}

#[derive(Default)]
struct RetirementState {
    operation: Option<PluginOperation>,
    completed: bool,
}

#[derive(Default)]
pub(super) struct SourceBindings {
    pub(super) admission: Option<(
        Arc<SourceAdmission>,
        super::services::admission::AdmissionBinding,
    )>,
    pub(super) progress: Option<BoundProgress>,
    pub(super) input_progress: Option<Arc<QuerySourceProgress>>,
    pub(super) position_policy: Option<BoundPositionPolicy>,
}

pub(super) struct BoundProgress {
    pub(super) owner: Arc<QuerySourceProgress>,
    pub(super) binding: super::services::progress::ProgressBinding,
    pub(super) extension: abi::recovery::PluginRecovery,
    pub(super) retention: Option<drasi_core::interface::StorageDurability>,
}

/// The producer's exported ordering rule, read once at construction.
pub(super) struct BoundPositionPolicy {
    pub(super) extension: abi::position_policy::PluginPositionPolicy,
    pub(super) policy: Option<Arc<InputPositionPolicy>>,
}

impl Drop for PluginComponentProxy {
    fn drop(&mut self) {
        if let Some(schema) = self.source_schema.take() {
            schema.retire();
        }
        if let Some(reads) = self.output_reads.take() {
            reads.retire();
        }
        self.output_snapshots.take();
        self.bindings.admission.take();
        self.bindings.progress.take();
        self.inner.revoke_control();
    }
}

#[cfg(test)]
mod position_policy_tests {
    use super::super::{tests::position_policy_fixture as fixture, PluginLibrary};
    use super::*;
    use drasi_contracts::MAX_SOURCE_POSITION_BYTES;
    use drasi_plugin_sdk as sdk;
    use futures::poll;

    #[tokio::test(flavor = "current_thread")]
    async fn position_policy_is_independent_of_pending_processing_and_component_lifetime(
    ) -> anyhow::Result<()> {
        let linked = PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "fixture/position-policy",
            "1",
            fixture::factories(),
            vec![GraphChangeCodec::schema()],
        )?)?;
        let dynamic = super::super::factory::tests::recovery_fixture()?;
        for plugin in [linked, dynamic] {
            for role in [ComponentRole::Source, ComponentRole::ContinuousModel] {
                let factory = plugin
                    .factories()
                    .iter()
                    .find(|factory| {
                        factory.metadata().role == role
                            && factory
                                .metadata()
                                .implementation
                                .name
                                .ends_with("/position-policy")
                    })
                    .unwrap();
                let id = ComponentId::try_new("cb2d99c8-7382-51f0-b4a1-a4391101b067")?;
                let mut proxy =
                    factory.create_component(id, serde_json::json!({"mode": "positions"}))?;
                proxy
                    .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
                    .await?;
                let policy = proxy
                    .bindings
                    .position_policy
                    .as_ref()
                    .unwrap()
                    .policy
                    .clone()
                    .unwrap();
                assert_eq!(
                    policy.key(),
                    &SourceProgressKey::Source(
                        drasi_core_types::ComponentId::try_new(
                            "00000000-0000-0000-0000-00000000004d"
                        )
                        .expect("fixture UUID")
                    )
                );
                assert_eq!(
                    proxy.recovery_contract(),
                    ComponentRecovery::default().with_subscriber_positions(policy.clone())
                );
                proxy
                    .start(&drasi_lib::test_support::lifecycle_contexts::start())
                    .await?;
                let input = InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in")?,
                    envelope: GraphChangeCodec::encode_change(
                        drasi_core::models::SourceChange::Delete {
                            metadata: drasi_core::models::ElementMetadata {
                                reference: drasi_core::models::ElementReference::new(
                                    "source", "one",
                                ),
                                labels: Arc::from([Arc::from("Item")]),
                                effective_from: 1,
                            },
                        },
                        StreamId::try_new("source/out")?,
                        1,
                        None,
                    )?,
                };
                let mut pending = Box::pin(async {
                    if role == ComponentRole::Source {
                        proxy.next().await.map(|_| ())
                    } else {
                        proxy.transform(input).await.map(|_| ())
                    }
                });
                assert!(poll!(pending.as_mut()).is_pending());
                assert!(policy.is_after(&[0, 7], &[6, 90])?);
                assert!(!policy.is_after(&[1, 89], &[6, 90])?);
                assert!(!policy.is_after(&[1, 90], &[6, 90])?);
                assert!(policy.is_after(&[2, 1], &[6, 90]).is_err());
                assert!(policy.is_after(&[0, 1], &vec![0; MAX_SOURCE_POSITION_BYTES])?);
                assert!(policy
                    .is_after(&vec![0; MAX_SOURCE_POSITION_BYTES + 1], &[0])
                    .is_err());
                assert!(poll!(pending.as_mut()).is_pending());
                drop(pending);
                proxy
                    .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
                    .await?;
                drop(proxy);
                // This is an immutable retained comparator, not a live reader;
                // the graph owns installation/revocation of its input policy.
                assert!(policy.is_after(&[0, 7], &[6, 90])?);
            }
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn position_policy_comparison_panic_quarantines_pending_processing() -> anyhow::Result<()>
    {
        let plugin = PluginLibrary::from_definition(sdk::PluginDefinition::new(
            "fixture/position-panic",
            "1",
            fixture::factories(),
            vec![GraphChangeCodec::schema()],
        )?)?;
        let id = ComponentId::try_new("cb2d99c8-7382-51f0-b4a1-a4391101b067")?;
        let mut proxy =
            plugin.factories()[0].create_component(id, serde_json::json!({"mode":"positions"}))?;
        proxy
            .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        let policy = proxy
            .bindings
            .position_policy
            .as_ref()
            .unwrap()
            .policy
            .clone()
            .unwrap();
        proxy
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await?;
        let mut pending = Box::pin(proxy.next());
        assert!(poll!(pending.as_mut()).is_pending());
        let error = policy.is_after(&[255], &[0]).unwrap_err();
        assert!(error.downcast_ref::<ComponentPanic>().is_some());
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), pending)
            .await?
            .unwrap_err();
        assert!(error.chain().any(|cause| cause.is::<ComponentPanic>()));
        assert!(policy
            .is_after(&[0, 1], &[0])
            .unwrap_err()
            .downcast_ref::<ComponentPanic>()
            .is_some());
        proxy
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await?;
        Ok(())
    }
}
