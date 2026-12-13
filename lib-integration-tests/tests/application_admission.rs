// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::IndexProvider,
    interface::FailureMode,
    models::{Element, ElementMetadata, ElementReference, SourceChange},
};
use drasi_lib::application::{ApplicationReaction, ApplicationSource};
use drasi_lib::graph::*;
use std::{future::Future, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
use tokio::sync::mpsc;

const GRAPH: &str = "plugin-application-admission";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero test bound")
}

fn event(sequence: u64) -> Result<ChangeEnvelope> {
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("input", &sequence.to_string()),
                    labels: Arc::from(vec![Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: Default::default(),
            },
        },
        StreamId::try_new("input/out")?,
        sequence,
        chrono::DateTime::from_timestamp_millis(i64::try_from(sequence)?),
    )
    .map_err(Into::into)
}

async fn channel(directory: &Path) -> Result<Arc<QosChannel>> {
    let provider = lib_integration_tests::rocksdb_indexes(directory);
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: StreamId::try_new("input/out")?,
            capacity: size(4),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        },
        provider
            .create_indexes(
                GRAPH,
                &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000132")
                    .expect("fixture UUID"),
            )
            .await?,
        codec,
        "application",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: GRAPH.into(),
            graph_id: GRAPH.into(),
            component_id: ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(2),
            receipts_per_producer: size(4),
        }),
    )
    .await?)
}

struct Capture {
    descriptor: ComponentDescriptor,
    output: mpsc::Sender<ChangeEnvelope>,
    block: bool,
}

#[async_trait]
impl Component for Capture {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeReaction for Capture {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        if self.block {
            std::future::pending::<()>().await;
        }
        self.output.send(input.envelope).await?;
        Ok(())
    }
}

fn graph(
    admission: &Arc<SourceAdmission>,
    block: bool,
) -> Result<(Graph, mpsc::Receiver<ChangeEnvelope>)> {
    let source = ApplicationSource::durable(
        ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        admission.clone(),
    )?;
    assert!(source.handle().is_none());
    assert_eq!(source.configuration()?["durable"], true);
    let output = source.output();
    let journal = ResourceId::try_new("journal")?;
    let (sender, receiver) = mpsc::channel(8);
    let graph = Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: journal.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "application-input".into(),
        })?
        .provide_resource(journal.clone(), admission.channel().resource())?
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-1")
                .expect("fixture component name"),
            Box::new(source),
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-1")
                .expect("fixture component name"),
            Box::new(Capture {
                descriptor: ComponentDescriptor::try_new(
                    ComponentId::try_new("701d75b8-b661-5f75-a091-8e21d0bfa98d")?,
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                output: sender,
                block,
            }),
        )
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(
                    ComponentId::try_new("701d75b8-b661-5f75-a091-8e21d0bfa98d")?,
                    PortId::try_new("in")?,
                ),
            ),
            Box::new(admission.channel().definition().pipe(
                journal,
                "capture",
                SubscriptionStart::Earliest,
            )),
        )
        .build()?;
    let recovery = graph.recovery_report(&RecoveryRequirement {
        consumer: ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        guarantees: [RecoveryGuarantee::Acceptance].into(),
    })?;
    assert!(recovery.satisfied(), "{recovery:?}");
    Ok((graph, receiver))
}

async fn admit(
    admission: &SourceAdmission,
    session: &ProducerSession,
    sequence: u64,
    input: &ChangeEnvelope,
) -> Result<AdmissionReceipt, PipeError> {
    loop {
        match admission.admit(session, sequence, input).await {
            Err(PipeError::Backend(error))
                if error.downcast_ref::<AdmissionRejection>()
                    == Some(&AdmissionRejection::Busy) =>
            {
                tokio::task::yield_now().await;
            }
            result => return result,
        }
    }
}

async fn receive(receiver: &mut mpsc::Receiver<ChangeEnvelope>, id: &str) -> Result<()> {
    let envelope = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await?
        .context("application delivery closed")?;
    assert_eq!(
        GraphChangeCodec::decode_changes(&envelope)?[0]
            .reference()
            .element_id
            .as_ref(),
        id
    );
    let progress =
        GraphProducerProgress::from_envelope(&envelope)?.context("durable producer identity")?;
    assert!(progress.identity().persistent());
    Ok(())
}

async fn active(admission: &SourceAdmission) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !admission.is_active()? {
            tokio::task::yield_now().await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

async fn lifecycle_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let channel = channel(directory.path()).await?;
    let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
    // Producer metadata is served before any activation, so a client can
    // resolve an uncertain outcome while the source is parked; input needs an
    // activation.
    let parked = admission
        .register_producer(ComponentId::try_new(
            "3c0f6a2e-8d4b-5e71-9a26-7b5d1c8e4f90",
        )?)
        .await?;
    assert!(matches!(
        admission.admit(&parked, 1, &event(1)?).await,
        Err(PipeError::Closed)
    ));
    assert_eq!(admission.admission_receipt(&parked, 1).await?, None);
    admission.retire_producer(&parked).await?;
    assert!(ApplicationSource::durable(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000135")
            .expect("fixture UUID"),
        admission.clone()
    )
    .is_err());
    let wrong_port = SourceAdmission::new(channel.clone(), PortId::try_new("elsewhere")?).await?;
    assert!(ApplicationSource::durable(
        ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        wrong_port
    )
    .is_err());
    {
        let (mut graph, mut delivered) = graph(&admission, false)?;
        let run = graph.start()?;
        let control = run.control();
        let work = async {
            let result = async {
                control.startup_report().await?;
                active(&admission).await?;
                let session = admission.register_producer(ComponentId::try_new("05917d50-b359-5767-9855-c3b33fa5e5e9")?).await?;
                let input = event(1)?;
                let receipt = admit(&admission, &session, 1, &input).await?;
                receive(&mut delivered, "1").await?;
                assert_eq!(admit(&admission, &session, 1, &input).await?, receipt);
                assert_eq!(admission.admission_receipt(&session, 1).await?, Some(receipt));
                let conflict = admit(&admission, &session, 1, &event(2)?).await;
                assert!(matches!(conflict, Err(PipeError::Backend(error))
                    if error.downcast_ref::<AdmissionRejection>() == Some(&AdmissionRejection::PayloadConflict(1))));
                assert_eq!(channel.progress().await?.accepted, 1);
                let source = control.component_handle_by_id(&ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?)?;
                source.stop().await?;
                assert!(matches!(admission.admit(&session, 2, &event(2)?).await, Err(PipeError::Closed)));
                assert_eq!(channel.progress().await?.accepted, 1);
                source.start().await?;
                active(&admission).await?;
                assert_eq!(admission.register_producer(ComponentId::try_new("05917d50-b359-5767-9855-c3b33fa5e5e9")?).await?, session);
                admit(&admission, &session, 2, &event(2)?).await?;
                receive(&mut delivered, "2").await?;
                Ok::<_, anyhow::Error>(())
            }.await;
            control.cancel();
            result
        };
        let (run, work) =
            tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(run, work) })
                .await?;
        let cleanup = graph.shutdown().await;
        work?;
        assert!(matches!(run, Err(GraphError::Cancelled)));
        cleanup?;
    }
    channel.shutdown().await?;
    Ok(())
}

async fn reopen_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut accepted = None;
    for blocked in [true, false] {
        let channel = channel(directory.path()).await?;
        let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
        {
            let (mut graph, mut delivered) = graph(&admission, blocked)?;
            let run = graph.start()?;
            let control = run.control();
            let work = async {
                let result = async {
                    control.startup_report().await?;
                    active(&admission).await?;
                    let session = admission
                        .register_producer(ComponentId::try_new(
                            "05917d50-b359-5767-9855-c3b33fa5e5e9",
                        )?)
                        .await?;
                    let receipt = admit(&admission, &session, 1, &event(1)?).await?;
                    if let Some(original) = &accepted {
                        assert_eq!(&receipt, original);
                    } else {
                        accepted = Some(receipt.clone());
                    }
                    assert_eq!(
                        admission.admission_receipt(&session, 1).await?,
                        Some(receipt)
                    );
                    assert_eq!(channel.progress().await?.accepted, 1);
                    if !blocked {
                        receive(&mut delivered, "1").await?;
                        assert!(
                            tokio::time::timeout(Duration::from_millis(20), delivered.recv())
                                .await
                                .is_err()
                        );
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                control.cancel();
                result
            };
            let (run, work) =
                tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(run, work) })
                    .await?;
            let cleanup = graph.shutdown().await;
            work?;
            assert!(matches!(run, Err(GraphError::Cancelled)));
            cleanup?;
        }
        channel.shutdown().await?;
    }
    Ok(())
}

async fn removal_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let channel = channel(directory.path()).await?;
    let original = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
    let mut accepted = None;
    for remove in [true, false] {
        let admission = if remove {
            original.clone()
        } else {
            SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?
        };
        let (mut graph, mut delivered) = graph(&admission, false)?;
        let run = graph.run()?;
        let control = run.control();
        let work = async {
            let result = async {
                control.deployment_report().await?;
                let started = control
                    .start_components(control.desired_snapshot().revision, GraphSelection::All)
                    .await?;
                assert_eq!(started.summary, OperationSummary::Completed, "{started:?}");
                active(&admission).await?;
                let session = admission
                    .register_producer(ComponentId::try_new(
                        "05917d50-b359-5767-9855-c3b33fa5e5e9",
                    )?)
                    .await?;
                if remove {
                    control
                        .component_handle_by_id(&ComponentId::try_new(
                            "701d75b8-b661-5f75-a091-8e21d0bfa98d",
                        )?)?
                        .stop()
                        .await
                        .context("pausing the consumer before admitting input")?;
                }
                let receipt = admit(&admission, &session, 1, &event(1)?).await?;
                if remove {
                    accepted = Some((session.clone(), receipt.clone()));
                    assert!(matches!(
                        admission.retire_producer(&session).await,
                        Err(PipeError::Backend(error))
                            if error.downcast_ref::<AdmissionRejection>()
                                == Some(&AdmissionRejection::PendingObligations)
                    ));
                    let source = control.component_handle_by_id(&ComponentId::try_new(
                        "8e4daf7b-2ea0-555a-8546-199f53b070f1",
                    )?)?;
                    source
                        .stop()
                        .await
                        .context("stopping the admitted source")?;
                    // The stopped consumer does not hold the connection's
                    // deletion back: what it has not read is erased (7.2).
                    let preview = control
                        .preview(
                            control.desired_snapshot().revision,
                            vec![DesiredMutation::Unbind {
                                edge: control.desired_snapshot().edges[0].definition.clone(),
                                policy: RemovalPolicy::Reject,
                            }],
                        )
                        .await?;
                    let unbound = control
                        .reconcile(preview, TopologyBindings::default())
                        .await?;
                    assert!(unbound.committed, "{unbound:?}");
                    assert!(unbound.failures.is_empty(), "{unbound:?}");
                    assert_eq!(control.observed().components.len(), 2);
                    source.observed()?;
                    assert!(!admission.is_active()?);
                    assert!(matches!(
                        admission.admit(&session, 2, &event(2)?).await,
                        Err(PipeError::Closed)
                    ));
                    tokio::time::timeout(Duration::from_secs(5), async {
                        while !channel
                            .progress()
                            .await?
                            .retired
                            .iter()
                            .any(|name| name == "capture")
                        {
                            tokio::task::yield_now().await;
                        }
                        Ok::<_, anyhow::Error>(())
                    })
                    .await??;
                    let progress = channel.progress().await?;
                    assert_eq!(progress.accepted, 1);
                    assert_eq!(progress.processed["capture"], 0);
                    admission.retire_producer(&session).await?;
                    assert!(delivered.try_recv().is_err());
                    let preview = control
                        .preview(
                            control.desired_snapshot().revision,
                            vec![DesiredMutation::RemoveComponents {
                                selection: GraphSelection::All,
                                policy: RemovalPolicy::Reject,
                            }],
                        )
                        .await?;
                    let removed = control
                        .reconcile(preview, TopologyBindings::default())
                        .await?;
                    assert!(removed.committed, "{removed:?}");
                    assert!(control.observed().components.is_empty());
                    assert!(matches!(
                        source.observed(),
                        Err(GraphError::StaleGeneration)
                    ));
                } else {
                    // The retired session is gone: the producer registers
                    // anew, and the old handles stay fenced.
                    let (retired, _) = accepted.as_ref().context("the first run's session")?;
                    assert_ne!(retired, &session);
                    assert_ne!(
                        Some(&receipt),
                        accepted.as_ref().map(|(_, receipt)| receipt)
                    );
                    assert!(matches!(
                        admission.admission_receipt(retired, 1).await,
                        Err(PipeError::Backend(error))
                            if error.downcast_ref::<AdmissionRejection>()
                                == Some(&AdmissionRejection::SessionExpired)
                    ));
                    assert!(!original.is_active()?);
                    assert!(matches!(
                        original.admit(retired, 2, &event(2)?).await,
                        Err(PipeError::Closed)
                    ));
                    // The new connection starts afresh at the journal's
                    // earliest record: the first write, then the new one.
                    receive(&mut delivered, "1").await?;
                    receive(&mut delivered, "1").await?;
                    assert_eq!(channel.progress().await?.accepted, 2);
                    assert!(delivered.try_recv().is_err());
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            control.cancel();
            result
        };
        let (run, work) =
            tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(run, work) })
                .await?;
        let cleanup = graph.shutdown().await;
        work?;
        assert!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
        cleanup?;
        assert_eq!(
            channel.progress().await?.accepted,
            if remove { 1 } else { 2 }
        );
    }
    channel.shutdown().await?;
    Ok(())
}

fn both_runtimes<F, Fut>(scenario: F) -> Result<()>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<()>>,
{
    for current_thread in [true, false] {
        let mut builder = if current_thread {
            tokio::runtime::Builder::new_current_thread()
        } else {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(2);
            builder
        };
        builder.enable_all().build()?.block_on(scenario())?;
    }
    Ok(())
}

#[test]
fn application_admission_preserves_receipts_and_rejects_stopped_sends() -> Result<()> {
    both_runtimes(lifecycle_contract)
}

#[test]
fn application_reopen_replays_unhandled_input_without_accepting_retries_twice() -> Result<()> {
    both_runtimes(reopen_contract)
}

#[test]
fn application_removal_preserves_borrowed_journal_obligations_and_fences_old_handles() -> Result<()>
{
    both_runtimes(removal_contract)
}

async fn query_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let journal = channel(directory.path()).await?;
    let admission = SourceAdmission::new(journal.clone(), PortId::try_new("out")?).await?;
    let source = ApplicationSource::durable(
        ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        admission.clone(),
    )?;
    let output = source.output();
    let provider = lib_integration_tests::rocksdb_indexes(directory.path());
    let query_id = ComponentId::try_new("bcabe476-8ac6-5d54-8fe4-8f803b96ab96")?;
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        serde_json::json!({
            "query": "MATCH (n:Item) RETURN count(n) AS count",
            "stream": "query/out",
            "outboxCapacity": 16,
        })
        .into(),
    )?;
    let indexes = ResourceId::try_new("query-indexes")?;
    let catalog_id = ResourceId::try_new("query-catalog")?;
    query
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    query
        .dependencies
        .insert(Arc::from("catalog"), vec![catalog_id.clone()]);
    let catalog = QueryResultsCatalog::new(GRAPH)?;
    let (reaction, mut received) = ApplicationReaction::channel(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000136")
            .expect("fixture UUID"),
        QueryChangeCodec::schema().descriptor().clone(),
        size(8),
    )?;
    let reaction_input = reaction.input();
    let resource = ResourceId::try_new("journal")?;
    let query_output = Endpoint::new(
        ComponentId::try_new("bcabe476-8ac6-5d54-8fe4-8f803b96ab96")?,
        PortId::try_new("out")?,
    );
    let mut graph = Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "application-input".into(),
        })?
        .provide_resource(resource.clone(), journal.resource())?
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider),
        )?
        .declare_resource(ResourceSpecification {
            id: catalog_id.clone(),
            role: ResourceRole::QueryCatalog,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-catalog".into(),
        })?
        .provide_resource(
            catalog_id,
            ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog.clone())),
        )?
        .source(
            drasi_lib::graph::ComponentName::try_new("fixture-source-2")
                .expect("fixture component name"),
            Box::new(source),
        )
        .component(
            drasi_lib::graph::ComponentName::try_new("fixture-transformer-1")
                .expect("fixture component name"),
            query,
            query_factory,
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-reaction-2")
                .expect("fixture component name"),
            Box::new(reaction),
        )
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .bind_stream(query_output.clone(), StreamId::try_new("query/out")?)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(
                    ComponentId::try_new("bcabe476-8ac6-5d54-8fe4-8f803b96ab96")?,
                    PortId::try_new("in")?,
                ),
            ),
            Box::new(
                journal
                    .definition()
                    .pipe(resource, "capture", SubscriptionStart::Earliest),
            ),
        )
        .connect(
            EdgeDefinition::new(query_output, reaction_input),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let work = async {
        let result = async {
            control.startup_report().await?;
            active(&admission).await?;
            let session = admission
                .register_producer(ComponentId::try_new(
                    "05917d50-b359-5767-9855-c3b33fa5e5e9",
                )?)
                .await?;
            let receipt = admit(&admission, &session, 1, &event(1)?).await?;
            let result = tokio::time::timeout(Duration::from_secs(5), received.recv())
                .await?
                .context("application did not receive query output")?;
            assert_eq!(result.envelope.system().stream().as_str(), "query/out");
            assert_eq!(
                QueryChangeCodec::metadata(&result.envelope)?.query_id,
                ComponentId::try_new("bcabe476-8ac6-5d54-8fe4-8f803b96ab96")?
            );
            let delivered = result
                .envelope
                .changes()
                .operations()
                .iter()
                .filter_map(|operation| match operation {
                    ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. } => Some(after),
                    _ => None,
                })
                .map(|record| {
                    Ok(QueryChangeCodec::row_values_to_json(
                        &QueryChangeCodec::decode_row(record)?.values,
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            assert_eq!(delivered, [serde_json::json!({"count": 1})]);
            let snapshot = catalog.snapshot(&query_id, Duration::from_secs(5)).await?;
            assert_eq!(snapshot.rows.len(), 1);
            let row = snapshot.rows.values().next().context("aggregate row")?;
            assert_eq!(
                QueryChangeCodec::row_values_to_json(&QueryChangeCodec::decode_row(row)?.values)
                    ["count"],
                1
            );
            assert_eq!(admit(&admission, &session, 1, &event(1)?).await?, receipt);
            assert_eq!(journal.progress().await?.accepted, 1);
            Ok::<_, anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, work) =
        tokio::time::timeout(Duration::from_secs(15), async { tokio::join!(run, work) }).await?;
    let cleanup = graph.shutdown().await;
    work?;
    assert!(matches!(run, Err(GraphError::Cancelled)));
    cleanup?;
    drop(graph);
    journal.shutdown().await?;
    Ok(())
}

#[test]
fn durable_application_input_runs_through_a_persistent_query_and_reaction() -> Result<()> {
    both_runtimes(query_contract)
}

/// The durable input journal of a DrasiLib instance's application source,
/// held as a graph-owned resource.
async fn instance_channel(directory: &Path, instance: &str) -> Result<Arc<QosChannel>> {
    let provider = lib_integration_tests::rocksdb_indexes(directory);
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: StreamId::try_new("input/out")?,
            capacity: size(4),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        },
        provider
            .create_indexes(
                ComponentBatch::GRAPH_ID,
                &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000133")
                    .expect("fixture UUID"),
            )
            .await?,
        codec,
        "application",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: instance.into(),
            graph_id: ComponentBatch::GRAPH_ID.into(),
            component_id: ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(2),
            receipts_per_producer: size(4),
        }),
    )
    .await?)
}

/// Removing a durable source erases its graph-owned admission journal
/// (records, subscriber obligations, producer sessions and receipts).
async fn erasing_removal_contract() -> Result<()> {
    {
        let directory = tempfile::tempdir()?;
        let instance = "application-erasure";
        let channel = instance_channel(directory.path(), instance).await?;
        // A subscriber whose edge is not bound now still holds its input.
        channel
            .subscribe("capture", SubscriptionStart::Earliest)
            .await?;
        let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
        let source = ApplicationSource::durable(
            ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
            admission.clone(),
        )?;
        let output = source.output();
        let journal = ResourceId::try_new("journal")?;
        let name = drasi_lib::graph::ComponentName::try_new("input")?;
        let batch = ComponentBatch::builder()
            .source(name.clone(), Box::new(source))
            .bind_stream(output, StreamId::try_new("input/out")?)
            .declare_resource(ResourceSpecification {
                id: journal.clone(),
                role: ResourceRole::StateStore,
                ownership: ResourceOwnership::Graph,
                binding: "application-input".into(),
            })?
            .provide_resource(journal, channel.resource())?
            .build()?;
        let core = drasi_lib::DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_id(instance)
            .with_components(batch)
            .build()
            .await?;
        core.start().await?;
        tokio::time::timeout(Duration::from_secs(10), admission.wait_active()).await??;
        let session = admission
            .register_producer(ComponentId::try_new(
                "05917d50-b359-5767-9855-c3b33fa5e5e9",
            )?)
            .await?;
        for sequence in 1..=2 {
            admit(&admission, &session, sequence, &event(sequence)?).await?;
        }
        assert_eq!(channel.progress().await?.accepted, 2);
        core.remove_source_by_name(&name).await?;
        core.shutdown().await?;
        drop((core, admission));
        channel.shutdown().await?;
        drop(channel);

        let reopened = instance_channel(directory.path(), instance).await?;
        let progress = reopened.progress().await?;
        assert_eq!(progress.accepted, 0, "erasure deletes accepted input");
        assert!(progress.processed.values().all(|position| *position == 0));
        assert!(
            reopened.admission_receipt(&session, 1).await.is_err(),
            "erasure deletes producer sessions and receipts"
        );
        reopened.shutdown().await?;
    }
    Ok(())
}

#[test]
fn application_erasing_removal_deletes_its_graph_owned_journal() -> Result<()> {
    both_runtimes(erasing_removal_contract)
}

/// Removing a source with an admitted, undelivered write together with its
/// stopped consumer commits without waiting for the consumer, and erases
/// the consumer's cursor and the obligation it held (7.2): nothing in the
/// borrowed journal is kept for them.
async fn removed_reader_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let instance = "application-removed-reader";
    let channel = instance_channel(directory.path(), instance).await?;
    let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
    let source = ApplicationSource::durable(
        ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        admission.clone(),
    )?;
    let output = source.output();
    let consumer = ComponentId::try_new("701d75b8-b661-5f75-a091-8e21d0bfa98d")?;
    let journal = ResourceId::try_new("journal")?;
    let (sender, mut delivered) = mpsc::channel(8);
    let batch = ComponentBatch::builder()
        .source(
            drasi_lib::graph::ComponentName::try_new("input")?,
            Box::new(source),
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("capture")?,
            Box::new(Capture {
                descriptor: ComponentDescriptor::try_new(
                    consumer.clone(),
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                output: sender,
                block: false,
            }),
        )
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .declare_resource(ResourceSpecification {
            id: journal.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "application-input".into(),
        })?
        .provide_resource(journal.clone(), channel.resource())?
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(consumer.clone(), PortId::try_new("in")?),
            ),
            Box::new(
                channel
                    .definition()
                    .pipe(journal, "capture", SubscriptionStart::Earliest),
            ),
        )
        .build()?;
    let core = drasi_lib::DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_id(instance)
        .with_components(batch)
        .build()
        .await?;
    core.start().await?;
    tokio::time::timeout(Duration::from_secs(10), admission.wait_active()).await??;
    core.stop_reaction_by_id(&consumer)
        .await
        .context("stopping the consumer")?;
    let session = admission
        .register_producer(ComponentId::try_new(
            "05917d50-b359-5767-9855-c3b33fa5e5e9",
        )?)
        .await?;
    admit(&admission, &session, 1, &event(1)?)
        .await
        .context("admitting a write")?;
    assert!(matches!(
        admission.retire_producer(&session).await,
        Err(PipeError::Backend(error))
            if error.downcast_ref::<AdmissionRejection>()
                == Some(&AdmissionRejection::PendingObligations)
    ));
    let configuration = core.desired_configuration()?;
    let mut desired = configuration.desired.clone();
    let topology = &mut desired.topology;
    topology.components.clear();
    topology.relationships.clear();
    topology.boundary_relationships.clear();
    topology.recovery_requirements.clear();
    topology.control_connections.clear();
    topology.subscriptions.clear();
    topology.readiness_required.clear();
    topology.component_resources.clear();
    topology.component_plugins.clear();
    desired.configuration.components.clear();
    desired.configuration.references.clear();
    let began = std::time::Instant::now();
    core.apply_desired_state(configuration.revision, "remove-both", desired)
        .await
        .context("removing both")?;
    let status = core.reconcile_desired_state().await?;
    assert!(status.converged(), "{status:?}");
    assert!(
        began.elapsed() < drasi_lib::graph::DEFAULT_CLEANUP_TIMEOUT,
        "the removal waited {:?} for the stopped consumer",
        began.elapsed()
    );
    assert!(
        delivered.try_recv().is_err(),
        "the stopped consumer read nothing"
    );
    core.shutdown().await?;
    drop((core, admission));
    channel.shutdown().await?;
    drop(channel);

    let reopened = instance_channel(directory.path(), instance).await?;
    let progress = reopened.progress().await?;
    assert!(!progress.processed.contains_key("capture"), "{progress:?}");
    assert_eq!(progress.accepted, 0, "{progress:?}");
    assert!(
        reopened.admission_receipt(&session, 1).await.is_err(),
        "the write's obligation is erased with its producer session"
    );
    reopened.shutdown().await?;
    Ok(())
}

#[test]
fn application_removal_with_its_stopped_reader_erases_the_reader_obligation() -> Result<()> {
    both_runtimes(removed_reader_contract)
}

const QUERY: &str = "bcabe476-8ac6-5d54-8fe4-8f803b96ab96";
const REACTION: &str = "00000000-0000-0000-0000-000000000137";

/// Query results handed to the application callback, durably: a persistent
/// QoS journal between the query and the reaction keeps each result until
/// the callback returns.
async fn results_channel(directory: &Path) -> Result<Arc<QosChannel>> {
    let provider = lib_integration_tests::rocksdb_indexes(directory);
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(QueryChangeCodec::schema())?;
    Ok(QosChannel::persistent(
        QosChannelDefinition {
            stream: StreamId::try_new("query/out")?,
            capacity: size(16),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        },
        provider
            .create_indexes(
                GRAPH,
                &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000138")
                    .expect("fixture UUID"),
            )
            .await?,
        codec,
        "results",
    )
    .await?)
}

type Handled = Arc<std::sync::Mutex<Vec<(u64, i64)>>>;

fn reaction_graph(
    directory: &Path,
    admission: &Arc<SourceAdmission>,
    results: &Arc<QosChannel>,
    handled: Handled,
) -> Result<Graph> {
    let source = ApplicationSource::durable(
        ComponentId::try_new("8e4daf7b-2ea0-555a-8546-199f53b070f1")?,
        admission.clone(),
    )?;
    let output = source.output();
    let provider = lib_integration_tests::rocksdb_indexes(directory);
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        ComponentId::try_new(QUERY)?,
        serde_json::json!({
            "query": "MATCH (n:Item) RETURN count(n) AS count",
            "stream": "query/out",
            "outboxCapacity": 16,
        })
        .into(),
    )?;
    let indexes = ResourceId::try_new("query-indexes")?;
    query
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    let reaction = ApplicationReaction::callback(
        ComponentId::try_new(REACTION)?,
        QueryChangeCodec::schema().descriptor().clone(),
        move |input: InputEnvelope| {
            let handled = handled.clone();
            async move {
                let count = input
                    .envelope
                    .changes()
                    .operations()
                    .iter()
                    .filter_map(|operation| match operation {
                        ChangeOperation::Added { after, .. }
                        | ChangeOperation::Updated { after, .. } => Some(after),
                        _ => None,
                    })
                    .map(|record| {
                        QueryChangeCodec::row_values_to_json(
                            &QueryChangeCodec::decode_row(record)?.values,
                        )["count"]
                            .as_i64()
                            .context("count")
                    })
                    .collect::<Result<Vec<_>>>()?;
                let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
                handled
                    .lock()
                    .expect("handled lock")
                    .push((sequence, count[0]));
                Ok(())
            }
        },
    )?;
    let reaction_input = reaction.input();
    let journal = ResourceId::try_new("journal")?;
    let results_id = ResourceId::try_new("results")?;
    let query_output = Endpoint::new(ComponentId::try_new(QUERY)?, PortId::try_new("out")?);
    Ok(Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: journal.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "application-input".into(),
        })?
        .provide_resource(journal.clone(), admission.channel().resource())?
        .declare_resource(ResourceSpecification {
            id: results_id.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-results".into(),
        })?
        .provide_resource(results_id.clone(), results.resource())?
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider),
        )?
        .source(
            drasi_lib::graph::ComponentName::try_new("input")?,
            Box::new(source),
        )
        .component(
            drasi_lib::graph::ComponentName::try_new("query")?,
            query,
            query_factory,
        )
        .reaction(
            drasi_lib::graph::ComponentName::try_new("reaction")?,
            Box::new(reaction),
        )
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .bind_stream(query_output.clone(), StreamId::try_new("query/out")?)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(ComponentId::try_new(QUERY)?, PortId::try_new("in")?),
            ),
            Box::new(admission.channel().definition().pipe(
                journal,
                "capture",
                SubscriptionStart::Earliest,
            )),
        )
        .connect(
            EdgeDefinition::new(query_output, reaction_input),
            Box::new(results.definition().pipe(
                results_id,
                "reaction",
                SubscriptionStart::Earliest,
            )),
        )
        .build()?)
}

async fn wait_handled(handled: &Handled, count: usize) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while handled.lock().expect("handled lock").len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| {
        format!(
            "{} of {count} results handled",
            handled.lock().expect("handled lock").len()
        )
    })
}

/// The application reaction receives results in query-sequence order; while
/// it is stopped results wait in the durable journal and are delivered in
/// order on restart; a clean process restart redelivers nothing.
async fn reaction_recovery_contract() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let handled: Handled = Default::default();
    let producer = ComponentId::try_new("05917d50-b359-5767-9855-c3b33fa5e5e9")?;
    for run in 0..2 {
        let input = channel(directory.path()).await?;
        let results = results_channel(directory.path()).await?;
        let admission = SourceAdmission::new(input.clone(), PortId::try_new("out")?).await?;
        let mut graph = reaction_graph(directory.path(), &admission, &results, handled.clone())?;
        let running = graph.start()?;
        let control = running.control();
        let work = async {
            let result = async {
                control.startup_report().await?;
                active(&admission).await?;
                let session = admission.register_producer(producer.clone()).await?;
                if run == 0 {
                    for sequence in 1..=2 {
                        admit(&admission, &session, sequence, &event(sequence)?).await?;
                    }
                    wait_handled(&handled, 2).await?;
                    let reaction =
                        control.component_handle_by_id(&ComponentId::try_new(REACTION)?)?;
                    reaction.stop().await?;
                    for sequence in 3..=5 {
                        admit(&admission, &session, sequence, &event(sequence)?).await?;
                    }
                    tokio::time::timeout(Duration::from_secs(10), async {
                        while results.progress().await?.accepted < 5 {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        anyhow::Ok(())
                    })
                    .await??;
                    assert_eq!(
                        handled.lock().expect("handled lock").len(),
                        2,
                        "a stopped reaction handles nothing"
                    );
                    reaction.start().await?;
                    wait_handled(&handled, 5).await?;
                } else {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    assert_eq!(
                        handled.lock().expect("handled lock").len(),
                        5,
                        "no redelivery after a clean restart"
                    );
                    admit(&admission, &session, 6, &event(6)?).await?;
                    wait_handled(&handled, 6).await?;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            control.cancel();
            result
        };
        let (running, work) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(running, work)
        })
        .await?;
        let cleanup = graph.shutdown().await;
        work?;
        assert!(matches!(running, Err(GraphError::Cancelled)));
        cleanup?;
        drop(graph);
        input.shutdown().await?;
        results.shutdown().await?;
    }
    let handled = handled.lock().expect("handled lock").clone();
    let counts: Vec<_> = handled.iter().map(|(_, count)| *count).collect();
    assert_eq!(counts, [1, 2, 3, 4, 5, 6]);
    assert!(
        handled.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "query sequences increase: {handled:?}"
    );
    Ok(())
}

#[test]
fn application_reaction_keeps_sequence_catches_up_after_stop_and_restarts_cleanly() -> Result<()> {
    both_runtimes(reaction_recovery_contract)
}
