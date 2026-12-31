// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Export and normal form against the fixture component types: one test for each
//! rule of 3.13, the refusals of 6.2, and that an export never holds a
//! resolved value. Each round trip also asserts laws 1 and 3 (6.4).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Value};

use super::{export, export_component, ComponentExport, ExportOptions};
use crate::definition::compile::tests::{component_types, providers, INSTANCE};
use crate::definition::{compile, normalize, CompileContext, GraphDefinition, GraphDefinitionExt};
use crate::graph::*;
use crate::management::DesiredInstance;

/// What the tests compile and export against.
struct Host {
    component_types: ComponentTypeRegistry,
    providers: crate::definition::ProviderRegistry,
    host: crate::definition::HostFacts,
    parameters: BTreeMap<String, Value>,
}

impl Host {
    fn new() -> Self {
        Self {
            component_types: component_types(),
            providers: providers(),
            host: crate::definition::HostFacts::new(),
            parameters: BTreeMap::new(),
        }
    }

    fn parameter(mut self, name: &str, value: Value) -> Self {
        self.parameters.insert(name.into(), value);
        self
    }

    fn context(&self) -> CompileContext<'_> {
        CompileContext::new(&self.component_types, INSTANCE)
            .with_provider_registry(&self.providers)
            .with_host_facts(&self.host)
            .with_parameters(&self.parameters)
    }

    fn seed(&self, definition: &GraphDefinition) -> DesiredInstance {
        compile(definition, &self.context())
            .unwrap_or_else(|error| panic!("the definition compiles: {error}"))
            .normalized()
            .unwrap()
    }

    fn export(&self, desired: &DesiredInstance, exact: bool) -> GraphDefinition {
        export(
            desired,
            &self.context(),
            ExportOptions {
                exact,
                ..ExportOptions::default()
            },
        )
        .unwrap_or_else(|error| panic!("the state exports: {error}"))
    }

    fn normalize(&self, definition: &GraphDefinition) -> GraphDefinition {
        normalize(definition, &self.context())
            .unwrap_or_else(|error| panic!("the definition normalizes: {error}"))
    }

    /// The export of what `text` seeds, checked against its normal form
    /// (law 1) and against the state it compiles back to (law 3).
    fn round(&self, text: &str) -> GraphDefinition {
        self.round_definition(&GraphDefinition::from_yaml(text).unwrap())
    }

    /// [`Self::round`] of a definition.
    fn round_definition(&self, definition: &GraphDefinition) -> GraphDefinition {
        let definition = definition.clone();
        let stored = self.seed(&definition);
        let exported = self.export(&stored, false);
        assert_eq!(exported, self.normalize(&definition), "law 1");
        assert_eq!(
            self.normalize(&exported),
            exported,
            "the normal form is stable"
        );
        let again = compile(&exported, &self.context().with_current(&stored))
            .unwrap()
            .normalized()
            .unwrap();
        assert_eq!(again, stored, "law 3");
        exported
    }
}

fn value(definition: &GraphDefinition) -> Value {
    serde_json::to_value(definition).unwrap()
}

fn inputs(definition: &GraphDefinition, name: &str) -> Vec<Value> {
    let entry = definition
        .components()
        .find(|(_, each, _)| each.as_str() == name)
        .map(|(_, _, entry)| entry)
        .unwrap_or_else(|| panic!("no component `{name}`"));
    entry
        .inputs
        .iter()
        .map(|input| serde_json::to_value(input).unwrap())
        .collect()
}

#[test]
fn rule_1_sections_follow_the_format_and_empty_ones_are_omitted() {
    let exported = Host::new().round(
        r#"
version: 1
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders], config: {query: "MATCH (o) RETURN o"}}
sources:
  orders: {kind: test.source/source}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: ./data}}
defaults: {stateStore: main}
parameters:
  P: {default: 1}
instance: {shutdownTimeoutMs: 1000}
"#,
    );
    let text = exported.to_yaml();
    let order: Vec<usize> = [
        "version:",
        "parameters:",
        "instance:",
        "defaults:",
        "stateStores:",
        "sources:",
        "continuousModels:",
    ]
    .iter()
    .map(|section| {
        text.lines()
            .position(|line| line.starts_with(section))
            .unwrap_or_else(|| panic!("no `{section}` in\n{text}"))
    })
    .collect();
    assert_eq!(order[0], 0, "`version` is first:\n{text}");
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{text}");
    for empty in [
        "secretStores:",
        "identityProviders:",
        "bootstrapProviders:",
        "reactions:",
        "services:",
    ] {
        assert!(!text.contains(empty), "`{empty}` is empty:\n{text}");
    }
}

#[test]
fn rule_2_keys_are_sorted_and_lists_keep_their_order() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  c: {kind: test.source/feed}
  a: {kind: test.source/feed}
  b: {kind: test.source/feed}
reactions:
  sink:
    kind: test.reaction/reaction
    inputs: [c, a, b]
    description: Reads three feeds.
"#,
    );
    assert_eq!(
        inputs(&exported, "sink"),
        [json!("c"), json!("a"), json!("b")]
    );
    let text = exported.to_yaml();
    let at = |key: &str| {
        text.find(key)
            .unwrap_or_else(|| panic!("no {key} in\n{text}"))
    };
    assert!(at("description:") < at("inputs:"), "{text}");
    assert!(at("inputs:") < at("kind: test.reaction/reaction"), "{text}");
}

#[test]
fn rule_3_the_definition_directory_is_substituted_and_references_stay_written() {
    let host = Host::new().parameter("THRESHOLD", json!(30));
    let definition = crate::definition::load::load(
        r#"
version: 1
parameters:
  THRESHOLD: {default: 25}
sources:
  orders: {kind: test.source/source, config: {host: "${definition:dir}/orders"}}
continuousModels:
  hot:
    kind: test.continuous-model/model
    inputs: [orders]
    config: {query: "MATCH (o) WHERE o.total > ${param:THRESHOLD} RETURN o"}
"#,
        &crate::definition::load::LoadOptions {
            directory: Some("/srv/graph".into()),
        },
    )
    .unwrap();
    let stored = host.seed(&definition);
    let exported = host.export(&stored, false);
    assert_eq!(exported, host.normalize(&definition));
    let written = value(&exported);
    assert_eq!(
        written["sources"]["orders"]["config"]["host"],
        json!("/srv/graph/orders")
    );
    assert_eq!(
        written["continuousModels"]["hot"]["config"]["query"],
        json!("MATCH (o) WHERE o.total > ${param:THRESHOLD} RETURN o")
    );
    assert_eq!(written["parameters"], json!({"THRESHOLD": {"default": 25}}));
}

#[test]
fn rule_4_anchors_and_aliases_are_expanded() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  a: {kind: test.source/source, config: &settings {host: db, port: 5432}}
  b: {kind: test.source/source, config: *settings}
"#,
    );
    let text = exported.to_yaml();
    assert!(!text.contains('&') && !text.contains('*'), "{text}");
    assert_eq!(
        value(&exported)["sources"]["b"]["config"],
        json!({"host": "db", "port": 5432})
    );
}

/// The component `late`'s ID in the rule 5 tests, so that it can write its
/// default stream.
const LATE: &str = "00000000-0000-4000-8000-0000000000a1";

/// Each structural field an author can write equal to its effective
/// default, as `(section, name, field, value)`: the definition writes each,
/// and a definition that writes none inherits them all.
fn authored_defaults() -> Vec<(&'static str, &'static str, &'static str, Value)> {
    vec![
        ("graph", "", "kind", json!("memory")),
        ("instance", "", "shutdownTimeoutMs", json!(60000)),
        (
            "instance",
            "",
            "telemetry",
            json!({"profile": "off", "linkLimits": {"maxLinks": 128}}),
        ),
        ("defaults", "", "stateStore", json!("memory")),
        ("defaults", "", "autoStart", json!(true)),
        ("defaults", "", "buffer", json!(1000)),
        ("defaults", "", "reorderWindowMs", json!(0)),
        ("stateStores", "main", "temporary", json!(false)),
        ("sources", "orders", "autoStart", json!(true)),
        ("continuousModels", "late", "stateStore", json!("memory")),
        (
            "continuousModels",
            "late",
            "ports",
            json!({"out": {"buffer": 1000}}),
        ),
        ("continuousModels", "late", "reorderWindowMs", json!(0)),
        ("continuousModels", "late", "identity", json!("none")),
        ("continuousModels", "late", "bootstrap", json!("inputs")),
    ]
}

/// A definition of `orders`, `late` and the store `main` that writes each
/// of `fields`.
fn written(fields: &[(&str, &str, &str, Value)]) -> GraphDefinition {
    let mut document = json!({
        "version": 1,
        "instance": {"allowExternalComponentIds": true},
        "stateStores": {"main": {"kind": "test.state-store/indexes", "config": {"path": "./data"}}},
        "sources": {"orders": {"kind": "test.source/source"}},
        "continuousModels": {
            "late": {"kind": "test.continuous-model/stateful", "id": LATE, "inputs": ["orders"]},
            "watch": {"kind": "test.continuous-model/stateful", "inputs": ["late"]},
        },
        "reactions": {"notify": {"kind": "test.reaction/reaction", "inputs": ["late"]}},
    });
    for (section, name, field, value) in fields {
        let entry = if name.is_empty() {
            document[*section] = document.get(*section).cloned().unwrap_or(json!({}));
            &mut document[*section]
        } else {
            &mut document[*section][*name]
        };
        entry[*field] = value.clone();
    }
    serde_json::from_value(document).unwrap()
}

/// `field` of the exported `definition`, as `(section, name, field)` says.
fn exported_field(definition: &GraphDefinition, section: &str, name: &str, field: &str) -> Value {
    let document = value(definition);
    let entry = if name.is_empty() {
        &document[section]
    } else {
        &document[section][name]
    };
    entry.get(field).cloned().unwrap_or(Value::Null)
}

#[test]
fn rule_5_a_structural_field_the_author_wrote_is_written_back_even_when_it_is_the_default() {
    let host = Host::new();
    for case in authored_defaults() {
        let (section, name, field, value) = &case;
        let exported = host.round_definition(&written(std::slice::from_ref(&case)));
        assert_eq!(
            exported_field(&exported, section, name, field),
            *value,
            "{section}.{name}.{field} is written back as written"
        );
        // Written equal to its default, it says the same as an inherited
        // value: the stored state differs only in what it records.
        let inherited = host.round_definition(&written(&[]));
        assert_eq!(
            exported_field(&inherited, section, name, field),
            Value::Null,
            "{section}.{name}.{field} is omitted where the author did not write it"
        );
    }
    // All of them together come back as written, in one document, and in
    // the export a write-back makes (Drasi Server's `persistConfig`).
    let all = written(&authored_defaults());
    let exported = host.round_definition(&all);
    let written_back = export(
        &host.seed(&all),
        &host.context(),
        ExportOptions::authored_ids(),
    )
    .unwrap();
    for (section, name, field, value) in authored_defaults() {
        assert_eq!(exported_field(&exported, section, name, field), value);
        assert_eq!(
            exported_field(&written_back, section, name, field),
            value,
            "the write-back keeps {section}.{name}.{field}"
        );
    }
}

#[test]
fn rule_5_an_authored_store_and_capacity_equal_to_the_default_stay_when_defaults_change() {
    let host = Host::new();
    let exported = host.round(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: ./data}}
sources:
  orders: {kind: test.source/source}
continuousModels:
  late: {kind: test.continuous-model/stateful, stateStore: memory, ports: {out: {buffer: 32}}, inputs: [orders]}
  other: {kind: test.continuous-model/stateful, inputs: [orders]}
"#,
    );
    assert_eq!(
        value(&exported)["continuousModels"]["late"]["stateStore"],
        json!("memory")
    );
    assert_eq!(
        value(&exported)["continuousModels"]["other"].get("stateStore"),
        None
    );
    // The author adds `defaults.stateStore` to the exported document: the
    // component that named `memory` stays on it, the one that inherited
    // the default moves.
    let mut edited = exported.clone();
    edited.defaults =
        Some(serde_json::from_value(json!({"stateStore": "main", "buffer": 64})).unwrap());
    let stored = host.seed(&edited);
    let component = |name: &str| {
        let mut components = stored.topology.components.iter();
        components
            .find(|component| component.name.as_str() == name)
            .unwrap()
    };
    let slot_store = |name: &str| {
        let ComponentConstruction::Factory(specification) = &component(name).construction else {
            panic!("a component of a type");
        };
        let state = specification.dependencies.get("state");
        state.map(|resources| resources[0].to_string())
    };
    // A component of the contract keeps its indexes in memory without a store.
    assert_eq!(slot_store("late"), None);
    assert_eq!(slot_store("other").as_deref(), Some("state-store/main"));
    let capacity = |name: &str| {
        let flow = component(name).descriptor.flow();
        flow.buffers[&PortId::try_new("out").unwrap()].get()
    };
    assert_eq!(capacity("late"), 32, "the capacity the author wrote stays");
    assert_eq!(
        capacity("other"),
        64,
        "the inherited capacity follows the default"
    );
    let again = host.export(&stored, false);
    assert_eq!(
        value(&again)["continuousModels"]["late"]["stateStore"],
        json!("memory")
    );
    assert_eq!(
        value(&again)["continuousModels"]["other"].get("stateStore"),
        None
    );
}

#[test]
fn rule_6_config_holds_exactly_the_keys_the_author_gave() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  orders: {kind: test.source/source, config: {}}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders], config: {query: "MATCH (o) RETURN o"}}
"#,
    );
    let written = value(&exported);
    assert_eq!(written["sources"]["orders"].get("config"), None);
    assert_eq!(
        written["continuousModels"]["late"]["config"],
        json!({"query": "MATCH (o) RETURN o"})
    );
}

#[test]
fn rule_7_an_input_takes_its_shortest_form() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  wide: {kind: test.source/source, config: {late: true}}
  feed: {kind: test.source/feed}
  stock: {kind: test.source/feed}
  a.b: {kind: test.source/feed}
reactions:
  notify:
    kind: test.reaction/reaction
    inputs:
    - {from: stock, port: out, toPort: stock}
    - {from: wide, port: late, toPort: late}
    - {from: feed}
    - a.b
"#,
    );
    assert_eq!(
        inputs(&exported, "notify"),
        [
            json!("stock"),
            json!({"from": "wide", "port": "late", "toPort": "late"}),
            json!("feed"),
            json!("a.b"),
        ]
    );
}

#[test]
fn rule_8_bootstrap_says_whether_the_inputs_supply_starting_state() {
    let host = Host::new();
    let none = host.round(
        r#"
version: 1
sources:
  a: {kind: test.source/source}
  b: {kind: test.source/source}
continuousModels:
  t:
    kind: test.continuous-model/join
    bootstrap: none
    inputs: [a, b]
"#,
    );
    assert_eq!(
        value(&none)["continuousModels"]["t"]["bootstrap"],
        json!("none")
    );
    assert_eq!(inputs(&none, "t"), [json!("a"), json!("b")]);
    let some = host.round(
        r#"
version: 1
sources:
  a: {kind: test.source/source}
  b: {kind: test.source/source}
continuousModels:
  t:
    kind: test.continuous-model/join
    bootstrap: inputs
    inputs: [a, b]
"#,
    );
    // Written, `bootstrap: inputs` stays (rule 5).
    assert_eq!(
        value(&some)["continuousModels"]["t"]["bootstrap"],
        json!("inputs")
    );
    assert_eq!(inputs(&some, "t"), [json!("a"), json!("b")]);
}

#[test]
fn rule_9_every_component_store_and_provider_of_a_kind_carries_its_version() {
    let host = Host::new();
    let exported = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: ./data}}
  scratch: {kind: drasi.state-store/memory, config: {enableArchive: true}}
sources:
  orders: {kind: test.source/source}
reactions:
  audit: {kind: test.reaction/plain, inputs: [orders]}
"#,
    );
    let written = value(&exported);
    assert_eq!(written["sources"]["orders"]["version"], json!("1"));
    assert_eq!(written["stateStores"]["main"]["version"], json!("1"));
    assert_eq!(written["secretStores"]["vault"]["version"], json!("1"));
    assert_eq!(written["stateStores"]["scratch"].get("version"), None);
    assert_eq!(written["reactions"]["audit"]["version"], json!("1"));
}

#[test]
fn rule_10_ids_are_written_only_for_exact_identity() {
    let host = Host::new();
    let definition = GraphDefinition::from_yaml(
        r#"
version: 1
instance: {id: test-instance}
sources:
  orders: {kind: test.source/source}
continuousModels:
  late: {kind: test.continuous-model/model, inputs: [orders]}
"#,
    )
    .unwrap();
    let stored = host.seed(&definition);
    let plain = host.export(&stored, false);
    assert!(plain.components().all(|(_, _, entry)| entry.id.is_none()));
    assert_eq!(plain.instance, None);
    assert_eq!(plain, host.normalize(&definition));
    let exact = host.export(&stored, true);
    for component in &stored.topology.components {
        let (_, _, entry) = exact
            .components()
            .find(|(_, name, _)| name.as_str() == component.name.as_str())
            .unwrap();
        assert_eq!(entry.id.as_ref(), Some(component.descriptor.id()));
    }
    assert_eq!(
        exact
            .instance
            .as_ref()
            .and_then(|instance| instance.id.as_deref()),
        Some(INSTANCE)
    );
    let mut again = compile(&exact, &host.context().with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    // The exact document writes every ID, so each is now an authored one.
    for component in &stored.topology.components {
        let id = component.descriptor.id();
        let record = again.configuration.components.get_mut(id).unwrap();
        assert_eq!(record.authored_ids, [id.clone()].into());
        record.authored_ids.clear();
    }
    again
        .configuration
        .components
        .retain(|_, record| !record.is_empty());
    assert_eq!(again, stored);
}

/// The record keeps which component IDs the author wrote, while the
/// components keep them, and an export of authored IDs writes exactly those:
/// an allocated ID never becomes an authored one (P4).
#[test]
fn an_export_of_authored_ids_writes_exactly_the_ids_the_author_wrote() {
    let host = Host::new();
    let chosen = ComponentId::generate();
    let definition = GraphDefinition::from_yaml(&format!(
        r#"
version: 1
instance: {{allowExternalComponentIds: true}}
sources:
  orders: {{kind: test.source/source, id: {chosen}}}
continuousModels:
  late: {{kind: test.continuous-model/model, inputs: [orders]}}
"#
    ))
    .unwrap();
    let stored = host.seed(&definition);
    let late = stored
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == "late")
        .unwrap()
        .descriptor
        .id()
        .clone();
    let authored: BTreeSet<ComponentId> = stored
        .configuration
        .components
        .values()
        .flat_map(|record| record.authored_ids.iter().cloned())
        .collect();
    assert_eq!(authored, [chosen.clone()].into());
    let ids = |options: ExportOptions, desired: &DesiredInstance| {
        let exported = export(desired, &host.context(), options).unwrap();
        exported
            .components()
            .map(|(_, name, entry)| (name.clone(), entry.id.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        ids(ExportOptions::authored_ids(), &stored),
        BTreeMap::from([("late".to_string(), None), ("orders".to_string(), Some(chosen.clone())),])
    );
    assert!(ids(ExportOptions::default(), &stored)
        .values()
        .all(Option::is_none));
    assert_eq!(
        ids(ExportOptions::exact(), &stored)["late"].as_ref(),
        Some(&late)
    );
    // The written-back document compiles to the same state, and its export
    // writes the same IDs again: the allocated ID stays allocated.
    let written = export(&stored, &host.context(), ExportOptions::authored_ids()).unwrap();
    let again = compile(&written, &host.context().with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    assert_eq!(again, stored);
    assert_eq!(
        export(&again, &host.context(), ExportOptions::authored_ids()).unwrap(),
        written
    );
    // The ID stays authored while the component keeps it, so a change that
    // leaves `id` out (as the default export does) keeps writing it back; a
    // component that replaces it under another name gets an allocated ID.
    let unwritten = |source: &str| {
        GraphDefinition::from_yaml(&format!(
            "version: 1\ninstance: {{allowExternalComponentIds: true}}\nsources:\n  {source}: {{kind: test.source/source}}\ncontinuousModels:\n  late: {{kind: test.continuous-model/model, inputs: [{source}]}}\n"
        ))
        .unwrap()
    };
    let later = compile(&unwritten("orders"), &host.context().with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    assert_eq!(later, stored);
    let replaced = compile(&unwritten("stock"), &host.context().with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    assert!(ids(ExportOptions::authored_ids(), &replaced)
        .values()
        .all(Option::is_none));
}

#[test]
fn rule_11_references_and_names_are_spelled_as_authored() {
    let host = Host::new();
    let one_store = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
sources:
  orders:
    kind: test.source/source
    config: {host: "${env:PGHOST:-localhost}", password: "${secret:vault/PG_PASSWORD}"}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config:
      query: "MATCH (o) WHERE o.note = '$${env:NOT_A_REFERENCE}' RETURN o"
"#,
    );
    let written = value(&one_store);
    assert_eq!(
        written["sources"]["orders"]["config"],
        json!({"host": "${env:PGHOST:-localhost}", "password": "${secret:PG_PASSWORD}"})
    );
    assert_eq!(
        written["secretStores"]["vault"]["config"]["key"],
        json!("${env:VAULT_KEY}")
    );
    assert_eq!(
        written["continuousModels"]["late"]["config"],
        json!({
            "query": "MATCH (o) WHERE o.note = '$${env:NOT_A_REFERENCE}' RETURN o",
        })
    );
    let two_stores = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
  other: {kind: test.secret-store/secrets, config: {path: /run/other, key: "${env:VAULT_KEY}"}}
sources:
  orders: {kind: test.source/source, config: {password: "${secret-json:vault/PG_PASSWORD}"}}
"#,
    );
    assert_eq!(
        value(&two_stores)["sources"]["orders"]["config"]["password"],
        json!("${secret-json:vault/PG_PASSWORD}")
    );
}

#[test]
fn an_export_refuses_listing_every_item_the_format_cannot_say() {
    let host = Host::new();
    let mut stored = host.seed(
        &GraphDefinition::from_yaml(
            r#"
version: 1
sources:
  orders: {kind: test.source/feed}
reactions:
  log: {kind: test.reaction/plain, inputs: [orders]}
"#,
        )
        .unwrap(),
    );
    let topology = &mut stored.topology;
    for (id, entry) in [
        (
            "custom-store",
            ResourceEntry::custom("acme/vault", json!({"url": "https://vault"})).unwrap(),
        ),
        ("loose", ResourceEntry::Middleware {}),
    ] {
        let id = ResourceId::try_new(id).unwrap();
        topology.resources.push(ResourceSpecification {
            id: id.clone(),
            purpose: ResourcePurpose::Component,
            ownership: ResourceOwnership::Graph,
            binding: Arc::from(id.as_str()),
        });
        topology.resource_configurations.insert(id, entry);
    }
    let refused = export(&stored, &host.context(), ExportOptions::default()).unwrap_err();
    assert_eq!(refused.items.len(), 2, "{refused}");
    assert!(
        refused.items[0].contains("`custom-store` is a custom `acme/vault` entry"),
        "{refused}"
    );
    assert!(
        refused.items[1].contains("`loose` has no recorded origin"),
        "{refused}"
    );
}

#[test]
fn a_component_export_tells_no_entry_from_a_refusal() {
    let host = Host::new();
    let mut stored = host.seed(
        &GraphDefinition::from_yaml(
            r#"
version: 1
sources:
  orders: {kind: test.source/feed}
reactions:
  log: {kind: test.reaction/plain, inputs: [orders]}
"#,
        )
        .unwrap(),
    );
    let id_of = |stored: &DesiredInstance, name: &str| {
        stored
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == name)
            .map(|component| component.descriptor.id().clone())
            .unwrap()
    };
    let orders = id_of(&stored, "orders");
    let log = id_of(&stored, "log");

    // A component a component type built has an entry.
    let ComponentExport::Entry(entry) =
        export_component(&stored, &host.context(), &orders).unwrap()
    else {
        panic!("a component of a type has an entry");
    };
    assert_eq!(entry.kind, "test.source/feed");

    // A component the configuration does not hold has none.
    let unknown = ComponentId::generate();
    assert_eq!(
        export_component(&stored, &host.context(), &unknown).unwrap(),
        ComponentExport::NoEntry(format!(
            "component `{unknown}` is not part of the author's configuration"
        ))
    );

    // A component whose kind is not registered has the entry it is stored with (unit
    // rule 26), never "no entry".
    let unregistered = ComponentTypeRegistry::default();
    let without_the_type =
        export_component(&stored, &CompileContext::new(&unregistered, INSTANCE), &log).unwrap();
    assert_eq!(
        without_the_type,
        export_component(&stored, &host.context(), &log).unwrap()
    );
    assert!(matches!(without_the_type, ComponentExport::Entry(entry)
        if entry.kind == "test.reaction/plain" && entry.version.as_deref() == Some("1")));

    // An object the program supplied has no kind, so no entry.
    stored
        .topology
        .components
        .iter_mut()
        .find(|component| component.name.as_str() == "log")
        .unwrap()
        .construction = ComponentConstruction::External {
        binding: BindingToken::generate(),
    };
    assert_eq!(
        export_component(&stored, &host.context(), &log).unwrap(),
        ComponentExport::NoEntry(
            "component `log` is an object the program supplied, which has no kind".into()
        )
    );
}

#[test]
fn an_export_never_holds_a_resolved_secret_environment_or_parameter_value() {
    // These variables are this test's own; nextest runs it in its own process.
    std::env::set_var("DRASI_EXPORT_TEST_HOST", "resolved-host-value");
    std::env::set_var("DRASI_EXPORT_TEST_CAPACITY", "4343");
    std::env::set_var("DRASI_EXPORT_TEST_KEY", "resolved-key-value");
    let host = Host::new().parameter("TOTAL", json!(4242));
    let exported = host.round(
        r#"
version: 1
parameters:
  TOTAL: {}
instance: {startupTimeoutMs: "${env:DRASI_EXPORT_TEST_CAPACITY}", shutdownTimeoutMs: "${param:TOTAL}"}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:DRASI_EXPORT_TEST_KEY}"}}
sources:
  orders:
    kind: test.source/source
    config:
      host: "${env:DRASI_EXPORT_TEST_HOST}"
      password: "${env:DRASI_EXPORT_TEST_KEY}"
continuousModels:
  late:
    kind: test.continuous-model/model
    config:
      token: "${secret:API_TOKEN}"
      query: "MATCH (o) WHERE o.total > ${param:TOTAL} RETURN o"
    inputs: [orders]
"#,
    );
    assert_eq!(
        exported.instance.as_ref().unwrap().shutdown_timeout_ms,
        Some(crate::definition::Setting::Reference(
            "${param:TOTAL}".into()
        ))
    );
    let text = exported.to_yaml();
    for resolved in ["resolved-host-value", "4343", "resolved-key-value", "4242"] {
        assert!(
            !text.contains(resolved),
            "`{resolved}` is exported:\n{text}"
        );
    }
    for written in [
        "${env:DRASI_EXPORT_TEST_HOST}",
        "${env:DRASI_EXPORT_TEST_CAPACITY}",
        "${env:DRASI_EXPORT_TEST_KEY}",
        "${secret:API_TOKEN}",
        "${param:TOTAL}",
    ] {
        assert!(
            text.contains(written),
            "`{written}` is not exported:\n{text}"
        );
    }
}

/// A kind that marks a setting the author writes as a component's name, by
/// hand, gets the value stored and exported as written: no component is
/// looked up, so a name that is no component is not refused either.
#[test]
fn a_hand_marked_authored_setting_is_stored_and_exported_as_written() {
    let host = Host::new();
    let text = r#"
version: 1
sources:
  orders: {kind: test.source/source}
reactions:
  email: {kind: test.reaction/marked, inputs: [orders], config: {target: orders}}
  other: {kind: test.reaction/marked, inputs: [orders], config: {target: missing}}
"#;
    let stored = host.seed(&GraphDefinition::from_yaml(text).unwrap());
    for (name, written) in [("email", "orders"), ("other", "missing")] {
        let component = stored
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == name)
            .unwrap();
        let ComponentConstruction::Factory(specification) = &component.construction else {
            panic!("`{name}` has a type");
        };
        assert_eq!(
            specification.configuration["target"],
            ConfigurationValue::Literal(json!(written)),
            "`{name}` stores its setting as written"
        );
    }
    let exported = value(&host.round(text));
    assert_eq!(exported["reactions"]["email"]["config"]["target"], "orders");
    assert_eq!(
        exported["reactions"]["other"]["config"]["target"],
        "missing"
    );
}

#[test]
fn a_definition_schema_types_each_kinds_config_as_an_author_writes_it() {
    let host = Host::new();
    let schema = crate::definition::definition_schema(&host.component_types, &host.providers);
    let branch = |definition: &str, kind: &str| {
        schema["definitions"][definition]["allOf"]
            .as_array()
            .unwrap_or_else(|| panic!("{definition} has no branches"))
            .iter()
            .find(|branch| branch["if"]["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("{definition} has no branch for {kind}"))
            .clone()
    };
    let model = branch("ComponentEntry", "test.continuous-model/model");
    let config = &model["then"]["properties"]["config"]["properties"];
    let settings: Vec<_> = config.as_object().unwrap().keys().collect();
    assert_eq!(settings, ["query", "token"]);
    assert_eq!(config["token"]["writeOnly"], true);
    let versions = branch("ComponentEntry", "test.source/versioned");
    assert_eq!(
        versions["then"]["properties"]["config"]["anyOf"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    branch("StoreEntry", "test.state-store/indexes");
    branch("SecretStoreEntry", "test.secret-store/secrets");
    branch("IdentityProviderEntry", "test.identity-provider/identity");
}

/// A definition validates against the composed schema with a reference at
/// every position that takes one, and does not with a reference where
/// none is taken or with a literal at a secret setting (3.10).
#[test]
fn a_definition_schema_takes_a_reference_wherever_a_setting_does_and_nowhere_else() {
    let host = Host::new();
    let schema = jsonschema::JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft7)
        .compile(&crate::definition::definition_schema(
            &host.component_types,
            &host.providers,
        ))
        .unwrap();
    let valid: Value = yaml_serde::from_str(
        r#"
version: 1
parameters: {P: {default: 1}}
instance: {startupTimeoutMs: "${param:P}", shutdownTimeoutMs: "${env:LIMIT:-32}", telemetry: {traceDirectives: "info,${param:P}"}}
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: "${env:VAULT_PATH:-/run}", key: "${env:VAULT_KEY}"}}
stateStores:
  disk: {kind: test.state-store/indexes, config: {path: "${definition:dir}/data-${param:P}"}}
sources:
  s:
    kind: test.source/source
    config: {host: "db-${param:P}", port: "${env:PORT}", password: "${secret:vault/PW}"}
continuousModels:
  t:
    kind: test.continuous-model/model
    inputs: [s]
    config:
      query: "MATCH (n) WHERE n.v > ${param:P} RETURN n"
      token: "${env-json:TOKEN}"
"#,
    )
    .unwrap();
    let problems = |document: &Value| -> Vec<String> {
        schema
            .validate(document)
            .err()
            .map(|errors| {
                errors
                    .map(|error| error.instance_path.to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    assert_eq!(problems(&valid), Vec::<String>::new());
    for (pointer, value) in [
        ("/sources/s/config/password", json!("hunter2")),
        ("/sources/s/config/password", json!("${param:P}")),
        ("/sources/s/config/password", json!("${env:PW:-hunter2}")),
        ("/sources/s/config/port", json!("1${param:P}")),
        ("/sources/s/config/host", json!("db-${env:HOST}")),
        ("/secretStores/vault/config/key", json!("${env:KEY}-suffix")),
        ("/instance/startupTimeoutMs", json!("${secret:TIMEOUT}")),
        ("/instance/startupTimeoutMs", json!("1${param:P}")),
        (
            "/instance/telemetry/traceDirectives",
            json!("info,${env:LEVEL}"),
        ),
        ("/instance/shutdownTimeoutMs", json!("${env-json:LIMIT}")),
        ("/sources/s/kind", json!("${env:KIND}")),
        ("/continuousModels/t/inputs/0", json!("${param:P}")),
    ] {
        let mut document = valid.clone();
        *document.pointer_mut(pointer).unwrap() = value.clone();
        assert!(
            !problems(&document).is_empty(),
            "{value} is accepted at {pointer}"
        );
    }
}

/// M1: the choice for the whole graph is stored and exported as its author wrote it. What a
/// merge starts from has it too.
#[test]
fn m1_the_choice_for_the_whole_graph_comes_back_as_written() {
    let host = Host::new();
    for written in [
        json!({"kind": "memory"}),
        json!({"kind": "logged", "stateStore": "main"}),
        json!({"kind": "logged", "stateStore": "main", "stepsBehind": 0}),
        json!({"kind": "logged", "stateStore": "main", "stepsBehind": 100}),
    ] {
        let mut definition = self::written(&[]);
        definition.graph = Some(serde_json::from_value(written.clone()).unwrap());
        let exported = host.round_definition(&definition);
        assert_eq!(value(&exported)["graph"], written);
        let stored = host.seed(&definition);
        assert_eq!(serde_json::to_value(&stored).unwrap()["graph"], written);
        let frame = super::frame(&stored, &host.context());
        assert_eq!(value(&frame)["graph"], written);
    }
    let nothing_said = host.round_definition(&self::written(&[]));
    assert_eq!(value(&nothing_said).get("graph"), None);
}
