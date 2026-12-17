// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One declaration per capability, validated when the plugin is defined; all
//! bound Host services delivered together through the single create entry;
//! capability hooks required by their typed handlers.

use super::super::*;
use crate::lifecycle::{DisposeReason, StateIntent, StopMode};
use async_trait::async_trait;
use drasi_contracts::{
    ComponentDescriptor, ComponentId, ComponentRole, GraphChangeCodec, ImplementationIdentity,
    InputEnvelope, OutputEnvelope, PipeRequirements, PortDescriptor, PortId,
};
use std::sync::atomic::AtomicUsize;

const ID: &str = "3a1c51a4-5d9d-4f1b-93a0-7a1e22f5d4c1";

fn port(name: &str, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new(name).unwrap(),
        direction,
        GraphChangeCodec::schema().descriptor().clone(),
        PipeRequirements::default(),
    )
}

/// What a test factory declares and implements, independently.
#[derive(Clone, Default)]
struct Shape {
    role: Option<ComponentRole>,
    services: crate::HostServices,
    capabilities: crate::Capabilities,
    credentials: bool,
    coordination: bool,
    inventory: bool,
    described: bool,
    /// The metadata publishes no configuration instead of `configuration()`'s.
    unpublished: bool,
    durable_handler: bool,
    continuation_handler: bool,
    wakeup_handler: bool,
    batch_handler: bool,
}

#[derive(Default)]
struct Seen {
    processing: AtomicUsize,
    snapshots: AtomicUsize,
    durable_deliveries: AtomicUsize,
    base_deliveries: AtomicUsize,
}

struct ShapedFactory {
    shape: Shape,
    seen: Arc<Seen>,
}

impl crate::ActivationCredentialEndpoint for ShapedFactory {
    fn activation_credential_context(
        &self,
        _: &CreateRequest,
    ) -> anyhow::Result<crate::ActivationCredentialContext> {
        anyhow::bail!("not inspected in these tests")
    }
}

#[async_trait]
impl crate::OwnedStateInventory for ShapedFactory {
    async fn list(
        &self,
        _: &CreateRequest,
        query: &drasi_contracts::OwnedStateQuery,
    ) -> anyhow::Result<Vec<drasi_contracts::OwnedStateEntry>> {
        Ok(query
            .candidates
            .iter()
            .map(|owner| drasi_contracts::OwnedStateEntry::owned(owner.as_str(), owner.clone()))
            .collect())
    }
    async fn erase(
        &self,
        _: &CreateRequest,
        _: &drasi_contracts::OwnedStateEntry,
    ) -> anyhow::Result<()> {
        Ok(())
    }
}

impl crate::SourceBootstrapCoordination for ShapedFactory {
    fn create_bootstrap_coordinator(
        &self,
        _: &CreateRequest,
        _: crate::SourceBootstrapProgress,
    ) -> anyhow::Result<Arc<dyn crate::PluginSourceBootstrapCoordinator>> {
        anyhow::bail!("not coordinated in these tests")
    }
}

impl Factory for ShapedFactory {
    fn metadata(&self) -> FactoryMetadata {
        let role = self.shape.role.unwrap_or(ComponentRole::ContinuousModel);
        FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                format!(
                    "fixture.{}/services",
                    drasi_contracts::Role::from(role).kebab()
                ),
                "1",
            )
            .unwrap(),
            role,
            configuration_version: 1,
            configuration: if self.shape.unpublished {
                crate::config::Schema::new([]).published()
            } else {
                self.configuration().published()
            },
            ports: match role {
                ComponentRole::Source => vec![port("out", PortDirection::Output)],
                ComponentRole::Reaction => vec![port("in", PortDirection::Input)],
                _ => vec![
                    port("in", PortDirection::Input),
                    port("out", PortDirection::Output),
                ],
            },
            completion: (role == ComponentRole::Reaction)
                .then_some(drasi_contracts::ReactionCompletion::Handled),
            capabilities: crate::Capabilities {
                services: self.shape.services.clone(),
                ..self.shape.capabilities.clone()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }
    fn configuration(&self) -> crate::config::Schema {
        let description = if self.shape.described {
            "A test value."
        } else {
            ""
        };
        crate::config::Schema::new([crate::config::Field::new(
            "value",
            crate::config::ValueType::Integer,
            false,
            description,
        )])
    }
    fn declare(
        &self,
        _: &crate::wire::DeclareRequest,
    ) -> anyhow::Result<crate::contracts::InstanceDeclaration> {
        Ok(crate::contracts::InstanceDeclaration::undeclared())
    }
    fn activation_credentials(&self) -> Option<&dyn crate::ActivationCredentialEndpoint> {
        self.shape
            .credentials
            .then_some(self as &dyn crate::ActivationCredentialEndpoint)
    }
    fn owned_state_inventory(&self) -> Option<&dyn crate::OwnedStateInventory> {
        self.shape
            .inventory
            .then_some(self as &dyn crate::OwnedStateInventory)
    }
    fn bootstrap_coordination(&self) -> Option<&dyn crate::SourceBootstrapCoordination> {
        self.shape
            .coordination
            .then_some(self as &dyn crate::SourceBootstrapCoordination)
    }
    fn create(
        &self,
        request: &CreateRequest,
        _: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        if services.processing.is_some() {
            self.seen.processing.fetch_add(1, Ordering::SeqCst);
        }
        if services.output_snapshots.is_some() {
            self.seen.snapshots.fetch_add(1, Ordering::SeqCst);
        }
        let model = Box::new(ShapedModel {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            durable_handler: self.shape.durable_handler,
            continuation_handler: self.shape.continuation_handler,
            wakeup_handler: self.shape.wakeup_handler,
            batch_handler: self.shape.batch_handler,
            seen: self.seen.clone(),
        });
        Ok(if self.shape.role == Some(ComponentRole::Reaction) {
            Component::Reaction(model)
        } else {
            Component::ContinuousModel(model)
        }
        .into())
    }
}

struct ShapedModel {
    descriptor: ComponentDescriptor,
    durable_handler: bool,
    continuation_handler: bool,
    wakeup_handler: bool,
    batch_handler: bool,
    seen: Arc<Seen>,
}

#[async_trait]
impl PluginComponent for ShapedModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({}))
    }
    crate::passive_lifecycle!();
}

#[async_trait]
impl crate::PluginDurableOutput for ShapedModel {
    async fn delivery_completed(&mut self, _: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.seen.durable_deliveries.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn resume_delivery(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl PluginContinuousModel for ShapedModel {
    fn durable_output(&mut self) -> Option<&mut dyn crate::PluginDurableOutput> {
        self.durable_handler
            .then_some(self as &mut dyn crate::PluginDurableOutput)
    }
    async fn delivery_completed(&mut self, _: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.seen.base_deliveries.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn transform(&mut self, _: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }

    fn continuations(&mut self) -> Option<&mut dyn crate::PluginContinuations> {
        if self.continuation_handler {
            Some(self)
        } else {
            None
        }
    }

    fn wakeups(&mut self) -> Option<&mut dyn crate::PluginWakeups> {
        if self.wakeup_handler {
            Some(self)
        } else {
            None
        }
    }
}

struct NeverWakes;

#[async_trait]
impl drasi_contracts::WakeupSource for NeverWakes {
    async fn wait(&self) -> anyhow::Result<()> {
        std::future::pending().await
    }
    async fn has_pending(&self) -> anyhow::Result<bool> {
        Ok(false)
    }
}

#[async_trait]
impl crate::PluginWakeups for ShapedModel {
    fn wakeup_source(&self) -> Arc<dyn drasi_contracts::WakeupSource> {
        Arc::new(NeverWakes)
    }

    async fn on_wakeup(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl crate::PluginReaction for ShapedModel {
    fn completion(&self) -> drasi_contracts::ReactionCompletion {
        drasi_contracts::ReactionCompletion::Handled
    }

    async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }

    fn batching(&mut self) -> Option<&mut dyn crate::PluginReactionBatching> {
        if self.batch_handler {
            Some(self)
        } else {
            None
        }
    }
}

#[async_trait]
impl crate::PluginReactionBatching for ShapedModel {
    fn policy(&self) -> anyhow::Result<Option<drasi_contracts::ReactionBatching>> {
        Ok(None)
    }

    async fn handle_batch(&mut self, _: Vec<InputEnvelope>) -> anyhow::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl crate::PluginContinuations for ShapedModel {
    fn has_pending_emissions(&self) -> bool {
        false
    }

    async fn continue_transform(&mut self) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

fn define(shape: Shape) -> anyhow::Result<PluginDefinition> {
    define_with(shape, Arc::default())
}

fn define_with(shape: Shape, seen: Arc<Seen>) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        "fixture-services",
        "1",
        vec![Arc::new(ShapedFactory { shape, seen })],
        vec![GraphChangeCodec::schema()],
    )
}

fn described() -> Shape {
    Shape {
        described: true,
        ..Shape::default()
    }
}

fn refusal(shape: Shape) -> String {
    format!(
        "{:#}",
        define(shape).err().expect("the definition must be refused")
    )
}

#[test]
fn a_claimed_factory_implementation_that_is_missing_is_refused_when_defined() {
    define(described()).expect("a consistent factory is accepted");
    let source = || Shape {
        role: Some(ComponentRole::Source),
        services: crate::HostServices {
            source_progress: true,
            bootstrap_coordination: true,
            ..Default::default()
        },
        coordination: true,
        ..described()
    };
    define(source()).expect("declared coordination with its implementation");
    let error = refusal(Shape {
        coordination: false,
        ..source()
    });
    assert!(
        error.contains("bootstrap coordination is declared"),
        "{error}"
    );
    let error = refusal(Shape {
        credentials: true,
        ..described()
    });
    assert!(
        error.contains("activation credentials is not declared"),
        "{error}"
    );
    let error = refusal(Shape {
        services: crate::HostServices {
            activation_credentials: true,
            ..Default::default()
        },
        ..described()
    });
    assert!(
        error.contains("activation credentials is declared"),
        "{error}"
    );
    // The Host plans every change from the fingerprints; the update modes
    // list only the live boundaries, and Recreate is not one.
    let error = refusal(Shape {
        capabilities: crate::Capabilities {
            update_modes: vec![crate::contracts::ComponentUpdateMode::Recreate],
            ..Default::default()
        },
        ..described()
    });
    assert!(error.contains("Recreate is always possible"), "{error}");
}

#[test]
fn an_owned_state_inventory_is_declared_with_its_implementation_and_erasure() {
    let inventory = |declared: bool, erases: bool, implemented: bool| Shape {
        capabilities: crate::Capabilities {
            owned_state_inventory: declared,
            erases_owned_state: erases,
            ..Default::default()
        },
        inventory: implemented,
        ..described()
    };
    define(inventory(true, true, true)).expect("a declared and implemented inventory");
    for (shape, reason) in [
        (
            inventory(true, true, false),
            "owned-state inventory (owned_state_inventory) is declared",
        ),
        (
            inventory(false, true, true),
            "owned-state inventory (owned_state_inventory) is not declared",
        ),
        (inventory(true, false, true), "requires erases_owned_state"),
    ] {
        let error = refusal(shape);
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn configuration_must_describe_every_field_and_match_the_metadata() {
    let error = refusal(Shape::default());
    assert!(
        error.contains("configuration field value has no description"),
        "{error}"
    );
    let error = refusal(Shape {
        unpublished: true,
        ..described()
    });
    assert!(
        error.contains("differs from its declared configuration"),
        "{error}"
    );
}

#[test]
fn only_contradictory_service_declarations_are_refused_when_defined() {
    let source = |services| Shape {
        role: Some(ComponentRole::Source),
        services,
        ..described()
    };
    for (services, reason) in [
        (
            crate::HostServices {
                source_admission: true,
                source_progress: true,
                ..Default::default()
            },
            "source admission owns the source's replay",
        ),
        (
            crate::HostServices {
                bootstrap_coordination: true,
                ..Default::default()
            },
            "bootstrap coordination requires a source declaring source progress",
        ),
    ] {
        let error = refusal(source(services));
        assert!(error.contains(reason), "{error}");
    }
    // A coordinated source is constructed by its coordinator, which receives
    // the bound services; component state is refused beside coordination,
    // and on-demand credentials are declared with it.
    let coordinated = |component_state, credentials| Shape {
        coordination: true,
        ..source(crate::HostServices {
            source_progress: true,
            bootstrap_coordination: true,
            component_state,
            credentials,
            ..Default::default()
        })
    };
    let error = refusal(coordinated(true, false));
    assert!(
        error.contains("bootstrap coordination cannot also declare component state"),
        "{error}"
    );
    define(coordinated(false, true))
        .expect("a coordinated source may also declare on-demand credentials");
    let reaction = |services| Shape {
        role: Some(ComponentRole::Reaction),
        services,
        ..described()
    };
    let error = refusal(reaction(crate::HostServices {
        delivery_reaction: Some(crate::DeliveryReactionMode::External),
        reaction_batching: true,
        ..Default::default()
    }));
    assert!(
        error.contains("cannot also declare Host-owned batching"),
        "{error}"
    );
    // Services that do not contradict each other are declared together.
    define(reaction(crate::HostServices {
        delivery_reaction: Some(crate::DeliveryReactionMode::External),
        output_snapshot_reads: true,
        ..Default::default()
    }))
    .expect("a subscriber may also read output snapshots");
    define(reaction(crate::HostServices {
        reaction_batching: true,
        output_snapshot_reads: true,
        ..Default::default()
    }))
    .expect("a batching reaction may also read output snapshots");
    // Role rules are declared facts too.
    let error = refusal(Shape {
        services: crate::HostServices {
            source_progress: true,
            ..Default::default()
        },
        ..described()
    });
    assert!(
        error.contains("source progress requires a source"),
        "{error}"
    );
}

/// An indexed continuous model with durable output, plus `services`.
fn durable(services: crate::HostServices) -> Shape {
    Shape {
        services,
        capabilities: crate::Capabilities {
            indexed_processing: true,
            committed_input_progress: Some(PortId::try_new("in").unwrap()),
            durable_output: true,
            continuations: true,
            startup_continuation: true,
            ..Default::default()
        },
        durable_handler: true,
        continuation_handler: true,
        ..described()
    }
}

// Inert Host service tables: construction retains and releases them only.
unsafe extern "C" fn retain(_: *mut c_void) {}
unsafe extern "C" fn release(_: *mut c_void) {}
unsafe extern "C" fn run(
    _: *mut c_void,
    _: *const abi::processing::ProcessingWork,
    _: *mut abi::OperationHandle,
) -> abi::Status {
    transport::status_result(Err(Failure::protocol("inert processing")))
}
unsafe extern "C" fn open(
    _: *mut c_void,
    _: BorrowedBytes,
    _: *mut abi::output_snapshots::OutputSnapshotHandle,
) -> abi::Status {
    transport::status_result(Err(Failure::protocol("inert snapshots")))
}

static CONTEXT: u8 = 0;

fn processing_table() -> abi::processing::Processing {
    abi::processing::Processing {
        header: abi::Header::new::<abi::processing::Processing>(),
        context: (&CONTEXT as *const u8).cast_mut().cast(),
        retain: Some(retain),
        release: Some(release),
        run: Some(run),
    }
}

fn snapshots_table() -> abi::output_snapshots::OutputSnapshots {
    abi::output_snapshots::OutputSnapshots {
        header: abi::Header::new::<abi::output_snapshots::OutputSnapshots>(),
        context: (&CONTEXT as *const u8).cast_mut().cast(),
        retain: Some(retain),
        release: Some(release),
        open: Some(open),
    }
}

struct RawComponent(abi::ComponentHandle);

impl RawComponent {
    async fn run(&self, code: u32, input: &[u8]) -> Result<Vec<u8>, Failure> {
        let mut operation = abi::OperationHandle::null();
        unsafe {
            transport::take_status((*self.0.vtable).begin.expect("component begin")(
                self.0.state,
                code,
                BorrowedBytes::new(input),
                std::ptr::null(),
                &mut operation,
            ))?;
            Ok(transport::OperationFuture::new(operation)?.await?.to_vec())
        }
    }
}

impl Drop for RawComponent {
    fn drop(&mut self) {
        unsafe { (*self.0.vtable).release.expect("component release")(self.0.state) }
    }
}

/// Construct through the single ABI create entry with `bindings`.
fn create(
    definition: PluginDefinition,
    bindings: abi::services::ServiceBindings,
) -> anyhow::Result<RawComponent> {
    let exported = ExportedPlugin::new(definition)?;
    let metadata = exported.state.definition.metadata.factories[0].clone();
    let request = wire::encode(&CreateRequest {
        id: ComponentId::try_new(ID)?,
        implementation: metadata.implementation,
        configuration_version: 1,
        configuration: serde_json::json!({}),
        scope: Some(crate::wire::Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    })?;
    let mut plugin = abi::PluginHandle::null();
    let mut factory = abi::FactoryHandle::null();
    let mut component = abi::ComponentHandle::null();
    let result = unsafe {
        exported.entry(&mut plugin)?;
        transport::take_status((*plugin.vtable).factory.expect("factory")(
            plugin.state,
            0,
            &mut factory,
        ))?;
        let result = transport::take_status((*factory.vtable).create.expect("create")(
            factory.state,
            BorrowedBytes::new(&request),
            &bindings,
            &mut component,
        ));
        (*factory.vtable).release.expect("factory release")(factory.state);
        (*plugin.vtable).release.expect("plugin release")(plugin.state);
        result
    };
    result?;
    Ok(RawComponent(component))
}

fn lifecycle(code: u32) -> Vec<u8> {
    let context = wire::LifecycleRequest::new("service-operation", ID, 1);
    wire::encode(&match code {
        abi::operation::STOP => context.with_stop_mode(StopMode::Drain),
        abi::operation::DISPOSE => {
            context.with_dispose(DisposeReason::Shutdown, StateIntent::Preserve, 1)
        }
        _ => context,
    })
    .unwrap()
}

#[test]
fn every_bound_service_reaches_create_together() -> anyhow::Result<()> {
    let seen = Arc::new(Seen::default());
    let processing = processing_table();
    let snapshots = snapshots_table();
    let _component = create(
        define_with(
            durable(crate::HostServices {
                output_snapshot_reads: true,
                ..Default::default()
            }),
            seen.clone(),
        )?,
        abi::services::ServiceBindings {
            processing: &processing,
            output_snapshots: &snapshots,
            ..abi::services::ServiceBindings::none()
        },
    )?;
    assert_eq!(seen.processing.load(Ordering::SeqCst), 1);
    assert_eq!(seen.snapshots.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn undeclared_and_missing_required_services_are_refused() -> anyhow::Result<()> {
    let processing = processing_table();
    let snapshots = snapshots_table();
    let error = create(
        define(durable(crate::HostServices::default()))?,
        abi::services::ServiceBindings {
            processing: &processing,
            output_snapshots: &snapshots,
            ..abi::services::ServiceBindings::none()
        },
    )
    .err()
    .expect("snapshots are not declared");
    assert!(
        format!("{error:#}").contains("does not declare output snapshot reads"),
        "{error:#}"
    );
    let error = create(
        define(durable(crate::HostServices::default()))?,
        abi::services::ServiceBindings::none(),
    )
    .err()
    .expect("indexed processing is required");
    assert!(
        format!("{error:#}").contains("indexed processing binding"),
        "{error:#}"
    );
    Ok(())
}

#[test]
fn a_durable_output_continuous_model_must_provide_its_delivery_handler() -> anyhow::Result<()> {
    let processing = processing_table();
    let error = create(
        define(Shape {
            durable_handler: false,
            ..durable(crate::HostServices::default())
        })?,
        abi::services::ServiceBindings {
            processing: &processing,
            ..abi::services::ServiceBindings::none()
        },
    )
    .err()
    .expect("a durable continuous model without its handler is refused");
    assert!(
        format!("{error:#}").contains("durable output handler"),
        "{error:#}"
    );
    let error = create(
        define(Shape {
            durable_handler: true,
            ..described()
        })?,
        abi::services::ServiceBindings::none(),
    )
    .err()
    .expect("an undeclared durable handler is refused");
    assert!(
        format!("{error:#}").contains("durable output handler"),
        "{error:#}"
    );
    Ok(())
}

#[test]
fn capability_hooks_are_present_exactly_when_declared() -> anyhow::Result<()> {
    let model = |capabilities: crate::Capabilities, handlers: [bool; 2]| Shape {
        capabilities,
        continuation_handler: handlers[0],
        wakeup_handler: handlers[1],
        ..described()
    };
    let continuations = crate::Capabilities {
        continuations: true,
        ..Default::default()
    };
    let wakeups = crate::Capabilities {
        wakeups: true,
        ..Default::default()
    };
    let reaction = |reaction_batching, batch_handler| Shape {
        role: Some(ComponentRole::Reaction),
        services: crate::HostServices {
            reaction_batching,
            ..Default::default()
        },
        batch_handler,
        ..described()
    };
    for (shape, refusal) in [
        (
            model(continuations.clone(), [false, false]),
            "continuation handler",
        ),
        (
            model(Default::default(), [true, false]),
            "continuation handler",
        ),
        (model(wakeups.clone(), [false, false]), "wakeup handler"),
        (model(Default::default(), [false, true]), "wakeup handler"),
        (reaction(true, false), "batch handler"),
        (reaction(false, true), "batch handler"),
    ] {
        let error = create(define(shape)?, abi::services::ServiceBindings::none())
            .err()
            .expect("a handler that differs from its declaration is refused");
        assert!(format!("{error:#}").contains(refusal), "{error:#}");
    }
    for shape in [
        model(continuations, [true, false]),
        model(wakeups, [false, true]),
        reaction(true, true),
    ] {
        create(define(shape)?, abi::services::ServiceBindings::none())?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn delivery_completion_reaches_the_durable_handler_not_the_silent_default(
) -> anyhow::Result<()> {
    use abi::operation::{DELIVERY_COMPLETED, DISPOSE, INITIALIZE, START, STOP};
    let processing = processing_table();
    for durable_output in [true, false] {
        let seen = Arc::new(Seen::default());
        let shape = if durable_output {
            durable(crate::HostServices::default())
        } else {
            described()
        };
        let processing_binding = if durable_output {
            &processing as *const _
        } else {
            std::ptr::null()
        };
        let component = create(
            define_with(shape, seen.clone())?,
            abi::services::ServiceBindings {
                processing: processing_binding,
                ..abi::services::ServiceBindings::none()
            },
        )?;
        component.run(INITIALIZE, &lifecycle(INITIALIZE)).await?;
        component.run(START, &lifecycle(START)).await?;
        let none: Vec<wire::Envelope> = Vec::new();
        component
            .run(DELIVERY_COMPLETED, &wire::encode(&none)?)
            .await?;
        assert_eq!(
            seen.durable_deliveries.load(Ordering::SeqCst),
            usize::from(durable_output)
        );
        assert_eq!(
            seen.base_deliveries.load(Ordering::SeqCst),
            usize::from(!durable_output)
        );
        component.run(STOP, &lifecycle(STOP)).await?;
        component.run(DISPOSE, &lifecycle(DISPOSE)).await?;
    }
    Ok(())
}
