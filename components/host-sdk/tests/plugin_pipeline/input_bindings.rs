// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use tokio::sync::mpsc;

struct BindingSource {
    descriptor: ComponentDescriptor,
    receiver: mpsc::Receiver<ChangeEnvelope>,
}

impl BindingSource {
    fn new(name: &str) -> Result<(Self, mpsc::Sender<ChangeEnvelope>)> {
        let (sender, receiver) = mpsc::channel(2);
        Ok((
            Self {
                descriptor: ComponentDescriptor::try_new(
                    id(name),
                    vec![PortDescriptor::new(
                        PortId::try_new("out")?,
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                receiver,
            },
            sender,
        ))
    }
}

#[async_trait]
impl Component for BindingSource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for BindingSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        Ok(self.receiver.recv().await.map(|envelope| OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").expect("fixture port"),
            envelope,
        }))
    }
}

fn event(stream_name: &str, sequence: u64) -> Result<ChangeEnvelope> {
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: metadata(),
                properties: ElementPropertyMap::from(json!({"value":sequence})),
            },
        },
        stream(stream_name),
        sequence,
        None,
    )
    .map_err(Into::into)
}

fn capture(name: &str) -> Result<Box<dyn Reaction>> {
    let mut reaction = HostCapture::new(
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(AtomicBool::new(false)),
    );
    reaction.descriptor = ComponentDescriptor::try_new(
        id(name),
        vec![PortDescriptor::new(
            PortId::try_new("in")?,
            PortDirection::Input,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?;
    Ok(Box::new(reaction))
}

async fn observations(path: &Path, count: usize) -> Result<Vec<Value>> {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            match std::fs::read_to_string(path) {
                Ok(contents) if contents.ends_with('\n') => {
                    let lines: Vec<_> = contents.lines().collect();
                    if lines.len() >= count {
                        return lines
                            .into_iter()
                            .map(|line| serde_json::from_str(line).map_err(Into::into))
                            .collect();
                    }
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?
}

async fn separately_loaded_continuous_model_receives_live_input_bindings_case() -> Result<()> {
    let plugin = shared::delivery_reaction_plugin()?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == "fixture.continuous-model/input-bindings"
        })
        .context("missing input-binding continuous model in recovery fixture")?
        .clone();
    assert!(factory.metadata().capabilities.input_binding_updates);
    assert!(!factory.metadata().capabilities.binds_inputs);
    let directory = directory()?;
    let path = directory.path().join("input-bindings.jsonl");
    let (left, left_sender) = BindingSource::new("left")?;
    let (right, right_sender) = BindingSource::new("right")?;
    let left_id = left.descriptor().id().clone();
    let right_id = right.descriptor().id().clone();
    let mut graph = Graph::builder("plugin-input-bindings")
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
            Box::new(left),
        )
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-2")
                .expect("fixture component name"),
            Box::new(right),
        )
        .component(
            name("model"),
            factory.specification(id("model"), json!({"observations":path}))?,
            factory,
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-1")
                .expect("fixture component name"),
            capture("spare")?,
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-2")
                .expect("fixture component name"),
            capture("terminal")?,
        )
        .connect(
            edge("left", "model"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .connect(
            edge("left", "spare"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .connect(
            edge("right", "spare"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .connect(
            edge("model", "terminal"),
            Box::new(BoundedPipeConfig { capacity: 2 }),
        )
        .bind_stream(endpoint("left", "out"), stream("left/out"))
        .bind_stream(endpoint("right", "out"), stream("right/out"))
        .bind_stream(endpoint("model", "out"), stream("model/out"))
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let driver = async {
        let result = async {
            let startup = control.startup_report().await?;
            assert_eq!(
                startup.summary,
                OperationSummary::Completed,
                "{startup:?}; observed: {:#?}",
                control.observed()
            );
            let generation = control.observed().components[&id("model")].generation;
            left_sender.send(event("left/out", 1)?).await?;
            let first = observations(&path, 1).await?;
            assert_eq!(
                first[0],
                json!({
                    "stream":"left/out",
                    "bindings":[{
                        "input_port":"in",
                        "output":{"component":left_id,"port":"out"},
                        "stream":"left/out"
                    }]
                })
            );
            let preview = control
                .preview(
                    control.desired_snapshot().revision,
                    vec![
                        DesiredMutation::Unbind {
                            edge: edge("left", "model"),
                            policy: RemovalPolicy::Reject,
                        },
                        DesiredMutation::Bind(DesiredRelationship {
                            definition: edge("right", "model"),
                            policy: RelationshipPolicy::default(),
                            pipe: DesiredPipe::Bounded { capacity: 2 },
                        }),
                    ],
                )
                .await?;
            assert!(!preview.replaced().contains(&id("model")));
            let report = control
                .reconcile(preview, TopologyBindings::default())
                .await?;
            assert!(report.committed && report.failures.is_empty(), "{report:?}");
            assert_eq!(
                control.observed().components[&id("model")].generation,
                generation,
                "live input binding must not reconstruct the continuous model"
            );
            right_sender.send(event("right/out", 1)?).await?;
            let actual = observations(&path, 2).await?;
            assert_eq!(
                actual[1],
                json!({
                    "stream":"right/out",
                    "bindings":[{
                        "input_port":"in",
                        "output":{"component":right_id,"port":"out"},
                        "stream":"right/out"
                    }]
                })
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (outcome, driven) =
        tokio::time::timeout(TIMEOUT, async { tokio::join!(run, driver) }).await?;
    driven?;
    assert!(matches!(outcome, Err(GraphError::Cancelled)), "{outcome:?}");
    graph.shutdown().await?;
    Ok(())
}

async fn separately_loaded_subscriber_receives_input_bindings_case() -> Result<()> {
    use drasi_core::interface::FailureMode;
    use drasi_plugin_sdk::wire::Scope;

    let plugin = shared::delivery_reaction_plugin()?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == "fixture.reaction/input-binding-subscriber"
        })
        .context("missing input-binding subscriber in recovery fixture")?;
    let directory = directory()?;
    let path = directory.path().join("subscriber-bindings.json");
    let mut subscriber = factory
        .create_delivery_reaction(
            id("subscriber"),
            json!({"observations":path}),
            Scope {
                instance_id: "input-bindings".into(),
                graph_id: "input-bindings".into(),
                generation: 1,
            },
            storage(&directory.path().join("subscriber-state")),
            DeliveryOptions {
                scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
                max_streams: NonZeroUsize::new(2).expect("nonzero stream limit"),
                receipts_per_stream: NonZeroUsize::new(2).expect("nonzero receipt limit"),
            },
            Vec::new(),
        )
        .await?;
    subscriber.initialize(&crate::hooks::initialize()).await?;
    assert!(subscriber.binds_inputs());
    for (producer, stream_name, before_start) in
        [("left", "left/out", true), ("right", "right/out", false)]
    {
        let bindings = vec![InputBinding {
            input_port: PortId::try_new("in")?,
            output: OutputEndpoint::new(id(producer), PortId::try_new("out")?),
            stream: stream(stream_name),
        }];
        subscriber.bind_inputs(&bindings).await?;
        let actual: Vec<InputBinding> = serde_json::from_slice(&std::fs::read(&path)?)?;
        assert_eq!(actual, bindings);
        if before_start {
            subscriber.start(&crate::hooks::start()).await?;
        }
    }
    subscriber.stop(&crate::hooks::stop()).await?;
    Ok(())
}

#[test]
fn transaction_steps_reject_required_input_binding_updates() -> Result<()> {
    let plugin = shared::delivery_reaction_plugin()?;
    let factory = plugin
        .transactional_factories()
        .into_iter()
        .find(|factory| {
            factory.implementation().name.as_ref()
                == "fixture.continuous-model/input-binding-transactional"
        })
        .context("missing input-binding transaction fixture")?;
    let definition = TransactionStepDefinition {
        name: "step".into(),
        id: id("step"),
        implementation: factory.implementation(),
        configuration_version: factory.configuration_version(),
        configuration: json!({"observations": "unused"}),
    };
    let error = match factory.create(&definition) {
        Ok(_) => anyhow::bail!("transaction step unexpectedly accepted binding updates"),
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("transaction steps cannot receive graph input-binding updates"),
        "{error:#}"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn separately_loaded_continuous_model_receives_live_input_bindings_current_thread(
) -> Result<()> {
    separately_loaded_continuous_model_receives_live_input_bindings_case().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn separately_loaded_continuous_model_receives_live_input_bindings_multi_thread() -> Result<()>
{
    separately_loaded_continuous_model_receives_live_input_bindings_case().await
}

#[tokio::test(flavor = "current_thread")]
async fn separately_loaded_subscriber_receives_input_bindings_current_thread() -> Result<()> {
    separately_loaded_subscriber_receives_input_bindings_case().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn separately_loaded_subscriber_receives_input_bindings_multi_thread() -> Result<()> {
    separately_loaded_subscriber_receives_input_bindings_case().await
}
