// Copyright 2025 The Drasi Authors.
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

//! Integration tests for the deprovision and reconfigure features.
//!
//! These tests exercise the DrasiLib public API on factory-managed graph
//! sources and reactions:
//! - `remove_source(id, cleanup: bool)` / `remove_reaction(id, cleanup: bool)`:
//!   removal with cleanup disposes the component with `Erase`, without cleanup
//!   it preserves its state
//! - definition updates through the configuration owner, which the factory
//!   plans as a reconstruction
//! - lifecycle event streaming during deprovision and reconfigure operations
//! - log history preservation across reconfigure cycles

use async_trait::async_trait;
use drasi_lib::{
    computation::v1::*, management::ComponentDefinition, ComponentEvent, ComponentStatus, DrasiLib,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;

// ============================================================================
// Helpers
// ============================================================================

/// Wait for a source to reach the expected status via event notification.
async fn wait_for_source_status(
    drasi: &DrasiLib,
    name: &drasi_lib::ComponentName,
    expected: ComponentStatus,
) {
    // Subscribe BEFORE checking to avoid missing events
    let mut rx = drasi.subscribe_all_component_events();
    let id = drasi
        .component_by_name(name)
        .expect("declared source")
        .id()
        .clone();
    if drasi
        .get_source_status_by_id(&id)
        .await
        .expect("source status")
        == expected
    {
        return;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(event) if event.component_id == id && event.status == expected => return,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("Event channel closed while waiting for source '{id}'");
                }
                _ => continue,
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!("Timed out waiting for source '{id}' to reach {expected:?}");
    });
}

/// Wait for a reaction to reach the expected status via event notification.
async fn wait_for_reaction_status(
    drasi: &DrasiLib,
    name: &drasi_lib::ComponentName,
    expected: ComponentStatus,
) {
    // Subscribe BEFORE checking to avoid missing events
    let mut rx = drasi.subscribe_all_component_events();
    let id = drasi
        .component_by_name(name)
        .expect("declared reaction")
        .id()
        .clone();
    if drasi
        .get_reaction_status_by_id(&id)
        .await
        .expect("reaction status")
        == expected
    {
        return;
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(event) if event.component_id == id && event.status == expected => return,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    panic!("Event channel closed while waiting for reaction '{id}'");
                }
                _ => continue,
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!("Timed out waiting for reaction '{id}' to reach {expected:?}");
    });
}

#[derive(Clone, Default)]
struct LifecycleProbe {
    delete_owned_resources_called: Arc<AtomicBool>,
    start_count: Arc<AtomicU32>,
    stop_count: Arc<AtomicU32>,
}

// ============================================================================
// Factory-managed test components with deprovision/reconfigure support
// ============================================================================

const SOURCE_KIND: &str = "test/lifecycle-source";
const REACTION_KIND: &str = "test/lifecycle-reaction";

/// A source or reaction that records its lifecycle in a probe and logs it.
struct ProbeComponent {
    descriptor: ComponentDescriptor,
    probe: LifecycleProbe,
    label: &'static str,
}

#[async_trait]
impl ComputationComponent for ProbeComponent {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        tracing::info!("{} starting", self.label);
        self.probe.start_count.fetch_add(1, Ordering::SeqCst);
        tracing::info!("{} started", self.label);
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        tracing::info!("{} stopping", self.label);
        self.probe.stop_count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            self.probe
                .delete_owned_resources_called
                .store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[async_trait]
impl EnvelopeSource for ProbeComponent {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

#[async_trait]
impl EnvelopeSink for ProbeComponent {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }

    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Probes by key; a component's configuration names its probe.
#[derive(Default)]
struct Probes(Mutex<HashMap<String, LifecycleProbe>>);

impl Probes {
    fn register(&self, key: &str) -> LifecycleProbe {
        let probe = LifecycleProbe::default();
        assert!(
            self.0
                .lock()
                .expect("lifecycle probe registry lock")
                .insert(key.to_string(), probe.clone())
                .is_none(),
            "duplicate lifecycle probe {key}"
        );
        probe
    }

    fn get(&self, key: &str) -> anyhow::Result<LifecycleProbe> {
        self.0
            .lock()
            .expect("lifecycle probe registry lock")
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown lifecycle probe {key}"))
    }
}

struct ProbeFactory {
    descriptor: FactoryDescriptor,
    probes: Arc<Probes>,
}

impl ProbeFactory {
    fn new(kind: &str, role: ComponentRole, probes: Arc<Probes>) -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(kind, "1").expect("implementation"),
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: true,
                },
                dependencies: BTreeMap::new(),
            },
            probes,
        }
    }

    fn is_source(&self) -> bool {
        self.descriptor.role == ComponentRole::Source
    }
}

#[async_trait]
impl ComponentFactory for ProbeFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: serde_json::Value,
    ) -> anyhow::Result<ComponentSpecification> {
        let (port, direction, schema) = if self.is_source() {
            (
                "out",
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
            )
        } else {
            (
                "in",
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
            )
        };
        let mut descriptor = ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::new(
                PortId::try_new(port)?,
                direction,
                schema,
                PipeRequirements::default(),
            )],
        )?;
        if !self.is_source() {
            descriptor = descriptor.with_semantic_kind(ComponentSemanticKind::Reaction);
        }
        Ok(ComponentSpecification {
            descriptor,
            role: self.descriptor.role,
            completion: (!self.is_source()).then_some(SinkCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: configuration
                .as_object()
                .ok_or_else(|| anyhow::anyhow!("configuration must be an object"))?
                .iter()
                .map(|(key, value)| {
                    (
                        Arc::from(key.as_str()),
                        ConfigurationValue::Literal(value.clone()),
                    )
                })
                .collect(),
            dependencies: BTreeMap::new(),
        })
    }

    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        anyhow::ensure!(
            current.descriptor == proposed.descriptor && current.role == proposed.role,
            "lifecycle fixture updates may only change the configuration"
        );
        Ok(ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Preserve,
        })
    }

    fn describe(&self, _context: &ConstructionContext) -> anyhow::Result<ComponentDescription> {
        Ok(ComponentDescription::undeclared())
    }

    fn validate(&self, _specification: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let probe = context
            .configuration()
            .get("probe")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| anyhow::anyhow!("lifecycle fixture requires a probe key"))
            .and_then(|key| self.probes.get(key))
            .map_err(ComponentCreationError::terminal)?;
        let label = if self.is_source() {
            "TestSource"
        } else {
            "TestReaction"
        };
        let component = ProbeComponent {
            descriptor: context.specification.descriptor.clone(),
            probe,
            label,
        };
        Ok(if self.is_source() {
            ConstructedComponent::source(Box::new(component))
        } else {
            ConstructedComponent::sink(Box::new(component))
        })
    }
}

/// An instance whose factories construct the probed test components.
async fn instance(probes: &Arc<Probes>) -> DrasiLib {
    let mut factories = FactoryRegistry::standard();
    for (kind, role) in [
        (SOURCE_KIND, ComponentRole::Source),
        (REACTION_KIND, ComponentRole::Sink),
    ] {
        factories
            .register(Arc::new(ProbeFactory::new(kind, role, probes.clone())))
            .expect("unique factory");
    }
    lib_integration_tests::query_builder()
        .with_component_factories(factories)
        .build()
        .await
        .expect("instance")
}

fn component_name(name: &str) -> ComponentName {
    ComponentName::try_new(name).expect("component name")
}

async fn settle_managed_configuration(drasi: &DrasiLib) {
    timeout(Duration::from_secs(5), async {
        loop {
            let status = drasi
                .reconcile_desired_state()
                .await
                .expect("managed lifecycle reconciliation");
            assert!(status.error.is_none(), "{status:?}");
            if drasi
                .desired_configuration()
                .expect("managed lifecycle configuration")
                .pending_updates
                .is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("managed configuration should settle");
}

/// Create a managed source (`kind` = [`SOURCE_KIND`]) or reaction whose
/// configuration names the probe registered under `probe_key`.
async fn create_managed(
    drasi: &DrasiLib,
    probes: &Probes,
    kind: &str,
    name: &str,
    probe_key: &str,
) -> (ComponentId, LifecycleProbe) {
    let probe = probes.register(probe_key);
    let streams = if kind == SOURCE_KIND {
        BTreeMap::from([(
            PortId::try_new("out").expect("port"),
            StreamId::try_new(format!("{name}/out")).expect("stream"),
        )])
    } else {
        BTreeMap::new()
    };
    let receipt = drasi
        .create_managed_component(
            drasi
                .desired_configuration()
                .expect("managed configuration")
                .revision,
            format!("create-{name}"),
            ComponentDefinition {
                name: component_name(name),
                id: None,
                implementation: ImplementationIdentity::try_new(kind, "1").expect("implementation"),
                configuration: json!({"probe": probe_key}),
                dependencies: BTreeMap::new(),
                streams,
                lifecycle: LifecyclePolicy { auto_start: true },
            },
        )
        .await
        .expect("managed component acceptance");
    let id = receipt.creation.expect("creation receipt").components[0]
        .id
        .clone();
    settle_managed_configuration(drasi).await;
    timeout(
        Duration::from_secs(5),
        drasi
            .component_by_id(&id)
            .expect("managed component handle")
            .wait_created(),
    )
    .await
    .expect("construction should finish")
    .expect("construction should succeed");
    (id, probe)
}

/// Accept a definition update that names a different probe.
async fn update_probe(drasi: &DrasiLib, name: &str, probe_key: &str) {
    let saved = drasi
        .desired_configuration()
        .expect("managed configuration");
    let mut desired = saved.desired;
    let component = desired
        .topology
        .components
        .iter_mut()
        .find(|component| component.name == component_name(name))
        .expect("managed component definition");
    let ComponentConstruction::Factory(specification) = &mut component.construction else {
        panic!("managed component is factory-constructed");
    };
    specification.configuration.insert(
        Arc::from("probe"),
        ConfigurationValue::Literal(json!(probe_key)),
    );
    drasi
        .apply_desired_state(
            saved.revision,
            format!("update-{name}-{probe_key}"),
            desired,
        )
        .await
        .expect("update acceptance");
    settle_managed_configuration(drasi).await;
}

async fn collect_events(
    rx: &mut tokio::sync::broadcast::Receiver<ComponentEvent>,
    target_status: ComponentStatus,
    timeout_secs: u64,
) -> Vec<ComponentEvent> {
    let mut events = Vec::new();
    let _ = timeout(Duration::from_secs(timeout_secs), async {
        loop {
            match rx.recv().await {
                Ok(event) => {
                    let done = event.status == target_status;
                    events.push(event);
                    if done {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("Lagged {n} events");
                }
                Err(_) => break,
            }
        }
    })
    .await;
    events
}

// ============================================================================
// Source Deprovision Tests
// ============================================================================

/// Remove a running (or first stopped) managed component.
async fn removal(kind: &str, cleanup: bool, stop_first: bool) -> bool {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    let name = format!("deprov-{}", if kind == SOURCE_KIND { "src" } else { "rxn" });
    let (_, probe) = create_managed(&drasi, &probes, kind, &name, "probe").await;
    let name = component_name(&name);
    drasi.start().await.expect("lifecycle fixture operation");
    if kind == SOURCE_KIND {
        wait_for_source_status(&drasi, &name, ComponentStatus::Running).await;
        if stop_first {
            drasi
                .stop_source_by_name(&name)
                .await
                .expect("lifecycle fixture operation");
            wait_for_source_status(&drasi, &name, ComponentStatus::Stopped).await;
        }
        drasi
            .remove_source_by_name(&name, cleanup)
            .await
            .expect("lifecycle fixture operation");
        assert!(
            !drasi
                .list_sources()
                .await
                .expect("lifecycle fixture operation")
                .iter()
                .any(|source| source.name == name),
            "Source should be removed"
        );
    } else {
        wait_for_reaction_status(&drasi, &name, ComponentStatus::Running).await;
        drasi
            .remove_reaction_by_name(&name, cleanup)
            .await
            .expect("lifecycle fixture operation");
    }
    let _ = drasi.stop().await;
    probe.delete_owned_resources_called.load(Ordering::SeqCst)
}

/// Removing a source with cleanup=true calls deprovision.
#[tokio::test]
async fn test_source_remove_with_cleanup_calls_deprovision() {
    assert!(
        removal(SOURCE_KIND, true, false).await,
        "deprovision should have been requested with cleanup=true"
    );
}

/// Removing a source with cleanup=false does NOT call deprovision.
#[tokio::test]
async fn test_source_remove_without_cleanup_skips_deprovision() {
    assert!(
        !removal(SOURCE_KIND, false, false).await,
        "deprovision should NOT have been requested with cleanup=false"
    );
}

/// Removing a stopped source with cleanup=true still calls deprovision.
#[tokio::test]
async fn test_source_remove_stopped_with_cleanup() {
    assert!(
        removal(SOURCE_KIND, true, true).await,
        "deprovision should be requested even for a stopped source"
    );
}

// ============================================================================
// Reaction Deprovision Tests
// ============================================================================

/// Removing a reaction with cleanup=true calls deprovision.
#[tokio::test]
async fn test_reaction_remove_with_cleanup_calls_deprovision() {
    assert!(
        removal(REACTION_KIND, true, false).await,
        "deprovision should have been requested with cleanup=true"
    );
}

/// Removing a reaction with cleanup=false does NOT call deprovision.
#[tokio::test]
async fn test_reaction_remove_without_cleanup_skips_deprovision() {
    assert!(
        !removal(REACTION_KIND, false, false).await,
        "deprovision should NOT have been requested with cleanup=false"
    );
}

// ============================================================================
// Source Reconfigure Tests
// ============================================================================

async fn wait_for_status(
    drasi: &DrasiLib,
    kind: &str,
    name: &ComponentName,
    status: ComponentStatus,
) {
    if kind == SOURCE_KIND {
        wait_for_source_status(drasi, name, status).await;
    } else {
        wait_for_reaction_status(drasi, name, status).await;
    }
}

/// Updating a running component stops it, replaces the instance, and restarts it.
async fn update_running(kind: &str, name: &str) {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    let (_, initial_probe) = create_managed(&drasi, &probes, kind, name, "initial").await;
    let name = component_name(name);
    drasi.start().await.expect("lifecycle fixture operation");
    wait_for_status(&drasi, kind, &name, ComponentStatus::Running).await;
    assert_eq!(initial_probe.start_count.load(Ordering::SeqCst), 1);

    let replacement_probe = probes.register("replacement");
    update_probe(&drasi, name.as_str(), "replacement").await;
    wait_for_status(&drasi, kind, &name, ComponentStatus::Running).await;
    timeout(Duration::from_secs(5), async {
        while replacement_probe.start_count.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replacement start");

    // Old instance was stopped
    assert_eq!(
        initial_probe.stop_count.load(Ordering::SeqCst),
        1,
        "should have stopped old instance"
    );
    // New instance was started
    assert_eq!(
        replacement_probe.start_count.load(Ordering::SeqCst),
        1,
        "should have started new instance"
    );
    if kind == SOURCE_KIND {
        assert_eq!(
            drasi
                .get_source_status_by_name(&name)
                .await
                .expect("lifecycle fixture operation"),
            ComponentStatus::Running
        );
    }
    let _ = drasi.stop().await;
}

#[tokio::test]
async fn test_source_update_running_stops_and_restarts() {
    update_running(SOURCE_KIND, "reconfig-src-1").await;
}

/// Updating a stopped source replaces the instance without restart.
#[tokio::test]
async fn test_source_update_stopped_replaces_without_restart() {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(&drasi, &probes, SOURCE_KIND, "reconfig-src-2", "initial").await;
    let name = component_name("reconfig-src-2");
    drasi.start().await.unwrap();
    wait_for_source_status(&drasi, &name, ComponentStatus::Running).await;

    // Stop the source
    drasi.stop_source_by_name(&name).await.unwrap();
    wait_for_source_status(&drasi, &name, ComponentStatus::Stopped).await;

    let replacement_probe = probes.register("replacement");
    update_probe(&drasi, "reconfig-src-2", "replacement").await;

    // New instance should NOT have been started (was stopped)
    assert_eq!(
        replacement_probe.start_count.load(Ordering::SeqCst),
        0,
        "should NOT restart a stopped source"
    );
    let _ = drasi.stop().await;
}

// ============================================================================
// Reaction Reconfigure Tests
// ============================================================================

/// Updating a running reaction stops it, replaces the instance, and restarts it.
#[tokio::test]
async fn test_reaction_update_running_stops_and_restarts() {
    update_running(REACTION_KIND, "reconfig-rxn-1").await;
}

// ============================================================================
// Lifecycle Event Streaming Tests
// ============================================================================

/// An update of a running component emits Reconfiguring, then Running.
async fn update_events(kind: &str, name: &str) {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(&drasi, &probes, kind, name, "initial").await;
    let name = component_name(name);
    drasi.start().await.expect("lifecycle fixture operation");
    let (_history, mut event_rx) = if kind == SOURCE_KIND {
        wait_for_source_status(&drasi, &name, ComponentStatus::Running).await;
        drasi
            .subscribe_source_events_by_name(&name)
            .await
            .expect("lifecycle fixture operation")
    } else {
        wait_for_reaction_status(&drasi, &name, ComponentStatus::Running).await;
        drasi
            .subscribe_reaction_events_by_name(&name)
            .await
            .expect("lifecycle fixture operation")
    };
    // Drain any pending events from initial startup that may not have
    // been dispatched yet
    tokio::task::yield_now().await;
    while event_rx.try_recv().is_ok() {}

    probes.register("replacement");
    update_probe(&drasi, name.as_str(), "replacement").await;

    // Collect events — expect Reconfiguring and Running
    let events = collect_events(&mut event_rx, ComponentStatus::Running, 3).await;
    let statuses: Vec<_> = events.iter().map(|e| &e.status).collect();
    assert!(
        events
            .iter()
            .any(|e| e.status == ComponentStatus::Reconfiguring),
        "Expected Reconfiguring event, got: {statuses:?}"
    );
    assert!(
        events.iter().any(|e| e.status == ComponentStatus::Running),
        "Expected Running event after reconfigure, got: {statuses:?}"
    );
    let _ = drasi.stop().await;
}

/// Verify that Reconfiguring event is emitted during source update.
#[tokio::test]
async fn test_source_update_emits_reconfiguring_event() {
    update_events(SOURCE_KIND, "reconfig-evt-src").await;
}

/// Verify that Reconfiguring event is emitted during reaction update.
#[tokio::test]
async fn test_reaction_update_emits_reconfiguring_event() {
    update_events(REACTION_KIND, "reconfig-evt-rxn").await;
}

// ============================================================================
// Log Preservation Tests
// ============================================================================

/// Source log history is preserved across a reconfigure cycle.
#[tokio::test]
async fn test_source_update_preserves_log_history() {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(&drasi, &probes, SOURCE_KIND, "reconfig-log-src", "initial").await;
    let name = component_name("reconfig-log-src");

    // Subscribe to logs before starting to detect log arrival
    let (_, mut log_rx) = drasi.subscribe_source_logs_by_name(&name).await.unwrap();
    drasi.start().await.unwrap();
    wait_for_source_status(&drasi, &name, ComponentStatus::Running).await;

    // Wait for at least one log to arrive (event-based instead of sleep)
    let _ = timeout(Duration::from_secs(5), log_rx.recv())
        .await
        .expect("Timed out waiting for source logs to arrive");

    // Capture pre-update log count
    let (pre_logs, _) = drasi.subscribe_source_logs_by_name(&name).await.unwrap();
    let pre_count = pre_logs.len();
    assert!(pre_count > 0, "Expected logs before update");

    // Now update
    probes.register("replacement");
    update_probe(&drasi, "reconfig-log-src", "replacement").await;
    wait_for_source_status(&drasi, &name, ComponentStatus::Running).await;

    // Post-update logs should include pre-update logs plus new ones
    let (post_logs, _) = drasi.subscribe_source_logs_by_name(&name).await.unwrap();
    assert!(
        post_logs.len() >= pre_count,
        "Log history should be preserved: pre={pre_count}, post={}",
        post_logs.len()
    );
    let _ = drasi.stop().await;
}

/// Active log subscribers continue receiving logs through a reconfigure.
#[tokio::test]
async fn test_source_update_active_log_stream_continues() {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(
        &drasi,
        &probes,
        SOURCE_KIND,
        "reconfig-stream-src",
        "initial",
    )
    .await;
    let name = component_name("reconfig-stream-src");

    // Subscribe to logs before start
    let (_initial, mut log_rx) = drasi.subscribe_source_logs_by_name(&name).await.unwrap();
    drasi.start().await.unwrap();

    // Collect initial startup logs
    let mut pre_logs = Vec::new();
    let _ = timeout(Duration::from_secs(1), async {
        while let Ok(log) = log_rx.recv().await {
            pre_logs.push(log);
            if pre_logs.len() >= 2 {
                break;
            }
        }
    })
    .await;
    assert!(!pre_logs.is_empty(), "Should receive startup logs");

    // Now reconfigure
    probes.register("replacement");
    update_probe(&drasi, "reconfig-stream-src", "replacement").await;

    // The same subscriber should receive new logs from the restart
    let mut post_logs = Vec::new();
    let _ = timeout(Duration::from_secs(2), async {
        while let Ok(log) = log_rx.recv().await {
            post_logs.push(log);
            if post_logs.len() >= 2 {
                break;
            }
        }
    })
    .await;
    assert!(
        !post_logs.is_empty(),
        "Active log subscriber should continue receiving logs after reconfigure"
    );
    let _ = drasi.stop().await;
}

// ============================================================================
// Edge Cases
// ============================================================================

/// Removing a non-existent source returns an error.
#[tokio::test]
async fn test_remove_nonexistent_source_fails() {
    let drasi = lib_integration_tests::query_builder()
        .build()
        .await
        .unwrap();
    drasi.start().await.unwrap();
    let result = drasi
        .remove_source_by_name(&component_name("does-not-exist"), true)
        .await;
    assert!(result.is_err());
    let _ = drasi.stop().await;
}

/// Removing a non-existent reaction returns an error.
#[tokio::test]
async fn test_remove_nonexistent_reaction_fails() {
    let drasi = lib_integration_tests::query_builder()
        .build()
        .await
        .unwrap();
    drasi.start().await.unwrap();
    let result = drasi
        .remove_reaction_by_name(&component_name("does-not-exist"), true)
        .await;
    assert!(result.is_err());
    let _ = drasi.stop().await;
}
