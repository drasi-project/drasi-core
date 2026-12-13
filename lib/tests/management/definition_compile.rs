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
    source: Mutex<Option<ApplicationSourceHandle>>,
    reaction: Mutex<Option<mpsc::Receiver<InputEnvelope>>>,
    labels: Mutex<Option<serde_json::Value>>,
}

impl Fixture {
    fn new(role: ComponentRole) -> Arc<Self> {
        let (name, field, setting) = if role == ComponentRole::Source {
            ("test/definition-source", "stream", "stream")
        } else {
            ("test/definition-reaction", "outputs", "inputLabels")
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
                    GraphChangeCodec::schema().descriptor().clone(),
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
                    GraphChangeCodec::schema().descriptor().clone(),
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
