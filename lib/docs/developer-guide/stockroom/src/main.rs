// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stockroom: save changes to inventory.json to update a continuous query.
//! Run `cargo run --locked -- help` for the book's runnable lessons.

#![allow(clippy::print_stdout)]

use anyhow::{ensure, Context};
use async_trait::async_trait;
use drasi_core::{
    graph::InMemoryStateStore,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{definition::GraphDefinition, graph::*, management::Request, DrasiLib};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncWriteExt,
    sync::{broadcast, watch},
};

mod cli;
#[cfg(feature = "plugins")]
mod connect;
#[cfg(feature = "plugins")]
mod extensions;
#[cfg(all(feature = "plugins", feature = "persistence"))]
mod ledger;
#[cfg(feature = "management")]
mod managed;
#[cfg(feature = "plugins")]
mod network;
#[cfg(feature = "persistence")]
mod persistence;

#[cfg(feature = "persistence")]
const GRAPH: &str = ComponentBatch::GRAPH_ID;
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const LOW_STOCK: &str = "
MATCH (p:Product)
WHERE p.quantity < p.minimum
RETURN p.sku AS sku, p.quantity AS quantity";
const WAREHOUSE_TOTALS: &str =
    "MATCH (p:Product) RETURN p.warehouse AS warehouse, sum(p.quantity) AS total";
const NONEMPTY_TOTALS: &str =
    "MATCH (p:Product) WITH p.warehouse AS warehouse, sum(p.quantity) AS total WHERE total > 0 RETURN warehouse, total";
const WAREHOUSE_ALERTS: &str =
    "MATCH (p:Product)-[:STORED_IN]->(w:Warehouse) WHERE p.quantity < p.minimum RETURN p.sku AS sku, p.quantity AS quantity, w.name AS warehouse";
const SUSTAINED: &str =
    "MATCH (p:Product) WHERE drasi.trueFor(p.quantity < p.minimum, duration({seconds:5})) RETURN p.sku AS sku, p.quantity AS quantity";

// ANCHOR: component-identity
fn component_id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}
// ANCHOR_END: component-identity

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    LowStock,
    Totals,
    Audit,
    Join,
    Merge,
    Sustained,
    Normalize,
    Reorders,
    Stream,
    NonemptyTotals,
    Callback,
}

impl Scenario {
    fn query(self) -> (&'static str, &'static str) {
        match self {
            Self::Totals => ("stock-by-warehouse", WAREHOUSE_TOTALS),
            Self::NonemptyTotals => ("stock-by-warehouse", NONEMPTY_TOTALS),
            Self::Join | Self::Merge => ("warehouse-alerts", WAREHOUSE_ALERTS),
            Self::Sustained => ("sustained-low-stock", SUSTAINED),
            Self::LowStock
            | Self::Audit
            | Self::Normalize
            | Self::Reorders
            | Self::Stream
            | Self::Callback => ("low-stock", LOW_STOCK),
        }
    }
}

fn endpoint(component: ComponentId, port: &str) -> GraphResult<Endpoint> {
    Ok(Endpoint::new(component, PortId::try_new(port)?))
}

fn descriptor(
    id: ComponentId,
    ports: &[(&str, PortDirection, SchemaDescriptor)],
) -> GraphResult<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        ports
            .iter()
            .map(|(name, direction, schema)| {
                Ok(PortDescriptor::new(
                    PortId::try_new(*name)?,
                    *direction,
                    schema.clone(),
                    PipeRequirements::default(),
                ))
            })
            .collect::<GraphResult<_>>()?,
    )?)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Product {
    sku: String,
    quantity: i64,
    minimum: i64,
    warehouse: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload: Option<String>,
}

// ANCHOR: element-metadata
fn metadata(sku: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("inventory", sku),
        labels: vec!["Product".into()].into(),
        effective_from: time,
    }
}
// ANCHOR_END: element-metadata

// ANCHOR: product-element
impl Product {
    fn element(&self, time: u64) -> Element {
        let mut properties = serde_json::json!({
            "sku": self.sku,
            "quantity": self.quantity,
            "minimum": self.minimum,
            "warehouse": self.warehouse,
        });
        if let Some(payload) = &self.payload {
            properties["payload"] = serde_json::json!(payload);
        }
        Element::Node {
            metadata: metadata(&self.sku, time),
            properties: ElementPropertyMap::from(properties),
        }
    }
}

// ANCHOR_END: product-element

#[cfg(any(test, feature = "persistence"))]
fn parse_inventory(text: &str) -> anyhow::Result<BTreeMap<String, Product>> {
    parse_rows(text)
}

trait FileRow: Clone + PartialEq + serde::de::DeserializeOwned + Send + Sync + 'static {
    const ID: u128;
    const SOURCE: &'static str;
    const LABEL: &'static str;
    fn key(&self) -> &str;
    fn element(&self, time: u64) -> Element;
}

impl FileRow for Product {
    const ID: u128 = 758;
    const SOURCE: &'static str = "inventory";
    const LABEL: &'static str = "Product";
    fn key(&self) -> &str {
        &self.sku
    }
    fn element(&self, time: u64) -> Element {
        self.element(time)
    }
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Warehouse {
    code: String,
    name: String,
}

impl FileRow for Warehouse {
    const ID: u128 = 763;
    const SOURCE: &'static str = "catalog";
    const LABEL: &'static str = "Warehouse";
    fn key(&self) -> &str {
        &self.code
    }
    fn element(&self, time: u64) -> Element {
        Element::Node {
            metadata: row_metadata::<Self>(&self.code, time),
            properties: ElementPropertyMap::from(
                serde_json::json!({"code": self.code, "name": self.name}),
            ),
        }
    }
}

fn row_metadata<T: FileRow>(key: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(T::SOURCE, key),
        labels: vec![T::LABEL.into()].into(),
        effective_from: time,
    }
}

fn parse_rows<T: FileRow>(text: &str) -> anyhow::Result<BTreeMap<String, T>> {
    let rows: Vec<T> =
        serde_json::from_str(text).with_context(|| format!("invalid {} JSON", T::SOURCE))?;
    let mut result = BTreeMap::new();
    for row in rows {
        let key = row.key().to_owned();
        ensure!(!key.trim().is_empty(), "record key must not be empty");
        ensure!(
            result.insert(key.clone(), row).is_none(),
            "duplicate record key: {key}"
        );
    }
    Ok(result)
}

// ANCHOR: inventory-changes
fn inventory_changes<T: FileRow>(
    previous: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
    time: u64,
) -> VecDeque<SourceChange> {
    let mut changes = VecDeque::new();
    for (sku, product) in current {
        match previous.get(sku) {
            None => changes.push_back(SourceChange::Insert {
                element: product.element(time),
            }),
            Some(old) if old != product => changes.push_back(SourceChange::Replace {
                element: product.element(time),
            }),
            Some(_) => {}
        }
    }
    for sku in previous.keys().filter(|sku| !current.contains_key(*sku)) {
        changes.push_back(SourceChange::Delete {
            metadata: row_metadata::<T>(sku, time),
        });
    }
    changes
}
// ANCHOR_END: inventory-changes

struct FileSource<T: FileRow> {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    path: PathBuf,
    current: BTreeMap<String, T>,
    pending: VecDeque<SourceChange>,
    poll: tokio::time::Interval,
    sequence: u64,
    /// When the file was last read: each change's source-change time.
    read_at: SystemTime,
    last_error: Option<String>,
}

type Inventory = FileSource<Product>;

impl<T: FileRow> FileSource<T> {
    fn new(path: &Path) -> anyhow::Result<Self> {
        Self::with_id(
            component_id(T::ID),
            StreamId::try_new(format!("{}/out", T::SOURCE))?,
            path,
        )
    }

    fn with_id(id: ComponentId, stream: StreamId, path: &Path) -> anyhow::Result<Self> {
        let mut poll = tokio::time::interval(POLL_INTERVAL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        Ok(Self {
            descriptor: descriptor(
                id,
                &[(
                    "out",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                )],
            )?,
            stream,
            path: path.into(),
            current: BTreeMap::new(),
            pending: VecDeque::new(),
            poll,
            sequence: 0,
            read_at: UNIX_EPOCH,
            last_error: None,
        })
    }

    async fn reload(&mut self) -> anyhow::Result<()> {
        let text = tokio::fs::read_to_string(&self.path)
            .await
            .with_context(|| format!("cannot read {}", self.path.display()))?;
        let current = parse_rows::<T>(&text)?;
        let read_at = SystemTime::now();
        let time = u64::try_from(read_at.duration_since(UNIX_EPOCH)?.as_millis())?;
        self.pending = inventory_changes(&self.current, &current, time);
        self.read_at = read_at;
        self.current = current;
        Ok(())
    }
}

// ANCHOR: file-description
fn file_source_declaration() -> InstanceDeclaration {
    // Comparison state lives in memory, and outputs carry no producer identity
    // of their own, so the file source claims nothing.
    InstanceDeclaration::undeclared()
}
// ANCHOR_END: file-description

#[async_trait]
impl<T: FileRow> Component for FileSource<T> {
    fn description(&self) -> ComponentDescription {
        file_source_declaration().relations
    }

    fn claims(&self) -> InstanceClaims {
        file_source_declaration().claims()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({"path": self.path}))
    }

    // ANCHOR: file-lifecycle
    async fn initialize(&mut self, _context: &InitializeContext) -> anyhow::Result<()> {
        self.reload().await
    }

    // The graph drives `next`; this source owns no worker to start, pause or stop.
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn pause(&mut self, _context: &PauseContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resume(&mut self, _context: &ResumeContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        Ok(())
    }

    // The source saves nothing, so there is nothing to release or erase.
    async fn dispose(&mut self, _context: &DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }
    // ANCHOR_END: file-lifecycle
}

#[async_trait]
impl<T: FileRow> Source for FileSource<T> {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        loop {
            // ANCHOR: source-publication
            if let Some(change) = self.pending.pop_front() {
                self.sequence = self.sequence.checked_add(1).context("sequence exhausted")?;
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope: GraphChangeCodec::encode_change(
                        change,
                        self.stream.clone(),
                        self.sequence,
                        Some(self.read_at.into()),
                    )?,
                }));
            }
            // ANCHOR_END: source-publication
            self.poll.tick().await;
            match self.reload().await {
                Ok(()) => {
                    if self.last_error.take().is_some() {
                        eprintln!(
                            "{} is valid again; watching for changes.",
                            self.path.display()
                        );
                    }
                }
                Err(error) => {
                    let message = format!("{error:#}");
                    if self.last_error.as_ref() != Some(&message) {
                        eprintln!(
                            "{}: {message}. Keeping the last valid state; retrying.",
                            self.path.display()
                        );
                        self.last_error = Some(message);
                    }
                }
            }
        }
    }
}

struct Audit {
    descriptor: ComponentDescriptor,
    sequence: u64,
}

// ANCHOR: audit-component
#[async_trait]
impl Component for Audit {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    drasi_lib::passive_component_lifecycle!();
}
// ANCHOR_END: audit-component

// ANCHOR: audit-transform
#[async_trait]
impl ContinuousModel for Audit {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        self.sequence = self.sequence.checked_add(1).context("sequence exhausted")?;
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            StreamId::try_new("audit/out")?,
            self.sequence,
        )?;
        envelope.append_annotation(ContextEntry::try_new(
            self.descriptor.id().clone(),
            "checked-by",
            ContextValue::String("stockroom".into()),
        )?)?;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::try_new("out")?,
            envelope,
        }])
    }
}

// ANCHOR_END: audit-transform

// ANCHOR: view-shape
#[derive(Clone, Default)]
struct ResultView(HashMap<RecordId, serde_json::Value>);
// ANCHOR_END: view-shape

// ANCHOR: view-methods
impl ResultView {
    fn apply(&mut self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        ensure!(
            !QueryChangeCodec::is_snapshot(envelope)
                && !QueryChangeCodec::is_progress_only(envelope),
            "this live view applies changes only, not a snapshot or progress-only envelope"
        );
        // Publish the batch only after every row has decoded successfully.
        let mut next = self.0.clone();
        for operation in envelope.changes().operations() {
            match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    let row = QueryChangeCodec::decode_row(after)?;
                    next.insert(
                        after.identity().clone(),
                        QueryChangeCodec::row_values_to_json(&row.values),
                    );
                }
                ChangeOperation::Deleted { identity, .. } => {
                    next.remove(identity.identity());
                }
            }
        }
        self.0 = next;
        Ok(())
    }

    fn rows(&self) -> Vec<serde_json::Value> {
        let mut rows = self.0.values().cloned().collect::<Vec<_>>();
        rows.sort_by_cached_key(serde_json::Value::to_string);
        rows
    }
}

// ANCHOR_END: view-methods

// ANCHOR: view-replace
#[cfg(feature = "plugins")]
impl ResultView {
    /// Replaces the whole view with `envelope`, an input's current rows, as
    /// a reaction with a snapshot input receives them at every start.
    fn replace(&mut self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        let mut rows = HashMap::new();
        for operation in envelope.changes().operations() {
            if let ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } =
                operation
            {
                let row = QueryChangeCodec::decode_row(after)?;
                rows.insert(
                    after.identity().clone(),
                    QueryChangeCodec::row_values_to_json(&row.values),
                );
            }
        }
        self.0 = rows;
        Ok(())
    }
}
// ANCHOR_END: view-replace

struct Alerts {
    descriptor: ComponentDescriptor,
    label: String,
    view: watch::Sender<ResultView>,
    output: tokio::io::Stdout,
    audit: bool,
    reorders: bool,
    display: bool,
}

fn reorder_messages(envelope: &ChangeEnvelope, previous: &ResultView) -> anyhow::Result<String> {
    let values = |record: &Record| -> anyhow::Result<_> {
        Ok(QueryChangeCodec::row_values_to_json(
            &QueryChangeCodec::decode_row(record)?.values,
        ))
    };
    let mut message = String::new();
    for operation in envelope.changes().operations() {
        match operation {
            ChangeOperation::Added { after, .. } => {
                message.push_str(&format!("reorder created: {}\n", values(after)?));
            }
            ChangeOperation::Updated { before, after, .. } => {
                let before = before
                    .as_ref()
                    .map(values)
                    .transpose()?
                    .or_else(|| previous.0.get(after.identity()).cloned())
                    .context("reorder update has no previous row")?;
                message.push_str(&format!(
                    "reorder revised: {before} -> {}\n",
                    values(after)?
                ));
            }
            ChangeOperation::Deleted {
                identity, before, ..
            } => {
                let before = before
                    .as_ref()
                    .map(values)
                    .transpose()?
                    .or_else(|| previous.0.get(identity.identity()).cloned())
                    .context("reorder cancellation has no previous row")?;
                message.push_str(&format!("reorder cancelled: {before}\n"));
            }
        }
    }
    Ok(message)
}

// ANCHOR: alert-description
fn alert_declaration() -> InstanceDeclaration {
    // The view lives in memory, so it provides no `persistence`. Its input
    // accepts changes from any producer: it does not key delivery on the
    // producer's identity, so it requires nothing of the producer.
    InstanceDeclaration::undeclared()
}
// ANCHOR_END: alert-description

#[async_trait]
impl Component for Alerts {
    fn description(&self) -> ComponentDescription {
        alert_declaration().relations
    }

    fn claims(&self) -> InstanceClaims {
        alert_declaration().claims()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({"label": self.label}))
    }

    async fn initialize(&mut self, _context: &InitializeContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn pause(&mut self, _context: &PauseContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn resume(&mut self, _context: &ResumeContext) -> anyhow::Result<()> {
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> anyhow::Result<()> {
        self.output.flush().await?;
        Ok(())
    }

    async fn dispose(&mut self, _context: &DisposeContext) -> anyhow::Result<()> {
        Ok(())
    }

    fn management(&self) -> Option<&dyn ComponentManagement> {
        Some(self)
    }

    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        Some(self)
    }
}

// ANCHOR: apply-alert-update
fn alert_label(configuration: &BTreeMap<Arc<str>, serde_json::Value>) -> String {
    configuration
        .get("label")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("low-stock")
        .to_owned()
}

/// The live reaction takes a label change at a pause and no other change.
fn alert_assessment(
    current: &ComponentSpecification,
    proposed: &ComponentSpecification,
) -> Option<Assessment> {
    let without_label = |specification: &ComponentSpecification| {
        let mut configuration = specification.configuration.clone();
        configuration.remove("label");
        configuration
    };
    Some(if without_label(current) == without_label(proposed) {
        Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve)
    } else {
        Assessment::Unsupported {
            reason: "an alert takes only a label change while it runs".into(),
        }
    })
}

#[async_trait]
impl ComponentManagement for Alerts {
    fn assess(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<Option<Assessment>> {
        Ok(alert_assessment(current, proposed))
    }

    async fn apply(
        &mut self,
        _context: &ApplyContext,
        update: ComponentUpdateContext,
    ) -> std::result::Result<(), ApplyError> {
        self.label = alert_label(update.proposed.configuration());
        Ok(())
    }
}
// ANCHOR_END: apply-alert-update

// ANCHOR: alert-reaction
#[async_trait]
impl Reaction for Alerts {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        // A change this reaction cannot read fails the same way on every retry,
        // so it is permanent. Output errors stay transient and are retried.
        let (view, message) = self.render(&input).map_err(DeliveryFailure::permanent)?;
        if self.display {
            self.output.write_all(message.as_bytes()).await?;
            self.output.flush().await?;
        }
        self.view.send_replace(view);
        Ok(())
    }
}
// ANCHOR_END: alert-reaction

impl Alerts {
    fn render(&self, input: &InputEnvelope) -> anyhow::Result<(ResultView, String)> {
        let mut view = self.view.borrow().clone();
        let mut message = String::new();
        if self.reorders {
            message.push_str(&reorder_messages(&input.envelope, &view)?);
        }
        view.apply(&input.envelope)?;
        if self.audit {
            let audit_id = component_id(764);
            ensure!(
                input
                    .envelope
                    .annotations()
                    .entries()
                    .any(|entry| entry.contributor() == &audit_id
                        && entry.key() == "checked-by"
                        && entry.value() == ContextValue::String("stockroom".into())),
                "audit context was not preserved"
            );
            message.push_str("audit: checked-by=stockroom\n");
        }
        message.push_str(&format!(
            "{}: {}\n",
            self.label,
            serde_json::to_string(&view.rows())?
        ));
        Ok((view, message))
    }
}

// ANCHOR: late-query
async fn add_low_stock_count(
    core: &DrasiLib,
    bootstrap: bool,
) -> anyhow::Result<watch::Receiver<ResultView>> {
    let id = component_id(763);
    let name = ComponentName::try_new("low-stock-count")?;
    let query = PluginQuery::new(
        id.clone(),
        "MATCH (r:Result) RETURN count(r) AS items",
        "low-stock-count/out",
        &QueryExecutionSettings::default(),
        Arc::new(InMemoryStateStore),
    )?;
    let low_stock = EdgeDefinition::new(
        endpoint(component_id(757), "out")?,
        endpoint(id.clone(), "in")?,
    );
    let batch = query
        .add(ComponentBatch::builder(), name.as_str())?
        .connect(
            low_stock.clone(),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        // Take low-stock's current answer over the edge, or decline it.
        .relationship_policy(
            low_stock,
            RelationshipPolicy {
                initial_state: Some(bootstrap),
                ..Default::default()
            },
        )
        .bind_stream(
            endpoint(id.clone(), "out")?,
            StreamId::try_new("low-stock-count/out")?,
        )
        .build()?;
    provide(core, batch).await?;
    let query = cli::declared_component(core, &id, &name).await?;
    tokio::time::timeout(Duration::from_secs(10), query.wait_started())
        .await
        .context("wait for query 'low-stock-count' readiness")??;
    // Print the new query's changes, labelled with its name.
    add_display(core, id, "low-stock-count").await
}

/// Adds the components of `batch` to a running instance.
async fn provide(core: &DrasiLib, batch: ComponentBatch) -> anyhow::Result<()> {
    core.apply(Request::merge(GraphDefinition::new()))
        .provide(batch)
        .await?;
    Ok(())
}
// ANCHOR_END: late-query

/// Add an `Alerts` reaction that prints `query`'s answer with `label`.
async fn add_display(
    core: &DrasiLib,
    query: ComponentId,
    label: &str,
) -> anyhow::Result<watch::Receiver<ResultView>> {
    let (view, reader) = watch::channel(ResultView::default());
    let id = component_id(762);
    let name = ComponentName::try_new(format!("{label}-display"))?;
    let reaction = Alerts {
        descriptor: descriptor(
            id.clone(),
            &[(
                "in",
                PortDirection::Input,
                QueryChangeCodec::schema().descriptor().clone(),
            )],
        )?,
        label: label.to_owned(),
        view,
        output: tokio::io::stdout(),
        audit: false,
        reorders: false,
        display: true,
    };
    let batch = ComponentBatch::builder()
        .reaction(name.clone(), Box::new(reaction))
        .connect(
            EdgeDefinition::new(endpoint(query, "out")?, endpoint(id.clone(), "in")?),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .build()?;
    provide(core, batch).await?;
    let display = cli::declared_component(core, &id, &name).await?;
    tokio::time::timeout(Duration::from_secs(10), display.wait_started())
        .await
        .context("wait for the display's readiness")??;
    Ok(reader)
}

async fn finish<T>(core: &DrasiLib, work: anyhow::Result<T>) -> anyhow::Result<T> {
    let cleanup = core.shutdown().await.result.map_err(anyhow::Error::from);
    match (work, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(drasi_lib::error::OperationFailures::new(
            "Stockroom work and cleanup failed",
            vec![error, cleanup],
        )
        .into()),
    }
}

#[cfg(feature = "callbacks")]
// ANCHOR: application-callback
fn application_callback(view: watch::Sender<ResultView>) -> anyhow::Result<Box<dyn Reaction>> {
    use drasi_lib::application::ApplicationReaction;
    let reaction = ApplicationReaction::callback(
        component_id(759),
        QueryChangeCodec::schema().descriptor().clone(),
        move |input: InputEnvelope| {
            let view = view.clone();
            async move {
                let mut next = view.borrow().clone();
                next.apply(&input.envelope)
                    .map_err(DeliveryFailure::permanent)?;
                let message = format!("callback: {}\n", serde_json::to_string(&next.rows())?);
                let mut output = tokio::io::stdout();
                output.write_all(message.as_bytes()).await?;
                output.flush().await?;
                view.send_replace(next);
                Ok(())
            }
        },
    )?;
    Ok(Box::new(reaction))
}
// ANCHOR_END: application-callback

#[cfg(feature = "normalize")]
// ANCHOR: normalization
fn normalization() -> anyhow::Result<MiddlewareModel> {
    MiddlewareModel::new(
        MiddlewareModelDefinition {
            id: component_id(760),
            output_stream: StreamId::try_new("normalize/out")?,
            middleware: serde_json::from_value(serde_json::json!([
                {"kind":"parseJson","name":"read-payload","config":{
                    "targetProperty":"payload","outputProperty":"parsed","onError":"fail",
                    "maxJsonBytes":65536,"maxNestingDepth":8
                }},
                {"kind":"promote","name":"quantity-at-root","config":{
                    "mappings":[{"path":"$.parsed.quantity","targetName":"quantity"}],
                    "onConflict":"overwrite","onError":"fail"
                }}
            ]))?,
            pipeline: vec!["read-payload".into(), "quantity-at-root".into()],
        },
        middleware_registry(),
    )
}

#[cfg(feature = "normalize")]
fn middleware_registry() -> Arc<drasi_core::middleware::MiddlewareTypeRegistry> {
    let mut registry = drasi_core::middleware::MiddlewareTypeRegistry::new();
    for factory in drasi_middleware::source_middleware_factories() {
        registry.register(factory);
    }
    Arc::new(registry)
}
// ANCHOR_END: normalization

// ANCHOR: query-plugin
/// The continuous query plugin, loaded statically once per process.
fn query_plugin() -> anyhow::Result<Arc<drasi_host_sdk::plugins::PluginLibrary>> {
    static PLUGIN: std::sync::OnceLock<Arc<drasi_host_sdk::plugins::PluginLibrary>> =
        std::sync::OnceLock::new();
    if let Some(plugin) = PLUGIN.get() {
        return Ok(plugin.clone());
    }
    let plugin = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin()?,
    )?;
    Ok(PLUGIN.get_or_init(|| plugin).clone())
}

/// The plugin's query factory, which builds a query from its `QueryConfig`.
/// An instance registers one factory per implementation, so every query uses
/// this same factory.
fn query_factory() -> anyhow::Result<Arc<dyn ComponentFactory>> {
    static FACTORY: std::sync::OnceLock<Arc<dyn ComponentFactory>> = std::sync::OnceLock::new();
    if let Some(factory) = FACTORY.get() {
        return Ok(factory.clone());
    }
    let factory = query_plugin()?.query_factory()?;
    Ok(FACTORY.get_or_init(|| factory).clone())
}
// ANCHOR_END: query-plugin

/// A query declared from the query plugin, with the state store it keeps
/// its state in.
pub(crate) struct PluginQuery {
    specification: ComponentSpecification,
    factory: Arc<dyn ComponentFactory>,
    state_store: Arc<dyn drasi_core::graph::StateStore>,
}

impl PluginQuery {
    pub(crate) fn new(
        id: ComponentId,
        text: &str,
        stream: &str,
        execution: &QueryExecutionSettings,
        state_store: Arc<dyn drasi_core::graph::StateStore>,
    ) -> anyhow::Result<Self> {
        let factory = query_factory()?;
        let mut configuration = serde_json::json!({
            "query": text,
            "stream": stream,
            "outboxCapacity": 128,
        });
        if !execution.joins.is_empty() {
            configuration["joins"] = serde_json::to_value(&execution.joins)?;
        }
        if let Some(limits) = execution.source_transactions {
            configuration["sourceTransactions"] = serde_json::json!({
                "maxChanges": limits.max_changes,
                "maxBytes": limits.max_bytes,
                "maxDurationMs": limits.max_duration_ms,
            });
        }
        let mut specification =
            factory.specification_from_config(id.clone(), configuration.into())?;
        specification.dependencies.insert(
            "indexes".into(),
            vec![ResourceId::try_new(format!("{id}-indexes"))?],
        );
        Ok(Self {
            specification,
            factory,
            state_store,
        })
    }

    /// Bind one of the query's optional dependencies to a resource the batch declares.
    #[cfg(feature = "persistence")]
    pub(crate) fn with_dependency(mut self, name: &str, resource: ResourceId) -> Self {
        self.specification
            .dependencies
            .insert(name.into(), vec![resource]);
        self
    }

    pub(crate) fn id(&self) -> &ComponentId {
        self.specification.descriptor.id()
    }

    pub(crate) fn readiness(&self) -> QueryReadiness {
        QueryReadiness::new(self.id().clone())
    }

    /// Declare the query and its resources in `batch`.
    pub(crate) fn add(
        self,
        batch: ComponentBatchBuilder,
        name: &str,
    ) -> anyhow::Result<ComponentBatchBuilder> {
        let id = self.id().clone();
        let resources = [(
            format!("{id}-indexes"),
            QueryStateStoreResource::handle(ResourcePurpose::StateStore, self.state_store),
        )];
        let mut batch = batch;
        for (resource, handle) in resources {
            let resource = ResourceId::try_new(resource)?;
            batch = batch
                .declare_resource(ResourceSpecification {
                    id: resource.clone(),
                    purpose: handle.purpose(),
                    ownership: ResourceOwnership::Borrowed,
                    binding: resource.as_str().into(),
                })?
                .provide_resource(resource, handle)?;
        }
        Ok(batch.component(
            ComponentName::try_new(name)?,
            self.specification,
            self.factory,
        ))
    }
}

/// A query's readiness. The application receives the query's results only
/// through its reactions.
#[derive(Clone)]
pub(crate) struct QueryReadiness {
    id: ComponentId,
}

impl QueryReadiness {
    pub(crate) fn new(id: ComponentId) -> Self {
        Self { id }
    }

    /// Wait until the query has recovered or initialized and started.
    pub(crate) async fn wait_ready(&self, core: &DrasiLib) -> anyhow::Result<()> {
        let query = core.graph_control()?.component_handle_by_id(&self.id)?;
        tokio::time::timeout(Duration::from_secs(10), query.wait_started())
            .await
            .context("the query did not start")??;
        Ok(())
    }
}

/// Publishes every query output it receives to the program's live stream.
struct LiveResults {
    descriptor: ComponentDescriptor,
    events: broadcast::Sender<ChangeEnvelope>,
}

#[async_trait]
impl Component for LiveResults {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for LiveResults {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        // Nobody listening is not a failure: the stream is a live view.
        let _ = self.events.send(input.envelope);
        Ok(())
    }
}

fn low_stock_query() -> anyhow::Result<(PluginQuery, QueryReadiness)> {
    // ANCHOR: query-construction
    let query = PluginQuery::new(
        component_id(757),
        LOW_STOCK,
        "low-stock/out",
        &QueryExecutionSettings::default(),
        Arc::new(InMemoryStateStore),
    )?;
    let readiness = query.readiness();
    // ANCHOR_END: query-construction
    Ok((query, readiness))
}

// ANCHOR: time-merge
/// Releases inventory and catalog changes in source-change time order: it
/// holds each change until both sources have moved two seconds past it, or
/// for at most five seconds.
fn source_time_merge() -> anyhow::Result<SourceTimeMergeModel> {
    SourceTimeMergeModel::new(
        SourceTimeMergeDefinition {
            graph_id: ComponentBatch::GRAPH_ID.into(),
            id: component_id(771),
            sources: vec![StreamId::try_new("inventory/out")?, StreamId::try_new("catalog/out")?],
            output_stream: StreamId::try_new("merge/out")?,
            late_output_stream: None,
            reorder_window_ms: 2_000,
            max_wait_ms: 5_000,
            idle_timeout_ms: Some(10_000),
            max_buffered_events: std::num::NonZeroUsize::new(256).expect("positive capacity"),
            max_buffered_bytes: std::num::NonZeroUsize::new(1024 * 1024)
                .expect("positive capacity"),
            late_policy: LateEventPolicy::FailAndRetain,
        },
        GraphChangeCodec::schema(),
    )
}
// ANCHOR_END: time-merge

async fn build_application(
    path: &Path,
    scenario: Scenario,
    plugins: Option<(&Path, u16, u16)>,
) -> anyhow::Result<(
    DrasiLib,
    watch::Receiver<ResultView>,
    Option<broadcast::Receiver<ChangeEnvelope>>,
    cli::Health,
)> {
    let audit = matches!(scenario, Scenario::Audit);
    let (query_name, query_text) = scenario.query();
    let (view, reader) = watch::channel(ResultView::default());
    let alerts: Box<dyn Reaction> = if scenario == Scenario::Callback {
        #[cfg(feature = "callbacks")]
        {
            application_callback(view)?
        }
        #[cfg(not(feature = "callbacks"))]
        anyhow::bail!("callback mode requires --features callbacks");
    } else {
        Box::new(Alerts {
            descriptor: descriptor(
                component_id(759),
                &[(
                    "in",
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                )],
            )?,
            label: query_name.into(),
            view,
            output: tokio::io::stdout(),
            audit,
            reorders: scenario == Scenario::Reorders,
            display: scenario != Scenario::Stream,
        })
    };
    let execution = if matches!(scenario, Scenario::Join | Scenario::Merge) {
        use drasi_lib::config::{QueryJoinConfig, QueryJoinKeyConfig};
        QueryExecutionSettings {
            joins: vec![QueryJoinConfig {
                id: "STORED_IN".into(),
                keys: vec![
                    QueryJoinKeyConfig {
                        label: "Product".into(),
                        property: "warehouse".into(),
                    },
                    QueryJoinKeyConfig {
                        label: "Warehouse".into(),
                        property: "code".into(),
                    },
                ],
            }],
            ..Default::default()
        }
    } else {
        QueryExecutionSettings::default()
    };
    let (query, readiness) = if scenario == Scenario::LowStock {
        low_stock_query()?
    } else {
        let query = PluginQuery::new(
            component_id(757),
            query_text,
            &format!("{query_name}/out"),
            &execution,
            Arc::new(InMemoryStateStore),
        )?;
        let readiness = query.readiness();
        (query, readiness)
    };
    let live = (scenario == Scenario::Stream).then(|| broadcast::channel(64));
    let query_component_id = query.id().clone();
    let alerts_component_id = alerts.descriptor().id().clone();
    let mut batch = query
        .add(ComponentBatch::builder(), query_name)?
        .reaction(ComponentName::try_new("alerts")?, alerts);
    if let Some((directory, http_port, sse_port)) = plugins {
        #[cfg(feature = "plugins")]
        {
            batch = network::connect(
                batch,
                directory,
                query_name,
                query_component_id.clone(),
                http_port,
                sse_port,
            )?;
        }
        #[cfg(not(feature = "plugins"))]
        anyhow::bail!(
            "plugins at {} (ports {http_port}/{sse_port}) require --features plugins",
            directory.display()
        );
    } else {
        batch = batch.source(
            ComponentName::try_new("inventory")?,
            Box::new(Inventory::new(path)?),
        );
    }
    let inventory_id = component_id(Product::ID);
    let mut producers =
        vec![("inventory", inventory_id.clone()), (query_name, query_component_id.clone())];
    let mut edges = if audit {
        let schema = GraphChangeCodec::schema().descriptor().clone();
        batch = batch.continuous_model(
            ComponentName::try_new("audit")?,
            Box::new(Audit {
                descriptor: descriptor(
                    component_id(764),
                    &[
                        ("in", PortDirection::Input, schema.clone()),
                        ("out", PortDirection::Output, schema),
                    ],
                )?,
                sequence: 0,
            }),
        );
        let audit_id = component_id(764);
        producers.push(("audit", audit_id.clone()));
        vec![
            (inventory_id.clone(), audit_id.clone()),
            (audit_id, query_component_id.clone()),
            (query_component_id.clone(), alerts_component_id.clone()),
        ]
    } else if scenario == Scenario::Merge {
        let merger = source_time_merge()?;
        batch = batch.continuous_model(ComponentName::try_new("merge")?, Box::new(merger));
        let merge_id = component_id(771);
        producers.push(("merge", merge_id.clone()));
        vec![
            (inventory_id.clone(), merge_id.clone()),
            (merge_id, query_component_id.clone()),
            (query_component_id.clone(), alerts_component_id.clone()),
        ]
    } else if scenario == Scenario::Normalize {
        #[cfg(feature = "normalize")]
        {
            let normalize = normalization()?;
            batch =
                batch.continuous_model(ComponentName::try_new("normalize")?, Box::new(normalize));
            let normalize_id = component_id(760);
            producers.push(("normalize", normalize_id.clone()));
            vec![
                (inventory_id.clone(), normalize_id.clone()),
                (normalize_id, query_component_id.clone()),
                (query_component_id.clone(), alerts_component_id.clone()),
            ]
        }
        #[cfg(not(feature = "normalize"))]
        anyhow::bail!("normalize mode requires --features normalize");
    } else {
        vec![
            (inventory_id, query_component_id.clone()),
            (query_component_id.clone(), alerts_component_id),
        ]
    };
    if matches!(scenario, Scenario::Join | Scenario::Merge) {
        batch = batch.source(
            ComponentName::try_new("catalog")?,
            Box::new(FileSource::<Warehouse>::new(
                &path.with_file_name("catalog.json"),
            )?),
        );
        let catalog_id = component_id(Warehouse::ID);
        producers.push(("catalog", catalog_id.clone()));
        // The merge lesson routes both sources through the merger.
        let subscriber = if scenario == Scenario::Merge {
            component_id(771)
        } else {
            query_component_id.clone()
        };
        edges.push((catalog_id, subscriber));
    }
    let events = if let Some((events, receiver)) = live {
        batch = batch.reaction(
            ComponentName::try_new("live-results")?,
            Box::new(LiveResults {
                descriptor: descriptor(
                    component_id(761),
                    &[(
                        "in",
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                    )],
                )?,
                events,
            }),
        );
        edges.push((query_component_id, component_id(761)));
        Some(receiver)
    } else {
        None
    };
    for (name, producer) in producers {
        batch = batch.bind_stream(
            endpoint(producer, "out")?,
            StreamId::try_new(format!("{name}/out"))?,
        );
    }
    for (from, to) in edges {
        batch = batch.connect(
            EdgeDefinition::new(endpoint(from, "out")?, endpoint(to, "in")?),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    }
    // ANCHOR: instance-build
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_component_logging(component_logging()?)
        .with_id("stockroom")
        .with_components(batch.build()?)
        .build()
        .await?;
    // ANCHOR_END: instance-build
    let setup = async {
        let mut health = cli::Health::new(&core)?;
        core.start().await.context("start Stockroom")?;
        let mut required = vec!["inventory", query_name, "alerts"];
        if plugins.is_some() {
            required.push("notifications");
        }
        if matches!(scenario, Scenario::Join | Scenario::Merge) {
            required.push("catalog");
        }
        if scenario == Scenario::Merge {
            required.push("merge");
        }
        if scenario == Scenario::Stream {
            required.push("live-results");
        }
        for component in required {
            cli::wait_started(&core, component, Duration::from_secs(5)).await?;
        }
        readiness
            .wait_ready(&core)
            .await
            .with_context(|| format!("wait for query '{query_name}' readiness"))?;
        health.check()?;
        Ok(health)
    }
    .await;
    let health = match setup {
        Ok(health) => health,
        Err(error) => return finish(&core, Err(error)).await,
    };
    Ok((core, reader, events, health))
}

#[cfg(test)]
async fn start(
    path: &Path,
    scenario: Scenario,
) -> anyhow::Result<(DrasiLib, watch::Receiver<ResultView>)> {
    let (core, view, _, _) = build_application(path, scenario, None).await?;
    Ok((core, view))
}

static HOST_LOGGING: std::sync::OnceLock<drasi_lib::ComponentLogRuntime> =
    std::sync::OnceLock::new();

fn component_logging() -> anyhow::Result<drasi_lib::ComponentLogRuntime> {
    match HOST_LOGGING.get() {
        Some(logging) => Ok(logging.clone()),
        None => Ok(drasi_lib::init_default_subscriber()?),
    }
}

async fn finish_logging<T>(
    logging: &drasi_lib::ComponentLogRuntime,
    work: anyhow::Result<T>,
) -> anyhow::Result<T> {
    let cleanup = logging
        .shutdown(Duration::from_secs(2))
        .await
        .map_err(anyhow::Error::from);
    match (work, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => Err(drasi_lib::error::OperationFailures::new(
            "Stockroom work and log cleanup failed",
            vec![error, cleanup],
        )
        .into()),
    }
}

// ANCHOR: host-tracing
async fn init_tracing() -> anyhow::Result<drasi_lib::ComponentLogRuntime> {
    use drasi_lib::observability::{ComponentLogRuntime, LogPolicy};
    use tracing_subscriber::{prelude::*, EnvFilter};

    // What stderr shows, and what each component's log history keeps. By
    // default stderr shows warnings and errors, and the histories also keep
    // information messages, such as a service's reports.
    let (shown, kept) = match std::env::var("RUST_LOG") {
        Ok(value) => (value.clone(), value),
        Err(std::env::VarError::NotPresent) => ("warn".to_owned(), "info".to_owned()),
        Err(error) => return Err(error.into()),
    };
    let filter = EnvFilter::try_new(shown)?;
    let logging = ComponentLogRuntime::new(LogPolicy::new(&kept)?)?;
    let setup: anyhow::Result<()> = (|| {
        tracing_subscriber::registry()
            .with(logging.layer())
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_filter(filter),
            )
            .try_init()?;
        HOST_LOGGING
            .set(logging.clone())
            .map_err(|_| anyhow::anyhow!("host logging is already initialized"))?;
        Ok(())
    })();
    match setup {
        Ok(()) => Ok(logging),
        Err(error) => finish_logging(&logging, Err(error)).await,
    }
}
// ANCHOR_END: host-tracing

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match run_cli().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            for message in cli::error_messages(&error) {
                eprintln!("Stockroom: {message}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run_cli() -> anyhow::Result<()> {
    let logging = init_tracing().await?;
    let result = run_cli_inner().await;
    finish_logging(&logging, result).await
}

async fn run_cli_inner() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    if mode.as_deref() == Some("keygen") {
        let path = args.next().unwrap_or_else(|| "stockroom.key".into());
        ensure!(args.next().is_none(), "keygen accepts one output path");
        return cli::keygen(Path::new(&path)).await;
    }
    let scenario = match mode.as_deref() {
        None => Scenario::LowStock,
        Some("totals") => Scenario::Totals,
        Some("totals-filtered") => Scenario::NonemptyTotals,
        Some("audit") => Scenario::Audit,
        Some("join") => Scenario::Join,
        Some("merge") => Scenario::Merge,
        Some("sustained") => Scenario::Sustained,
        Some("normalize") => Scenario::Normalize,
        Some("reorders") => Scenario::Reorders,
        Some("stream") => Scenario::Stream,
        Some("callback") => Scenario::Callback,
        Some("plugins") | Some("webhook") | Some("live") | Some("--state") | Some("managed")
        | Some("chain") | Some("definition") => Scenario::LowStock,
        Some("help") => {
            println!(
                "stockroom [totals|totals-filtered|audit|join|merge|sustained|normalize|reorders|stream|callback]"
            );
            println!("stockroom plugins <plugin-library-directory> [http-port] [sse-port] (requires --features plugins)");
            println!(
                "stockroom webhook <plugin-library-directory> <url> (requires --features plugins)"
            );
            println!("stockroom live <plugin-library-directory> (requires --features plugins)");
            println!("stockroom definition <definition-file> [--library <directory>] (requires --features plugins)");
            println!("stockroom chain [--no-bootstrap]");
            println!(
                "stockroom --state <directory> [--hold-alerts] (requires --features persistence)"
            );
            println!("stockroom managed <directory> <key-file> [threshold] (requires --features management)");
            println!("stockroom keygen [key-file]");
            return Ok(());
        }
        Some(value) => anyhow::bail!("unknown mode {value:?}; run stockroom help"),
    };
    let mut shutdown = cli::Shutdown::new()?;
    if mode.as_deref() == Some("managed") {
        let directory = args.next().context("managed requires a directory")?;
        let key = args.next().context("managed requires a 32-byte key file")?;
        let threshold = args.next().map(|value| value.parse::<i64>()).transpose()?;
        ensure!(args.next().is_none(), "unexpected additional arguments");
        #[cfg(feature = "management")]
        return managed::run(
            Path::new(&directory),
            Path::new(&key),
            threshold,
            &mut shutdown,
        )
        .await;
        #[cfg(not(feature = "management"))]
        anyhow::bail!("managed {directory} {key} {threshold:?} requires --features management");
    }
    if mode.as_deref() == Some("definition") {
        let path = args
            .next()
            .context("definition requires a definition file")?;
        let library = match args.next().as_deref() {
            None => None,
            Some("--library") => Some(PathBuf::from(
                args.next().context("--library requires a directory")?,
            )),
            Some(value) => anyhow::bail!("unsupported definition option {value:?}"),
        };
        ensure!(args.next().is_none(), "unexpected additional arguments");
        #[cfg(feature = "plugins")]
        return connect::run(Path::new(&path), library.as_deref(), &mut shutdown).await;
        #[cfg(not(feature = "plugins"))]
        anyhow::bail!("definition {path} ({library:?}) requires --features plugins");
    }
    if mode.as_deref() == Some("--state") {
        let directory = args.next().context("--state requires a directory")?;
        let hold = match args.next().as_deref() {
            None => false,
            Some("--hold-alerts") => true,
            Some(value) => anyhow::bail!("unsupported state option {value:?}"),
        };
        ensure!(args.next().is_none(), "unexpected additional arguments");
        #[cfg(feature = "persistence")]
        return persistence::run(Path::new(&directory), hold, &mut shutdown).await;
        #[cfg(not(feature = "persistence"))]
        anyhow::bail!("--state {directory} (hold={hold}) requires --features persistence");
    }
    let plugin_directory = if matches!(mode.as_deref(), Some("plugins" | "webhook" | "live")) {
        Some(PathBuf::from(
            args.next()
                .context("this mode requires a library directory")?,
        ))
    } else {
        None
    };
    let webhook_url = if mode.as_deref() == Some("webhook") {
        Some(args.next().context("webhook requires a destination URL")?)
    } else {
        None
    };
    let (http_port, sse_port) = if mode.as_deref() == Some("plugins") {
        let http = args
            .next()
            .map(|value| value.parse::<u16>())
            .transpose()
            .context("parse HTTP input port")?
            .unwrap_or(9080);
        let sse = args
            .next()
            .map(|value| value.parse::<u16>())
            .transpose()
            .context("parse SSE output port")?
            .unwrap_or(9081);
        ensure!(
            http != 0 && sse != 0 && http != sse,
            "HTTP and SSE ports must be nonzero and distinct"
        );
        (http, sse)
    } else {
        (9080, 9081)
    };
    let chain = if mode.as_deref() == Some("chain") {
        Some(match args.next().as_deref() {
            None => true,
            Some("--no-bootstrap") => false,
            Some(value) => anyhow::bail!("unsupported chain option {value:?}"),
        })
    } else {
        None
    };
    ensure!(args.next().is_none(), "unexpected additional arguments");
    let path = Path::new(if scenario == Scenario::Normalize {
        "encoded-inventory.json"
    } else {
        "inventory.json"
    });
    println!(
        "Starting Stockroom for {}. Press Ctrl-C to stop.",
        scenario.query().0,
    );
    let plugins = plugin_directory
        .as_deref()
        .filter(|_| mode.as_deref() == Some("plugins"))
        .map(|directory| (directory, http_port, sse_port));
    let (core, view, mut events, mut health) = build_application(path, scenario, plugins).await?;
    let work = async {
        if mode.as_deref() == Some("live") {
            let directory = plugin_directory.as_deref().context("missing library directory")?;
            #[cfg(feature = "plugins")]
            return network::watch_destination(&core, directory, &mut shutdown, &mut health).await;
            #[cfg(not(feature = "plugins"))]
            anyhow::bail!("live {} requires --features plugins", directory.display());
        }
        if let Some(url) = webhook_url {
            let directory = plugin_directory.as_deref().context("missing library directory")?;
            #[cfg(feature = "plugins")]
            network::add_webhook(&core, directory, &url).await?;
            #[cfg(not(feature = "plugins"))]
            anyhow::bail!("webhook {} {url} requires --features plugins", directory.display());
        }
        if plugins.is_some() {
            println!("Ready: HTTP input at 127.0.0.1:{http_port}; SSE output at 127.0.0.1:{sse_port}/events.");
        } else {
            println!("Ready. Watching {} for saved changes.", path.display());
        }
        if let Some(bootstrap) = chain {
            // Add the second query once the first one has an answer to start from.
            let mut results = view.clone();
            let rows = tokio::select! {
                biased;
                result = health.failed() => { result?; None }
                signal = shutdown.requested() => { signal?; None }
                ready = results.wait_for(|view| !view.rows().is_empty()) => {
                    Some(ready.context("low-stock view closed")?.rows().len())
                }
            };
            let Some(rows) = rows else {
                health.check()?;
                return Ok(());
            };
            let _count = add_low_stock_count(&core, bootstrap).await?;
            println!(
                "Added low-stock-count while low-stock had {rows} row{}.",
                if rows == 1 { "" } else { "s" }
            );
        }
        if let Some(events) = &mut events {
            loop {
                tokio::select! {
                    biased;
                    result = health.failed() => { result?; }
                    signal = shutdown.requested() => { signal?; break; }
                    event = events.recv() => {
                        let event = event.context("live result stream closed or lagged; rebuild the view")?;
                        println!("stream sequence {}: {} operations",
                            QueryChangeCodec::query_sequence(&event)?,
                            event.changes().operations().len());
                    }
                }
            }
        } else {
            tokio::select! {
                biased;
                result = health.failed() => result?,
                result = shutdown.requested() => result?,
            }
        }
        health.check()?;
        Ok(())
    }.await;
    finish(&core, work).await
}

#[cfg(test)]
mod tests {
    use super::*;

    type Events = Arc<std::sync::Mutex<Vec<(ComponentId, String)>>>;

    fn operation(name: &str) -> OperationScope {
        OperationScope::new(name, "stockroom-test", 1, None, CancellationToken::new())
    }

    fn initialize_context() -> InitializeContext {
        InitializeContext::new(operation("initialize"))
    }

    fn start_context() -> StartContext {
        StartContext::new(operation("start"))
    }

    fn stop_context() -> StopContext {
        StopContext::new(operation("stop"), StopMode::Drain)
    }

    struct LifecycleProbe {
        descriptor: ComponentDescriptor,
        events: Events,
    }

    impl LifecycleProbe {
        fn record(&self, event: String) {
            self.events
                .lock()
                .unwrap()
                .push((self.descriptor.id().clone(), event));
        }
    }

    #[async_trait]
    impl Component for LifecycleProbe {
        fn description(&self) -> drasi_lib::graph::ComponentDescription {
            drasi_lib::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        async fn initialize(&mut self, _context: &InitializeContext) -> anyhow::Result<()> {
            self.record("initialize".into());
            Ok(())
        }
        async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
            self.record("start".into());
            Ok(())
        }
        async fn pause(&mut self, _context: &PauseContext) -> anyhow::Result<()> {
            self.record("pause".into());
            Ok(())
        }
        async fn resume(&mut self, _context: &ResumeContext) -> anyhow::Result<()> {
            self.record("resume".into());
            Ok(())
        }
        async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
            self.record(format!("stop({:?})", context.mode()));
            Ok(())
        }
        async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
            self.record(format!(
                "dispose({:?}, {:?})",
                context.reason(),
                context.intent()
            ));
            Ok(())
        }
    }

    #[async_trait]
    impl Service for LifecycleProbe {
        async fn run(&mut self) -> anyhow::Result<()> {
            std::future::pending().await
        }
    }

    struct ProbeFactory {
        descriptor: FactoryDescriptor,
        events: Events,
    }

    #[async_trait]
    impl ComponentFactory for ProbeFactory {
        fn declare(
            &self,
            _context: &drasi_lib::graph::DeclareContext<'_>,
        ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
            Ok(drasi_lib::graph::InstanceDeclaration::undeclared())
        }
        fn descriptor(&self) -> &FactoryDescriptor {
            &self.descriptor
        }
        fn validate(&self, specification: &ComponentSpecification) -> anyhow::Result<()> {
            ensure!(
                specification.descriptor.ports().is_empty(),
                "probe has no ports"
            );
            Ok(())
        }
        async fn create(
            &self,
            context: ConstructionContext,
        ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
            Ok(ConstructedComponent::service(Box::new(LifecycleProbe {
                descriptor: context.specification.descriptor.clone(),
                events: self.events.clone(),
            })))
        }
    }

    async fn create_probe(
        core: &DrasiLib,
        name: ComponentName,
        factory: Arc<ProbeFactory>,
    ) -> anyhow::Result<ComponentHandle> {
        let requested_name = name.clone();
        let receipt = core
            .create_components(move |ids| {
                let specification = ComponentSpecification {
                    descriptor: descriptor(ids.allocate()?, &[])?,
                    role: ComponentRole::Service,
                    completion: None,
                    implementation: factory.descriptor.implementation.clone(),
                    configuration_version: 1,
                    configuration: Default::default(),
                    dependencies: Default::default(),
                };
                ComponentBatch::builder()
                    .component(requested_name, specification, factory)
                    .build()
            })
            .await?;
        cli::accepted_component(core, &receipt, &name).await
    }

    fn trace(events: &Events, id: &ComponentId) -> Vec<String> {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|(component, _)| component == id)
            .map(|(_, event)| event.clone())
            .collect()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn component_identity_and_lifecycle_are_separate() -> anyhow::Result<()> {
        let core = DrasiLib::builder()
            .with_id("stockroom-lifecycle")
            .build()
            .await?;
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let factory = Arc::new(ProbeFactory {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(
                    "stockroom.service/lifecycle-probe",
                    "1",
                )?,
                role: ComponentRole::Service,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: Default::default(),
            },
            events: events.clone(),
        });
        let original_name = ComponentName::try_new("alerts")?;
        let mut original_id = None;
        let work = async {
            let handle = create_probe(&core, original_name.clone(), factory.clone()).await?;
            let id = handle.id().clone();
            original_id = Some(id.clone());
            tokio::time::timeout(Duration::from_secs(5), handle.wait_created()).await??;
            core.start().await?;
            tokio::time::timeout(Duration::from_secs(5), handle.wait_started()).await??;
            let generation = handle.generation();
            core.graph_control()?
                .rename_component(&id, ComponentName::try_new("notifications")?)
                .await?;
            ensure!(core
                .graph_control()?
                .component_handle_by_name(&original_name)
                .is_err());
            ensure!(
                core.graph_control()?
                    .component_handle_by_id(&id)?
                    .generation()
                    == generation
            );
            let replacement = create_probe(&core, original_name.clone(), factory.clone()).await?;
            ensure!(
                replacement.id() != &id,
                "reusing a name must allocate a new identity"
            );
            let uuid_shaped_name = ComponentName::try_new(id.as_str())?;
            core.graph_control()?
                .rename_component(replacement.id(), uuid_shaped_name.clone())
                .await?;
            ensure!(
                core.graph_control()?
                    .component_handle_by_name(&uuid_shaped_name)?
                    .id()
                    == replacement.id()
            );
            ensure!(core.graph_control()?.component_handle_by_id(&id)?.id() == &id);
            handle.stop().await?;
            handle.start().await?;
            ensure!(
                core.graph_control()?
                    .component_handle_by_id(&id)?
                    .generation()
                    == generation,
                "stop/start retains the same object"
            );
            let trace = trace(&events, &id);
            ensure!(
                trace == ["initialize", "start", "stop(Drain)", "start"],
                "{trace:?}"
            );
            println!(
                "Renamed component {id}; reused 'alerts' for {}.",
                replacement.id()
            );
            Ok(())
        }
        .await;
        finish(&core, work).await?;
        let id = original_id.context("missing original probe identity")?;
        let trace = trace(&events, &id);
        ensure!(
            trace
                == [
                    "initialize",
                    "start",
                    "stop(Drain)",
                    "start",
                    "stop(Drain)",
                    "dispose(Shutdown, Preserve)"
                ],
            "{trace:?}"
        );
        println!("Lifecycle: {trace:?}");
        Ok(())
    }

    struct FailsLater {
        descriptor: ComponentDescriptor,
        fail: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Component for FailsLater {
        fn description(&self) -> drasi_lib::graph::ComponentDescription {
            drasi_lib::graph::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        drasi_lib::passive_component_lifecycle!();
    }

    #[async_trait]
    impl Service for FailsLater {
        async fn run(&mut self) -> anyhow::Result<()> {
            self.fail.notified().await;
            anyhow::bail!("injected destination failure")
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn health_reports_a_failure_even_after_stop_acknowledges_it() -> anyhow::Result<()> {
        let fail = Arc::new(tokio::sync::Notify::new());
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(query_factory()?)
            .with_id("health-test")
            .with_component_logging(component_logging()?)
            .with_components(
                ComponentBatch::builder()
                    .service(
                        ComponentName::try_new("destination")?,
                        Box::new(FailsLater {
                            descriptor: descriptor(component_id(766), &[])?,
                            fail: fail.clone(),
                        }),
                    )
                    .build()?,
            )
            .build()
            .await?;
        let work = async {
            let mut health = cli::Health::new(&core)?;
            core.start().await?;
            cli::wait_started(&core, "destination", Duration::from_secs(5)).await?;
            health.check()?;
            let control = core.graph_control()?;
            let mut observed = control.subscribe_observed();
            fail.notify_one();
            tokio::time::timeout(
                Duration::from_secs(5),
                observed.wait_for(|snapshot| {
                    snapshot
                        .components
                        .values()
                        .any(|component| component.failure.is_some())
                }),
            )
            .await??;
            core.graph_control()?
                .component_handle_by_name(&ComponentName::try_new("destination")?)?
                .stop()
                .await?;
            ensure!(core
                .graph_control()?
                .component_handle_by_name(&ComponentName::try_new("destination")?)?
                .observed()?
                .failure
                .is_none());
            let error = health
                .check()
                .expect_err("retained failure must be reported");
            let messages = cli::error_messages(&error).join("\n");
            ensure!(
                messages.contains("component 'destination' failed"),
                "{messages}"
            );
            ensure!(
                messages.contains("injected destination failure"),
                "{messages}"
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    struct FlakyReaction {
        descriptor: ComponentDescriptor,
        failures: usize,
        delivered: watch::Sender<usize>,
    }

    #[async_trait]
    impl Component for FlakyReaction {
        fn description(&self) -> ComponentDescription {
            alert_declaration().relations
        }

        fn claims(&self) -> InstanceClaims {
            alert_declaration().claims()
        }

        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }

        drasi_lib::passive_component_lifecycle!();
    }

    #[async_trait]
    impl Reaction for FlakyReaction {
        fn completion(&self) -> ReactionCompletion {
            ReactionCompletion::Handled
        }

        async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
            if self.failures > 0 {
                self.failures -= 1;
                anyhow::bail!("destination offline");
            }
            self.delivered.send_modify(|count| *count += 1);
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn health_reports_retries_and_recovery_without_failing() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(8)).await?;
        let (query, _readiness) = low_stock_query()?;
        let (delivered, mut deliveries) = watch::channel(0);
        let schema = QueryChangeCodec::schema().descriptor().clone();
        let reaction = FlakyReaction {
            descriptor: descriptor(component_id(759), &[("in", PortDirection::Input, schema)])?,
            failures: 2,
            delivered,
        };
        let mut batch = query
            .add(ComponentBatch::builder(), "low-stock")?
            .source(
                ComponentName::try_new("inventory")?,
                Box::new(Inventory::new(&path)?),
            )
            .reaction(ComponentName::try_new("alerts")?, Box::new(reaction));
        for (name, producer, subscriber) in [
            ("inventory", component_id(758), component_id(757)),
            ("low-stock", component_id(757), component_id(759)),
        ] {
            batch = batch
                .bind_stream(
                    endpoint(producer.clone(), "out")?,
                    StreamId::try_new(format!("{name}/out"))?,
                )
                .connect(
                    EdgeDefinition::new(endpoint(producer, "out")?, endpoint(subscriber, "in")?),
                    Box::new(BoundedPipeConfig { capacity: 8 }),
                );
        }
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_component_logging(component_logging()?)
            .with_id("retry-test")
            .with_components(batch.build()?)
            .build()
            .await?;
        let work = async {
            let mut health = cli::Health::new(&core)?;
            core.start().await?;
            for name in ["inventory", "low-stock", "alerts"] {
                cli::wait_started(&core, name, Duration::from_secs(5)).await?;
            }
            // Lowering stock sends the first change; the reaction fails twice, then succeeds.
            save(&path, &inventory(3)).await?;
            tokio::time::timeout(
                Duration::from_secs(10),
                deliveries.wait_for(|count| *count > 0),
            )
            .await??;
            health.check()?;
            ensure!(
                health.notices.iter().any(|notice| notice
                    .starts_with("component 'alerts' is retrying")
                    && notice.contains("destination offline")),
                "{:?}",
                health.notices
            );
            ensure!(
                health
                    .notices
                    .iter()
                    .any(|notice| notice == "component 'alerts' recovered"),
                "{:?}",
                health.notices
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_missing_connection_is_valid_and_can_be_connected_later() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        tokio::fs::write(&path, "[]").await?;
        let (query, readiness) = low_stock_query()?;
        let (view, mut reader) = watch::channel(ResultView::default());
        let core = DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_query_factory(query_factory()?)
            .with_id("missing-connection-test")
            .with_component_logging(component_logging()?)
            .with_components(
                query
                    .add(ComponentBatch::builder(), "low-stock")?
                    .source(
                        ComponentName::try_new("inventory")?,
                        Box::new(Inventory::new(&path)?),
                    )
                    .reaction(
                        ComponentName::try_new("alerts")?,
                        Box::new(Alerts {
                            descriptor: descriptor(
                                component_id(759),
                                &[(
                                    "in",
                                    PortDirection::Input,
                                    QueryChangeCodec::schema().descriptor().clone(),
                                )],
                            )?,
                            label: "low-stock".into(),
                            view,
                            output: tokio::io::stdout(),
                            audit: false,
                            reorders: false,
                            display: true,
                        }),
                    )
                    .bind_stream(
                        endpoint(component_id(758), "out")?,
                        StreamId::try_new("inventory/out")?,
                    )
                    .bind_stream(
                        endpoint(component_id(757), "out")?,
                        StreamId::try_new("low-stock/out")?,
                    )
                    .connect(
                        EdgeDefinition::new(
                            endpoint(component_id(757), "out")?,
                            endpoint(component_id(759), "in")?,
                        ),
                        Box::new(BoundedPipeConfig { capacity: 8 }),
                    )
                    .build()?,
            )
            .build()
            .await?;
        let work = async {
            let mut health = cli::Health::new(&core)?;
            core.start().await?;
            // An unconnected declaration is valid: every component starts and
            // nothing waits, but inventory changes reach no query.
            for component in ["inventory", "low-stock", "alerts"] {
                cli::wait_started(&core, component, Duration::from_secs(5)).await?;
            }
            let source = core
                .graph_control()?
                .component_handle_by_name(&ComponentName::try_new("inventory")?)?
                .observed()?;
            ensure!(source.waiting_for.is_empty(), "{source:?}");
            health.check()?;
            let current = core.configuration()?;
            let mut desired = current.desired.clone();
            desired.topology.relationships.push(DesiredRelationship {
                definition: EdgeDefinition::new(
                    endpoint(component_id(758), "out")?,
                    endpoint(component_id(757), "in")?,
                ),
                pipe: DesiredPipe::Bounded { capacity: 8 },
                policy: RelationshipPolicy::default(),
            });
            // The operations from the accepted configuration to `desired`.
            let change = drasi_lib::management::configuration_change(
                &current,
                &desired,
                "connect-inventory",
                &[],
                Vec::new(),
            )?
            .context("the connection changes the configuration")?;
            let receipt = core
                .apply_operations(
                    current.revision,
                    "connect-inventory",
                    &change.operations,
                    Vec::new(),
                )
                .await?;
            ensure!(receipt.revision == current.revision + 1);
            for component in ["inventory", "low-stock", "alerts"] {
                cli::wait_started(&core, component, Duration::from_secs(5)).await?;
            }
            readiness.wait_ready(&core).await?;
            save(&path, &inventory(3)).await?;
            expect_view(
                &mut reader,
                vec![serde_json::json!({"sku": "bolts", "quantity": 3})],
            )
            .await?;
            health.check()?;
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    fn inventory(quantity: i64) -> serde_json::Value {
        serde_json::json!([{
            "sku": "bolts", "quantity": quantity, "minimum": 5, "warehouse": "west"
        }])
    }

    async fn save(path: &Path, data: &serde_json::Value) -> anyhow::Result<()> {
        tokio::fs::write(path, serde_json::to_vec(data)?).await?;
        Ok(())
    }

    async fn expect_view(
        reader: &mut watch::Receiver<ResultView>,
        expected: Vec<serde_json::Value>,
    ) -> anyhow::Result<()> {
        tokio::time::timeout(
            Duration::from_secs(5),
            reader.wait_for(|view| view.rows() == expected),
        )
        .await
        .with_context(|| format!("expected view {expected:?}"))??;
        Ok(())
    }

    async fn file_changes(scenario: Scenario) -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(8)).await?;
        let (core, mut view) = start(&path, scenario).await?;
        let work = async {
            if matches!(scenario, Scenario::Totals) {
                expect_view(
                    &mut view,
                    vec![serde_json::json!({"warehouse": "west", "total": 8.0})],
                )
                .await?;
            } else {
                ensure!(
                    view.borrow().rows().is_empty(),
                    "startup invented a low-stock row"
                );
            }
            for quantity in [3, 2, 8, 3] {
                save(&path, &inventory(quantity)).await?;
                let expected = if matches!(scenario, Scenario::Totals) {
                    vec![serde_json::json!({"warehouse": "west", "total": quantity as f64})]
                } else if quantity < 5 {
                    vec![serde_json::json!({"sku": "bolts", "quantity": quantity})]
                } else {
                    vec![]
                };
                expect_view(&mut view, expected.clone()).await?;
            }
            save(&path, &serde_json::json!([])).await?;
            let expected = if matches!(scenario, Scenario::Totals) {
                vec![serde_json::json!({"warehouse": "west", "total": 0.0})]
            } else {
                vec![]
            };
            expect_view(&mut view, expected.clone()).await?;
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn saved_file_changes_update_and_retract_rows() -> anyhow::Result<()> {
        file_changes(Scenario::LowStock).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn warehouse_totals_follow_saved_file_changes() -> anyhow::Result<()> {
        file_changes(Scenario::Totals).await
    }

    /// The merge lesson: both sources pass through the source-time merge, which
    /// holds each change until it may release it in time order, here at most
    /// five seconds, and the joined answer still follows both files.
    #[tokio::test(flavor = "current_thread")]
    async fn merged_join_releases_held_changes() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        let catalog = directory.path().join("catalog.json");
        save(&path, &inventory(8)).await?;
        save(
            &catalog,
            &serde_json::json!([{"code":"west","name":"West warehouse"}]),
        )
        .await?;
        let (core, mut view) = start(&path, Scenario::Merge).await?;
        let work = async {
            let wait = |expected: Vec<serde_json::Value>,
                        view: &mut watch::Receiver<ResultView>| {
                let mut view = view.clone();
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(15),
                        view.wait_for(|current| current.rows() == expected),
                    )
                    .await
                    .with_context(|| format!("expected merged view {expected:?}"))??;
                    anyhow::Ok(())
                }
            };
            save(&path, &inventory(3)).await?;
            let saved = std::time::Instant::now();
            wait(
                vec![serde_json::json!({
                    "sku":"bolts","quantity":3,"warehouse":"West warehouse"
                })],
                &mut view,
            )
            .await?;
            ensure!(
                saved.elapsed() >= Duration::from_secs(1),
                "the merge released the change without holding it"
            );
            save(&path, &inventory(8)).await?;
            wait(vec![], &mut view).await
        }
        .await;
        finish(&core, work).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn joined_view_changes_when_either_file_changes() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        let catalog = directory.path().join("catalog.json");
        save(&path, &inventory(3)).await?;
        save(
            &catalog,
            &serde_json::json!([{"code":"west","name":"West warehouse"}]),
        )
        .await?;
        let (core, mut view) = start(&path, Scenario::Join).await?;
        let work = async {
            expect_view(
                &mut view,
                vec![serde_json::json!({
                    "sku":"bolts","quantity":3,"warehouse":"West warehouse"
                })],
            )
            .await?;
            save(
                &catalog,
                &serde_json::json!([{"code":"west","name":"West depot"}]),
            )
            .await?;
            expect_view(
                &mut view,
                vec![serde_json::json!({
                    "sku":"bolts","quantity":3,"warehouse":"West depot"
                })],
            )
            .await?;
            save(&path, &inventory(8)).await?;
            expect_view(&mut view, vec![]).await
        }
        .await;
        finish(&core, work).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sustained_condition_fires_without_another_edit() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(3)).await?;
        let (core, mut view) = start(&path, Scenario::Sustained).await?;
        let work = async {
            ensure!(
                tokio::time::timeout(
                    Duration::from_millis(500),
                    view.wait_for(|view| !view.0.is_empty())
                )
                .await
                .is_err(),
                "sustained condition fired early"
            );
            tokio::time::timeout(
                Duration::from_secs(8),
                view.wait_for(|view| !view.0.is_empty()),
            )
            .await??;
            save(&path, &inventory(8)).await?;
            expect_view(&mut view, vec![]).await
        }
        .await;
        finish(&core, work).await
    }

    #[cfg(feature = "normalize")]
    #[tokio::test(flavor = "current_thread")]
    async fn normalization_uses_the_payload_quantity() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("encoded-inventory.json");
        let mut data = inventory(8);
        data[0]["payload"] = serde_json::json!(r#"{"quantity":3}"#);
        save(&path, &data).await?;
        let (core, mut view) = start(&path, Scenario::Normalize).await?;
        let work = async {
            expect_view(
                &mut view,
                vec![serde_json::json!({"sku":"bolts","quantity":3})],
            )
            .await?;
            data[0]["payload"] = serde_json::json!(r#"{"quantity":8}"#);
            save(&path, &data).await?;
            expect_view(&mut view, vec![]).await
        }
        .await;
        finish(&core, work).await
    }

    #[cfg(feature = "normalize")]
    #[tokio::test(flavor = "current_thread")]
    async fn normalization_enforces_the_documented_size_and_depth_limits() -> anyhow::Result<()> {
        let oversized = serde_json::json!({"quantity":3,"padding":"x".repeat(65_536)}).to_string();
        let mut deep = serde_json::json!(0);
        for _ in 0..12 {
            deep = serde_json::json!({"nested":deep});
        }
        let too_deep = serde_json::json!({"quantity":3,"deep":deep}).to_string();
        for (payload, expected) in
            [(oversized, "maximum allowed size"), (too_deep, "JSON nesting depth")]
        {
            let product = Product {
                sku: "bolts".into(),
                quantity: 8,
                minimum: 5,
                warehouse: "west".into(),
                payload: Some(payload),
            };
            let mut model = normalization()?;
            model.initialize(&initialize_context()).await?;
            // The graph assigns every output an incarnation at start.
            let incarnations =
                drasi_lib::test_support::lifecycle_contexts::incarnations([PortId::try_new(
                    "out",
                )?]);
            model
                .start(&start_context().with_output_incarnations(incarnations))
                .await?;
            let error = model
                .transform(InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in")?,
                    envelope: GraphChangeCodec::encode_change(
                        SourceChange::Insert {
                            element: product.element(1),
                        },
                        StreamId::try_new("inventory/out")?,
                        1,
                        None,
                    )?,
                })
                .await
                .expect_err("the configured limit must reject this input");
            model.stop(&stop_context()).await?;
            ensure!(format!("{error:#}").contains(expected), "{error:#}");
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn filtered_total_retracts_its_empty_group() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(3)).await?;
        let (core, mut view) = start(&path, Scenario::NonemptyTotals).await?;
        let work = async {
            expect_view(
                &mut view,
                vec![serde_json::json!({"warehouse":"west","total":3.0})],
            )
            .await?;
            save(&path, &serde_json::json!([])).await?;
            expect_view(&mut view, vec![]).await
        }
        .await;
        finish(&core, work).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn east_group_contrast_preserves_the_west_group() -> anyhow::Result<()> {
        for scenario in [Scenario::Totals, Scenario::NonemptyTotals] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("inventory.json");
            let west = serde_json::json!({"warehouse":"west","total":8.0});
            save(&path, &inventory(8)).await?;
            let (core, mut view) = start(&path, scenario).await?;
            let work = async {
                expect_view(&mut view, vec![west.clone()]).await?;
                let mut both = inventory(8);
                both.as_array_mut()
                    .expect("inventory array")
                    .push(serde_json::json!({
                        "sku":"washers","quantity":3,"minimum":5,"warehouse":"east"
                    }));
                save(&path, &both).await?;
                expect_view(
                    &mut view,
                    vec![serde_json::json!({"warehouse":"east","total":3.0}), west.clone()],
                )
                .await?;
                save(&path, &inventory(8)).await?;
                let expected = if scenario == Scenario::Totals {
                    vec![serde_json::json!({"warehouse":"east","total":0.0}), west.clone()]
                } else {
                    vec![west.clone()]
                };
                expect_view(&mut view, expected).await
            }
            .await;
            finish(&core, work).await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn late_query_bootstraps_from_upstream() -> anyhow::Result<()> {
        for bootstrap in [true, false] {
            let directory = tempfile::tempdir()?;
            let path = directory.path().join("inventory.json");
            save(&path, &inventory(3)).await?;
            let (core, mut view, _, _) = build_application(&path, Scenario::LowStock, None).await?;
            let work = async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    view.wait_for(|view| !view.rows().is_empty()),
                )
                .await??;
                let mut count = add_low_stock_count(&core, bootstrap).await?;
                // A changed row: only a count that started empty sees it as new.
                save(&path, &inventory(2)).await?;
                if bootstrap {
                    tokio::time::sleep(Duration::from_millis(1000)).await;
                    assert!(!count.has_changed()?, "the bootstrapped count changed");
                    // The restock removes the row the count loaded at its start.
                    save(&path, &inventory(8)).await?;
                }
                tokio::time::timeout(Duration::from_secs(5), count.changed()).await??;
                let items = if bootstrap { 0 } else { 1 };
                assert_eq!(
                    count.borrow().rows(),
                    [serde_json::json!({ "items": items })]
                );
                Ok::<_, anyhow::Error>(())
            }
            .await;
            finish(&core, work).await?;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn live_stream_preserves_before_and_after() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(8)).await?;
        let (core, mut view, events, _) = build_application(&path, Scenario::Stream, None).await?;
        let mut events = events.context("stream mode did not create its live results")?;
        let work = async {
            save(&path, &inventory(3)).await?;
            let added = tokio::time::timeout(Duration::from_secs(5), events.recv()).await??;
            ensure!(reorder_messages(&added, &ResultView::default())?.contains("reorder created"));
            expect_view(
                &mut view,
                vec![serde_json::json!({"sku":"bolts","quantity":3})],
            )
            .await?;
            let previous = view.borrow().clone();
            save(&path, &inventory(2)).await?;
            let updated = tokio::time::timeout(Duration::from_secs(5), events.recv()).await??;
            let message = reorder_messages(&updated, &previous)?;
            ensure!(message.contains(r#""quantity":3"#) && message.contains(r#""quantity":2"#));
            save(&path, &inventory(8)).await?;
            let deleted = tokio::time::timeout(Duration::from_secs(5), events.recv()).await??;
            ensure!(reorder_messages(&deleted, &view.borrow())?.contains("reorder cancelled"));
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    #[test]
    fn batch_graph_identity_is_the_public_constant() -> anyhow::Result<()> {
        ensure!(ComponentBatch::builder().build()?.definition.graph_id == ComponentBatch::GRAPH_ID);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn audit_preserves_results_and_context() -> anyhow::Result<()> {
        file_changes(Scenario::Audit).await
    }

    #[cfg(feature = "callbacks")]
    #[tokio::test(flavor = "current_thread")]
    async fn application_callback_updates_the_view() -> anyhow::Result<()> {
        file_changes(Scenario::Callback).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn file_changes_work_on_a_multithreaded_executor() -> anyhow::Result<()> {
        file_changes(Scenario::LowStock).await
    }

    #[tokio::test(flavor = "current_thread")]
    async fn invalid_file_keeps_last_valid_inventory() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(3)).await?;
        let mut source = Inventory::new(&path)?;
        source.initialize(&initialize_context()).await?;
        source.start(&start_context()).await?;
        source.pending.clear();
        tokio::fs::write(&path, "[").await?;
        ensure!(source.reload().await.is_err());
        ensure!(source.current["bolts"].quantity == 3 && source.pending.is_empty());
        save(&path, &inventory(2)).await?;
        source.reload().await?;
        ensure!(matches!(
            source.pending.front(),
            Some(SourceChange::Replace { .. })
        ));
        source.stop(&stop_context()).await?;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stop_start_preserves_unemitted_file_changes() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        save(&path, &inventory(3)).await?;
        let mut source = Inventory::new(&path)?;
        source.initialize(&initialize_context()).await?;
        source.start(&start_context()).await?;
        source.stop(&stop_context()).await?;
        source.start(&start_context()).await?;
        let output = tokio::time::timeout(Duration::from_secs(1), source.next())
            .await??
            .context("file source unexpectedly exhausted")?;
        ensure!(output.envelope.system().sequence() == 1);
        ensure!(matches!(
            GraphChangeCodec::decode_changes(&output.envelope)?.as_slice(),
            [SourceChange::Insert { .. }]
        ));
        source.stop(&stop_context()).await?;
        Ok(())
    }

    #[test]
    fn unchanged_file_emits_nothing_and_duplicate_skus_reject() -> anyhow::Result<()> {
        let data = inventory(3);
        let snapshot = parse_inventory(&data.to_string())?;
        ensure!(inventory_changes(&snapshot, &snapshot, 1).is_empty());
        let duplicate = serde_json::json!([data[0], data[0]]);
        ensure!(parse_inventory(&duplicate.to_string()).is_err());
        ensure!(parse_inventory(r#"[{"sku":"bolts","quantity":3}]"#).is_err());
        Ok(())
    }

    #[test]
    fn full_snapshot_replacement_removes_payload_without_changing_identity() -> anyhow::Result<()> {
        let mut with_payload = inventory(3);
        with_payload[0]["payload"] = serde_json::json!(r#"{"quantity":2}"#);
        let previous = parse_inventory(&with_payload.to_string())?;
        let current = parse_inventory(&inventory(3).to_string())?;
        let Element::Node {
            metadata: before_metadata,
            properties: before_properties,
        } = previous["bolts"].element(1)
        else {
            anyhow::bail!("original product must be a node");
        };
        ensure!(before_properties.get("payload").is_some());
        let mut changes = inventory_changes(&previous, &current, 2);
        ensure!(changes.len() == 1);
        let change = changes.pop_front().context("missing replacement")?;
        let SourceChange::Replace { element } = &change else {
            anyhow::bail!("an authoritative changed row must replace its previous image");
        };
        let Element::Node {
            metadata,
            properties,
        } = element
        else {
            anyhow::bail!("product must remain a node");
        };
        ensure!(metadata.reference == before_metadata.reference);
        ensure!(properties.get("payload").is_none());
        let envelope =
            GraphChangeCodec::encode_change(change, StreamId::try_new("inventory/out")?, 2, None)?;
        let decoded = GraphChangeCodec::decode_changes(&envelope)?;
        ensure!(matches!(
            decoded.as_slice(),
            [SourceChange::Replace {
                element: Element::Node { metadata, properties }
            }] if metadata.reference == ElementReference::new("inventory", "bolts")
                && properties.get("payload").is_none()
        ));
        ensure!(inventory_changes(&current, &current, 3).is_empty());
        Ok(())
    }

    #[test]
    fn equal_rows_keep_distinct_identities_and_deletes_need_no_image() -> anyhow::Result<()> {
        let projector = ResultNodeProjector::try_new("low-stock/out", None)?;
        let first = QueryChangeCodec::encode_row(&projector, 1, &Default::default(), 1)?;
        let second = QueryChangeCodec::encode_row(&projector, 2, &Default::default(), 1)?;
        let envelope = |sequence, operations| -> anyhow::Result<ChangeEnvelope> {
            let stream = StreamId::try_new("low-stock/out")?;
            Ok(ChangeEnvelope::new(
                emission_id(&stream, sequence)?,
                ChangeSet::try_new(
                    ChangeSetId::try_new("test", sequence.to_be_bytes().to_vec().into())?,
                    QueryChangeCodec::schema().descriptor().clone(),
                    operations,
                )?,
                SystemMetadata::new(stream, sequence),
            ))
        };
        let mut view = ResultView::default();
        view.apply(&envelope(
            1,
            vec![
                ChangeOperation::Added {
                    ordinal: 0,
                    after: first.clone(),
                },
                ChangeOperation::Added {
                    ordinal: 1,
                    after: second.clone(),
                },
            ],
        )?)?;
        ensure!(view.0.len() == 2, "equal values must not collapse two rows");
        view.apply(&envelope(
            2,
            vec![ChangeOperation::Deleted {
                ordinal: 0,
                identity: first.reference().clone(),
                before: None,
            }],
        )?)?;
        ensure!(view.0.len() == 1 && view.0.contains_key(second.identity()));
        Ok(())
    }
}
