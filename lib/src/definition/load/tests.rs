// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::definition::{
    compile, fixtures, CompileContext, ComponentEntry, KeyPlace, Setting, REMOVED_KEYS,
};
use serde_json::json;

fn load_text(text: &str) -> Result<GraphDefinition, DefinitionError> {
    load(text, &LoadOptions::default())
}

fn issue_at<'a>(error: &'a DefinitionError, location: &str) -> &'a DefinitionIssue {
    error
        .at(location)
        .unwrap_or_else(|| panic!("no issue at {location}: {error}"))
}

const PARAMETERS: &str = r#"
version: 1
parameters:
  THRESHOLD:
    default: 25
    description: Temperature threshold.
  LIMIT:
    env: SENSOR_LIMIT
instance: {shutdownTimeoutMs: "${param:LIMIT}"}
sources:
  sensors:
    kind: drasi.source/mock
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    inputs: [sensors]
    config:
      query: MATCH (s:Reading) WHERE s.temperature > ${param:THRESHOLD} RETURN s.id AS id
      token: ${env:TOKEN}
      literal: "$${param:THRESHOLD}"
"#;

#[test]
fn parameters_and_references_are_kept_as_written() {
    let definition = load_text(PARAMETERS).unwrap();
    let hot = &definition.continuous_models["hot"];
    assert_eq!(
        definition.instance.as_ref().unwrap().shutdown_timeout_ms,
        Some(Setting::Reference("${param:LIMIT}".into()))
    );
    let config = hot.config.as_ref().unwrap();
    assert_eq!(
        config["query"],
        json!("MATCH (s:Reading) WHERE s.temperature > ${param:THRESHOLD} RETURN s.id AS id")
    );
    assert_eq!(config["token"], json!("${env:TOKEN}"));
    assert_eq!(config["literal"], json!("$${param:THRESHOLD}"));
    assert_eq!(definition.parameters["THRESHOLD"].default, Some(json!(25)));
    assert_eq!(
        definition.parameters["LIMIT"].env.as_deref(),
        Some("SENSOR_LIMIT")
    );
}

#[test]
fn parameter_declarations_are_checked_where_they_are_written() {
    let error = load_text(
        "version: 1\nparameters:\n  \"BAD NAME\": {default: 1}\n  P: {default: 1, typo: 2}\n  E: {env: \"A=B\"}\n",
    )
    .unwrap_err();
    assert!(issue_at(&error, "parameters.BAD NAME")
        .message
        .contains("parameter name"));
    assert!(issue_at(&error, "parameters.P.typo")
        .message
        .contains("unknown key"));
    assert!(issue_at(&error, "parameters.E.env")
        .message
        .contains("environment variable"));
}

#[test]
fn a_reference_where_a_literal_is_written_is_refused_naming_the_field() {
    let error = load_text(
        "version: 1\nsources:\n  s: {kind: k, autoStart: \"${env:AUTO}\", reorderWindowMs: \"${param:WINDOW}\"}\n",
    )
    .unwrap_err();
    for (location, field) in [
        ("sources.s.autoStart", "autoStart"),
        ("sources.s.reorderWindowMs", "reorderWindowMs"),
    ] {
        assert_eq!(
            issue_at(&error, location).message,
            format!(
                "`{field}` takes no reference: it is part of the graph's shape, or a setting written literally"
            )
        );
    }
}

#[test]
fn the_definition_directory_is_known_only_for_a_file() {
    let text =
        "version: 1\nsources:\n  s: {kind: k, config: {path: \"${definition:dir}/data.jsonl\"}}\n";
    let error = load_text(text).unwrap_err();
    assert!(issue_at(&error, "sources.s.config.path")
        .message
        .contains("from a file"));
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("graph.yaml");
    std::fs::write(&file, text).unwrap();
    let definition = GraphDefinition::from_path(&file).unwrap();
    assert_eq!(
        definition.sources["s"].config.as_ref().unwrap()["path"],
        json!(format!("{}/data.jsonl", directory.path().display()))
    );
}

#[test]
fn every_structure_problem_is_reported_at_its_location() {
    let error = load_text(
        "version: 2\n\
         sources:\n  s: {kind: k, enabled: true}\n\
         reactions:\n  r: {kind: k, inputs: [s, {from: s, capcity: 4}], autoStart: maybe}\n",
    )
    .unwrap_err();
    assert!(issue_at(&error, "sources.s.enabled")
        .message
        .contains("unknown key"));
    assert!(issue_at(&error, "reactions.r.inputs[1].capcity")
        .message
        .contains("unknown key"));
    issue_at(&error, "reactions.r.autoStart");
    issue_at(&error, "version");
    assert!(error.issues.len() >= 4, "{error}");

    let error = load_text("- not\n- a map\n").unwrap_err();
    assert!(issue_at(&error, "").message.contains("map of sections"));
    let error = load_text("version: [unclosed\n").unwrap_err();
    assert!(issue_at(&error, "").message.contains("not YAML"));
}

#[test]
fn a_definition_written_as_yaml_reads_back_unchanged() {
    let definition = load_text(PARAMETERS).unwrap();
    let text = definition.to_yaml();
    assert_eq!(GraphDefinition::from_yaml(&text).unwrap(), definition);
    let mut built = GraphDefinition::new();
    built.sources.insert(
        "orders".into(),
        ComponentEntry {
            kind: "drasi.source/mock".into(),
            ..ComponentEntry::default()
        },
    );
    assert_eq!(GraphDefinition::from_yaml(&built.to_yaml()).unwrap(), built);
}

#[test]
fn an_isolation_section_survives_writing_as_yaml() {
    let definition = load_text(
        r#"
version: 1
isolation:
  gpu: {description: GPU-bound work}
sources:
  orders: {kind: drasi.source/application}
reactions:
  audit:
    kind: drasi.reaction/log
    isolation: gpu
    inputs: [orders]
"#,
    )
    .unwrap();
    assert_eq!(
        definition.isolation["gpu"].description.as_deref(),
        Some("GPU-bound work")
    );
    let text = definition.to_yaml();
    assert_eq!(GraphDefinition::from_yaml(&text).unwrap(), definition);
}

/// T1: each key that a definition had is refused at its place, as any key that the format
/// does not have, and the text says what its author writes now. The schema refuses a key of
/// the format when the text is read. It does not look into a `config` or at the value of a
/// `kind`, so the compiler refuses those.
#[test]
fn t1_a_key_of_the_older_form_is_refused_with_what_to_write() {
    let of_reaction = |rest: &str| format!("version: 1\nreactions:\n  r: {{kind: k, {rest}}}\n");
    for (place, key, instead) in REMOVED_KEYS {
        let (text, location) = match place {
            KeyPlace::Instance => (
                format!("version: 1\ninstance: {{{key}: x}}\n"),
                format!("instance.{key}"),
            ),
            KeyPlace::Telemetry => (
                format!("version: 1\ninstance: {{telemetry: {{{key}: x}}}}\n"),
                format!("instance.telemetry.{key}"),
            ),
            KeyPlace::Defaults => (
                format!("version: 1\ndefaults: {{{key}: x}}\n"),
                format!("defaults.{key}"),
            ),
            KeyPlace::Component => (
                of_reaction(&format!("{key}: x")),
                format!("reactions.r.{key}"),
            ),
            KeyPlace::Input => (
                of_reaction(&format!("inputs: [a, {{from: s, {key}: x}}]")),
                format!("reactions.r.inputs[1].{key}"),
            ),
            KeyPlace::Bootstrap => (
                of_reaction(&format!("bootstrap: {{provider: p, {key}: x}}")),
                format!("reactions.r.bootstrap.{key}"),
            ),
            KeyPlace::InputConfig => (
                of_reaction(&format!("inputs: [a, {{from: s, config: {{{key}: x}}}}]"))
                    .replace("kind: k", "kind: test.reaction/plain"),
                format!("reactions.r.inputs[1].config.{key}"),
            ),
            KeyPlace::QueryConfig => (
                of_reaction(&format!("config: {{{key}: x}}"))
                    .replace("reactions", "continuousModels")
                    .replace("kind: k", "kind: drasi.continuous-model/query"),
                format!("continuousModels.r.config.{key}"),
            ),
            KeyPlace::Kind => {
                let role = key.split(['.', '/']).nth(1).unwrap();
                let section = drasi_contracts::Role::from_kebab(role).unwrap().section();
                (
                    format!("version: 1\n{section}: {{r: {{kind: {key}}}}}\n"),
                    format!("{section}.r.kind"),
                )
            }
        };
        let error = load_text(&text).and_then(|definition| {
            let (component_types, providers) = (fixtures::component_types(), fixtures::providers());
            let context = CompileContext::new(&component_types, fixtures::INSTANCE)
                .with_provider_registry(&providers);
            compile(&definition, &context)
        });
        let error = error.unwrap_err();
        let expected = match place {
            KeyPlace::Kind => format!("kind `{key}` is not registered: {instead}"),
            _ => format!("unknown key: {instead}"),
        };
        assert_eq!(issue_at(&error, &location).message, expected, "{location}");
        // The program of this test has no query.
        let others = error.issues.iter().filter(|it| it.location != location);
        let others: Vec<_> = others.map(|it| it.message.as_str()).collect();
        let no_query = "kind `drasi.continuous-model/query` is not registered";
        let expected: &[&str] = match place {
            KeyPlace::QueryConfig => &[no_query],
            _ => &[],
        };
        assert_eq!(others, expected, "{error}");
    }
    // A key that no definition ever had gets no advice.
    let error = load_text("version: 1\nreactions:\n  r: {kind: k, pipe: x}\n").unwrap_err();
    assert_eq!(issue_at(&error, "reactions.r.pipe").message, "unknown key");
}

/// M1: the choice for the whole graph is written as its author wrote it, after `version`.
#[test]
fn m1_the_choice_for_the_whole_graph_survives_writing_as_yaml() {
    for written in [
        json!({"kind": "memory"}),
        json!({"kind": "logged", "stateStore": "disk"}),
        json!({"kind": "logged", "stateStore": "disk", "stepsBehind": 0}),
    ] {
        let document = json!({"version": 1, "graph": written, "instance": {"id": "shop"}});
        let definition: GraphDefinition = serde_json::from_value(document).unwrap();
        let text = definition.to_yaml();
        assert_eq!(GraphDefinition::from_yaml(&text).unwrap(), definition);
        let keys: Vec<_> = text.lines().filter(|line| !line.starts_with(' ')).collect();
        assert_eq!(keys, ["version: 1", "graph:", "instance:"], "{text}");
    }
}

/// M1: each wrong part of `graph` is refused at its place, and `kind` and `stepsBehind` take
/// no reference.
#[test]
fn m1_a_wrong_choice_for_the_whole_graph_is_refused_at_its_place() {
    for (graph, place, says) in [
        ("{kind: durable}", "graph.kind", "durable"),
        ("{kind: memory, store: disk}", "graph.store", "unknown key"),
        (
            "{kind: \"${param:KIND}\"}",
            "graph.kind",
            "takes no reference",
        ),
        (
            "{kind: logged, stateStore: disk, stepsBehind: \"${param:STEPS}\"}",
            "graph.stepsBehind",
            "takes no reference",
        ),
    ] {
        let error = load_text(&format!("version: 1\ngraph: {graph}\n")).unwrap_err();
        assert_eq!(error.issues.len(), 1, "{error}");
        let message = &issue_at(&error, place).message;
        assert!(message.contains(says), "{place}: {message}");
    }
}
