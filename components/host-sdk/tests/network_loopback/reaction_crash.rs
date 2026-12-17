// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Process-exit recovery of the HTTP and gRPC reactions over a durable QoS edge:
//! a child process exits while the destination handles an input, a second
//! child redelivers exactly the unacknowledged inputs, and a clean restart
//! redelivers nothing.

use super::*;
use drasi_core::graph::StateStore;
use drasi_core::models::{ElementMetadata, ElementReference};
use drasi_state_store_rocksdb::{provider::RocksDbGraphStateStore, RocksIndexOptions};
use std::{io::Write, num::NonZeroUsize};

const SOURCE_ID: &str = "00000000-0000-0000-0000-000000000c01";
const REACTION_ID: &str = "00000000-0000-0000-0000-000000000c02";
const JOURNAL_ID: &str = "00000000-0000-0000-0000-000000000c03";
const CRASH_EXIT: i32 = 86;

fn crash_stream() -> StreamId {
    StreamId::try_new("crash/out").expect("stream")
}

fn crash_definition() -> QosChannelDefinition {
    QosChannelDefinition {
        stream: crash_stream(),
        capacity: NonZeroUsize::new(16).expect("capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    }
}

async fn crash_journal(root: &Path) -> Result<Arc<QosChannel>> {
    let provider = RocksDbGraphStateStore::new(
        root.join("journal"),
        RocksIndexOptions::new(false, false, Default::default()),
    );
    Ok(QosChannel::persistent(
        crash_definition(),
        provider
            .create_indexes("reaction-crash", &ComponentId::try_new(JOURNAL_ID)?)
            .await?,
        FactoryRegistry::standard().envelope_codec(NonZeroUsize::new(1 << 20).expect("limit"))?,
        "journal",
    )
    .await?)
}

fn crash_event(sequence: u64) -> Result<ChangeEnvelope> {
    stamped(
        GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new(
                            SOURCE_ID,
                            &format!("crash-event-{sequence}"),
                        ),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: sequence,
                    },
                    properties: Default::default(),
                },
            },
            crash_stream(),
            sequence,
            None,
        )?,
        SOURCE_ID,
    )
}

/// A source that publishes nothing itself; tests publish into its journal.
struct Silent {
    descriptor: ComponentDescriptor,
}
#[async_trait::async_trait]
impl Component for Silent {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait::async_trait]
impl Source for Silent {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        std::future::pending().await
    }
}

/// Appends each received event number to `effects`, durably, and exits the
/// process before answering when it receives `crash_on`. A request carrying
/// `reject` is answered `400` and recorded as one `!`-prefixed line.
#[derive(Clone)]
struct Effects {
    path: PathBuf,
    crash_on: Option<u64>,
    reject: Option<u64>,
}
impl Effects {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            crash_on: None,
            reject: None,
        }
    }

    fn record(&self, body: &str) -> bool {
        let events: Vec<u64> = (1..=16u64)
            .filter(|sequence| body.contains(&format!("crash-event-{sequence}\"")))
            .collect();
        let rejected = self.reject.is_some_and(|reject| events.contains(&reject));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .expect("effects file");
        if rejected {
            let events: Vec<_> = events.iter().map(u64::to_string).collect();
            writeln!(file, "!{}", events.join(",")).expect("effect");
        } else {
            for sequence in &events {
                writeln!(file, "{sequence}").expect("effect");
            }
        }
        file.sync_all().expect("durable effect");
        if self.crash_on.is_some_and(|crash| events.contains(&crash)) {
            std::process::exit(CRASH_EXIT);
        }
        !rejected
    }
}

async fn record_http(State(effects): State<Effects>, body: String) -> StatusCode {
    if effects.record(&body) {
        StatusCode::OK
    } else {
        StatusCode::BAD_REQUEST
    }
}

struct CrashReceiver(Effects);
#[tonic::async_trait]
impl reaction::change_service_server::ChangeService for CrashReceiver {
    async fn process_changes(
        &self,
        request: tonic::Request<reaction::ProcessChangesRequest>,
    ) -> std::result::Result<tonic::Response<reaction::ProcessResultsResponse>, tonic::Status> {
        let items_processed = request
            .get_ref()
            .changes
            .as_ref()
            .map_or(0, |batch| batch.changes.len());
        self.0.record(&format!("{:?}", request.get_ref()));
        Ok(tonic::Response::new(reaction::ProcessResultsResponse {
            success: true,
            message: String::new(),
            error: String::new(),
            items_processed: items_processed as u32,
        }))
    }
}

/// Serves the destination and returns its address.
async fn destination(grpc: bool, effects: Effects) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    if grpc {
        let server =
            reaction::change_service_server::ChangeServiceServer::new(CrashReceiver(effects));
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(server)
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
    } else {
        let router = Router::new()
            .route("/reaction", post(record_http))
            .route("/batch", post(record_http))
            .with_state(effects);
        tokio::spawn(async move { axum::serve(listener, router).await });
    }
    Ok(address)
}

fn crash_graph(grpc: bool, channel: &Arc<QosChannel>, address: SocketAddr) -> Result<Graph> {
    let outputs = json!({"src":{"component":SOURCE_ID,"port":"out"}});
    let (kind, configuration) = if grpc {
        (
            drasi_reaction_grpc::GRPC_KIND,
            json!({"outputs":outputs,"endpoint":format!("grpc://{address}"),"maxBatchSize":1}),
        )
    } else {
        (
            drasi_reaction_http::HTTP_KIND,
            json!({"outputs":outputs,"url":format!("http://{address}/reaction")}),
        )
    };
    reaction_graph(
        kind,
        configuration,
        channel,
        crash_definition().pipe(
            ResourceId::try_new("journal")?,
            "reaction",
            SubscriptionStart::Earliest,
        ),
    )
}

/// The silent source feeding the plugin reaction `kind` over `pipe`.
fn reaction_graph(
    kind: &str,
    configuration: Value,
    channel: &Arc<QosChannel>,
    pipe: QosPipeConfig,
) -> Result<Graph> {
    let plugin = plugin(kind)?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == kind)
        .context("reaction factory")?
        .clone();
    let resource = ResourceId::try_new("journal")?;
    let source = Endpoint::new(ComponentId::try_new(SOURCE_ID)?, PortId::try_new("out")?);
    Ok(Graph::builder("reaction-crash")
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Borrowed,
            binding: "journal".into(),
        })?
        .provide_resource(resource, channel.resource())?
        .source(
            ComponentName::try_new("src")?,
            Box::new(Silent {
                descriptor: ComponentDescriptor::try_new(
                    ComponentId::try_new(SOURCE_ID)?,
                    vec![PortDescriptor::new(
                        PortId::try_new("out")?,
                        PortDirection::Output,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
            }),
        )
        .component(
            ComponentName::try_new("reaction")?,
            factory.specification(ComponentId::try_new(REACTION_ID)?, configuration)?,
            factory,
        )
        .bind_stream(source.clone(), crash_stream())
        .connect(
            EdgeDefinition::new(
                source,
                Endpoint::new(ComponentId::try_new(REACTION_ID)?, PortId::try_new("in")?),
            ),
            Box::new(pipe),
        )
        .build()?)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "reaction crash worker invoked by the parent test"]
async fn reaction_crash_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var("DRASI_REACTION_CRASH_ROOT")?);
    let phase = std::env::var("DRASI_REACTION_CRASH_PHASE")?;
    let grpc = std::env::var("DRASI_REACTION_CRASH_GRPC")? == "1";
    let channel = crash_journal(&root).await?;
    let effects = Effects {
        crash_on: (phase == "crash").then_some(2),
        ..Effects::new(root.join("effects"))
    };
    let address = destination(grpc, effects).await?;
    let (publish, expected) = match phase.as_str() {
        "crash" => (vec![1, 2, 3], 3),
        "recover" => (Vec::new(), 3),
        "clean" => (vec![4], 4),
        _ => anyhow::bail!("invalid phase {phase}"),
    };
    for sequence in publish {
        channel.publish(&crash_event(sequence)?).await?;
    }
    let mut graph = crash_graph(grpc, &channel, address)?;
    let run = graph.run()?;
    let control = run.control();
    let work = async {
        let result = async {
            control.deployment_report().await?;
            let report = control
                .start_components(GraphRevision(1), GraphSelection::All)
                .await?;
            anyhow::ensure!(report.summary == OperationSummary::Completed, "{report:?}");
            tokio::time::timeout(Duration::from_secs(20), async {
                while channel.progress().await?.processed["reaction"] < expected {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                anyhow::Ok(())
            })
            .await??;
            // Nothing beyond the expected deliveries arrives.
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, work) = tokio::join!(run, work);
    work?;
    anyhow::ensure!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
    graph.shutdown().await?;
    drop(graph);
    channel.shutdown().await?;
    Ok(())
}

/// The destination receives 1, then 2 when the process exits before the
/// reaction is answered; the restarted process redelivers exactly the
/// unacknowledged 2 and 3; a clean restart redelivers nothing and delivers
/// new input once.
#[test]
fn http_and_grpc_reactions_redeliver_exactly_unacknowledged_input_after_process_exit() -> Result<()>
{
    for grpc in [false, true] {
        let directory = tempfile::tempdir()?;
        for phase in ["crash", "recover", "clean"] {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "reaction_crash::reaction_crash_worker",
                    "--ignored",
                    "--nocapture",
                ])
                .env("DRASI_REACTION_CRASH_ROOT", directory.path())
                .env("DRASI_REACTION_CRASH_PHASE", phase)
                .env("DRASI_REACTION_CRASH_GRPC", if grpc { "1" } else { "0" })
                .output()?;
            assert_eq!(
                output.status.code(),
                Some(if phase == "crash" { CRASH_EXIT } else { 0 }),
                "grpc={grpc} {phase}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        assert_eq!(
            std::fs::read_to_string(directory.path().join("effects"))?,
            "1\n2\n2\n3\n4\n",
            "grpc={grpc}"
        );
    }
    Ok(())
}

/// A stopped reaction whose explicitly lossy journal pruned its unhandled input
/// skips to the oldest retained input when it restarts and keeps running.
/// The skip is the pipe's, whichever Handled reaction
/// reads it (the profiler reads only query results; the SSE reaction is
/// acceptance-only and retains nothing for a stopped reaction).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reactions_skip_a_pruned_gap_after_restart_and_keep_running() -> Result<()> {
    for kind in [drasi_reaction_http::HTTP_KIND, "drasi.reaction/log"] {
        let directory = tempfile::tempdir()?;
        let address = destination(false, Effects::new(directory.path().join("effects"))).await?;
        let mut definition = crash_definition();
        definition.capacity = NonZeroUsize::new(2).expect("capacity");
        definition.retention = RetentionPolicy::PruneOldest;
        let provider = RocksDbGraphStateStore::new(
            directory.path().join("journal"),
            RocksIndexOptions::new(false, false, Default::default()),
        );
        let channel = QosChannel::persistent(
            definition.clone(),
            provider
                .create_indexes("reaction-gap", &ComponentId::try_new(JOURNAL_ID)?)
                .await?,
            FactoryRegistry::standard()
                .envelope_codec(NonZeroUsize::new(1 << 20).expect("limit"))?,
            "journal",
        )
        .await?;
        let outputs = json!({"src":{"component":SOURCE_ID,"port":"out"}});
        let configuration = match kind {
            drasi_reaction_http::HTTP_KIND => {
                json!({"outputs":outputs,"url":format!("http://{address}/reaction")})
            }
            _ => json!({"outputs":outputs}),
        };
        let mut pipe = definition.pipe(
            ResourceId::try_new("journal")?,
            "reaction",
            SubscriptionStart::Earliest,
        );
        pipe.gap_policy = ReplayGapPolicy::SkipWithNotification;
        let mut graph = reaction_graph(kind, configuration, &channel, pipe)?;
        let run = graph.run()?;
        let control = run.control();
        let processed = |at_least: u64| {
            let channel = channel.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(20), async {
                    while channel.progress().await?.processed["reaction"] < at_least {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    anyhow::Ok(())
                })
                .await
                .with_context(|| format!("reaction did not reach {at_least}"))?
            }
        };
        let work = async {
            let result = async {
                control.deployment_report().await?;
                let report = control
                    .start_components(GraphRevision(1), GraphSelection::All)
                    .await?;
                anyhow::ensure!(report.summary == OperationSummary::Completed, "{report:?}");
                channel.publish(&crash_event(1)?).await?;
                processed(1).await?;
                let reaction =
                    control.component_handle_by_id(&ComponentId::try_new(REACTION_ID)?)?;
                reaction.stop().await?;
                for sequence in 2..=6 {
                    channel.publish(&crash_event(sequence)?).await?;
                }
                assert_eq!(channel.progress().await?.processed["reaction"], 1);
                reaction.start().await?;
                processed(6).await?;
                channel.publish(&crash_event(7)?).await?;
                processed(7).await?;
                anyhow::Ok(())
            }
            .await;
            control.cancel();
            result
        };
        let (run, work) = tokio::join!(run, work);
        work.with_context(|| kind.to_owned())?;
        anyhow::ensure!(matches!(run, Err(GraphError::Cancelled)), "{kind}: {run:?}");
        graph.shutdown().await?;
        drop(graph);
        channel.shutdown().await?;
        if kind == drasi_reaction_http::HTTP_KIND {
            assert_eq!(
                std::fs::read_to_string(directory.path().join("effects"))?,
                "1\n5\n6\n7\n",
                "the pruned inputs 2 to 4 are skipped, not delivered"
            );
        }
    }
    Ok(())
}

/// Runs the HTTP reaction over the durable journal until `processed` inputs
/// completed (or, when stalled, until the rejection was answered).
async fn run_http_reaction(
    channel: &Arc<QosChannel>,
    configuration: Value,
    publish: std::ops::RangeInclusive<u64>,
    processed: u64,
    effects: &Path,
) -> Result<()> {
    let mut graph = reaction_graph(
        drasi_reaction_http::HTTP_KIND,
        configuration,
        channel,
        crash_definition().pipe(
            ResourceId::try_new("journal")?,
            "reaction",
            SubscriptionStart::Earliest,
        ),
    )?;
    let run = graph.run()?;
    let control = run.control();
    let work = async {
        let result = async {
            control.deployment_report().await?;
            let report = control
                .start_components(GraphRevision(1), GraphSelection::All)
                .await?;
            anyhow::ensure!(report.summary == OperationSummary::Completed, "{report:?}");
            for sequence in publish {
                channel.publish(&crash_event(sequence)?).await?;
            }
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let rejected = std::fs::read_to_string(effects)
                        .unwrap_or_default()
                        .lines()
                        .any(|line| line.starts_with('!') && line.contains('2'));
                    let done = channel.progress().await?.processed["reaction"];
                    if done >= processed && (processed > 1 || rejected) {
                        return anyhow::Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, work) = tokio::join!(run, work);
    work?;
    anyhow::ensure!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
    graph.shutdown().await?;
    Ok(())
}

/// A permanent `4xx` for one input, with standard and adaptive batched
/// delivery: under `skip` the reaction drops exactly that input, delivers the
/// rest and never replays the dropped input after a restart; under `stall`
/// it stops on that input, and once the destination accepts it again a
/// restart redelivers it and everything after it, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_permanent_failures_skip_or_stall_across_a_restart() -> Result<()> {
    for adaptive in [false, true] {
        for policy in ["skip", "stall"] {
            let directory = tempfile::tempdir()?;
            let effects = directory.path().join("effects");
            let channel = crash_journal(directory.path()).await?;
            for (run, reject) in [(0, Some(2)), (1, None)] {
                let address = destination(
                    false,
                    Effects {
                        reject,
                        ..Effects::new(effects.clone())
                    },
                )
                .await?;
                let mut configuration = json!({
                    "outputs": {"src":{"component":SOURCE_ID,"port":"out"}},
                    "url": format!("http://{address}/reaction"),
                    "onPermanentFailure": policy,
                });
                if adaptive {
                    configuration["batchEndpoint"] = json!("/batch");
                    configuration["adaptive"] =
                        json!({"minBatchSize": 3, "maxBatchSize": 3, "maxWaitMs": 200});
                }
                let (publish, processed) = match (run, policy) {
                    (0, "skip") => (1..=3, 3),
                    (0, _) => (1..=3, 1),
                    _ => (4..=4, 4),
                };
                run_http_reaction(&channel, configuration, publish, processed, &effects)
                    .await
                    .with_context(|| format!("adaptive={adaptive} {policy} run {run}"))?;
                if run == 0 && policy == "stall" {
                    assert_eq!(channel.progress().await?.processed["reaction"], 1);
                }
            }
            channel.shutdown().await?;
            let lines = std::fs::read_to_string(&effects)?;
            let delivered: Vec<_> = lines
                .lines()
                .filter(|line| !line.starts_with('!'))
                .collect();
            let expected: &[&str] = if policy == "skip" {
                &["1", "3", "4"]
            } else {
                &["1", "2", "3", "4"]
            };
            assert_eq!(
                delivered, expected,
                "adaptive={adaptive} {policy}:\n{lines}"
            );
            assert!(
                lines
                    .lines()
                    .any(|line| line.starts_with('!') && line.contains('2')),
                "{lines}"
            );
        }
    }
    Ok(())
}
