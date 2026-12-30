// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Compiling small definitions against fixture factories. Every refusal is
//! asserted at its place in the document.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use serde_json::{json, Value};

use super::super::{DefinitionError, GraphDefinition, GraphDefinitionExt, RecordNamespace};
use super::{compile, CompileContext, ProviderDescriptor, ProviderRegistry};
use crate::graph::*;
use crate::management::{
    ComponentRecord, DesiredInstance, GeneratedFor, IdentityBinding, ResourceOrigin,
};

mod built_ins;
mod connections;
mod generated;
mod identity;
mod isolation;
mod references;
mod refusals;
mod run_values;
mod slots;
mod temporary;
mod waits;

pub(crate) const INSTANCE: &str = "test-instance";

fn schema() -> SchemaDescriptor {
    GraphChangeCodec::schema().descriptor().clone()
}

fn data(name: &str, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        PortId::try_new(name).unwrap(),
        direction,
        schema(),
        PipeRequirements::default(),
    )
}

fn state(name: &str, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::bootstrap(
        PortId::try_new(name).unwrap(),
        direction,
        schema(),
        PipeRequirements::default(),
    )
}

fn field(value_type: ConfigurationType, constraint: Option<Value>) -> ConfigurationField {
    ConfigurationField {
        value_type,
        required: false,
        secret: false,
        constraint: constraint
            .map(|schema| drasi_contracts::ConfigurationConstraint::try_new(schema).unwrap()),
    }
}

fn derived(setting: &str) -> ConfigurationField {
    field(
        ConfigurationType::Json,
        Some(json!({"x-drasi-derived": setting})),
    )
}

/// A fixture factory: fixed ports, a schema and optional declarations.
#[derive(Clone)]
pub(super) struct Fixture {
    descriptor: FactoryDescriptor,
    ports: Vec<PortDescriptor>,
    primaries: PortPrimaries,
    namespace: Option<RecordNamespace>,
    /// A `late: true` setting adds a `late` output port.
    late_port: bool,
    /// Its output ports have query reads.
    query_reads: bool,
    /// It can be a step of a transaction.
    transactional: bool,
    /// A bootstrap provider paired with the source it serves.
    paired: bool,
    /// What every declaration claims, and the kind's lists.
    claims: InstanceClaims,
    lists: KindCapabilities,
    /// A `refuse` setting refuses the configuration at this setting.
    refuses_at: Option<&'static str>,
    /// Declares from the request, instead of the fixed claims.
    declares: Option<Arc<dyn Fn(&DeclareContext<'_>) -> InstanceDeclaration + Send + Sync>>,
}

impl Fixture {
    fn new(name: &str, version: &str, role: ComponentRole, ports: Vec<PortDescriptor>) -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(name, version).unwrap(),
                role,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::new(),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            ports,
            primaries: PortPrimaries::default(),
            namespace: None,
            late_port: false,
            query_reads: false,
            transactional: false,
            paired: false,
            claims: InstanceClaims::new(),
            lists: KindCapabilities::new(),
            refuses_at: None,
            declares: None,
        }
    }

    fn declaring(
        mut self,
        lists: KindCapabilities,
        declare: impl Fn(&DeclareContext<'_>) -> InstanceDeclaration + Send + Sync + 'static,
    ) -> Self {
        self.lists = lists;
        self.declares = Some(Arc::new(declare));
        self
    }

    fn refusing_at(mut self, field: &'static str) -> Self {
        self.refuses_at = Some(field);
        self
    }

    fn claiming(mut self, claims: InstanceClaims, lists: KindCapabilities) -> Self {
        self.claims = claims;
        self.lists = lists;
        self
    }

    fn slot(mut self, name: &str, purpose: ResourcePurpose, minimum: usize) -> Self {
        self.descriptor.dependencies.insert(
            Arc::from(name),
            ResourceRequirement {
                purpose,
                minimum,
                maximum: Some(1),
                concrete_type: None,
            },
        );
        self
    }

    fn field(mut self, name: &str, field: ConfigurationField) -> Self {
        self.descriptor
            .configuration
            .fields
            .insert(Arc::from(name), field);
        self
    }

    fn primaries(mut self, input: Option<&str>, output: Option<&str>) -> Self {
        self.primaries = PortPrimaries::new(
            input.map(|port| PortId::try_new(port).unwrap()),
            output.map(|port| PortId::try_new(port).unwrap()),
        );
        self
    }
}

#[async_trait]
impl ComponentFactory for Fixture {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn primary_ports(&self) -> PortPrimaries {
        self.primaries.clone()
    }

    fn record_namespace(&self, _: &ComponentSpecification, _: &PortId) -> Option<RecordNamespace> {
        self.namespace
    }

    fn query_read_ports(&self, specification: &ComponentSpecification) -> Vec<PortId> {
        if !self.query_reads {
            return Vec::new();
        }
        specification
            .descriptor
            .ports()
            .iter()
            .filter(|port| port.direction() == PortDirection::Output)
            .map(|port| port.id().clone())
            .collect()
    }

    fn transactional_step(&self) -> bool {
        self.transactional
    }

    fn pairs_with_source(&self) -> bool {
        self.paired
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let members: BTreeMap<Arc<str>, ConfigurationValue> = match configuration {
            ConfigurationValue::Object(members) => members,
            ConfigurationValue::Literal(Value::Object(members)) => members
                .into_iter()
                .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
                .collect(),
            _ => anyhow::bail!("configuration must be an object"),
        };
        self.descriptor.configuration.validate_values(
            &members,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )?;
        let mut ports = self.ports.clone();
        if self.late_port {
            match members.get("late") {
                Some(ConfigurationValue::Literal(Value::Bool(true))) => {
                    ports.push(data("late", PortDirection::Output))
                }
                Some(ConfigurationValue::Literal(_)) | None => {}
                Some(_) => anyhow::bail!(
                    "configuration field late determines the component's ports and cannot take a reference"
                ),
            }
        }
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(id, ports)?,
            role: self.descriptor.role,
            completion: (self.descriptor.role == ComponentRole::Reaction)
                .then_some(ReactionCompletion::Accepted),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: members,
            dependencies: BTreeMap::new(),
        })
    }

    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        if let (Some(field), Some(Value::Bool(true))) =
            (self.refuses_at, request.configuration.get("refuse"))
        {
            return Err(drasi_contracts::ConfigurationRefusal::at(field, "is refused").into());
        }
        if let Some(declare) = &self.declares {
            return Ok(declare(request));
        }
        Ok(InstanceDeclaration::undeclared().with_claims(self.claims.clone()))
    }

    fn kind_capabilities(&self) -> KindCapabilities {
        self.lists.clone()
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        _: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Err(ComponentCreationError::terminal(anyhow::anyhow!(
            "fixture factories construct nothing"
        )))
    }
}

/// The fixture factories every test compiles against.
pub(crate) fn factories() -> FactoryRegistry {
    use ComponentRole::*;
    use ConfigurationType as T;
    use PortDirection::{Input, Output};
    let mut password = field(T::String, None);
    password.secret = true;
    let mut source = Fixture::new(
        "test.source/source",
        "1",
        Source,
        vec![data("out", Output), state("snapshot", Output)],
    )
    .primaries(None, Some("out"))
    .field("stream", derived("stream"))
    .field("host", field(T::String, None))
    .field("port", field(T::Integer, None))
    .field("password", password)
    .field("late", field(T::Boolean, None));
    source.namespace = Some(RecordNamespace::ComponentId);
    source.late_port = true;
    let mut token = field(T::String, None);
    token.secret = true;
    let model = Fixture::new(
        "test.continuous-model/model",
        "1",
        ContinuousModel,
        vec![data("in", Input), state("bootstrap", Input), data("out", Output)],
    )
    .primaries(Some("in"), Some("out"))
    .field(
        "inputs",
        field(
            T::Array,
            Some(json!({
                "x-drasi-derived": "inputs",
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "component": {"type": "string"},
                        "port": {"type": ["string", "null"]},
                        "nodes": {"type": "array", "items": {"type": "string"}},
                        "credential": {"type": "string", "writeOnly": true},
                    },
                    "additionalProperties": false,
                },
            })),
        ),
    )
    .field("stream", derived("stream"))
    .field("bootstrap", derived("bootstrap"))
    .field("volatile", derived("volatile"))
    .field("publication", derived("publication"))
    .field("componentId", derived("componentId"))
    .field("instanceId", derived("instanceId"))
    .field("graphId", derived("graphId"))
    .field("query", field(T::String, None))
    .field("token", token);
    let reaction = Fixture::new(
        "test.reaction/reaction",
        "1",
        Reaction,
        vec![data("in", Input)],
    )
    .field("outputs", derived("inputLabels"))
    .field("streams", derived("inputStreams"))
    .field(
        "routes",
        field(
            T::Object,
            Some(json!({"type": "object", "x-drasi-keys": "inputLabels"})),
        ),
    );
    let plain = Fixture::new(
        "test.reaction/plain",
        "1",
        Reaction,
        vec![data("in", Input)],
    );
    // Marks a setting the author writes as a component's name, by hand:
    // the mark has no effect there.
    let marked = Fixture::new(
        "test.reaction/marked",
        "1",
        Reaction,
        vec![data("in", Input)],
    )
    .field(
        "target",
        field(
            T::String,
            Some(json!({"type": "string", "x-drasi-ref": "component"})),
        ),
    );
    let provider = Fixture::new(
        "test.bootstrap-provider/provider",
        "1",
        BootstrapProvider,
        vec![state("snapshot", Output)],
    );
    let mut paired = Fixture::new(
        "test.bootstrap-provider/paired-provider",
        "1",
        BootstrapProvider,
        vec![state("snapshot", Output)],
    );
    paired.paired = true;
    let coordinated = Fixture::new(
        "test.source/coordinated",
        "1",
        Source,
        vec![data("out", Output), state("snapshot", Output), state("bootstrap", Input)],
    )
    .primaries(None, Some("out"))
    .field("stream", derived("stream"));
    let feed = Fixture::new("test.source/feed", "1", Source, vec![data("out", Output)])
        .field("stream", derived("stream"));
    let mut slotted = Fixture::new(
        "test.continuous-model/slotted",
        "1",
        ContinuousModel,
        vec![data("in", Input)],
    );
    slotted.descriptor.dependencies.insert(
        Arc::from("processing"),
        ResourceRequirement {
            purpose: ResourcePurpose::State,
            minimum: 1,
            maximum: Some(1),
            concrete_type: None,
        },
    );
    use ResourcePurpose as R;
    // Host SDK plugin slots (5.3).
    let stateful = Fixture::new(
        "test.continuous-model/stateful",
        "1",
        ContinuousModel,
        vec![data("in", Input), data("out", Output)],
    )
    .primaries(Some("in"), Some("out"))
    .field("volatile", derived("volatile"))
    .field("publication", derived("publication"))
    .slot("processing", R::State, 1)
    .slot("input_progress", R::Checkpoint, 0)
    .slot("identity", R::Identity, 0)
    .slot("output_snapshots", R::OutputCatalogue, 0);
    let admitting = Fixture::new(
        "test.source/admitting",
        "1",
        Source,
        vec![data("out", Output)],
    )
    .field("stream", derived("stream"))
    .slot("admission", R::State, 0)
    .slot("state", R::StateStore, 0);
    let wide = Fixture::new(
        "test.source/wide",
        "1",
        Source,
        vec![data("out", Output), data("audit", Output)],
    )
    .primaries(None, Some("out"))
    .slot("admission", R::State, 0);
    // Starts only after its subscribers when its progress is on no store: a new
    // process has no saved starting point until each subscriber recovers its
    // progress.
    let progressing = Fixture::new(
        "test.source/progress",
        "1",
        Source,
        vec![data("out", Output), state("snapshot", Output), state("bootstrap", Input)],
    )
    .primaries(None, Some("out"))
    .slot("source_progress", R::StateStore, 0)
    .declaring(KindCapabilities::new(), |request| {
        let relations = ComponentDescription::undeclared();
        InstanceDeclaration::new(if request.bound.contains_key("source_progress") {
            relations
        } else {
            relations.with_starts_after_subscribers()
        })
    });
    let delivering = Fixture::new(
        "test.reaction/delivering",
        "1",
        Reaction,
        vec![data("in", Input)],
    )
    .slot("delivery", R::StateStore, 1)
    .slot("state", R::StateStore, 0);
    let scheduled = Fixture::new(
        "test.continuous-model/scheduled",
        "1",
        ContinuousModel,
        vec![data("in", Input), data("out", Output)],
    )
    .primaries(Some("in"), Some("out"))
    .slot("scheduling", R::FutureQueue, 0);
    let odd = Fixture::new(
        "test.continuous-model/odd",
        "1",
        ContinuousModel,
        vec![data("in", Input)],
    )
    .slot("gizmo", R::Component, 0);
    let mut passthrough = Fixture::new(
        "test.continuous-model/passthrough",
        "1",
        ContinuousModel,
        vec![data("in", Input), data("out", Output)],
    )
    .primaries(Some("in"), Some("out"))
    .field("inputs", derived("inputs"))
    .field("stream", derived("stream"));
    passthrough.namespace = Some(RecordNamespace::FromInput);
    // The bridge endpoints isolated components connect through (4.6).
    let mut bridge_source = Fixture::new(
        super::isolation::BRIDGE_SOURCE_KIND,
        "1",
        Source,
        vec![data("out", Output)],
    )
    .primaries(None, Some("out"));
    bridge_source.descriptor.configuration.allow_additional = true;
    bridge_source.namespace = Some(RecordNamespace::FromInput);
    let mut bridge_reaction = Fixture::new(
        super::isolation::BRIDGE_REACTION_KIND,
        "1",
        Reaction,
        vec![data("in", Input)],
    )
    .primaries(Some("in"), None);
    bridge_reaction.descriptor.configuration.allow_additional = true;
    let mut registry = FactoryRegistry::default();
    for fixture in [
        source,
        model,
        reaction,
        plain,
        marked,
        provider,
        paired,
        coordinated,
        feed,
        slotted,
        stateful,
        admitting,
        wide,
        progressing,
        delivering,
        scheduled,
        odd,
        passthrough,
        bridge_source,
        bridge_reaction,
        Fixture::new(
            "test.source/versioned",
            "1",
            Source,
            vec![data("out", Output)],
        ),
        Fixture::new(
            "test.source/versioned",
            "2",
            Source,
            vec![data("out", Output)],
        ),
        // Declares a persistent, durable output within its lists.
        Fixture::new(
            "test.source/claiming",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .field("refuse", field(T::Boolean, None))
        .refusing_at("refuse")
        .claiming(
            InstanceClaims::new()
                .providing(Claim::component(Capability::Persistence))
                .providing(Claim::output(
                    Capability::OutputIdentity(IdentityGrade::Durable),
                    PortId::try_new("out").unwrap(),
                )),
            KindCapabilities::origin_outputs(),
        ),
        // A source that resumes from its subscribers' committed positions.
        Fixture::new(
            "test.source/restartable",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .claiming(
            InstanceClaims::new().providing(Claim::any_output(Capability::RestartableOutput)),
            KindCapabilities::new().with_provides(Claim::any_output(Capability::RestartableOutput)),
        ),
        // A continuous model with persistent state on a store that provides
        // `persistence`, which resumes from the input position it committed.
        Fixture::new(
            "test.continuous-model/durable-subscriber",
            "1",
            ContinuousModel,
            vec![data("in", Input), data("out", Output)],
        )
        .primaries(Some("in"), Some("out"))
        .field("volatile", derived("volatile"))
        .field("publication", derived("publication"))
        .slot("processing", R::State, 1)
        .declaring(durable_subscriber_lists(), durable_subscriber),
        // A continuous model that keeps indexed state in the store bound to
        // its `processing` slot.
        Fixture::new(
            "test.continuous-model/indexed",
            "1",
            ContinuousModel,
            vec![data("in", Input), data("out", Output)],
        )
        .primaries(Some("in"), Some("out"))
        .field("volatile", derived("volatile"))
        .field("publication", derived("publication"))
        .slot("processing", R::State, 1)
        .claiming(
            InstanceClaims::new().requiring(Claim::slot(Capability::IndexedState, "processing")),
            KindCapabilities::new()
                .with_requires(Claim::slot(Capability::IndexedState, "processing")),
        ),
        // A reaction keyed on its producers' identity: exactly once, or at
        // least once.
        Fixture::new(
            "test.reaction/keyed",
            "1",
            Reaction,
            vec![data("in", Input)],
        )
        .field("exactlyOnce", field(T::Boolean, None))
        .declaring(
            KindCapabilities::new()
                .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
                .with_may_require(Claim::any_input(Capability::OutputIdentity(
                    IdentityGrade::Volatile,
                ))),
            |request| {
                let exactly_once =
                    request.configuration.get("exactlyOnce") == Some(&Value::Bool(true));
                InstanceDeclaration::undeclared().requiring(Claim::any_input(if exactly_once {
                    Capability::ExactlyOnceDelivery
                } else {
                    Capability::OutputIdentity(IdentityGrade::Volatile)
                }))
            },
        ),
        // A source whose credentials come from an identity provider.
        Fixture::new(
            "test.source/needs-identity",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .slot("identity", R::Identity, 0)
        .claiming(
            InstanceClaims::new().requiring(Claim::component(Capability::Identity)),
            KindCapabilities::new().with_requires(Claim::component(Capability::Identity)),
        ),
        // A source whose kind requires `secrets` of its scope.
        Fixture::new(
            "test.source/needs-secrets",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .claiming(
            InstanceClaims::new().requiring(Claim::component(Capability::Secrets)),
            KindCapabilities::new().with_requires(Claim::component(Capability::Secrets)),
        ),
        // A source that starts only after its subscribers have started.
        Fixture::new(
            "test.source/after-subscribers",
            "1",
            Source,
            vec![data("out", Output), state("snapshot", Output)],
        )
        .primaries(None, Some("out"))
        .field("stream", derived("stream"))
        .declaring(KindCapabilities::new(), |_| {
            InstanceDeclaration::new(
                ComponentDescription::undeclared().with_starts_after_subscribers(),
            )
        }),
        relay(
            "test.continuous-model/relay",
            vec![data("in", Input), data("out", Output)],
        ),
        relay(
            "test.continuous-model/lane-relay",
            vec![data("in", Input), data("out", Output), state("snapshot", Output)],
        ),
        // A continuous model whose output, which has no state lane, gives
        // starting state when its `starting` setting is true.
        Fixture::new(
            "test.continuous-model/starting",
            "1",
            ContinuousModel,
            vec![data("in", Input), data("out", Output)],
        )
        .primaries(Some("in"), Some("out"))
        .field("starting", field(T::Boolean, None))
        .declaring(
            KindCapabilities::new().with_may_provide(Claim::any_output(Capability::StartingState)),
            |request| {
                let declaration = InstanceDeclaration::undeclared();
                if request.configuration.get("starting") == Some(&Value::Bool(true)) {
                    declaration.providing(Claim::output(
                        Capability::StartingState,
                        PortId::try_new("out").unwrap(),
                    ))
                } else {
                    declaration
                }
            },
        ),
        // A continuous model whose fingerprints see its `state` setting as state
        // and its `runtime` setting as runtime; its `live` setting is in
        // neither (7.3).
        Fixture::new(
            "test.continuous-model/fingerprinted",
            "1",
            ContinuousModel,
            vec![data("in", Input), data("out", Output)],
        )
        .primaries(Some("in"), Some("out"))
        .field("state", field(T::Integer, None))
        .field("runtime", field(T::Integer, None))
        .field("live", field(T::Integer, None))
        .slot("processing", R::State, 0)
        .declaring(KindCapabilities::new(), |request| {
            let value = |key: &str| request.configuration.get(key).cloned();
            InstanceDeclaration::undeclared().with_fingerprints(drasi_contracts::Fingerprints::of(
                1,
                &json!({"state": value("state")}),
                &json!({"state": value("state"), "runtime": value("runtime")}),
            ))
        }),
        // A continuous model whose state fingerprint holds its inputs, which
        // DrasiLib derives with their producers' IDs, as a query's does.
        Fixture::new(
            "test.continuous-model/input-fingerprinted",
            "1",
            ContinuousModel,
            vec![data("in", Input), data("out", Output)],
        )
        .primaries(Some("in"), Some("out"))
        .field("inputs", derived("inputs"))
        .declaring(KindCapabilities::new(), |request| {
            let inputs = json!({"inputs": request.configuration.get("inputs")});
            InstanceDeclaration::undeclared()
                .with_fingerprints(drasi_contracts::Fingerprints::of(1, &inputs, &inputs))
        }),
        // A kind that runs only where the configuration persists.
        Fixture::new(
            "test.source/config-bound",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .claiming(
            InstanceClaims::new().requiring(Claim::component(Capability::ConfigurationPersistence)),
            KindCapabilities::new()
                .with_requires(Claim::component(Capability::ConfigurationPersistence)),
        ),
        // Declares a claim its (empty) lists do not allow: a defect.
        Fixture::new(
            "test.source/defective",
            "1",
            Source,
            vec![data("out", Output)],
        )
        .field("stream", derived("stream"))
        .claiming(
            InstanceClaims::new().providing(Claim::component(Capability::Secrets)),
            KindCapabilities::new(),
        ),
    ] {
        registry.register(Arc::new(fixture)).unwrap();
    }
    registry
}

/// A stateless continuous model whose output gives its input's starting state,
/// read through it; with a state lane on `out` when `ports` has one.
fn relay(kind: &str, ports: Vec<PortDescriptor>) -> Fixture {
    Fixture::new(kind, "1", ComponentRole::ContinuousModel, ports)
        .primaries(Some("in"), Some("out"))
        .declaring(
            KindCapabilities::new().with_may_provide(Claim::any_output(Capability::StartingState)),
            |_| {
                let (input, output) = (
                    PortId::try_new("in").unwrap(),
                    PortId::try_new("out").unwrap(),
                );
                InstanceDeclaration::new(
                    ComponentDescription::undeclared()
                        .with_relayed_starting_state(output.clone(), input),
                )
                .providing(Claim::output(Capability::StartingState, output))
            },
        )
}

/// The lists of `test.continuous-model/durable-subscriber`.
fn durable_subscriber_lists() -> KindCapabilities {
    KindCapabilities::new()
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_provide(Claim::any_output(Capability::OutputIdentity(
            IdentityGrade::Durable,
        )))
        .with_may_provide(Claim::any_output(Capability::Replay))
        .with_may_provide(Claim::any_output(Capability::AtomicCommit))
        .with_may_require(Claim::slot(Capability::Persistence, "processing"))
        .with_may_require(Claim::any_input(Capability::RestartableOutput))
}

/// `test.continuous-model/durable-subscriber`'s declaration: persistent on a `processing`
/// resource that provides `persistence`, with `atomicCommit` unless its
/// publication is not atomic; a volatile identity otherwise.
fn durable_subscriber(request: &DeclareContext<'_>) -> InstanceDeclaration {
    let descriptor = &request.specification.descriptor;
    if request.bound_persistence("processing") != Some(true) {
        return InstanceDeclaration::undeclared().providing_on_outputs(
            descriptor,
            Capability::OutputIdentity(IdentityGrade::Volatile),
        );
    }
    let declaration = InstanceDeclaration::origin_outputs(descriptor, true)
        .requiring(Claim::slot(Capability::Persistence, "processing"))
        .requiring_on_inputs(descriptor, Capability::RestartableOutput);
    if request.configuration.get("publication") == Some(&Value::String("nonAtomic".into())) {
        declaration
    } else {
        declaration.providing_on_outputs(descriptor, Capability::AtomicCommit)
    }
}

/// The fixture provider factories.
pub(crate) fn providers() -> ProviderRegistry {
    use crate::definition::ResourceRole::*;
    let required = |value_type, secret: bool| ConfigurationField {
        value_type,
        required: !secret,
        secret,
        constraint: None,
    };
    let schema = |fields: Vec<(&str, ConfigurationField)>| ConfigurationSchema {
        fields: fields
            .into_iter()
            .map(|(name, field)| (Arc::from(name), field))
            .collect(),
        allow_additional: false,
    };
    let descriptor = |section, name: &str, configuration, volatile| ProviderDescriptor {
        role: section,
        implementation: ImplementationIdentity::try_new(name, "1").unwrap(),
        configuration_version: 1,
        configuration,
        json_schema: None,
        // Every state store kind provides both storage services.
        kind_capabilities: match (section, volatile) {
            (StateStore, false) => drasi_contracts::KindCapabilities::state_store(),
            (StateStore, true) => {
                let [indexed, key_value] = drasi_contracts::state_services();
                drasi_contracts::KindCapabilities::new()
                    .with_provides(indexed)
                    .with_provides(key_value)
            }
            (_, true) => drasi_contracts::KindCapabilities::new(),
            (_, false) => drasi_contracts::KindCapabilities::new().with_may_provide(
                drasi_contracts::Claim::component(drasi_contracts::Capability::Persistence),
            ),
        },
        // A store that may persist does, whatever its configuration; it
        // refuses one location by its own rule.
        declare: (!volatile && section == StateStore).then(|| {
            crate::definition::ProviderDeclare::new(|configuration| {
                drasi_contracts::ConfigurationRefusal::ensure(
                    configuration.get("path") != Some(&json!("/refused")),
                    "path",
                    "names a location this store cannot use",
                )?;
                Ok(drasi_contracts::state_store_claims(
                    drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART,
                ))
            })
        }),
        // A secret store refuses one path by its own rule.
        validate: (section == SecretStore).then(|| {
            crate::definition::ProviderValidate::new(|configuration| {
                drasi_contracts::ConfigurationRefusal::ensure(
                    configuration.get("path") != Some(&json!("/refused")),
                    "path",
                    "names a file this secret store cannot read",
                )
            })
        }),
    };
    ProviderRegistry::with(vec![
        descriptor(
            SecretStore,
            "test.secret-store/secrets",
            schema(vec![
                ("path", required(ConfigurationType::String, false)),
                ("key", required(ConfigurationType::String, true)),
            ]),
            false,
        ),
        descriptor(
            StateStore,
            "test.state-store/indexes",
            schema(vec![("path", required(ConfigurationType::String, false))]),
            false,
        ),
        descriptor(
            StateStore,
            "test.state-store/volatile-indexes",
            schema(vec![]),
            true,
        ),
        descriptor(
            StateStore,
            "test.state-store/temporary-indexes",
            schema(vec![(
                "path",
                ConfigurationField {
                    constraint: Some(
                        drasi_contracts::ConfigurationConstraint::try_new(
                            json!({"x-drasi-location": true}),
                        )
                        .unwrap(),
                    ),
                    ..required(ConfigurationType::String, false)
                },
            )]),
            false,
        ),
        descriptor(
            IdentityProvider,
            "test.identity-provider/identity",
            schema(vec![]),
            false,
        ),
    ])
    .unwrap()
}

pub(super) fn compile_yaml(text: &str) -> std::result::Result<DesiredInstance, DefinitionError> {
    compile_against(text, None, &[])
}

pub(super) fn compile_against(
    text: &str,
    current: Option<&DesiredInstance>,
    applications: &[&str],
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let factories = factories();
    let providers = providers();
    let host = crate::definition::HostFacts::new()
        .with_application_components(applications.iter().map(|name| name.to_string()));
    let mut context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(&host);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context)
}

/// The message at `location`; fails listing every problem when there is
/// none there.
#[track_caller]
pub(super) fn refused_at(error: &DefinitionError, location: &str) -> String {
    match error.at(location) {
        Some(issue) => issue.message.clone(),
        None => panic!("no problem at `{location}`; the problems are:\n{error}"),
    }
}

#[track_caller]
pub(super) fn refusal(text: &str, location: &str) -> String {
    let error = compile_yaml(text).expect_err("the definition is refused");
    refused_at(&error, location)
}

pub(super) fn component<'d>(desired: &'d DesiredInstance, name: &str) -> &'d DesiredComponent {
    desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .unwrap_or_else(|| panic!("no component `{name}`"))
}

/// The configuration record of the component named `name`.
pub(super) fn record<'d>(desired: &'d DesiredInstance, name: &str) -> &'d ComponentRecord {
    &desired.configuration.components[&id(desired, name)]
}

pub(super) fn configuration<'d>(
    desired: &'d DesiredInstance,
    name: &str,
) -> &'d BTreeMap<Arc<str>, ConfigurationValue> {
    match &component(desired, name).construction {
        ComponentConstruction::Factory(specification) => &specification.configuration,
        ComponentConstruction::External { .. } => panic!("`{name}` has no factory"),
    }
}

pub(super) fn literal(value: Value) -> ConfigurationValue {
    ConfigurationValue::Literal(value)
}

pub(super) fn id(desired: &DesiredInstance, name: &str) -> ComponentId {
    component(desired, name).descriptor.id().clone()
}

pub(super) fn endpoint(id: &ComponentId, port: &str) -> Endpoint {
    Endpoint::new(id.clone(), PortId::try_new(port).unwrap())
}

pub(crate) fn relationship<'d>(
    desired: &'d DesiredInstance,
    from: &str,
    to: &str,
) -> &'d DesiredRelationship {
    let (from, to) = (id(desired, from), id(desired, to));
    desired
        .topology
        .relationships
        .iter()
        .find(|edge| edge.definition.from.component == from && edge.definition.to.component == to)
        .unwrap_or_else(|| panic!("no connection from {from} to {to}"))
}
