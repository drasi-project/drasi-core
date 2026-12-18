// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::definition::{ComponentEntry, InputEntry, InputSettings, PipeEntry, Setting};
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
  CAPACITY:
    env: SENSOR_CAPACITY
sources:
  sensors:
    kind: drasi.source/mock
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    inputs:
      - from: sensors
        pipe: {capacity: "${param:CAPACITY}"}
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
        hot.inputs[0],
        InputEntry::Map(InputSettings {
            from: "sensors".into(),
            pipe: Some(PipeEntry {
                capacity: Some(Setting::Reference("${param:CAPACITY}".into())),
                ..PipeEntry::default()
            }),
            ..InputSettings::default()
        })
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
        definition.parameters["CAPACITY"].env.as_deref(),
        Some("SENSOR_CAPACITY")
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
        "version: 1\nsources:\n  s: {kind: k, autoStart: \"${env:AUTO}\", inputMerge: \"${param:MERGE}\"}\n",
    )
    .unwrap_err();
    for (location, field) in
        [("sources.s.autoStart", "autoStart"), ("sources.s.inputMerge", "inputMerge")]
    {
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
