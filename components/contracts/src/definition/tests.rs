// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use serde_json::json;

const COMPLETE_EXAMPLE: &str = r#"
version: 1

instance:
  shutdownTimeoutMs: 30000
  telemetry:
    profile: basic

defaults:
  storage: main

storage:
  main:
    kind: drasi.rocksdb/indexes
    config:
      path: ./data/indexes

secretStores:
  vault:
    kind: drasi.file/secret-store
    config:
      path: /run/secrets

sources:
  orders:
    kind: drasi.postgres/changes
    description: Order tables from the shop database.
    bootstrap:
      provider: orders-snapshot
    config:
      host: ${env:PGHOST:-localhost}
      port: ${env:PGPORT:-5432}
      database: shop
      password: ${secret:PG_PASSWORD}

bootstrapProviders:
  orders-snapshot:
    kind: drasi.postgres/coordinated-changes-bootstrap

transformers:
  late-orders:
    kind: drasi.query/indexed
    inputs: [orders]
    config:
      query: >-
        MATCH (o:orders) WHERE o.status = 'late'
        RETURN o.id AS id, o.customer AS customer

  late-by-customer:
    kind: drasi.query/indexed
    storage: memory
    results: true
    inputs:
      - from: late-orders
        pipe: {capacity: 256}
    config:
      query: MATCH (o:late_orders) RETURN o.customer AS customer, count(o) AS late

reactions:
  notify:
    kind: drasi.network/http-reaction
    inputs:
      - late-orders
      - {from: late-by-customer, as: totals}
    config:
      baseUrl: https://hooks.example.com
      token: ${env:HOOK_TOKEN}
      timeoutMs: 5000

  audit:
    kind: application
    completion: handled
    inputs: [late-orders]
"#;

fn parse(text: &str) -> Result<GraphDefinition, String> {
    yaml_serde::from_str::<GraphDefinition>(text).map_err(|error| error.to_string())
}

#[test]
fn the_complete_example_reads_every_section() {
    let definition = parse(COMPLETE_EXAMPLE).unwrap();
    assert_eq!(definition.version, GRAPH_DEFINITION_VERSION);
    assert_eq!(
        definition.defaults.clone().unwrap().storage,
        Some(StorageDefault::All("main".into()))
    );
    let orders = &definition.sources["orders"];
    assert_eq!(
        orders.bootstrap,
        Some(BootstrapEntry::Provider(BootstrapProvider {
            provider: "orders-snapshot".into(),
            pipe: None,
        }))
    );
    assert_eq!(
        orders.config.as_ref().unwrap()["password"],
        json!("${secret:PG_PASSWORD}")
    );
    let late = &definition.transformers["late-by-customer"];
    assert_eq!(late.results, Some(ResultsEntry::Enabled(true)));
    assert_eq!(
        late.inputs,
        vec![InputEntry::Map(InputSettings {
            from: "late-orders".into(),
            pipe: Some(PipeEntry {
                capacity: Some(256.into()),
                ..PipeEntry::default()
            }),
            ..InputSettings::default()
        })]
    );
    let notify = &definition.reactions["notify"];
    assert_eq!(notify.inputs[0], InputEntry::Name("late-orders".into()));
    let InputEntry::Map(totals) = &notify.inputs[1] else {
        panic!("map input");
    };
    assert_eq!(totals.label.as_deref(), Some("totals"));
    assert_eq!(
        definition.reactions["audit"].completion,
        Some(Completion::Handled)
    );
    let names: Vec<_> = definition
        .components()
        .map(|(section, name, _)| (section.key(), name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("sources", "orders"),
            ("bootstrapProviders", "orders-snapshot"),
            ("transformers", "late-by-customer"),
            ("transformers", "late-orders"),
            ("reactions", "audit"),
            ("reactions", "notify"),
        ]
    );
}

#[test]
fn a_definition_writes_its_sections_in_normal_form_order_and_reads_back() {
    let definition = parse(COMPLETE_EXAMPLE).unwrap();
    let text = yaml_serde::to_string(&definition).unwrap();
    let keys: Vec<_> = text
        .lines()
        .filter(|line| !line.starts_with(' ') && !line.starts_with('-'))
        .filter_map(|line| line.split(':').next())
        .collect();
    assert_eq!(
        keys,
        [
            "version",
            "instance",
            "defaults",
            "storage",
            "secretStores",
            "sources",
            "bootstrapProviders",
            "transformers",
            "reactions",
        ]
    );
    assert_eq!(parse(&text).unwrap(), definition);
}

#[test]
fn an_unknown_key_is_refused_at_every_level_except_inside_config() {
    for (text, key) in [
        ("version: 1\nextra: 1\n", "extra"),
        ("version: 1\ninstance: {idd: x}\n", "idd"),
        ("version: 1\ndefaults: {pipeCapacty: 4}\n", "pipeCapacty"),
        (
            "version: 1\nsources: {s: {kind: k, enabled: true}}\n",
            "enabled",
        ),
        (
            "version: 1\nreactions: {r: {kind: k, inputs: [{from: s, label: x}]}}\n",
            "label",
        ),
        (
            "version: 1\nreactions: {r: {kind: k, inputs: [{from: s, pipe: {capcity: 4}}]}}\n",
            "capcity",
        ),
        (
            "version: 1\nreactions: {r: {kind: k, inputs: [{from: s, policy: {activate: x}}]}}\n",
            "activate",
        ),
        (
            "version: 1\ntransformers: {t: {kind: k, results: {port: [out]}}}\n",
            "port",
        ),
        (
            "version: 1\nstorage: {main: {kind: k, context: {}}}\n",
            "context",
        ),
        (
            "version: 1\nsources: {s: {kind: k, admission: {storage: main, size: 3}}}\n",
            "size",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(key), "{key}: {error}");
    }
    let definition =
        parse("version: 1\nsources: {s: {kind: k, config: {anything: {goes: [1]}}}}\n").unwrap();
    assert_eq!(
        definition.sources["s"].config.as_ref().unwrap()["anything"],
        json!({"goes": [1]})
    );
}

#[test]
fn shorthand_and_map_forms_read_the_same_settings() {
    let definition = parse(
        "version: 1\n\
         defaults:\n  storage: {transformers: main}\n\
         instance:\n  telemetry: {sampling: 0.25}\n\
         transformers:\n  t:\n    kind: k\n    bootstrap: none\n    results: {ports: [out], mode: broadcast}\n    inputs:\n      - {from: s, pipe: {kind: qos, storage: main, capacity: 4, start: {after: 7}}, policy: {stateTransfer: {temporaryFile: {maxFileBytes: 9}}}}\n",
    )
    .unwrap();
    assert_eq!(
        definition.defaults.clone().unwrap().storage,
        Some(StorageDefault::ByRole(RoleStorage {
            transformers: Some("main".into()),
            ..RoleStorage::default()
        }))
    );
    assert_eq!(
        definition
            .instance
            .clone()
            .unwrap()
            .telemetry
            .unwrap()
            .sampling,
        Some(Sampling::Fraction(0.25).into())
    );
    let entry = &definition.transformers["t"];
    assert_eq!(
        entry.bootstrap,
        Some(BootstrapEntry::Mode(BootstrapMode::None))
    );
    assert_eq!(
        entry.results,
        Some(ResultsEntry::Settings(ResultsSettings {
            ports: vec!["out".into()],
            mode: Some(ResultsMode::Broadcast.into()),
            ..ResultsSettings::default()
        }))
    );
    let InputEntry::Map(input) = &entry.inputs[0] else {
        panic!("map input");
    };
    let pipe = input.pipe.as_ref().unwrap();
    assert_eq!(pipe.kind, Some(PipeKind::Qos));
    assert_eq!(
        pipe.start,
        Some(SubscriptionStart::After(StartAfter { after: 7 }).into())
    );
    assert_eq!(
        input.policy.as_ref().unwrap().state_transfer,
        Some(
            StateTransfer::TemporaryFile(TemporaryFileTransfer {
                temporary_file: TemporaryFileLimits { max_file_bytes: 9 },
            })
            .into()
        )
    );
    assert_eq!(
        parse(&yaml_serde::to_string(&definition).unwrap()).unwrap(),
        definition
    );
    for (text, expected) in [
        (
            "version: 1\ntransformers: {t: {kind: k, bootstrap: maybe}}\n",
            "maybe",
        ),
        (
            "version: 1\ninstance: {telemetry: {sampling: sometimes}}\n",
            "sometimes",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn every_derived_setting_has_its_marker_value() {
    for setting in DerivedSetting::ALL {
        assert_eq!(DerivedSetting::parse(setting.as_str()), Some(setting));
        assert_eq!(
            serde_json::to_value(setting).unwrap(),
            json!(setting.as_str())
        );
    }
    assert_eq!(DerivedSetting::parse("unknown"), None);
}

#[test]
fn component_and_namespace_positions_carry_their_markers() {
    let aliases = crate::ConfigurationConstraint::output_aliases();
    assert_eq!(aliases.schema()[DERIVED_KEYWORD], json!("inputLabels"));
    assert_eq!(
        aliases.schema()["additionalProperties"]["properties"]["component"][REFERENCE_KEYWORD],
        json!("component")
    );
    let inputs = crate::ConfigurationConstraint::query_inputs();
    assert_eq!(
        inputs.schema()["items"]["properties"]["component"][REFERENCE_KEYWORD],
        json!("component")
    );
    let reference = crate::ConfigurationConstraint::component_reference();
    assert_eq!(reference.schema()[REFERENCE_KEYWORD], json!("component"));
    let namespace = crate::ConfigurationConstraint::namespace_reference();
    assert_eq!(namespace.schema()[REFERENCE_KEYWORD], json!("namespace"));
    assert!(namespace.accepts(&json!("orders.out")));
    let steps = crate::ConfigurationConstraint::nested_steps();
    assert_eq!(steps.schema()[NESTED_KEYWORD], json!("steps"));
    assert!(steps.accepts(&json!([{"name": "clean", "kind": "drasi.standard/arithmetic"}])));
    assert!(!steps.accepts(&json!([{"name": "clean"}])));
    let nested = crate::ConfigurationConstraint::nested_definition();
    assert_eq!(nested.schema()[NESTED_KEYWORD], json!("definition"));
    assert!(nested.accepts(&json!({"version": 1})));
    assert!(!nested.accepts(&json!({"version": 1, "parameters": {}})));
}

/// The committed schema is the one the types generate. Regenerate it with
/// `DRASI_UPDATE_SCHEMAS=1`.
#[cfg(feature = "schema")]
#[test]
fn the_committed_graph_definition_schema_matches_the_types() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("schemas")
        .join("graph-definition.schema.json");
    let generated = serde_json::to_string_pretty(&graph_definition_schema()).unwrap() + "\n";
    if std::env::var_os("DRASI_UPDATE_SCHEMAS").is_some() {
        std::fs::write(&path, &generated).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is out of date; regenerate it with DRASI_UPDATE_SCHEMAS=1",
        path.display()
    );
}

#[cfg(feature = "schema")]
#[test]
fn the_example_validates_against_the_generated_schema_and_unknown_keys_do_not() {
    let schema = jsonschema::JSONSchema::options()
        .compile(&graph_definition_schema())
        .unwrap();
    let example: Value = yaml_serde::from_str(COMPLETE_EXAMPLE).unwrap();
    assert!(schema.is_valid(&example));
    let mut extra = example.clone();
    extra["sources"]["orders"]["enabled"] = json!(true);
    assert!(!schema.is_valid(&extra));
    let mut config = example;
    config["sources"]["orders"]["config"]["anything"] = json!({"goes": true});
    assert!(schema.is_valid(&config));
}

#[cfg(feature = "schema")]
#[test]
fn a_structure_check_reports_every_problem_at_its_location() {
    let document: Value = yaml_serde::from_str(
        "version: 1\n\
         sources:\n  s: {kind: k, enabled: true}\n\
         reactions:\n  r: {kind: k, inputs: [s, {from: s, capcity: 1}], autoStart: maybe}\n",
    )
    .unwrap();
    let issues = check_structure(&document);
    let pointers: Vec<_> = issues.iter().map(|issue| issue.pointer.as_str()).collect();
    assert!(pointers.contains(&"/sources/s/enabled"), "{issues:#?}");
    assert!(pointers.contains(&"/reactions/r/autoStart"), "{issues:#?}");
    assert!(
        pointers
            .iter()
            .any(|pointer| pointer.starts_with("/reactions/r/inputs/1")),
        "{issues:#?}"
    );
    assert!(check_structure(&yaml_serde::from_str(COMPLETE_EXAMPLE).unwrap()).is_empty());
}

#[cfg(feature = "schema")]
#[test]
fn settings_take_references_and_the_structure_check_locates_a_bad_value() {
    let document: Value = yaml_serde::from_str(
        r#"
version: 1
instance: {activationTimeoutMs: "${env:TIMEOUT}", telemetry: {profile: "${param:PROFILE}"}}
defaults: {pipeCapacity: "${env:CAP:-32}"}
sources:
  s: {kind: k, autoStart: "${env:AUTO}"}
reactions:
  r:
    kind: k
    inputs:
      - from: s
        pipe: {capacity: "${param:CAPACITY}", subscriber: "reader-${param:SUFFIX}"}
        policy: {propagateFailure: "${env:PROPAGATE}", bootstrapWindow: {maxBytes: lots}}
"#,
    )
    .unwrap();
    let pointers: Vec<_> = check_structure(&document)
        .into_iter()
        .map(|issue| issue.pointer)
        .collect();
    assert_eq!(
        pointers,
        [
            "/reactions/r/inputs/0/policy/bootstrapWindow/maxBytes",
            "/sources/s/autoStart"
        ]
    );
}
