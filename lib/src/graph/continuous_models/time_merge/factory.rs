// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

/// The source time-merge model's kind.
pub(in crate::graph) const SOURCE_TIME_MERGE_KIND: &str =
    "drasi.continuous-model/source-time-merge";

/// What happens to an event older than the last one sent on `out`, as a
/// definition writes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum LatePolicy {
    #[default]
    FailAndRetain,
    Route,
    Discard,
}

impl From<LatePolicy> for LateEventPolicy {
    fn from(policy: LatePolicy) -> Self {
        match policy {
            LatePolicy::FailAndRetain => Self::FailAndRetain,
            LatePolicy::Route => Self::Route,
            LatePolicy::Discard => Self::Discard,
        }
    }
}

impl From<LateEventPolicy> for LatePolicy {
    fn from(policy: LateEventPolicy) -> Self {
        match policy {
            LateEventPolicy::FailAndRetain => Self::FailAndRetain,
            LateEventPolicy::Route => Self::Route,
            LateEventPolicy::Discard => Self::Discard,
        }
    }
}

/// The stored settings (4.5): the authored bounds and policy, and the
/// derived graph ID, component ID, output stream, input streams and
/// volatility. The `late` port's stream is the one the graph binds to it.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    graph_id: String,
    component_id: ComponentId,
    stream: StreamId,
    input_streams: Vec<StreamId>,
    volatile: bool,
    reorder_window_ms: u64,
    max_wait_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    idle_timeout_ms: Option<u64>,
    max_buffered_events: NonZeroUsize,
    max_buffered_bytes: NonZeroUsize,
    #[serde(default)]
    late_policy: LatePolicy,
}

impl Settings {
    fn of(definition: &SourceTimeMergeDefinition, persistent: bool) -> Self {
        Self {
            graph_id: definition.graph_id.clone(),
            component_id: definition.id.clone(),
            stream: definition.output_stream.clone(),
            input_streams: definition.sources.clone(),
            volatile: !persistent,
            reorder_window_ms: definition.reorder_window_ms,
            max_wait_ms: definition.max_wait_ms,
            idle_timeout_ms: definition.idle_timeout_ms,
            max_buffered_events: definition.max_buffered_events,
            max_buffered_bytes: definition.max_buffered_bytes,
            late_policy: definition.late_policy.into(),
        }
    }

    fn persistent(&self) -> bool {
        !self.volatile
    }

    /// The merger's definition, with `late` as the late output's stream.
    fn definition(&self, late: Option<StreamId>) -> SourceTimeMergeDefinition {
        let late_policy = LateEventPolicy::from(self.late_policy);
        SourceTimeMergeDefinition {
            graph_id: self.graph_id.clone(),
            id: self.component_id.clone(),
            sources: self.input_streams.clone(),
            output_stream: self.stream.clone(),
            late_output_stream: (late_policy == LateEventPolicy::Route)
                .then_some(late)
                .flatten(),
            reorder_window_ms: self.reorder_window_ms,
            max_wait_ms: self.max_wait_ms,
            idle_timeout_ms: self.idle_timeout_ms,
            max_buffered_events: self.max_buffered_events,
            max_buffered_bytes: self.max_buffered_bytes,
            late_policy,
        }
    }

    /// The merger's ports. A routed late port is described under a stream
    /// distinct from the others; the graph binds its actual stream.
    fn descriptor(&self) -> anyhow::Result<ComponentDescriptor> {
        let late = StreamId::try_new(format!("{}/late", self.component_id))?;
        self.definition(Some(late))
            .descriptor(&GraphChangeCodec::schema(), self.persistent())
    }

    fn configuration(&self) -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
        let serde_json::Value::Object(values) = serde_json::to_value(self)? else {
            anyhow::bail!("time merge settings are an object");
        };
        Ok(values
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect())
    }
}

impl SourceTimeMergeDefinition {
    /// Describe the standard graph-change merger without acquiring resources.
    ///
    /// `storage` selects a graph-owned [`SourceTimeMergeStorage`] dependency.
    /// Omit it for volatile operation. Bind `out` and, when configured, `late`
    /// to this definition's streams; connect exactly the declared input streams
    /// to `in`. Custom executable schemas still use the object-based constructor.
    pub fn specification(
        &self,
        storage: Option<ResourceId>,
    ) -> anyhow::Result<ComponentSpecification> {
        let persistent = storage.is_some();
        Ok(ComponentSpecification {
            descriptor: self.descriptor(&GraphChangeCodec::schema(), persistent)?,
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: ImplementationIdentity::try_new(SOURCE_TIME_MERGE_KIND, "1")?,
            configuration_version: 1,
            configuration: Settings::of(self, persistent).configuration()?,
            dependencies: storage
                .map(|id| BTreeMap::from([(Arc::from("storage"), vec![id])]))
                .unwrap_or_default(),
        })
    }
}

/// Reconstructible graph-change source-time merging, including routed late
/// output and independent persistent storage. Registered by
/// [`FactoryRegistry::standard`].
pub(crate) struct SourceTimeMergeFactory {
    descriptor: FactoryDescriptor,
}

/// The settings a definition writes and those DrasiLib derives (4.5).
// INVARIANT: constant time merge settings
#[allow(clippy::expect_used)]
fn settings_schema() -> ConfigurationSchema {
    use drasi_contracts::definition::{DerivedSetting, DERIVED_KEYWORD};
    let derived = |value_type, description: &str, setting: DerivedSetting| {
        ConfigurationField::described(
            value_type,
            true,
            description,
            serde_json::json!({DERIVED_KEYWORD: setting.as_str()}),
        )
        .expect("constant time merge settings")
    };
    let setting = |value_type, required, description: &str, keywords| {
        ConfigurationField::described(value_type, required, description, keywords)
            .expect("constant time merge settings")
    };
    let positive = serde_json::json!({"minimum": 1});
    ConfigurationSchema {
        fields: BTreeMap::from([
            (
                Arc::from("graphId"),
                derived(
                    ConfigurationType::String,
                    "The ID of the graph.",
                    DerivedSetting::GraphId,
                ),
            ),
            (
                Arc::from("componentId"),
                derived(
                    ConfigurationType::String,
                    "The merger's own component ID.",
                    DerivedSetting::ComponentId,
                ),
            ),
            (
                Arc::from("stream"),
                derived(
                    ConfigurationType::String,
                    "The stream of the ordered `out` port.",
                    DerivedSetting::Stream,
                ),
            ),
            (
                Arc::from("inputStreams"),
                derived(
                    ConfigurationType::Array,
                    "The stream of each input, in order; the order breaks ties between equal times.",
                    DerivedSetting::InputStreams,
                ),
            ),
            (
                Arc::from("volatile"),
                derived(
                    ConfigurationType::Boolean,
                    "Whether the buffer is lost at a restart: true exactly when the component's store is volatile.",
                    DerivedSetting::Volatile,
                ),
            ),
            (
                Arc::from("reorderWindowMs"),
                setting(
                    ConfigurationType::Integer,
                    true,
                    "How far behind an input's latest time, in milliseconds, an event may arrive and still be put in order.",
                    serde_json::json!({"minimum": 0}),
                ),
            ),
            (
                Arc::from("maxWaitMs"),
                setting(
                    ConfigurationType::Integer,
                    true,
                    "The longest an event is held, in milliseconds, before it and everything earlier is released.",
                    positive.clone(),
                ),
            ),
            (
                Arc::from("idleTimeoutMs"),
                setting(
                    ConfigurationType::Integer,
                    false,
                    "An input with no events for this many milliseconds stops holding the others back. Without it every input always counts.",
                    positive.clone(),
                ),
            ),
            (
                Arc::from("maxBufferedEvents"),
                setting(
                    ConfigurationType::Integer,
                    true,
                    "The most events held.",
                    positive.clone(),
                ),
            ),
            (
                Arc::from("maxBufferedBytes"),
                setting(
                    ConfigurationType::Integer,
                    true,
                    "The most bytes held.",
                    positive,
                ),
            ),
            (
                Arc::from("latePolicy"),
                setting(
                    ConfigurationType::String,
                    false,
                    "What happens to an event older than the last one sent on `out`: failAndRetain (default) keeps it and fails the component, route sends it on the `late` port, discard drops it with a warning and a count. The `late` port exists only with route, so this setting takes no reference.",
                    serde_json::json!({"enum": ["failAndRetain", "route", "discard"]}),
                ),
            ),
        ]),
        allow_additional: false,
    }
}

impl Default for SourceTimeMergeFactory {
    // INVARIANT: fixed time merge identity
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(SOURCE_TIME_MERGE_KIND, "1")
                    .expect("fixed time merge identity"),
                role: ComponentRole::ContinuousModel,
                configuration_version: 1,
                configuration: settings_schema(),
                dependencies: BTreeMap::from([(
                    Arc::from("storage"),
                    ResourceRequirement {
                        minimum: 0,
                        ..ResourceRequirement::exactly_one::<SourceTimeMergeStorage>(
                            ResourcePurpose::StateStore,
                        )
                    },
                )]),
            },
        }
    }
}

fn settings(specification: &ComponentSpecification) -> anyhow::Result<Settings> {
    settings_of(&specification.configuration)
}

fn settings_of(configuration: &BTreeMap<Arc<str>, ConfigurationValue>) -> anyhow::Result<Settings> {
    let values = configuration
        .iter()
        .map(|(name, value)| match value.literal() {
            Some(value) => Ok((name.to_string(), value)),
            None => anyhow::bail!(
                "configuration field {name} of a time merge cannot take a reference here"
            ),
        })
        .collect::<anyhow::Result<serde_json::Map<_, _>>>()?;
    Ok(serde_json::from_value(serde_json::Value::Object(values))?)
}

/// The stream the graph binds to the merger's `late` port.
fn late_stream(context: &ConstructionContext) -> anyhow::Result<StreamId> {
    let graph = context.output_catalogue().desired_graph();
    graph
        .nodes
        .iter()
        .find(|node| node.descriptor.id() == &context.component_id)
        .and_then(|node| node.output_streams.get(&port("late")).cloned())
        .ok_or_else(|| anyhow::anyhow!("the time merge's late port has no bound stream"))
}

#[async_trait]
impl ComponentFactory for SourceTimeMergeFactory {
    /// Durable exactly when its store is (it then requires its
    /// own persistent storage owner).
    fn declare(
        &self,
        request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        let persistent = matches!(
            request.specification.configuration.get("volatile"),
            Some(ConfigurationValue::Literal(serde_json::Value::Bool(false)))
        );
        Ok(super::time_merge_declaration(
            &request.specification.descriptor,
            persistent,
        ))
    }
    fn kind_capabilities(&self) -> drasi_contracts::KindCapabilities {
        super::super::built_in_kind_capabilities("storage")
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn record_schemas(&self) -> Vec<Arc<Schema>> {
        vec![GraphChangeCodec::schema()]
    }
    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        _port: &crate::graph::PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        Some(drasi_contracts::definition::RecordNamespace::FromInput)
    }

    fn primary_ports(&self) -> PortPrimaries {
        PortPrimaries::new(Some(port("in")), Some(port("out")))
    }

    fn binds_inputs(&self) -> bool {
        true
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        crate::graph::literal_setting(&configuration, "latePolicy", "the merger's ports")?;
        crate::graph::literal_setting(&configuration, "volatile", "the merger's ports")?;
        let settings = settings_of(&configuration)?;
        anyhow::ensure!(
            settings.component_id == id,
            "time merge settings belong to another component"
        );
        Ok(ComponentSpecification {
            descriptor: settings.descriptor()?,
            role: ComponentRole::ContinuousModel,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
        let settings = settings(specification)?;
        anyhow::ensure!(
            specification.role == ComponentRole::ContinuousModel
                && specification.completion.is_none()
                && &settings.component_id == specification.descriptor.id()
                && specification.descriptor == settings.descriptor()?,
            "time merge descriptor differs from its settings"
        );
        let storage = specification
            .dependencies
            .get("storage")
            .map_or(0, Vec::len);
        anyhow::ensure!(
            storage == usize::from(settings.persistent()),
            "persistent time merge requires exactly one storage owner; volatile mode takes none"
        );
        Ok(())
    }

    fn validate_scope(
        &self,
        graph: &str,
        specification: &ComponentSpecification,
        declarations: &BTreeMap<ResourceId, ResourceSpecification>,
        resources: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<()> {
        self.validate(specification)?;
        anyhow::ensure!(
            settings(specification)?.graph_id == graph,
            "time merge settings belong to another graph"
        );
        for id in specification
            .dependencies
            .get("storage")
            .into_iter()
            .flatten()
        {
            if let Some(declaration) = declarations.get(id) {
                anyhow::ensure!(
                    declaration.ownership == ResourceOwnership::Graph,
                    "time merge storage requires graph cleanup ownership"
                );
            }
            if let Some(handle) = resources.get(id) {
                anyhow::ensure!(
                    handle.has_cleanup(),
                    "time merge storage has no cleanup owner"
                );
                handle.get::<SourceTimeMergeStorage>()?.validate_owner(
                    None,
                    graph,
                    specification.descriptor.id(),
                )?;
            }
        }
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let settings =
            settings(&context.specification).map_err(ComponentCreationError::terminal)?;
        let late = if settings.late_policy == LatePolicy::Route {
            Some(late_stream(&context).map_err(ComponentCreationError::terminal)?)
        } else {
            None
        };
        let persistent = settings.persistent();
        let definition = settings.definition(late);
        let inputs: BTreeSet<_> = context
            .input_bindings()
            .iter()
            .map(|binding| binding.stream.clone())
            .collect();
        if inputs != definition.sources.iter().cloned().collect()
            || context
                .input_bindings()
                .iter()
                .any(|binding| binding.input_port != port("in"))
        {
            return Err(ComponentCreationError::terminal(anyhow::anyhow!(
                "time merge requires exactly its declared source streams connected to in"
            )));
        }
        let mut merger =
            SourceTimeMergeModel::construct(definition, GraphChangeCodec::schema(), persistent)
                .map_err(ComponentCreationError::terminal)?;
        merger
            .set_construction_scope(context.instance_id.clone())
            .map_err(ComponentCreationError::terminal)?;
        if persistent {
            let storage = context
                .resources::<SourceTimeMergeStorage>("storage")
                .map_err(ComponentCreationError::terminal)?
                .pop()
                .ok_or_else(|| {
                    ComponentCreationError::terminal(anyhow::anyhow!(
                        "time merge storage is unavailable"
                    ))
                })?;
            storage
                .validate_owner(
                    Some(&context.instance_id),
                    &context.graph_id,
                    &context.component_id,
                )
                .map_err(ComponentCreationError::terminal)?;
            let (transaction, lease) = storage
                .open()
                .await
                .map_err(ComponentCreationError::retryable)?;
            merger
                .bindings
                .bind_standalone_owner(storage.provider(), Arc::downgrade(&transaction))
                .map_err(ComponentCreationError::terminal)?;
            merger.transaction = Some(transaction);
            merger._storage_lease = Some(lease);
            merger.publish();
        }
        Ok(ConstructedComponent::continuous_model(Box::new(merger)))
    }
}
