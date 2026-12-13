// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Export and normal form against the fixture factories: one test for each
//! rule of 3.13, the refusals of 6.2, and that an export never holds a
//! resolved value. Each round trip also asserts laws 1 and 3 (6.4).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{json, Value};

use super::{export, ExportOptions};
use crate::definition::compile::tests::{factories, providers, INSTANCE};
use crate::definition::{
    compile, normalize, CompileContext, GraphDefinition, GraphDefinitionExt, InputEntry,
};
use crate::graph::*;
use crate::management::DesiredInstance;

/// What the tests compile and export against.
struct Host {
    factories: FactoryRegistry,
    providers: crate::definition::ProviderRegistry,
    host: crate::definition::HostFacts,
    parameters: BTreeMap<String, Value>,
}

impl Host {
    fn new() -> Self {
        Self {
            factories: factories(),
            providers: providers(),
            host: crate::definition::HostFacts::new(),
            parameters: BTreeMap::new(),
        }
    }

    fn applications(mut self, names: &[&str]) -> Self {
        self.host =
            std::mem::take(&mut self.host).with_application_components(names.iter().copied());
        self
    }

    fn parameter(mut self, name: &str, value: Value) -> Self {
        self.parameters.insert(name.into(), value);
        self
    }

    fn context(&self) -> CompileContext<'_> {
        CompileContext::new(&self.factories, INSTANCE)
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
        let definition = GraphDefinition::from_yaml(text).unwrap();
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
transformers:
  late: {kind: test/transformer, inputs: [orders], config: {query: "MATCH (o) RETURN o"}}
sources:
  orders: {kind: test/source}
storage:
  main: {kind: test/indexes, config: {path: ./data}}
defaults: {storage: main}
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
        "storage:",
        "sources:",
        "transformers:",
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
  c: {kind: test/feed}
  a: {kind: test/feed}
  b: {kind: test/feed}
reactions:
  sink:
    kind: test/plain-reaction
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
    assert!(at("inputs:") < at("kind: test/plain-reaction"), "{text}");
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
  orders: {kind: test/source, config: {host: "${definition:dir}/orders"}}
transformers:
  hot:
    kind: test/transformer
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
        written["transformers"]["hot"]["config"]["query"],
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
  a: {kind: test/source, config: &settings {host: db, port: 5432}}
  b: {kind: test/source, config: *settings}
"#,
    );
    let text = exported.to_yaml();
    assert!(!text.contains('&') && !text.contains('*'), "{text}");
    assert_eq!(
        value(&exported)["sources"]["b"]["config"],
        json!({"host": "db", "port": 5432})
    );
}

#[test]
fn rule_5_a_field_equal_to_its_effective_default_is_omitted() {
    let host = Host::new();
    let explicit = r#"
version: 1
instance:
  allowExternalComponentIds: false
  shutdownTimeoutMs: 60000
  telemetry: {profile: "off", linkLimits: {maxLinks: 128}}
defaults: {storage: memory, autoStart: true, pipeCapacity: 32, snapshots: {maxReaders: 16}}
storage:
  main: {kind: test/indexes, temporary: false, config: {path: ./data}}
sources:
  orders: {kind: test/source, autoStart: true, waitForReaders: false}
transformers:
  late:
    kind: test/stateful
    storage: memory
    publication: atomic
    inputMerge: arrival
    identity: none
    snapshots: {timeoutMs: 300000}
    inputs:
    - from: orders
      port: out
      pipe: {kind: bounded, capacity: 32}
      policy: {requiredForBinding: true, activation: independent, bootstrapWindow: {maxEnvelopes: 1024}}
"#;
    let bare = r#"
version: 1
storage:
  main: {kind: test/indexes, config: {path: ./data}}
sources:
  orders: {kind: test/source}
transformers:
  late: {kind: test/stateful, inputs: [orders]}
"#;
    assert_eq!(host.round(explicit), host.round(bare));
    let stored = |text| host.seed(&GraphDefinition::from_yaml(text).unwrap());
    let (explicit, bare) = (stored(explicit), stored(bare));
    assert_eq!(explicit.instance, bare.instance);
    assert_eq!(explicit.defaults, bare.defaults);
    assert_eq!(explicit.providers, bare.providers);
    assert_eq!(
        explicit
            .configuration
            .components
            .values()
            .collect::<Vec<_>>(),
        bare.configuration.components.values().collect::<Vec<_>>()
    );
}

#[test]
fn rule_6_config_holds_exactly_the_keys_the_author_gave() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  orders: {kind: test/source, config: {}}
transformers:
  late: {kind: test/transformer, inputs: [orders], config: {query: "MATCH (o) RETURN o"}}
"#,
    );
    let written = value(&exported);
    assert_eq!(written["sources"]["orders"].get("config"), None);
    // The stored settings hold the derived ones too; an export strips them.
    assert_eq!(
        written["transformers"]["late"]["config"],
        json!({"query": "MATCH (o) RETURN o"})
    );
}

#[test]
fn rule_7_an_input_takes_its_shortest_form() {
    let exported = Host::new().round(
        r#"
version: 1
sources:
  wide: {kind: test/wide-source}
  feed: {kind: test/feed}
  a.b: {kind: test/feed}
reactions:
  notify:
    kind: test/reaction
    inputs:
    - {from: wide, port: out}
    - {from: wide, port: audit, as: wide.audit}
    - {from: feed, as: totals}
    - a.b
"#,
    );
    assert_eq!(
        inputs(&exported, "notify"),
        [
            json!("wide"),
            json!("wide.audit"),
            json!({"from": "feed", "as": "totals"}),
            json!({"from": "a.b"}),
        ]
    );
    let entry = crate::definition::compile::input_entry(
        crate::definition::InputSettings {
            from: "a".into(),
            port: Some("b".into()),
            ..Default::default()
        },
        |name| name == "a.b",
    );
    assert!(
        matches!(entry, InputEntry::Map(_)),
        "`a.b` would name component `a.b`"
    );
}

#[test]
fn rule_8_bootstrap_none_or_initial_state_false_says_which_inputs_supply_none() {
    let host = Host::new();
    let none = host.round(
        r#"
version: 1
sources:
  a: {kind: test/source}
  b: {kind: test/source}
transformers:
  t:
    kind: test/transformer
    inputs:
    - {from: a, initialState: false}
    - {from: b, initialState: false}
"#,
    );
    assert_eq!(
        value(&none)["transformers"]["t"]["bootstrap"],
        json!("none")
    );
    assert_eq!(inputs(&none, "t"), [json!("a"), json!("b")]);
    let some = host.round(
        r#"
version: 1
sources:
  a: {kind: test/source}
  b: {kind: test/source}
transformers:
  t:
    kind: test/transformer
    bootstrap: inputs
    inputs: [a, {from: b, initialState: false}]
"#,
    );
    assert_eq!(value(&some)["transformers"]["t"].get("bootstrap"), None);
    assert_eq!(
        inputs(&some, "t"),
        [json!("a"), json!({"from": "b", "initialState": false})]
    );
}

#[test]
fn an_authored_initial_state_true_is_written_back_as_authored() {
    let host = Host::new();
    let text = r#"
version: 1
sources:
  a: {kind: test/source}
  b: {kind: test/source}
transformers:
  r: {kind: test/relay, inputs: [a]}
  t:
    kind: test/transformer
    bootstrap: none
    inputs: [{from: a, initialState: true}, {from: r, initialState: true}, b]
  u: {kind: test/transformer, inputs: [r]}
"#;
    let exported = host.round(text);
    assert_eq!(
        inputs(&exported, "t"),
        [
            json!({"from": "a", "initialState": true}),
            json!({"from": "r", "initialState": true}),
            json!({"from": "b", "initialState": false}),
        ]
    );
    assert_eq!(value(&exported)["transformers"]["t"].get("bootstrap"), None);
    // The record keeps the inputs the author wrote it on, with a state lane
    // (`a`) or without one (`r`), and nothing for a reader that did not.
    let stored = host.seed(&GraphDefinition::from_yaml(text).unwrap());
    let id = |name: &str| {
        stored
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == name)
            .unwrap()
            .descriptor
            .id()
            .clone()
    };
    let edge = |from: &str, to: &str| {
        crate::definition::fixtures::relationship(&stored, from, to)
            .definition
            .clone()
    };
    assert_eq!(
        stored.configuration.components[&id("t")].authored_initial_state,
        BTreeSet::from([edge("a", "t"), edge("r", "t")])
    );
    assert!(stored
        .configuration
        .components
        .get(&id("u"))
        .is_none_or(|record| record.authored_initial_state.is_empty()));
    assert_eq!(inputs(&exported, "u"), [json!("r")]);
}

#[test]
fn rule_9_every_component_store_and_provider_with_a_factory_carries_its_version() {
    let host = Host::new().applications(&["audit"]);
    let exported = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test/secret-store, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
storage:
  main: {kind: test/indexes, config: {path: ./data}}
  scratch: {kind: memory, config: {enableArchive: true}}
sources:
  orders: {kind: test/source}
reactions:
  audit: {kind: application, completion: handled, inputs: [orders]}
"#,
    );
    let written = value(&exported);
    assert_eq!(written["sources"]["orders"]["version"], json!("1"));
    assert_eq!(written["storage"]["main"]["version"], json!("1"));
    assert_eq!(written["secretStores"]["vault"]["version"], json!("1"));
    assert_eq!(written["storage"]["scratch"].get("version"), None);
    assert_eq!(written["reactions"]["audit"].get("version"), None);
    assert_eq!(
        written["reactions"]["audit"]["completion"],
        json!("handled")
    );
}

#[test]
fn rule_10_ids_are_written_only_for_exact_identity() {
    let host = Host::new();
    let definition = GraphDefinition::from_yaml(
        r#"
version: 1
instance: {id: test-instance}
sources:
  orders: {kind: test/source}
transformers:
  late: {kind: test/transformer, inputs: [orders]}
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
  orders: {{kind: test/source, id: {chosen}}}
transformers:
  late: {{kind: test/transformer, inputs: [orders]}}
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
            "version: 1\ninstance: {{allowExternalComponentIds: true}}\nsources:\n  {source}: {{kind: test/source}}\ntransformers:\n  late: {{kind: test/transformer, inputs: [{source}]}}\n"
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
fn rule_11_references_names_and_namespaces_are_spelled_as_authored() {
    let host = Host::new();
    let one_store = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test/secret-store, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
sources:
  orders:
    kind: test/source
    config: {host: "${env:PGHOST:-localhost}", password: "${secret:vault/PG_PASSWORD}"}
transformers:
  late:
    kind: test/transformer
    inputs: [orders]
    config:
      target: orders
      namespace: orders.out
      readers: [{component: orders}]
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
        written["transformers"]["late"]["config"],
        json!({
            "target": "orders",
            "namespace": "orders",
            "readers": [{"component": "orders"}],
            "query": "MATCH (o) WHERE o.note = '$${env:NOT_A_REFERENCE}' RETURN o",
        })
    );
    let two_stores = host.round(
        r#"
version: 1
secretStores:
  vault: {kind: test/secret-store, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
  other: {kind: test/secret-store, config: {path: /run/other, key: "${env:VAULT_KEY}"}}
sources:
  orders: {kind: test/source, config: {password: "${secret-json:vault/PG_PASSWORD}"}}
"#,
    );
    assert_eq!(
        value(&two_stores)["sources"]["orders"]["config"]["password"],
        json!("${secret-json:vault/PG_PASSWORD}")
    );
}

#[test]
fn rule_12_a_generated_component_never_appears() {
    let host = Host::new();
    let definition = GraphDefinition::from_yaml(
        r#"
version: 1
sources:
  orders: {kind: test/feed}
transformers:
  windowed: {kind: test/scheduled, inputs: [orders]}
"#,
    )
    .unwrap();
    let stored = host.seed(&definition);
    assert_eq!(
        stored.topology.components.len(),
        3,
        "a scheduled source is generated"
    );
    let exported = host.export(&stored, false);
    let names: Vec<_> = exported
        .components()
        .map(|(_, name, _)| name.clone())
        .collect();
    assert_eq!(names, ["orders", "windowed"]);
    assert_eq!(inputs(&exported, "windowed"), [json!("orders")]);
    assert_eq!(exported, host.normalize(&definition));
}

#[test]
fn an_export_refuses_listing_every_item_the_format_cannot_say() {
    let host = Host::new();
    let mut stored = host.seed(
        &GraphDefinition::from_yaml(
            r#"
version: 1
sources:
  orders: {kind: test/feed}
reactions:
  log: {kind: test/plain-reaction, inputs: [orders]}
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
            role: ResourceRole::Component,
            ownership: ResourceOwnership::Graph,
            binding: Arc::from(id.as_str()),
        });
        topology.resource_configurations.insert(id, entry);
    }
    topology.relationships[0].pipe = DesiredPipe::External {
        binding: BindingToken::generate(),
        capabilities: Vec::new(),
        capacity: None,
        resources: BTreeMap::new(),
        exclusive_resources: Vec::new(),
    };
    let refused = export(&stored, &host.context(), ExportOptions::default()).unwrap_err();
    assert_eq!(refused.items.len(), 3, "{refused}");
    assert!(
        refused.items[0].contains("`custom-store` is a custom `acme/vault` entry"),
        "{refused}"
    );
    assert!(
        refused.items[1].contains("`loose` has no recorded origin"),
        "{refused}"
    );
    assert!(
        refused.items[2].contains("from `orders.out` to `log.in` uses an external pipe"),
        "{refused}"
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
defaults: {pipeCapacity: "${env:DRASI_EXPORT_TEST_CAPACITY}"}
secretStores:
  vault: {kind: test/secret-store, config: {path: /run/secrets, key: "${env:DRASI_EXPORT_TEST_KEY}"}}
sources:
  orders:
    kind: test/source
    config:
      host: "${env:DRASI_EXPORT_TEST_HOST}"
      password: "${env:DRASI_EXPORT_TEST_KEY}"
transformers:
  late:
    kind: test/transformer
    config:
      token: "${secret:API_TOKEN}"
      query: "MATCH (o) WHERE o.total > ${param:TOTAL} RETURN o"
    inputs:
    - from: orders
      pipe: {capacity: "${param:TOTAL}"}
      policy: {stateTransfer: {temporaryFile: {maxFileBytes: "${param:TOTAL}"}}}
"#,
    );
    let InputEntry::Map(input) = &exported.transformers["late"].inputs[0] else {
        panic!("the input is a map");
    };
    assert_eq!(
        input
            .policy
            .as_ref()
            .and_then(|policy| policy.state_transfer.clone()),
        Some(drasi_contracts::definition::StateTransfer::TemporaryFile(
            drasi_contracts::definition::TemporaryFileTransfer {
                temporary_file: drasi_contracts::definition::TemporaryFileLimits {
                    max_file_bytes: crate::definition::Setting::Reference("${param:TOTAL}".into()),
                },
            }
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

#[test]
fn a_definition_schema_types_each_kinds_config_as_an_author_writes_it() {
    let host = Host::new();
    let schema = crate::definition::definition_schema(&host.factories, &host.providers);
    let branch = |definition: &str, kind: &str| {
        schema["definitions"][definition]["allOf"]
            .as_array()
            .unwrap_or_else(|| panic!("{definition} has no branches"))
            .iter()
            .find(|branch| branch["if"]["properties"]["kind"]["const"] == kind)
            .unwrap_or_else(|| panic!("{definition} has no branch for {kind}"))
            .clone()
    };
    let transformer = branch("ComponentEntry", "test/transformer");
    let config = &transformer["then"]["properties"]["config"]["properties"];
    for derived in [
        "inputs",
        "stream",
        "bootstrap",
        "volatile",
        "publication",
        "componentId",
        "instanceId",
        "graphId",
    ] {
        assert!(
            config.get(derived).is_none(),
            "derived `{derived}` is in {config}"
        );
    }
    assert_eq!(config["target"]["type"], "string");
    assert_eq!(config["target"]["x-drasi-ref"], "component");
    assert_eq!(config["namespace"]["x-drasi-ref"], "namespace");
    assert_eq!(
        config["readers"]["else"]["items"]["else"]["properties"]["component"]["x-drasi-ref"],
        "component"
    );
    assert_eq!(config["token"]["writeOnly"], true);
    let versions = branch("ComponentEntry", "test/versioned");
    assert_eq!(
        versions["then"]["properties"]["config"]["anyOf"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert!(schema["definitions"]["StepEntry"]["properties"]["kind"].is_object());
    branch("StoreEntry", "test/indexes");
    branch("SecretStoreEntry", "test/secret-store");
    branch("IdentityProviderEntry", "test/identity");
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
            &host.factories,
            &host.providers,
        ))
        .unwrap();
    let valid: Value = yaml_serde::from_str(
        r#"
version: 1
parameters: {P: {default: 1}}
instance: {startupTimeoutMs: "${param:P}", telemetry: {traceDirectives: "info,${param:P}"}}
defaults: {pipeCapacity: "${env:CAP:-32}"}
secretStores:
  vault: {kind: test/secret-store, config: {path: "${env:VAULT_PATH:-/run}", key: "${env:VAULT_KEY}"}}
storage:
  disk: {kind: test/indexes, config: {path: "${definition:dir}/data-${param:P}"}}
sources:
  s:
    kind: test/source
    config: {host: "db-${param:P}", port: "${env:PORT}", password: "${secret:vault/PW}"}
transformers:
  t:
    kind: test/transformer
    inputs: [s]
    config:
      query: "MATCH (n) WHERE n.v > ${param:P} RETURN n"
      token: "${env-json:TOKEN}"
      target: s
      namespace: s.out
      readers: ["${env-json:READER}", {component: s}]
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
        ("/transformers/t/config/target", json!("${env:TARGET}")),
        (
            "/transformers/t/config/readers/1/component",
            json!("${param:P}"),
        ),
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
        ("/defaults/pipeCapacity", json!("${env-json:CAP}")),
        ("/sources/s/kind", json!("${env:KIND}")),
        ("/transformers/t/inputs/0", json!("${param:P}")),
    ] {
        let mut document = valid.clone();
        *document.pointer_mut(pointer).unwrap() = value.clone();
        assert!(
            !problems(&document).is_empty(),
            "{value} is accepted at {pointer}"
        );
    }
}
