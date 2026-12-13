// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A definition compiled and applied to a memory instance carries data.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_lib::application::{
    ApplicationReaction, ApplicationSource, ApplicationSourceHandle, PropertyMapBuilder,
};
use drasi_lib::{
    definition::{compile_with_ids, CompileContext, GraphDefinition, GraphDefinitionExt},
    graph::*,
    DrasiLib,
};
use tokio::sync::mpsc;

const INSTANCE: &str = "definition-e2e";

/// A source or reaction built from a definition. The source publishes on
/// the stream DrasiLib derives for it; the reaction records the input labels
/// DrasiLib derives for it.
struct Fixture {
    descriptor: FactoryDescriptor,
    schema: SchemaDescriptor,
    source: Mutex<Option<ApplicationSourceHandle>>,
    reaction: Mutex<Option<mpsc::Receiver<InputEnvelope>>>,
    labels: Mutex<Option<serde_json::Value>>,
}

impl Fixture {
    fn new(role: ComponentRole) -> Arc<Self> {
        let name = if role == ComponentRole::Source {
            "test/definition-source"
        } else {
            "test/definition-reaction"
        };
        Self::reading(role, name, GraphChangeCodec::schema().descriptor().clone())
    }

    /// A source, or a reaction whose input takes records of `schema`.
    fn reading(role: ComponentRole, name: &str, schema: SchemaDescriptor) -> Arc<Self> {
        let (field, setting) = if role == ComponentRole::Source {
            ("stream", "stream")
        } else {
            ("outputs", "inputLabels")
        };
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(name, "1")
                    .expect("definition fixture"),
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from(field),
                        ConfigurationField {
                            value_type: ConfigurationType::Json,
                            required: true,
                            secret: false,
                            constraint: Some(
                                drasi_contracts::ConfigurationConstraint::try_new(
                                    serde_json::json!({"x-drasi-derived": setting}),
                                )
                                .expect("definition fixture"),
                            ),
                        },
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            schema,
            source: Mutex::new(None),
            reaction: Mutex::new(None),
            labels: Mutex::new(None),
        })
    }

    fn is_source(&self) -> bool {
        self.descriptor.role == ComponentRole::Source
    }
}

#[async_trait]
impl ComponentFactory for Fixture {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn describe(&self, context: &ConstructionContext) -> anyhow::Result<ComponentDescription> {
        Ok(if self.is_source() {
            ComponentDescription::new(ProgressPersistence::Volatile).with_outputs(
                &context.specification.descriptor,
                OutputDescription::VOLATILE,
            )
        } else {
            ComponentDescription::undeclared()
        })
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = configuration
            .literal()
            .and_then(|value| value.as_object().cloned())
            .context("a literal configuration object")?
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect();
        self.descriptor.configuration.validate_values(
            &configuration,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )?;
        let source = self.is_source();
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new(if source { "out" } else { "in" })?,
                    if source {
                        PortDirection::Output
                    } else {
                        PortDirection::Input
                    },
                    self.schema.clone(),
                    PipeRequirements::default(),
                )],
            )?
            .with_semantic_kind(if source {
                ComponentSemanticKind::Source
            } else {
                ComponentSemanticKind::Reaction
            }),
            role: self.descriptor.role,
            completion: (!source).then_some(ReactionCompletion::Accepted),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let construct = || -> anyhow::Result<_> {
            let capacity = NonZeroUsize::new(8).context("capacity")?;
            if self.is_source() {
                let stream = context
                    .configuration()
                    .get("stream")
                    .and_then(serde_json::Value::as_str)
                    .context("the derived stream")?;
                let (source, handle) = ApplicationSource::channel(
                    context.instance_id.to_string(),
                    context.graph_id.to_string(),
                    context.component_id.clone(),
                    StreamId::try_new(stream)?,
                    capacity,
                )?;
                *self.source.lock().expect("definition fixture") = Some(handle);
                Ok(ConstructedComponent::source(Box::new(source)))
            } else {
                *self.labels.lock().expect("definition fixture") =
                    context.configuration().get("outputs").cloned();
                let (reaction, receiver) = ApplicationReaction::channel(
                    context.component_id.clone(),
                    self.schema.clone(),
                    capacity,
                )?;
                *self.reaction.lock().expect("definition fixture") = Some(receiver);
                Ok(ConstructedComponent::reaction(Box::new(reaction)))
            }
        };
        construct().map_err(ComponentCreationError::terminal)
    }
}

async fn definition_flows() -> anyhow::Result<()> {
    let source = Fixture::new(ComponentRole::Source);
    let reaction = Fixture::new(ComponentRole::Reaction);
    let mut factories = FactoryRegistry::default();
    factories.register(source.clone())?;
    factories.register(reaction.clone())?;
    let core = DrasiLib::builder()
        .with_id(INSTANCE)
        .with_component_factories(factories.clone())
        .build()
        .await?;
    core.start().await?;
    let definition = GraphDefinition::from_yaml(
        r#"
version: 1
sources:
  orders:
    kind: test/definition-source
reactions:
  watch:
    kind: test/definition-reaction
    inputs: [{from: orders, as: placed}]
"#,
    )?;
    // An instance accepts a new component only with an ID it allocated, so
    // the definition is compiled inside the request that allocates them.
    let compiled = Arc::new(Mutex::new(None));
    let revision = core.desired_configuration()?.revision;
    core.create_managed_components(revision, "seed", {
        let compiled = compiled.clone();
        let factories = factories.clone();
        move |ids| {
            let desired =
                compile_with_ids(&definition, &CompileContext::new(&factories, INSTANCE), ids)
                    .map_err(|error| GraphError::Component {
                        component: ComponentId::generate(),
                        operation: "compile the definition",
                        source: error.into(),
                    })?;
            *compiled.lock().expect("definition fixture") = Some(desired.clone());
            Ok(desired.topology)
        }
    })
    .await?;
    let desired = compiled
        .lock()
        .expect("definition fixture")
        .take()
        .context("the definition was compiled")?;
    let orders = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "orders")
        .context("orders")?
        .descriptor
        .id()
        .clone();
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.applied && status.error.is_none(), "{status:?}");
    let stored = core.desired_configuration()?.desired.topology;
    assert_eq!(stored.components.len(), 2);
    assert_eq!(stored.relationships, desired.topology.relationships);
    for name in ["orders", "watch"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    assert_eq!(
        reaction.labels.lock().expect("definition fixture").clone(),
        Some(serde_json::json!({"placed": {"component": orders.to_string(), "port": "out"}}))
    );
    let input = source
        .source
        .lock()
        .expect("definition fixture")
        .take()
        .context("the source was built")?;
    let mut output = reaction
        .reaction
        .lock()
        .expect("definition fixture")
        .take()
        .context("the reaction was built")?;
    input
        .send_node_insert(
            "order-1",
            vec!["Order"],
            PropertyMapBuilder::new().with_integer("total", 7).build(),
        )
        .await?;
    let received = output.recv().await.context("the reaction closed")?;
    assert_eq!(
        received.envelope.system().stream().as_str(),
        format!("{orders}/out")
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_compiled_definition_carries_data() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(30), definition_flows())
        .await
        .context("the compiled definition did not carry data in time")?
}

/// A Host SDK plugin component, the query plugin, on a durable store the
/// definition declares: its `processing` slot is bound to a `processing`
/// entry on the store, the Host SDK resolver builds it, and it starts.
async fn plugin_on_a_declared_store() -> anyhow::Result<()> {
    use drasi_host_sdk::management::{ApplicationProvider, HostManagementResources};
    let directory = tempfile::tempdir()?;
    let source = Fixture::new(ComponentRole::Source);
    let reaction = Fixture::reading(
        ComponentRole::Reaction,
        "test/definition-results",
        QueryChangeCodec::schema().descriptor().clone(),
    );
    let mut factories = crate::support::query::registry();
    factories.register(source.clone())?;
    factories.register(reaction.clone())?;
    let resources = HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?
    .with_application_provider(
        "main",
        ApplicationProvider::Indexes(Arc::new(drasi_index_rocksdb::testing::provider(
            directory.path(),
        ))),
    )?;
    let core = DrasiLib::builder()
        .with_id(INSTANCE)
        .with_component_factories(factories.clone())
        .with_management_resources(Arc::new(resources))
        .build()
        .await?;
    core.start().await?;
    let definition = GraphDefinition::from_yaml(
        r#"
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: test/definition-source}
transformers:
  big:
    kind: drasi.query/indexed
    storage: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
reactions:
  watch: {kind: test/definition-results, inputs: [big]}
"#,
    )?;
    let compiled = Arc::new(Mutex::new(None));
    let revision = core.desired_configuration()?.revision;
    core.create_managed_components(revision, "seed", {
        let compiled = compiled.clone();
        let factories = factories.clone();
        move |ids| {
            let desired =
                compile_with_ids(&definition, &CompileContext::new(&factories, INSTANCE), ids)
                    .map_err(|error| GraphError::Component {
                        component: ComponentId::generate(),
                        operation: "compile the definition",
                        source: error.into(),
                    })?;
            *compiled.lock().expect("definition fixture") = Some(desired.clone());
            Ok(desired.topology)
        }
    })
    .await?;
    let desired = compiled
        .lock()
        .expect("definition fixture")
        .take()
        .context("the definition was compiled")?;
    let big = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "big")
        .context("big")?;
    let ComponentConstruction::Factory(specification) = &big.construction else {
        anyhow::bail!("the query has a factory");
    };
    let processing = ResourceId::try_new(format!("processing/{}", big.descriptor.id()))?;
    assert_eq!(
        specification.dependencies["processing"],
        vec![processing.clone()]
    );
    assert_eq!(
        desired.topology.resource_dependencies[&processing],
        std::collections::BTreeMap::from([(
            ResourceId::try_new("storage/main")?,
            ResourceRole::IndexBackend
        )])
    );
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.applied && status.error.is_none(), "{status:?}");
    // The query's processing resource resolves on the store and it starts.
    // Its input is not checked here: the query kind's declared-query face
    // publishes `inputs` without the derived marker, so a definition does
    // not fill it yet.
    for name in ["orders", "big", "watch"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_plugin_on_a_declared_durable_store_runs() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), plugin_on_a_declared_store())
        .await
        .context("the plugin on a declared store did not run in time")?
}
