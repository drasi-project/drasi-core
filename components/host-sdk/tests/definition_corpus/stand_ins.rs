// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stand-ins for the kinds that belong to one application (the developer
//! guide's stockroom, the move-a-wall and GPU cluster lab demos), and a kind
//! registered at two versions for the refusal corpus. Each
//! declares its kind's role and ports and accepts any settings; a source
//! emits nothing, a continuous model drops its inputs, a reaction accepts its
//! inputs and a service waits to be stopped. The lab's middleware kind
//! passes each change through.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_core::interface::{
    ElementIndex, MiddlewareError, MiddlewareSetupError, SourceMiddleware, SourceMiddlewareFactory,
};
use drasi_core::models::{SourceChange, SourceMiddlewareConfig};
use drasi_lib::application::{ApplicationReaction, ApplicationSource, ApplicationSourceHandle};
use drasi_lib::graph::*;
use tokio::sync::mpsc;

/// What a stand-in's input ports read.
#[derive(Clone, Copy)]
enum Reads {
    GraphChanges,
    QueryResults,
}

impl Reads {
    fn schema(self) -> SchemaDescriptor {
        match self {
            Self::GraphChanges => GraphChangeCodec::schema().descriptor().clone(),
            Self::QueryResults => QueryChangeCodec::schema().descriptor().clone(),
        }
    }
}

/// The stand-in kinds.
const KINDS: &[(&str, ComponentRole, Option<Reads>)] = &[
    (
        "gpu.lab/configuration",
        ComponentRole::ContinuousModel,
        Some(Reads::QueryResults),
    ),
    (
        "gpu.lab/placement-planner",
        ComponentRole::ContinuousModel,
        Some(Reads::QueryResults),
    ),
    (
        "gpu.lab/plan-writer",
        ComponentRole::Reaction,
        Some(Reads::QueryResults),
    ),
    ("gpu.lab/runtime-status", ComponentRole::Source, None),
    (
        "gpu.lab/telemetry-simulator",
        ComponentRole::ContinuousModel,
        Some(Reads::QueryResults),
    ),
    ("move-a-wall/scene", ComponentRole::Source, None),
    (
        "stockroom/alerts",
        ComponentRole::Reaction,
        Some(Reads::QueryResults),
    ),
    ("stockroom/file", ComponentRole::Source, None),
    ("stockroom/lifecycle-probe", ComponentRole::Service, None),
];

/// A kind registered at two versions, which a definition must name with
/// its version.
const VERSIONED: &str = "corpus.test/versioned";

/// The stand-in factories, each at version 1, and the versioned kind at
/// versions 1 and 2.
pub fn factories() -> Vec<Arc<dyn ComponentFactory>> {
    KINDS
        .iter()
        .map(|(kind, role, reads)| StandIn::new(kind, "1", *role, *reads))
        .chain(
            ["1", "2"].map(|version| StandIn::new(VERSIONED, version, ComponentRole::Source, None)),
        )
        .map(|factory| Arc::new(factory) as Arc<dyn ComponentFactory>)
        .collect()
}

/// What the stand-ins an instance built hold open: the senders of their
/// sources and the receivers of their reactions.
#[derive(Default)]
struct Held {
    sources: Vec<ApplicationSourceHandle>,
    reactions: Vec<mpsc::Receiver<InputEnvelope>>,
}

fn held() -> &'static Mutex<Held> {
    static HELD: std::sync::OnceLock<Mutex<Held>> = std::sync::OnceLock::new();
    HELD.get_or_init(Mutex::default)
}

struct StandIn {
    descriptor: FactoryDescriptor,
    reads: Option<Reads>,
}

impl StandIn {
    fn new(kind: &str, version: &str, role: ComponentRole, reads: Option<Reads>) -> Self {
        let mut fields = BTreeMap::new();
        if matches!(role, ComponentRole::Source | ComponentRole::ContinuousModel) {
            fields.insert(
                Arc::from("stream"),
                ConfigurationField {
                    value_type: ConfigurationType::String,
                    required: true,
                    secret: false,
                    constraint: Some(
                        drasi_contracts::ConfigurationConstraint::try_new(
                            serde_json::json!({"x-drasi-derived": "stream"}),
                        )
                        .expect("stand-in"),
                    ),
                },
            );
        }
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(kind, version).expect("stand-in"),
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields,
                    allow_additional: true,
                },
                dependencies: BTreeMap::new(),
            },
            reads,
        }
    }

    fn ports(&self) -> anyhow::Result<Vec<PortDescriptor>> {
        let mut ports = Vec::new();
        if let Some(reads) = self.reads {
            ports.push(PortDescriptor::new(
                PortId::try_new("in")?,
                PortDirection::Input,
                reads.schema(),
                PipeRequirements::default(),
            ));
        }
        if matches!(
            self.descriptor.role,
            ComponentRole::Source | ComponentRole::ContinuousModel
        ) {
            ports.push(PortDescriptor::new(
                PortId::try_new("out")?,
                PortDirection::Output,
                Reads::GraphChanges.schema(),
                PipeRequirements::default(),
            ));
        }
        Ok(ports)
    }
}

#[async_trait]
impl ComponentFactory for StandIn {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn primary_ports(&self) -> PortPrimaries {
        PortPrimaries::new(
            self.reads.and_then(|_| PortId::try_new("in").ok()),
            matches!(
                self.descriptor.role,
                ComponentRole::Source | ComponentRole::ContinuousModel
            )
            .then(|| PortId::try_new("out").ok())
            .flatten(),
        )
    }

    fn kind_capabilities(&self) -> KindCapabilities {
        if self.descriptor.role == ComponentRole::Source {
            KindCapabilities::origin_outputs()
        } else {
            KindCapabilities::new()
        }
    }

    fn declare(
        &self,

        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(if self.descriptor.role == ComponentRole::Source {
            InstanceDeclaration::origin_outputs(&context.specification.descriptor, false)
        } else {
            InstanceDeclaration::undeclared()
        })
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(serde_json::Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            other => anyhow::bail!("a stand-in takes a settings object, not {other:?}"),
        };
        let role = self.descriptor.role;
        let semantic = match role {
            ComponentRole::Source => ComponentSemanticKind::Source,
            ComponentRole::Reaction => ComponentSemanticKind::Reaction,
            ComponentRole::Service => ComponentSemanticKind::Service,
            _ => ComponentSemanticKind::ContinuousModel,
        };
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, self.ports()?)?
                .with_semantic_kind(semantic),
            role,
            completion: (role == ComponentRole::Reaction).then_some(ReactionCompletion::Accepted),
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
        let construct = || -> anyhow::Result<ConstructedComponent> {
            let capacity = NonZeroUsize::new(8).context("capacity")?;
            let descriptor = context.specification.descriptor.clone();
            let stream = || -> anyhow::Result<StreamId> {
                let stream = context
                    .configuration()
                    .get("stream")
                    .and_then(serde_json::Value::as_str)
                    .context("the derived stream")?;
                Ok(StreamId::try_new(stream)?)
            };
            Ok(match self.descriptor.role {
                ComponentRole::Source => {
                    let (source, handle) = ApplicationSource::channel(
                        context.instance_id.to_string(),
                        context.graph_id.to_string(),
                        context.component_id.clone(),
                        stream()?,
                        capacity,
                    )?;
                    held().lock().expect("held").sources.push(handle);
                    ConstructedComponent::source(Box::new(source))
                }
                ComponentRole::Reaction => {
                    let (reaction, receiver) = ApplicationReaction::channel(
                        context.component_id.clone(),
                        self.reads.context("a reaction reads")?.schema(),
                        capacity,
                    )?;
                    held().lock().expect("held").reactions.push(receiver);
                    ConstructedComponent::reaction(Box::new(reaction))
                }
                ComponentRole::Service => {
                    ConstructedComponent::service(Box::new(Passive { descriptor }))
                }
                _ => ConstructedComponent::continuous_model(Box::new(Passive { descriptor })),
            })
        };
        construct().map_err(ComponentCreationError::terminal)
    }
}

/// A continuous model that drops its inputs, or a service that waits to be
/// stopped.
struct Passive {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl Component for Passive {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl ContinuousModel for Passive {
    async fn transform(&mut self, _input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        Ok(Vec::new())
    }
}

#[async_trait]
impl Service for Passive {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

/// The middleware kind the GPU cluster lab registers for its queries.
const MIDDLEWARE_KIND: &str = "gpu-postgres-json";

/// The query plugin's middleware registry with the lab's middleware kind,
/// which passes each change through.
pub fn middleware_registry() -> Arc<drasi_core::middleware::MiddlewareTypeRegistry> {
    let standard = drasi_continuous_query::default_middleware_registry();
    let mut registry = drasi_core::middleware::MiddlewareTypeRegistry::new();
    for kind in standard.kinds() {
        registry.register(standard.get(kind).expect("a registered kind"));
    }
    registry.register(Arc::new(PassThrough));
    Arc::new(registry)
}

struct PassThrough;

impl SourceMiddlewareFactory for PassThrough {
    fn name(&self) -> String {
        MIDDLEWARE_KIND.to_owned()
    }

    fn create(
        &self,
        _config: &SourceMiddlewareConfig,
    ) -> std::result::Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(PassThrough))
    }
}

#[async_trait]
impl SourceMiddleware for PassThrough {
    async fn process(
        &self,
        source_change: SourceChange,
        _element_index: &dyn ElementIndex,
    ) -> std::result::Result<Vec<SourceChange>, MiddlewareError> {
        Ok(vec![source_change])
    }
}
