// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::definition::{ComponentEntry, InputEntry, InputSettings, PipeEntry};
use serde_json::json;

fn load_text(text: &str) -> Result<GraphDefinition, DefinitionError> {
    load(text, &LoadOptions::default())
}

fn with_values(text: &str, values: &[(&str, Value)]) -> Result<GraphDefinition, DefinitionError> {
    load(
        text,
        &LoadOptions {
            parameters: values
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            ..LoadOptions::default()
        },
    )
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
    default: 64
sources:
  sensors:
    kind: drasi.standard/mock
transformers:
  hot:
    kind: drasi.query/indexed
    inputs:
      - from: sensors
        pipe: {capacity: "${param:CAPACITY}"}
    config:
      query: MATCH (s:Reading) WHERE s.temperature > ${param:THRESHOLD} RETURN s.id AS id
      token: ${env:TOKEN}
      literal: "$${param:THRESHOLD}"
"#;

#[test]
fn parameters_fill_structural_fields_with_their_type_and_longer_strings_as_text() {
    let definition = load_text(PARAMETERS).unwrap();
    let hot = &definition.transformers["hot"];
    assert_eq!(
        hot.inputs[0],
        InputEntry::Map(InputSettings {
            from: "sensors".into(),
            pipe: Some(PipeEntry {
                capacity: Some(64),
                ..PipeEntry::default()
            }),
            ..InputSettings::default()
        })
    );
    let config = hot.config.as_ref().unwrap();
    assert_eq!(
        config["query"],
        json!("MATCH (s:Reading) WHERE s.temperature > 25 RETURN s.id AS id")
    );
    // A reference and an escaped `$${` are left for the compiler.
    assert_eq!(config["token"], json!("${env:TOKEN}"));
    assert_eq!(config["literal"], json!("$${param:THRESHOLD}"));
    assert!(definition.parameters.is_empty());

    let host = with_values(PARAMETERS, &[("THRESHOLD", json!(40))]).unwrap();
    assert_eq!(
        host.transformers["hot"].config.as_ref().unwrap()["query"],
        json!("MATCH (s:Reading) WHERE s.temperature > 40 RETURN s.id AS id")
    );
}

#[test]
fn an_environment_value_takes_the_type_of_the_default() {
    let variable = "DRASI_LIB_DEFINITION_TEST_CAPACITY";
    std::env::set_var(variable, "128");
    let text = format!(
        "version: 1\nparameters:\n  CAPACITY: {{env: {variable}, default: 8}}\n  NAME: {{env: {variable}}}\n\
         sources:\n  s:\n    kind: k\n    config: {{capacity: \"${{param:CAPACITY}}\", name: \"${{param:NAME}}\"}}\n"
    );
    let definition = load_text(&text).unwrap();
    std::env::remove_var(variable);
    let config = definition.sources["s"].config.as_ref().unwrap();
    assert_eq!(config["capacity"], json!(128));
    assert_eq!(config["name"], json!("128"));
}

#[test]
fn parameter_refusals_name_their_location() {
    let error = load_text(
        "version: 1\nparameters:\n  UNSET: {description: nothing}\n\
         sources:\n  s: {kind: k, config: {a: \"${param:MISSING}\", b: \"${param:UNSET}\"}}\n",
    )
    .unwrap_err();
    assert!(issue_at(&error, "parameters.UNSET")
        .message
        .contains("no value"));
    assert!(issue_at(&error, "sources.s.config.a")
        .message
        .contains("not declared"));

    let error = with_values(
        "version: 1\nsources:\n  s: {kind: k}\n",
        &[("EXTRA", json!(1))],
    )
    .unwrap_err();
    assert!(issue_at(&error, "parameters.EXTRA")
        .message
        .contains("does not declare"));

    let error = load_text("version: 1\nparameters:\n  P: {default: 1, typo: 2}\n").unwrap_err();
    assert!(issue_at(&error, "parameters.P.typo")
        .message
        .contains("unknown key"));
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
            kind: "drasi.standard/mock".into(),
            ..ComponentEntry::default()
        },
    );
    assert_eq!(GraphDefinition::from_yaml(&built.to_yaml()).unwrap(), built);
}
