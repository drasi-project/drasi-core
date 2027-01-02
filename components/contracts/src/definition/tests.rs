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
  stateStore: main

stateStores:
  main:
    kind: drasi.state-store/rocksdb
    config:
      path: ./data/indexes

secretStores:
  vault:
    kind: drasi.secret-store/file
    config:
      path: /run/secrets

sources:
  orders:
    kind: drasi.source/postgres-changes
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
    kind: drasi.bootstrap-provider/postgres-coordinated-changes

continuousModels:
  late-orders:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config:
      query: >-
        MATCH (o:orders) WHERE o.status = 'late'
        RETURN o.id AS id, o.customer AS customer

  late-by-customer:
    kind: drasi.continuous-model/query
    stateStore: memory
    inputs:
      - from: late-orders
    config:
      query: MATCH (o:late_orders) RETURN o.customer AS customer, count(o) AS late

reactions:
  notify:
    kind: drasi.reaction/http
    inputs:
      - late-orders
      - {from: late-by-customer, toPort: totals}
    config:
      baseUrl: https://hooks.example.com
      token: ${env:HOOK_TOKEN}
      timeoutMs: 5000

  audit:
    kind: drasi.reaction/application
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
        definition.defaults.clone().unwrap().state_store,
        Some(StateStoreDefault::All("main".into()))
    );
    let orders = &definition.sources["orders"];
    assert_eq!(
        orders.bootstrap,
        Some(BootstrapEntry::Provider(BootstrapProvider {
            provider: "orders-snapshot".into(),
        }))
    );
    assert_eq!(
        orders.config.as_ref().unwrap()["password"],
        json!("${secret:PG_PASSWORD}")
    );
    let late = &definition.continuous_models["late-by-customer"];
    assert_eq!(
        late.inputs,
        vec![InputEntry::Map(InputSettings {
            from: "late-orders".into(),
            ..InputSettings::default()
        })]
    );
    let notify = &definition.reactions["notify"];
    assert_eq!(notify.inputs[0], InputEntry::Name("late-orders".into()));
    let InputEntry::Map(totals) = &notify.inputs[1] else {
        panic!("map input");
    };
    assert_eq!(totals.to_port.as_deref(), Some("totals"));
    let names: Vec<_> = definition
        .components()
        .map(|(section, name, _)| (section.key(), name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("sources", "orders"),
            ("bootstrapProviders", "orders-snapshot"),
            ("continuousModels", "late-by-customer"),
            ("continuousModels", "late-orders"),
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
            "stateStores",
            "secretStores",
            "sources",
            "bootstrapProviders",
            "continuousModels",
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
        ("version: 1\ndefaults: {bufer: 4}\n", "bufer"),
        (
            "version: 1\nsources: {s: {kind: k, enabled: true}}\n",
            "enabled",
        ),
        (
            "version: 1\nreactions: {r: {kind: k, inputs: [{from: s, label: x}]}}\n",
            "label",
        ),
        (
            "version: 1\nreactions: {r: {kind: k, bootstrap: {provider: p, retries: 4}}}\n",
            "retries",
        ),
        (
            "version: 1\nsources: {s: {kind: k, ports: {out: {size: 3}}}}\n",
            "size",
        ),
        (
            "version: 1\nstateStores: {main: {kind: k, context: {}}}\n",
            "context",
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
         defaults:\n  stateStore: {continuousModels: main}\n\
         instance:\n  telemetry: {sampling: 0.25}\n\
         continuousModels:\n  t:\n    kind: k\n    bootstrap: none\n    inputs:\n      - {from: s, toPort: changes}\n",
    )
    .unwrap();
    assert_eq!(
        definition.defaults.clone().unwrap().state_store,
        Some(StateStoreDefault::ByRole(StateStoreByRole {
            continuous_models: Some("main".into()),
            ..StateStoreByRole::default()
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
    let entry = &definition.continuous_models["t"];
    assert_eq!(
        entry.bootstrap,
        Some(BootstrapEntry::Mode(BootstrapMode::None))
    );
    let InputEntry::Map(input) = &entry.inputs[0] else {
        panic!("map input");
    };
    assert_eq!(input.from, "s");
    assert_eq!(input.to_port.as_deref(), Some("changes"));
    assert_eq!(
        parse(&yaml_serde::to_string(&definition).unwrap()).unwrap(),
        definition
    );
    for (text, expected) in [
        (
            "version: 1\ncontinuousModels: {t: {kind: k, bootstrap: maybe}}\n",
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
fn component_positions_carry_their_markers() {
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
instance: {activationTimeoutMs: "${env:TIMEOUT}", telemetry: {profile: "${param:PROFILE}", metrics: "${env:METRICS}", linkLimits: {maxLinks: "${env:RECORDS:-32}", maxBytes: lots}, traceDirectives: "info,${param:TARGET}"}}
sources:
  s: {kind: k, autoStart: "${env:AUTO}"}
reactions:
  r:
    kind: k
    inputs: [s]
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
            "/instance/telemetry/linkLimits/maxBytes",
            "/sources/s/autoStart"
        ]
    );
}

/// The check of the form refuses it in what a host writes, and the types in what a store has.
#[cfg(feature = "schema")]
#[test]
fn a_definition_with_the_older_profile_names_the_three_that_there_are() {
    let text = "version: 1\ninstance: {telemetry: {profile: persistence}}\n";
    let document: Value = yaml_serde::from_str(text).unwrap();
    let issues = check_structure(&document);
    let [issue] = issues.as_slice() else {
        panic!("one problem: {issues:#?}");
    };
    assert_eq!(issue.pointer, "/instance/telemetry/profile");
    let stored = document["instance"].clone();
    let stored = serde_json::from_value::<InstanceSettings>(stored).unwrap_err();
    for answer in [issue.message.clone(), stored.to_string()] {
        for name in ["persistence", "off", "basic", "debug"] {
            assert!(answer.contains(name), "{name}: {answer}");
        }
    }
}

#[test]
fn m1_the_choice_for_the_whole_graph_is_read_in_each_of_its_shapes() {
    let graph = |text: &str| parse(&format!("version: 1\n{text}")).map(|it| it.graph);
    let logged = |steps_behind| GraphEntry {
        kind: GraphKind::Logged,
        state_store: Some("disk".into()),
        steps_behind,
    };
    assert_eq!(graph("").unwrap(), None);
    for (text, expected) in [
        ("{kind: memory}", GraphEntry::default()),
        ("{kind: logged, stateStore: disk}", logged(None)),
        (
            "{kind: logged, stateStore: disk, stepsBehind: 0}",
            logged(Some(0)),
        ),
    ] {
        let read = parse(&format!("version: 1\ngraph: {text}\n")).unwrap();
        assert_eq!(read.graph, Some(expected), "{text}");
        let written = yaml_serde::to_string(&read).unwrap();
        assert_eq!(parse(&written).unwrap(), read, "{text}");
    }
    for (text, wrong) in [
        ("{kind: durable}", "durable"),
        ("{stateStore: disk}", "kind"),
        ("{kind: memory, store: disk}", "store"),
        ("{kind: logged, stateStore: disk, stepsBehind: -1}", "-1"),
    ] {
        let error = graph(&format!("graph: {text}\n")).unwrap_err();
        assert!(error.contains(wrong), "{text}: {error}");
    }
    // The same from a value that a program makes.
    let value = json!({"version": 1, "graph": {"kind": "durable"}});
    let error = serde_json::from_value::<GraphDefinition>(value).unwrap_err();
    assert!(error.to_string().contains("durable"), "{error}");
}

#[test]
fn m1_the_choice_written_in_code_is_the_entry_of_a_definition() {
    let entry = |text: &str| yaml_serde::from_str::<GraphEntry>(text).unwrap();
    assert_eq!(GraphEntry::from(Graph::memory()), entry("{kind: memory}"));
    assert_eq!(
        GraphEntry::from(Graph::logged("disk")),
        entry("{kind: logged, stateStore: disk}")
    );
    assert_eq!(
        GraphEntry::from(Graph::logged("disk").steps_behind(100)),
        entry("{kind: logged, stateStore: disk, stepsBehind: 100}")
    );
}

/// What a component said of a failure, each for itself, the whole graph says.
#[cfg(feature = "schema")]
#[test]
fn m1_the_removed_keys_name_graph() {
    for key in ["publication", "admission", "delivery", "recovery"] {
        let text = format!("version: 1\nreactions:\n  email: {{kind: k, {key}: durable}}\n");
        let issues = check_structure(&yaml_serde::from_str(&text).unwrap());
        assert_eq!(issues.len(), 1, "{issues:#?}");
        assert_eq!(issues[0].pointer, format!("/reactions/email/{key}"));
        let message = &issues[0].message;
        assert!(message.contains("`graph: { kind: logged"), "{message}");
    }
}

#[cfg(feature = "schema")]
#[test]
fn m1_a_wrong_choice_for_the_whole_graph_is_reported_at_its_place() {
    for (text, place) in [
        ("{kind: durable}", "/graph/kind"),
        ("{kind: memory, store: disk}", "/graph/store"),
        ("{kind: logged, stepsBehind: soon}", "/graph/stepsBehind"),
        ("{kind: logged, stateStore: [disk]}", "/graph/stateStore"),
    ] {
        let document = yaml_serde::from_str(&format!("version: 1\ngraph: {text}\n")).unwrap();
        let issues = check_structure(&document);
        let places: Vec<_> = issues.iter().map(|issue| issue.pointer.as_str()).collect();
        assert_eq!(places, [place], "{issues:#?}");
    }
}
