// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::plugins::PluginLibrary;
use drasi_contracts::{SourceProgressUpdates, SourceProgressView};
use drasi_lib::graph::*;
use drasi_plugin_sdk as sdk;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}
use tokio_stream::StreamExt;

mod foreign;
mod release;

#[derive(Default)]
struct State {
    progress: Mutex<Option<sdk::SourceBootstrapProgress>>,
    live: Mutex<Option<sdk::SourceBootstrapLiveProgress>>,
    stop_started: AtomicUsize,
    block_stop: AtomicBool,
    fail_stop: AtomicBool,
    stop_release: tokio::sync::Notify,
    provider_stop: Arc<ProviderStop>,
    open_calls: AtomicUsize,
    fail_open: AtomicBool,
    foreign_open_reader: AtomicBool,
    source_lifecycle: Arc<SourceLifecycle>,
    opened_labels: Mutex<Option<sdk::BootstrapLabels>>,
    catch_up: AtomicBool,
    caught_up_after: Mutex<Option<drasi_contracts::SourceCatchUp>>,
    /// The factory declares on-demand credentials.
    declares_credentials: AtomicBool,
    /// The on-demand credentials the coordinator's source was built with.
    credentials: Mutex<Option<sdk::CredentialService>>,
}

fn named_component_id(value: &str) -> ComponentId {
    component_id(match value {
        "query" => 451,
        "other" => 768,
        "left" => 452,
        "right" => 769,
        "source" => 749,
        "wrong-source" => 750,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

#[derive(Default)]
struct SourceLifecycle {
    fail_start: AtomicBool,
    fail_stop: AtomicBool,
    block_start: AtomicBool,
    block_stop: AtomicBool,
    release_start: tokio::sync::Notify,
    release_stop: tokio::sync::Notify,
}

#[derive(Default)]
struct ProviderStop {
    started: AtomicUsize,
    blocked: AtomicBool,
    fail: AtomicBool,
    release: tokio::sync::Notify,
}

struct SourceFactory {
    state: Arc<State>,
}

fn metadata() -> sdk::FactoryMetadata {
    sdk::FactoryMetadata {
        implementation: ImplementationIdentity::try_new("test.source/coordinated", "1").unwrap(),
        configuration_version: 1,
        configuration: sdk::config::PublishedSchema {
            fields: BTreeMap::from([(
                "token".into(),
                sdk::config::PublishedField {
                    constraint: None,
                    properties: None,
                    items: None,
                    derived: None,
                    location: false,
                    change: None,
                    value_type: sdk::config::ValueType::String,
                    required: false,
                    secret: true,
                },
            )]),
            allow_additional: true,
            conditions: Vec::new(),
        },
        role: ComponentRole::Source,
        completion: None,
        capabilities: sdk::Capabilities {
            ..sdk::Capabilities::default()
        },
        ports: vec![PortDescriptor::new(
            PortId::try_new("out").unwrap(),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
        kind_capabilities: Default::default(),
        fingerprint_version: 1,
    }
}

impl sdk::Factory for SourceFactory {
    /// Every field described (fixture).
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            {
                sdk::config::PublishedDetails {
                    fields: sdk::Factory::metadata(self)
                        .configuration
                        .fields
                        .into_keys()
                        .map(|name| {
                            let details = sdk::config::PublishedFieldDetails {
                                description: format!("Fixture field {name}."),
                                ..Default::default()
                            };
                            (name, details)
                        })
                        .collect(),
                }
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::new(
            drasi_plugin_sdk::contracts::ComponentDescription::undeclared().with_coordination(
                sdk::contracts::BootstrapCoordination {
                    protocol: protocol(),
                    required: true,
                    catch_up: false,
                },
            ),
        ))
    }
    fn metadata(&self) -> sdk::FactoryMetadata {
        let mut metadata = metadata();
        metadata.capabilities.services = sdk::HostServices {
            source_progress: true,
            bootstrap_coordination: true,
            credentials: self.state.declares_credentials.load(Ordering::SeqCst),
            ..Default::default()
        };
        metadata
    }

    fn create(
        &self,
        _: &CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        anyhow::bail!("fixture requires a coordinator")
    }
    fn bootstrap_coordination(&self) -> Option<&dyn sdk::SourceBootstrapCoordination> {
        Some(self)
    }
}

impl sdk::SourceBootstrapCoordination for SourceFactory {
    fn create_bootstrap_coordinator(
        &self,
        _: &CreateRequest,
        progress: sdk::SourceBootstrapProgress,
    ) -> anyhow::Result<Arc<dyn sdk::PluginSourceBootstrapCoordinator>> {
        *self.state.progress.lock().unwrap() = Some(progress);
        Ok(self.state.clone())
    }
}

struct LiveSource {
    descriptor: ComponentDescriptor,
    live: sdk::SourceBootstrapLiveProgress,
    lifecycle: Arc<SourceLifecycle>,
}

#[async_trait]
impl sdk::PluginComponent for LiveSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(json!({}))
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            if self.lifecycle.block_start.load(Ordering::SeqCst) {
                self.lifecycle.release_start.notified().await;
            }
            anyhow::ensure!(
                !self.lifecycle.fail_start.load(Ordering::SeqCst),
                "source start failed"
            );
            Ok(())
        }
        .await;
        Ok(result?)
    }
    async fn stop(
        &mut self,
        _ctx: &drasi_plugin_sdk::lifecycle::StopContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            if self.lifecycle.block_stop.load(Ordering::SeqCst) {
                self.lifecycle.release_stop.notified().await;
            }
            anyhow::ensure!(
                !self.lifecycle.fail_stop.load(Ordering::SeqCst),
                "source cleanup failed"
            );
            Ok(())
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, dispose);
}

#[async_trait]
impl sdk::PluginSource for LiveSource {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        let sdk::SourceBootstrapLiveProgress::Single(view) = &self.live;
        Some(view.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(None)
    }
}

fn protocol() -> sdk::BootstrapProtocol {
    sdk::BootstrapProtocol::new("test.source/coordinated", 1)
}

#[async_trait]
impl sdk::PluginSourceBootstrapCoordinator for State {
    fn protocol(&self) -> sdk::BootstrapProtocol {
        protocol()
    }
    fn create_source(
        &self,
        request: &CreateRequest,
        _: sdk::ControlSender,
        live: sdk::SourceBootstrapLiveProgress,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        *self.credentials.lock().unwrap() = services.credentials;
        let sdk::SourceBootstrapLiveProgress::Single(view) = &live;
        *self.live.lock().unwrap() = Some(sdk::SourceBootstrapLiveProgress::Single(view.clone()));
        Ok(sdk::Component::Source(Box::new(LiveSource {
            descriptor: ComponentDescriptor::try_new(request.id.clone(), metadata().ports)?,
            live,
            lifecycle: self.source_lifecycle.clone(),
        }))
        .into())
    }
    fn open(
        &self,
        query: &ComponentId,
        mut progress: SourceProgressView,
        labels: Option<&sdk::BootstrapLabels>,
    ) -> anyhow::Result<Arc<dyn sdk::DurableBootstrapProvider>> {
        self.open_calls.fetch_add(1, Ordering::SeqCst);
        *self.opened_labels.lock().unwrap() = labels.cloned();
        anyhow::ensure!(!self.fail_open.swap(false, Ordering::SeqCst), "open failed");
        if self.foreign_open_reader.swap(false, Ordering::SeqCst) {
            progress = SourceProgressView::new(Arc::new(QuerySourceProgress::new(
                "graph",
                query.clone(),
            )?));
        }
        Ok(Arc::new(Provider(progress, self.provider_stop.clone())))
    }
    fn catches_up(&self) -> bool {
        self.catch_up.load(Ordering::SeqCst)
    }
    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&sdk::BootstrapLabels>,
        after: &drasi_contracts::SourceCatchUp,
    ) -> anyhow::Result<Arc<dyn sdk::DurableBootstrapProvider>> {
        *self.caught_up_after.lock().unwrap() = Some(after.clone());
        sdk::PluginSourceBootstrapCoordinator::open(self, query, progress, labels)
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.stop_started.fetch_add(1, Ordering::SeqCst);
        if self.block_stop.load(Ordering::SeqCst) {
            self.stop_release.notified().await;
        }
        anyhow::ensure!(
            !self.fail_stop.swap(false, Ordering::SeqCst),
            "cleanup failed"
        );
        Ok(())
    }
}

struct Provider(SourceProgressView, Arc<ProviderStop>);

#[async_trait]
impl sdk::DurableBootstrapProvider for Provider {
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.0.clone())
    }
    async fn prepare(
        &self,
        _: Option<&dyn drasi_contracts::BootstrapState>,
    ) -> anyhow::Result<drasi_contracts::BootstrapPreparation> {
        Ok(drasi_contracts::BootstrapPreparation::Ready)
    }
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        Ok(false)
    }
    async fn complete_snapshot(&self) -> anyhow::Result<Vec<drasi_contracts::BootstrapWatermark>> {
        Ok(Vec::new())
    }
    fn completion_state(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn stop(&self) -> anyhow::Result<()> {
        self.1.started.fetch_add(1, Ordering::SeqCst);
        if self.1.blocked.load(Ordering::SeqCst) {
            self.1.release.notified().await;
        }
        anyhow::ensure!(
            !self.1.fail.swap(false, Ordering::SeqCst),
            "provider cleanup failed"
        );
        Ok(())
    }
    async fn snapshot(
        &self,
        _: Option<&dyn drasi_contracts::BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        self.0.snapshot()?;
        Ok(BootstrapSnapshot {
            changes: Box::pin(tokio_stream::empty()),
            watermarks: Vec::new(),
        })
    }
}

fn source_definition(state: Arc<State>) -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "test/source-library",
        "1",
        vec![Arc::new(SourceFactory { state })],
        vec![GraphChangeCodec::schema()],
    )
}

fn paired_definition() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new_with_bootstrap(
        "test/paired-library",
        "1",
        Vec::new(),
        vec![sdk::PairedBootstrapFactory::new(
            "test.bootstrap-provider/paired",
            protocol(),
        )],
        vec![GraphChangeCodec::schema()],
    )
}

fn scope(generation: u64) -> Scope {
    Scope {
        instance_id: "instance".into(),
        graph_id: "graph".into(),
        generation,
    }
}

fn owner(id: &str) -> Arc<QuerySourceProgress> {
    Arc::new(QuerySourceProgress::new("graph", named_component_id(id)).unwrap())
}

fn progress(single: &Arc<QuerySourceProgress>) -> PluginSourceBootstrapProgress {
    PluginSourceBootstrapProgress::Single(single.clone())
}

/// The progress the coordinator and its source hold: one query's own
/// progress, or (`shared`) the source's port view, which serves every
/// subscriber of the source with that subscriber's own progress.
fn source_owner(shared: bool, query: &Arc<QuerySourceProgress>) -> Arc<QuerySourceProgress> {
    if shared {
        Arc::new(
            QuerySourceProgress::port_view(
                "graph",
                ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2").unwrap(),
                None,
            )
            .unwrap(),
        )
    } else {
        query.clone()
    }
}

/// A second subscriber of the shared source opens, uses and retires its own
/// provider while `query`'s lease is held or fenced.
async fn other_subscriber_is_independent(
    paired: &PluginLibrary,
    coordinator: &Arc<PluginSourceBootstrapResource>,
) -> anyhow::Result<()> {
    let other = owner("other");
    let provider = paired.bootstrap_factories()[0].create_paired_subscriber_provider(
        other.component_id().clone(),
        json!({}),
        scope(0),
        other.clone(),
        coordinator.clone(),
        None,
    )?;
    assert!(Arc::ptr_eq(provider.source_progress().unwrap(), &other));
    provider.prepare().await?;
    assert!(provider.snapshot().await?.changes.next().await.is_none());
    provider.complete_snapshot().await?;
    provider.stop().await?;
    provider.shutdown().await?;
    Ok(())
}

fn readers_active(state: &State, active: bool) {
    let sdk::SourceBootstrapProgress::Single(reader) =
        state.progress.lock().unwrap().as_ref().unwrap().clone();
    assert_eq!(reader.snapshot().is_ok(), active)
}

async fn coordination_matrix() -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let paired = PluginLibrary::from_definition(paired_definition()?)?;
    let factory = &source.factories()[0];
    let query = owner("query");
    let other = owner("other");
    let coordinator = factory.create_source_bootstrap(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        scope(0),
        progress(&query),
        None,
    )?;
    readers_active(&state, true);
    let binding = coordinator.bind_query(query.component_id(), &scope(0), &query, None)?;
    let table = binding.table();
    unsafe {
        table.retain.unwrap()(table.context);
        assert!(take_reply(table.describe.unwrap()(table.context)).is_ok());
    }
    drop(binding);
    unsafe {
        assert!(take_reply(table.describe.unwrap()(table.context)).is_err());
        let mut raw = abi::bootstrap::BootstrapHandle::null();
        assert!(take_status(table.open.unwrap()(table.context, &mut raw)).is_err());
        table.release.unwrap()(table.context);
    }
    let foreign_plugin =
        PluginLibrary::from_definition(source_definition(Arc::new(State::default()))?)?;
    let foreign_error = foreign_plugin.factories()[0]
        .create_component_with_services(
            ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
            json!({}),
            Some(scope(0)),
            crate::plugins::PluginServices::source_bootstrap(coordinator.clone(), progress(&query)),
            Vec::new(),
        )
        .err()
        .expect("same factory metadata from a different PluginState cannot adopt a coordinator");
    assert!(foreign_error.to_string().contains("another actual factory"));

    let foreign = owner("query");
    assert!(
        factory
            .create_component_with_services(
                ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
                json!({}),
                Some(scope(5)),
                crate::plugins::PluginServices::source_bootstrap(
                    coordinator.clone(),
                    progress(&foreign)
                ),
                Vec::new()
            )
            .is_err(),
        "same-named owners are not ownership"
    );
    for (id, config, scope) in [
        ("wrong-source", json!({}), scope(5)),
        ("source", json!({"different": true}), scope(5)),
        (
            "source",
            json!({}),
            Scope {
                instance_id: "foreign".into(),
                ..scope(5)
            },
        ),
        (
            "source",
            json!({}),
            Scope {
                graph_id: "foreign".into(),
                ..scope(5)
            },
        ),
    ] {
        assert!(factory
            .create_component_with_services(
                named_component_id(id),
                config,
                Some(scope),
                crate::plugins::PluginServices::source_bootstrap(
                    coordinator.clone(),
                    progress(&query)
                ),
                Vec::new()
            )
            .is_err());
    }
    let paired_factory = &paired.bootstrap_factories()[0];
    assert!(paired_factory
        .create_provider(
            query.component_id().clone(),
            json!({}),
            Some(scope(0)),
            Some(query.clone()),
            drasi_plugin_sdk::BootstrapSession::default(),
        )
        .is_err());
    assert!(paired_factory
        .create_paired_subscriber_provider(
            query.component_id().clone(),
            json!({}),
            scope(0),
            foreign,
            coordinator.clone(),
            None,
        )
        .is_err());
    assert!(paired_factory
        .create_paired_subscriber_provider(
            other.component_id().clone(),
            json!({}),
            scope(0),
            query.clone(),
            coordinator.clone(),
            None,
        )
        .is_err());
    let provider = paired_factory.create_paired_subscriber_provider(
        query.component_id().clone(),
        json!({}),
        scope(0),
        query.clone(),
        coordinator.clone(),
        None,
    )?;
    assert!(
        paired_factory
            .create_paired_subscriber_provider(
                query.component_id().clone(),
                json!({}),
                scope(0),
                query.clone(),
                coordinator.clone(),
                None,
            )
            .is_err(),
        "query provider leases cannot overlap"
    );
    assert!(Arc::ptr_eq(provider.source_progress().unwrap(), &query));
    assert!(
        matches!(provider.recovery_reader(), Some(SourceProgressReader::Local(actual))
        if Arc::ptr_eq(&actual, &query))
    );
    provider.prepare().await?;
    assert!(provider.snapshot().await?.changes.next().await.is_none());
    provider.complete_snapshot().await?;

    // Resource generation zero must accept a reconstructed live generation.
    let mut live = factory.create_component_with_services(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        Some(scope(99)),
        crate::plugins::PluginServices::source_bootstrap(coordinator.clone(), progress(&query)),
        Vec::new(),
    )?;
    live.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    {
        let live = state.live.lock().unwrap();
        let sdk::SourceBootstrapLiveProgress::Single(live) = live.as_ref().unwrap();
        let progress = state.progress.lock().unwrap();
        let sdk::SourceBootstrapProgress::Single(progress) = progress.as_ref().unwrap();
        assert!(!live.same_owner(progress));
    }
    live.start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    assert!(
        factory
            .create_component_with_services(
                ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
                json!({}),
                Some(scope(100)),
                crate::plugins::PluginServices::source_bootstrap(
                    coordinator.clone(),
                    progress(&query)
                ),
                Vec::new()
            )
            .is_err(),
        "a retained live source lease fences reconstruction"
    );
    live.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    assert!(
        factory
            .create_component_with_services(
                ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
                json!({}),
                Some(scope(100)),
                crate::plugins::PluginServices::source_bootstrap(
                    coordinator.clone(),
                    progress(&query)
                ),
                Vec::new()
            )
            .is_err(),
        "a stopped but retained Instance still owns the source lease"
    );
    readers_active(&state, true);
    drop(live);
    let mut live = factory.create_component_with_services(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        Some(scope(101)),
        crate::plugins::PluginServices::source_bootstrap(coordinator.clone(), progress(&query)),
        Vec::new(),
    )?;
    live.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    live.start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    live.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    state.provider_stop.blocked.store(true, Ordering::SeqCst);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), provider.stop())
            .await
            .is_err()
    );
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), 1);
    assert!(provider.prepare().await.is_err());
    readers_active(&state, true);
    state.provider_stop.blocked.store(false, Ordering::SeqCst);
    state.provider_stop.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), provider.stop()).await??;
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), 1);
    ResourceCleanup::shutdown(provider.as_ref()).await?;
    assert!(provider.prepare().await.is_err());
    drop(provider);

    state.fail_stop.store(true, Ordering::SeqCst);
    assert!(coordinator.shutdown().await.is_err());
    readers_active(&state, true);
    state.block_stop.store(true, Ordering::SeqCst);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), coordinator.shutdown())
            .await
            .is_err()
    );
    assert_eq!(state.stop_started.load(Ordering::SeqCst), 2);
    readers_active(&state, true);
    assert!(factory
        .create_component_with_services(
            ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
            json!({}),
            Some(scope(102)),
            crate::plugins::PluginServices::source_bootstrap(coordinator.clone(), progress(&query)),
            Vec::new()
        )
        .is_err());
    assert!(paired_factory
        .create_paired_subscriber_provider(
            query.component_id().clone(),
            json!({}),
            scope(0),
            query.clone(),
            coordinator.clone(),
            None,
        )
        .is_err());
    state.stop_release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), coordinator.shutdown()).await??;
    assert_eq!(
        state.stop_started.load(Ordering::SeqCst),
        2,
        "resume the original accepted stop"
    );
    readers_active(&state, false);
    assert!(
        live.start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .is_err(),
        "a retained old source cannot restart a retired coordinator"
    );
    drop(live);
    coordinator.shutdown().await?;
    Ok(())
}

struct Volatile;

#[async_trait]
impl drasi_contracts::BootstrapState for Volatile {
    fn durability(&self) -> drasi_core_types::interface::StorageDurability {
        drasi_core_types::interface::StorageDurability::VOLATILE
    }
    async fn read(&self) -> anyhow::Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn write(&self, _: bytes::Bytes) -> anyhow::Result<()> {
        anyhow::bail!("unused")
    }
}

/// A coordinator that answers catch-up requests receives the query's
/// position and serves the read through its paired provider; one that does
/// not refuses the request, and its providers fail it typed as unsupported.
#[tokio::test]
async fn only_a_catch_up_capable_coordinator_receives_catch_up_requests() -> anyhow::Result<()> {
    let after = drasi_contracts::SourceCatchUp::new(
        named_component_id("source"),
        &drasi_core_types::interface::SourceCheckpoint::new(
            7,
            Some(bytes::Bytes::from_static(b"seven")),
        ),
    );
    for catch_up in [false, true] {
        let state = Arc::new(State::default());
        state.catch_up.store(catch_up, Ordering::SeqCst);
        let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
        let paired = PluginLibrary::from_definition(paired_definition()?)?;
        let query = owner("query");
        let coordinator = source.factories()[0].create_source_bootstrap(
            ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
            json!({}),
            scope(0),
            progress(&query),
            None,
        )?;
        readers_active(&state, true);
        assert_eq!(coordinator.catches_up(), catch_up);
        let provider = paired.bootstrap_factories()[0].create_paired_catch_up_provider(
            query.component_id().clone(),
            json!({}),
            scope(0),
            query.clone(),
            coordinator.clone(),
            None,
            Some(after.clone()),
        );
        if !catch_up {
            let refused = provider.err().expect("refused");
            assert!(
                refused
                    .to_string()
                    .contains("does not answer catch-up requests"),
                "{refused:#}"
            );
            let provider = paired.bootstrap_factories()[0].create_paired_subscriber_provider(
                query.component_id().clone(),
                json!({}),
                scope(0),
                query.clone(),
                coordinator.clone(),
                None,
            )?;
            assert!(!provider.catches_up());
            let unsupported = provider
                .open_catch_up(&after, Arc::new(Volatile))
                .await
                .err()
                .expect("unsupported");
            assert!(is_catch_up_failure(
                &unsupported,
                CatchUpFailure::Unsupported
            ));
            provider.stop().await?;
        } else {
            let provider = provider?;
            assert!(provider.catches_up());
            assert_eq!(*state.caught_up_after.lock().unwrap(), Some(after.clone()));
            provider.prepare().await?;
            let mut read = provider.open_catch_up(&after, Arc::new(Volatile)).await?;
            assert!(read.changes.next().await.is_none());
            drop(read);
            provider.complete_snapshot().await?;
            provider.stop().await?;
        }
        coordinator.shutdown().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_current_thread() -> anyhow::Result<()> {
    coordination_matrix().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_multi_thread() -> anyhow::Result<()> {
    coordination_matrix().await
}

async fn replacement_matrix(shared: bool) -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let paired = PluginLibrary::from_definition(paired_definition()?)?;
    let query = owner("query");
    let coordinator = source.factories()[0].create_source_bootstrap(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        scope(0),
        progress(&source_owner(shared, &query)),
        None,
    )?;
    let open = || {
        paired.bootstrap_factories()[0].create_paired_subscriber_provider(
            query.component_id().clone(),
            json!({}),
            scope(0),
            query.clone(),
            coordinator.clone(),
            None,
        )
    };
    let old = open()?;
    old.prepare().await?;
    let mut stale_stream = old.snapshot().await?.changes;
    assert!(open().is_err(), "an active snapshot cannot be superseded");
    if shared {
        other_subscriber_is_independent(&paired, &coordinator).await?;
    }
    // The other subscriber's provider stops are its own.
    let base = state.provider_stop.started.load(Ordering::SeqCst);

    state.provider_stop.fail.store(true, Ordering::SeqCst);
    assert!(old.stop().await.is_err());
    assert!(open().is_err(), "failed cleanup is not a replacement lease");
    assert!(old.freeze_for_retirement().is_err());
    readers_active(&state, true);

    state.provider_stop.blocked.store(true, Ordering::SeqCst);
    assert!(tokio::time::timeout(Duration::from_millis(20), old.stop())
        .await
        .is_err());
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), base + 2);
    assert!(
        open().is_err(),
        "cancelled waiting cannot publish a stopped lease"
    );
    assert!(old.freeze_for_retirement().is_err());
    readers_active(&state, true);
    state.provider_stop.blocked.store(false, Ordering::SeqCst);
    state.provider_stop.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), old.stop()).await??;
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), base + 2);

    let current = open()?;
    current.prepare().await?;
    assert!(
        old.prepare().await.is_err(),
        "a retained superseded provider cannot resume"
    );
    assert!(old.snapshot().await.is_err());
    assert!(old.complete_snapshot().await.is_err());
    assert!(stale_stream.next().await.unwrap().is_err());
    drop(stale_stream);
    old.stop().await?;
    old.shutdown().await?;
    assert_eq!(
        state.provider_stop.started.load(Ordering::SeqCst),
        base + 2,
        "old STOP/retirement must not invoke the engine after replacement"
    );
    drop(old);
    assert!(current.snapshot().await?.changes.next().await.is_none());
    current.complete_snapshot().await?;
    current.stop().await?;
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), base + 3);
    let last = open()?;
    current.shutdown().await?;
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), base + 3);
    last.prepare().await?;
    last.stop().await?;
    last.shutdown().await?;
    coordinator.shutdown().await?;
    assert!(last.prepare().await.is_err());
    assert!(open().is_err());
    readers_active(&state, false);
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_provider_replacement_current_thread() -> anyhow::Result<()> {
    replacement_matrix(false).await?;
    replacement_matrix(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_provider_replacement_multi_thread() -> anyhow::Result<()> {
    replacement_matrix(false).await?;
    replacement_matrix(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_dropped_unstopped_or_failed_providers_remain_fenced(
) -> anyhow::Result<()> {
    for (phase, shared) in ["unprepared", "prepared", "failed-stop", "cancelled-stop"]
        .into_iter()
        .flat_map(|phase| [(phase, false), (phase, true)])
    {
        let state = Arc::new(State::default());
        let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
        let paired = PluginLibrary::from_definition(paired_definition()?)?;
        let query = owner("query");
        let coordinator = source.factories()[0].create_source_bootstrap(
            ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
            json!({}),
            scope(0),
            progress(&source_owner(shared, &query)),
            None,
        )?;
        let open = || {
            paired.bootstrap_factories()[0].create_paired_subscriber_provider(
                query.component_id().clone(),
                json!({}),
                scope(0),
                query.clone(),
                coordinator.clone(),
                None,
            )
        };
        let provider = open()?;
        if phase != "unprepared" {
            provider.prepare().await?;
        }
        if phase == "failed-stop" {
            state.provider_stop.fail.store(true, Ordering::SeqCst);
            assert!(provider.stop().await.is_err());
        }
        if phase == "cancelled-stop" {
            state.provider_stop.blocked.store(true, Ordering::SeqCst);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), provider.stop())
                    .await
                    .is_err()
            );
        }
        drop(provider);
        assert!(
            open().is_err(),
            "dropping a {phase} provider must not erase its cleanup obligation"
        );
        assert_eq!(
            state.open_calls.load(Ordering::SeqCst),
            1,
            "rejected reacquisition must not reach the engine"
        );
        readers_active(&state, true);
        if shared && phase != "cancelled-stop" {
            other_subscriber_is_independent(&paired, &coordinator).await?;
        }
        state.provider_stop.blocked.store(false, Ordering::SeqCst);
        state.provider_stop.release.notify_one();
        coordinator.shutdown().await?;
        readers_active(&state, false);
        assert!(open().is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_dropped_failed_sources_remain_fenced() -> anyhow::Result<()> {
    for (phase, shared) in [
        "failed-start",
        "failed-stop",
        "cancelled-start",
        "cancelled-stop",
    ]
    .into_iter()
    .flat_map(|phase| [(phase, false), (phase, true)])
    {
        let state = Arc::new(State::default());
        let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
        let query = owner("query");
        let live_owner = source_owner(shared, &query);
        let coordinator = source.factories()[0].create_source_bootstrap(
            ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
            json!({}),
            scope(0),
            progress(&live_owner),
            None,
        )?;
        let make = |generation| {
            source.factories()[0].create_component_with_services(
                ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
                json!({}),
                Some(scope(generation)),
                crate::plugins::PluginServices::source_bootstrap(
                    coordinator.clone(),
                    progress(&live_owner),
                ),
                Vec::new(),
            )
        };
        let never_started = make(1)?;
        drop(never_started);
        let mut live = make(2)?;
        live.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
            .await?;
        state
            .source_lifecycle
            .fail_stop
            .store(true, Ordering::SeqCst);
        match phase {
            "failed-start" => {
                state
                    .source_lifecycle
                    .fail_start
                    .store(true, Ordering::SeqCst);
                assert!(live
                    .start(&drasi_lib::test_support::lifecycle_contexts::start())
                    .await
                    .is_err());
            }
            "failed-stop" => {
                live.start(&drasi_lib::test_support::lifecycle_contexts::start())
                    .await?;
                assert!(live
                    .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
                    .await
                    .is_err());
            }
            "cancelled-start" => {
                state
                    .source_lifecycle
                    .block_start
                    .store(true, Ordering::SeqCst);
                assert!(tokio::time::timeout(
                    Duration::from_millis(20),
                    live.start(&drasi_lib::test_support::lifecycle_contexts::start())
                )
                .await
                .is_err());
            }
            "cancelled-stop" => {
                live.start(&drasi_lib::test_support::lifecycle_contexts::start())
                    .await?;
                state
                    .source_lifecycle
                    .block_stop
                    .store(true, Ordering::SeqCst);
                assert!(tokio::time::timeout(
                    Duration::from_millis(20),
                    live.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
                )
                .await
                .is_err());
            }
            _ => unreachable!(),
        }
        drop(live);
        assert!(
            make(3).is_err(),
            "dropping a {phase} source must not erase unfinished cleanup"
        );
        readers_active(&state, true);
        state
            .source_lifecycle
            .block_start
            .store(false, Ordering::SeqCst);
        state
            .source_lifecycle
            .block_stop
            .store(false, Ordering::SeqCst);
        state.source_lifecycle.release_start.notify_one();
        state.source_lifecycle.release_stop.notify_one();
        coordinator.shutdown().await?;
        readers_active(&state, false);
    }
    Ok(())
}

async fn rejected_replacement_matrix(shared: bool) -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let paired = PluginLibrary::from_definition(paired_definition()?)?;
    let query = owner("query");
    let coordinator = source.factories()[0].create_source_bootstrap(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        scope(0),
        progress(&source_owner(shared, &query)),
        None,
    )?;
    let open = || {
        paired.bootstrap_factories()[0].create_paired_subscriber_provider(
            query.component_id().clone(),
            json!({}),
            scope(0),
            query.clone(),
            coordinator.clone(),
            None,
        )
    };
    let old = open()?;
    old.prepare().await?;
    old.stop().await?;
    for failure in [&state.fail_open, &state.foreign_open_reader] {
        failure.store(true, Ordering::SeqCst);
        assert!(open().is_err());
        // Rejected construction/validation must not retire the old stopped lease.
        old.prepare().await?;
        assert!(old.snapshot().await?.changes.next().await.is_none());
        old.complete_snapshot().await?;
        assert!(
            open().is_err(),
            "resuming the old provider must fence concurrent replacement"
        );
        if shared {
            other_subscriber_is_independent(&paired, &coordinator).await?;
        }
        old.stop().await?;
    }
    let replacement = open()?;
    replacement.prepare().await?;
    assert!(old.prepare().await.is_err());
    let stops = state.provider_stop.started.load(Ordering::SeqCst);
    old.stop().await?;
    old.shutdown().await?;
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), stops);
    assert!(replacement.snapshot().await?.changes.next().await.is_none());
    replacement.complete_snapshot().await?;
    replacement.shutdown().await?;
    coordinator.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrap_coordination_rejected_replacement_preserves_original_current_thread(
) -> anyhow::Result<()> {
    rejected_replacement_matrix(false).await?;
    rejected_replacement_matrix(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_rejected_replacement_preserves_original_multi_thread(
) -> anyhow::Result<()> {
    rejected_replacement_matrix(false).await?;
    rejected_replacement_matrix(true).await
}

struct Subscriptions {
    members: Vec<Box<dyn SourceProgressUpdates>>,
}

impl Subscriptions {
    fn new(state: &State) -> anyhow::Result<Self> {
        let sdk::SourceBootstrapProgress::Single(reader) =
            state.progress.lock().unwrap().as_ref().unwrap().clone();
        Ok(Self {
            members: vec![reader.subscribe()?],
        })
    }

    async fn verify(&mut self, active: bool) -> anyhow::Result<()> {
        for member in &mut self.members {
            assert_eq!(member.snapshot().is_ok(), active);
            let deadline = if active {
                Duration::from_millis(10)
            } else {
                Duration::from_secs(2)
            };
            let wait = tokio::time::timeout(deadline, member.changed()).await;
            if active {
                assert!(wait.is_err());
            } else {
                assert!(wait?.is_err());
            }
        }
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_stop_keeps_every_subscription_until_cleanup() -> anyhow::Result<()>
{
    for shared in [false, true] {
        stop_keeps_every_subscription(shared).await?;
    }
    Ok(())
}

async fn stop_keeps_every_subscription(shared: bool) -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let query = owner("query");
    let coordinator = source.factories()[0].create_source_bootstrap(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        scope(0),
        progress(&source_owner(shared, &query)),
        None,
    )?;
    let mut subscriptions = Subscriptions::new(&state)?;
    subscriptions.verify(true).await?;
    state.fail_stop.store(true, Ordering::SeqCst);
    assert!(coordinator.shutdown().await.is_err());
    subscriptions.verify(true).await?;
    state.block_stop.store(true, Ordering::SeqCst);
    let (first, second) = tokio::join!(
        tokio::time::timeout(Duration::from_millis(20), coordinator.shutdown()),
        tokio::time::timeout(Duration::from_millis(30), coordinator.shutdown()),
    );
    assert!(first.is_err() && second.is_err());
    assert_eq!(state.stop_started.load(Ordering::SeqCst), 2);
    subscriptions.verify(true).await?;
    let mut late = Subscriptions::new(&state)?;
    late.verify(true).await?;
    state.stop_release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), coordinator.shutdown()).await??;
    assert_eq!(state.stop_started.load(Ordering::SeqCst), 2);
    subscriptions.verify(false).await?;
    late.verify(false).await?;
    assert!(Subscriptions::new(&state).is_err());
    coordinator.shutdown().await?;
    assert_eq!(state.stop_started.load(Ordering::SeqCst), 2);
    assert!(coordinator
        .bind_query(query.component_id(), &scope(0), &query, None)
        .is_err());
    Ok(())
}

/// Two subscribers of one source, served by the coordinator that holds the
/// source's port view: each opens its own paired provider with its own
/// progress, one for a snapshot and one for a catch-up, at the same time.
/// Their leases are independent: a provider whose stop is blocked fences
/// only its own subscriber's replacement, the other's catch-up completes,
/// and retiring one leaves the other's provider and the source's reader
/// active.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_coordination_shared_queries_keep_independent_provider_leases(
) -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    state.catch_up.store(true, Ordering::SeqCst);
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let paired = PluginLibrary::from_definition(paired_definition()?)?;
    let (left, right) = (owner("left"), owner("right"));
    let coordinator = source.factories()[0].create_source_bootstrap(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        json!({}),
        scope(0),
        progress(&source_owner(true, &left)),
        None,
    )?;
    let after = drasi_contracts::SourceCatchUp::new(
        ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?,
        &drasi_core_types::interface::SourceCheckpoint::new(
            7,
            Some(bytes::Bytes::from_static(b"seven")),
        ),
    );
    let open = |owner: &Arc<QuerySourceProgress>| {
        paired.bootstrap_factories()[0].create_paired_subscriber_provider(
            owner.component_id().clone(),
            json!({}),
            scope(0),
            owner.clone(),
            coordinator.clone(),
            None,
        )
    };
    let first = open(&left)?;
    let second = paired.bootstrap_factories()[0].create_paired_catch_up_provider(
        right.component_id().clone(),
        json!({}),
        scope(0),
        right.clone(),
        coordinator.clone(),
        None,
        Some(after.clone()),
    )?;
    assert!(Arc::ptr_eq(first.source_progress().unwrap(), &left));
    assert!(Arc::ptr_eq(second.source_progress().unwrap(), &right));
    assert!(second.catches_up());
    first.prepare().await?;
    second.prepare().await?;
    state.provider_stop.blocked.store(true, Ordering::SeqCst);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), first.stop())
            .await
            .is_err()
    );
    assert!(open(&left).is_err(), "its own lease is still held");
    let mut read = second.open_catch_up(&after, Arc::new(Volatile)).await?;
    assert!(read.changes.next().await.is_none());
    drop(read);
    second.complete_snapshot().await?;
    assert_eq!(*state.caught_up_after.lock().unwrap(), Some(after.clone()));
    readers_active(&state, true);
    state.provider_stop.blocked.store(false, Ordering::SeqCst);
    state.provider_stop.release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), first.stop()).await??;
    let replacement = open(&left)?;
    first.shutdown().await?;
    readers_active(&state, true);
    assert_eq!(state.provider_stop.started.load(Ordering::SeqCst), 1);
    replacement.prepare().await?;
    assert!(replacement.snapshot().await?.changes.next().await.is_none());
    replacement.complete_snapshot().await?;
    replacement.stop().await?;
    replacement.shutdown().await?;
    // Retiring one subscriber's provider leaves the source's reader to the
    // other.
    readers_active(&state, true);
    second.stop().await?;
    second.shutdown().await?;
    coordinator.shutdown().await?;
    readers_active(&state, false);
    Ok(())
}

/// A coordinated source that declares on-demand credentials receives the
/// graph's bound identity through its coordinator: the service answers with
/// the identity provider's credentials while the source runs, and closes
/// when it stops.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_coordinated_source_receives_its_bound_on_demand_credentials() -> anyhow::Result<()> {
    let state = Arc::new(State::default());
    state.declares_credentials.store(true, Ordering::SeqCst);
    let source = PluginLibrary::from_definition(source_definition(state.clone())?)?;
    let factory = &source.factories()[0];
    let query = owner("query");
    let source_id = ComponentId::try_new("f0d98da5-9a87-5a60-adc0-9dc6bf36a2d2")?;
    let coordinator = factory.create_source_bootstrap(
        source_id.clone(),
        json!({}),
        scope(0),
        progress(&query),
        None,
    )?;
    let identity = PluginLibrary::from_definition(drasi_identity_provider_test_fixture::plugin()?)?;
    let provider = &identity.provider_factories()[0];
    let provider = provider
        .create(sdk::ProviderCreateRequest {
            implementation: provider.metadata().implementation.clone(),
            configuration_version: provider.metadata().configuration_version,
            configuration: json!({"credentials": "token", "echoProperties": true}),
            scope: sdk::ProviderScope {
                instance: "instance".into(),
                graph: None,
                resource: "identity".into(),
            },
        })
        .await?;
    let mut live = factory.create_component_with_services(
        source_id,
        json!({}),
        Some(scope(1)),
        crate::plugins::PluginServices {
            identity: Some(Arc::new(crate::plugins::IdentityResource::new(
                provider,
                Default::default(),
            )?)),
            ..crate::plugins::PluginServices::source_bootstrap(
                coordinator.clone(),
                progress(&query),
            )
        },
        Vec::new(),
    )?;
    let service = state
        .credentials
        .lock()
        .unwrap()
        .clone()
        .expect("the coordinator receives the bound on-demand credentials");
    live.initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    live.start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    let sdk::Credentials::Token { token, .. } = service
        .request(sdk::CredentialRequest::new().with("scope", "read"))
        .await?
    else {
        anyhow::bail!("the test identity answers with a token");
    };
    let echoed: serde_json::Value = serde_json::from_str(&token)?;
    assert_eq!(echoed["properties"], json!({"scope": "read"}), "{echoed}");
    live.stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    let error = service
        .request(sdk::CredentialRequest::new())
        .await
        .expect_err("the window closes when the source stops");
    assert_eq!(error.kind, sdk::CredentialErrorKind::Closed, "{error}");
    drop(live);
    coordinator.shutdown().await?;
    Ok(())
}
