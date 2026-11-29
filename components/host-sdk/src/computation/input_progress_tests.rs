// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{position_policy_fixture as fixture, *};
use drasi_core::{computation::InMemoryComputationProvider, interface::StorageDurability};
use futures_util::poll;
use sdk::Factory as _;
use std::sync::{atomic::AtomicBool, OnceLock};

const GRAPH: &str = "plugin-input-progress";
fn id(value: u128) -> ComponentId {
    component_id(value)
}
fn named_id(value: &str) -> ComponentId {
    id(match value {
        "input" => 113,
        "producer" => 749,
        "first" => 451,
        "second" => 768,
        "plugin-sink-0" => 1100,
        "plugin-sink-1" => 1101,
        "first-sink-0" => 1200,
        "first-sink-1" => 1201,
        "second-sink-0" => 1202,
        "second-sink-1" => 1203,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}
fn scope() -> sdk::Scope {
    sdk::Scope {
        instance_id: GRAPH.into(),
        graph_id: GRAPH.into(),
        generation: 1,
    }
}
fn definition() -> anyhow::Result<sdk::PluginDefinition> {
    sdk::PluginDefinition::new(
        "fixture/input-progress",
        "1",
        fixture::factories(),
        vec![GraphChangeCodec::schema()],
    )
}
fn plugin() -> anyhow::Result<Arc<PluginLibrary>> {
    PluginLibrary::from_definition(definition()?)
}
fn factory(plugin: &PluginLibrary, role: ComponentRole) -> Arc<PluginComponentFactory> {
    plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().role == role
                && factory
                    .metadata()
                    .implementation
                    .name
                    .starts_with("fixture/position-policy-")
        })
        .unwrap()
        .clone()
}
fn sink_factory(plugin: &PluginLibrary, completion: SinkCompletion) -> Arc<PluginComponentFactory> {
    plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().role == ComponentRole::Sink
                && factory.metadata().completion == Some(completion)
                && factory
                    .metadata()
                    .implementation
                    .name
                    .starts_with("fixture/input-progress-")
        })
        .expect("sink fixture")
        .clone()
}
fn command(kind: &str, payload: Value) -> anyhow::Result<Vec<u8>> {
    sdk::wire::encode(&sdk::ControlMessage {
        from: id(451),
        generation: 1,
        direction: sdk::ControlDirection::Upstream,
        notification: sdk::ControlNotification::Custom {
            kind: kind.into(),
            payload,
        },
    })
}
async fn control(proxy: &PluginComponentProxy, kind: &str, payload: Value) -> anyhow::Result<()> {
    proxy
        .inner
        .unit(abi::operation::CONTROL, &command(kind, payload)?)
        .await
}
fn closed(error: &anyhow::Error) {
    let code = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<sdk::transport::Failure>())
        .unwrap()
        .code;
    assert!(
        matches!(code, abi::status::CLOSED | abi::status::CANCELLED),
        "expected closed or cancelled capability, got {code}"
    );
}
/// A plugin query on in-memory indexes whose committed input owner is `owner`.
fn query(owner: Arc<QuerySourceProgress>) -> anyhow::Result<PluginComponentProxy> {
    plugin_query(GRAPH, owner, "MATCH (n:Item) RETURN n.value AS value", 8)
}

fn plugin_query(
    instance: &str,
    owner: Arc<QuerySourceProgress>,
    text: &str,
    outbox_capacity: usize,
) -> anyhow::Result<PluginComponentProxy> {
    super::bootstrap_node_tests::indexed_query_factory().create_component_with_processing_owner(
        owner.component_id().clone(),
        json!({
            "query": text, "stream": format!("{}/out", owner.component_id()),
            "outboxCapacity": outbox_capacity, "volatile": true,
        }),
        sdk::Scope {
            instance_id: instance.into(),
            graph_id: owner.graph_id().into(),
            generation: 1,
        },
        Arc::new(InMemoryComputationProvider),
        Some(owner),
    )
}

fn export() -> &'static sdk::ExportedPlugin {
    static EXPORT: OnceLock<sdk::ExportedPlugin> = OnceLock::new();
    EXPORT.get_or_init(|| sdk::ExportedPlugin::new(definition().unwrap()).unwrap())
}
unsafe extern "C" fn metadata() -> *const abi::Metadata {
    export().metadata()
}

#[test]
fn position_policy_malformed_extension_rejects_before_entry() {
    static ENTERED: AtomicBool = AtomicBool::new(false);
    unsafe extern "C" fn entry(_: *mut abi::PluginHandle) -> abi::Status {
        ENTERED.store(true, Ordering::Release);
        abi::Status::ok()
    }
    unsafe extern "C" fn extension() -> *const abi::position_policy::PluginPositionPolicyV1 {
        static TABLE: abi::position_policy::PluginPositionPolicyV1 =
            abi::position_policy::PluginPositionPolicyV1 {
                header: abi::Header::new::<abi::position_policy::PluginPositionPolicyV1>(),
                version: abi::position_policy::VERSION + 1,
                reserved: 0,
                inspect: None,
                position_policy: None,
            };
        &TABLE
    }
    assert!(unsafe {
        PluginLibrary::from_entry_points_with(
            metadata,
            entry,
            crate::computation::EntryPoints {
                position_policy: Some(extension),
                ..Default::default()
            },
        )
    }
    .is_err());
    assert!(!ENTERED.load(Ordering::Acquire));
}

#[test]
fn input_progress_binding_is_optional_scoped_and_not_atomic() -> anyhow::Result<()> {
    for plugin in [
        plugin()?,
        super::super::factory::recovery_tests::recovery_fixture()?,
    ] {
        let handled = sink_factory(&plugin, SinkCompletion::Handled);
        let requirement = &handled.descriptor().dependencies["input_progress"];
        assert_eq!(requirement.role, ResourceRole::Checkpoint);
        assert_eq!((requirement.minimum, requirement.maximum), (0, Some(1)));
        assert_eq!(
            requirement.concrete_type,
            Some(std::any::TypeId::of::<QuerySourceProgressResource>())
        );
        let untracked = handled.create_component(id(101), json!({"mode":"fanout"}))?;
        assert_eq!(untracked.recovery_contract(), ComponentRecovery::default());
        let owner = Arc::new(QuerySourceProgress::new(GRAPH, id(101))?);
        let tracked = handled.create_component_with_input_progress(
            id(101),
            json!({"mode":"fanout"}),
            scope(),
            owner.clone(),
        )?;
        assert_eq!(
            tracked.recovery_contract(),
            ComponentRecovery::default().with_volatile_input_progress(owner.clone())
        );
        assert!(owner.snapshot().checkpoints.is_empty() && !owner.snapshot().persistent);
        for wrong in [
            Arc::new(QuerySourceProgress::new("wrong", id(101))?),
            Arc::new(QuerySourceProgress::new(GRAPH, id(905))?),
        ] {
            assert!(handled
                .create_component_with_input_progress(
                    id(101),
                    json!({"mode":"fanout"}),
                    scope(),
                    wrong,
                )
                .is_err());
        }
        let mut specification = handled.specification(id(101), json!({"mode":"fanout"}))?;
        handled.validate(&specification)?;
        specification.dependencies.insert(
            "input_progress".into(),
            vec![ResourceId::try_new("progress")?],
        );
        handled.validate(&specification)?;
        specification
            .dependencies
            .get_mut("input_progress")
            .unwrap()
            .push(ResourceId::try_new("second")?);
        assert!(handled.validate(&specification).is_err());
        for invalid in plugin.factories().iter().filter(|factory| {
            factory.metadata().role == ComponentRole::Source
                || factory.metadata().completion == Some(SinkCompletion::Accepted)
                || factory.metadata().capabilities.services.consumer.is_some()
        }) {
            assert!(!invalid
                .descriptor()
                .dependencies
                .contains_key("input_progress"));
            assert!(invalid
                .create_component_with_input_progress(
                    id(101),
                    json!({"mode":"fanout"}),
                    scope(),
                    owner.clone(),
                )
                .is_err());
        }
        let producer_owner = Arc::new(QuerySourceProgress::new(GRAPH, id(749))?);
        let producer = factory(&plugin, ComponentRole::Transformer)
            .create_component_with_input_progress(
                id(749),
                json!({"mode":"fanout"}),
                scope(),
                producer_owner.clone(),
            )?;
        assert_eq!(
            producer.recovery_contract(),
            ComponentRecovery::default().with_volatile_input_progress(producer_owner)
        );
    }
    for factory in super::plugin()
        .factories()
        .iter()
        .filter(|factory| factory.metadata().role == ComponentRole::Service)
    {
        assert!(!factory
            .descriptor()
            .dependencies
            .contains_key("input_progress"));
        assert!(factory
            .create_component_with_input_progress(
                id(101),
                json!({}),
                scope(),
                Arc::new(QuerySourceProgress::new(GRAPH, id(101))?),
            )
            .is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn standalone_transaction_capable_factories_keep_volatile_handling_separate_from_atomic_steps(
) -> anyhow::Result<()> {
    for plugin in [
        super::plugin(),
        PluginLibrary::from_definition(super::definition()?)?,
    ] {
        let factory = plugin
            .factories()
            .iter()
            .find(|factory| {
                factory.metadata().role == ComponentRole::Transformer
                    && factory.metadata().capabilities.transactional
            })
            .expect("transaction-capable factory");
        assert!(factory
            .descriptor()
            .dependencies
            .contains_key("input_progress"));
        let owner = Arc::new(QuerySourceProgress::new(GRAPH, id(1089))?);
        let mut component = factory.create_component_with_input_progress(
            id(1089),
            json!({}),
            scope(),
            owner.clone(),
        )?;
        component
            .initialize(&crate::computation::test_hooks::initialize_ctx())
            .await?;
        assert_eq!(
            component.recovery_contract(),
            ComponentRecovery::default().with_volatile_input_progress(owner.clone()),
        );
        component
            .start(&crate::computation::test_hooks::start_ctx())
            .await?;
        let output = component
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: GraphChangeCodec::encode_changes(
                    &[],
                    StreamId::try_new("input/out")?,
                    1,
                    None,
                )?,
            })
            .await?;
        assert_eq!(output.len(), 1);
        component.delivery_completed(&output).await?;
        component
            .stop(&crate::computation::test_hooks::stop_ctx())
            .await?;
        assert!(!owner.snapshot().ready && owner.snapshot().checkpoints.is_empty());
        assert!(
            component.into_transactional().is_err(),
            "an actual input tracker cannot become an atomic participant"
        );
        assert!(
            factory
                .create_component(id(770), json!({}))?
                .into_transactional()
                .is_ok(),
            "the factory's separate transactional mode remains supported"
        );
    }
    Ok(())
}

mod graph_inputs {
    use super::*;
    use anyhow::Context;
    use tokio::sync::mpsc;

    const TIMEOUT: Duration = Duration::from_secs(10);

    struct Input {
        descriptor: ComponentDescriptor,
        receiver: mpsc::Receiver<ChangeEnvelope>,
        stops: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ComputationComponent for Input {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        async fn start(
            &mut self,
            _context: &drasi_lib::computation::v1::StartContext,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop(
            &mut self,
            _context: &drasi_lib::computation::v1::StopContext,
        ) -> anyhow::Result<()> {
            self.receiver.close();
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
        drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
        drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
        async fn dispose(
            &mut self,
            context: &drasi_lib::computation::v1::DisposeContext,
        ) -> anyhow::Result<()> {
            anyhow::ensure!(
                !context.erases_owned_state(),
                "this component does not support permanent state removal"
            );
            Ok(())
        }
    }
    #[async_trait]
    impl EnvelopeSource for Input {
        async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
            Ok(self.receiver.recv().await.map(|envelope| OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out").expect("fixture port"),
                envelope,
            }))
        }
    }

    fn endpoint(component: &str, port: &str) -> Endpoint {
        Endpoint::new(
            named_id(component),
            PortId::try_new(port).expect("fixture port"),
        )
    }

    fn input(sequence: u64) -> anyhow::Result<ChangeEnvelope> {
        let metadata = ElementMetadata {
            reference: ElementReference::new("input", "one"),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: sequence,
        };
        let change = match sequence {
            1 => SourceChange::Insert {
                element: Element::Node {
                    metadata,
                    properties: ElementPropertyMap::from(json!({"value":10})),
                },
            },
            2 => SourceChange::Update {
                removed_properties: Default::default(),
                element: Element::Node {
                    metadata,
                    properties: ElementPropertyMap::from(json!({"value":20})),
                },
            },
            3 => SourceChange::Delete { metadata },
            _ => anyhow::bail!("unexpected fixture input sequence"),
        };
        Ok(GraphChangeCodec::encode_change(
            change,
            StreamId::try_new("input/out")?,
            sequence,
            None,
        )?)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn input_progress_proxy_never_publishes_on_its_own() -> anyhow::Result<()> {
        for library in [
            plugin()?,
            super::super::super::factory::recovery_tests::recovery_fixture()?,
        ] {
            let owner = Arc::new(QuerySourceProgress::new(GRAPH, id(101))?);
            let before = sdk::progress::encode_snapshot(&owner.snapshot())?;
            let mut sink = sink_factory(&library, SinkCompletion::Handled)
                .create_component_with_input_progress(
                    id(101),
                    json!({"mode":"fanout"}),
                    scope(),
                    owner.clone(),
                )?;
            sink.initialize(&crate::computation::test_hooks::initialize_ctx())
                .await?;
            assert!(sink.recovery_contract().replay_retention().is_none());
            sink.start(&crate::computation::test_hooks::start_ctx())
                .await?;
            sink.handle(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: input(1)?,
            })
            .await?;
            sink.stop(&crate::computation::test_hooks::stop_ctx())
                .await?;
            assert_eq!(sdk::progress::encode_snapshot(&owner.snapshot())?, before);
            sink.start(&crate::computation::test_hooks::start_ctx())
                .await?;
            sink.inner
                .unit(
                    abi::operation::CONTROL,
                    &command(
                        "expect-handled",
                        json!({
                            "starts":2, "stops":1, "effects":effects(1),
                        }),
                    )?,
                )
                .await?;
            sink.stop(&crate::computation::test_hooks::stop_ctx())
                .await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn input_progress_factory_resolves_a_real_checkpoint_resource() -> anyhow::Result<()> {
        for library in [
            plugin()?,
            super::super::super::factory::recovery_tests::recovery_fixture()?,
        ] {
            for wrong_type in [false, true] {
                let factory = sink_factory(&library, SinkCompletion::Handled);
                let owner = Arc::new(QuerySourceProgress::new(GRAPH, id(101))?);
                let resource = ResourceId::try_new("input-progress")?;
                let mut specification = factory.specification(id(101), json!({"mode":"fanout"}))?;
                specification
                    .dependencies
                    .insert("input_progress".into(), vec![resource.clone()]);
                let handle = if wrong_type {
                    ResourceHandle::new(ResourceRole::Checkpoint, owner.clone())
                } else {
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(owner.clone())),
                    )
                };
                let (send, receive) = mpsc::channel(1);
                let graph = ComputationGraph::builder(GRAPH)
                    .declare_resource(ResourceSpecification {
                        id: resource.clone(),
                        role: ResourceRole::Checkpoint,
                        ownership: ResourceOwnership::Borrowed,
                        binding: "input-progress".into(),
                    })?
                    .provide_resource(resource, handle)?
                    .source(
                        ComponentName::try_new("input")?,
                        Box::new(Input {
                            descriptor: ComponentDescriptor::try_new(
                                id(113),
                                vec![super::super::port(PortDirection::Output)],
                            )?,
                            receiver: receive,
                            stops: Arc::new(AtomicUsize::new(0)),
                        }),
                    )
                    .component(ComponentName::try_new("sink")?, specification, factory)
                    .bind_stream(endpoint("input", "out"), StreamId::try_new("input/out")?)
                    .connect(
                        EdgeDefinition::new(
                            endpoint("input", "out"),
                            Endpoint::new(id(101), PortId::try_new("in")?),
                        ),
                        Box::new(BoundedPipeConfig { capacity: 1 }),
                    )
                    .build();
                if wrong_type {
                    assert!(graph.is_err());
                    continue;
                }
                let mut graph = graph?;
                let mut updates = owner.subscribe();
                let run = graph.start()?;
                let control = run.control();
                let result = tokio::time::timeout(TIMEOUT, async {
                    tokio::join!(run, async {
                        let result = async {
                            send.send(input(1)?).await?;
                            loop {
                                let state = updates.borrow_and_update().clone();
                                if state.checkpoints.len() == 1
                                    && state
                                        .checkpoints
                                        .values()
                                        .all(|checkpoint| checkpoint.sequence == 1)
                                {
                                    anyhow::ensure!(!state.persistent && state.ready);
                                    return Ok::<_, anyhow::Error>(());
                                }
                                updates.changed().await?;
                            }
                        }
                        .await;
                        control.cancel();
                        result
                    })
                })
                .await;
                let cleanup = graph.shutdown().await;
                let (run, observed) = result?;
                observed?;
                assert!(matches!(run, Ok(()) | Err(GraphError::Cancelled)));
                cleanup?;
            }
        }
        Ok(())
    }

    struct Capture {
        descriptor: ComponentDescriptor,
        sender: Option<mpsc::Sender<ChangeEnvelope>>,
        stops: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl ComputationComponent for Capture {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        async fn start(
            &mut self,
            _context: &drasi_lib::computation::v1::StartContext,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop(
            &mut self,
            _context: &drasi_lib::computation::v1::StopContext,
        ) -> anyhow::Result<()> {
            self.sender.take();
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
        drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
        drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
        async fn dispose(
            &mut self,
            context: &drasi_lib::computation::v1::DisposeContext,
        ) -> anyhow::Result<()> {
            anyhow::ensure!(
                !context.erases_owned_state(),
                "this component does not support permanent state removal"
            );
            Ok(())
        }
    }
    #[async_trait]
    impl EnvelopeSink for Capture {
        fn completion(&self) -> SinkCompletion {
            SinkCompletion::Handled
        }
        async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
            anyhow::ensure!(
                input.envelope.system().control().is_none(),
                "a graph control reached the subscriber"
            );
            self.sender
                .as_ref()
                .context("capture is stopped")?
                .send(input.envelope)
                .await?;
            Ok(())
        }
    }

    fn check_query_effect(
        envelope: &ChangeEnvelope,
        query: &str,
        sequence: u64,
        signatures: &mut std::collections::BTreeMap<String, u64>,
    ) -> anyhow::Result<Value> {
        use drasi_contracts::exchange::ResultDiff;
        let result = QueryChangeCodec::to_query_result(envelope)?;
        anyhow::ensure!(
            result.query_id == named_id(query) && result.sequence == sequence,
            "{result:?}"
        );
        let (before, after) = if query == "first" {
            (json!({"value":10}), json!({"value":20}))
        } else {
            (json!({"scaled":100}), json!({"scaled":200}))
        };
        let signature = match (sequence, result.results.as_slice()) {
            (
                1,
                [ResultDiff::Add {
                    data,
                    row_signature,
                }],
            ) if data == &before => *row_signature,
            (
                2,
                [ResultDiff::Update {
                    before: old,
                    after: new,
                    row_signature,
                    ..
                }],
            ) if old == &before && new == &after => *row_signature,
            (
                3,
                [ResultDiff::Delete {
                    data,
                    row_signature,
                }],
            ) if data == &after => *row_signature,
            _ => anyhow::bail!("unexpected independent query effect: {result:?}"),
        };
        if let Some(previous) = signatures.insert(query.into(), signature) {
            anyhow::ensure!(previous == signature, "query row identity changed");
        }
        Ok(serde_json::to_value(result.results)?)
    }

    /// A plugin transformer with input progress fans out to two plugin
    /// queries and two plugin sinks, each subscribed through its own edge and
    /// reporting its own progress. Every subscriber handles every input once.
    async fn transformer_fanout(instance: &str) -> anyhow::Result<()> {
        let library = plugin()?;
        let core = drasi_lib::DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(super::super::bootstrap_node_tests::query_factory())
            .with_id(instance)
            .build()
            .await?;
        let graph_control = core.computation_control()?;
        let graph_id = graph_control.desired_snapshot().id.to_string();
        let initial_nodes = graph_control.desired_snapshot().nodes.len();
        let source_stops = Arc::new(AtomicUsize::new(0));
        let mut captures = Vec::new();
        let mut plugin_sinks = Vec::new();
        let mut sender = None;
        let result = tokio::time::timeout(TIMEOUT, async {
            let owners: Vec<_> = ["first", "second"]
                .into_iter()
                .map(|name| {
                    QuerySourceProgress::new(graph_id.clone(), named_id(name)).map(Arc::new)
                })
                .collect::<std::result::Result<_, _>>()?;
            let producer_owner = Arc::new(QuerySourceProgress::new(
                graph_id.clone(),
                named_id("producer"),
            )?);
            let sink_owners: Vec<_> = (0..2)
                .map(|index| {
                    QuerySourceProgress::new(
                        graph_id.clone(),
                        named_id(&format!("plugin-sink-{index}")),
                    )
                    .map(Arc::new)
                })
                .collect::<std::result::Result<_, _>>()?;
            let proxy = factory(&library, ComponentRole::Transformer)
                .create_component_with_input_progress(
                    named_id("producer"),
                    json!({"mode":"fanout"}),
                    sdk::Scope {
                        instance_id: instance.into(),
                        graph_id: graph_id.clone(),
                        generation: 1,
                    },
                    producer_owner.clone(),
                )?;
            let (send, receive) = mpsc::channel(1);
            sender = Some(send);
            let mut builder = ComputationGraph::builder(graph_id.as_str())
                .source(
                    ComponentName::try_new("input")?,
                    Box::new(Input {
                        descriptor: ComponentDescriptor::try_new(
                            named_id("input"),
                            vec![super::super::port(PortDirection::Output)],
                        )?,
                        receiver: receive,
                        stops: source_stops.clone(),
                    }),
                )
                .transformer(ComponentName::try_new("producer")?, Box::new(proxy))
                .bind_stream(endpoint("input", "out"), StreamId::try_new("input/out")?)
                .bind_stream(
                    endpoint("producer", "out"),
                    StreamId::try_new(format!("{}/out", named_id("producer")))?,
                )
                .connect(
                    EdgeDefinition::new(endpoint("input", "out"), endpoint("producer", "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
            let mut results = Vec::new();
            for ((name, owner), text) in ["first", "second"].into_iter().zip(owners.iter()).zip([
                "MATCH (n:Item) RETURN n.value AS value",
                "MATCH (n:Item) RETURN n.value * 10 AS scaled",
            ]) {
                let query = super::plugin_query(instance, owner.clone(), text, 4)?;
                let reader = query
                    .output_readers()
                    .ports()
                    .get(&PortId::try_new("out")?)
                    .and_then(|readers| readers.snapshot())
                    .cloned()
                    .context("query result snapshot reader")?;
                results.push((name.to_owned(), reader));
                builder = builder
                    .transformer(ComponentName::try_new(name)?, Box::new(query))
                    .bind_stream(
                        endpoint(name, "out"),
                        StreamId::try_new(format!("{}/out", owner.component_id()))?,
                    )
                    .connect(
                        EdgeDefinition::new(endpoint("producer", "out"), endpoint(name, "in")),
                        Box::new(BoundedPipeConfig { capacity: 1 }),
                    );
            }
            for (index, owner) in sink_owners.iter().enumerate() {
                let name = format!("plugin-sink-{index}");
                let sink = sink_factory(&library, SinkCompletion::Handled)
                    .create_component_with_input_progress(
                        owner.component_id().clone(),
                        json!({"mode":"fanout"}),
                        sdk::Scope {
                            instance_id: instance.into(),
                            graph_id: graph_id.clone(),
                            generation: 1,
                        },
                        owner.clone(),
                    )?;
                plugin_sinks.push((name.clone(), sink.inner.clone()));
                builder = builder
                    .sink(ComponentName::try_new(name.as_str())?, Box::new(sink))
                    .connect(
                        EdgeDefinition::new(
                            endpoint("producer", "out"),
                            endpoint(name.as_str(), "in"),
                        ),
                        Box::new(BoundedPipeConfig { capacity: 1 }),
                    );
            }
            for upstream in ["first", "second"] {
                let schema = QueryChangeCodec::schema();
                for subscriber in 0..2 {
                    let name = format!("{upstream}-sink-{subscriber}");
                    let (send, receive) = mpsc::channel(4);
                    let stops = Arc::new(AtomicUsize::new(0));
                    builder = builder
                        .sink(
                            ComponentName::try_new(name.as_str())?,
                            Box::new(Capture {
                                descriptor: ComponentDescriptor::try_new(
                                    named_id(&name),
                                    vec![PortDescriptor::new(
                                        PortId::try_new("in")?,
                                        PortDirection::Input,
                                        schema.descriptor().clone(),
                                        PipeRequirements::default(),
                                    )],
                                )?,
                                sender: Some(send),
                                stops: stops.clone(),
                            }),
                        )
                        .connect(
                            EdgeDefinition::new(endpoint(upstream, "out"), endpoint(&name, "in")),
                            Box::new(BoundedPipeConfig { capacity: 1 }),
                        );
                    captures.push((upstream, name, receive, stops));
                }
            }
            let report = core.add_components(builder.build_components()?).await?;
            anyhow::ensure!(
                core.desired_configuration()?.revision == report.revision,
                "{report:?}"
            );
            tokio::time::timeout(TIMEOUT, async {
                loop {
                    let status = core.reconcile_desired_state().await?;
                    if let Some(error) = status.error {
                        anyhow::bail!("managed fanout reconciliation failed: {error}");
                    }
                    if graph_control.desired_snapshot().nodes.len() == initial_nodes + 10 {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await??;
            core.start().await?;
            for name in ["input", "producer", "first", "second"]
                .into_iter()
                .chain(captures.iter().map(|(_, name, _, _)| name.as_str()))
                .chain(plugin_sinks.iter().map(|(name, _)| name.as_str()))
            {
                let component = core.component_by_name(&ComponentName::try_new(name)?)?;
                core.component_by_id(component.id())?.wait_started().await?;
            }
            let subscribers: Vec<_> = owners.iter().chain(sink_owners.iter()).cloned().collect();
            anyhow::ensure!(subscribers
                .iter()
                .all(|owner| owner.snapshot().checkpoints.is_empty()));
            let mut signatures = std::collections::BTreeMap::new();
            for sequence in 1..=3 {
                sender
                    .as_ref()
                    .context("input sender")?
                    .send(input(sequence)?)
                    .await?;
                let mut branch_effects = std::collections::BTreeMap::new();
                for (upstream, name, receiver, _) in &mut captures {
                    let envelope = receiver
                        .recv()
                        .await
                        .with_context(|| format!("sink {name} stopped early"))?;
                    let effect =
                        check_query_effect(&envelope, upstream, sequence, &mut signatures)?;
                    if let Some(previous) = branch_effects.insert(*upstream, effect.clone()) {
                        anyhow::ensure!(
                            previous == effect,
                            "query subscribers received different effects"
                        );
                    }
                }
                let handled = |state: &SourceProgressSnapshot| {
                    state.checkpoints.len() == 1
                        && !state.persistent
                        && state
                            .checkpoints
                            .values()
                            .all(|position| position.sequence == sequence)
                };
                tokio::time::timeout(TIMEOUT, async {
                    while !subscribers
                        .iter()
                        .chain(std::iter::once(&producer_owner))
                        .all(|owner| handled(&owner.snapshot()))
                    {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .context("every subscriber's own progress")?;
                for (_, sink) in &plugin_sinks {
                    sink.unit(
                        abi::operation::CONTROL,
                        &command(
                            "expect-handled",
                            json!({
                                "starts":1, "stops":0, "effects":effects(sequence),
                            }),
                        )?,
                    )
                    .await?;
                }
                for (name, results) in &results {
                    let rows = results
                        .snapshot()
                        .await?
                        .records()
                        .values()
                        .map(|row| {
                            Ok(QueryChangeCodec::row_values_to_json(
                                &QueryChangeCodec::decode_row(row)?.values,
                            ))
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    let expected = match (name.as_str(), sequence) {
                        ("first", 1) => vec![json!({"value":10})],
                        ("first", 2) => vec![json!({"value":20})],
                        ("second", 1) => vec![json!({"scaled":100})],
                        ("second", 2) => vec![json!({"scaled":200})],
                        (_, 3) => vec![],
                        _ => unreachable!(),
                    };
                    anyhow::ensure!(rows == expected, "{name}: {rows:?} != {expected:?}");
                }
            }
            for (_, name, _, _) in &captures {
                let component = core.component_by_name(&ComponentName::try_new(name.as_str())?)?;
                anyhow::ensure!(core
                    .component_by_id(component.id())?
                    .observed()?
                    .failure
                    .is_none());
            }
            Ok::<_, anyhow::Error>(())
        })
        .await;
        let cleanup = tokio::time::timeout(TIMEOUT, core.shutdown()).await;
        result.context("transformer fanout timed out")??;
        cleanup.context("DrasiLib shutdown timed out")??;
        anyhow::ensure!(source_stops.load(Ordering::SeqCst) == 1);
        for (_, name, receiver, stops) in &mut captures {
            anyhow::ensure!(
                stops.load(Ordering::SeqCst) == 1,
                "sink {name} did not stop exactly once"
            );
            anyhow::ensure!(
                tokio::time::timeout(TIMEOUT, receiver.recv())
                    .await?
                    .is_none(),
                "sink {name} received duplicate handling"
            );
        }
        anyhow::ensure!(sender
            .context("input sender")?
            .send(input(1)?)
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn transformer_fanout_current_thread() -> anyhow::Result<()> {
        transformer_fanout("input-progress-fanout-current").await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn transformer_fanout_multi_thread() -> anyhow::Result<()> {
        transformer_fanout("input-progress-fanout-multi").await
    }

    fn effects(count: u64) -> Vec<Value> {
        [
            json!({"operation":"insert", "value":10, "sequence":1}),
            json!({"operation":"update", "value":20, "sequence":2}),
            json!({"operation":"delete", "value":null, "sequence":3}),
        ]
        .into_iter()
        .take(count as usize)
        .collect()
    }
}
