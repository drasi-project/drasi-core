// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One MySQL `transactions` source (`startFrom: snapshot`) serving several
//! queries in one DrasiLib graph, with the paired coordinated provider on
//! the source's bootstrap input and the source's port view kept in RocksDB.
//!
//! Every query runs the same Cypher over `items`, so each result envelope
//! is the effect of one upstream transaction. The workload is modelled:
//! each committed transaction has its expected result operations, and each
//! query's delivered envelopes (appended to a file before they are
//! acknowledged) must be exactly the transactions of the windows in which it
//! ran, in commit order, once each. Subscribing, unsubscribing, stopping,
//! restarting and crashing one query must never change another query's
//! envelopes, its reset generation, or the source's binlog dump thread.

use super::*;
use drasi_contracts::graph::exchange::ResultDiff;
use drasi_host_sdk::plugins::PluginBootstrapNodeFactory;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use shared_tests::databases::MYSQL_PASSWORD;
use std::{collections::BTreeMap, io::Write};
use tokio::sync::watch;

const DEADLINE: Duration = Duration::from_secs(60);
const CRASH_CASE: &str = "DRASI_MYSQL_SUBSCRIBERS_CASE";
const CRASH_EXIT: i32 = 73;
const QUERY: &str = "MATCH (n:items) RETURN n.id AS id, n.value AS value";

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
        recovery: "strict".into(),
        ..durable(label)
    }
}

/// The database and the directories one graph uses, shared with the crash
/// child as JSON in [`CRASH_CASE`].
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Layout {
    container: String,
    port: u16,
    directory: PathBuf,
    dynamic: bool,
}

impl Layout {
    fn capture(&self, label: &str) -> PathBuf {
        self.directory.join(format!("{label}.jsonl"))
    }
}

async fn sql(container: &str, statement: &str) -> Result<String> {
    let password = format!("-p{MYSQL_PASSWORD}");
    let output = tokio::process::Command::new("podman")
        .args([
            "exec",
            container,
            "mysql",
            "-uroot",
            &password,
            "--batch",
            "--skip-column-names",
            "test",
            "-e",
            statement,
        ])
        .kill_on_drop(true)
        .output()
        .await?;
    anyhow::ensure!(
        output.status.success(),
        "MySQL fixture SQL: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// The source's binlog dump threads; a restarted source gets a new one.
async fn dump_threads(container: &str) -> Result<Vec<String>> {
    Ok(sql(
        container,
        "SELECT ID FROM information_schema.PROCESSLIST WHERE COMMAND LIKE 'Binlog Dump%' ORDER BY ID",
    )
    .await?
    .lines()
    .map(str::to_owned)
    .collect())
}

/// Waits until the source's only dump thread is `expected`: neither
/// restarted nor accompanied by a catch-up reader that outlived its session.
async fn same_dump_thread(container: &str, expected: &[String]) -> Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let found = dump_threads(container).await?;
        if found == expected {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "binlog dump threads {found:?}, expected only the source's {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------------------
// The modelled workload
// ---------------------------------------------------------------------------

/// One result operation: `added`, `updated` or `deleted`, the row's `id`,
/// and its value after the change (none for a deletion).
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
    /// updates the oldest other row, and every third round deletes the
    /// newest older row. Returns its SQL.
    fn plan(&mut self, tag: &str) -> String {
        let inserted = self.next;
        self.next += 1;
        let mut statements = vec![format!("INSERT INTO items VALUES({inserted},'{tag}')")];
        let mut ops = vec![Op {
            kind: "added".into(),
            id: inserted,
            value: Some(tag.into()),
        }];
        let existing: Vec<i64> = self.rows.keys().copied().collect();
        if let Some(updated) = existing.first().copied() {
            statements.push(format!("UPDATE items SET value='{tag}' WHERE id={updated}"));
            ops.push(Op {
                kind: "updated".into(),
                id: updated,
                value: Some(tag.into()),
            });
            self.rows.insert(updated, tag.into());
        }
        if self.transactions.len() % 3 == 2 && existing.len() > 1 {
            let deleted = *existing.last().expect("an older row");
            statements.push(format!("DELETE FROM items WHERE id={deleted}"));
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
        format!("BEGIN; {}; COMMIT;", statements.join("; "))
    }

    /// Commits one planned transaction.
    async fn commit(&mut self, container: &str, tag: &str) -> Result<()> {
        let statement = self.plan(tag);
        sql(container, &statement).await?;
        Ok(())
    }

    fn count(&self) -> usize {
        self.transactions.len()
    }
}

// ---------------------------------------------------------------------------
// Delivered envelopes
// ---------------------------------------------------------------------------

/// One delivered result envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Delivered {
    /// The query's output generation: a memory query starts a new one when
    /// it restarts.
    #[serde(default)]
    generation: u64,
    sequence: u64,
    ops: Vec<Op>,
    /// The process that delivered it: the crash child or the test.
    #[serde(default)]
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

#[async_trait]
impl Component for Recorder {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

fn op(kind: &str, record: &Record, deleted: bool) -> Result<Op> {
    let row = QueryChangeCodec::row_values_to_json(&QueryChangeCodec::decode_row(record)?.values);
    Ok(Op {
        kind: kind.into(),
        id: row["id"].as_i64().context("row id")?,
        value: (!deleted)
            .then(|| row["value"].as_str().map(str::to_owned))
            .flatten(),
    })
}

#[async_trait]
impl EnvelopeReaction for Recorder {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        let envelope = &input.envelope;
        if QueryChangeCodec::is_snapshot(envelope) || QueryChangeCodec::is_progress_only(envelope) {
            return Ok(());
        }
        let mut ops = envelope
            .changes()
            .operations()
            .iter()
            .map(|operation| match operation {
                ChangeOperation::Added { after, .. } => op("added", after, false),
                ChangeOperation::Updated { after, .. } => op("updated", after, false),
                ChangeOperation::Deleted { before, .. } => {
                    op("deleted", before.as_ref().context("deleted row")?, true)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        ops.sort();
        record(
            &self.path,
            &Delivered {
                // The query's own result sequence: a result redelivered after
                // a crash keeps it, under a new emission number.
                generation: QueryChangeCodec::query_generation(envelope)?,
                sequence: QueryChangeCodec::query_sequence(envelope)?,
                ops,
                process: std::process::id(),
            },
            &self.recorded,
        )
    }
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
                "{label}: two different envelopes share sequence {at:?}"
            );
            continue;
        }
        anyhow::ensure!(at > last, "{label}: sequence {at:?} after {last:?}");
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
    let found = tokio::time::timeout(DEADLINE, async {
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

/// The query received a contiguous run of transactions ending at `end`,
/// starting where its snapshot handed over. Returns the start.
async fn expect_suffix(
    graph: &Graph,
    layout: &Layout,
    label: &str,
    work: &Workload,
    end: usize,
) -> Result<usize> {
    if let Some(last) = end.checked_sub(1) {
        recorded(&graph.recorded, layout, label, work, last).await?;
    }
    let found = delivered(layout, label)?;
    let start = end
        .checked_sub(found.len())
        .with_context(|| format!("{label} received more envelopes than transactions"))?;
    anyhow::ensure!(
        !found.is_empty() && found == work.transactions[start..end],
        "{label} did not receive one contiguous run of transactions ending at {end}:\n{found:?}"
    );
    Ok(start)
}

// ---------------------------------------------------------------------------
// The graph
// ---------------------------------------------------------------------------

/// The source's settings. Explicit table keys take the coordinated snapshot
/// and the catch-up through the configured-key path.
fn source_settings(port: u16) -> Value {
    json!({
        "host":"127.0.0.1","port":port,"database":"test","user":"root","password":MYSQL_PASSWORD,
        "sslMode":"disable","serverId":813,"heartbeatIntervalMs":100,
        "tables":["items"],"tableKeys":[{"table":"items","keyColumns":["id"]}],
        "startFrom":"snapshot","snapshotLockTimeoutMs":5000,
        "retention":"untilProcessed","maxTransactionChanges":64,"maxTransactionBytes":1048576,
        "maxTransactionDurationMs":10000,"maxProtocolBytes":1048576,"ioTimeoutMs":10000
    })
}

fn rocks(path: PathBuf) -> Result<Arc<dyn IndexProvider>> {
    Ok(Arc::new(drasi_index_rocksdb::testing::provider(path)))
}

fn provide(
    builder: ComponentBatchBuilder,
    name: &str,
    role: ResourceRole,
    ownership: ResourceOwnership,
    handle: ResourceHandle,
) -> Result<ComponentBatchBuilder> {
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: resource(name),
            role,
            ownership,
            binding: name.into(),
        })?
        .provide_resource(resource(name), handle)?)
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
            let converged = tokio::time::timeout(DEADLINE, async {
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

    async fn start(&self) -> Result<()> {
        let inspector = self.core.inspect_graph()?;
        tokio::time::timeout(DEADLINE, self.core.start())
            .await
            .with_context(|| {
                format!(
                    "MySQL subscriber graph did not start: {:?}",
                    inspector.snapshot().observed
                )
            })??;
        Ok(())
    }

    async fn started(&self, label: &str) -> Result<()> {
        let handle = self.core.component_by_id(&id(label))?;
        tokio::time::timeout(DEADLINE, handle.wait_started())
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
        let query = id(&subscriber.label);
        tokio::time::timeout(
            DEADLINE,
            observed.wait_for(|graph| graph.components.contains_key(&query)),
        )
        .await??;
        self.started(&subscriber.label).await?;
        let mut results = self
            .core
            .subscribe_query_results_by_name(&name(&subscriber.label))
            .await?
            .stream;
        let path = layout.capture(&subscriber.label);
        let recorded = self.recorded.clone();
        Ok(tokio::spawn(async move {
            while let Some(Ok(result)) = results.next().await {
                let mut ops = Vec::new();
                for diff in &result.results {
                    let (kind, row, deleted) = match diff {
                        ResultDiff::Add { data, .. } => ("added", data, false),
                        ResultDiff::Update { after, .. } => ("updated", after, false),
                        ResultDiff::Delete { data, .. } => ("deleted", data, true),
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
                if ops.is_empty() {
                    continue;
                }
                ops.sort();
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
        id(label),
    )?);
    let progress = format!("{label}-progress");
    let (indexes, capabilities) = match subscriber.kind {
        Kind::Durable => ("indexes", ResourceCapabilities::DURABLE),
        Kind::Memory => ("memory", ResourceCapabilities::VOLATILE),
    };
    let builder = provide(
        builder,
        &progress,
        ResourceRole::Checkpoint,
        ResourceOwnership::Borrowed,
        ResourceHandle::new(
            ResourceRole::Checkpoint,
            Arc::new(QuerySourceProgressResource(owner.clone())),
        )
        .with_capabilities(capabilities),
    )?;
    let factory = query_factory();
    let mut configuration = json!({
        "query": QUERY,
        "stream": output_stream(label).as_str(),
        "outboxCapacity": 32,
        "recovery": subscriber.recovery,
    });
    if subscriber.kind == Kind::Durable {
        configuration["sourceTransactions"] =
            json!({"maxChanges": 64, "maxBytes": 1048576, "maxDurationMs": 10000});
    }
    let mut query = factory.specification_from_config(id(label), configuration.into())?;
    query.dependencies = BTreeMap::from([
        ("indexes".into(), vec![resource(indexes)]),
        ("catalog".into(), vec![resource("catalog")]),
        ("source_progress".into(), vec![resource(&progress)]),
    ]);
    let capture = format!("{label}-capture");
    let recorder = Recorder {
        descriptor: ComponentDescriptor::try_new(
            id(&capture),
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
    let pipe = || Box::new(BoundedPipeConfig { capacity: 8 });
    let mut builder = builder
        .component(name(label), query, factory)
        .bind_stream(endpoint(label, "out"), output_stream(label))
        .connect(
            EdgeDefinition::new(endpoint("source", "out"), endpoint(label, "in")),
            pipe(),
        );
    if recorded {
        builder = builder
            .reaction(name(&capture), Box::new(recorder))
            .connect(
                EdgeDefinition::new(endpoint(label, "out"), endpoint(&capture, "in")),
                pipe(),
            );
    } else {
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
                id(&outlet),
                QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?,
            )
            .descriptor()
            .clone(),
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: outlet_factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::from([("catalog".into(), vec![resource("catalog")])]),
        };
        builder = builder
            .component(name(&outlet), specification, outlet_factory)
            .connect(
                EdgeDefinition::new(endpoint(label, "out"), endpoint(&outlet, "in")),
                pipe(),
            );
    }
    Ok((builder, owner))
}

/// The source, its paired provider and `subscribers`, over the layout's
/// RocksDB directories.
async fn build(layout: &Layout, subscribers: &[Subscriber]) -> Result<Graph> {
    build_at(layout, subscribers, None).await
}

/// As [`build`]; with `position`, the source starts from that binlog file
/// and offset (`startFrom: position`) instead of a coordinated snapshot.
async fn build_at(
    layout: &Layout,
    subscribers: &[Subscriber],
    position: Option<(String, u64)>,
) -> Result<Graph> {
    let plugins = libraries(layout.dynamic)?;
    let source_factory = plugins[0]
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_source_mysql::MYSQL_TRANSACTIONS
        })
        .cloned()
        .context("transaction source")?;
    let bootstrap = plugins[1]
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_mysql::MYSQL_COORDINATED_BOOTSTRAP
        })
        .cloned()
        .context("coordinated bootstrap")?;
    let mut settings = source_settings(layout.port);
    if let Some((file, offset)) = position {
        settings["startFrom"] = json!("position");
        settings["startBinlogFile"] = json!(file);
        settings["startBinlogPosition"] = json!(offset);
    }
    let mut builder = provide(
        ComponentBatch::builder(),
        "settings",
        ResourceRole::SecretStore,
        ResourceOwnership::Borrowed,
        ResourceHandle::new(
            ResourceRole::SecretStore,
            Arc::new(ConfigurationResolverResource(Arc::new(Settings {
                source: settings.clone(),
                reaction: json!({}),
            }))),
        ),
    )?;
    for (name, handle) in [
        ("indexes", rocks(layout.directory.join("indexes"))?),
        ("view", rocks(layout.directory.join("view"))?),
        ("memory", Arc::new(InMemoryIndexProvider) as Arc<_>),
    ] {
        builder = provide(
            builder,
            name,
            ResourceRole::IndexBackend,
            ResourceOwnership::Borrowed,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, handle),
        )?;
    }
    builder = provide(
        builder,
        "catalog",
        ResourceRole::QueryCatalog,
        ResourceOwnership::Graph,
        ResourceHandle::new(
            ResourceRole::QueryCatalog,
            Arc::new(QueryResultsCatalog::new(ComponentBatch::GRAPH_ID)?),
        ),
    )?;
    let mut source = source_specification(&source_factory, &settings, json!({"stream":"changes"}))?;
    // The source keeps its port view in RocksDB: after a crash it starts at
    // once from its recorded position.
    source.dependencies = BTreeMap::from([("source_progress".into(), vec![resource("view")])]);
    let provider = Arc::new(PluginBootstrapNodeFactory::new(bootstrap));
    let provider_specification =
        provider.specification_from_config(id("provider"), json!({}).into())?;
    builder = builder
        .component(name("provider"), provider_specification, provider)
        .component(name("source"), source, source_factory)
        .bind_stream(endpoint("source", "out"), stream("changes"))
        .connect(
            EdgeDefinition::new(
                endpoint("provider", "snapshot"),
                endpoint("source", "bootstrap"),
            ),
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

async fn finish(graph: Graph, database: &mut Database, proof: Result<()>) -> Result<()> {
    let stopped = graph.core.shutdown().await.map_err(anyhow::Error::from);
    drop(graph);
    let sessions = database
        .expect_count(
            "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='root' AND ID<>CONNECTION_ID()",
            "0",
        )
        .await;
    let removed = database.cleanup();
    combine("MySQL subscribers", [proof, stopped, sessions, removed])
}

fn layout(database: &Database, directory: &tempfile::TempDir, dynamic: bool) -> Layout {
    Layout {
        container: database.container.clone(),
        port: database.port,
        directory: directory.path().to_path_buf(),
        dynamic,
    }
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

/// `control` is never touched. `left` (durable) stops and returns, caught
/// up by a second binlog reader. `late` (durable) subscribes while
/// transactions commit, then unsubscribes. `memory` restarts and takes a new
/// snapshot. No query's change changes another's envelopes, and the source
/// keeps its binlog dump thread throughout.
async fn independent(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    let directory = tempfile::tempdir()?;
    let layout = layout(&database, &directory, dynamic);
    let container = layout.container.clone();
    let mut work = Workload::new();
    let mut graph = build(
        &layout,
        &[durable("control"), durable("left"), memory("memory")],
    )
    .await?;
    let proof = async {
        graph.start().await?;
        graph
            .converge(&["control", "left", "memory"], &work)
            .await?;
        let source = dump_threads(&container).await?;
        anyhow::ensure!(source.len() == 1, "one source dump thread: {source:?}");

        for round in 0..3 {
            work.commit(&container, &format!("a{round}")).await?;
        }
        graph
            .converge(&["control", "left", "memory"], &work)
            .await?;

        // A late subscriber takes its own snapshot while transactions
        // commit and the source streams.
        let late_started = work.count();
        let late = durable("late");
        let (writes, subscribed) = tokio::join!(
            async {
                for round in 0..4 {
                    work.commit(&container, &format!("b{round}")).await?;
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                Result::<()>::Ok(())
            },
            graph.subscribe(&layout, &late)
        );
        writes?;
        let late_recorder = subscribed?;
        graph
            .converge(&["control", "left", "memory", "late"], &work)
            .await?;
        same_dump_thread(&container, &source).await?;

        // A stopped subscriber holds back nothing.
        graph.core.stop_query_by_name(&name("left")).await?;
        let left_stopped = work.count();
        for round in 0..3 {
            work.commit(&container, &format!("c{round}")).await?;
        }
        graph
            .converge(&["control", "memory", "late"], &work)
            .await?;
        expect_windows(
            &graph,
            &layout,
            "left",
            &work,
            std::slice::from_ref(&(0..left_stopped)),
        )
        .await?;

        // It returns behind the source and catches up from its own
        // position.
        graph.core.start_query_by_name(&name("left")).await?;
        graph.started("left").await?;
        graph.converge(&["left"], &work).await?;
        work.commit(&container, "d0").await?;
        graph
            .converge(&["control", "left", "memory", "late"], &work)
            .await?;
        same_dump_thread(&container, &source).await?;

        // Unsubscribing releases the late subscriber.
        graph.core.remove_query_by_name(&name("late")).await?;
        let late_ended = work.count();
        tokio::time::timeout(DEADLINE, late_recorder)
            .await
            .context("the late subscriber's results did not end with it")???;
        work.commit(&container, "e0").await?;
        graph
            .converge(&["control", "left", "memory"], &work)
            .await?;

        // A restarted memory subscriber takes a new snapshot.
        graph.core.stop_query_by_name(&name("memory")).await?;
        let memory_stopped = work.count();
        work.commit(&container, "f0").await?;
        graph.core.start_query_by_name(&name("memory")).await?;
        graph.started("memory").await?;
        graph.converge(&["memory"], &work).await?;
        let memory_started = work.count();
        work.commit(&container, "f1").await?;
        graph
            .converge(&["control", "left", "memory"], &work)
            .await?;
        same_dump_thread(&container, &source).await?;

        let all = 0..work.count();
        expect_windows(
            &graph,
            &layout,
            "control",
            &work,
            std::slice::from_ref(&all),
        )
        .await?;
        expect_windows(&graph, &layout, "left", &work, std::slice::from_ref(&all)).await?;
        expect_windows(
            &graph,
            &layout,
            "memory",
            &work,
            &[0..memory_stopped, memory_started..work.count()],
        )
        .await?;
        let late_from = expect_suffix(&graph, &layout, "late", &work, late_ended).await?;
        anyhow::ensure!(
            late_from >= late_started,
            "late received transactions committed before it subscribed"
        );
        for label in ["control", "left"] {
            anyhow::ensure!(graph.reset_generation(label)? == 0, "{label} was reset");
        }
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

/// The crash child: `control`, `left` and `right` run; `right` stops right
/// after its snapshot, `left` after two transactions, and the process exits
/// with `control` two transactions further.
async fn crash_child(layout: Layout) -> Result<()> {
    let graph = build(&layout, &crash_subscribers()).await?;
    graph.start().await?;
    let mut work = Workload::new();
    graph.converge(&["control", "left", "right"], &work).await?;
    graph.core.stop_query_by_name(&name("right")).await?;
    for round in 0..2 {
        work.commit(&layout.container, &format!("g{round}")).await?;
    }
    graph.converge(&["control", "left"], &work).await?;
    graph.core.stop_query_by_name(&name("left")).await?;
    for round in 2..4 {
        work.commit(&layout.container, &format!("g{round}")).await?;
    }
    graph.converge(&["control"], &work).await?;
    // Each query's last envelope is in its recorder's pipe until recorded,
    // and an envelope in a pipe does not survive the exit.
    for (label, last) in [("control", 3), ("left", 1)] {
        recorded(&graph.recorded, &layout, label, &work, last).await?;
    }
    // Exit without shutdown, with the queries at three positions.
    crash_exit(CRASH_EXIT)
}

/// Ends the crash child at once, as a crash would: no exit handler or
/// destructor runs, so none waits for the graph's running workers.
fn crash_exit(code: i32) -> ! {
    // SAFETY: `_exit` takes no pointers and does not return.
    unsafe { libc::_exit(code) }
}

fn crash_subscribers() -> [Subscriber; 3] {
    [durable("control"), durable("left"), durable("right")]
}

/// After the crash the source starts from its recorded view; `left` and
/// `right` catch up from their own positions (a transaction and a snapshot
/// boundary) through second binlog readers, and every query delivers each
/// transaction exactly once.
async fn crash(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    let directory = tempfile::tempdir()?;
    let layout = layout(&database, &directory, dynamic);
    // The child writes its output to a file, so that a hung child's output
    // is reported too.
    let log = directory.path().join("child.log");
    let output = std::fs::File::create(&log)?;
    let mut child = tokio::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "subscribers::mysql_subscribers_crash_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CRASH_CASE, serde_json::to_string(&layout)?)
        .stdout(output.try_clone()?)
        .stderr(output)
        .kill_on_drop(true)
        .spawn()?;
    let ended = tokio::time::timeout(Duration::from_secs(240), child.wait()).await;
    let output = || std::fs::read_to_string(&log).unwrap_or_default();
    let status =
        ended.with_context(|| format!("the crash child did not exit:\n{}", output()))??;
    anyhow::ensure!(
        status.code() == Some(CRASH_EXIT),
        "the crash child ended with {status}:\n{}",
        output()
    );
    let mut work = Workload::new();
    for round in 0..4 {
        work.plan(&format!("g{round}"));
    }
    work.commit(&layout.container, "h0").await?;
    let graph = build(&layout, &crash_subscribers()).await?;
    let proof = async {
        graph.start().await?;
        graph.converge(&["control", "left", "right"], &work).await?;
        let source = dump_threads(&layout.container).await?;
        anyhow::ensure!(source.len() == 1, "one source dump thread: {source:?}");
        work.commit(&layout.container, "h1").await?;
        graph.converge(&["control", "left", "right"], &work).await?;
        let all = 0..work.count();
        for label in ["control", "left", "right"] {
            expect_windows(&graph, &layout, label, &work, std::slice::from_ref(&all)).await?;
            anyhow::ensure!(graph.reset_generation(label)? == 0, "{label} was reset");
        }
        same_dump_thread(&layout.container, &source).await?;
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

/// History gone: two stopped subscribers return after the binlog that holds
/// their positions is purged. Only they are affected: `auto` resets and
/// takes a new snapshot, `strict` fails; `control` and the source run on.
async fn history_gone(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    let directory = tempfile::tempdir()?;
    let layout = layout(&database, &directory, dynamic);
    let container = layout.container.clone();
    let mut work = Workload::new();
    let graph = build(
        &layout,
        &[durable("control"), durable("auto"), strict("strict")],
    )
    .await?;
    let proof = async {
        graph.start().await?;
        graph
            .converge(&["control", "auto", "strict"], &work)
            .await?;
        let source = dump_threads(&container).await?;
        work.commit(&container, "k0").await?;
        graph
            .converge(&["control", "auto", "strict"], &work)
            .await?;
        graph.core.stop_query_by_name(&name("auto")).await?;
        graph.core.stop_query_by_name(&name("strict")).await?;
        work.commit(&container, "k1").await?;
        graph.converge(&["control"], &work).await?;
        sql(&container, "FLUSH BINARY LOGS").await?;
        work.commit(&container, "k2").await?;
        graph.converge(&["control"], &work).await?;
        let latest = sql(&container, "SHOW BINARY LOGS")
            .await?
            .lines()
            .last()
            .and_then(|line| line.split('\t').next())
            .context("latest binlog")?
            .to_owned();
        sql(&container, &format!("PURGE BINARY LOGS TO '{latest}'")).await?;

        graph.core.start_query_by_name(&name("auto")).await?;
        graph.started("auto").await?;
        graph.converge(&["auto"], &work).await?;
        anyhow::ensure!(
            graph.reset_generation("auto")? == 1,
            "auto did not reset once"
        );

        let _ = graph.core.start_query_by_name(&name("strict")).await;
        let failed = tokio::time::timeout(DEADLINE, async {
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

        work.commit(&container, "k3").await?;
        graph.converge(&["control", "auto"], &work).await?;
        expect_windows(
            &graph,
            &layout,
            "control",
            &work,
            std::slice::from_ref(&(0..work.count())),
        )
        .await?;
        anyhow::ensure!(graph.reset_generation("control")? == 0, "control was reset");
        same_dump_thread(&container, &source).await?;
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

/// A source started from a binlog position serves several subscribers
/// through its paired provider: a new subscriber takes no snapshot and
/// starts with the live stream; a durable one that returns behind the source
/// is caught up through a second binlog reader from the cursor it saved,
/// exactly once, while its sibling and the source's dump thread are
/// untouched.
async fn position_catch_up(dynamic: bool) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    let directory = tempfile::tempdir()?;
    let layout = layout(&database, &directory, dynamic);
    let container = layout.container.clone();
    sql(&container, "DELETE FROM items").await?;
    let mut work = Workload::new();
    work.rows.clear();
    let status = sql(&container, "SHOW BINARY LOG STATUS").await?;
    let mut fields = status.split('\t');
    let file = fields.next().context("binlog file")?.to_owned();
    let offset: u64 = fields.next().context("binlog offset")?.trim().parse()?;
    let graph = build_at(
        &layout,
        &[durable("control"), strict("left")],
        Some((file, offset)),
    )
    .await?;
    let proof = async {
        graph.start().await?;
        let source = dump_threads(&container).await?;
        work.commit(&container, "p0").await?;
        work.commit(&container, "p1").await?;
        graph.converge(&["control", "left"], &work).await?;
        graph.core.stop_query_by_name(&name("left")).await?;
        work.commit(&container, "p2").await?;
        work.commit(&container, "p3").await?;
        graph.converge(&["control"], &work).await?;
        graph.core.start_query_by_name(&name("left")).await?;
        graph.started("left").await?;
        graph.converge(&["left"], &work).await?;
        work.commit(&container, "p4").await?;
        graph.converge(&["control", "left"], &work).await?;
        for label in ["control", "left"] {
            expect_windows(
                &graph,
                &layout,
                label,
                &work,
                std::slice::from_ref(&(0..work.count())),
            )
            .await?;
            anyhow::ensure!(graph.reset_generation(label)? == 0, "{label} was reset");
        }
        same_dump_thread(&container, &source).await?;
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_position_subscribers_catch_up_through_a_second_reader_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        position_catch_up(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

/// A sole subscriber's history is gone when the instance starts again: the
/// binlog holding the source's recorded position and the subscriber's
/// saved one is purged while the instance is down. The start never hangs:
/// the source starts without a retained boundary and waits. An AutoReset
/// subscriber resets at once and takes a new snapshot, from which the
/// source streams; a Strict one fails, alone, and the source stays up.
async fn sole_history_gone(dynamic: bool, subscriber: Subscriber) -> Result<()> {
    let mut database = Database::new().await?;
    database.initialize().await?;
    let directory = tempfile::tempdir()?;
    let layout = layout(&database, &directory, dynamic);
    let container = layout.container.clone();
    let label = subscriber.label.clone();
    let auto = subscriber.recovery == "autoReset";
    let mut work = Workload::new();
    let graph = build(&layout, std::slice::from_ref(&subscriber)).await?;
    let proof = async {
        graph.start().await?;
        graph.converge(&[&label], &work).await?;
        work.commit(&container, "k0").await?;
        graph.converge(&[&label], &work).await?;
        Result::<()>::Ok(())
    }
    .await;
    let stopped = graph.core.shutdown().await.map_err(anyhow::Error::from);
    drop(graph);
    combine("MySQL sole subscriber before the purge", [proof, stopped])?;
    sql(&container, "FLUSH BINARY LOGS").await?;
    work.commit(&container, "k1").await?;
    sql(&container, "FLUSH BINARY LOGS").await?;
    let latest = sql(&container, "SHOW BINARY LOGS")
        .await?
        .lines()
        .last()
        .and_then(|line| line.split('\t').next())
        .context("latest binlog")?
        .to_owned();
    sql(&container, &format!("PURGE BINARY LOGS TO '{latest}'")).await?;

    let graph = build(&layout, std::slice::from_ref(&subscriber)).await?;
    let proof = async {
        let started = std::time::Instant::now();
        let inspector = graph.core.inspect_graph()?;
        let start = tokio::time::timeout(Duration::from_secs(30), graph.core.start())
            .await
            .with_context(|| {
                format!(
                    "the instance start hung: {:?}",
                    inspector.snapshot().observed
                )
            })?;
        if auto {
            start?;
            graph.converge(&[&label], &work).await?;
            anyhow::ensure!(
                graph.reset_generation(&label)? == 1,
                "{label} did not reset once"
            );
            // The source streams from the subscriber's new boundary.
            work.commit(&container, "k2").await?;
            graph.converge(&[&label], &work).await?;
        } else {
            let failed = tokio::time::timeout(DEADLINE, async {
                loop {
                    if graph.core.get_query_status_by_name(&name(&label)).await?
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
                "{label} did not fail: {failed:?}"
            );
            anyhow::ensure!(graph.reset_generation(&label)? == 0, "{label} was reset");
        }
        let source = graph.core.component_by_id(&id("source"))?.observed()?;
        anyhow::ensure!(source.failure.is_none(), "the source failed: {source:?}");
        log::info!(
            "{label}: the start returned and settled in {:?}",
            started.elapsed()
        );
        Result::<()>::Ok(())
    }
    .await;
    finish(graph, &mut database, proof).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_sole_subscriber_whose_history_is_gone_never_hangs_the_start_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        for subscriber in [durable("auto"), strict("strict")] {
            sole_history_gone(dynamic, subscriber)
                .await
                .with_context(|| format!("dynamic={dynamic}"))?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_subscribers_are_independent_current_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        independent(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_subscribers_are_independent_multi_thread_static_and_dynamic() -> Result<()> {
    for dynamic in [false, true] {
        independent(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_subscribers_recover_at_their_own_positions_after_a_crash_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        crash(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "process-exit child launched by the subscriber crash test"]
async fn mysql_subscribers_crash_child() -> Result<()> {
    let Some(case) = std::env::var_os(CRASH_CASE) else {
        return Ok(());
    };
    let failed = match serde_json::from_str(case.to_str().context("case encoding")?) {
        Ok(layout) => crash_child(layout).await,
        Err(error) => Err(error.into()),
    };
    // A failed child reports and exits too: ending the test would drop the
    // runtime, which waits for the workers of a graph never shut down.
    eprintln!("the crash child failed: {failed:?}");
    crash_exit(1)
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires Podman and three rebuilt MySQL libraries"]
async fn mysql_subscriber_whose_history_is_gone_resets_or_fails_alone_static_and_dynamic(
) -> Result<()> {
    for dynamic in [false, true] {
        history_gone(dynamic)
            .await
            .with_context(|| format!("dynamic={dynamic}"))?;
    }
    Ok(())
}
