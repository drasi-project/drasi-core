// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The transforms of the ports (C3, C4). Their code is the crate `drasi-middleware`,
//! which works on a change of the query engine. A change of a record becomes one, goes
//! through the chain of its port, and what comes out is again a change of the record.
//!
//! A record stays one record: each of its changes gives none, one or several. A port of
//! graph changes can have every transform. A row has a key and properties and no label, so
//! it goes only through those that change properties: `decoder`, `parseJson` and
//! `promote`.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    sync::Arc,
};

use drasi_contracts::{
    contract::{
        graph_side::{ReadInPort, ReadOutPort, ReadPorts},
        Change, Changes, Error, Item, Node, OutPortSpec, Ports, PushError, Record, Relation,
        Result, Row, SourceTime, State,
    },
    definition::TransformEntry,
};
use drasi_core_types::{
    interface::{
        ElementIndex, ElementStream, IndexError, IndexJoin, MiddlewareError, MiddlewareSetupError,
        SourceMiddleware, SourceMiddlewareFactory,
    },
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use drasi_middleware::{
    stateless::{stateless_middleware_factories, StatelessMiddleware},
    unwind::UnwindFactory,
};
use futures_util::FutureExt;

use crate::RunnerError;

/// The kinds of transform that a port can have, by name.
pub const TRANSFORMS: [&str; 7] = [
    "decoder",
    "jq",
    "map",
    "parseJson",
    "promote",
    "relabel",
    "unwind",
];

/// The start of the name of each map in the state of a component that the graph has for
/// itself. A component can neither read nor write such a map.
const OF_THE_GRAPH: char = '\0';

/// Returns whether this map of the state is the graph's own.
pub(crate) fn is_of_the_graph(map: &str) -> bool {
    map.starts_with(OF_THE_GRAPH)
}

/// Why a component gets nothing of a map of the graph.
pub(crate) const NOT_FOR_A_COMPONENT: &str =
    "a name that begins with a zero byte is for the graph alone";

/// The side of the component that a port is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSide {
    /// A port that the component reads (C4).
    In,
    /// A port that the component pushes to (C3).
    Out,
}

/// Returns why a port at this side of a component cannot have this transform: its kind is
/// not on the list, its `config` is refused, or it works only at an IN port.
pub fn refusal_of_transform(entry: &TransformEntry, side: PortSide) -> Option<String> {
    Transform::build(entry, side, "", 0).err()
}

/// Returns why a port that carries rows cannot have a transform of this kind.
pub fn refusal_of_rows(kind: &str) -> Option<String> {
    let changes_properties = matches!(kind, "decoder" | "parseJson" | "promote");
    (!changes_properties).then(|| {
        format!(
            "`{kind}` works on the nodes and relations of a graph, and this port carries rows. \
             Rows can go through `decoder`, `parseJson` and `promote`"
        )
    })
}

/// The ports of a component, with the transforms that the definition gives them.
pub(crate) struct Form {
    ports: Ports,
    /// Its OUT ports, in the order that the flow has them in ([`Self::in_the_order_of`]).
    outs: Vec<OutPortSpec>,
    transforms: BTreeMap<String, Vec<Transform>>,
    /// The names of the OUT ports, for the watcher: a name is shared, not copied.
    out_names: Vec<Arc<str>>,
}

impl Deref for Form {
    type Target = Ports;

    fn deref(&self) -> &Ports {
        &self.ports
    }
}

impl From<Ports> for Form {
    fn from(ports: Ports) -> Self {
        Self {
            outs: ports.out_ports().to_vec(),
            out_names: out_names(ports.out_ports()),
            ports,
            transforms: BTreeMap::new(),
        }
    }
}

fn out_names(ports: &[OutPortSpec]) -> Vec<Arc<str>> {
    ports.iter().map(|port| port.name().into()).collect()
}

impl Form {
    /// The form of the component `component`.
    pub(crate) fn build(
        component: &str,
        ports: &Ports,
        written: &BTreeMap<String, Vec<TransformEntry>>,
    ) -> Result<Self, RunnerError> {
        let mut transforms = BTreeMap::new();
        for (port, chain) in written {
            let is_in = ports.has_inputs_of_definition()
                || ports.in_ports().iter().any(|has| has.name() == port);
            let side = match ports.out_ports().iter().any(|has| has.name() == port) {
                true => PortSide::Out,
                false if is_in => PortSide::In,
                false => {
                    return Err(RunnerError::NoSuchPort {
                        component: component.to_owned(),
                        port: port.clone(),
                    })
                }
            };
            let chain = chain.iter().enumerate().map(|(number, entry)| {
                Transform::build(entry, side, port, number).map_err(|reason| {
                    RunnerError::RefusedTransform {
                        component: component.to_owned(),
                        place: place(port, number),
                        reason,
                    }
                })
            });
            transforms.insert(port.clone(), chain.collect::<Result<Vec<_>, _>>()?);
        }
        Ok(Self {
            ports: ports.clone(),
            transforms,
            outs: ports.out_ports().to_vec(),
            out_names: out_names(ports.out_ports()),
        })
    }

    /// The OUT ports by their numbers in the flow. A component declares them in the same order,
    /// but for one that was in a logged graph before its plan came.
    pub(crate) fn out_ports(&self) -> &[OutPortSpec] {
        &self.outs
    }

    /// The flow knows a port by its number, and has these ports in the order of `before`.
    pub(crate) fn in_the_order_of(mut self, before: &Self) -> Self {
        let place = |port: &OutPortSpec| {
            let mut before = before.outs.iter();
            before.position(|it| it.name() == port.name())
        };
        self.outs.sort_by_key(place);
        self.out_names = out_names(&self.outs);
        self
    }

    /// The name of the OUT port at this place.
    pub(crate) fn out_name(&self, port: usize) -> Arc<str> {
        self.out_names.get(port).cloned().unwrap_or_default()
    }

    fn chain(&self, port: &str) -> &[Transform] {
        self.transforms.get(port).map_or(&[], Vec::as_slice)
    }

    /// C3: the changes after the transforms of the OUT port `port`.
    pub(crate) fn sent(&self, port: &str, changes: Changes) -> Result<Changes, PushError> {
        let chain = self.chain(port);
        if chain.is_empty() {
            return Ok(changes);
        }
        let mut sent = Changes::with_capacity(changes.len());
        for change in &changes {
            // No transform of an OUT port waits for anything: the one that reads the state
            // is refused there.
            let through = through(chain, port, change, None).now_or_never();
            let through = through.unwrap_or_else(|| Err("a transform waits".to_owned()));
            sent.extend(through.map_err(|reason| PushError::DoesNotFit {
                place: change.id().to_owned(),
                reason,
            })?);
        }
        Ok(sent)
    }

    /// Returns whether the IN port that the record came through has transforms.
    pub(crate) fn changes(&self, record: &Record) -> bool {
        !self.chain(record.port()).is_empty()
    }

    /// C4: the changes of a record after the transforms of the IN port that it came
    /// through. What they remember is in `state`, which is of the graph and goes with the
    /// step.
    pub(crate) async fn received(&self, record: &Record, state: &State) -> Result<Changes> {
        let port = record.port();
        let mut received = Changes::with_capacity(record.changes().len());
        for change in record.changes() {
            let through = through(self.chain(port), port, change, Some(state)).await;
            received.extend(through.map_err(|reason| {
                Error::permanent(format!("`{}` did not go through {reason}", change.id()))
            })?);
        }
        Ok(received)
    }
}

fn place(port: &str, number: usize) -> String {
    format!("ports.{port}.transforms[{number}]")
}

/// One change after a chain. An error names the transform and its port.
async fn through(
    chain: &[Transform],
    port: &str,
    change: &Change,
    state: Option<&State>,
) -> Result<Changes, String> {
    let time = change.time();
    let is_row = matches!(change.item().or(change.before()), Some(Item::Row(_)));
    let mut before: Vec<_> = change
        .before()
        .map(|item| element(port, item, time))
        .into_iter()
        .collect();
    let mut changes = vec![engine_change(port, change, before.first())];
    for transform in chain {
        let failed = |reason: String| format!("{}: {reason}", transform.name);
        if let Some(refusal) = is_row.then(|| refusal_of_rows(transform.kind)).flatten() {
            return Err(failed(refusal));
        }
        let mut next = Vec::with_capacity(changes.len());
        for change in changes {
            let done = transform.apply(change, &before, state).await;
            next.extend(done.map_err(failed)?);
        }
        before = transform.earlier(before).await.map_err(failed)?;
        changes = next;
    }
    let changes = changes.into_iter().map(|changed| {
        let id = reference(&changed).element_id.to_string();
        let changed = match changed {
            SourceChange::Insert { element } => Change::insert(item(element, is_row)?),
            SourceChange::Replace { element } => Change::update(item(element, is_row)?),
            SourceChange::Delete { .. } => Change::delete(id.clone()),
            SourceChange::Update { .. } | SourceChange::Future { .. } => {
                return Err(A_PART_OF_AN_ITEM.to_owned())
            }
        };
        let changed = match before.iter().find(|before| *id_of(before) == *id) {
            Some(before) => changed.with_before(item(before.clone(), is_row)?),
            None => changed,
        };
        Ok(match time {
            Some(time) => changed.at(time),
            None => changed,
        })
    });
    changes.collect()
}

const A_PART_OF_AN_ITEM: &str = "`op: Update` changes a part of an item, and a record carries \
     whole items: write `op: Replace`, with every property that the item has";

/// One transform of a port.
struct Transform {
    kind: &'static str,
    /// Its place and its kind, for an error.
    name: String,
    does: Does,
}

enum Does {
    /// What comes out depends on the change alone.
    Alone(Box<dyn StatelessMiddleware>),
    Unwind(Unwind),
}

/// The transform `unwind`: an item gives one item for each entry of a list in it.
///
/// An update of the order `o1` with two lines, which had three, must take away the third
/// line. So `unwind` remembers each item that it unwinds, as it was last. The memory is a map
/// in the state of the component that has the IN port, one for each `unwind` of each port. It
/// is written in the step that the record is for, so it is undone with that step (C6), kept
/// with the data of the component and erased with it (G6, B6). The component cannot read or
/// write it. A graph that keeps its data on disk must put it there with the rest of the state.
///
/// The data of a bootstrap provider goes through no transform (B3), so nothing of it is
/// remembered: the memory starts empty then.
struct Unwind {
    unwinds: Arc<dyn SourceMiddleware>,
    /// The labels that it unwinds. It remembers no other item.
    labels: BTreeSet<String>,
    /// The name of its map.
    memory: String,
}

impl Transform {
    fn build(
        entry: &TransformEntry,
        side: PortSide,
        port: &str,
        number: usize,
    ) -> Result<Self, String> {
        let Some(kind) = TRANSFORMS.into_iter().find(|kind| *kind == entry.kind) else {
            return Err(format!(
                "`{}` is not a transform. The transforms are {}",
                entry.kind,
                TRANSFORMS.map(|kind| format!("`{kind}`")).join(", ")
            ));
        };
        let name = format!("`{}` (`{kind}`)", place(port, number));
        let config = SourceMiddlewareConfig {
            kind: kind.into(),
            name: kind.into(),
            config: entry.config.clone(),
        };
        let refused = |error: MiddlewareSetupError| match error {
            MiddlewareSetupError::InvalidConfiguration(reason) => {
                format!("`{kind}` refuses its `config`: {reason}")
            }
            error => error.to_string(),
        };
        let does = if kind == "unwind" {
            if side == PortSide::Out {
                return Err(
                    "`unwind` works only at an IN port, because it must remember what came \
                     before: put it on the IN port of each reader"
                        .to_owned(),
                );
            }
            Does::Unwind(Unwind {
                unwinds: UnwindFactory::new().create(&config).map_err(refused)?,
                labels: entry.config.keys().cloned().collect(),
                memory: format!("{OF_THE_GRAPH}{}", place(port, number)),
            })
        } else {
            if changes_parts(kind, entry) {
                return Err(A_PART_OF_AN_ITEM.to_owned());
            }
            let factories = stateless_middleware_factories();
            let mut factories = factories.iter();
            let Some(factory) = factories.find(|factory| factory.kind() == kind) else {
                return Err(format!(
                    "this build of DrasiLib has no `{kind}`: build it with the feature `{kind}`"
                ));
            };
            Does::Alone(factory.build_stateless(&config).map_err(refused)?)
        };
        Ok(Self { kind, name, does })
    }

    /// `before` is the item as it was, when the sender gave it.
    async fn apply(
        &self,
        change: SourceChange,
        before: &[Element],
        state: Option<&State>,
    ) -> Result<Vec<SourceChange>, String> {
        match &self.does {
            Does::Alone(transform) => {
                let has_no_label = matches!(&change, SourceChange::Delete { metadata } if metadata.labels.is_empty());
                if has_no_label && matches!(self.kind, "map" | "jq") {
                    return Err(
                        "it needs the label of an item that is gone, and its sender did not give \
                         the item as it was before (`Change::with_before`)"
                            .to_owned(),
                    );
                }
                transform.apply(change).await.map_err(reason)
            }
            Does::Unwind(unwind) => {
                let state = state.ok_or("there is no state to remember an item in")?;
                unwind.apply(change, before, state).await
            }
        }
    }

    /// The items as they were before, as a reader got them then.
    async fn earlier(&self, before: Vec<Element>) -> Result<Vec<Element>, String> {
        let mut earlier = Vec::with_capacity(before.len());
        for element in before {
            let replace = SourceChange::Replace { element };
            let done = match &self.does {
                Does::Alone(transform) => transform.apply(replace).await,
                Does::Unwind(unwind) => unwind.unwinds.process(replace, &Earlier(None)).await,
            };
            let done =
                done.map_err(|error| format!("the item as it was before: {}", reason(error)))?;
            earlier.extend(done.into_iter().filter_map(|change| match change {
                SourceChange::Insert { element } | SourceChange::Replace { element } => {
                    Some(element)
                }
                _ => None,
            }));
        }
        Ok(earlier)
    }
}

impl Unwind {
    async fn apply(
        &self,
        change: SourceChange,
        before: &[Element],
        state: &State,
    ) -> Result<Vec<SourceChange>, String> {
        let text = |error: Error| error.to_string();
        let mut memory = state.map(&self.memory);
        let id = reference(&change).element_id.to_string();
        let remembered: Option<Item> = memory.get(&id).await.map_err(text)?;
        let was_there = remembered.is_some();
        let namespace = reference(&change).namespace.clone();
        let earlier = match &remembered {
            Some(item) => Some(element(&namespace, item, None)),
            None => before.iter().find(|before| *id_of(before) == *id).cloned(),
        };
        let change = match change {
            // It is there already, so its earlier lines go.
            SourceChange::Insert { element } if was_there => SourceChange::Replace { element },
            SourceChange::Delete { mut metadata } => {
                if let Some(earlier) = &earlier {
                    metadata.labels = earlier.metadata().labels.clone();
                }
                SourceChange::Delete { metadata }
            }
            change => change,
        };
        let now = match &change {
            SourceChange::Insert { element } | SourceChange::Replace { element } => {
                let mut labels = element.metadata().labels.iter();
                labels
                    .any(|label| self.labels.contains(&**label))
                    .then(|| item(element.clone(), false))
                    .transpose()?
            }
            _ => None,
        };
        match now {
            Some(now) => memory.put(&id, now).await.map_err(text)?,
            None if was_there => memory.remove(&id).await.map_err(text)?,
            None => {}
        }
        let earlier = Earlier(earlier.map(Arc::new));
        self.unwinds.process(change, &earlier).await.map_err(reason)
    }
}

/// `map` and `jq` can say in their `config` that they change a part of an item.
fn changes_parts(kind: &str, entry: &TransformEntry) -> bool {
    matches!(kind, "map" | "jq")
        && entry.config.values().any(|operations| {
            let lists = operations
                .as_object()
                .into_iter()
                .flat_map(|it| it.values());
            let mut mappings = lists.filter_map(|list| list.as_array()).flatten();
            mappings.any(|mapping| mapping.get("op").is_some_and(|op| op == "Update"))
        })
}

fn reason(error: MiddlewareError) -> String {
    match error {
        MiddlewareError::SourceChangeError(reason) => reason,
        MiddlewareError::IndexError(error) => error.to_string(),
    }
}

/// An index with the one item that `unwind` asks for.
struct Earlier(Option<Arc<Element>>);

#[async_trait::async_trait]
impl ElementIndex for Earlier {
    async fn get_element(
        &self,
        element: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        let earlier = self.0.as_ref();
        Ok(earlier
            .filter(|it| it.metadata().reference == *element)
            .cloned())
    }

    async fn set_element(&self, _: &Element, _: &Vec<usize>) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn delete_element(&self, _: &ElementReference) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_element_by_ref(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_inbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn get_slot_elements_by_outbound(
        &self,
        _: usize,
        _: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn clear(&self) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }

    async fn set_joins(&self, _: &[IndexJoin]) -> Result<(), IndexError> {
        Err(IndexError::NotSupported)
    }
}

// ---- A change of the contract and a change of the query engine

fn id_of(element: &Element) -> &str {
    &element.metadata().reference.element_id
}

fn reference(change: &SourceChange) -> &ElementReference {
    match change {
        SourceChange::Insert { element }
        | SourceChange::Replace { element }
        | SourceChange::Update { element, .. } => &element.metadata().reference,
        SourceChange::Delete { metadata } => &metadata.reference,
        SourceChange::Future { future_ref } => &future_ref.element_ref,
    }
}

fn engine_change(port: &str, change: &Change, before: Option<&Element>) -> SourceChange {
    match change.item() {
        Some(item) if change.is_insert() => SourceChange::Insert {
            element: element(port, item, change.time()),
        },
        Some(item) => SourceChange::Replace {
            element: element(port, item, change.time()),
        },
        // Without a label the sender did not give the item as it was.
        None => SourceChange::Delete {
            metadata: ElementMetadata {
                reference: ElementReference::new(port, change.id()),
                labels: before.map_or_else(|| Arc::new([]) as _, |it| it.metadata().labels.clone()),
                effective_from: change.time().map_or(0, SourceTime::as_millis),
            },
        },
    }
}

fn element(port: &str, item: &Item, time: Option<SourceTime>) -> Element {
    let metadata = |labels: Arc<[Arc<str>]>| ElementMetadata {
        reference: ElementReference::new(port, item.id()),
        labels,
        effective_from: time.map_or(0, SourceTime::as_millis),
    };
    let properties = item.properties().as_ref().clone();
    match item {
        Item::Node(node) => Element::Node {
            metadata: metadata(node.labels().map(Arc::from).collect()),
            properties,
        },
        Item::Relation(relation) => Element::Relation {
            metadata: metadata(Arc::new([relation.label().into()])),
            in_node: ElementReference::new(port, relation.from_id()),
            out_node: ElementReference::new(port, relation.to_id()),
            properties,
        },
        Item::Row(_) => Element::Node {
            metadata: metadata(Arc::new(["row".into()])),
            properties,
        },
    }
}

macro_rules! with_properties {
    ($item:expr, $properties:expr) => {{
        let properties: &ElementPropertyMap = $properties;
        let properties = properties.map_iter(|name, value| (name, value.clone()));
        let item = properties.fold($item, |item, (name, value)| item.set(name, value));
        Ok(item.into())
    }};
}

fn item(element: Element, is_row: bool) -> Result<Item, String> {
    let id = id_of(&element).to_owned();
    if is_row {
        return with_properties!(Row::new(id), element.properties());
    }
    let mut labels = element.metadata().labels.iter();
    let Some(label) = labels.next() else {
        return Err(format!("`{id}` came out without a label"));
    };
    match &element {
        Element::Node { properties, .. } => {
            let node = Node::new(&**label, id);
            let node = labels.fold(node, |node, label| node.and_label(&**label));
            with_properties!(node, properties)
        }
        Element::Relation {
            in_node,
            out_node,
            properties,
            ..
        } => {
            let (from, to) = (&*in_node.element_id, &*out_node.element_id);
            with_properties!(Relation::new(&**label, id, from, to), properties)
        }
    }
}
