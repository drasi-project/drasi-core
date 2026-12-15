// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A graph of the test components as data: what a test changes between
//! migrations, and what both the definition and the oracle are made from.

use std::collections::BTreeMap;

use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use serde_json::{json, Map, Value};

/// Where the graph keeps its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    /// The memory store: sources pull their steps and serve their rows
    /// through a bootstrap provider.
    Memory,
    /// A durable (RocksDB) store, the default store of every component:
    /// sources admit their steps to a journal that their subscribers read from
    /// the start.
    Durable,
}

/// A sequence source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: Option<String>,
    pub seed: u64,
    pub keys: u32,
    pub groups: u32,
    pub label: String,
}

/// A keyed total.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Total {
    /// The capacity of the input's pipe, when set.
    pub pipe: Option<u32>,
    pub id: Option<String>,
    pub input: String,
    pub group_by: String,
    pub sum: String,
    pub scale: i64,
    pub label: String,
    pub tag: String,
    /// `bootstrap: none`: start empty and follow changes.
    pub no_bootstrap: bool,
}

/// A map-filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// The capacity of the input's pipe, when set.
    pub pipe: Option<u32>,
    pub id: Option<String>,
    pub input: String,
    pub modulus: u32,
    pub remainder: u32,
    pub scale: i64,
    pub label: String,
}

/// A recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorder {
    /// The capacity of the input's pipe, when set.
    pub pipe: Option<u32>,
    pub id: Option<String>,
    pub input: String,
    /// The delivery recorder, with `delivery`.
    pub delivery: bool,
    pub note: String,
    /// The file the recorder also appends its records to.
    pub journal: Option<String>,
}

/// A results view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub id: Option<String>,
    pub input: String,
    pub note: String,
    /// `bootstrap: none`: start empty and follow changes.
    pub no_bootstrap: bool,
}

/// A graph of test components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub store: Store,
    pub sources: BTreeMap<String, Source>,
    pub totals: BTreeMap<String, Total>,
    pub filters: BTreeMap<String, Filter>,
    pub recorders: BTreeMap<String, Recorder>,
    pub views: BTreeMap<String, View>,
}

impl Spec {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            sources: BTreeMap::new(),
            totals: BTreeMap::new(),
            filters: BTreeMap::new(),
            recorders: BTreeMap::new(),
            views: BTreeMap::new(),
        }
    }

    pub fn source(mut self, name: &str, seed: u64, keys: u32, groups: u32) -> Self {
        self.sources.insert(
            name.into(),
            Source {
                id: None,
                seed,
                keys,
                groups,
                label: "Row".into(),
            },
        );
        self
    }

    pub fn total(mut self, name: &str, input: &str) -> Self {
        self.totals.insert(
            name.into(),
            Total {
                id: None,
                input: input.into(),
                group_by: "group".into(),
                sum: "value".into(),
                scale: 1,
                label: "Total".into(),
                tag: String::new(),
                no_bootstrap: false,
                pipe: None,
            },
        );
        self
    }

    pub fn filter(mut self, name: &str, input: &str, modulus: u32, remainder: u32) -> Self {
        self.filters.insert(
            name.into(),
            Filter {
                id: None,
                input: input.into(),
                modulus,
                remainder,
                scale: 1,
                label: "Kept".into(),
                pipe: None,
            },
        );
        self
    }

    pub fn recorder(mut self, name: &str, input: &str) -> Self {
        self.recorders.insert(
            name.into(),
            Recorder {
                id: None,
                input: input.into(),
                delivery: false,
                note: String::new(),
                pipe: None,
                journal: None,
            },
        );
        self
    }

    pub fn view(mut self, name: &str, input: &str) -> Self {
        self.views.insert(
            name.into(),
            View {
                id: None,
                input: input.into(),
                note: String::new(),
                no_bootstrap: false,
            },
        );
        self
    }

    pub fn delivery_recorder(mut self, name: &str, input: &str) -> Self {
        self = self.recorder(name, input);
        if let Some(recorder) = self.recorders.get_mut(name) {
            recorder.delivery = true;
        }
        self
    }

    /// The producer `name` reads, if it is a subscriber.
    pub fn input_of(&self, name: &str) -> Option<&str> {
        self.totals
            .get(name)
            .map(|total| total.input.as_str())
            .or_else(|| self.filters.get(name).map(|filter| filter.input.as_str()))
            .or_else(|| {
                self.recorders
                    .get(name)
                    .map(|recorder| recorder.input.as_str())
            })
            .or_else(|| self.views.get(name).map(|view| view.input.as_str()))
    }

    /// The subscribers of `producer`, in name order.
    pub fn subscribers_of(&self, producer: &str) -> Vec<String> {
        self.totals
            .keys()
            .chain(self.filters.keys())
            .chain(self.recorders.keys())
            .chain(self.views.keys())
            .filter(|name| self.input_of(name) == Some(producer))
            .cloned()
            .collect()
    }

    /// Every component name.
    pub fn names(&self) -> Vec<String> {
        self.sources
            .keys()
            .chain(self.totals.keys())
            .chain(self.filters.keys())
            .chain(self.recorders.keys())
            .chain(self.views.keys())
            .cloned()
            .collect()
    }

    fn durable(&self) -> bool {
        self.store == Store::Durable
    }

    /// The definition as JSON (which is YAML).
    pub fn to_json(&self) -> Value {
        let mut document = Map::new();
        document.insert("version".into(), json!(1));
        if self.durable() {
            document.insert(
                "stateStores".into(),
                json!({"main": {"kind": "drasi.state-store/rocksdb", "config": {"path": "main"}}}),
            );
            document.insert("defaults".into(), json!({"stateStore": "main"}));
        }
        let mut sources = Map::new();
        let mut providers = Map::new();
        for (name, source) in &self.sources {
            let mut entry = entry(
                "drasi.source/test-sequence",
                &source.id,
                json!({
                    "seed": source.seed,
                    "keys": source.keys,
                    "groups": source.groups,
                    "label": source.label,
                }),
            );
            if self.durable() {
                entry.insert(
                    "admission".into(),
                    json!({"stateStore": "main", "capacity": 100000}),
                );
            } else {
                let provider = format!("{name}-rows");
                providers.insert(
                    provider.clone(),
                    json!({"kind": "drasi.bootstrap-provider/test-sequence"}),
                );
                entry.insert("bootstrap".into(), json!({"provider": provider}));
            }
            sources.insert(name.clone(), Value::Object(entry));
        }
        document.insert("sources".into(), Value::Object(sources));
        if !providers.is_empty() {
            document.insert("bootstrapProviders".into(), Value::Object(providers));
        }
        let mut models = Map::new();
        for (name, total) in &self.totals {
            let mut config = json!({
                "groupBy": total.group_by,
                "sum": total.sum,
                "scale": total.scale,
                "label": total.label,
            });
            if !total.tag.is_empty() {
                config["tag"] = json!(total.tag);
            }
            let mut entry = entry("drasi.continuous-model/test-keyed-total", &total.id, config);
            entry.insert("inputs".into(), input(&total.input, total.pipe));
            if total.no_bootstrap {
                entry.insert("bootstrap".into(), json!("none"));
            }
            models.insert(name.clone(), Value::Object(entry));
        }
        for (name, filter) in &self.filters {
            let mut entry = entry(
                "drasi.continuous-model/test-map-filter",
                &filter.id,
                json!({
                    "modulus": filter.modulus,
                    "remainder": filter.remainder,
                    "scale": filter.scale,
                    "label": filter.label,
                }),
            );
            entry.insert("inputs".into(), input(&filter.input, filter.pipe));
            models.insert(name.clone(), Value::Object(entry));
        }
        if !models.is_empty() {
            document.insert("continuousModels".into(), Value::Object(models));
        }
        let mut reactions = Map::new();
        for (name, recorder) in &self.recorders {
            let mut config = json!({});
            if !recorder.note.is_empty() {
                config["note"] = json!(recorder.note);
            }
            if let Some(journal) = &recorder.journal {
                config["journal"] = json!(journal);
            }
            let kind = if recorder.delivery {
                "drasi.reaction/test-delivery-recorder"
            } else {
                "drasi.reaction/test-recorder"
            };
            let mut entry = entry(kind, &recorder.id, config);
            entry.insert("inputs".into(), input(&recorder.input, recorder.pipe));
            if recorder.delivery {
                entry.insert(
                    "delivery".into(),
                    json!({"maxStreams": 4, "receiptsPerStream": 64}),
                );
            }
            reactions.insert(name.clone(), Value::Object(entry));
        }
        for (name, view) in &self.views {
            let mut config = json!({});
            if !view.note.is_empty() {
                config["note"] = json!(view.note);
            }
            let mut entry = entry("drasi.reaction/test-results-view", &view.id, config);
            entry.insert("inputs".into(), input(&view.input, None));
            if view.no_bootstrap {
                entry.insert("bootstrap".into(), json!("none"));
            }
            reactions.insert(name.clone(), Value::Object(entry));
        }
        if !reactions.is_empty() {
            document.insert("reactions".into(), Value::Object(reactions));
        }
        Value::Object(document)
    }

    pub fn definition(&self) -> GraphDefinition {
        GraphDefinition::from_yaml(&self.to_json().to_string())
            .unwrap_or_else(|error| panic!("the spec's definition: {error}\n{}", self.to_json()))
    }

    /// Renames component `from` to `to`, keeping its subscribers on it.
    pub fn rename(&mut self, from: &str, to: &str, id: Option<String>) {
        if let Some(mut source) = self.sources.remove(from) {
            source.id = id.clone();
            self.sources.insert(to.into(), source);
        }
        if let Some(mut total) = self.totals.remove(from) {
            total.id = id.clone();
            self.totals.insert(to.into(), total);
        }
        if let Some(mut filter) = self.filters.remove(from) {
            filter.id = id.clone();
            self.filters.insert(to.into(), filter);
        }
        if let Some(mut recorder) = self.recorders.remove(from) {
            recorder.id = id.clone();
            self.recorders.insert(to.into(), recorder);
        }
        if let Some(mut view) = self.views.remove(from) {
            view.id = id;
            self.views.insert(to.into(), view);
        }
        for total in self.totals.values_mut() {
            if total.input == from {
                total.input = to.into();
            }
        }
        for filter in self.filters.values_mut() {
            if filter.input == from {
                filter.input = to.into();
            }
        }
        for recorder in self.recorders.values_mut() {
            if recorder.input == from {
                recorder.input = to.into();
            }
        }
        for view in self.views.values_mut() {
            if view.input == from {
                view.input = to.into();
            }
        }
    }

    /// The same graph with no fixed IDs, to seed a new instance from.
    pub fn without_ids(&self) -> Self {
        let mut spec = self.clone();
        spec.sources
            .values_mut()
            .for_each(|source| source.id = None);
        spec.totals.values_mut().for_each(|total| total.id = None);
        spec.filters
            .values_mut()
            .for_each(|filter| filter.id = None);
        spec.recorders
            .values_mut()
            .for_each(|recorder| recorder.id = None);
        spec.views.values_mut().for_each(|view| view.id = None);
        spec
    }

    /// Removes component `name`.
    pub fn remove(&mut self, name: &str) {
        self.sources.remove(name);
        self.totals.remove(name);
        self.filters.remove(name);
        self.recorders.remove(name);
        self.views.remove(name);
    }

    /// The definition of only the components `names`, for a merge.
    pub fn partial(&self, names: &[&str]) -> GraphDefinition {
        let mut document = self.to_json();
        for section in ["sources", "continuousModels", "reactions"] {
            if let Some(Value::Object(entries)) = document.get_mut(section) {
                entries.retain(|name, _| names.contains(&name.as_str()));
            }
        }
        if let Some(Value::Object(providers)) = document.get_mut("bootstrapProviders") {
            providers
                .retain(|name, _| names.iter().any(|source| name == &format!("{source}-rows")));
        }
        if let Value::Object(entries) = &mut document {
            entries.retain(|_, value| !matches!(value, Value::Object(map) if map.is_empty()));
        }
        GraphDefinition::from_yaml(&document.to_string())
            .unwrap_or_else(|error| panic!("the partial definition: {error}"))
    }
}

fn input(producer: &str, pipe: Option<u32>) -> Value {
    match pipe {
        Some(capacity) => json!([{"from": producer, "pipe": {"capacity": capacity}}]),
        None => json!([producer]),
    }
}

fn entry(kind: &str, id: &Option<String>, config: Value) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("kind".into(), json!(kind));
    if let Some(id) = id {
        entry.insert("id".into(), json!(id));
    }
    entry.insert("config".into(), config);
    entry
}
