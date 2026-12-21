// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A memory query restarted while its source keeps running continues its
//! output numbering on its port, even when the restart opens a new epoch.

use super::*;
use drasi_host_sdk::plugins::PluginBootstrapResource;
use drasi_lib::application::{
    ApplicationBootstrapProvider, ApplicationReaction, ApplicationSource, PropertyMapBuilder,
};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, RwLock};

const RESTART_GRAPH: &str = "memory-query-restart";

fn person(id: &str, name: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("people", id),
                labels: Arc::from(vec![Arc::from("Person")]),
                effective_from: 1,
            },
            properties: PropertyMapBuilder::new().with_string("name", name).build(),
        },
    }
}

/// The next query output that carries `name`, with every output read before it.
async fn output_named(
    receiver: &mut mpsc::Receiver<InputEnvelope>,
    name: &str,
    seen: &mut Vec<InputEnvelope>,
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let input = receiver.recv().await.context("query output closed")?;
            let found = input
                .envelope
                .changes()
                .operations()
                .iter()
                .any(|operation| {
                    let (ChangeOperation::Added { after, .. }
                    | ChangeOperation::Updated { after, .. }) = operation
                    else {
                        return false;
                    };
                    QueryChangeCodec::decode_row(after).is_ok_and(|row| {
                        QueryChangeCodec::row_values_to_json(&row.values)["name"] == json!(name)
                    })
                });
            seen.push(input);
            if found {
                return Ok(());
            }
        }
    })
    .await?
}

async fn started(component: &ComponentHandle) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), component.wait_started())
        .await
        .with_context(|| format!("component did not start: {:?}", component.observed()))??;
    Ok(())
}

async fn restart_continues_output_numbering() -> Result<()> {
    let core = drasi_lib::DrasiLib::builder()
        .with_id(RESTART_GRAPH)
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    let result = async {
        core.start().await?;
        let control = core.graph_control()?;
        let stream = StreamId::try_new("people/out")?;
        let (source, people) = ApplicationSource::channel(
            RESTART_GRAPH,
            control.desired_snapshot().id.to_string(),
            ComponentId::generate(),
            stream.clone(),
            NonZeroUsize::new(16).context("capacity")?,
        )?;
        let source_output = source.output();
        crate::management_support::provide(
            &core,
            ComponentBatch::builder()
                .source(name("people")?, Box::new(source))
                .bind_stream(source_output.clone(), stream)
                .build()?
                .auto_start(false),
        )
        .await?;
        let snapshot = ResettingSnapshot::new(vec![person("seed", "Seed")]);
        let query_id = ComponentId::generate();
        let mut batch = core
            .pipeline()?
            .query_factory(factory()?)
            .graph_source(source_output.clone())?
            .query_bootstrap(&query_id, snapshot.clone())?
            .query(
                drasi_lib::builder::QueryConfigBuilder::cypher(name("names")?)
                    .query("MATCH (p:Person) RETURN p.name AS name")
                    .with_input_port_by_id(
                        source_output.component.clone(),
                        source_output.port.clone(),
                    )
                    .auto_start(false)
                    .enable_bootstrap(true)
                    .with_outbox_capacity(16)
                    .build()
                    .with_assigned_id(query_id.clone()),
            )
            .build()?;
        batch
            .definition
            .relationships
            .append(&mut batch.definition.boundary_relationships);
        let mut members: Vec<_> = batch
            .definition
            .components
            .iter()
            .map(|component| component.descriptor.id().clone())
            .collect();
        crate::management_support::provide(&core, batch).await?;
        let (reaction, mut outputs) = ApplicationReaction::channel(
            ComponentId::generate(),
            QueryChangeCodec::schema().descriptor().clone(),
            NonZeroUsize::new(16).context("reaction capacity")?,
        )?;
        let reaction_input = reaction.input();
        let mut batch = ComponentBatch::builder()
            .reaction(name("names-application")?, Box::new(reaction))
            .build()?
            .auto_start(false);
        batch.definition.relationships.push(DesiredRelationship {
            definition: EdgeDefinition::new(
                Endpoint::new(query_id.clone(), PortId::try_new("out")?),
                reaction_input.clone(),
            ),
            pipe: DesiredPipe::Bounded { capacity: 16 },
            policy: RelationshipPolicy::default(),
        });
        crate::management_support::provide(&core, batch).await?;
        members.push(source_output.component.clone());
        members.push(reaction_input.component.clone());
        let mut observed = control.subscribe_observed();
        observed
            .wait_for(|graph| members.iter().all(|id| graph.components.contains_key(id)))
            .await?;
        let members = members
            .iter()
            .map(|id| control.component_handle_by_id(id))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for member in &members {
            tokio::time::timeout(Duration::from_secs(10), member.wait_created())
                .await
                .with_context(|| format!("component was not created: {:?}", member.observed()))??;
        }
        for (member, result) in members
            .iter()
            .zip(futures::future::join_all(members.iter().map(|member| member.start())).await)
        {
            result.with_context(|| format!("start {}: {:?}", member.id(), member.observed()))?;
        }
        let query = core.graph_control()?.component_handle_by_id(&query_id)?;
        started(&query).await?;

        let mut seen = Vec::new();
        people.send(person("before", "Before")).await?;
        output_named(&mut outputs, "Before", &mut seen).await?;
        let first_epoch =
            GraphProducerProgress::from_envelope(&seen.last().context("query output")?.envelope)?
                .context("query producer progress")?
                .identity()
                .clone();

        core.stop_component("names").await?;
        // The source keeps running. The returning memory query takes a new
        // snapshot, in a new epoch, as when its unread history is gone.
        people.send(person("stopped", "Stopped")).await?;
        snapshot.reset_next_start();
        core.start_component("names").await?;
        started(&query).await?;
        people.send(person("after", "After")).await?;
        output_named(&mut outputs, "After", &mut seen).await?;

        assert_eq!(query.observed()?.lifecycle, ComponentLifecycle::Running);
        let last_epoch =
            GraphProducerProgress::from_envelope(&seen.last().context("query output")?.envelope)?
                .context("query producer progress")?
                .identity()
                .clone();
        assert_ne!(
            first_epoch, last_epoch,
            "the restart must rebuild the memory query in a new epoch"
        );
        let sequences: Vec<u64> = seen
            .iter()
            .map(|input| input.envelope.system().sequence())
            .collect();
        assert!(
            sequences.windows(2).all(|pair| pair[0] < pair[1]),
            "query output numbering must continue across the restart: {sequences:?}"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = core.shutdown().await.result;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn restarted_memory_query_continues_output_numbering_current_thread() -> Result<()> {
    restart_continues_output_numbering().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restarted_memory_query_continues_output_numbering_multi_thread() -> Result<()> {
    restart_continues_output_numbering().await
}

/// A snapshot whose next preparation can require a new snapshot, as when a
/// returning subscriber's history is gone.
struct ResettingSnapshot {
    inner: ApplicationBootstrapProvider,
    reset: AtomicBool,
}

impl ResettingSnapshot {
    fn new(rows: Vec<SourceChange>) -> Arc<Self> {
        Arc::new(Self {
            inner: ApplicationBootstrapProvider::with_shared_data(Arc::new(RwLock::new(rows))),
            reset: AtomicBool::new(false),
        })
    }

    fn reset_next_start(&self) {
        self.reset.store(true, Ordering::Release);
    }
}

#[async_trait]
impl SubscriberBootstrapProvider for ResettingSnapshot {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        self.inner.snapshot().await
    }

    async fn prepare(&self) -> Result<BootstrapPreparation> {
        Ok(if self.reset.swap(false, Ordering::AcqRel) {
            BootstrapPreparation::ResetRequired
        } else {
            BootstrapPreparation::Ready
        })
    }
}

async fn transform_one(
    query: &mut drasi_host_sdk::plugins::PluginComponentProxy,
    value: i64,
    sequence: u64,
) -> Result<OutputEnvelope> {
    if query.has_pending_emissions() {
        assert!(query.continue_transform().await?.is_empty());
    }
    let outputs = query
        .transform(input(
            SourceChange::Insert {
                element: item_with_id(&format!("item-{sequence}"), value, sequence),
            },
            sequence,
        )?)
        .await?;
    query.delivery_completed(&outputs).await?;
    let [output] = <[OutputEnvelope; 1]>::try_from(outputs)
        .map_err(|outputs| anyhow::anyhow!("expected one output, got {}", outputs.len()))?;
    Ok(output)
}

fn epoch(output: &OutputEnvelope) -> Result<GraphProducerIdentity> {
    Ok(GraphProducerProgress::from_envelope(&output.envelope)?
        .context("memory producer progress")?
        .identity()
        .clone())
}

async fn reset_epochs_continue_above_the_floor() -> Result<()> {
    let snapshot = ResettingSnapshot::new(vec![SourceChange::Insert {
        element: item(1, 1),
    }]);
    let mut query = factory()?.create_component_with_processing(
        component_id()?,
        json!({"query": QUERY, "bootstrap": true, "volatile": true, "recovery": "autoReset"}),
        scope(1),
        Arc::new(drasi_core::graph::InMemoryStateStore),
    )?;
    query.initialize(&crate::hooks::initialize()).await?;
    query.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(snapshot.clone())))?;
    // A replacement on the same stream: the port has already carried 40.
    query
        .start(
            &crate::hooks::start()
                .with_output_sequence_floors(BTreeMap::from([(PortId::try_new("out")?, 40)])),
        )
        .await?;
    let first = transform_one(&mut query, 2, 2).await?;
    assert_eq!(first.envelope.system().sequence(), 41);
    query.stop(&crate::hooks::stop()).await?;

    // The restart takes a new snapshot into a new epoch. Without a host
    // floor, the object still continues its own numbering.
    snapshot.reset_next_start();
    query.start(&crate::hooks::start()).await?;
    let second = transform_one(&mut query, 3, 3).await?;
    assert_ne!(epoch(&first)?, epoch(&second)?);
    assert_eq!(second.envelope.system().sequence(), 42);
    query.stop(&crate::hooks::stop()).await?;

    // A host floor above the object's own numbering wins.
    snapshot.reset_next_start();
    query
        .start(
            &crate::hooks::start()
                .with_output_sequence_floors(BTreeMap::from([(PortId::try_new("out")?, 90)])),
        )
        .await?;
    let third = transform_one(&mut query, 4, 4).await?;
    assert_ne!(epoch(&second)?, epoch(&third)?);
    assert_eq!(third.envelope.system().sequence(), 91);
    query.stop(&crate::hooks::stop()).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn reset_memory_query_epochs_continue_above_the_port_floor_current_thread() -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(30),
        reset_epochs_continue_above_the_floor(),
    )
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reset_memory_query_epochs_continue_above_the_port_floor_multi_thread() -> Result<()> {
    tokio::time::timeout(
        Duration::from_secs(30),
        reset_epochs_continue_above_the_floor(),
    )
    .await?
}
