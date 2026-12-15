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
            "test.source/definition"
        } else {
            "test.reaction/definition"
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

    fn declare(
        &self,

        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(if self.is_source() {
            InstanceDeclaration::origin_outputs(&context.specification.descriptor, false)
        } else {
            InstanceDeclaration::undeclared()
        })
    }
    fn kind_capabilities(&self) -> KindCapabilities {
        if self.is_source() {
            KindCapabilities::origin_outputs()
        } else {
            KindCapabilities::new()
        }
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
    kind: test.source/definition
reactions:
  watch:
    kind: test.reaction/definition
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
        "test.reaction/definition-results",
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
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: test.source/definition}
continuousModels:
  big:
    kind: drasi.continuous-model/query
    stateStore: main
    # The source numbers its changes again in each process: the query
    # restarts from it through a persistent lossless channel (M1.a).
    inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 64}}]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
reactions:
  watch: {kind: test.reaction/definition-results, inputs: [big]}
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
            ResourceId::try_new("state-store/main")?,
            ResourcePurpose::StateStore
        )])
    );
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.applied && status.error.is_none(), "{status:?}");
    // The query's processing resource resolves on the store and it starts.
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

/// The query kind's settings that DrasiLib derives from the graph.
async fn derived_query_settings() -> anyhow::Result<()> {
    use crate::support::definition;
    const GRAPH: &str = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  big:
    kind: drasi.continuous-model/query
    publication: nonAtomic
    inputs: [{from: orders, config: {nodes: [Order]}}]
    config:
      query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"
      language: ${env:DRASI_DEFINITION_TEST_UNSET_LANGUAGE:-cypher}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [big]}
"#;
    // An author never writes a derived setting.
    let error = definition::builder(&GRAPH.replace(
        "      language:",
        "      stream: elsewhere\n      language:",
    ))
    .build()
    .await
    .err()
    .context("an authored derived setting is refused")?;
    let message = format!("{error:#}");
    assert!(
        message.contains("continuousModels.big.config.stream") && message.contains("derived"),
        "{message}"
    );

    let application = definition::Application::default();
    let core = application
        .reaction(
            application.source(definition::builder(GRAPH), "orders"),
            "watch",
        )
        .build()
        .await?;
    let desired = core.desired_configuration()?.desired;
    let big = desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "big")
        .context("big")?;
    let ComponentConstruction::Factory(specification) = &big.construction else {
        anyhow::bail!("the query has a factory");
    };
    let setting = |name: &str| specification.configuration.get(name).cloned();
    let orders = definition::id(&core, "orders");
    assert_eq!(
        setting("inputs"),
        Some(ConfigurationValue::Literal(serde_json::json!([
            {"component": orders.to_string(), "port": "out", "nodes": ["Order"]}
        ])))
    );
    assert_eq!(
        setting("stream"),
        Some(ConfigurationValue::Literal(serde_json::json!(format!(
            "{}/out",
            big.descriptor.id()
        ))))
    );
    assert_eq!(
        setting("bootstrap"),
        Some(ConfigurationValue::Literal(serde_json::json!(false)))
    );
    assert_eq!(
        setting("volatile"),
        Some(ConfigurationValue::Literal(serde_json::json!(true)))
    );
    assert_eq!(
        setting("publication"),
        Some(ConfigurationValue::Literal(serde_json::json!("nonAtomic")))
    );
    // The plugin's own form keeps a reference until the query is built.
    assert!(
        matches!(
            setting("language"),
            Some(ConfigurationValue::Fallback { ref key, .. })
                if key.as_ref() == "env:DRASI_DEFINITION_TEST_UNSET_LANGUAGE"
        ),
        "{:?}",
        setting("language")
    );
    core.start().await?;
    for name in ["orders", "big", "watch"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    application
        .input("orders")
        .send_node_insert(
            "order-1",
            vec!["Order"],
            PropertyMapBuilder::new().with_integer("total", 7).build(),
        )
        .await?;
    let received = application
        .output("watch")
        .recv()
        .await
        .context("the reaction closed")?;
    assert_eq!(
        received.envelope.system().stream().as_str(),
        format!("{}/out", big.descriptor.id())
    );
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_definition_fills_the_query_kinds_derived_settings() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), derived_query_settings())
        .await
        .context("the definition's query did not carry data in time")?
}

/// A definition's application store, supplied by the builder's index
/// provider of the same name, ahead of the host resolver's.
async fn builder_supplied_store() -> anyhow::Result<()> {
    use crate::support::definition;
    // Data on `main` is found again after a restart only under the same
    // IDs: with a memory configuration store, each writes its `id` (M1.i).
    const GRAPH: &str = r#"
version: 1
instance:
  allowExternalComponentIds: true
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {id: 00000000-0000-4000-8000-0000000000b1, kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  big:
    id: 00000000-0000-4000-8000-0000000000b2
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total"}
"#;
    let application = definition::Application::default();
    // Neither the builder nor the host's resolver supplies `main`.
    let error = application
        .source(definition::builder(GRAPH), "orders")
        .build()
        .await
        .err()
        .context("an application store nobody supplies is refused")?;
    let message = format!("{error:#}");
    assert!(message.contains("stateStores.main.kind"), "{message}");

    // Both supply it: the query opens its indexes in the builder's.
    let (builders, hosts) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let host = definition::host_resources().with_application_provider(
        "main",
        drasi_host_sdk::management::ApplicationProvider::Indexes(Arc::new(
            drasi_index_rocksdb::testing::provider(hosts.path()),
        )),
    )?;
    let core = application
        .source(definition::builder(GRAPH), "orders")
        .with_management_resources(Arc::new(host))
        .with_index_provider(
            "main",
            Arc::new(drasi_index_rocksdb::testing::provider(builders.path())),
        )
        .build()
        .await?;
    core.start().await?;
    core.component_by_name(&ComponentName::try_new("big")?)?
        .wait_started()
        .await?;
    assert!(std::fs::read_dir(builders.path())?.next().is_some());
    assert!(std::fs::read_dir(hosts.path())?.next().is_none());
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_builders_index_provider_supplies_an_application_store() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(60), builder_supplied_store())
        .await
        .context("the query on the builder's store did not start in time")?
}
