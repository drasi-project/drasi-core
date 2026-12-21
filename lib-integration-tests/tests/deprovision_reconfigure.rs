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
//! - `remove_component(name)`: removal always
//!   disposes the component with `Erase`
//! - definition updates through the configuration owner, which the factory
//!   plans as a reconstruction
//! - log history preservation across reconfigure cycles

use async_trait::async_trait;
use drasi_lib::{graph::*, DrasiLib};
use futures::StreamExt as _;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::timeout;

// ============================================================================
// Helpers
// ============================================================================

#[derive(Clone, Default)]
struct LifecycleProbe {
    delete_owned_resources_called: Arc<AtomicBool>,
    start_count: Arc<AtomicU32>,
    stop_count: Arc<AtomicU32>,
}

// ============================================================================
// Factory-managed test components with deprovision/reconfigure support
// ============================================================================

const LIFECYCLE_SOURCE_KIND: &str = "test.source/lifecycle";
const LIFECYCLE_REACTION_KIND: &str = "test.reaction/lifecycle";

/// A source or reaction that records its lifecycle in a probe and logs it.
struct ProbeComponent {
    descriptor: ComponentDescriptor,
    probe: LifecycleProbe,
    label: &'static str,
}

#[async_trait]
impl Component for ProbeComponent {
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
impl Source for ProbeComponent {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

#[async_trait]
impl Reaction for ProbeComponent {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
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
        configuration: drasi_lib::graph::ConfigurationValue,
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
        let descriptor = ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::new(
                PortId::try_new(port)?,
                direction,
                schema,
                PipeRequirements::default(),
            )],
        )?;
        Ok(ComponentSpecification {
            descriptor,
            role: self.descriptor.role,
            completion: (!self.is_source()).then_some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: configuration
                .literal()
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| anyhow::anyhow!("configuration must be a literal object"))?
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

    fn declare(
        &self,

        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(
            InstanceDeclaration::undeclared().with_fingerprints(Fingerprints::runtime_only(
                1,
                &serde_json::to_value(context.configuration)?,
            )),
        )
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
            ConstructedComponent::reaction(Box::new(component))
        })
    }
}

/// An instance whose factories construct the probed test components.
async fn instance(probes: &Arc<Probes>) -> DrasiLib {
    let mut factories = FactoryRegistry::standard();
    for (kind, role) in [
        (LIFECYCLE_SOURCE_KIND, ComponentRole::Source),
        (LIFECYCLE_REACTION_KIND, ComponentRole::Reaction),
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
                .configuration()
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

/// Create a managed source (`kind` = [`LIFECYCLE_SOURCE_KIND`]) or reaction whose
/// configuration names the probe registered under `probe_key`.
async fn create_managed(
    drasi: &DrasiLib,
    probes: &Probes,
    kind: &str,
    name: &str,
    probe_key: &str,
) -> (ComponentId, LifecycleProbe) {
    let probe = probes.register(probe_key);
    let (section, streams) = if kind == LIFECYCLE_SOURCE_KIND {
        (
            drasi_lib::definition::RoleSection::Sources,
            BTreeMap::from([("out".to_owned(), format!("{name}/out"))]),
        )
    } else {
        (
            drasi_lib::definition::RoleSection::Reactions,
            BTreeMap::new(),
        )
    };
    let entry = drasi_lib::Entry::from(drasi_lib::definition::ComponentEntry {
        kind: kind.to_owned(),
        version: Some("1".to_owned()),
        config: json!({"probe": probe_key}).as_object().cloned(),
        auto_start: Some(true),
        streams,
        ..Default::default()
    });
    let revision = drasi
        .configuration()
        .expect("managed configuration")
        .revision;
    let request = if section == drasi_lib::definition::RoleSection::Sources {
        drasi.add_source(name, entry)
    } else {
        drasi.add_reaction(name, entry)
    };
    let receipt = request
        .expected_revision(revision)
        .request_id(format!("create-{name}"))
        .await
        .expect("managed component acceptance")
        .receipt;
    let id = receipt.creation.expect("creation receipt").components[0]
        .id
        .clone();
    settle_managed_configuration(drasi).await;
    timeout(
        Duration::from_secs(5),
        drasi
            .graph_control()
            .expect("graph control")
            .component_handle_by_id(&id)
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
    let saved = drasi.configuration().expect("managed configuration");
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
    lib_integration_tests::apply_desired(
        drasi,
        saved.revision,
        &format!("update-{name}-{probe_key}"),
        desired,
    )
    .await
    .expect("update acceptance");
    settle_managed_configuration(drasi).await;
}

/// The log stream of the component `name`: its kept lines, then each new
/// one.
async fn source_logs(
    drasi: &DrasiLib,
    name: &ComponentName,
) -> std::pin::Pin<Box<dyn futures::Stream<Item = drasi_lib::LogMessage> + Send>> {
    Box::pin(
        drasi
            .logs(drasi_lib::status::LogSelector::Component(name.to_string()))
            .await
            .expect("the component's logs"),
    )
}

/// The number of log lines kept for the component `name`: those its log
/// stream yields before it falls quiet.
async fn kept_lines(drasi: &DrasiLib, name: &ComponentName) -> usize {
    let mut lines = source_logs(drasi, name).await;
    let mut count = 0;
    while let Ok(Some(_)) = timeout(Duration::from_millis(200), lines.next()).await {
        count += 1;
    }
    count
}

// ============================================================================
// Source Deprovision Tests
// ============================================================================

/// Remove a running (or first stopped) managed component.
async fn removal(kind: &str, stop_first: bool) -> bool {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    let name = format!(
        "deprov-{}",
        if kind == LIFECYCLE_SOURCE_KIND {
            "src"
        } else {
            "rxn"
        }
    );
    let (_, probe) = create_managed(&drasi, &probes, kind, &name, "probe").await;
    let name = component_name(&name);
    drasi.start().await.expect("lifecycle fixture operation");
    if kind == LIFECYCLE_SOURCE_KIND {
        wait_for_status(&drasi, &name, LifecycleState::Running).await;
        if stop_first {
            drasi
                .stop_component(name.as_str())
                .await
                .expect("lifecycle fixture operation");
            wait_for_status(&drasi, &name, LifecycleState::Stopped).await;
        }
        let removed = drasi
            .remove_component(name.as_str())
            .await
            .expect("lifecycle fixture operation");
        drasi
            .settled(removed.revision())
            .await
            .expect("the removal settles");
        assert!(
            !drasi
                .components(drasi_lib::status::ComponentFilter::role(
                    drasi_lib::ComponentRole::Source
                ))
                .await
                .expect("lifecycle fixture operation")
                .iter()
                .any(|source| source.name == name.as_str()),
            "Source should be removed"
        );
    } else {
        wait_for_status(&drasi, &name, LifecycleState::Running).await;
        let removed = drasi
            .remove_component(name.as_str())
            .await
            .expect("lifecycle fixture operation");
        drasi
            .settled(removed.revision())
            .await
            .expect("the removal settles");
    }
    let _ = drasi.stop().await;
    probe.delete_owned_resources_called.load(Ordering::SeqCst)
}

/// Removing a source erases what it holds.
#[tokio::test]
async fn test_source_remove_calls_deprovision() {
    assert!(
        removal(LIFECYCLE_SOURCE_KIND, false).await,
        "removal erases what the source holds"
    );
}

/// Removing a stopped source erases what it holds too.
#[tokio::test]
async fn test_source_remove_stopped_calls_deprovision() {
    assert!(
        removal(LIFECYCLE_SOURCE_KIND, true).await,
        "removal erases what a stopped source holds"
    );
}

// ============================================================================
// Reaction Deprovision Tests
// ============================================================================

/// Removing a reaction erases what it holds.
#[tokio::test]
async fn test_reaction_remove_calls_deprovision() {
    assert!(
        removal(LIFECYCLE_REACTION_KIND, false).await,
        "removal erases what the reaction holds"
    );
}

// ============================================================================
// Source Reconfigure Tests
// ============================================================================

/// Wait for component `name` to reach `expected`.
async fn wait_for_status(drasi: &DrasiLib, name: &ComponentName, expected: LifecycleState) {
    lib_integration_tests::wait_state(drasi, name.as_str(), &[expected], Duration::from_secs(5))
        .await
        .unwrap_or_else(|error| panic!("'{name}' did not reach {expected:?}: {error}"));
}

/// Updating a running component stops it, replaces the instance, and restarts it.
async fn update_running(kind: &str, name: &str) {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    let (_, initial_probe) = create_managed(&drasi, &probes, kind, name, "initial").await;
    let name = component_name(name);
    drasi.start().await.expect("lifecycle fixture operation");
    wait_for_status(&drasi, &name, LifecycleState::Running).await;
    assert_eq!(initial_probe.start_count.load(Ordering::SeqCst), 1);

    let replacement_probe = probes.register("replacement");
    update_probe(&drasi, name.as_str(), "replacement").await;
    wait_for_status(&drasi, &name, LifecycleState::Running).await;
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
    if kind == LIFECYCLE_SOURCE_KIND {
        assert_eq!(
            drasi
                .component(name.as_str())
                .await
                .expect("lifecycle fixture operation")
                .state,
            LifecycleState::Running
        );
    }
    let _ = drasi.stop().await;
}

#[tokio::test]
async fn test_source_update_running_stops_and_restarts() {
    update_running(LIFECYCLE_SOURCE_KIND, "reconfig-src-1").await;
}

/// Updating a stopped source replaces the instance without restart.
#[tokio::test]
async fn test_source_update_stopped_replaces_without_restart() {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(
        &drasi,
        &probes,
        LIFECYCLE_SOURCE_KIND,
        "reconfig-src-2",
        "initial",
    )
    .await;
    let name = component_name("reconfig-src-2");
    drasi.start().await.unwrap();
    wait_for_status(&drasi, &name, LifecycleState::Running).await;

    // Stop the source
    drasi.stop_component(name.as_str()).await.unwrap();
    wait_for_status(&drasi, &name, LifecycleState::Stopped).await;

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
    update_running(LIFECYCLE_REACTION_KIND, "reconfig-rxn-1").await;
}

// ============================================================================
// Log Preservation Tests
// ============================================================================

/// Source log history is preserved across a reconfigure cycle.
#[tokio::test]
async fn test_source_update_preserves_log_history() {
    let probes = Arc::new(Probes::default());
    let drasi = instance(&probes).await;
    create_managed(
        &drasi,
        &probes,
        LIFECYCLE_SOURCE_KIND,
        "reconfig-log-src",
        "initial",
    )
    .await;
    let name = component_name("reconfig-log-src");

    // Subscribe to logs before starting to detect log arrival
    let mut log_rx = source_logs(&drasi, &name).await;
    drasi.start().await.unwrap();
    wait_for_status(&drasi, &name, LifecycleState::Running).await;

    // Wait for at least one log to arrive (event-based instead of sleep)
    let _ = timeout(Duration::from_secs(5), log_rx.next())
        .await
        .expect("Timed out waiting for source logs to arrive");

    // Capture pre-update log count
    let pre_count = kept_lines(&drasi, &name).await;
    assert!(pre_count > 0, "Expected logs before update");

    // Now update
    probes.register("replacement");
    update_probe(&drasi, "reconfig-log-src", "replacement").await;
    wait_for_status(&drasi, &name, LifecycleState::Running).await;

    // Post-update logs should include pre-update logs plus new ones
    let post_count = kept_lines(&drasi, &name).await;
    assert!(
        post_count >= pre_count,
        "Log history should be preserved: pre={pre_count}, post={post_count}"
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
        LIFECYCLE_SOURCE_KIND,
        "reconfig-stream-src",
        "initial",
    )
    .await;
    let name = component_name("reconfig-stream-src");

    // Subscribe to logs before start
    let mut log_rx = source_logs(&drasi, &name).await;
    drasi.start().await.unwrap();

    // Collect initial startup logs
    let mut pre_logs = Vec::new();
    let _ = timeout(Duration::from_secs(1), async {
        while let Some(log) = log_rx.next().await {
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
        while let Some(log) = log_rx.next().await {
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
    let result = drasi.remove_component("does-not-exist").await;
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
    let result = drasi.remove_component("does-not-exist").await;
    assert!(result.is_err());
    let _ = drasi.stop().await;
}
