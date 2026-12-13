// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One coordinated SQLite journal source (`replay-transactions`,
//! `coordinatedSnapshot: true`) serving several queries in one DrasiLib
//! graph, with the paired provider on the source's bootstrap input and the
//! source's port view kept in RocksDB.
//!
//! Every query runs the same Cypher over `items`, so each result envelope is
//! the effect of one source transaction, written through the source's REST
//! API. The workload is modelled: each committed transaction has its expected
//! result operations, and each query's delivered envelopes (appended to a
//! file before they are acknowledged) must be exactly the transactions of the
//! windows in which it ran, in commit order, once each. Subscribing,
//! unsubscribing, stopping, restarting and crashing one query must never
//! change another query's envelopes or reset generation, nor restart the
//! source.

use super::*;
use drasi_contracts::graph::exchange::ResultDiff;
use drasi_host_sdk::plugins::PluginBootstrapNodeFactory;
use serde::{Deserialize, Serialize};
use std::io::Write;
use tokio::sync::watch;

const SUBSCRIBERS_DEADLINE: Duration = Duration::from_secs(30);
const CRASH_CASE: &str = "DRASI_SQLITE_SUBSCRIBERS_CASE";
const CRASH_EXIT: i32 = 73;
const QUERY: &str = "MATCH (n:items) RETURN n.id AS id, n.value AS value";
/// The source's journal bound, in transactions.
const JOURNAL: usize = 16;

fn label_id(label: &str) -> ComponentId {
    let uuid = match label {
        "source" => "00000000-0000-0000-0000-00000000004d",
        "provider" => "00000000-0000-0000-0000-00000000004e",
        "control" => "00000000-0000-0000-0000-000000000501",
        "left" => "00000000-0000-0000-0000-000000000502",
        "right" => "00000000-0000-0000-0000-000000000503",
        "late" => "00000000-0000-0000-0000-000000000504",
        "memory" => "00000000-0000-0000-0000-000000000505",
        "auto" => "00000000-0000-0000-0000-000000000506",
        "strict" => "00000000-0000-0000-0000-000000000507",
        "control-capture" => "00000000-0000-0000-0000-000000000601",
        "left-capture" => "00000000-0000-0000-0000-000000000602",
        "right-capture" => "00000000-0000-0000-0000-000000000603",
        "late-capture" => "00000000-0000-0000-0000-000000000604",
        "late-results" => "00000000-0000-0000-0000-000000000704",
        "memory-capture" => "00000000-0000-0000-0000-000000000605",
        "auto-capture" => "00000000-0000-0000-0000-000000000606",
        "strict-capture" => "00000000-0000-0000-0000-000000000607",
        other => panic!("unknown SQLite subscriber component: {other}"),
    };
    ComponentId::try_new(uuid).expect("fixture UUID")
}

fn name(label: &str) -> drasi_lib::graph::ComponentName {
    drasi_lib::graph::ComponentName::try_new(label).expect("fixture component name")
}

fn at(component: &str, port: &str) -> Endpoint {
    Endpoint::new(
        label_id(component),
        PortId::try_new(port).expect("test port"),
    )
}

/// Where a query keeps its indexes and its input progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    /// RocksDB indexes and durable input progress.
    Durable,
    /// In-memory indexes and volatile input progress.
    Memory,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Subscriber {
    label: String,
    kind: Kind,
    /// `autoReset` or `strict`.
    recovery: String,
}

fn durable(label: &str) -> Subscriber {
    Subscriber {
        label: label.into(),
        kind: Kind::Durable,
        recovery: "autoReset".into(),
    }
}

fn memory(label: &str) -> Subscriber {
    Subscriber {
        label: label.into(),
        kind: Kind::Memory,
        recovery: "autoReset".into(),
    }
}

fn strict(label: &str) -> Subscriber {
    Subscriber {
        label: label.into(),
        kind: Kind::Durable,
        recovery: "strict".into(),
    }
}

/// Everything a test and its crash child share.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Layout {
    port: u16,
    directory: PathBuf,
    dynamic: bool,
}

impl Layout {
    fn database(&self) -> PathBuf {
        self.directory.join("source.db")
    }

    fn capture(&self, label: &str) -> PathBuf {
        self.directory.join(format!("{label}.jsonl"))
    }
}

/// One expected result operation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Op {
    kind: String,
    id: i64,
    value: Option<String>,
}

/// The committed rows and, per committed transaction, its expected result
/// operations (sorted).
struct Workload {
    rows: BTreeMap<i64, String>,
    transactions: Vec<Vec<Op>>,
    next: i64,
}

impl Workload {
    fn new() -> Self {
        Self {
            rows: BTreeMap::from([(1, "initial".to_owned())]),
            transactions: Vec::new(),
            next: 2,
        }
    }

    /// Plans one deterministic transaction tagged `tag`: it inserts a row,
    /// updates the oldest row, and every third round deletes the newest
    /// older row. Returns its REST batch.
    fn plan(&mut self, tag: &str) -> Value {
        let inserted = self.next;
        self.next += 1;
        let mut operations = vec![json!({
            "op":"insert","table":"items","data":{"id":inserted,"value":tag}
        })];
        let mut ops = vec![Op {
            kind: "added".into(),
            id: inserted,
            value: Some(tag.into()),
        }];
        let existing: Vec<i64> = self.rows.keys().copied().collect();
        if let Some(updated) = existing.first().copied() {
            operations.push(json!({
                "op":"update","table":"items","id":updated.to_string(),"data":{"value":tag}
            }));
            ops.push(Op {
                kind: "updated".into(),
                id: updated,
                value: Some(tag.into()),
            });
            self.rows.insert(updated, tag.into());
        }
        if self.transactions.len() % 3 == 2 && existing.len() > 1 {
            let deleted = *existing.last().expect("an older row");
            operations.push(json!({
                "op":"delete","table":"items","id":deleted.to_string()
            }));
            ops.push(Op {
                kind: "deleted".into(),
                id: deleted,
                value: None,
            });
            self.rows.remove(&deleted);
        }
        self.rows.insert(inserted, tag.into());
        ops.sort();
        self.transactions.push(ops);
        json!({ "operations": operations })
    }

    /// Commits one planned transaction through the source's REST API. The
    /// graph pauses the source briefly while it binds a new subscriber's
    /// edge; a write refused then (503, nothing committed) is retried, as
    /// its `Retry-After` asks.
    async fn commit(&mut self, layout: &Layout, tag: &str) -> Result<()> {
        let batch = self.plan(tag);
        let client = drasi_http_common::client::builder()?
            .timeout(SUBSCRIBERS_DEADLINE)
            .build()?;
        let deadline = tokio::time::Instant::now() + SUBSCRIBERS_DEADLINE;
        loop {
            let response = client
                .post(format!("http://127.0.0.1:{}/api/batch", layout.port))
                .json(&batch)
                .send()
                .await?;
            if response.status() != reqwest::StatusCode::SERVICE_UNAVAILABLE
                || tokio::time::Instant::now() >= deadline
            {
                response.error_for_status()?;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn count(&self) -> usize {
        self.transactions.len()
    }
}

/// One delivered result envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Delivered {
    /// The query's output generation and its own result sequence: a result
    /// redelivered after a crash keeps them, under a new envelope number.
    generation: u64,
    sequence: u64,
    ops: Vec<Op>,
    /// The process that delivered it: the crash child or the test.
    process: u32,
}

/// Appends every delivered change envelope to a file before acknowledging
/// it, so an exiting process loses nothing it acknowledged. Snapshot and
/// progress-only envelopes are not changes and are not recorded.
struct Recorder {
    descriptor: ComponentDescriptor,
    path: PathBuf,
    recorded: watch::Sender<()>,
}

#[async_trait::async_trait]
impl Component for Recorder {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeReaction for Recorder {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let envelope = &input.envelope;
        if QueryChangeCodec::is_snapshot(envelope) || QueryChangeCodec::is_progress_only(envelope) {
            return Ok(());
        }
        let result = QueryChangeCodec::to_query_result(envelope)?;
        let Some(ops) = ops(&result.results)? else {
            return Ok(());
        };
        record(
            &self.path,
            &Delivered {
                generation: QueryChangeCodec::query_generation(envelope)?,
                sequence: QueryChangeCodec::query_sequence(envelope)?,
                ops,
                process: std::process::id(),
            },
            &self.recorded,
        )
    }
}

/// A result's operations, sorted; `None` when it changed no row.
fn ops(results: &[ResultDiff]) -> Result<Option<Vec<Op>>> {
    let mut ops = Vec::new();
    for diff in results {
        let (kind, row, deleted) = match diff {
            ResultDiff::Add { data, .. } => ("added", data, false),
            ResultDiff::Update { after, .. } => ("updated", after, false),
            ResultDiff::Delete { data, .. } => ("deleted", data, true),
            #[allow(unreachable_patterns)]
            _ => continue,
        };
        ops.push(Op {
            kind: kind.into(),
            id: row["id"].as_i64().context("row id")?,
            value: (!deleted)
                .then(|| row["value"].as_str().map(str::to_owned))
                .flatten(),
        });
    }
    ops.sort();
    Ok((!ops.is_empty()).then_some(ops))
}

/// Appends `delivered` as one line, in one write so that an exit never
/// leaves part of it, then announces it on `recorded`.
fn record(path: &Path, delivered: &Delivered, recorded: &watch::Sender<()>) -> Result<()> {
    let mut line = serde_json::to_vec(delivered)?;
    line.push(b'\n');
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    file.write_all(&line)?;
    file.sync_all()?;
    recorded.send_replace(());
    Ok(())
}

/// A query's delivered envelopes, in delivery order. An envelope delivered
/// again under the same generation and sequence (at-least-once after a
/// crash) must be identical and counts once; otherwise they only increase.
/// A last line still being written is not yet delivered.
fn delivered(layout: &Layout, label: &str) -> Result<Vec<Vec<Op>>> {
    let path = layout.capture(label);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)?;
    let complete = text.rfind('\n').map_or("", |end| &text[..end]);
    let mut seen = BTreeMap::<(u64, u64), Vec<Op>>::new();
    let mut ordered = Vec::new();
    let mut last = (0, 0);
    for line in complete.lines() {
        let envelope: Delivered = serde_json::from_str(line)
            .with_context(|| format!("{label}: unreadable record {line:?}"))?;
        let at = (envelope.generation, envelope.sequence);
        if let Some(previous) = seen.get(&at) {
            anyhow::ensure!(
                previous == &envelope.ops,
                "{label}: two different envelopes share sequence {at:?}:\n{text}"
            );
            continue;
        }
        anyhow::ensure!(
            at > last,
            "{label}: sequence {at:?} after {last:?}:\n{text}"
        );
        last = at;
        seen.insert(at, envelope.ops.clone());
        ordered.push(envelope.ops);
    }
    Ok(ordered)
}

/// Waits until `label`'s recorder has recorded the envelope of `work`'s
/// transaction `index`: a recorder receives a result after the query
/// commits it, so the query's rows converge before its envelope is
/// recorded.
async fn recorded(
    recorded: &watch::Sender<()>,
    layout: &Layout,
    label: &str,
    work: &Workload,
    index: usize,
) -> Result<()> {
    let transaction = &work.transactions[index];
    let mut changed = recorded.subscribe();
    let found = tokio::time::timeout(SUBSCRIBERS_DEADLINE, async {
        loop {
            changed.borrow_and_update();
            if delivered(layout, label)?.contains(transaction) {
                return Result::<()>::Ok(());
            }
            changed.changed().await?;
        }
    })
    .await;
    match found {
        Ok(found) => found,
        Err(_) => anyhow::bail!(
            "{label} did not record transaction {index} {transaction:?}:\n{}",
            std::fs::read_to_string(layout.capture(label)).unwrap_or_default()
        ),
    }
}

/// The query received exactly the transactions in `windows`, in order.
async fn expect_windows(
    graph: &Graph,
    layout: &Layout,
    label: &str,
    work: &Workload,
    windows: &[std::ops::Range<usize>],
) -> Result<()> {
    if let Some(last) = windows.iter().rev().find(|window| !window.is_empty()) {
        recorded(&graph.recorded, layout, label, work, last.end - 1).await?;
    }
    let expected: Vec<_> = windows
        .iter()
        .flat_map(|window| work.transactions[window.clone()].iter().cloned())
        .collect();
    let found = delivered(layout, label)?;
    anyhow::ensure!(
        found == expected,
        "{label} received {} envelopes, expected {} for {windows:?}:\nfound    {found:?}\nexpected {expected:?}\nrecorded {}",
        found.len(),
        expected.len(),
        std::fs::read_to_string(layout.capture(label)).unwrap_or_default()
    );
    Ok(())
}

/// The query received the transactions before `stopped`, then one
/// contiguous run ending at `end`: from `stopped` when it caught up from
/// the journal, or from where its new snapshot handed over when the journal
/// no longer held its position. Returns where the run starts.
async fn expect_return(
    graph: &Graph,
    layout: &Layout,
    label: &str,
    work: &Workload,
    stopped: usize,
    end: usize,
) -> Result<usize> {
    if let Some(last) = end.checked_sub(1) {
        recorded(&graph.recorded, layout, label, work, last).await?;
    }
    let found = delivered(layout, label)?;
    anyhow::ensure!(
        found.len() >= stopped && found[..stopped] == work.transactions[..stopped],
        "{label} did not receive the transactions before it stopped:\n{found:?}"
    );
    let rest = &found[stopped..];
    let start = end
        .checked_sub(rest.len())
        .with_context(|| format!("{label} received more envelopes than transactions"))?;
    anyhow::ensure!(
        start >= stopped && rest == &work.transactions[start..end],
        "{label} did not resume with one contiguous run ending at {end}:\n{found:?}"
    );
    Ok(start)
}

/// The query received a contiguous run of transactions ending at `end`,
/// starting where its snapshot handed over. Returns the start.
async fn expect_suffix(
    graph: &Graph,
    layout: &Layout,
    label: &str,
    work: &Workload,
    end: usize,
) -> Result<usize> {
    expect_return(graph, layout, label, work, 0, end).await
}

fn rocks(path: PathBuf) -> Result<Arc<dyn IndexProvider>> {
    Ok(Arc::new(drasi_index_rocksdb::testing::provider(path)))
}

fn offer(
    builder: ComponentBatchBuilder,
    name: &str,
    role: ResourceRole,
    handle: ResourceHandle,
) -> Result<ComponentBatchBuilder> {
    let id = ResourceId::try_new(name)?;
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: id.clone(),
            role,
            ownership: ResourceOwnership::Borrowed,
            binding: name.into(),
        })?
        .provide_resource(id, handle)?)
}

struct Graph {
    core: DrasiLib,
    owners: BTreeMap<String, Arc<QuerySourceProgress>>,
    /// Announces every envelope a recorder appended.
    recorded: watch::Sender<()>,
}

impl Graph {
    async fn rows(&self, label: &str) -> Result<BTreeMap<i64, String>> {
        self.core
            .get_query_results_by_name(&name(label))
            .await?
            .into_iter()
            .map(|row| {
                Ok((
                    row["id"].as_i64().context("row id")?,
                    row["value"].as_str().context("row value")?.to_owned(),
                ))
            })
            .collect()
    }

    /// Waits until each query's results are the committed rows.
    async fn converge(&self, labels: &[&str], work: &Workload) -> Result<()> {
        for label in labels {
            let mut last = None;
            let converged = tokio::time::timeout(SUBSCRIBERS_DEADLINE, async {
                loop {
                    match self.rows(label).await {
                        Ok(rows) if rows == work.rows => return,
                        found => last = Some(found.map_err(|error| format!("{error:#}"))),
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            anyhow::ensure!(
                converged.is_ok(),
                "{label} did not converge to {:?}; last read {last:?}",
                work.rows
            );
        }
        Ok(())
    }

    fn reset_generation(&self, label: &str) -> Result<u64> {
        Ok(self
            .owners
            .get(label)
            .with_context(|| format!("{label} progress"))?
            .snapshot()
            .reset_generation)
    }

    /// The source's construction generation and reader epoch: unchanged
    /// while it was neither restarted nor rebound.
    fn source_activation(&self) -> Result<(ComponentGeneration, OperationEpoch)> {
        let observed = self.core.component_by_id(&label_id("source"))?.observed()?;
        Ok((observed.generation, observed.read_epoch))
    }

    async fn start(&self) -> Result<()> {
        let inspector = self.core.inspect_graph()?;
        tokio::time::timeout(SUBSCRIBERS_DEADLINE, self.core.start())
            .await
            .with_context(|| {
                format!(
                    "SQLite subscriber graph did not start: {:?}",
                    inspector.snapshot().observed
                )
            })??;
        self.started("source").await
    }

    async fn started(&self, label: &str) -> Result<()> {
        let handle = self.core.component_by_id(&label_id(label))?;
        tokio::time::timeout(SUBSCRIBERS_DEADLINE, handle.wait_started())
            .await
            .with_context(|| format!("{label} did not start: {:?}", handle.observed()))??;
        Ok(())
    }

    /// Subscribes `subscriber` to the running source. Its results are
    /// recorded from a result subscription rather than a reaction, so that
    /// removing it later leaves no dependent behind.
    async fn subscribe(
        &mut self,
        layout: &Layout,
        subscriber: &Subscriber,
    ) -> Result<tokio::task::JoinHandle<Result<()>>> {
        let (builder, owner) = branch(
            ComponentBatch::builder(),
            layout,
            subscriber,
            false,
            &self.recorded,
        )?;
        let mut batch = builder.build()?;
        batch
            .definition
            .relationships
            .append(&mut batch.definition.boundary_relationships);
        self.core.add_components(batch).await?;
        self.owners.insert(subscriber.label.clone(), owner);
        let mut observed = self.core.graph_control()?.subscribe_observed();
        let query = label_id(&subscriber.label);
        tokio::time::timeout(
            SUBSCRIBERS_DEADLINE,
            observed.wait_for(|graph| graph.components.contains_key(&query)),
        )
        .await??;
        self.started(&subscriber.label).await?;
        let mut results = self
            .core
            .subscribe_query_results_by_id(&query)
            .await?
            .stream;
        let path = layout.capture(&subscriber.label);
        let recorded = self.recorded.clone();
        Ok(tokio::spawn(async move {
            while let Some(Ok(result)) = results.next().await {
                let Some(ops) = ops(&result.results)? else {
                    continue;
                };
                record(
                    &path,
                    &Delivered {
                        generation: 0,
                        sequence: result.sequence,
                        ops,
                        process: std::process::id(),
                    },
                    &recorded,
                )?;
            }
            Ok(())
        }))
    }
}

/// Adds one query, its edge from the source and, with `recorded`, its
/// recorder, which announces each envelope on `announce`.
fn branch(
    builder: ComponentBatchBuilder,
    layout: &Layout,
    subscriber: &Subscriber,
    recorded: bool,
    announce: &watch::Sender<()>,
) -> Result<(ComponentBatchBuilder, Arc<QuerySourceProgress>)> {
    let label = subscriber.label.as_str();
    let owner = Arc::new(QuerySourceProgress::new(
        ComponentBatch::GRAPH_ID,
        label_id(label),
    )?);
    let progress = format!("{label}-progress");
    let indexes = format!("{label}-indexes");
    let (capabilities, provider): (_, Arc<dyn IndexProvider>) = match subscriber.kind {
        Kind::Durable => (
            ResourceCapabilities::DURABLE,
            rocks(layout.directory.join("indexes").join(label))?,
        ),
        Kind::Memory => (
            ResourceCapabilities::VOLATILE,
            Arc::new(InMemoryIndexProvider),
        ),
    };
    let builder = offer(
        builder,
        &progress,
        ResourceRole::Checkpoint,
        ResourceHandle::new(
            ResourceRole::Checkpoint,
            Arc::new(QuerySourceProgressResource(owner.clone())),
        )
        .with_capabilities(capabilities),
    )?;
    let builder = offer(
        builder,
        &indexes,
        ResourceRole::IndexBackend,
        QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider),
    )?;
    let factory = query_factory();
    let mut configuration = json!({
        "query": QUERY,
        "stream": format!("{label}/out"),
        "outboxCapacity": 32,
        "recovery": subscriber.recovery,
    });
    if subscriber.kind == Kind::Durable {
        let limits = settings(&layout.database()).transactions;
        configuration["sourceTransactions"] = json!({
            "maxChanges": limits.max_changes,
            "maxBytes": limits.max_bytes,
            "maxDurationMs": limits.max_duration_ms,
        });
    }
    let mut query = factory.specification_from_config(label_id(label), configuration.into())?;
    query.dependencies = BTreeMap::from([
        ("indexes".into(), vec![ResourceId::try_new(indexes)?]),
        ("catalog".into(), vec![ResourceId::try_new("catalog")?]),
        (
            "source_progress".into(),
            vec![ResourceId::try_new(progress)?],
        ),
    ]);
    let pipe = || Box::new(BoundedPipeConfig { capacity: 8 });
    let mut builder = builder
        .component(name(label), query, factory)
        .bind_stream(at(label, "out"), StreamId::try_new(format!("{label}/out"))?)
        .connect(
            EdgeDefinition::new(at("source", "out"), at(label, "in")),
            pipe(),
        );
    if !recorded {
        // A results outlet serves the result subscription that records this
        // query; unlike a reaction, it does not keep the query from being removed.
        let outlet_factory = FactoryRegistry::standard()
            .get(
                &QueryResultsOutletFactory::default()
                    .descriptor()
                    .implementation,
            )
            .context("query results outlet factory")?
            .clone();
        let outlet = format!("{label}-results");
        let specification = ComponentSpecification {
            descriptor: QueryResultsOutlet::new(
                label_id(&outlet),
                QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?,
            )
            .descriptor()
            .clone(),
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: outlet_factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::from([(
                "catalog".into(),
                vec![ResourceId::try_new("catalog")?],
            )]),
        };
        builder = builder
            .component(name(&outlet), specification, outlet_factory)
            .connect(
                EdgeDefinition::new(at(label, "out"), at(&outlet, "in")),
                pipe(),
            );
    } else {
        let capture = format!("{label}-capture");
        let recorder = Recorder {
            descriptor: ComponentDescriptor::try_new(
                label_id(&capture),
                vec![PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            path: layout.capture(label),
            recorded: announce.clone(),
        };
        builder = builder
            .reaction(name(&capture), Box::new(recorder))
            .connect(
                EdgeDefinition::new(at(label, "out"), at(&capture, "in")),
                pipe(),
            );
    }
    Ok((builder, owner))
}

/// The source, its paired provider and `subscribers`, over the layout's
/// database file and RocksDB directories.
async fn build(layout: &Layout, subscribers: &[Subscriber]) -> Result<Graph> {
    let plugins = plugins(layout.dynamic)?;
    let source_factory = plugins
        .source
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS
        })
        .cloned()
        .context("coordinated SQLite source factory")?;
    let bootstrap = plugins
        .bootstrap
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_sqlite::SQLITE_COORDINATED_BOOTSTRAP
        })
        .cloned()
        .context("paired SQLite bootstrap factory")?;
    let mut config = settings(&layout.database());
    config.output = SqliteOutput::Transactions;
    config.replay = Some(SqliteReplayConfig {
        max_transactions: size(JOURNAL),
        max_bytes: size(8 << 20),
        stopped_history_limit_bytes: None,
    });
    let mut builder = offer(
        ComponentBatch::builder(),
        "view",
        ResourceRole::IndexBackend,
        QueryIndexProviderResource::handle(
            ResourceRole::IndexBackend,
            rocks(layout.directory.join("view"))?,
        ),
    )?;
    let catalog = ResourceId::try_new("catalog")?;
    builder = builder
        .declare_resource(ResourceSpecification {
            id: catalog.clone(),
            role: ResourceRole::QueryCatalog,
            ownership: ResourceOwnership::Graph,
            binding: "catalog".into(),
        })?
        .provide_resource(
            catalog,
            ResourceHandle::new(
                ResourceRole::QueryCatalog,
                Arc::new(QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?),
            ),
        )?;
    let mut source =
        source_factory.specification(label_id("source"), flat(&config, Some(layout.port), true))?;
    // The source keeps its port view in RocksDB: after a crash it starts at
    // once from its recorded position.
    source.dependencies =
        BTreeMap::from([("source_progress".into(), vec![ResourceId::try_new("view")?])]);
    let provider = Arc::new(PluginBootstrapNodeFactory::new(bootstrap));
    let provider_specification =
        provider.specification_from_config(label_id("provider"), json!({}).into())?;
    builder = builder
        .component(name("provider"), provider_specification, provider)
        .component(name("source"), source, source_factory)
        .bind_stream(at("source", "out"), StreamId::try_new("sqlite/out")?)
        .connect(
            EdgeDefinition::new(at("provider", "snapshot"), at("source", "bootstrap")),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    let recorded = watch::Sender::new(());
    let mut owners = BTreeMap::new();
    for subscriber in subscribers {
        let (next, owner) = branch(builder, layout, subscriber, true, &recorded)?;
        builder = next;
        owners.insert(subscriber.label.clone(), owner);
    }
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_factory())
        .with_id(INSTANCE)
        .with_components(builder.build()?)
        .build()
        .await?;
    Ok(Graph {
        core,
        owners,
        recorded,
    })
}

async fn finish(graph: Graph, proof: Result<()>) -> Result<()> {
    let stopped = graph.core.shutdown().await.map_err(anyhow::Error::from);
    drop(graph);
    proof?;
    stopped
}

fn layout(directory: &tempfile::TempDir, dynamic: bool) -> Result<Layout> {
    let layout = Layout {
        port: free_port(),
        directory: directory.path().to_path_buf(),
        dynamic,
    };
    rusqlite::Connection::open(layout.database())?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,value TEXT NOT NULL);
         INSERT INTO items VALUES(1,'initial');",
    )?;
    Ok(layout)
}

/// `control` (durable) and `memory` are never touched. `late` (durable)
/// subscribes while transactions commit, then unsubscribes. `left` (durable)
/// stops and returns: the journal no longer holds what it missed once
/// `control` confirmed past it, so it takes a new snapshot, or catches up
/// from the journal if it returns first. `right` (memory) stops and returns
/// with a new snapshot. No query's change changes another's envelopes or
/// reset generation, and the source is never restarted.
async fn independent(dynamic: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let layout = layout(&directory, dynamic)?;
    let mut work = Workload::new();
    let mut graph = build(
        &layout,
        &[
            durable("control"),
            durable("left"),
            memory("memory"),
            memory("right"),
        ],
    )
    .await?;
    let proof = async {
        graph.start().await?;
        graph
            .converge(&["control", "left", "memory", "right"], &work)
            .await?;
        let source = graph.source_activation()?;
        for round in 0..3 {
            work.commit(&layout, &format!("a{round}")).await?;
        }
        graph
            .converge(&["control", "left", "memory", "right"], &work)
            .await?;

        // A late subscriber takes its own snapshot while transactions commit
        // and the source streams.
        let late_started = work.count();
        let late = durable("late");
        let (writes, subscribed) = tokio::join!(
            async {
                for round in 0..4 {
                    work.commit(&layout, &format!("b{round}")).await?;
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                Result::<()>::Ok(())
            },
            graph.subscribe(&layout, &late)
        );
        writes?;
        let late_recorder = subscribed?;
        graph
            .converge(&["control", "left", "memory", "right", "late"], &work)
            .await?;
        anyhow::ensure!(graph.source_activation()? == source, "the source restarted");

        // A stopped subscriber holds back nothing.
        graph.core.stop_query_by_name(&name("left")).await?;
        let left_stopped = work.count();
        for round in 0..3 {
            work.commit(&layout, &format!("c{round}")).await?;
        }
        graph
            .converge(&["control", "memory", "right", "late"], &work)
            .await?;
        expect_windows(
            &graph,
            &layout,
            "left",
            &work,
            std::slice::from_ref(&(0..left_stopped)),
        )
        .await?;
        graph.core.start_query_by_name(&name("left")).await?;
        graph.started("left").await?;
        graph.converge(&["left"], &work).await?;
        work.commit(&layout, "d0").await?;
        graph
            .converge(&["control", "left", "memory", "right", "late"], &work)
            .await?;

        // Unsubscribing releases the late subscriber.
        graph.core.remove_query_by_name(&name("late")).await?;
        let late_ended = work.count();
        tokio::time::timeout(SUBSCRIBERS_DEADLINE, late_recorder)
            .await
            .context("the late subscriber's results did not end with it")???;
        work.commit(&layout, "e0").await?;
        graph
            .converge(&["control", "left", "memory", "right"], &work)
            .await?;

        // A restarted memory subscriber takes a new snapshot.
        graph.core.stop_query_by_name(&name("right")).await?;
        let right_stopped = work.count();
        work.commit(&layout, "f0").await?;
        graph.core.start_query_by_name(&name("right")).await?;
        graph.started("right").await?;
        graph.converge(&["right"], &work).await?;
        work.commit(&layout, "f1").await?;
        graph
            .converge(&["control", "left", "memory", "right"], &work)
            .await?;
        anyhow::ensure!(graph.source_activation()? == source, "the source restarted");

        let all = 0..work.count();
        expect_windows(
            &graph,
            &layout,
            "control",
            &work,
            std::slice::from_ref(&all),
        )
        .await?;
        expect_windows(&graph, &layout, "memory", &work, std::slice::from_ref(&all)).await?;
        expect_return(&graph, &layout, "left", &work, left_stopped, work.count()).await?;
        expect_return(&graph, &layout, "right", &work, right_stopped, work.count()).await?;
        let late_from = expect_suffix(&graph, &layout, "late", &work, late_ended).await?;
        anyhow::ensure!(
            late_from >= late_started,
            "late received transactions committed before it subscribed"
        );
        anyhow::ensure!(graph.reset_generation("control")? == 0, "control was reset");
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, proof).await
}

/// Every subscriber stops while writes continue, so nothing confirms past
/// them and the journal keeps what they missed: each catches up from the
/// journal, separately from the live stream, without a reset.
async fn catch_up(dynamic: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let layout = layout(&directory, dynamic)?;
    let mut work = Workload::new();
    let graph = build(&layout, &[durable("left"), durable("right")]).await?;
    let proof = async {
        graph.start().await?;
        let source = graph.source_activation()?;
        work.commit(&layout, "g0").await?;
        graph.converge(&["left", "right"], &work).await?;
        graph.core.stop_query_by_name(&name("right")).await?;
        graph.core.stop_query_by_name(&name("left")).await?;
        let stopped = work.count();
        for round in 1..5 {
            work.commit(&layout, &format!("g{round}")).await?;
        }
        expect_windows(
            &graph,
            &layout,
            "left",
            &work,
            std::slice::from_ref(&(0..stopped)),
        )
        .await?;
        expect_windows(
            &graph,
            &layout,
            "right",
            &work,
            std::slice::from_ref(&(0..stopped)),
        )
        .await?;
        // Both return together: neither confirms past the other while it
        // is still catching up.
        let control = graph.core.graph_control()?;
        let started = control
            .start_requested(
                control.desired_snapshot().revision,
                GraphSelection::Exact(vec![label_id("left"), label_id("right")]),
            )
            .await?;
        anyhow::ensure!(
            started.summary == OperationSummary::Completed,
            "the subscribers did not return: {started:?}"
        );
        graph.converge(&["left", "right"], &work).await?;
        work.commit(&layout, "g5").await?;
        graph.converge(&["left", "right"], &work).await?;
        let all = 0..work.count();
        for label in ["left", "right"] {
            expect_windows(&graph, &layout, label, &work, std::slice::from_ref(&all)).await?;
            anyhow::ensure!(graph.reset_generation(label)? == 0, "{label} was reset");
        }
        anyhow::ensure!(graph.source_activation()? == source, "the source restarted");
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, proof).await
}

/// History gone: two stopped subscribers return after `control` confirmed
/// more transactions than the journal holds. Only they are affected: `auto`
/// resets and takes a new snapshot, `strict` fails; `control`, `memory` and
/// the source run on.
async fn history_gone(dynamic: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let layout = layout(&directory, dynamic)?;
    let mut work = Workload::new();
    let graph = build(
        &layout,
        &[
            durable("control"),
            durable("auto"),
            strict("strict"),
            memory("memory"),
        ],
    )
    .await?;
    let proof = async {
        graph.start().await?;
        let source = graph.source_activation()?;
        work.commit(&layout, "k0").await?;
        graph
            .converge(&["control", "auto", "strict", "memory"], &work)
            .await?;
        graph.core.stop_query_by_name(&name("auto")).await?;
        graph.core.stop_query_by_name(&name("strict")).await?;
        // More transactions than the journal holds: the source accepts them
        // only because the stopped subscribers hold nothing.
        for round in 1..=JOURNAL + 2 {
            work.commit(&layout, &format!("k{round}")).await?;
            graph.converge(&["control"], &work).await?;
        }
        graph.core.start_query_by_name(&name("auto")).await?;
        graph.started("auto").await?;
        graph.converge(&["auto"], &work).await?;
        anyhow::ensure!(
            graph.reset_generation("auto")? == 1,
            "auto did not reset once"
        );

        let _ = graph.core.start_query_by_name(&name("strict")).await;
        let failed = tokio::time::timeout(SUBSCRIBERS_DEADLINE, async {
            loop {
                if graph.core.get_query_status_by_name(&name("strict")).await?
                    == drasi_lib::ComponentStatus::Error
                {
                    return Result::<()>::Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        anyhow::ensure!(
            matches!(failed, Ok(Ok(()))),
            "strict did not fail: {failed:?}"
        );
        anyhow::ensure!(graph.reset_generation("strict")? == 0, "strict was reset");

        work.commit(&layout, "k-last").await?;
        graph
            .converge(&["control", "auto", "memory"], &work)
            .await?;
        let all = 0..work.count();
        expect_windows(
            &graph,
            &layout,
            "control",
            &work,
            std::slice::from_ref(&all),
        )
        .await?;
        expect_windows(&graph, &layout, "memory", &work, std::slice::from_ref(&all)).await?;
        anyhow::ensure!(graph.reset_generation("control")? == 0, "control was reset");
        anyhow::ensure!(graph.source_activation()? == source, "the source restarted");
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, proof).await
}

fn crash_subscribers() -> [Subscriber; 3] {
    [durable("control"), durable("left"), durable("right")]
}

/// The crash child: `control`, `left` and `right` run; `right` stops after
/// one transaction, `left` after three, and the process exits with
/// `control` two transactions further.
async fn crash_child(layout: Layout) -> Result<()> {
    let graph = build(&layout, &crash_subscribers()).await?;
    graph.start().await?;
    let mut work = Workload::new();
    work.commit(&layout, "m0").await?;
    graph.converge(&["control", "left", "right"], &work).await?;
    graph.core.stop_query_by_name(&name("right")).await?;
    for round in 1..3 {
        work.commit(&layout, &format!("m{round}")).await?;
    }
    graph.converge(&["control", "left"], &work).await?;
    graph.core.stop_query_by_name(&name("left")).await?;
    for round in 3..5 {
        work.commit(&layout, &format!("m{round}")).await?;
    }
    graph.converge(&["control"], &work).await?;
    // Each query's last envelope is in its recorder's pipe until recorded,
    // and an envelope in a pipe does not survive the exit.
    for (label, last) in [("control", 4), ("left", 2), ("right", 0)] {
        recorded(&graph.recorded, &layout, label, &work, last).await?;
    }
    // Exit without shutdown, with the queries at three positions.
    std::process::exit(CRASH_EXIT)
}

/// After the crash the source starts at once from its recorded view.
/// `control` delivers every transaction exactly once; `left` and `right`
/// return at their own positions, which the journal no longer holds once
/// `control` confirmed past them, so each takes its own new snapshot; no
/// query's recovery changes another's envelopes.
async fn crash(dynamic: bool) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let layout = layout(&directory, dynamic)?;
    let child = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "components::coordinated::subscribers::sqlite_subscribers_crash_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CRASH_CASE, serde_json::to_string(&layout)?)
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    anyhow::ensure!(
        child.status.code() == Some(CRASH_EXIT),
        "the crash child ended with {}:\n{}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let mut work = Workload::new();
    for round in 0..5 {
        work.plan(&format!("m{round}"));
    }
    let graph = build(&layout, &crash_subscribers()).await?;
    let proof = async {
        graph.start().await?;
        let source = graph.source_activation()?;
        graph.converge(&["control", "left", "right"], &work).await?;
        work.commit(&layout, "n0").await?;
        graph.converge(&["control", "left", "right"], &work).await?;
        let all = 0..work.count();
        expect_windows(
            &graph,
            &layout,
            "control",
            &work,
            std::slice::from_ref(&all),
        )
        .await?;
        expect_return(&graph, &layout, "left", &work, 3, work.count()).await?;
        expect_return(&graph, &layout, "right", &work, 1, work.count()).await?;
        anyhow::ensure!(graph.reset_generation("control")? == 0, "control was reset");
        anyhow::ensure!(graph.source_activation()? == source, "the source restarted");
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, proof).await
}

#[tokio::test(flavor = "current_thread")]
async fn sqlite_subscribers_are_independent_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        independent(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_subscribers_are_independent_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        independent(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_stopped_subscribers_catch_up_from_the_journal_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        catch_up(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_subscriber_whose_history_is_gone_resets_or_fails_alone_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        history_gone(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_subscribers_recover_at_their_own_positions_after_a_crash_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        crash(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

/// The crash child of the test above; it runs only when that test starts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "the crash child of sqlite_subscribers_recover_at_their_own_positions_after_a_crash"]
async fn sqlite_subscribers_crash_child() -> Result<()> {
    let Ok(case) = std::env::var(CRASH_CASE) else {
        return Ok(());
    };
    crash_child(serde_json::from_str(&case)?).await
}
