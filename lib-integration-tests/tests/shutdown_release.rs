// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Terminal shutdown releases graph-owned persistent storage, a RocksDB QoS
//! journal, so the same storage can be reopened immediately in the same
//! process, including when startup or stop fails; `stop()` keeps components
//! and their storage for a restart.
//!
//! The fixture sink keeps its controls alive while its object exists, and the
//! journal's database is observed through a weak handle: the database is
//! closed (its lock released) exactly when the weak handle no longer upgrades.
//! No drain or sleep precedes the checks, so teardown is joined, not detached.

use anyhow::Result;
use async_trait::async_trait;
use drasi_computation_contracts::lifecycle::LifecycleError;
use drasi_core::computation::ComputationIndexProvider;
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, open_unified_db, IndexDb, RocksIndexOptions,
};
use drasi_lib::application::ApplicationSource;
use drasi_lib::computation::v1::*;
use drasi_lib::DrasiLib;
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
const SINK: &str = "00000000-0000-0000-0000-0000000005e2";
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

struct FixtureSink {
    descriptor: ComponentDescriptor,
    controls: Arc<Controls>,
}

#[async_trait]
impl ComputationComponent for FixtureSink {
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
impl EnvelopeSink for FixtureSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> Result<()> {
        Ok(())
    }
}

fn id(value: &str) -> ComponentId {
    ComponentId::try_new(value).expect("fixture UUID")
}

fn sink_name() -> ComponentName {
    ComponentName::try_new("sink").expect("fixture component name")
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
        subscribers: [("sink".to_owned(), SubscriptionStart::Earliest)].into(),
    }
}

fn options() -> RocksIndexOptions {
    RocksIndexOptions::new(false, false, Default::default())
}

/// The persistent journal at `path`, and a weak handle to its database.
async fn journal(path: &Path) -> Result<(Arc<QosChannel>, Weak<IndexDb>)> {
    let provider = RocksDbComputationProvider::new(path, options());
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

/// A journal holding one accepted event for the sink.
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

/// An instance whose application source feeds the fixture sink through the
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
        .sink(
            sink_name(),
            Box::new(FixtureSink {
                descriptor: ComponentDescriptor::try_new(
                    id(SINK),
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
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Graph,
            binding: "journal".into(),
        })?
        .provide_resource(resource.clone(), channel.resource())?
        .connect(
            EdgeDefinition::new(output, Endpoint::new(id(SINK), PortId::try_new("in")?)),
            Box::new(definition().pipe(resource, "sink")),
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
        core.component_by_name(&sink_name())?.wait_started(),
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
    timeout(Duration::from_secs(10), core.shutdown()).await??;
    core.shutdown().await?;
    assert!(core.start().await.is_err());
    drop(core);
    assert_eq!(Arc::strong_count(&controls), 1);
    assert_released(dir.path(), &database).await?;

    // The reopened storage serves a new instance, which releases it again.
    let (core, database) = build(dir.path(), Arc::new(Controls::default())).await?;
    core.start().await?;
    core.shutdown().await?;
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
    timeout(Duration::from_secs(10), core.shutdown()).await??;
    assert!(!core.is_running().await);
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
    let result = timeout(Duration::from_secs(10), core.shutdown()).await?;
    assert!(result.is_err(), "shutdown must report the stop failure");
    assert!(controls.stops.load(Ordering::SeqCst) >= 1);
    assert!(!core.is_running().await);
    assert!(core.start().await.is_err());
    assert!(
        timeout(Duration::from_secs(10), core.shutdown())
            .await?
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
        .is_err());
    assert!(core.start().await.is_err());
    timeout(Duration::from_secs(10), core.shutdown()).await??;
    let attempts = controls.stops.load(Ordering::SeqCst);
    assert!(attempts >= 2, "the failed cleanup must be run again");
    assert_eq!(Arc::strong_count(&controls), 1);
    core.shutdown().await?;
    assert_eq!(controls.stops.load(Ordering::SeqCst), attempts);
    drop(core);
    assert_released(dir.path(), &database).await
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_cleans_unstarted_and_individually_started_instances() -> Result<()> {
    for start_sink in [false, true] {
        let dir = tempfile::tempdir()?;
        seeded(dir.path()).await?;
        let controls = Arc::new(Controls::default());
        let (core, database) = build(dir.path(), controls.clone()).await?;
        if start_sink {
            core.component_by_name(&sink_name())?.start().await?;
            wait_running(&core).await?;
        }
        assert!(!core.is_running().await);
        timeout(Duration::from_secs(10), core.shutdown()).await??;
        assert_eq!(
            controls.stops.load(Ordering::SeqCst),
            usize::from(start_sink)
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
    first?;
    second?;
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
    timeout(Duration::from_secs(10), core.shutdown()).await??;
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
    assert!(core.is_running().await);
    wait_running(&core).await?;
    // One component object started twice: stop kept the same object.
    assert_eq!(controls.starts.load(Ordering::SeqCst), 2);
    assert!(Arc::strong_count(&controls) > 1);
    core.shutdown().await?;
    assert_eq!(
        Arc::strong_count(&controls),
        1,
        "shutdown retained the component object"
    );
    assert!(core.start().await.is_err());
    drop(core);
    assert_released(dir.path(), &database).await
}

/// A retained query-result subscription that nobody reads must not block
/// `stop_query` or terminal shutdown.
mod retained_subscription {
    use anyhow::{Context, Result};
    use drasi_lib::ComponentName;
    use std::time::Duration;
    use tokio::time::timeout;

    /// A retained query-result subscription that is never read backpressures
    /// publication, but must not block `stop_query` or terminal shutdown.
    #[tokio::test(flavor = "current_thread")]
    async fn retained_subscription_does_not_block_shutdown() -> Result<()> {
        retained_subscription_case(true).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retained_subscription_does_not_block_shutdown_multi_thread() -> Result<()> {
        retained_subscription_case(true).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retained_subscription_does_not_block_query_stop_or_shutdown() -> Result<()> {
        retained_subscription_case(false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retained_subscription_does_not_block_query_stop_or_shutdown_multi_thread() -> Result<()>
    {
        retained_subscription_case(false).await
    }

    async fn retained_subscription_case(terminal_shutdown: bool) -> Result<()> {
        use drasi_lib::application::{ApplicationSource, PropertyMapBuilder};
        use drasi_lib::computation::v1::{ComponentBatch, StreamId};

        let query_name = ComponentName::try_new("query").expect("fixture component name");
        let source_id = drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000005d1")
            .expect("fixture UUID");
        let stream = StreamId::try_new(format!("{source_id}/out"))?;
        let (source, input) = ApplicationSource::channel(
            "input",
            ComponentBatch::GRAPH_ID,
            source_id,
            stream.clone(),
            std::num::NonZeroUsize::new(64).expect("capacity"),
        )?;
        let output = source.output();
        let source = ComponentBatch::builder()
            .source(
                ComponentName::try_new("input").expect("fixture component name"),
                Box::new(source),
            )
            .bind_stream(output, stream)
            .build()?;
        let core = lib_integration_tests::query_builder()
            .with_priority_queue_capacity(1)
            .with_dispatch_buffer_capacity(1)
            .with_components(source)
            .with_query(
                drasi_lib::Query::cypher(query_name.clone())
                    .query("MATCH (n:Item) RETURN n.value AS value")
                    .from_input_by_name(
                        ComponentName::try_new("input").expect("fixture component name"),
                    )
                    .enable_bootstrap(false)
                    .auto_start(true)
                    .with_dispatch_mode(drasi_lib::DispatchMode::Channel)
                    .with_dispatch_buffer_capacity(1)
                    .build()?,
            )
            .build()
            .await?;
        core.start().await?;
        timeout(
            Duration::from_secs(10),
            core.component_by_name(&query_name)?.wait_started(),
        )
        .await??;
        let retained = core.subscribe_query_results_by_name(&query_name).await?;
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
        // Let publication fill the unread subscriber's bounded buffer.
        assert!(
            timeout(Duration::from_millis(200), async {
                while core.get_query_results_by_name(&query_name).await?.len() < 32 {
                    tokio::task::yield_now().await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
            .is_err(),
            "an unread bounded subscription must backpressure publication"
        );

        if terminal_shutdown {
            timeout(Duration::from_secs(10), core.shutdown())
                .await
                .context("retained subscription blocked shutdown")??;
        } else {
            timeout(
                Duration::from_secs(10),
                core.stop_query_by_name(&query_name),
            )
            .await
            .context("retained subscription blocked stop_query")??;
            timeout(Duration::from_secs(10), core.shutdown()).await??;
        }
        producer.abort();
        let _ = producer.await;
        drop(retained);
        Ok(())
    }
}
