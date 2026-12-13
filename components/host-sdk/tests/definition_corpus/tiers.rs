// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Tiers 1 and 2: every document loads and matches the definition schema;
//! every document whose kinds the test host registers compiles.

use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};

use crate::corpus::{documents, TIER_ONE};
use crate::host::{compile_in_host, temporary_directory};

#[test]
fn every_document_loads_and_matches_the_definition_schema() {
    let documents = documents();
    let failures: Vec<String> = documents
        .iter()
        .filter_map(|document| {
            GraphDefinition::from_path(&document.path)
                .err()
                .map(|error| format!("{}: {error}", document.name))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} documents do not load:\n{}",
        failures.len(),
        documents.len(),
        failures.join("\n")
    );
}

#[test]
fn every_document_whose_kinds_are_registered_compiles() {
    let temporary = temporary_directory();
    let documents = documents();
    let mut compiled = 0;
    let failures: Vec<String> = documents
        .iter()
        .filter(|document| !document.tier_one())
        .filter_map(|document| {
            compiled += 1;
            compile_in_host(&document.load(), temporary.path())
                .err()
                .map(|error| format!("{}: {error}", document.name))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {compiled} documents do not compile:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The GPU cluster lab's document is the definition the lab runs: from
/// `version` on, the copy here is the lab's file.
#[test]
fn the_gpu_cluster_lab_document_is_the_lab_s_definition() {
    let from_version = |path: std::path::PathBuf| -> String {
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let start = text
            .find("\nversion:")
            .unwrap_or_else(|| panic!("{}: no `version`", path.display()));
        text[start..].to_owned()
    };
    let lab = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/lib/gpu-cluster-lab/shared/gpu-demo.yaml");
    let copy = crate::corpus::root().join("drasi-core/examples/lib/gpu-cluster-lab/embedded.yaml");
    assert!(
        from_version(lab) == from_version(copy),
        "the corpus copy differs from examples/lib/gpu-cluster-lab/shared/gpu-demo.yaml"
    );
}

/// Each document left to tier 1 exists, and fails to compile because a
/// kind it names is not registered: one that compiles moves to tier 2.
#[test]
fn the_documents_left_to_tier_one_name_kinds_the_host_lacks() {
    let temporary = temporary_directory();
    let documents = documents();
    for (name, reason) in TIER_ONE {
        let document = documents
            .iter()
            .find(|document| document.name == *name)
            .unwrap_or_else(|| panic!("{name} is not in the corpus"));
        let error = compile_in_host(&document.load(), temporary.path())
            .expect_err(&format!("{name} compiles; move it to tier 2 ({reason})"));
        assert!(
            error
                .issues
                .iter()
                .any(|issue| issue.location.ends_with(".kind")),
            "{name} fails for another reason than an unregistered kind: {error}"
        );
    }
}

/// Every document that compiles is valid against the host's definition
/// schema: the format's schema with every registered kind's `config`
/// schema, which takes the references the compiler takes (3.10).
#[test]
fn every_document_that_compiles_is_valid_against_the_hosts_definition_schema() {
    let host = crate::host::host();
    let schema = jsonschema::JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft7)
        .compile(&drasi_lib::definition::definition_schema(
            &host.factories,
            &host.providers,
        ))
        .expect("the definition schema compiles");
    let failures: Vec<String> = documents()
        .iter()
        .filter(|document| !document.tier_one())
        .filter_map(|document| {
            let errors: Vec<String> = schema
                .validate(&document.value())
                .err()?
                .map(|error| format!("{}: {error}", error.instance_path))
                .collect();
            Some(format!("{}:\n  {}", document.name, errors.join("\n  ")))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A plugin's `config` schema in the definition schema is the one it
/// publishes, without its derived settings: the SSE reaction's defaults,
/// descriptions, ranges and array items.
#[test]
fn a_kinds_config_schema_is_the_one_its_plugin_publishes() {
    let host = crate::host::host();
    let schema = drasi_lib::definition::definition_schema(&host.factories, &host.providers);
    let config = schema["definitions"]["ComponentEntry"]["allOf"]
        .as_array()
        .and_then(|branches| {
            branches.iter().find(|branch| {
                branch["if"]["properties"]["kind"]["const"] == "drasi.network/sse-reaction"
            })
        })
        .map(|branch| &branch["then"]["properties"]["config"])
        .expect("the SSE reaction has a branch");
    let origins = &config["properties"]["corsAllowedOrigins"];
    assert_eq!(origins["default"], serde_json::json!([]));
    assert!(origins["description"]
        .as_str()
        .is_some_and(|text| text.starts_with("Origins")));
    let value = &origins["else"];
    assert_eq!(value["type"], "array");
    assert_eq!(value["allOf"][0]["maxItems"], 64);
    assert_eq!(value["items"]["else"]["type"], "string");
    assert!(value["items"]["description"].is_string());
    let port = &config["properties"]["port"];
    assert_eq!(port["default"], 8080);
    assert_eq!(port["else"]["maximum"], 65535);
    assert!(
        config["properties"].get("outputs").is_none(),
        "the derived alias map is authored: {config}"
    );
}
