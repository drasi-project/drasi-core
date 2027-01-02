// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graphs of the tutorials, as `lib/spec/tutorial_graphs.qnt` has them. The first test
//! here compares the two.

use std::{collections::BTreeMap, path::Path};

use serde_json::{json, Map, Value as Json};

/// What the models of a graph are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Models {
    /// Scripted models that keep the last item for each id and pass each record on.
    Scripted,
    /// Real Continuous Queries that pass each row on. They follow no script.
    Queries,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Source,
    Model,
    Reaction,
}

/// A component and the senders that it reads, as places in the list of the graph.
pub struct Component {
    pub name: &'static str,
    pub reads: &'static [usize],
    pub is_reaction: bool,
    /// It has `bootstrap: none` (B1).
    pub starts_empty: bool,
}

/// A source, which reads nothing, or a model.
const fn c(name: &'static str, reads: &'static [usize]) -> Component {
    Component {
        name,
        reads,
        is_reaction: false,
        starts_empty: false,
    }
}

const fn reaction(name: &'static str, reads: &'static [usize]) -> Component {
    Component {
        is_reaction: true,
        ..c(name, reads)
    }
}

const fn starts_empty(name: &'static str, reads: &'static [usize]) -> Component {
    Component {
        starts_empty: true,
        ..reaction(name, reads)
    }
}

pub struct Graph {
    pub name: &'static str,
    /// The connections of the model, and the example graph that uses them.
    pub in_the_model: (&'static str, &'static str),
    pub models: Models,
    pub components: &'static [Component],
    /// The join that waits for an input that lags, and how long, in milliseconds.
    pub window: Option<(usize, u64)>,
    /// The graph is logged, in the store [`DISK`].
    pub is_logged: bool,
}

/// The size of every buffer.
pub const BUFFER: usize = 2;

/// The store of a logged graph.
pub const DISK: &str = "disk";

pub const HIGH_RISK_CONTAINERS: Graph = Graph {
    name: "High Risk Containers",
    in_the_model: ("CONTAINERS_WITH_ALERTS", "tutorial_containers_with_alerts"),
    models: Models::Scripted,
    components: &[
        c("k8s", &[]),
        c("pod-containers", &[0]),
        c("devops", &[]),
        c("high-risk-containers", &[1, 2]),
        reaction("dashboard", &[3]),
        starts_empty("discord-alerts", &[3]),
    ],
    window: None,
    is_logged: false,
};

pub const WITH_A_WINDOW: Graph = Graph {
    name: "High Risk Containers with a window",
    window: Some((3, 1000)),
    ..HIGH_RISK_CONTAINERS
};

pub const GETTING_STARTED: Graph = Graph {
    name: "Getting Started",
    in_the_model: ("GETTING_STARTED", "tutorial_getting_started"),
    models: Models::Scripted,
    components: &[
        c("my-postgres", &[]),
        c("location-tracker", &[]),
        c("all-messages", &[0]),
        c("inactive-senders", &[0]),
        c("hello-world-senders", &[2]),
        c("message-counts", &[2]),
        c("messages-with-location", &[1, 2]),
        starts_empty("log-reaction", &[2, 4]),
    ],
    window: None,
    is_logged: false,
};

pub const WITH_QUERIES: Graph = Graph {
    name: "Getting Started with queries",
    models: Models::Queries,
    ..GETTING_STARTED
};

pub const BUILDING_COMFORT: Graph = Graph {
    name: "Building Comfort",
    in_the_model: ("BUILDING_COMFORT", "tutorial_building_comfort"),
    models: Models::Scripted,
    components: &[
        c("building-facilities", &[]),
        c("room-comfort", &[0]),
        c("floor-comfort-level-calc", &[1]),
        c("building-comfort-level-calc", &[2]),
        c("room-alert", &[1]),
        c("floor-alert", &[2]),
        c("building-alert", &[3]),
        reaction("dashboard", &[1, 2, 3, 4, 5, 6]),
        starts_empty("console-log", &[4, 5, 6]),
    ],
    window: None,
    is_logged: false,
};

pub const CURBSIDE_PICKUP: Graph = Graph {
    name: "Curbside Pickup",
    in_the_model: ("CURBSIDE", "tutorial_curbside"),
    models: Models::Scripted,
    components: &[
        c("retail-ops", &[]),
        c("physical-ops", &[]),
        c("orders-preparing", &[0]),
        c("orders-ready", &[0]),
        c("vehicles-parking", &[1]),
        c("vehicles-curbside", &[1]),
        c("pickup-state", &[0, 1]),
        c("delivery", &[6]),
        c("delay", &[6]),
        reaction("dashboard", &[2, 3, 4, 5, 7, 8]),
    ],
    window: None,
    is_logged: false,
};

pub const OBSERVABILITY: Graph = Graph {
    name: "OTel Observability",
    in_the_model: ("OBSERVABILITY", "tutorial_observability"),
    models: Models::Scripted,
    components: &[
        c("slo", &[]),
        c("k8s", &[]),
        c("otel", &[]),
        c("current-health", &[1, 2]),
        c("checkout-health", &[3]),
        c("slo-alert", &[0, 3]),
        c("slo-alert-notices", &[5]),
        c("service-dependencies", &[2]),
        c("checkout-heartbeat", &[2]),
        c("missing-heartbeat", &[8]),
        reaction("dashboard", &[3, 4, 5, 6, 7, 8, 9]),
        starts_empty("console-log", &[5, 7, 9]),
    ],
    window: None,
    is_logged: false,
};

/// The components of the example: no graph of a tutorial, for the tests of the checks.
pub const EXAMPLE: [Component; 3] = [
    c("orders", &[]),
    c("big-orders", &[0]),
    reaction("email", &[1]),
];

/// How often each setting of a component was changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// The component begins again.
    pub setting: u64,
    /// A new object that keeps the data.
    pub kept: u64,
    /// The same object.
    pub live: u64,
    /// The component is of the other kind (`other_kind.rs`).
    pub is_other: bool,
}

impl Settings {
    pub fn numbers(self) -> (u64, u64, u64) {
        (self.setting, self.kept, self.live)
    }
}

impl Graph {
    pub fn logged(&self) -> Self {
        Self {
            is_logged: true,
            ..*self
        }
    }

    pub fn all(&self) -> std::ops::Range<usize> {
        0..self.components.len()
    }

    pub fn name_of(&self, component: usize) -> &'static str {
        self.components[component].name
    }

    pub fn place(&self, name: &str) -> Option<usize> {
        self.components.iter().position(|it| it.name == name)
    }

    pub fn reads(&self, component: usize) -> &'static [usize] {
        self.components[component].reads
    }

    pub fn readers(&self, component: usize) -> Vec<usize> {
        let reads = |reader: &usize| self.reads(*reader).contains(&component);
        self.all().filter(reads).collect()
    }

    pub fn role(&self, component: usize) -> Role {
        if self.reads(component).is_empty() {
            Role::Source
        } else if self.components[component].is_reaction {
            Role::Reaction
        } else {
            Role::Model
        }
    }

    pub fn of_role(&self, role: Role) -> Vec<usize> {
        self.all().filter(|it| self.role(*it) == role).collect()
    }

    /// Whether the component follows a script.
    pub fn is_scripted(&self, component: usize) -> bool {
        self.models == Models::Scripted || self.role(component) != Role::Model
    }

    /// Every component before this one, and not the component itself.
    pub fn above(&self, component: usize) -> Vec<usize> {
        // Each component of a table comes after the senders that it reads.
        let mut above = vec![false; self.components.len()];
        for reader in (0..=component).rev() {
            if reader == component || above[reader] {
                for sender in self.reads(reader) {
                    above[*sender] = true;
                }
            }
        }
        self.all().filter(|it| above[*it]).collect()
    }

    pub fn section(&self, component: usize) -> &'static str {
        match self.role(component) {
            Role::Source => "sources",
            Role::Model => "continuousModels",
            Role::Reaction => "reactions",
        }
    }

    /// The entry of a component. Each input has an IN port with the name of its sender.
    pub fn entry(&self, component: usize, settings: Settings) -> Json {
        let Settings {
            setting,
            kept,
            live,
            is_other,
        } = settings;
        let ins: Vec<_> = { self.reads(component).iter() }
            .map(|sender| self.name_of(*sender))
            .collect();
        let mut entry = if self.is_scripted(component) {
            let role = match self.role(component) {
                Role::Source => "source",
                Role::Model => "continuous-model",
                Role::Reaction => "reaction",
            };
            let kind = if is_other { "other" } else { "scripted" };
            let kind = format!("test.{role}/{kind}");
            let mut config =
                json!({ "setting": setting, "keptSetting": kept, "liveSetting": live });
            if !ins.is_empty() {
                config["inputs"] = json!(ins);
            }
            json!({ "kind": kind, "config": config })
        } else {
            let more_than = setting + kept + live;
            let query = format!(
                "MATCH (n:Item) WHERE n.value > -{more_than}.5 RETURN n.id AS id, n.value AS value"
            );
            let config = json!({ "query": query, "result": { "label": "Item" } });
            json!({ "kind": "drasi.continuous-model/query", "config": config })
        };
        let input = |name: &&str| match self.is_scripted(component) {
            true => json!({ "from": name, "toPort": name }),
            false => json!(name),
        };
        if !ins.is_empty() {
            entry["inputs"] = ins.iter().map(input).collect();
        }
        if self.role(component) != Role::Reaction {
            entry["ports"] = json!({ "out": { "buffer": BUFFER } });
        }
        if self.components[component].starts_empty {
            entry["bootstrap"] = json!("none");
        }
        if let Some((_, window)) = self.window.filter(|(join, _)| *join == component) {
            entry["reorderWindowMs"] = json!(window);
        }
        entry
    }

    /// A definition with these entries, as text.
    pub fn yaml(&self, entries: impl IntoIterator<Item = (usize, Json)>) -> String {
        // Every JSON text is a YAML text.
        self.definition(entries).to_string()
    }

    /// The same for a whole graph, which says where its log is.
    pub fn whole_yaml(&self, entries: impl IntoIterator<Item = (usize, Json)>) -> String {
        let mut definition = self.definition(entries);
        if self.is_logged {
            definition["graph"] = json!({ "kind": "logged", "stateStore": DISK });
            definition["stateStores"] = json!({ DISK: { "kind": "test.state-store/scripted" } });
        }
        definition.to_string()
    }

    fn definition(&self, entries: impl IntoIterator<Item = (usize, Json)>) -> Json {
        let mut definition = json!({ "version": 1 });
        for (component, entry) in entries {
            let section = &mut definition[self.section(component)];
            if section.is_null() {
                *section = Json::Object(Map::new());
            }
            section[self.name_of(component)] = entry;
        }
        definition
    }
}

/// A connection of the model: the sender, its OUT port and the reader.
type Connection = (usize, usize, usize);

/// The numbers in the text.
fn numbers(text: &str) -> Vec<usize> {
    let parts = text.split(|it: char| !it.is_ascii_digit());
    parts.filter_map(|part| part.parse().ok()).collect()
}

/// The names in the comment before `pure val <NAME>`, and the text of the value.
fn value_of<'a>(model: &'a str, name: &str) -> (BTreeMap<usize, String>, &'a str) {
    let start = format!("  pure val {name}: Set[Connection] = ");
    let (before, after) = model.split_once(&start).expect("the connections");
    let lines: Vec<_> = { before.lines().rev() }
        .take_while(|line| line.starts_with("  //"))
        .collect();
    let lines = lines.iter().rev();
    let comment: Vec<_> = lines.map(|line| line.trim_start_matches("  // ")).collect();
    let comment = comment.join(" ");
    // `0 k8s, 1 pod-containers, 2 devops.`
    let names = comment.split([',', '.']).filter_map(|part| {
        let words: Vec<_> = part.split_whitespace().collect();
        match words.as_slice() {
            [place, name] => Some((place.parse().ok()?, (*name).to_owned())),
            _ => None,
        }
    });
    let ends = ["\n\n", "\n  pure val"].map(|it| after.find(it));
    let end = ends.into_iter().flatten().min();
    let value = &after[..end.unwrap_or(after.len())];
    (names.collect(), value)
}

fn connections_of(value: &str) -> Vec<Connection> {
    let numbers = numbers(value);
    { numbers.chunks_exact(3) }
        .map(|it| (it[0], it[1], it[2]))
        .collect()
}

#[test]
fn the_graphs_are_those_of_the_model() {
    let path = "../../lib/spec/tutorial_graphs.qnt";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    let model = std::fs::read_to_string(path).expect("the model");
    for graph in [
        HIGH_RISK_CONTAINERS,
        WITH_A_WINDOW,
        GETTING_STARTED,
        WITH_QUERIES,
        BUILDING_COMFORT,
        CURBSIDE_PICKUP,
        OBSERVABILITY,
    ] {
        let (connections, example) = graph.in_the_model;
        let (mut names, mut value) = value_of(&model, connections);
        let mut of_the_model = Vec::new();
        // `CONTAINERS_WITH_ALERTS` is `CONTAINERS` and one connection more.
        if let Some((other, more)) = value.split_once(".union(") {
            let (other_names, other_value) = value_of(&model, other);
            names.extend(other_names);
            of_the_model = connections_of(other_value);
            value = more;
        }
        of_the_model.extend(connections_of(value));
        of_the_model.sort_unstable();

        let ours = graph.all().map(|it| (it, graph.name_of(it).to_owned()));
        assert_eq!(names, ours.collect(), "{}: the names", graph.name);
        let read = |reader: usize| {
            let senders = graph.reads(reader).iter();
            senders.map(move |sender| (*sender, 0, reader))
        };
        let mut ours: Vec<Connection> = graph.all().flat_map(read).collect();
        ours.sort_unstable();
        assert_eq!(of_the_model, ours, "{}: the connections", graph.name);

        let module = model.split(&format!("module {example} {{")).nth(1);
        let module = module.expect("the example graph");
        let module = &module[..module.find("\n}").expect("the end of the module")];
        let uses = format!("CONNECTIONS = {connections},");
        assert!(module.contains(&uses), "{example} uses {connections}");
        let empty = module.split("NO_BOOTSTRAP = Set(").nth(1);
        let empty = empty.and_then(|it| it.split(')').next());
        let ours = graph.all().filter(|it| graph.components[*it].starts_empty);
        assert_eq!(
            numbers(empty.expect("who starts empty")),
            ours.collect::<Vec<_>>(),
            "{}: who starts empty (B1)",
            graph.name
        );
        let provided = module.split("FROM_PROVIDER = Set(").nth(1);
        assert!(provided.is_some_and(|it| it.starts_with(')')), "{example}");
        // `Graph::above` needs this order.
        assert!(graph
            .all()
            .all(|it| graph.reads(it).iter().all(|sender| *sender < it)));
        // K3.
        let mut reactions = graph.of_role(Role::Reaction).into_iter();
        assert!(reactions.all(|it| graph.readers(it).is_empty()));
    }
}
