// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Two changes at the same time, on configurations alone. The first one removes a component
//! whose clean-up lasts, so the graph has nothing of it when the second one opens, which is
//! all-or-nothing. [`Changes`] says by the names of the components what the graph is to have
//! after each step, and [`Graph`] has what the code makes of it.

use drasi_contracts::{ComponentName, FlowSettings, StartsFrom};
use drasi_scripted_components::{
    ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use serde_json::json;

use super::*;
use crate::{
    graph::{
        engine::{ComponentConstruction, ComponentSpecification, PortKind},
        made_with::Beginning,
        ConfigurationValue, Endpoint, GraphSelection, PortId, RelationshipPolicy,
        ResourceOwnership, ResourcePurpose, ResourceSpecification, StreamId,
    },
    management::{compose_definition, equivalent, what_is_ours},
    test_fixtures::{
        named_component_id as id,
        scripted::{graph_component, graph_edge},
    },
};

/// A bootstrap provider. What reads it starts from it.
const ARCHIVE: &str = "archive";
/// Each component that a definition can have, with what it can read.
const COMPONENTS: [(&str, &[&str]); 7] = [
    (ARCHIVE, &[]),
    ("orders", &[]),
    ("returns", &[]),
    ("big-orders", &["orders", "returns"]),
    ("rush-orders", &["orders", "returns"]),
    ("email", &["big-orders", "rush-orders", ARCHIVE]),
    ("audit", &["big-orders"]),
];
const CAN_USE_CORP: [&str; 2] = ["email", "audit"];
/// Two components that no definition has. The second one reads the first one.
const FOREIGN: [&str; 2] = ["meter", "gauge"];

type Names = BTreeSet<&'static str>;

#[derive(Clone, PartialEq, Default)]
struct Entry {
    setting: u32,
    reads: Names,
    uses_corp: bool,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let corp = if self.uses_corp { " with corp" } else { "" };
        write!(f, "{}{corp} reads {:?}", self.setting, self.reads)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Definition {
    components: BTreeMap<&'static str, Entry>,
    /// The setting of the identity provider `corp`, which uses the secret store `vault`.
    corp: Option<u32>,
}

impl Definition {
    fn with(&self, name: &'static str, entry: Entry) -> Self {
        let mut with = self.clone();
        with.corp = with.corp.or(entry.uses_corp.then_some(0));
        with.components.insert(name, entry);
        with
    }

    fn without(&self, name: &str) -> Self {
        let mut without = self.clone();
        without.components.remove(name);
        without
    }

    /// The same without `corp`, when no component uses it.
    fn without_corp(&self) -> Option<Self> {
        let uses = self.components.values().any(|entry| entry.uses_corp);
        (self.corp.is_some() && !uses).then(|| Self {
            corp: None,
            ..self.clone()
        })
    }

    /// Every definition that is one small change away.
    fn small_changes(&self) -> Vec<Self> {
        let mut all = Vec::new();
        for (name, senders) in COMPONENTS {
            let Some(entry) = self.components.get(name) else {
                let first = senders.first().copied();
                let can_use_corp = CAN_USE_CORP.contains(&name);
                for uses_corp in [false, true].into_iter().filter(|it| !it || can_use_corp) {
                    let reads = first.into_iter().collect();
                    let entry = Entry {
                        reads,
                        uses_corp,
                        ..Entry::default()
                    };
                    all.push(self.with(name, entry));
                }
                continue;
            };
            all.push(self.without(name));
            let with = |change: &dyn Fn(&mut Entry)| {
                let mut entry = entry.clone();
                change(&mut entry);
                self.with(name, entry)
            };
            all.push(with(&|entry| entry.setting += 1));
            if CAN_USE_CORP.contains(&name) {
                all.push(with(&|entry| entry.uses_corp = !entry.uses_corp));
            }
            for sender in senders {
                if entry.reads.contains(sender) {
                    all.push(with(&|entry| {
                        entry.reads.remove(sender);
                    }));
                } else {
                    all.push(with(&|entry| {
                        entry.reads.insert(sender);
                    }));
                    all.push(with(&|entry| entry.reads = [*sender].into()));
                }
            }
        }
        if let Some(corp) = self.corp {
            all.push(Self {
                corp: Some(corp + 1),
                ..self.clone()
            });
        }
        let without: Vec<_> = all.iter().filter_map(Self::without_corp).collect();
        all.extend(without);
        all
    }
}

/// What runs: `orders` -> `big-orders` -> `email`, and `returns` -> `rush-orders`; the same
/// without the second row and without `corp`, and `email` waits for `rush-orders` and for the
/// bootstrap provider; and this provider runs, and `email` starts from it.
fn what_runs() -> [Definition; 3] {
    let reads = |names: &[&'static str], uses_corp| Entry {
        setting: 0,
        reads: names.iter().copied().collect(),
        uses_corp,
    };
    let first = Definition::default()
        .with("orders", reads(&[], false))
        .with("big-orders", reads(&["orders"], false));
    let all = first
        .with("returns", reads(&[], false))
        .with("rush-orders", reads(&["returns"], false))
        .with("email", reads(&["big-orders"], true));
    let email = reads(&["big-orders", "rush-orders", ARCHIVE], false);
    let from_archive = first
        .with(ARCHIVE, reads(&[], false))
        .with("email", reads(&["big-orders", ARCHIVE], false));
    [all, first.with("email", email), from_archive]
}

/// What the graph has, by names.
#[derive(Debug, Clone, PartialEq, Default)]
struct State {
    components: BTreeMap<&'static str, Entry>,
    connections: BTreeSet<(&'static str, &'static str)>,
    corp: Option<u32>,
}

impl State {
    fn uses_corp(&self) -> bool {
        self.components.values().any(|entry| entry.uses_corp)
    }
}

/// What of the first change is carried out while the second one is prepared.
#[derive(Debug, Clone, Copy, PartialEq)]
enum First {
    Waits,
    IsCarriedOut,
    /// The graph has given the clean-up up, and does the rest.
    IsCarriedOutButForTheRemoval,
}

/// What the graph is given after the second change has ended.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Last {
    TheSame,
    /// The same, and it cannot end the removal at the first try.
    TheSameLater,
    /// What ran at first.
    WhatRan,
}

/// How the second change ends.
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Applied,
    PutBack,
    /// Before its apply.
    Withdrawn,
}

/// What runs, the first change and the second one.
#[derive(Debug)]
struct Changes {
    runs: Definition,
    removes: &'static str,
    first: Definition,
    second: Definition,
}

impl Changes {
    /// Whether the second change builds the object of a component again.
    fn is_planned(&self, name: &str) -> bool {
        let of = |definition: &Definition| {
            let entry = definition.components.get(name)?;
            let corp = entry.uses_corp.then_some(definition.corp);
            Some((entry.setting, corp))
        };
        let (first, second) = (of(&self.first), of(&self.second));
        first.is_some() && second.is_some() && first != second
    }

    /// Whether the second change has to do with the component: also when it only adds or
    /// removes a sender of it.
    fn is_changed(&self, name: &str) -> bool {
        let of = |definition: &Definition| {
            let entry = definition.components.get(name)?;
            let is_there = |it: &&str| definition.components.contains_key(*it);
            let senders: Names = entry.reads.iter().copied().filter(is_there).collect();
            Some((entry.clone(), senders))
        };
        self.is_planned(name) || of(&self.first) != of(&self.second)
    }

    /// The graph gives a provider no other setting while an object uses it and a change is
    /// open, so it does not take such a second change.
    fn is_refused(&self) -> bool {
        let mut runs = self.runs.components.values();
        self.first.corp != self.second.corp
            && self
                .second
                .corp
                .is_some_and(|corp| self.runs.corp != Some(corp))
            && runs.any(|entry| entry.uses_corp)
    }

    fn at_first(&self) -> State {
        let components = self.runs.components.clone();
        let reads = components
            .iter()
            .flat_map(|(to, entry)| entry.reads.iter().map(move |from| (*from, *to)));
        let connections = reads
            .filter(|(from, _)| components.contains_key(from))
            .collect();
        State {
            components,
            connections,
            corp: self.runs.corp,
        }
    }

    /// The first change is carried out beside the second one. It does not reach what that one
    /// changes, but its removal goes on.
    fn after_the_first(&self, was: &State, first: First) -> State {
        if first == First::Waits {
            return was.clone();
        }
        let stays = |name: &str| self.is_changed(name) && self.first.components.contains_key(name);
        let mut is = State::default();
        for (name, _) in COMPONENTS {
            let of = match stays(name) {
                true => &was.components,
                false => &self.first.components,
            };
            let entry = of.get(name).map(|entry| (name, entry.clone()));
            is.components.extend(entry);
        }
        for (name, entry) in &is.components {
            let gets = |sender: &&&'static str| {
                is.components.contains_key(**sender)
                    && (!stays(name) || was.connections.contains(&(**sender, *name)))
            };
            let senders = entry.reads.iter().filter(gets);
            is.connections
                .extend(senders.map(|sender| (*sender, *name)));
        }
        if first == First::IsCarriedOutButForTheRemoval {
            let kept = Entry {
                reads: Names::new(),
                ..was.components[self.removes].clone()
            };
            is.components.insert(self.removes, kept);
        }
        // The provider of an object that stays is as it was. So is the one that the second
        // change has given the graph for a new component of its own.
        let uses = |entry: &Entry| entry.uses_corp;
        let mut stay = is.components.iter();
        let stay = stay.any(|(name, entry)| (stays(name) || *name == self.removes) && uses(entry));
        let mut new = self.second.components.iter();
        let new = new.any(|(name, entry)| {
            self.is_changed(name) && !was.components.contains_key(name) && uses(entry)
        });
        is.corp = match was.corp {
            _ if !stay && (!new || self.first.corp.is_none()) => self.first.corp,
            Some(corp) => Some(corp),
            None => self
                .first
                .corp
                .filter(|_| self.first.corp == self.second.corp),
        };
        is
    }

    /// The second change is applied. What it leaves is as it was. What it removes is still
    /// there, with the connections to the readers that still name it.
    fn after_the_apply(&self, was: &State) -> State {
        let mut is = was.clone();
        let changed = self.second.components.iter();
        let changed: Vec<_> = changed.filter(|(name, _)| self.is_changed(name)).collect();
        for (name, entry) in &changed {
            is.components.insert(name, (*entry).clone());
        }
        for (name, entry) in &changed {
            is.connections.retain(|(_, to)| to != *name);
            let gets = |sender: &&&'static str| {
                let stays = self.second.components.contains_key(**sender);
                is.components.contains_key(**sender)
                    && (stays || was.connections.contains(&(**sender, **name)))
            };
            let senders: Vec<_> = entry.reads.iter().filter(gets).collect();
            is.connections
                .extend(senders.iter().map(|sender| (**sender, **name)));
        }
        // The provider of a component that the change leaves is as it was. One that only the
        // earlier change gives comes with that one, when nothing of this one uses it.
        let mut left = was
            .components
            .iter()
            .filter(|(name, _)| !self.is_changed(name));
        let is_left = self.first.corp == self.second.corp;
        let gets = !is_left || is.corp.is_none() && is.uses_corp();
        if gets && !left.any(|(_, entry)| entry.uses_corp) {
            is.corp = self.second.corp.or(is.corp);
        }
        is
    }
}

fn resource(name: &str) -> ResourceId {
    ResourceId::try_new(name).expect("an ID")
}

/// What each topology of the test is made of.
struct Kit {
    empty: DesiredTopology,
    specifications: BTreeMap<&'static str, ComponentSpecification>,
}

impl Kit {
    fn new() -> Self {
        let names = COMPONENTS.iter().map(|(name, _)| *name).chain(FOREIGN);
        let specifications = names.map(|name| {
            let (specification, _) = match name {
                "orders" | "returns" => graph_component::<ScriptedSource>(id(name), json!({})),
                "email" | "audit" => graph_component::<ScriptedReaction>(id(name), json!({})),
                ARCHIVE => graph_component::<ScriptedBootstrapProvider>(id(name), json!({})),
                _ => graph_component::<ScriptedModel>(id(name), json!({})),
            };
            (name, specification)
        });
        let empty = crate::graph::Graph::builder("shop").build();
        let empty = empty.expect("an empty graph");
        let empty = empty.snapshot();
        Self {
            empty: empty.select(GraphSelection::All).expect("all of it"),
            specifications: specifications.collect(),
        }
    }

    fn node(&self, name: &str, setting: u32, uses: Option<ResourceId>) -> DesiredComponent {
        let mut specification = self.specifications[name].clone();
        let setting = ConfigurationValue::Literal(json!(setting));
        specification
            .configuration
            .insert("setting".into(), setting);
        specification.dependencies = uses
            .into_iter()
            .map(|id| ("identity".into(), vec![id]))
            .collect();
        let name = ComponentName::try_new(name).expect("a name");
        let mut node = DesiredComponent::declaration(name.clone(), specification);
        let out = PortId::try_new("out").expect("a port");
        if node.descriptor.ports().iter().any(|port| *port.id() == out) {
            let stream = StreamId::try_new(format!("{name}/out")).expect("a stream");
            node.streams = [(out, stream)].into();
        }
        node
    }

    /// With what the graph has beside the definitions: two components with their store, and a
    /// store that nobody uses.
    fn with_the_foreign(&self, mut topology: DesiredTopology) -> DesiredTopology {
        let nodes = FOREIGN.map(|name| self.node(name, 0, Some(resource("lens"))));
        topology.components.extend(nodes);
        let [from, to] = FOREIGN;
        topology.relationships.push(DesiredRelationship {
            definition: self.edge(from, to),
            policy: RelationshipPolicy::default(),
        });
        for store in ["lens", "spare"] {
            let binding = (ResourcePurpose::StateStore, store.to_owned());
            adds(&mut topology, store, binding);
        }
        topology
    }

    fn edge(&self, from: &str, to: &str) -> EdgeDefinition {
        if from != ARCHIVE {
            return graph_edge(&id(from), &id(to));
        }
        let end = |name: &str| {
            let descriptor = &self.specifications[name].descriptor;
            let mut ports = descriptor.ports().iter();
            let port = ports.find(|port| port.kind() == PortKind::Bootstrap);
            Endpoint::new(id(name), port.expect("its port").id().clone())
        };
        EdgeDefinition::new(end(from), end(to))
    }

    fn topology(&self, definition: &Definition) -> DesiredTopology {
        let mut topology = self.empty.clone();
        for (name, entry) in &definition.components {
            let corp = entry.uses_corp.then(|| resource("corp"));
            let mut node = self.node(name, entry.setting, corp);
            if entry.reads.contains(ARCHIVE) {
                let archive = definition.components.contains_key(ARCHIVE);
                starts_from(
                    &mut node,
                    StartsFrom::Provider(archive.then(|| id(ARCHIVE))),
                );
            }
            for sender in &entry.reads {
                if definition.components.contains_key(sender) {
                    topology.relationships.push(DesiredRelationship {
                        definition: self.edge(sender, name),
                        policy: RelationshipPolicy::default(),
                    });
                } else {
                    let waits = topology.awaiting.entry(id(name)).or_default();
                    let sender = ComponentName::try_new(*sender).expect("a name");
                    waits.insert(AwaitedPart::Component(sender));
                }
            }
            topology.components.push(node);
            topology
                .beginnings
                .insert(id(name), beginning(entry.setting));
        }
        if let Some(setting) = definition.corp {
            let corp = (ResourcePurpose::Identity, format!("corp-{setting}"));
            let vault = (ResourcePurpose::SecretStore, "vault".to_owned());
            adds(&mut topology, "corp", corp);
            adds(&mut topology, "vault", vault);
            let needs = [(resource("vault"), ResourcePurpose::SecretStore)];
            let all = &mut topology.resource_dependencies;
            all.insert(resource("corp"), needs.into());
        }
        topology
    }
}

/// The beginning of the data of a component with this setting.
fn beginning(setting: u32) -> Beginning {
    Beginning {
        group: None,
        id: Some(setting.to_string().into()),
    }
}

fn starts_from(node: &mut DesiredComponent, starts_from: StartsFrom) {
    let flow = FlowSettings {
        starts_from,
        ..node.descriptor.flow().clone()
    };
    node.descriptor = node.descriptor.clone().with_flow(flow);
    if let ComponentConstruction::Factory(specification) = &mut node.construction {
        specification.descriptor = node.descriptor.clone();
    }
}

fn adds(topology: &mut DesiredTopology, name: &str, (purpose, binding): (ResourcePurpose, String)) {
    topology.resources.push(ResourceSpecification {
        id: resource(name),
        purpose,
        ownership: ResourceOwnership::Graph,
        binding: binding.into(),
    });
}

fn same(one: &DesiredTopology, other: &DesiredTopology) -> bool {
    equivalent(one, other).expect("they compare")
}

/// The graph and its driver, as far as they work with configurations.
#[derive(Clone)]
struct Graph<'a> {
    kit: &'a Kit,
    changes: &'a Changes,
    has: DesiredTopology,
    /// What the driver says that the graph has.
    applied: DesiredTopology,
    first: DesiredTopology,
    second: DesiredTopology,
    planned: BTreeSet<ComponentId>,
    open: Option<Configurations>,
}

impl<'a> Graph<'a> {
    fn new(kit: &'a Kit, changes: &'a Changes) -> Self {
        let applied = kit.topology(&changes.runs);
        let has = kit.with_the_foreign(applied.clone());
        let names = COMPONENTS.iter().map(|(name, _)| *name);
        Self {
            kit,
            changes,
            has,
            applied,
            first: kit.topology(&changes.first),
            second: kit.topology(&changes.second),
            planned: names
                .filter(|name| changes.is_planned(name))
                .map(id)
                .collect(),
            open: None,
        }
    }

    fn opens(&mut self) {
        let (given, accepted) = (self.applied.clone(), self.first.clone());
        let (has, desired) = (self.has.clone(), self.second.clone());
        let open = Configurations::open(has, given, accepted, desired, &self.planned);
        let open = open.expect("the change fits");
        self.has = with_the_parts(&self.has, open.target(), &open.added());
        self.open = Some(open);
    }

    /// A pass of the graph to `desired`, in which the components `kept` stay.
    fn passes(&mut self, desired: &DesiredTopology, kept: &BTreeSet<ComponentId>) {
        let (was, previous) = (self.has.clone(), self.applied.clone());
        let next = match &self.open {
            Some(open) => {
                let of_the_pass = [&self.applied, desired];
                open.after_a_pass(&was, of_the_pass, &self.planned, false)
            }
            None => compose_definition(was.clone(), &self.applied, desired).expect("it fits"),
        };
        self.has = next;
        self.has.keeps(&was, kept);
        self.applied = what_is_ours(self.has.clone(), [&self.applied, desired]);
        if let Some(open) = &mut self.open {
            let of_the_pass = [&previous, desired];
            let follows = open.follows([&was, &self.has], of_the_pass, &self.planned);
            follows.expect("the change fits still");
            // What the pass has removed and this change has comes again, and waits for it.
            let new = open.added().into_iter();
            let new = new.filter(|id| !self.has.has_component(id)).collect();
            self.has = with_the_parts(&self.has, open.target(), &new);
        }
    }

    fn applies(&mut self) {
        self.has = self.open.as_ref().expect("a change").target().clone();
    }

    /// What failed is tried again, and the driver gives the graph what it says that it has.
    fn tries_again_between(&mut self) {
        let open = self.open.as_ref().expect("a change");
        let of_the_pass = [&self.applied; 2];
        self.has = open.after_a_pass(&self.has, of_the_pass, &self.planned, true);
    }

    fn ends(&mut self) {
        self.open = None;
        self.applied = what_is_ours(self.has.clone(), [&self.applied, &self.second]);
    }

    fn goes_back(&mut self) {
        self.has = self.open.take().expect("a change").before().clone();
        self.applied = what_is_ours(self.has.clone(), [&self.applied, &self.second]);
    }

    /// What the graph has of the definitions. Everything that a component of it uses is there.
    fn state(&self) -> State {
        let corp = self.has.resources.iter().find_map(|it| {
            let setting = it.binding.strip_prefix("corp-")?;
            Some(setting.parse().expect("a number"))
        });
        let mut state = State {
            corp,
            ..State::default()
        };
        let resources: BTreeSet<_> = self.has.resources.iter().map(|it| &it.id).collect();
        let mut beginnings = self.has.beginnings.keys();
        assert!(beginnings.all(|it| self.has.has_component(it)));
        let names = |it: &ComponentId| {
            let mut names = COMPONENTS.iter().map(|(name, _)| *name);
            names.find(|name| id(name) == *it)
        };
        for node in &self.has.components {
            let ComponentConstruction::Factory(specification) = &node.construction else {
                unreachable!("a type builds each component");
            };
            let used = specification.dependencies.values().flatten();
            for used in used {
                assert!(resources.contains(used), "{} uses {used}", node.name);
                let needs = self.has.resource_dependencies.get(used).into_iter();
                assert!(needs.flatten().all(|(id, _)| resources.contains(id)));
            }
            if let StartsFrom::Provider(Some(provider)) = &node.descriptor.flow().starts_from {
                assert!(self.has.has_component(provider), "{}", node.name);
            }
            let id = node.descriptor.id();
            let Some(name) = names(id) else {
                continue;
            };
            let ConfigurationValue::Literal(setting) = &specification.configuration["setting"]
            else {
                unreachable!("the setting is there");
            };
            let setting = setting.as_u64().expect("a number");
            let setting = u32::try_from(setting).expect("a small one");
            // The beginning goes where the component goes.
            let its = self.has.beginnings.get(id);
            assert_eq!(its, Some(&beginning(setting)), "{}", node.name);
            let waits = self.has.awaiting.get(id).into_iter().flatten();
            let waits = waits.filter_map(|part| match part {
                AwaitedPart::Component(name) => {
                    let mut names = COMPONENTS.iter().map(|(name, _)| *name);
                    names.find(|it| name.as_str() == *it)
                }
                AwaitedPart::Port { .. } => None,
            });
            let entry = Entry {
                setting,
                reads: waits.collect(),
                uses_corp: !specification.dependencies.is_empty(),
            };
            state.components.insert(name, entry);
        }
        for edge in &self.has.relationships {
            let (from, to) = (&edge.definition.from, &edge.definition.to);
            let Some((from, to)) = names(&from.component).zip(names(&to.component)) else {
                continue;
            };
            assert!(state.components.contains_key(from), "{from} is not there");
            let to = (
                to,
                state.components.get_mut(to).expect("the reader is there"),
            );
            to.1.reads.insert(from);
            state.connections.insert((from, to.0));
        }
        state
    }

    fn is(&self, state: &State, when: &str) -> Result<(), String> {
        let has = self.state();
        match has == *state {
            true => Ok(()),
            false => Err(format!("{when}: {has:?} is to be {state:?}")),
        }
    }

    /// The first change is carried out while the second one is open. Returns what the graph has
    /// without that one, or what is not as it is to be.
    fn carries_out(&mut self, first: First) -> Result<State, String> {
        let changes = self.changes;
        let before = changes.after_the_first(&changes.at_first(), first);
        let kept = match first {
            First::Waits => return Ok(before),
            First::IsCarriedOut => BTreeSet::new(),
            First::IsCarriedOutButForTheRemoval => [id(changes.removes)].into(),
        };
        self.passes(&self.first.clone(), &kept);
        // The nodes and the resources of the second one are there already, and wait for it.
        let mut with = before.clone();
        let has = self.state();
        with.corp = has.corp;
        let added: BTreeSet<_> = self.open.iter().flat_map(Configurations::added).collect();
        let nodes = has.components.into_iter();
        let nodes = nodes.filter(|(name, _)| added.contains(&id(name)));
        with.components.extend(nodes);
        self.is(&with, "the first change")?;
        Ok(before)
    }

    /// The second change ends, and the graph is given `last`. Returns what is not as it is to be.
    fn comes_to(&mut self, end: End, last: Last, before: &State) -> Result<(), String> {
        let changes = self.changes;
        if end != End::Withdrawn {
            self.applies();
            self.is(&changes.after_the_apply(before), "the apply")?;
            let was = self.has.clone();
            self.tries_again_between();
            if !same(&self.has, &was) {
                let (has, was) = (self.state(), changes.after_the_apply(before));
                return Err(format!("a pass before the end: {has:?} is to stay {was:?}"));
            }
        }
        let accepted = match end {
            End::Applied => {
                self.ends();
                self.second.clone()
            }
            End::PutBack | End::Withdrawn => {
                self.goes_back();
                self.is(before, "the way back")?;
                self.first.clone()
            }
        };
        if last == Last::TheSameLater {
            self.passes(&accepted, &[id(changes.removes)].into());
        }
        let last = match last {
            Last::WhatRan => self.kit.topology(&changes.runs),
            Last::TheSame | Last::TheSameLater => accepted,
        };
        let none = BTreeSet::new();
        self.passes(&last, &none);
        let with_all = self.kit.with_the_foreign(last.clone());
        if !same(&self.has, &with_all) {
            let resources: Vec<_> = self.has.resources.iter().map(|it| &it.id).collect();
            let has = self.state();
            return Err(format!("the last pass: {has:?} with {resources:?}"));
        }
        if !same(&self.applied, &last) {
            return Err("the last pass: the driver does not know what the graph has".into());
        }
        Ok(())
    }
}

#[test]
fn u5_two_changes_end_as_they_say() {
    // All of them take half a minute, so this draws one of sixteen, and always the same ones.
    // With this start, and with each first change that gives `corp` another setting, they see
    // every part of the code that they are about.
    let mut number: u32 = 6;
    let mut is_drawn = move || {
        number = number.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        number >> 28 == 0
    };
    let kit = Kit::new();
    let runs = what_runs();
    let removals = runs.iter();
    let removals = removals.flat_map(|runs| runs.components.keys().map(move |it| (runs, *it)));
    for (runs, removes) in removals {
        let first = runs.without(removes).small_changes().into_iter();
        for first in first.filter(|first| !first.components.contains_key(removes)) {
            for second in first.small_changes() {
                let changes_corp =
                    runs.corp.is_some() && first.corp.is_some() && first.corp != runs.corp;
                if !is_drawn() && !changes_corp {
                    continue;
                }
                let changes = Changes {
                    runs: runs.clone(),
                    removes,
                    first: first.clone(),
                    second,
                };
                if changes.is_refused() {
                    continue;
                }
                let mut opened = Graph::new(&kit, &changes);
                opened.opens();
                for first in
                    [First::Waits, First::IsCarriedOut, First::IsCarriedOutButForTheRemoval]
                {
                    let mut graph = opened.clone();
                    let before = graph.carries_out(first);
                    let ends = [End::Applied, End::PutBack, End::Withdrawn].into_iter();
                    let lasts = [Last::TheSame, Last::TheSameLater, Last::WhatRan];
                    let mut ends = ends.flat_map(|end| lasts.map(|last| (end, last)));
                    let went = before.and_then(|before| {
                        ends.try_for_each(|(end, last)| {
                            let went = graph.clone().comes_to(end, last, &before);
                            went.map_err(|said| format!("{end:?}, {last:?}, {said}"))
                        })
                    });
                    if let Err(said) = went {
                        panic!("{first:?}, {said}\n{changes:?}");
                    }
                }
            }
        }
    }
}

/// The removal of `email` is kept, and it does not use `corp`. `audit` has that as it was, for
/// another reason, and does not wait for `email`.
#[test]
fn p6_only_what_a_kept_removal_uses_is_waited_for() {
    let kit = Kit::new();
    let entry = |uses_corp| Entry {
        uses_corp,
        ..Entry::default()
    };
    let current = kit.topology(&Definition::default().with("email", entry(false)));
    let audit = Definition::default().with("audit", entry(true));
    let other = Definition {
        corp: Some(1),
        ..audit.clone()
    };
    let kept = [id("email")].into();
    let mut target = kit.topology(&audit);
    target.keeps(&current, &kept);
    let waiting = target.waits_for_what_is_kept(&kit.topology(&other), &current, &kept);
    assert_eq!(waiting, BTreeSet::new());
}

/// The removal of `email` is kept. `big-orders` is to have its name, and keeps the one that it
/// has. So that one is not free either for another component.
#[test]
fn t3_a_component_that_waits_for_a_name_keeps_its_own() {
    let kit = Kit::new();
    let named = |of: &str, name: &str| {
        let mut node = kit.node(of, 0, None);
        node.name = ComponentName::try_new(name).expect("a name");
        node
    };
    let with = |nodes: &[(&str, &str)], life| DesiredTopology {
        components: nodes.iter().map(|(of, name)| named(of, name)).collect(),
        beginnings: { nodes.iter() }
            .map(|(of, _)| (id(of), beginning(life)))
            .collect(),
        ..kit.empty.clone()
    };
    let current = with(&[("email", "email"), ("big-orders", "big-orders")], 1);
    let desired = [("orders", "orders"), ("rush-orders", "big-orders"), ("big-orders", "email")];
    let desired = with(&desired, 2);
    let kept = [id("email")].into();
    let mut target = desired.clone();
    target.keeps(&current, &kept);
    let waiting = target.waits_for_what_is_kept(&desired, &current, &kept);
    assert_eq!(waiting, [id("big-orders"), id("rush-orders")].into());
    let mut names: Vec<_> = target
        .components
        .iter()
        .map(|it| it.name.as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["big-orders", "email", "orders"]);
    assert!(target.has_component(&id("big-orders")));
    // Its data is of the life that it has, whatever the change says of it.
    let lives = [("big-orders", 1), ("email", 1), ("orders", 2)];
    let lives = lives.map(|(of, life)| (id(of), beginning(life)));
    assert_eq!(target.beginnings, lives.into());
}

/// `email` comes only to be erased, with `corp`, which reads the old `vault`. `audit` uses another
/// `vault`, so it waits. The graph has nothing yet.
#[test]
fn p6_t3_what_the_provider_of_an_erased_component_reads_is_waited_for() {
    let kit = Kit::new();
    let email = Entry {
        uses_corp: true,
        ..Entry::default()
    };
    let parts = kit.topology(&Definition::default().with("email", email));
    let mut whole = kit.empty.clone();
    let audit = kit.node("audit", 0, Some(resource("vault")));
    whole.components.push(audit);
    let another = (ResourcePurpose::SecretStore, "another vault".to_owned());
    adds(&mut whole, "vault", another);
    let ids = [id("email")].into();
    let mut target = whole.clone();
    target.keeps(&parts, &ids);
    let has = kit.empty.beside(&parts, &ids);
    let waiting = target.waits_for_what_is_kept(&whole, &has, &ids);
    assert_eq!(waiting, [id("audit")].into());
    assert!(!target.has_component(&id("audit")));
}

/// The removal of `email` is kept. `audit` is to have its name and another `corp`, so it keeps the
/// `corp` that it has. `returns`, which is new, waits for the other one.
#[test]
fn p6_t3_a_component_that_waits_for_a_name_holds_its_resources() {
    let kit = Kit::new();
    let uses = |uses_corp| Entry {
        uses_corp,
        ..Entry::default()
    };
    let runs = Definition::default().with("audit", uses(true));
    let current = kit.topology(&runs.with("email", uses(false)));
    let next = Definition {
        corp: Some(1),
        ..runs.with("returns", uses(true))
    };
    let mut desired = kit.topology(&next);
    for node in &mut desired.components {
        if *node.descriptor.id() == id("audit") {
            node.name = ComponentName::try_new("email").expect("a name");
        }
    }
    let kept = [id("email")].into();
    let mut target = desired.clone();
    target.keeps(&current, &kept);
    let waiting = target.waits_for_what_is_kept(&desired, &current, &kept);
    assert_eq!(waiting, [id("audit"), id("returns")].into());
    assert!(target.has_as(&current, &resource("corp")));
    assert!(!target.has_component(&id("returns")));
}
