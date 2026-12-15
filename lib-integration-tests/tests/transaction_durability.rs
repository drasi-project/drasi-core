// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    evaluation::variable_value::VariableValue,
    graph::StateStore,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    },
};
use drasi_lib::graph::*;
use drasi_lib::test_support::lifecycle_contexts;
use serde_json::json;
use std::{
    fs::OpenOptions,
    io::Write,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

const CRASH_EXIT: i32 = 74;
const TRANSACTION_ID: &str = "4aea9fc2-4d34-5897-b4bf-26eddc85b78c";
const CONNECTED_QUERY_ID: &str = "00000000-0000-0000-0000-000000000402";
const FIRST_QUERY_ID: &str = "00000000-0000-0000-0000-000000000403";
const SECOND_QUERY_ID: &str = "00000000-0000-0000-0000-000000000404";

struct ArithmeticStep {
    descriptor: ComponentDescriptor,
    label: String,
    add: i64,
    multiply: i64,
    trace: PathBuf,
    crash_before_commit: bool,
}

#[async_trait]
impl Component for ArithmeticStep {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl ContinuousModel for ArithmeticStep {
    async fn transform(&mut self, _: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        anyhow::bail!("the transaction container must call its participants directly")
    }
}

#[async_trait]
impl TransactionalContinuousModel for ArithmeticStep {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    fn transaction_output_schema(&self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &TransactionContext<'_>,
    ) -> Result<ChangeEnvelope> {
        assert_eq!(context.step_id(), self.descriptor.id());
        let count = match context.get("counter").await? {
            None => 1,
            Some(ElementValue::Integer(previous)) => previous + 1,
            value => anyhow::bail!("invalid counter: {value:?}"),
        };
        context.put("counter", ElementValue::Integer(count)).await?;
        assert_eq!(
            context.get("counter").await?,
            Some(ElementValue::Integer(count))
        );
        let mut trace = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.trace)?;
        writeln!(trace, "{}:{count}", self.label)?;
        trace.sync_all()?;
        if self.crash_before_commit && self.label == "second" {
            // Bypass rollback guards and destructors after both steps staged writes.
            std::process::exit(CRASH_EXIT);
        }
        let mut changes = GraphChangeCodec::decode_changes(&input)?;
        for change in &mut changes {
            let SourceChange::Insert {
                element: Element::Node { properties, .. },
            } = change
            else {
                anyhow::bail!("expected an inserted node")
            };
            let Some(ElementValue::Integer(value)) = properties.get("value") else {
                anyhow::bail!("missing input value")
            };
            let value = (value + self.add) * self.multiply;
            properties.insert("value", ElementValue::Integer(value));
            properties.insert(
                &format!("{}_count", self.label),
                ElementValue::Integer(count),
            );
        }
        Ok(GraphChangeCodec::derive_changes(
            &input,
            &changes,
            StreamId::try_new(format!("{}/out", self.label))?,
            input.system().sequence(),
        )?)
    }
}

struct ArithmeticFactory {
    trace: PathBuf,
    crash_before_commit: bool,
}

impl TransactionalContinuousModelFactory for ArithmeticFactory {
    fn implementation(&self) -> ImplementationIdentity {
        ImplementationIdentity::try_new("test.continuous-model/crash-arithmetic", "1")
            .expect("implementation")
    }
    fn configuration_version(&self) -> u32 {
        1
    }
    fn create(
        &self,
        step: &TransactionStepDefinition,
    ) -> Result<Box<dyn TransactionalContinuousModel>> {
        Ok(Box::new(ArithmeticStep {
            descriptor: ComponentDescriptor::try_new(
                step.id.clone(),
                vec![
                    PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    ),
                    PortDescriptor::new(
                        PortId::try_new("out")?,
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    ),
                ],
            )?,
            label: step.configuration["label"]
                .as_str()
                .context("missing step label")?
                .to_owned(),
            add: step.configuration["add"].as_i64().context("missing add")?,
            multiply: step.configuration["multiply"]
                .as_i64()
                .context("missing multiply")?,
            trace: self.trace.clone(),
            crash_before_commit: self.crash_before_commit,
        }))
    }
}

fn storage(root: &Path) -> Arc<dyn StateStore> {
    lib_integration_tests::rocksdb_indexes(root)
}

async fn transaction(root: &Path, crash_before_commit: bool) -> Result<TransactionModel> {
    let mut subject = transaction_unstarted(root, crash_before_commit).await?;
    subject.start(&lifecycle_contexts::start()).await?;
    Ok(subject)
}

async fn transaction_unstarted(root: &Path, crash_before_commit: bool) -> Result<TransactionModel> {
    let factory = Arc::new(ArithmeticFactory {
        trace: root.join("steps.log"),
        crash_before_commit,
    });
    let mut registry = TransactionalContinuousModelRegistry::default();
    registry.register(factory.clone())?;
    let subject = TransactionModel::new(
        TransactionModelDefinition {
            graph_id: "transaction-crash".into(),
            id: ComponentId::try_new(TRANSACTION_ID)?,
            output_stream: StreamId::try_new("sequence/out")?,
            steps: [
                ("00000000-0000-0000-0000-000000000405", "first", 2, 1),
                ("00000000-0000-0000-0000-000000000406", "second", 0, 4),
            ]
            .into_iter()
            .map(|(id, label, add, multiply)| {
                Ok(TransactionStepDefinition {
                    name: label.to_string(),
                    id: ComponentId::try_new(id)?,
                    implementation: factory.implementation(),
                    configuration_version: 1,
                    configuration: json!({"label": label, "add": add, "multiply": multiply}),
                })
            })
            .collect::<Result<_>>()?,
            outbox_capacity: NonZeroUsize::new(4).expect("transaction capacity"),
        },
        Arc::new(registry),
        storage(&root.join("transaction")),
    )
    .await?;
    Ok(subject)
}

fn input(sequence: u64, value: i64) -> Result<InputEnvelope> {
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope: GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("source", &sequence.to_string()),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: sequence,
                    },
                    properties: ElementPropertyMap::from(json!({"value": value})),
                },
            },
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?,
    })
}

type Query = drasi_host_sdk::plugins::PluginComponentProxy;

async fn query(root: &Path, name: &str, id: ComponentId) -> Result<Query> {
    let mut subject = query_unstarted(root, name, id).await?;
    subject
        .initialize(&lifecycle_contexts::initialize())
        .await?;
    subject.start(&lifecycle_contexts::start()).await?;
    Ok(subject)
}

/// A persistent query from the continuous query plugin.
async fn query_unstarted(root: &Path, name: &str, id: ComponentId) -> Result<Query> {
    let plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_continuous_model_query::QUERY_INDEXED
        })
        .context("indexed query factory")?;
    factory.create_component_with_processing(
        id,
        json!({
            "query": "MATCH (n:Item) RETURN n.value AS value, n.first_count AS first_count, n.second_count AS second_count",
            "stream": format!("{name}/out"),
            "outboxCapacity": 8,
        }),
        drasi_plugin_sdk::wire::Scope {
            instance_id: "transaction-crash".into(),
            graph_id: "transaction-crash".into(),
            generation: 1,
        },
        storage(&root.join(name)),
    )
}

struct ReplaySource {
    descriptor: ComponentDescriptor,
    sequence: u64,
}

#[async_trait]
impl Component for ReplaySource {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for ReplaySource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        self.sequence += 1;
        if self.sequence > 3 {
            return Ok(None);
        }
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: input(self.sequence, self.sequence as i64 + 2)?.envelope,
        }))
    }
}

struct CrashReaction {
    descriptor: ComponentDescriptor,
    root: PathBuf,
    crash: bool,
}

#[async_trait]
impl Component for CrashReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for CrashReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let mut external = OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.root.join("external.log"))?;
        assert_eq!(input.envelope.changes().operations().len(), 1);
        let ChangeOperation::Added { after, .. } = &input.envelope.changes().operations()[0] else {
            anyhow::bail!("expected a new query row");
        };
        let row = QueryChangeCodec::decode_row(after)?;
        let Some(VariableValue::Integer(value)) = row.values.get("value") else {
            anyhow::bail!("missing computed value");
        };
        writeln!(
            external,
            "{:?}|{}",
            input.envelope.changes().id(),
            value.as_i64().context("value range")?
        )?;
        external.sync_all()?;
        if self.crash {
            // The external effect happened, but the graph has not acknowledged handling.
            std::process::exit(CRASH_EXIT);
        }
        Ok(())
    }
}

async fn connected_pipeline(root: &Path, boundary: &str, crash: bool) -> Result<()> {
    let profiles: Vec<_> = boundary.split('-').skip(1).collect();
    anyhow::ensure!(profiles.len() == 2, "expected two downstream pipe profiles");
    let source_id = ComponentId::try_new("ba12c37d-5d98-534f-b2d1-8d22f57cba08")?;
    let transaction_id = ComponentId::try_new(TRANSACTION_ID)?;
    let query_id = ComponentId::try_new(CONNECTED_QUERY_ID)?;
    let reaction_id = ComponentId::try_new("04136f2d-e10f-57e8-a2ff-d8150254a16f")?;
    let mut builder = Graph::builder("transaction-crash")
        .continuous_model(
            drasi_lib::graph::ComponentName::try_new("fixture-model-1")
                .expect("fixture component name"),
            Box::new(transaction_unstarted(root, false).await?),
        )
        .continuous_model(
            drasi_lib::graph::ComponentName::try_new("fixture-model-2")
                .expect("fixture component name"),
            Box::new(query_unstarted(root, "connected-query", query_id.clone()).await?),
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-1")
                .expect("fixture component name"),
            Box::new(CrashReaction {
                descriptor: ComponentDescriptor::try_new(
                    reaction_id.clone(),
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::new([
                            PipeCapability::DurableAcceptance,
                            PipeCapability::ExplicitAcknowledgement,
                        ]),
                    )],
                )?,
                root: root.to_owned(),
                crash,
            }),
        );
    let mut accepted_source = 0;
    for (name, from, to, schema, profile, owner) in [
        (
            "source",
            &source_id,
            &transaction_id,
            GraphChangeCodec::schema(),
            "qos",
            "00000000-0000-0000-0000-000000000401",
        ),
        (
            "sequence",
            &transaction_id,
            &query_id,
            GraphChangeCodec::schema(),
            profiles[0],
            "00000000-0000-0000-0000-000000000407",
        ),
        (
            "connected-query",
            &query_id,
            &reaction_id,
            QueryChangeCodec::schema(),
            profiles[1],
            "00000000-0000-0000-0000-000000000402",
        ),
    ] {
        let indexes = storage(&root.join("pipes"))
            .create_indexes("connected", &ComponentId::try_new(owner)?)
            .await?;
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1024 * 1024).expect("codec limit"));
        codec.register_schema(schema)?;
        let id = ResourceId::try_new(name)?;
        let capacity = NonZeroUsize::new(1).expect("single-event capacity");
        let stream = StreamId::try_new(format!("{name}/out"))?;
        let (provider, resource): (Box<dyn PipeProvider>, ResourceHandle) = match profile {
            "qos" => {
                let definition = QosChannelDefinition {
                    stream: stream.clone(),
                    capacity,
                    durable: true,
                    retention: RetentionPolicy::Backpressure,
                };
                let channel =
                    QosChannel::persistent(definition.clone(), indexes, codec, "journal").await?;
                if name == "source" {
                    // Resume at durable acceptance: unhandled accepted input remains in this journal.
                    accepted_source = channel.progress().await?.producer_sequence.unwrap_or(0);
                }
                (
                    Box::new(definition.pipe(
                        id.clone(),
                        "subscriber",
                        SubscriptionStart::Earliest,
                    )),
                    channel.resource(),
                )
            }
            "retained" => {
                let store = Arc::new(RetainedStoreResource(Arc::new(
                    IndexedEnvelopeStore::try_new(
                        indexes,
                        Arc::new(codec),
                        "journal",
                        capacity,
                        RetentionPolicy::Backpressure,
                    )?,
                )));
                (
                    Box::new(RetainedPipeConfig {
                        resource: id.clone(),
                        capacity,
                        durable: true,
                        retention: RetentionPolicy::Backpressure,
                        gap_policy: ReplayGapPolicy::Strict,
                    }),
                    ResourceHandle::new(ResourcePurpose::State, store.clone()).with_cleanup(store),
                )
            }
            _ => anyhow::bail!("unknown profile {profile}"),
        };
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                purpose: ResourcePurpose::State,
                ownership: ResourceOwnership::Graph,
                binding: Arc::from(name),
            })?
            .provide_resource(id, resource)?
            .bind_stream(Endpoint::new(from.clone(), PortId::try_new("out")?), stream)
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(from.clone(), PortId::try_new("out")?),
                    Endpoint::new(to.clone(), PortId::try_new("in")?),
                ),
                provider,
            );
    }
    let mut graph = builder
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
            Box::new(ReplaySource {
                descriptor: ComponentDescriptor::try_new(
                    source_id,
                    vec![PortDescriptor::new(
                        PortId::try_new("out")?,
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::new([PipeCapability::DurableAcceptance]),
                    )],
                )?,
                sequence: accepted_source,
            }),
        )
        .build()?;
    tokio::time::timeout(Duration::from_secs(20), graph.start()?).await??;
    anyhow::ensure!(
        !crash,
        "seed must terminate inside the reaction, before acknowledgement"
    );
    assert_eq!(graph.state(), GraphState::Completed);
    graph.dispose().await?;
    drop(graph);

    let mut restored = query(root, "connected-query", query_id).await?;
    assert_eq!(rows(&restored).await?, [(20, 1, 1), (24, 2, 2), (28, 3, 3)]);
    // The plugin finishes its activation in a continuation; it must not
    // re-emit output the reaction already handled.
    if restored.has_pending_emissions() {
        assert!(restored.continue_transform().await?.is_empty());
    }
    assert!(!restored.has_pending_emissions());
    restored.stop(&lifecycle_contexts::stop()).await?;
    let trace = std::fs::read_to_string(root.join("steps.log"))?;
    for committed in ["first:1", "second:1"] {
        assert_eq!(
            trace.lines().filter(|line| *line == committed).count(),
            1,
            "the first transaction demonstrably committed before the reaction crashed"
        );
    }
    // Trace writes are outside the transaction: a later, interrupted transaction
    // can leave staged trace entries and legitimately execute again after rollback.
    // It reads the source through the source's persistent journal, as in
    // the graph.
    let mut restored_transaction = transaction_unstarted(root, false).await?;
    restored_transaction
        .start(&lifecycle_contexts::start().with_persistent_connections(
            std::collections::BTreeSet::from([StreamId::try_new("source/out")?]),
        ))
        .await?;
    let duplicate = restored_transaction
        .transform(journaled_input(root, 3).await?)
        .await?;
    restored_transaction.delivery_completed(&duplicate).await?;
    restored_transaction
        .stop(&lifecycle_contexts::stop())
        .await?;
    assert_eq!(
        std::fs::read_to_string(root.join("steps.log"))?,
        trace,
        "replaying an already committed input must not execute participants again"
    );
    let external = std::fs::read_to_string(root.join("external.log"))?;
    let lines: Vec<_> = external.lines().collect();
    assert!(
        lines.len() >= 4,
        "three rows and at least one unacknowledged effect retry"
    );
    assert_eq!(
        lines[0], lines[1],
        "replay preserves the logical result identity"
    );
    let mut identities = std::collections::BTreeMap::new();
    for line in &lines {
        let (identity, value) = line.rsplit_once('|').context("effect record")?;
        if let Some(previous) = identities.insert(value, identity) {
            assert_eq!(
                previous, identity,
                "retry must preserve logical result identity"
            );
        }
    }
    assert_eq!(
        identities.keys().copied().collect::<Vec<_>>(),
        ["20", "24", "28"]
    );
    Ok(())
}

/// The source's change `sequence` as the source journal holds it, with the
/// producer marker the graph stamped on it, as the transaction received it.
async fn journaled_input(root: &Path, sequence: u64) -> Result<InputEnvelope> {
    let indexes = storage(&root.join("pipes"))
        .create_indexes(
            "connected",
            &ComponentId::try_new("00000000-0000-0000-0000-000000000401")?,
        )
        .await?;
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1024 * 1024).expect("codec limit"));
    codec.register_schema(GraphChangeCodec::schema())?;
    let definition = QosChannelDefinition {
        stream: StreamId::try_new("source/out")?,
        capacity: NonZeroUsize::new(1).expect("single-event capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    };
    let channel = QosChannel::persistent(definition.clone(), indexes, codec, "journal").await?;
    let resource = ResourceId::try_new("source")?;
    let mut pipe = definition
        .pipe(resource.clone(), "replayer", SubscriptionStart::Earliest)
        .bind(&std::collections::BTreeMap::from([(
            resource,
            channel.resource(),
        )]))
        .await?;
    let mut receiver = pipe.pipe.take_receiver()?;
    let envelope = loop {
        let (envelope, _, _) = tokio::time::timeout(Duration::from_secs(3), receiver.receive())
            .await?
            .context("the journal holds the change")?
            .context("the journal holds the change")?
            .into_parts();
        if envelope.system().sequence() == sequence {
            break envelope;
        }
    };
    pipe.control.cancel();
    drop((pipe, receiver));
    channel.shutdown().await?;
    Ok(InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in")?,
        envelope,
    })
}

async fn deliver(query: &mut Query, output: &[OutputEnvelope]) -> Result<usize> {
    assert_eq!(output.len(), 1);
    let output = query
        .transform(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: output[0].envelope.clone(),
        })
        .await?;
    query.delivery_completed(&output).await?;
    Ok(output.len())
}

/// The query's current rows; a query that has not published any has none.
async fn rows(query: &Query) -> Result<Vec<(i64, i64, i64)>> {
    let view = query
        .query_api()
        .context("query API")?
        .recovery_reader()
        .context("query recovery reader")?
        .recovery_view(None)
        .await;
    let view = match view {
        Err(drasi_contracts::OutputReadError::NotReady(_)) => return Ok(Vec::new()),
        view => view?,
    };
    let mut result = Vec::new();
    for record in view.snapshot.rows.values() {
        let row = QueryChangeCodec::decode_row(record)?;
        let integer = |name: &str| match row.values.get(name) {
            Some(VariableValue::Integer(value)) => value.as_i64().context("integer range"),
            value => anyhow::bail!("missing integer {name}: {value:?}"),
        };
        result.push((
            integer("value")?,
            integer("first_count")?,
            integer("second_count")?,
        ));
    }
    result.sort_unstable();
    Ok(result)
}

#[tokio::test]
#[ignore = "worker explicitly invoked by transaction crash tests"]
async fn transaction_crash_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var("DRASI_TRANSACTION_CRASH_ROOT")?);
    let boundary = std::env::var("DRASI_TRANSACTION_CRASH_BOUNDARY")?;
    let phase = std::env::var("DRASI_TRANSACTION_CRASH_PHASE")?;
    std::fs::write(
        root.join(format!("{phase}.pid")),
        std::process::id().to_string(),
    )?;
    if boundary.starts_with("connected-") {
        anyhow::ensure!(
            matches!(phase.as_str(), "seed" | "recover"),
            "unknown phase"
        );
        return connected_pipeline(&root, &boundary, phase == "seed").await;
    }
    let precommit = boundary == "before-commit";
    let mut subject = transaction(&root, precommit && phase == "seed").await?;
    let mut first = query(&root, "first-query", ComponentId::try_new(FIRST_QUERY_ID)?).await?;
    let mut second = query(
        &root,
        "second-query",
        ComponentId::try_new(SECOND_QUERY_ID)?,
    )
    .await?;
    let mut codec = EnvelopeCodec::new(NonZeroUsize::new(64 * 1024 * 1024).expect("codec limit"));
    codec.register_schema(GraphChangeCodec::schema())?;

    if phase == "seed" {
        let output = subject.transform(input(1, 3)?).await?;
        assert!(
            !precommit,
            "the second step must exit before the container commits"
        );
        let mut saved = std::fs::File::create(root.join("committed.bin"))?;
        saved.write_all(&codec.encode(&output[0].envelope)?)?;
        saved.sync_all()?;
        if boundary != "before-delivery" {
            assert_eq!(deliver(&mut first, &output).await?, 1);
        }
        if matches!(boundary.as_str(), "after-delivery" | "after-confirmation") {
            assert_eq!(deliver(&mut second, &output).await?, 1);
        }
        if boundary == "after-confirmation" {
            subject.delivery_completed(&output).await?;
        }
        std::process::exit(CRASH_EXIT);
    }

    anyhow::ensure!(phase == "recover", "unknown phase");
    assert_eq!(
        std::fs::read_to_string(root.join("steps.log"))?,
        "first:1\nsecond:1\n"
    );
    if precommit {
        assert!(!subject.has_pending_emissions());
        assert!(rows(&first).await?.is_empty());
        assert!(rows(&second).await?.is_empty());
        let output = subject.transform(input(1, 3)?).await?;
        assert_eq!(deliver(&mut first, &output).await?, 1);
        assert_eq!(deliver(&mut second, &output).await?, 1);
        subject.delivery_completed(&output).await?;
        assert_eq!(
            std::fs::read_to_string(root.join("steps.log"))?,
            "first:1\nsecond:1\nfirst:1\nsecond:1\n",
            "both uncommitted counters and input progress must roll back after process death"
        );
    } else if boundary == "after-confirmation" {
        assert!(!subject.has_pending_emissions());
    } else {
        assert!(subject.has_pending_emissions());
        let original = codec.decode(&std::fs::read(root.join("committed.bin"))?)?;
        let replay = subject.on_wakeup().await?;
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].envelope.changes().id(), original.changes().id());
        assert_eq!(
            replay[0].envelope.changes().operations(),
            original.changes().operations()
        );
        assert!(replay[0].envelope.system().sequence() > original.system().sequence());
        assert_eq!(
            GraphProducerProgress::from_envelope(&replay[0].envelope)?,
            GraphProducerProgress::from_envelope(&original)?
        );
        assert_eq!(
            deliver(&mut first, &replay).await?,
            usize::from(boundary == "before-delivery")
        );
        assert_eq!(
            deliver(&mut second, &replay).await?,
            usize::from(boundary != "after-delivery")
        );
        subject.delivery_completed(&replay).await?;
    }
    assert_eq!(rows(&first).await?, [(20, 1, 1)]);
    assert_eq!(rows(&second).await?, [(20, 1, 1)]);
    let trace = std::fs::read_to_string(root.join("steps.log"))?;
    if !precommit {
        assert_eq!(
            trace, "first:1\nsecond:1\n",
            "committed steps must not run during replay"
        );
    }
    let duplicate = subject.transform(input(1, 3)?).await?;
    assert_eq!(deliver(&mut first, &duplicate).await?, 0);
    assert_eq!(deliver(&mut second, &duplicate).await?, 0);
    subject.delivery_completed(&duplicate).await?;
    assert_eq!(std::fs::read_to_string(root.join("steps.log"))?, trace);
    let next = subject.transform(input(2, 4)?).await?;
    assert_eq!(deliver(&mut first, &next).await?, 1);
    assert_eq!(deliver(&mut second, &next).await?, 1);
    subject.delivery_completed(&next).await?;
    assert_eq!(rows(&first).await?, [(20, 1, 1), (24, 2, 2)]);
    assert_eq!(rows(&second).await?, [(20, 1, 1), (24, 2, 2)]);
    assert_eq!(
        std::fs::read_to_string(root.join("steps.log"))?,
        format!("{trace}first:2\nsecond:2\n")
    );
    subject.stop(&lifecycle_contexts::stop()).await?;
    first.stop(&lifecycle_contexts::stop()).await?;
    second.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn process_crashes_preserve_transaction_atomicity_and_partial_fanout_recovery() -> Result<()>
{
    let executable = std::env::current_exe()?;
    for boundary in [
        "before-commit",
        "before-delivery",
        "partial-fanout",
        "after-delivery",
        "after-confirmation",
        "connected-retained-retained",
        "connected-retained-qos",
        "connected-qos-retained",
        "connected-qos-qos",
    ] {
        let directory = tempfile::tempdir()?;
        for phase in ["seed", "recover"] {
            let child = tokio::process::Command::new(&executable)
                .args([
                    "--ignored",
                    "--exact",
                    "transaction_crash_worker",
                    "--nocapture",
                ])
                .env("DRASI_TRANSACTION_CRASH_ROOT", directory.path())
                .env("DRASI_TRANSACTION_CRASH_BOUNDARY", boundary)
                .env("DRASI_TRANSACTION_CRASH_PHASE", phase)
                .kill_on_drop(true)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let pid = child.id().context("worker PID")?;
            assert_ne!(pid, std::process::id());
            let output = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
                .await
                .with_context(|| format!("{phase}/{boundary} timed out"))??;
            let expected = if phase == "seed" { CRASH_EXIT } else { 0 };
            anyhow::ensure!(
                output.status.code() == Some(expected),
                "{phase}/{boundary}: expected exit {expected}, got {}; stdout={}; stderr={}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                std::fs::read_to_string(directory.path().join(format!("{phase}.pid")))?,
                pid.to_string()
            );
        }
    }
    Ok(())
}
