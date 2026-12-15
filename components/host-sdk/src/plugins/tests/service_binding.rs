// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host services a factory declares are bound together and reach the plugin
//! through its single create entry; only undeclared or missing required
//! services are refused.

use super::*;
use anyhow::Context as _;
use drasi_core::graph::InMemoryStateStore;

const GRAPH: &str = "plugin-service-bindings";
const PRODUCER: u128 = 0x5e4;

fn scope() -> sdk::wire::Scope {
    sdk::wire::Scope {
        instance_id: GRAPH.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}

#[derive(Default)]
struct Received {
    processing: AtomicUsize,
    output_snapshots: AtomicUsize,
}

/// An indexed continuous model that may also read output snapshots: a required
/// and an optional service declared together.
struct Factory(Arc<Received>);

impl sdk::Factory for Factory {
    fn metadata(&self) -> sdk::FactoryMetadata {
        sdk::FactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                "fixture.continuous-model/combined-services",
                "1",
            )
            .unwrap(),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema::default(),
            ports: vec![port(PortDirection::Input), port(PortDirection::Output)],
            completion: None,
            capabilities: sdk::Capabilities {
                indexed_processing: true,
                services: sdk::HostServices {
                    output_snapshot_reads: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        }
    }
    fn configuration(&self) -> sdk::config::Schema {
        sdk::config::Schema::from_published(
            <Self as drasi_plugin_sdk::Factory>::metadata(self).configuration,
            sdk::config::PublishedDetails::default(),
        )
    }
    fn declare(
        &self,
        _: &sdk::wire::DeclareRequest,
    ) -> anyhow::Result<sdk::contracts::InstanceDeclaration> {
        Ok(sdk::contracts::InstanceDeclaration::undeclared())
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _: sdk::ControlSender,
        services: sdk::ServiceBindings,
    ) -> anyhow::Result<sdk::CreatedComponent> {
        let processing = services.processing.context("processing is bound")?;
        self.0.processing.fetch_add(1, Ordering::SeqCst);
        if services.output_snapshots.is_some() {
            self.0.output_snapshots.fetch_add(1, Ordering::SeqCst);
        }
        Ok(sdk::Component::ContinuousModel(Box::new(ContinuousModel {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            _processing: processing,
        }))
        .into())
    }
}

struct ContinuousModel {
    descriptor: ComponentDescriptor,
    _processing: sdk::HostProcessing,
}

#[async_trait]
impl sdk::PluginComponent for ContinuousModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<Value> {
        Ok(json!({}))
    }
    drasi_plugin_sdk::passive_lifecycle!();
}

#[async_trait]
impl sdk::PluginContinuousModel for ContinuousModel {
    async fn transform(&mut self, _: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

fn plugin(received: Arc<Received>) -> anyhow::Result<Arc<PluginLibrary>> {
    Ok(PluginLibrary::from_definition(sdk::PluginDefinition::new(
        "fixture.continuous-model/combined-services",
        "1",
        vec![Arc::new(Factory(received))],
        vec![GraphChangeCodec::schema()],
    )?)?)
}

fn processing() -> Arc<crate::plugins::PluginProcessingResource> {
    Arc::new(crate::plugins::PluginProcessingResource::new(Arc::new(
        InMemoryStateStore,
    )))
}

#[test]
fn declared_services_are_bound_together_through_one_create() -> anyhow::Result<()> {
    let received = Arc::new(Received::default());
    let plugin = plugin(received.clone())?;
    let factory = &plugin.factories()[0];
    let dependencies = &factory.descriptor().dependencies;
    assert_eq!(dependencies["processing"].minimum, 1);
    assert_eq!(dependencies["output_snapshots"].minimum, 0);
    let component = factory.create_component_with_services(
        component_id(PRODUCER),
        json!({}),
        Some(scope()),
        PluginServices {
            processing: Some(processing()),
            ..Default::default()
        },
        Vec::new(),
    )?;
    assert_eq!(received.processing.load(Ordering::SeqCst), 1);
    assert_eq!(received.output_snapshots.load(Ordering::SeqCst), 0);
    drop(component);

    let mut specification = factory.specification(component_id(PRODUCER), json!({}))?;
    for name in ["processing", "output_snapshots"] {
        specification
            .dependencies
            .insert(name.into(), vec![ResourceId::try_new(name)?]);
    }
    factory.validate(&specification)?;
    Ok(())
}

/// The Host reads and writes the store behind each service, so it states
/// the storage service each slot takes: in the kind's lists, and in a
/// declaration for each slot that is bound.
#[test]
fn the_host_states_the_storage_service_of_each_bound_slot() -> anyhow::Result<()> {
    use drasi_contracts::{Capability, Claim};
    let plugin = plugin(Arc::new(Received::default()))?;
    let factory = &plugin.factories()[0];
    let processing = Claim::slot(Capability::IndexedState, "processing");
    let input_progress = Claim::slot(Capability::KeyValueState, "input_progress");
    let lists = drasi_lib::graph::ComponentFactory::kind_capabilities(factory.as_ref());
    assert!(lists.requires.is_empty(), "{lists:?}");
    for claim in [&processing, &input_progress] {
        assert!(lists.may_require.contains(claim), "{claim:?}: {lists:?}");
    }
    // `output_snapshots` is bound to no store.
    assert!(
        !lists
            .may_require
            .iter()
            .any(|claim| claim.site == drasi_contracts::Site::Slot("output_snapshots".into())),
        "{lists:?}"
    );

    let specification = factory.specification(component_id(PRODUCER), json!({}))?;
    let request = sdk::wire::CreateRequest {
        id: component_id(PRODUCER),
        implementation: specification.implementation.clone(),
        configuration_version: specification.configuration_version,
        configuration: json!({}),
        scope: None,
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
    };
    let declare = |bound: &[&str]| {
        factory.declare_request(
            &request,
            &specification.descriptor,
            bound
                .iter()
                .map(|slot| (slot.to_string(), Vec::new()))
                .collect(),
            &[],
        )
    };
    assert!(declare(&[])?.requires.is_empty());
    assert_eq!(
        declare(&["processing"])?.requires,
        std::slice::from_ref(&processing)
    );
    let both = declare(&["processing", "input_progress", "output_snapshots"])?.requires;
    assert_eq!(both.len(), 2, "{both:?}");
    assert!(both.contains(&processing) && both.contains(&input_progress));
    Ok(())
}

#[test]
fn only_undeclared_and_missing_required_services_are_refused() -> anyhow::Result<()> {
    let received = Arc::new(Received::default());
    let plugin = plugin(received.clone())?;
    let factory = &plugin.factories()[0];
    let error = factory
        .create_component_with_services(
            component_id(PRODUCER),
            json!({}),
            Some(scope()),
            PluginServices::default(),
            Vec::new(),
        )
        .err()
        .expect("indexed processing is required");
    assert!(
        error.to_string().contains("indexed processing binding"),
        "{error:#}"
    );
    let error = factory
        .create_component_with_services(
            component_id(PRODUCER),
            json!({}),
            Some(scope()),
            PluginServices {
                processing: Some(processing()),
                source_progress: Some(Arc::new(QuerySourceProgress::new(
                    GRAPH,
                    component_id(0x5e6),
                )?)),
                ..Default::default()
            },
            Vec::new(),
        )
        .err()
        .expect("source progress is not declared");
    assert!(
        error
            .to_string()
            .contains("does not declare source progress"),
        "{error:#}"
    );
    assert_eq!(received.processing.load(Ordering::SeqCst), 0);
    let mut specification = factory.specification(component_id(PRODUCER), json!({}))?;
    assert!(
        factory.validate(&specification).is_err(),
        "the required processing resource is missing"
    );
    specification.dependencies.insert(
        "processing".into(),
        vec![ResourceId::try_new("processing")?],
    );
    specification
        .dependencies
        .insert("admission".into(), vec![ResourceId::try_new("journal")?]);
    let error = factory.validate(&specification).err().unwrap();
    assert!(error.to_string().contains("'admission'"), "{error:#}");
    Ok(())
}
