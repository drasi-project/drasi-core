// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query API of the engine, as far as the use cases use it, over the component.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use drasi_continuous_model_query::continuous_query::ContinuousQuery as Component;
use drasi_contracts::contract::{
    graph_side::GraphSide,
    prelude::{Change, Error, GraphTime, IndexHandle, Item, Node, Relation, SourceTime},
    testing::LoneComponent,
};
use drasi_query_ast::{api::QueryParser, ast::ProjectionClause};
use engine::{
    evaluation::{
        context::QueryVariables, functions::FunctionRegistry, variable_value::VariableValue,
    },
    in_memory_index::in_memory_session::in_memory_index_set,
    interface::{
        ElementArchiveIndex, ElementIndex, FutureQueue, IndexSet, QueryBuilderError, ResultIndex,
        SessionControl,
    },
    middleware::{MiddlewareContainer, MiddlewareTypeRegistry, SourceMiddlewarePipeline},
    models::SourceMiddlewareConfig,
    models::{
        Element, ElementPropertyMap, ElementReference, ElementValue, QueryJoin, SourceChange,
    },
};
use serde_json::json;

/// One row that changed, in the words of the engine. The component sends the net
/// change of a row, so an aggregated row that comes is an `Aggregation` without a
/// `before`.
#[derive(Debug, Clone)]
pub enum Answer {
    Adding {
        after: QueryVariables,
        row_signature: u64,
    },
    Updating {
        before: QueryVariables,
        after: QueryVariables,
        row_signature: u64,
    },
    Removing {
        before: QueryVariables,
        row_signature: u64,
    },
    Aggregation {
        before: Option<QueryVariables>,
        after: QueryVariables,
        grouping_keys: Vec<String>,
        default_before: bool,
        default_after: bool,
        row_signature: u64,
    },
    Noop,
}

impl Answer {
    fn new(change: &Change, aggregates: bool) -> Self {
        let row_signature = u64::from_str_radix(change.id(), 16).unwrap();
        let columns = |item: &Item| -> QueryVariables {
            let properties = item.properties();
            let columns = properties
                .iter()
                .map(|(name, value)| (name.into(), value.as_ref().into()));
            columns.collect()
        };
        match (change.before().map(columns), change.item().map(columns)) {
            (before, Some(after)) if aggregates => Self::Aggregation {
                default_before: before.is_none(),
                before,
                after,
                grouping_keys: Vec::new(),
                default_after: false,
                row_signature,
            },
            (None, Some(after)) => Self::Adding {
                after,
                row_signature,
            },
            (Some(before), Some(after)) => Self::Updating {
                before,
                after,
                row_signature,
            },
            (Some(before), None) => Self::Removing {
                before,
                row_signature,
            },
            (None, None) => Self::Noop,
        }
    }

    pub fn row_signature(&self) -> u64 {
        match self {
            Self::Adding { row_signature, .. }
            | Self::Updating { row_signature, .. }
            | Self::Removing { row_signature, .. }
            | Self::Aggregation { row_signature, .. } => *row_signature,
            Self::Noop => 0,
        }
    }

    /// Compares the row before and the row after, and not how the engine came to
    /// them. A `before` that is only a default says nothing about a row. A group that
    /// became empty has no row in the component.
    pub fn data_eq(&self, expected: &Self) -> bool {
        let (before, after) = self.sides();
        let (expected_before, mut expected_after) = expected.sides();
        if after.is_none() && expected.is_an_empty_group() {
            expected_after = None;
        }
        let same_before = match expected {
            Self::Aggregation {
                default_before: true,
                ..
            } => true,
            _ => before == expected_before,
        };
        same_before && after == expected_after
    }

    /// Whether each aggregate of a group is what it is without items. `default_after`
    /// does not say it: it is there for some groups that have items, and it is not
    /// there for some that have none.
    fn is_an_empty_group(&self) -> bool {
        let Self::Aggregation {
            after,
            grouping_keys,
            ..
        } = self
        else {
            return false;
        };
        let is_a_key = |name: &str| grouping_keys.iter().any(|key| key == name);
        let mut aggregates = after.iter().filter(|(name, _)| !is_a_key(name));
        !grouping_keys.is_empty()
            && aggregates.all(|(_, value)| value.is_null() || value.as_f64() == Some(0.0))
    }

    fn sides(&self) -> (Option<QueryVariables>, Option<QueryVariables>) {
        let (before, after) = match self {
            Self::Adding { after, .. } => (None, Some(after)),
            Self::Updating { before, after, .. } => (Some(before), Some(after)),
            Self::Removing { before, .. } => (Some(before), None),
            Self::Aggregation { before, after, .. } => (before.as_ref(), Some(after)),
            Self::Noop => (None, None),
        };
        (before.map(as_in_a_row), after.map(as_in_a_row))
    }
}

/// The values as a row holds them: some types of the engine become a text there.
fn as_in_a_row(columns: &QueryVariables) -> QueryVariables {
    let columns = columns.iter().map(|(name, value)| {
        let value: ElementValue = value.try_into().unwrap();
        (name.clone(), VariableValue::from(&value))
    });
    columns.collect()
}

impl PartialEq for Answer {
    fn eq(&self, other: &Self) -> bool {
        self.data_eq(other)
    }
}

/// The names of the sources in the use cases. Each is an input of the query.
const INPUTS: [&str; 22] = [
    "Contoso.Facilities",
    "Contoso.HumanResources",
    "Contoso.PhysicalOperations",
    "Contoso.RetailOperations",
    "OrderItem",
    "PRODUCT_TO_ORDER_ITEM",
    "Product",
    "REVIEW_TO_PRODUCT",
    "Reflex.CRM",
    "Reflex.Dales",
    "Reflex.FACILITIES",
    "Reflex.Sales",
    "Review",
    "dapr_source",
    "disconnected",
    "facilities",
    "iot",
    "products",
    "source1",
    "temporal-retraction",
    "test",
    "test_source",
];

pub struct QueryBuilder {
    text: String,
    parser: Arc<dyn QueryParser>,
    joins: Vec<QueryJoin>,
    registry: Arc<MiddlewareTypeRegistry>,
    middleware: Vec<Arc<SourceMiddlewareConfig>>,
    pipelines: HashMap<String, Vec<Arc<str>>>,
}

impl QueryBuilder {
    pub fn new(text: impl Into<String>, parser: Arc<dyn QueryParser>) -> Self {
        Self {
            text: text.into(),
            parser,
            joins: Vec::new(),
            registry: Arc::default(),
            middleware: Vec::new(),
            pipelines: HashMap::new(),
        }
    }

    pub fn with_function_registry(self, _: Arc<FunctionRegistry>) -> Self {
        self
    }

    pub fn with_element_index(self, _: Arc<dyn ElementIndex>) -> Self {
        self
    }

    pub fn with_archive_index(self, _: Arc<dyn ElementArchiveIndex>) -> Self {
        self
    }

    pub fn with_result_index(self, _: Arc<dyn ResultIndex>) -> Self {
        self
    }

    pub fn with_future_queue(self, _: Arc<dyn FutureQueue>) -> Self {
        self
    }

    pub fn with_session_control(self, _: Arc<dyn SessionControl>) -> Self {
        self
    }

    pub fn with_joins(mut self, joins: Vec<QueryJoin>) -> Self {
        self.joins.extend(joins);
        self
    }

    pub fn with_middleware_registry(mut self, registry: Arc<MiddlewareTypeRegistry>) -> Self {
        self.registry = registry;
        self
    }

    pub fn with_source_middleware(mut self, middleware: Arc<SourceMiddlewareConfig>) -> Self {
        self.middleware.push(middleware);
        self
    }

    pub fn with_namespace_pipeline(
        mut self,
        namespace: impl Into<String>,
        pipeline: &[String],
    ) -> Self {
        let pipeline = pipeline.iter().map(|name| name.as_str().into()).collect();
        self.pipelines.insert(namespace.into(), pipeline);
        self
    }

    pub async fn build(self) -> ContinuousQuery {
        self.try_build().await.unwrap()
    }

    pub async fn try_build(self) -> Result<ContinuousQuery, Error> {
        let container = MiddlewareContainer::new(&self.registry, self.middleware);
        let container = container.map_err(QueryBuilderError::from)?;
        let mut pipelines = HashMap::new();
        for (namespace, pipeline) in self.pipelines {
            let pipeline = SourceMiddlewarePipeline::new(&container, pipeline)?;
            pipelines.insert(namespace, pipeline);
        }

        let joins = self.joins.iter().map(|join| {
            let keys = join.keys.iter();
            let keys = keys.map(|key| json!({ "label": key.label, "property": key.property }));
            json!({ "id": join.id, "keys": keys.collect::<Vec<_>>() })
        });
        let joins: Vec<_> = joins.collect();
        let IndexSet {
            element_index: elements,
            archive_index: archive,
            result_index: results,
            future_queue: delayed,
            session_control,
        } = in_memory_index_set(true);
        let index = IndexHandle {
            elements: elements.clone(),
            archive: Some(archive),
            results,
            delayed: delayed.clone(),
        };
        let settings = json!({ "query": self.text, "joins": joins });
        let graph = LoneComponent::with_index::<Component>(settings, index, session_control)?;
        let mut graph = graph.with_inputs(INPUTS)?;
        graph.start().await?;

        let query = self.parser.parse(&self.text)?;
        let last = query.parts.last().map(|part| &part.return_clause);
        Ok(ContinuousQuery {
            delayed,
            graph,
            elements,
            pipelines,
            aggregates: matches!(last, Some(ProjectionClause::GroupBy { .. })),
            clock: Mutex::new(None),
            seen: Mutex::new(0),
        })
    }
}

pub struct DueFutureResult {
    pub results: Vec<Answer>,
}

pub struct ContinuousQuery {
    delayed: Arc<dyn FutureQueue>,
    graph: LoneComponent,
    elements: Arc<dyn ElementIndex>,
    pipelines: HashMap<String, SourceMiddlewarePipeline>,
    /// Whether the text ends with an aggregation.
    aggregates: bool,
    clock: Mutex<Option<Arc<AtomicU64>>>,
    /// The records of the component that were read.
    seen: Mutex<usize>,
}

impl ContinuousQuery {
    pub async fn process_source_change(&self, change: SourceChange) -> Result<Vec<Answer>, Error> {
        self.set_the_clock();
        let (SourceChange::Insert { element }
        | SourceChange::Replace { element }
        | SourceChange::Update { element, .. }) = &change
        else {
            return self.steps(vec![change]).await;
        };
        let source = element.reference().namespace.as_ref();
        let changes = match self.pipelines.get(source) {
            Some(pipeline) => pipeline.process(change, self.elements.clone()).await?,
            None => vec![change],
        };
        self.steps(changes).await
    }

    /// Does all delayed work that has an entry, whatever its time is.
    pub async fn process_due_futures(&self) -> Result<Option<DueFutureResult>, Error> {
        let Some(due) = self.delayed.peek_due_time().await? else {
            return Ok(None);
        };
        let side = self.graph.side();
        side.set_graph_time(side.graph_time().max(GraphTime::from_millis(due)));
        self.graph.advance(Duration::ZERO).await?;
        let results = self.unseen().into_iter().flatten().collect();
        Ok(Some(DueFutureResult { results }))
    }

    pub async fn set_future_consumer(&self, futures: Arc<AutoFutureQueueConsumer>) {
        *self.clock.lock().unwrap() = futures.now_override.clone();
    }

    fn set_the_clock(&self) {
        if let Some(clock) = &*self.clock.lock().unwrap() {
            let now = GraphTime::from_millis(clock.load(Ordering::Relaxed));
            self.graph.side().set_graph_time(now);
        }
    }

    /// One step for each change, as the engine answers each on its own.
    async fn steps(&self, changes: Vec<SourceChange>) -> Result<Vec<Answer>, Error> {
        for change in changes {
            let (port, change) = self.whole(change).await?;
            self.graph.step(&port, change).await?;
        }
        Ok(self.unseen().into_iter().flatten().collect())
    }

    /// The answers of each record since the last call.
    fn unseen(&self) -> Vec<Vec<Answer>> {
        let records = self.graph.side().records("out");
        let mut seen = self.seen.lock().unwrap();
        let unseen = records[*seen..].iter();
        let answer = |change| Answer::new(change, self.aggregates);
        let answers = unseen.map(|changes| changes.iter().map(answer).collect());
        *seen = records.len();
        answers.collect()
    }

    /// The change with its whole item, as a source sends it, and the IN port.
    async fn whole(&self, change: SourceChange) -> Result<(String, Change), Error> {
        let (element, is_insert) = match change {
            SourceChange::Insert { element } => (element, true),
            SourceChange::Replace { element } => (element, false),
            SourceChange::Update {
                mut element,
                removed_properties,
            } => {
                let before = self.elements.get_element(element.reference()).await?;
                if let Some(before) = &before {
                    element.merge_missing_properties_except(before, &removed_properties);
                }
                (element, false)
            }
            SourceChange::Delete { metadata } => {
                let (port, id) = place(&metadata.reference);
                let change = Change::delete(id);
                let time = SourceTime::from_millis(metadata.effective_from);
                return Ok((port.to_owned(), change.at(time)));
            }
            SourceChange::Future { .. } => return Err(Error::permanent("no source sends this")),
        };
        let metadata = element.metadata().clone();
        let (port, id) = place(&metadata.reference);
        let [label, other_labels @ ..] = &*metadata.labels else {
            return Err(Error::permanent("an item has a label"));
        };
        let item: Item = match element {
            Element::Node { properties, .. } => {
                let node = Node::new(label.as_ref(), id);
                let node = other_labels
                    .iter()
                    .fold(node, |node, label| node.and_label(label.as_ref()));
                fields(&properties)
                    .fold(node, |node, (name, value)| node.set(name, value))
                    .into()
            }
            Element::Relation {
                in_node,
                out_node,
                properties,
                ..
            } => {
                let ((from_port, from), (to_port, to)) = (place(&in_node), place(&out_node));
                if from_port != port || to_port != port {
                    return Err(Error::permanent(
                        "a relation has its ends in its own source",
                    ));
                }
                if !other_labels.is_empty() {
                    return Err(Error::permanent("a relation has one label"));
                }
                let relation = Relation::new(label.as_ref(), id, from, to);
                fields(&properties)
                    .fold(relation, |relation, (name, value)| {
                        relation.set(name, value)
                    })
                    .into()
            }
        };
        let change = if is_insert {
            Change::insert(item)
        } else {
            Change::update(item)
        };
        let change = change.at(SourceTime::from_millis(metadata.effective_from));
        Ok((port.to_owned(), change))
    }
}

fn fields(properties: &ElementPropertyMap) -> impl Iterator<Item = (&str, ElementValue)> {
    properties.map_iter(|name, value| (name.as_ref(), value.clone()))
}

/// The IN port of an item, and its id there. A relation has its ends in its own
/// input, so the sources of `collect_aggregation`, whose relations go from the one to
/// the other, are one input here.
fn place(reference: &ElementReference) -> (&str, &str) {
    let port = match reference.namespace.as_ref() {
        "Product" | "OrderItem" | "Review" | "PRODUCT_TO_ORDER_ITEM" | "REVIEW_TO_PRODUCT" => {
            "products"
        }
        source => source,
    };
    (port, &reference.element_id)
}

/// Gives the rows of delayed work, by the notices of the graph.
pub struct AutoFutureQueueConsumer {
    query: Arc<ContinuousQuery>,
    now_override: Option<Arc<AtomicU64>>,
    answers: Mutex<VecDeque<Answer>>,
}

impl AutoFutureQueueConsumer {
    pub fn new(query: Arc<ContinuousQuery>) -> Self {
        Self {
            query,
            now_override: None,
            answers: Mutex::default(),
        }
    }

    pub fn with_now_override(mut self, now: Arc<AtomicU64>) -> Self {
        self.now_override = Some(now);
        self
    }

    /// The next row of delayed work. The engine answers each entry on its own, and one
    /// notice of the graph does all that are due. No time goes by.
    pub async fn recv(&self, _: Duration) -> Option<Vec<Answer>> {
        self.query.set_the_clock();
        self.query.graph.advance(Duration::ZERO).await.unwrap();
        let mut answers = self.answers.lock().unwrap();
        answers.extend(self.query.unseen().into_iter().flatten());
        answers.pop_front().map(|answer| vec![answer])
    }
}
