// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Terminal shutdown releases graph-owned persistent storage, a RocksDB QoS
//! journal, so the same storage can be reopened immediately in the same
//! process, including when startup or stop fails; `stop()` keeps components
//! and their storage for a restart.
//!
//! The fixture reaction keeps its controls alive while its object exists, and the
//! journal's database is observed through a weak handle: the database is
//! closed (its lock released) exactly when the weak handle no longer upgrades.
//! No drain or sleep precedes the checks, so teardown is joined, not detached.

use anyhow::Result;
use async_trait::async_trait;
use drasi_contracts::component::lifecycle::LifecycleError;
use drasi_core::graph::StateStore;
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
use drasi_lib::application::ApplicationSource;
use drasi_lib::graph::*;
use drasi_lib::DrasiLib;
use drasi_state_store_rocksdb::{
    open_unified_db, provider::RocksDbGraphStateStore, IndexDb, RocksIndexOptions,
};
use std::future::{poll_fn, Future};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::task::Poll;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::timeout;

const SOURCE: &str = "00000000-0000-0000-0000-0000000005e1";
const REACTION: &str = "00000000-0000-0000-0000-0000000005e2";
const JOURNAL: &str = "00000000-0000-0000-0000-0000000005e3";

#[derive(Default)]
struct Controls {
    fail_start: AtomicBool,
    fail_stop: AtomicBool,
    fail_stop_once_retryable: AtomicBool,
    hold_stop: AtomicBool,
    stop_entered: Notify,
    stop_release: Notify,
    starts: AtomicUsize,
    stops: AtomicUsize,
}

struct FixtureReaction {
    descriptor: ComponentDescriptor,
    controls: Arc<Controls>,
}

#[async_trait]
impl Component for FixtureReaction {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &StartContext) -> Result<()> {
        self.controls.starts.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(
            !self.controls.fail_start.load(Ordering::SeqCst),
            "injected startup failure"
        );
        Ok(())
    }
    async fn stop(&mut self, _context: &StopContext) -> Result<()> {
        self.controls.stops.fetch_add(1, Ordering::SeqCst);
        if self.controls.hold_stop.load(Ordering::SeqCst) {
            let release = self.controls.stop_release.notified();
            self.controls.stop_entered.notify_one();
            release.await;
        }
        anyhow::ensure!(
            !self.controls.fail_stop.load(Ordering::SeqCst),
            "injected stop failure"
        );
        if self
            .controls
            .fail_stop_once_retryable
            .swap(false, Ordering::SeqCst)
        {
            return Err(LifecycleError::retryable(anyhow::anyhow!(
                "injected retryable stop failure"
            ))
            .into());
        }
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(&mut self, _context: &DisposeContext) -> Result<()> {
        Ok(())
    }
}

#[async_trait]
impl Reaction for FixtureReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> Result<()> {
        Ok(())
    }
}

fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("fixture UUID")
}

fn reaction_name() -> ComponentName {
    ComponentName::try_new("reaction").expect("fixture component name")
}

fn stream() -> StreamId {
    StreamId::try_new(format!("{SOURCE}/out")).expect("fixture stream")
}

fn definition() -> QosChannelDefinition {
    QosChannelDefinition {
        stream: stream(),
        capacity: NonZeroUsize::new(16).expect("capacity"),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    }
}

fn options() -> RocksIndexOptions {
    RocksIndexOptions::new(false, false, Default::default())
}

/// The persistent journal at `path`, and a weak handle to its database.
async fn journal(path: &Path) -> Result<(Arc<QosChannel>, Weak<IndexDb>)> {
    let provider = RocksDbGraphStateStore::new(path, options());
    let channel = QosChannel::persistent(
        definition(),
        provider.create_indexes("journal", &id(JOURNAL)).await?,
        FactoryRegistry::standard().envelope_codec(NonZeroUsize::new(1 << 20).expect("limit"))?,
        "journal",
    )
    .await?;
    // The database the channel opened, from the process-wide cache.
    let database = open_unified_db(
        path.to_str().expect("UTF-8 path"),
        &drasi_lib::StorageScope::new("computation")
            .nested(&drasi_lib::StorageScope::new("journal")),
        &id(JOURNAL),
        &options(),
    )?;
    Ok((channel, Arc::downgrade(&database)))
}

/// A journal holding one accepted event for the reaction.
async fn seeded(path: &Path) -> Result<()> {
    let (channel, _) = journal(path).await?;
    let event = GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(SOURCE, "seed"),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1,
                },
                properties: Default::default(),
            },
        },
        stream(),
        1,
        None,
    )?;
    channel.publish(&event).await?;
    channel.shutdown().await?;
    Ok(())
}

/// An instance whose application source feeds the fixture reaction through the
/// graph-owned journal at `path`.
async fn build(path: &Path, controls: Arc<Controls>) -> Result<(DrasiLib, Weak<IndexDb>)> {
    let (channel, database) = journal(path).await?;
    let (source, _input) = ApplicationSource::channel(
        "input",
        ComponentBatch::GRAPH_ID,
        id(SOURCE),
        stream(),
        NonZeroUsize::new(8).expect("capacity"),
    )?;
    let output = source.output();
    let resource = ResourceId::try_new("journal")?;
    let batch = ComponentBatch::builder()
        .source(ComponentName::try_new("input")?, Box::new(source))
        .reaction(
            reaction_name(),
            Box::new(FixtureReaction {
                descriptor: ComponentDescriptor::try_new(
                    id(REACTION),
                    vec![PortDescriptor::new(
                        PortId::try_new("in")?,
                        PortDirection::Input,
                        GraphChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )?,
                controls,
            }),
        )
        .bind_stream(output.clone(), stream())
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            purpose: ResourcePurpose::State,
            ownership: ResourceOwnership::Graph,
            binding: "journal".into(),
        })?
        .provide_resource(resource.clone(), channel.resource())?
        .connect(
            EdgeDefinition::new(output, Endpoint::new(id(REACTION), PortId::try_new("in")?)),
            Box::new(definition().pipe(resource, "reaction", SubscriptionStart::Earliest)),
        )
        .build()?;
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_components(batch)
        .build()
        .await?;
    Ok((core, database))
}

/// The journal's database is closed and the reopened journal keeps the
/// seeded event and accepts more.
async fn assert_released(path: &Path, database: &Weak<IndexDb>) -> Result<()> {
    assert!(
        database.upgrade().is_none(),
        "the journal's database is still open after teardown"
    );
    let (channel, _) = journal(path).await?;
    assert_eq!(channel.progress().await?.accepted, 1);
    channel.shutdown().await?;
    Ok(())
}

async fn wait_running(core: &DrasiLib) -> Result<()> {
    timeout(
        Duration::from_secs(10),
        core.graph_control()?
            .component_handle_by_name(&reaction_name())?
            .wait_started(),
    )
    .await??;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn instance_shutdown_releases_graph_owned_journal_storage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result?;
    core.shutdown().await.result?;
    assert!(core.start().await.is_err());
    drop(core);
    assert_eq!(Arc::strong_count(&controls), 1);
    assert_released(dir.path(), &database).await?;

    // The reopened storage serves a new instance, which releases it again.
    let (core, database) = build(dir.path(), Arc::new(Controls::default())).await?;
    core.start().await?;
    core.shutdown().await.result?;
    drop(core);
    assert_released(dir.path(), &database).await
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_after_partial_start_releases_journal_storage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    controls.fail_start.store(true, Ordering::SeqCst);
    let (core, database) = build(dir.path(), controls.clone()).await?;
    assert!(core.start().await.is_err());
    assert_eq!(controls.starts.load(Ordering::SeqCst), 1);
    timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result?;
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert!(core.start().await.is_err());
    drop(core);
    assert_eq!(
        Arc::strong_count(&controls),
        1,
        "shutdown after a partial start must release the component object"
    );
    assert_released(dir.path(), &database).await
}

/// A terminal stop failure is reported, also on a later call, but shutdown
/// still finishes the rest of its cleanup, so the journal is released once
/// the instance is dropped.
#[tokio::test(flavor = "current_thread")]
async fn shutdown_reports_stop_failure_and_still_releases_journal_storage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    controls.fail_stop.store(true, Ordering::SeqCst);
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    wait_running(&core).await?;
    let result = timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result;
    assert!(result.is_err(), "shutdown must report the stop failure");
    assert!(controls.stops.load(Ordering::SeqCst) >= 1);
    assert!(!core.status().await.is_ok_and(|status| status.running));
    assert!(core.start().await.is_err());
    assert!(
        timeout(Duration::from_secs(10), core.shutdown())
            .await?
            .result
            .is_err(),
        "a terminal cleanup failure must not be reported as success on retry"
    );
    drop(core);
    assert_eq!(Arc::strong_count(&controls), 1);
    assert_released(dir.path(), &database).await
}

/// A retryable stop failure is reported; a later shutdown completes the
/// cleanup and releases the component and the journal.
#[tokio::test(flavor = "current_thread")]
async fn shutdown_retries_failed_stop_before_releasing_journal_storage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    controls
        .fail_stop_once_retryable
        .store(true, Ordering::SeqCst);
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    wait_running(&core).await?;
    assert!(timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result
        .is_err());
    assert!(core.start().await.is_err());
    timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result?;
    let attempts = controls.stops.load(Ordering::SeqCst);
    assert!(attempts >= 2, "the failed cleanup must be run again");
    assert_eq!(Arc::strong_count(&controls), 1);
    core.shutdown().await.result?;
    assert_eq!(controls.stops.load(Ordering::SeqCst), attempts);
    drop(core);
    assert_released(dir.path(), &database).await
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_cleans_unstarted_and_individually_started_instances() -> Result<()> {
    for start_reaction in [false, true] {
        let dir = tempfile::tempdir()?;
        seeded(dir.path()).await?;
        let controls = Arc::new(Controls::default());
        let (core, database) = build(dir.path(), controls.clone()).await?;
        if start_reaction {
            core.graph_control()?
                .component_handle_by_name(&reaction_name())?
                .start()
                .await?;
            wait_running(&core).await?;
        }
        assert!(!core.status().await.is_ok_and(|status| status.running));
        timeout(Duration::from_secs(10), core.shutdown())
            .await?
            .result?;
        assert_eq!(
            controls.stops.load(Ordering::SeqCst),
            usize::from(start_reaction)
        );
        drop(core);
        assert_released(dir.path(), &database).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_shutdown_waits_for_teardown() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    controls.hold_stop.store(true, Ordering::SeqCst);
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    wait_running(&core).await?;
    let mut first = Box::pin(core.shutdown());
    let mut second = Box::pin(core.shutdown());
    tokio::select! {
        result = &mut first => panic!("shutdown returned before teardown: {result:?}"),
        _ = controls.stop_entered.notified() => {}
    }
    assert!(poll_fn(|cx| Poll::Ready(first.as_mut().poll(cx)))
        .await
        .is_pending());
    assert!(poll_fn(|cx| Poll::Ready(second.as_mut().poll(cx)))
        .await
        .is_pending());
    assert!(
        database.upgrade().is_some(),
        "blocked teardown still owns the journal"
    );
    controls.stop_release.notify_one();
    let (first, second) = timeout(Duration::from_secs(10), async {
        tokio::join!(first, second)
    })
    .await?;
    first.result?;
    second.result?;
    assert_eq!(controls.stops.load(Ordering::SeqCst), 1);
    drop(core);
    assert_released(dir.path(), &database).await
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_shutdown_can_finish_on_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    controls.hold_stop.store(true, Ordering::SeqCst);
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    wait_running(&core).await?;
    let mut shutdown = Box::pin(core.shutdown());
    tokio::select! {
        result = &mut shutdown => panic!("shutdown returned before teardown: {result:?}"),
        _ = controls.stop_entered.notified() => {}
    }
    drop(shutdown);
    assert!(core.start().await.is_err());
    controls.stop_release.notify_one();
    timeout(Duration::from_secs(10), core.shutdown())
        .await?
        .result?;
    // The retry joins the accepted teardown instead of stopping again.
    assert_eq!(controls.stops.load(Ordering::SeqCst), 1);
    drop(core);
    assert_released(dir.path(), &database).await
}

#[tokio::test(flavor = "current_thread")]
async fn stop_preserves_restartable_components_and_their_journal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    seeded(dir.path()).await?;
    let controls = Arc::new(Controls::default());
    let (core, database) = build(dir.path(), controls.clone()).await?;
    core.start().await?;
    wait_running(&core).await?;
    core.stop().await?;
    assert!(
        database.upgrade().is_some(),
        "stop() must keep the journal for a restart"
    );
    core.start().await?;
    assert!(core.status().await.expect("status").running);
    wait_running(&core).await?;
    // One component object started twice: stop kept the same object.
    assert_eq!(controls.starts.load(Ordering::SeqCst), 2);
    assert!(Arc::strong_count(&controls) > 1);
    core.shutdown().await.result?;
    assert_eq!(
        Arc::strong_count(&controls),
        1,
        "shutdown retained the component object"
    );
    assert!(core.start().await.is_err());
    drop(core);
    assert_released(dir.path(), &database).await
}

/// An application reaction whose application stops reading holds back
/// neither a stop of the query it reads nor graceful shutdown: a stop waits
/// only for readers that are processing.
mod unread_reaction {
    use anyhow::{Context, Result};
    use drasi_lib::application::{ApplicationReaction, ApplicationSource, PropertyMapBuilder};
    use drasi_lib::graph::{ComponentBatch, ConstructedComponent, StreamId};
    use drasi_lib::ComponentName;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test(flavor = "current_thread")]
    async fn an_unread_reaction_does_not_hold_back_shutdown() -> Result<()> {
        case(true).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unread_reaction_does_not_hold_back_shutdown_multi_thread() -> Result<()> {
        case(true).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unread_reaction_does_not_hold_back_a_query_stop() -> Result<()> {
        case(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unread_reaction_does_not_hold_back_a_query_stop_multi_thread() -> Result<()> {
        case(false).await
    }

    async fn case(terminal: bool) -> Result<()> {
        let query = ComponentName::try_new("query")?;
        let source_id = drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000005d1")?;
        let stream = StreamId::try_new(format!("{source_id}/out"))?;
        let (source, input) = ApplicationSource::channel(
            "input",
            ComponentBatch::GRAPH_ID,
            source_id,
            stream.clone(),
            std::num::NonZeroUsize::new(64).expect("capacity"),
        )?;
        let output = source.output();
        let core = lib_integration_tests::query_builder()
            .with_components(
                ComponentBatch::builder()
                    .source(ComponentName::try_new("input")?, Box::new(source))
                    .bind_stream(output, stream)
                    .build()?,
            )
            .build()
            .await?;
        lib_integration_tests::add_continuous_model(
            &core,
            query.as_str(),
            drasi_lib::Query::cypher("MATCH (n:Item) RETURN n.value AS value")
                .input("input")
                .bootstrap(false),
        )
        .await?;
        core.start().await?;
        // A channel reaction whose application never reads its receiver.
        let unread = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let receivers = unread.clone();
        drasi_lib::test_support::results::add_reaction(
            &core,
            "unread",
            &["query"],
            "accepted",
            move |context: drasi_lib::application::ApplicationContext| {
                let (reaction, receiver) = ApplicationReaction::channel_for(
                    &context,
                    std::num::NonZeroUsize::new(1).expect("capacity"),
                )?;
                receivers.lock().expect("receivers").push(receiver);
                Ok(ConstructedComponent::reaction(Box::new(reaction)))
            },
        )
        .await?;
        let producer = tokio::spawn(async move {
            for value in 0..32_i64 {
                let properties = PropertyMapBuilder::new()
                    .with_integer("value", value)
                    .build();
                if input
                    .send_node_insert(value.to_string(), vec!["Item"], properties)
                    .await
                    .is_err()
                {
                    return;
                }
            }
        });
        // Let the query's output back up behind the unread reaction.
        tokio::time::sleep(Duration::from_millis(300)).await;
        if !terminal {
            timeout(Duration::from_secs(10), core.stop_component(query.as_str()))
                .await
                .context("the unread reaction held back the query's stop")??;
        }
        timeout(Duration::from_secs(10), core.shutdown())
            .await
            .context("the unread reaction held back shutdown")?
            .result?;
        producer.abort();
        let _ = producer.await;
        drop(unread);
        Ok(())
    }
}
