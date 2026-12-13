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
