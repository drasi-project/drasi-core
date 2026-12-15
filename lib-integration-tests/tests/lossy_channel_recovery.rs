// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query that reads a restartable producer through a lossy
//! `qos` channel (`retention: pruneOldest`), which dropped input the query
//! had not read while it was stopped: `Strict` refuses to start and
//! `AutoReset` resets, bootstraps again and continues after the lost
//! positions. The producer provides `restartableOutput`, so the matcher
//! accepts the persistent reader (5.5, M1.a); nothing requires the channel to
//! be lossless, so the lossy channel is accepted too (7.1).

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_core::{
    graph::IndexProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_host_sdk::plugins::{
    IndexProviderRequest, PluginLibrary, ProviderCreateRequest, ProviderScope,
};
use drasi_lib::application::{ApplicationBootstrapProvider, ApplicationReaction};
use drasi_lib::graph::*;
use drasi_lib::test_support::results::query_rows;
use std::{collections::BTreeSet, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
use tokio::sync::{mpsc, RwLock};

const GRAPH: &str = "lossy-channel-recovery";
const SOURCE: &str = "8e4daf7b-2ea0-555a-8546-199f53b070f2";
const QUERY: &str = "bcabe476-8ac6-5d54-8fe4-8f803b96ab97";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero test bound")
}

fn change(name: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("input", name),
                labels: Arc::from(vec![Arc::from("Item")]),
                effective_from: 1,
            },
            properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
        },
    }
}

/// A source fed by the test that keeps numbering its changes where it left
/// off: a reader that kept its position gets exactly what follows it.
struct Restartable {
    descriptor: ComponentDescriptor,
    receiver: mpsc::Receiver<(u64, &'static str)>,
}

impl Component for Restartable {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn claims(&self) -> InstanceClaims {
        InstanceClaims::new().providing(Claim::output(
            Capability::RestartableOutput,
            PortId::try_new("out").expect("port"),
        ))
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Source for Restartable {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let Some((sequence, name)) = self.receiver.recv().await else {
            return Ok(None);
        };
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_change(
                change(name),
                StreamId::try_new("input/out")?,
                sequence,
                None,
            )?,
        }))
    }
}

async fn indexes(root: &Path) -> Result<Arc<dyn IndexProvider>> {
    let plugin = PluginLibrary::from_definition(drasi_index_rocksdb::provider::plugin()?)?;
    let entry = plugin
        .index_providers()
        .first()
        .context("RocksDB index provider factory")?
        .clone();
    entry
        .create(&IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: entry.metadata().implementation.clone(),
                configuration_version: entry.metadata().configuration_version,
                configuration: serde_json::json!({"path": "indexes"}),
                scope: ProviderScope {
                    instance: GRAPH.into(),
                    graph: None,
                    resource: "indexes".into(),
                },
            },
            storage_root: Some(root.into()),
        })
        .await
}

/// A persistent channel that keeps only its two newest entries: lossy.
async fn channel(provider: &dyn IndexProvider) -> Result<Arc<QosChannel>> {
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(QosChannel::persistent(
        QosChannelDefinition {
            stream: StreamId::try_new("input/out")?,
            capacity: size(2),
            durable: true,
            retention: RetentionPolicy::PruneOldest,
        },
        provider
            .create_indexes(
                GRAPH,
                &ComponentId::try_new("00000000-0000-0000-0000-000000000232")?,
            )
            .await?,
        codec,
        "input",
    )
    .await?)
}

async fn rows(control: &GraphControl, expected: &[&str]) -> Result<()> {
    let expected: BTreeSet<String> = expected.iter().map(|name| (*name).to_owned()).collect();
    let query = ComponentId::try_new(QUERY)?;
    let mut last = BTreeSet::new();
    let reached = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            // A snapshot waits for a commit in flight; poll briefly.
            let Ok(rows) = query_rows(control, &query, Duration::from_millis(200)).await else {
                continue;
            };
            last = rows
                .iter()
                .map(|row| {
                    row["name"]
                        .as_str()
                        .map(str::to_owned)
                        .context("row has a name")
                })
                .collect::<Result<_>>()?;
            if last == expected {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    match reached {
        Ok(result) => result,
        Err(_) => anyhow::bail!("expected rows {expected:?}, have {last:?}"),
    }
}

async fn scenario(policy: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = indexes(directory.path()).await?;
    let channel = channel(provider.as_ref()).await?;
    let source_id = ComponentId::try_new(SOURCE)?;
    let output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);
    let (feed, receiver) = mpsc::channel(8);
    let source = Restartable {
        descriptor: ComponentDescriptor::try_new(
            source_id.clone(),
            vec![PortDescriptor::new(
                PortId::try_new("out")?,
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?,
        receiver,
    };
    // The application's current state, from which the query bootstraps.
    let current = Arc::new(RwLock::new(Vec::new()));
    let query_id = ComponentId::try_new(QUERY)?;
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        serde_json::json!({
            "query": "MATCH (n:Item) RETURN n.name AS name",
            "stream": "query/out",
            "outboxCapacity": 16,
            "recovery": policy,
        })
        .into(),
    )?;
    let channel_id = ResourceId::try_new("channel")?;
    let mut builder = Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: channel_id.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Borrowed,
            binding: "input-channel".into(),
        })?
        .provide_resource(channel_id.clone(), channel.resource())?;
    for (dependency, role, handle) in [
        (
            "indexes",
            ResourcePurpose::StateStore,
            QueryIndexProviderResource::handle(ResourcePurpose::StateStore, provider.clone()),
        ),
        (
            "bootstrap",
            ResourcePurpose::Bootstrap,
            ResourceHandle::new(
                ResourcePurpose::Bootstrap,
                Arc::new(QueryBootstrapResource(Arc::new(
                    ApplicationBootstrapProvider::with_shared_data(current.clone()),
                ))),
            ),
        ),
    ] {
        let id = ResourceId::try_new(format!("query-{dependency}"))?;
        query
            .dependencies
            .insert(Arc::from(dependency), vec![id.clone()]);
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                purpose: role,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-{dependency}")),
            })?
            .provide_resource(id, handle)?;
    }
    let query_output = Endpoint::new(query_id.clone(), PortId::try_new("out")?);
    let (reaction, mut received) = ApplicationReaction::channel(
        ComponentId::try_new("00000000-0000-0000-0000-000000000236")?,
        QueryChangeCodec::schema().descriptor().clone(),
        size(64),
    )?;
    let reaction_input = reaction.input();
    // Results are read from the query's output; the reaction only drains them.
    let drain = tokio::spawn(async move { while received.recv().await.is_some() {} });
    let mut graph = builder
        .source(ComponentName::try_new("input")?, Box::new(source))
        .component(ComponentName::try_new("names")?, query, query_factory)
        .reaction(ComponentName::try_new("results")?, Box::new(reaction))
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .bind_stream(query_output.clone(), StreamId::try_new("query/out")?)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(query_id.clone(), PortId::try_new("in")?),
            ),
            Box::new(
                channel
                    .definition()
                    .pipe(channel_id, "query", SubscriptionStart::Earliest),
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
            let mut sequence = 0;
            let mut send = |name: &'static str| {
                sequence += 1;
                let (current, feed) = (current.clone(), feed.clone());
                let sent = sequence;
                async move {
                    current.write().await.push(change(name));
                    feed.send((sent, name))
                        .await
                        .map_err(|_| anyhow::anyhow!("the source closed"))
                }
            };
            send("committed").await?;
            rows(&control, &["committed"]).await?;
            let query = control.component_handle_by_id(&query_id)?;
            query.stop().await?;
            // The channel keeps only "retained" and "latest".
            for name in ["pruned", "retained", "latest"] {
                send(name).await?;
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while channel.progress().await?.earliest_available != Some(3) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
            .context("the channel did not drop its oldest entry")??;
            let restarted = control.component_handle_by_id(&query_id)?.start().await;
            if policy == "strict" {
                let error = restarted.expect_err("Strict must not skip lost input");
                assert!(
                    format!("{error:#}").contains("explicit reset under Strict recovery"),
                    "unexpected failure: {error:#}"
                );
            } else {
                restarted?;
                rows(&control, &["committed", "pruned", "retained", "latest"]).await?;
                send("after-reset").await?;
                rows(
                    &control,
                    &["committed", "pruned", "retained", "latest", "after-reset"],
                )
                .await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, work) =
        tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(run, work) }).await?;
    let cleanup = graph.shutdown().await;
    work?;
    assert!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
    cleanup?;
    drop(graph);
    drain.abort();
    channel.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_channel_input_fails_strict_and_resets_under_auto_reset() -> Result<()> {
    scenario("strict").await?;
    scenario("autoReset").await
}
