// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! These tests call the exported C entry/vtables, not a Rust factory shortcut.
//! Separately built cdylib conformance is exercised by the plugin fixture.

use super::*;
use crate::plugins::config::{PublishedField, PublishedSchema, ValueType};
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::graph::*;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk as sdk;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

mod bootstrap;
// The plugin fixtures are also built as separate libraries, which export
// their items.
#[allow(unreachable_pub)]
#[path = "../../tests/fixtures/bootstrap_fixture.rs"]
mod bootstrap_fixture;
pub(crate) mod bootstrap_node;
mod configuration;
pub(super) mod delivery_reaction;
#[allow(unreachable_pub)]
#[path = "../../tests/fixtures/delivery_reaction_fixture.rs"]
mod delivery_reaction_fixture;
mod deprovision;
mod info;
mod input_progress;
mod output_read;
mod port_format;
#[allow(unreachable_pub)]
#[path = "../../tests/fixtures/position_policy_fixture.rs"]
pub(super) mod position_policy_fixture;
mod processing;
#[allow(unreachable_pub)]
#[path = "../../tests/fixtures/processing_fixture.rs"]
mod processing_fixture;
mod service_binding;
mod snapshot;
mod source_schema;

fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

async fn initialized_component(
    mut component: PluginComponentProxy,
) -> anyhow::Result<PluginComponentProxy> {
    component
        .initialize(&drasi_lib::test_support::lifecycle_contexts::initialize())
        .await?;
    Ok(component)
}

fn port(direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new(if direction == PortDirection::Input {
            "in"
        } else {
            "out"
        })
        .unwrap(),
        direction,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}
fn envelope(component: &ComponentId, sequence: u64) -> ChangeEnvelope {
    let mut envelope = GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", &sequence.to_string()),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: ElementPropertyMap::from(json!({"value": sequence})),
            },
        },
        StreamId::try_new(format!("{component}/out")).unwrap(),
        sequence,
        None,
    )
    .unwrap();
    envelope
        .append_annotation(
            ContextEntry::try_new(
                component.clone(),
                "test.context",
                ContextValue::Bytes(Arc::from([0u8, 255u8])),
            )
            .unwrap(),
        )
        .unwrap();
    envelope
}

struct TestFactory {
    role: ComponentRole,
    name: &'static str,
    controlled: bool,
    transactional: bool,
}
impl sdk::Factory for TestFactory {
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
        Ok(drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn metadata(&self) -> FactoryMetadata {
        let ports = match self.role {
            ComponentRole::Source => vec![port(PortDirection::Output)],
            ComponentRole::ContinuousModel => {
                vec![port(PortDirection::Input), port(PortDirection::Output)]
            }
            ComponentRole::Reaction => vec![port(PortDirection::Input)],
            ComponentRole::Service | ComponentRole::BootstrapProvider => vec![],
        };
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new(self.name, "1").unwrap(),
            role: self.role,
            configuration_version: 1,
            configuration: PublishedSchema {
                fields: BTreeMap::from([(
                    "count".into(),
                    PublishedField {
                        constraint: None,
                        properties: None,
                        items: None,
                        derived: None,
                        location: false,
                        change: None,
                        value_type: ValueType::Integer,
                        required: false,
                        secret: false,
                    },
                )]),
                allow_additional: true,
                conditions: Vec::new(),
            },
            ports,
            completion: (self.role == ComponentRole::Reaction)
                .then_some(ReactionCompletion::Handled),
            capabilities: Capabilities {
                control: self.controlled,
                transactional: self.transactional,
                ..Capabilities::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        anyhow::ensure!(
            request.configuration["fail_create"] != true,
            "requested constructor failure"
        );
        let notification = Arc::new(tokio::sync::Notify::new());
        let mut ports = sdk::Factory::metadata(self).ports;
        if request.configuration["wrong_descriptor"] == true {
            ports.clear();
        }
        let component = Box::new(TestComponent {
            descriptor: ComponentDescriptor::try_new(request.id.clone(), ports)?,
            configuration: request.configuration.clone(),
            seen: 0,
            notification: notification.clone(),
            controlled: self.controlled,
        });
        Ok(sdk::CreatedComponent {
            component: match self.role {
                ComponentRole::Source => sdk::Component::Source(component),
                ComponentRole::ContinuousModel if self.transactional => {
                    sdk::Component::Transactional(component)
                }
                ComponentRole::ContinuousModel => sdk::Component::ContinuousModel(component),
                ComponentRole::Reaction => sdk::Component::Reaction(component),
                ComponentRole::Service => sdk::Component::Service(component),
                _ => unreachable!(),
            },
            control_handler: self.controlled.then(|| {
                Arc::new(ReleaseHandler(notification)) as Arc<dyn sdk::PluginControlHandler>
            }),
        })
    }
}
struct TestComponent {
    descriptor: ComponentDescriptor,
    configuration: Value,
    seen: u64,
    notification: Arc<tokio::sync::Notify>,
    controlled: bool,
}
#[async_trait]
impl sdk::PluginComponent for TestComponent {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        if self.configuration["panic_configuration"] == true && self.seen > 0 {
            panic!("requested configuration panic");
        }
        let mut configuration = self.configuration.clone();
        configuration["seen"] = json!(self.seen);
        Ok(configuration)
    }
    async fn start(
        &mut self,
        _ctx: &mut drasi_plugin_sdk::lifecycle::StartContext,
    ) -> drasi_plugin_sdk::lifecycle::LifecycleResult {
        let result: anyhow::Result<()> = async {
            if self.configuration["panic_start"] == true {
                panic!("requested start panic");
            }
            anyhow::ensure!(
                self.configuration["fail_start"] != true,
                "requested start failure"
            );
            Ok(())
        }
        .await;
        Ok(result?)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize, pause, resume, stop, dispose);
}
#[async_trait]
impl sdk::PluginSource for TestComponent {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if self.configuration["panic_next"] == true {
            self.seen += 1;
            panic!("requested processing panic");
        }
        if self.configuration["blocked"] == true {
            std::future::pending::<()>().await;
        }
        if self.seen >= self.configuration["count"].as_u64().unwrap_or(2) {
            return Ok(None);
        }
        if self.controlled && self.seen > 0 {
            self.notification.notified().await;
        }
        // Timer creation occurs while the native poll enters the plugin runtime.
        tokio::time::sleep(Duration::from_millis(2)).await;
        self.seen += 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: envelope(self.descriptor.id(), self.seen),
        }))
    }
}
#[async_trait]
impl sdk::PluginContinuousModel for TestComponent {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            self.configuration["fail_transform"] != true,
            "requested transform failure"
        );
        self.seen += 1;
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        let output = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            StreamId::try_new(format!("{}/out", self.descriptor.id()))?,
            self.seen,
        )?;
        Ok(vec![OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: output,
        }])
    }
}
#[async_trait]
impl sdk::PluginReaction for TestComponent {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.seen += GraphChangeCodec::decode_changes(&input.envelope)?.len() as u64;
        Ok(())
    }
}
#[async_trait]
impl sdk::PluginService for TestComponent {
    async fn run(&mut self) -> anyhow::Result<()> {
        tokio::time::sleep(Duration::from_millis(2)).await;
        self.seen += 1;
        Ok(())
    }
}
#[async_trait]
impl sdk::TransactionalComponent for TestComponent {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    fn transaction_output_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &sdk::HostTransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope> {
        use drasi_core::models::ElementValue;
        context.put("seen", ElementValue::Integer(1)).await?;
        anyhow::ensure!(
            context.get("seen").await? == Some(ElementValue::Integer(1)),
            "missing staged state"
        );
        context.derive(&input, input.changes().clone()).await
    }
}
/// A source that re-reads its live stream and keeps it from
/// `retained_after` on. Its data stays pending.
struct RereadingFactory;
impl sdk::Factory for RereadingFactory {
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            sdk::config::PublishedDetails {
                fields: BTreeMap::from([(
                    "retained_after".into(),
                    sdk::config::PublishedFieldDetails {
                        description: "Fixture field retained_after.".into(),
                        ..Default::default()
                    },
                )]),
            },
        )
    }
    fn declare(
        &self,
        _request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        Ok(
            drasi_plugin_sdk::contracts::InstanceDeclaration::undeclared().with_relations(
                drasi_plugin_sdk::contracts::ComponentDescription::undeclared().with_rereads(),
            ),
        )
    }
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new("test.source/rereading", "1").unwrap(),
            role: ComponentRole::Source,
            configuration_version: 1,
            configuration: PublishedSchema {
                fields: BTreeMap::from([(
                    "retained_after".into(),
                    PublishedField {
                        constraint: None,
                        properties: None,
                        items: None,
                        derived: None,
                        location: false,
                        change: None,
                        value_type: ValueType::Integer,
                        required: true,
                        secret: false,
                    },
                )]),
                allow_additional: false,
                conditions: Vec::new(),
            },
            ports: vec![port(PortDirection::Output)],
            completion: None,
            capabilities: Capabilities {
                reread_check: true,
                ..Capabilities::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        _services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        Ok(sdk::Component::Source(Box::new(RereadingSource {
            descriptor: ComponentDescriptor::try_new(
                request.id.clone(),
                vec![port(PortDirection::Output)],
            )?,
            configuration: request.configuration.clone(),
            check: Arc::new(RetainedAfter(
                request.configuration["retained_after"]
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("retained_after is required"))?,
            )),
        }))
        .into())
    }
}
struct RereadingSource {
    descriptor: ComponentDescriptor,
    configuration: Value,
    check: Arc<RetainedAfter>,
}
struct RetainedAfter(u64);
#[async_trait]
impl sdk::SourceRereadCheck for RetainedAfter {
    async fn can_reread(&self, after: &drasi_contracts::SourceCatchUp) -> anyhow::Result<bool> {
        Ok(after.sequence >= self.0)
    }
}
#[async_trait]
impl sdk::PluginComponent for RereadingSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(self.configuration.clone())
    }
    drasi_plugin_sdk::passive_lifecycle!();
}
#[async_trait]
impl sdk::PluginSource for RereadingSource {
    fn reread_check(&self) -> Option<Arc<dyn sdk::SourceRereadCheck>> {
        Some(self.check.clone())
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}
struct ReleaseHandler(Arc<tokio::sync::Notify>);
#[async_trait]
impl sdk::PluginControlHandler for ReleaseHandler {
    async fn on_message(
        &self,
        message: sdk::ControlMessage,
        _: sdk::ControlSender,
    ) -> anyhow::Result<()> {
        if matches!(message.notification, sdk::ControlNotification::Custom { ref kind, .. } if kind == "panic")
        {
            panic!("requested control panic");
        }
        self.0.notify_one();
        Ok(())
    }
}
fn definition() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "plugin-boundary-test",
        "1",
        vec![
            Arc::new(TestFactory {
                role: ComponentRole::Source,
                name: "test.source/source",
                controlled: false,
                transactional: false,
            }),
            Arc::new(TestFactory {
                role: ComponentRole::ContinuousModel,
                name: "test.continuous-model/model",
                controlled: false,
                transactional: false,
            }),
            Arc::new(TestFactory {
                role: ComponentRole::Reaction,
                name: "test.reaction/reaction",
                controlled: false,
                transactional: false,
            }),
            Arc::new(TestFactory {
                role: ComponentRole::Service,
                name: "test.service/service",
                controlled: false,
                transactional: false,
            }),
            Arc::new(TestFactory {
                role: ComponentRole::Source,
                name: "test.source/controlled",
                controlled: true,
                transactional: false,
            }),
            Arc::new(TestFactory {
                role: ComponentRole::ContinuousModel,
                name: "test.continuous-model/transaction",
                controlled: false,
                transactional: true,
            }),
            Arc::new(delivery_reaction_fixture::Factory(
                sdk::DeliveryReactionMode::External,
            )),
            Arc::new(delivery_reaction_fixture::Factory(
                sdk::DeliveryReactionMode::Transactional,
            )),
            Arc::new(RereadingFactory),
        ],
        vec![GraphChangeCodec::schema()],
    )?
    .with_bootstrap_factories(vec![
        Arc::new(bootstrap_fixture::Factory { progress: false }),
        Arc::new(bootstrap_fixture::Factory { progress: true }),
    ])
}
sdk::export_plugin!(definition());
macro_rules! exported_entry_points {
    ($($name:ident: $symbol:ident => $table:ty),* $(,)?) => {
        crate::plugins::EntryPoints {
            $($name: Some($symbol),)*
        }
    };
}

/// Every extension entry point the shared test definition exports. A test
/// hosting another producer replaces the entries it implements itself.
pub(in crate::plugins) fn entry_points() -> crate::plugins::EntryPoints {
    abi::extensions!(exported_entry_points)
}

/// Every extension entry point, with configuration descriptions and plugin
/// information that describe no factory, for a producer whose metadata is not
/// the shared test definition's.
pub(in crate::plugins) fn foreign_entry_points() -> crate::plugins::EntryPoints {
    crate::plugins::EntryPoints {
        configuration: Some(empty_configuration),
        info: Some(empty_info),
        ..entry_points()
    }
}

extern "C" fn empty_configuration() -> *const abi::configuration::ConfigurationMetadata {
    struct Table(abi::configuration::ConfigurationMetadata);
    // SAFETY: the table borrows only a static manifest.
    unsafe impl Send for Table {}
    unsafe impl Sync for Table {}
    static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
    const MANIFEST: &[u8] = br#"{"version":1,"factories":[]}"#;
    &TABLE
        .get_or_init(|| {
            Table(abi::configuration::ConfigurationMetadata {
                header: abi::Header::new::<abi::configuration::ConfigurationMetadata>(),
                manifest: abi::BorrowedBytes::new(MANIFEST),
            })
        })
        .0
}

extern "C" fn empty_info() -> *const abi::info::PluginInfo {
    struct Table {
        table: abi::info::PluginInfo,
        _manifest: Vec<u8>,
    }
    // SAFETY: the table borrows the manifest it keeps alive.
    unsafe impl Send for Table {}
    unsafe impl Sync for Table {}
    static TABLE: std::sync::OnceLock<Table> = std::sync::OnceLock::new();
    &TABLE
        .get_or_init(|| {
            let manifest = sdk::PluginInfo::default()
                .encode()
                .expect("empty information");
            Table {
                table: abi::info::PluginInfo {
                    header: abi::Header::new::<abi::info::PluginInfo>(),
                    manifest: abi::BorrowedBytes::new(&manifest),
                },
                _manifest: manifest,
            }
        })
        .table
}

fn plugin() -> Arc<PluginLibrary> {
    unsafe {
        PluginLibrary::from_entry_points(drasi_plugin_metadata, drasi_plugin_entry, entry_points())
    }
    .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn statically_linked_components_retain_their_definition_after_registration(
) -> anyhow::Result<()> {
    let plugin = PluginLibrary::from_definition(definition()?)?;
    assert_eq!(plugin.factories().len(), 9);
    assert_eq!(plugin.bootstrap_factories().len(), 2);
    let factory = plugin.factories()[0].clone();
    drop(plugin);
    let mut source = initialized_component(factory.create_component(
        ComponentId::try_new("671f781e-e6e5-5f63-bd36-a5d180959ab6")?,
        json!({"count": 2}),
    )?)
    .await?;
    drop(factory);
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await?;
    for sequence in [1, 2] {
        let output = source.next().await?.expect("configured source output");
        assert_eq!(output.envelope.system().sequence(), sequence);
    }
    assert!(source.next().await?.is_none());
    source
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn statically_linked_bootstrap_uses_the_existing_factory_contract() -> anyhow::Result<()> {
    use tokio_stream::StreamExt;

    let plugin = PluginLibrary::from_definition(definition()?)?;
    let bootstrap = plugin.bootstrap_factories()[0].create_provider(
        ComponentId::try_new("5f8dd6ae-f262-517d-a98d-377d5a0b511f")?,
        json!({"mode": "no-snapshot", "count": 2}),
        None,
        None,
        drasi_plugin_sdk::BootstrapSession::default(),
    )?;
    drop(plugin);
    bootstrap.prepare().await?;
    let mut snapshot = bootstrap.snapshot().await?;
    let mut count = 0;
    while let Some(envelope) = snapshot.changes.next().await {
        assert_eq!(envelope?.changes().operations().len(), 1);
        count += 1;
    }
    assert_eq!(count, 2);
    bootstrap.stop().await?;
    Ok(())
}

fn panic_code(error: &anyhow::Error) -> u32 {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<sdk::__host::transport::Failure>())
        .expect("failure retained in the cause chain")
        .code
}

#[tokio::test]
async fn start_data_and_configuration_panics_require_a_new_instance() {
    let plugin = plugin();
    for mode in ["panic_start", "panic_next", "panic_configuration"] {
        let mut source = initialized_component(
            plugin.factories()[0]
                .create_component(
                    ComponentId::try_new("94daa8cb-adda-54db-b8b7-3b6e96497e7a").unwrap(),
                    json!({(mode): true}),
                )
                .unwrap(),
        )
        .await
        .unwrap();
        let error = if mode == "panic_start" {
            source
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .unwrap_err()
        } else {
            source
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .unwrap();
            if mode == "panic_next" {
                source.next().await.unwrap_err()
            } else {
                assert!(source.next().await.unwrap().is_some());
                source.configuration().unwrap_err()
            }
        };
        assert_eq!(
            panic_code(&error),
            abi::status::PANICKED,
            "{mode}: {error:#}"
        );
        for _ in 0..2 {
            source
                .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
                .await
                .unwrap();
            assert_eq!(
                panic_code(
                    &source
                        .start(&drasi_lib::test_support::lifecycle_contexts::start())
                        .await
                        .unwrap_err()
                ),
                abi::status::PANICKED
            );
            assert_eq!(
                panic_code(&source.next().await.unwrap_err()),
                abi::status::PANICKED
            );
            assert_eq!(
                panic_code(&source.configuration().unwrap_err()),
                abi::status::PANICKED
            );
        }
        let mut replacement = initialized_component(
            plugin.factories()[0]
                .create_component(
                    ComponentId::try_new("94daa8cb-adda-54db-b8b7-3b6e96497e7a").unwrap(),
                    json!({}),
                )
                .unwrap(),
        )
        .await
        .unwrap();
        replacement
            .start(&drasi_lib::test_support::lifecycle_contexts::start())
            .await
            .unwrap();
        assert!(replacement.next().await.unwrap().is_some());
        replacement
            .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
            .await
            .unwrap();
    }
}

/// A plugin source that re-reads answers, through its source's bootstrap
/// relay, whether a returning subscriber's position is still retained, while
/// its data operation is pending. A source without the capability binds no
/// answer, so its relay reports the catch-up unsupported as before.
#[tokio::test(flavor = "current_thread")]
async fn a_rereading_plugin_source_tells_its_relay_whether_a_position_is_retained() {
    let plugin = plugin();
    let source_id = ComponentId::try_new("5c0fa1b4-3f0e-5a1c-9d3e-7b0e2f6c4a11").unwrap();
    let mut source = initialized_component(
        plugin.factories()[8]
            .create_component(source_id.clone(), json!({"retained_after": 5}))
            .unwrap(),
    )
    .await
    .unwrap();
    source.bind_bootstrap(BootstrapPorts::default());
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    let relay = source.bootstrap_relay().expect("a source's relay");
    let mut pending = Box::pin(source.next());
    std::future::poll_fn(|cx| {
        use std::future::Future;
        assert!(pending.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let after = |sequence| drasi_contracts::SourceCatchUp {
        source: source_id.clone(),
        sequence,
        position: None,
    };
    assert_eq!(relay.rereads_after(&after(4)).await.unwrap(), Some(false));
    assert_eq!(relay.rereads_after(&after(5)).await.unwrap(), Some(true));
    drop(pending);

    let mut plain = initialized_component(
        plugin.factories()[0]
            .create_component(
                ComponentId::try_new("0d6b7e2a-8c41-5f37-a9e2-4b1c6d3f5e70").unwrap(),
                json!({"blocked": true}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    plain.bind_bootstrap(BootstrapPorts::default());
    plain
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    let relay = plain.bootstrap_relay().expect("a source's relay");
    assert_eq!(relay.rereads_after(&after(5)).await.unwrap(), None);
    let error = plain
        .inner
        .call(
            abi::operation::REREAD_CHECK,
            &sdk::wire::encode(&after(5)).unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(panic_code(&error), abi::status::UNSUPPORTED);
}

#[tokio::test(flavor = "current_thread")]
async fn control_panic_wakes_pending_data_and_cannot_be_cleared_by_stop() {
    let plugin = plugin();
    let mut source = initialized_component(
        plugin.factories()[4]
            .create_component(
                ComponentId::try_new("84297d7c-4183-5071-8db7-4f45712bd7aa").unwrap(),
                json!({"count":3}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    source.next().await.unwrap().unwrap();
    let inner = source.inner.clone();
    let mut pending = Box::pin(source.next());
    std::future::poll_fn(|cx| {
        use std::future::Future;
        assert!(pending.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    let request = sdk::wire::encode(&sdk::ControlMessage {
        from: ComponentId::try_new("227abc0d-9226-577d-9d84-59b7b7268427").unwrap(),
        generation: 1,
        direction: sdk::ControlDirection::Upstream,
        notification: sdk::ControlNotification::Custom {
            kind: "panic".into(),
            payload: Value::Null,
        },
    })
    .unwrap();
    let error = inner
        .unit(abi::operation::CONTROL, &request)
        .await
        .unwrap_err();
    assert_eq!(panic_code(&error), abi::status::PANICKED);
    let error = tokio::time::timeout(Duration::from_secs(2), pending)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(panic_code(&error), abi::status::PANICKED);
    source
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
    assert_eq!(
        panic_code(
            &source
                .start(&drasi_lib::test_support::lifecycle_contexts::start())
                .await
                .unwrap_err()
        ),
        abi::status::PANICKED
    );
}

#[tokio::test(flavor = "current_thread")]
async fn real_c_interfaces_preserve_envelopes_configuration_and_service_lifecycle() {
    let plugin = plugin();
    assert_eq!(plugin.metadata().abi_version, abi::ABI_VERSION);
    assert_eq!(plugin.transactional_factories().len(), 1);
    let mut source = initialized_component(
        plugin.factories()[0]
            .create_component(
                ComponentId::try_new("aa989511-472e-5619-b05c-e1f51dbefd73").unwrap(),
                json!({"count":2}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    let mut model = initialized_component(
        plugin.factories()[1]
            .create_component(
                ComponentId::try_new("a39a8c15-faa9-556c-9da7-6ebbcbc88c98").unwrap(),
                json!({}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    let mut reaction = initialized_component(
        plugin.factories()[2]
            .create_component(
                ComponentId::try_new("5c20e1ac-6325-5907-95da-f24b88eb0ad4").unwrap(),
                json!({}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(source.configuration().unwrap()["seen"], 0);
    assert!(
        source.next().await.is_err(),
        "data before successful start is not accepted"
    );
    source
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    model
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    for sequence in 1..=2 {
        let original = source.next().await.unwrap().unwrap();
        let outputs = model
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in").unwrap(),
                envelope: original.envelope.clone(),
            })
            .await
            .unwrap();
        assert_eq!(outputs[0].envelope.system().sequence(), sequence);
        assert_eq!(
            outputs[0].envelope.lineage().unwrap().envelope_id(),
            original.envelope.id()
        );
        assert_eq!(outputs[0].envelope.annotations().entries().count(), 1);
        reaction
            .handle(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in").unwrap(),
                envelope: outputs[0].envelope.clone(),
            })
            .await
            .unwrap();
        model.delivery_completed(&outputs).await.unwrap();
    }
    assert!(source.next().await.unwrap().is_none());
    assert_eq!(source.configuration().unwrap()["seen"], 2);
    assert_eq!(reaction.configuration().unwrap()["seen"], 2);
    source
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
    model
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
    reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
    let mut service = initialized_component(
        plugin.factories()[3]
            .create_component(
                ComponentId::try_new("4c7ff434-671a-587b-a3f8-4e33cfc6090d").unwrap(),
                json!({}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    service
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    service.run().await.unwrap();
    service
        .pause(&drasi_lib::test_support::lifecycle_contexts::pause())
        .await
        .unwrap();
    service
        .resume(&drasi_lib::test_support::lifecycle_contexts::resume())
        .await
        .unwrap();
    assert_eq!(service.configuration().unwrap()["seen"], 1);
    service
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
}

#[tokio::test]
async fn failures_cancellation_and_schema_validation_are_not_success() {
    let plugin = plugin();
    let source = &plugin.factories()[0];
    for config in [
        json!({"count":"bad"}),
        json!({"fail_create":true}),
        json!({"wrong_descriptor":true}),
    ] {
        assert!(source
            .create_component(
                ComponentId::try_new("0c20c829-5979-5705-972f-b031a1849264").unwrap(),
                config
            )
            .is_err());
    }
    let mut failing = initialized_component(
        source
            .create_component(
                ComponentId::try_new("d4958dcf-b97e-51c9-ab3f-e168524ceb59").unwrap(),
                json!({"fail_start":true}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    assert!(failing
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .is_err());
    assert!(failing.next().await.is_err());
    let mut blocked = initialized_component(
        source
            .create_component(
                ComponentId::try_new("606cea55-acf0-5d44-93f8-7272edca8963").unwrap(),
                json!({"blocked":true}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    blocked
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(10), blocked.next())
            .await
            .is_err()
    );
    assert_eq!(blocked.configuration().unwrap()["seen"], 0);
    blocked
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
    let original = envelope(
        &ComponentId::try_new("9cce4786-2942-5ef4-b472-1d795da86139").unwrap(),
        1,
    );
    let bytes = blocked.codec.encode(&original).unwrap();
    assert_eq!(blocked.codec.decode(&bytes).unwrap().id(), original.id());
    let ChangeOperation::Added { after, .. } = &original.changes().operations()[0] else {
        unreachable!()
    };
    let payload = after.payload();
    let position = bytes
        .windows(payload.len())
        .position(|window| window == payload.as_ref())
        .unwrap();
    let mut bad = bytes.clone();
    bad[position..position + payload.len()].fill(255);
    assert!(
        blocked.codec.decode(&bad).is_err(),
        "remote producer validator rejects malformed typed record bytes"
    );
    let definition = original.changes().schema().definition();
    let position = bytes
        .windows(definition.len())
        .position(|window| window == definition.as_ref())
        .unwrap();
    let mut bad = bytes.clone();
    bad[position..position + definition.len()].fill(255);
    assert!(blocked.codec.decode(&bad).is_err());
    let field = b"\xa6format";
    let position = bytes
        .windows(field.len())
        .position(|window| window == field)
        .unwrap();
    let mut bad = bytes.clone();
    bad[position + field.len()] = 123;
    assert!(blocked.codec.decode(&bad).is_err());
    let mut model = initialized_component(
        plugin.factories()[1]
            .create_component(
                ComponentId::try_new("a39a8c15-faa9-556c-9da7-6ebbcbc88c98").unwrap(),
                json!({"fail_transform":true}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    model
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    assert!(model
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in").unwrap(),
            envelope: original
        })
        .await
        .is_err());
    model
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
}

#[tokio::test]
async fn deferred_operation_owns_input_after_the_begin_call_returns() {
    let plugin = plugin();
    let mut reaction = initialized_component(
        plugin.factories()[2]
            .create_component(
                ComponentId::try_new("e3f53a0e-18cd-5e38-8f12-4f71f18141c8").unwrap(),
                json!({}),
            )
            .unwrap(),
    )
    .await
    .unwrap();
    reaction
        .start(&drasi_lib::test_support::lifecycle_contexts::start())
        .await
        .unwrap();
    let input = InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").unwrap(),
        envelope: envelope(
            &ComponentId::try_new("9cce4786-2942-5ef4-b472-1d795da86139").unwrap(),
            1,
        ),
    };
    let mut bytes =
        sdk::wire::encode(&sdk::wire::Envelope::input(&input, &reaction.codec).unwrap()).unwrap();
    let operation = reaction
        .inner
        .begin(abi::operation::HANDLE, &bytes, None)
        .unwrap();
    bytes.fill(255);
    drop(bytes);
    assert!(operation.await.unwrap().is_empty());
    assert_eq!(reaction.configuration().unwrap()["seen"], 1);
    reaction
        .stop(&drasi_lib::test_support::lifecycle_contexts::stop())
        .await
        .unwrap();
}

struct NotifyingReaction {
    descriptor: ComponentDescriptor,
    control: Option<ComponentControl>,
    seen: Arc<AtomicUsize>,
}
#[async_trait]
impl Component for NotifyingReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.control = Some(control);
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Reaction for NotifyingReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
        self.seen.fetch_add(1, Ordering::SeqCst);
        self.control
            .as_ref()
            .unwrap()
            .notify_upstream(ControlNotification::Available)?;
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn host_graph_factories_and_control_progress_while_data_is_pending() {
    let plugin = plugin();
    let source = plugin.factories()[4].clone();
    let spec = source
        .specification(
            ComponentId::try_new("28284eed-3726-5eae-a212-da442f924b11").unwrap(),
            json!({"count":3}),
        )
        .unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let reaction = NotifyingReaction {
        descriptor: ComponentDescriptor::try_new(
            ComponentId::try_new("d3125ca4-de71-5853-baf7-cb13e4e5490d").unwrap(),
            vec![port(PortDirection::Input)],
        )
        .unwrap(),
        control: None,
        seen: seen.clone(),
    };
    let mut registry = FactoryRegistry::default();
    plugin.register_factories(&mut registry).unwrap();
    assert!(plugin.register_factories(&mut registry).is_err());
    let mut graph = Graph::builder("plugin-control-test")
        .component(ComponentName::try_new("plugin").unwrap(), spec, source)
        .reaction(
            ComponentName::try_new("reaction").unwrap(),
            Box::new(reaction),
        )
        .connect(
            EdgeDefinition {
                from: Endpoint::new(
                    ComponentId::try_new("28284eed-3726-5eae-a212-da442f924b11").unwrap(),
                    PortId::try_new("out").unwrap(),
                ),
                to: Endpoint::new(
                    ComponentId::try_new("d3125ca4-de71-5853-baf7-cb13e4e5490d").unwrap(),
                    PortId::try_new("in").unwrap(),
                ),
            },
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .bind_stream(
            Endpoint::new(
                ComponentId::try_new("28284eed-3726-5eae-a212-da442f924b11").unwrap(),
                PortId::try_new("out").unwrap(),
            ),
            StreamId::try_new("28284eed-3726-5eae-a212-da442f924b11/out").unwrap(),
        )
        .build()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), graph.start().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen.load(Ordering::SeqCst), 3);
}

#[test]
fn strict_metadata_roles_versions_schema_and_required_fields() {
    let plugin = plugin();
    let mut metadata = plugin.metadata().clone();
    metadata.factories[0].capabilities.semantic_kind = Some(ComponentSemanticKind::ContinuousQuery);
    assert_ne!(metadata.factories[0].role, ComponentRole::ContinuousModel);
    assert!(metadata.validate().is_err());
    let mut json = serde_json::to_value(plugin.metadata()).unwrap();
    json["factories"][0]["role"] = json!("continuousQuery");
    assert!(serde_json::from_value::<PluginMetadata>(json).is_err());
    let mut metadata = plugin.metadata().clone();
    let model = metadata
        .factories
        .iter_mut()
        .find(|factory| {
            factory.role == ComponentRole::ContinuousModel && !factory.capabilities.transactional
        })
        .expect("fixture continuous model factory");
    model.capabilities.semantic_kind = Some(ComponentSemanticKind::ContinuousQuery);
    model.capabilities.output_progress = Some(OutputProgress::Origin);
    assert_eq!(
        model.semantic_kind(),
        ComponentSemanticKind::ContinuousQuery,
        "a continuous model may declare continuous-query semantics"
    );
    let id = ComponentId::try_new("ab0805ae-3611-5039-b178-9fe3a3348ed2").unwrap();
    let descriptor = model.descriptor(id.clone()).unwrap();
    assert_eq!(descriptor.output_progress(), Some(OutputProgress::Origin));
    assert!(model.validate_instance(&descriptor, &id).is_ok());
    assert!(model
        .validate_instance(&descriptor.with_output_progress(OutputProgress::Relay), &id)
        .is_err());
    metadata.validate().unwrap();
    let mut json = serde_json::to_value(&metadata).unwrap();
    let model = json["factories"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|factory| factory["role"] == "continuousModel")
        .unwrap();
    model["capabilities"]["output_progress"] = json!("invalid");
    assert!(serde_json::from_value::<PluginMetadata>(json).is_err());
    let mut metadata = plugin.metadata().clone();
    let source = metadata
        .factories
        .iter_mut()
        .find(|factory| factory.role == ComponentRole::Source)
        .expect("fixture source factory");
    source.capabilities.output_progress = Some(OutputProgress::Relay);
    assert!(metadata.validate().is_err());
    let mut metadata = plugin.metadata().clone();
    let reaction = metadata
        .factories
        .iter_mut()
        .find(|factory| factory.role == ComponentRole::Reaction)
        .expect("fixture reaction factory");
    reaction.capabilities.output_progress = Some(OutputProgress::Origin);
    assert!(metadata.validate().is_err());
    let mut metadata = plugin.metadata().clone();
    metadata.factories[0].capabilities.transactional = true;
    assert!(metadata.validate().is_err());
    let mut metadata = plugin.metadata().clone();
    metadata.factories[0].configuration_version = 0;
    assert!(metadata.validate().is_err());
    let mut metadata = plugin.metadata().clone();
    metadata.schemas.clear();
    assert!(metadata.validate().is_err());
    let mut json = serde_json::to_value(plugin.metadata()).unwrap();
    json.as_object_mut().unwrap().remove("factories");
    assert!(serde_json::from_value::<PluginMetadata>(json).is_err());
    let mut json = serde_json::to_value(plugin.metadata()).unwrap();
    json["factories"][0]["capabilities"]["query_snapshot_outbox"] = json!(true);
    assert!(serde_json::from_value::<PluginMetadata>(json).is_err());
    let mut spec = plugin.factories()[0]
        .specification(
            ComponentId::try_new("aa989511-472e-5619-b05c-e1f51dbefd73").unwrap(),
            json!({}),
        )
        .unwrap();
    spec.configuration_version += 1;
    assert!(ComponentFactory::validate(plugin.factories()[0].as_ref(), &spec).is_err());
}

#[test]
fn transaction_factory_opt_in_and_linear_schema_contract_are_enforced() {
    let plugin = plugin();
    let factory = plugin.transactional_factories().pop().unwrap();
    let mut registry = TransactionalContinuousModelRegistry::default();
    registry.register(factory.clone()).unwrap();
    let mut definition = TransactionModelDefinition {
        graph_id: "plugin-transaction-contract".into(),
        id: ComponentId::try_new("7b39f4a9-9a34-5a19-af64-36f3debf4f77").unwrap(),
        output_stream: StreamId::try_new("container/out").unwrap(),
        steps: ["first", "second"]
            .into_iter()
            .map(|id| TransactionStepDefinition {
                name: id.into(),
                id: component_id(match id {
                    "first" => 1,
                    "second" => 2,
                    _ => unreachable!(),
                }),
                implementation: factory.implementation(),
                configuration_version: 1,
                configuration: json!({}),
            })
            .collect(),
        outbox_capacity: NonZeroUsize::new(2).unwrap(),
    };
    let descriptor = definition.descriptor(&registry).unwrap();
    assert_eq!(descriptor.ports().len(), 2);
    assert_eq!(
        descriptor.ports()[0].schema(),
        GraphChangeCodec::schema().descriptor()
    );
    let participant = factory.create(&definition.steps[0]).unwrap();
    assert_eq!(participant.configuration().unwrap()["seen"], 0);
    assert!(participant.wakeup_source().is_none());
    assert!(!participant.has_pending_emissions());
    definition.steps[0].configuration_version = 2;
    assert!(definition.descriptor(&registry).is_err());
    assert!(
        TransactionalContinuousModelFactory::create(
            plugin.factories()[1].as_ref(),
            &definition.steps[1]
        )
        .is_err(),
        "a plain continuous model cannot opt in by merely claiming a capability"
    );
}

#[test]
fn rejects_missing_or_incompatible_metadata_before_entry() {
    unsafe extern "C" fn no_metadata(out: *mut *const abi::Metadata) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
            drasi_plugin_sdk::__host::transport::write_out(out, std::ptr::null())
        })
    }
    unsafe extern "C" fn must_not_enter(_: *mut abi::PluginHandle) -> abi::Status {
        // Returning an error lets this test fail, without unwinding through C.
        sdk::__host::transport::status_result(Err(sdk::__host::transport::Failure::failed(
            "entry must not execute",
        )))
    }
    assert!(unsafe {
        PluginLibrary::from_entry_points(
            no_metadata,
            must_not_enter,
            crate::plugins::tests::foreign_entry_points(),
        )
    }
    .unwrap_err_string()
    .contains("null"));
    unsafe extern "C" fn failed_definition(_: *mut *const abi::Metadata) -> abi::Status {
        sdk::__host::transport::status_result(Err(sdk::__host::transport::Failure::failed(
            "factory example declares an invalid configuration",
        )))
    }
    assert_eq!(
        unsafe {
            PluginLibrary::from_entry_points(
                failed_definition,
                must_not_enter,
                crate::plugins::tests::foreign_entry_points(),
            )
        }
        .unwrap_err_string(),
        "plugin definition failed: factory example declares an invalid configuration"
    );
    #[repr(transparent)]
    struct SharedMetadata(abi::Metadata);
    unsafe impl Sync for SharedMetadata {}
    static BAD: SharedMetadata = SharedMetadata(abi::Metadata {
        header: abi::Header {
            major: abi::ABI_MAJOR + 1,
            ..abi::Header::new::<abi::Metadata>()
        },
        target: abi::BorrowedBytes::empty(),
        manifest: abi::BorrowedBytes::empty(),
    });
    unsafe extern "C" fn bad_metadata(out: *mut *const abi::Metadata) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
            drasi_plugin_sdk::__host::transport::write_out(out, &BAD.0)
        })
    }
    let error = unsafe {
        PluginLibrary::from_entry_points(
            bad_metadata,
            must_not_enter,
            crate::plugins::tests::foreign_entry_points(),
        )
    }
    .unwrap_err_string();
    assert!(error.contains("incompatible plugin ABI header"));

    const UNSUPPORTED_WIRE_MANIFEST: &[u8] = br#"{"abi_version":"2.0.0","wire_version":3,"plugin":{"id":"unsupported-wire-plugin","version":"1"},"factories":[],"schemas":[]}"#;
    static UNSUPPORTED_WIRE: SharedMetadata = SharedMetadata(abi::Metadata {
        header: abi::Header::new::<abi::Metadata>(),
        target: abi::BorrowedBytes {
            data: sdk::__host::metadata::TARGET.as_ptr(),
            len: sdk::__host::metadata::TARGET.len(),
        },
        manifest: abi::BorrowedBytes {
            data: UNSUPPORTED_WIRE_MANIFEST.as_ptr(),
            len: UNSUPPORTED_WIRE_MANIFEST.len(),
        },
    });
    unsafe extern "C" fn unsupported_wire_metadata(out: *mut *const abi::Metadata) -> abi::Status {
        drasi_plugin_sdk::__host::transport::status_boundary(|| unsafe {
            drasi_plugin_sdk::__host::transport::write_out(out, &UNSUPPORTED_WIRE.0)
        })
    }
    let error = unsafe {
        PluginLibrary::from_entry_points(
            unsupported_wire_metadata,
            must_not_enter,
            crate::plugins::tests::foreign_entry_points(),
        )
    }
    .unwrap_err_string();
    assert!(error.contains("unsupported plugin ABI or wire format"));
}

trait ErrorString {
    fn unwrap_err_string(self) -> String;
}
impl<T, E: std::fmt::Display> ErrorString for std::result::Result<T, E> {
    fn unwrap_err_string(self) -> String {
        match self {
            Ok(_) => panic!("expected failure"),
            Err(error) => error.to_string(),
        }
    }
}
