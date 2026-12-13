// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The refusal corpus (`documents/refusals/`): each document is invalid and
//! names, in comments, every problem it must be refused with:
//!
//! ```yaml
//! # expect: sources.orders.kind :: is not registered
//! ```
//!
//! The location is the problem's place in the document (`<document>` for
//! the document itself) and the text after `::` a fragment of its message.
//! The document is loaded and compiled in the test host, and its components
//! checked by their plugins' own rules; the problems reported must be at
//! exactly the expected locations. By default the
//! program supplies every application component the document declares;
//! `# applications: a, b` names the ones it supplies instead.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use drasi_lib::definition::{
    check_plugin_rules, DefinitionIssue, GraphDefinition, GraphDefinitionExt,
};

use crate::corpus::{collect, root, REFUSALS};
use crate::host::{compile_with_applications, host, temporary_directory};

const DOCUMENT: &str = "<document>";

struct Refusal {
    name: String,
    expected: Vec<(String, String)>,
    applications: Option<BTreeSet<String>>,
    path: PathBuf,
}

fn refusals() -> Vec<Refusal> {
    let mut paths = Vec::new();
    collect(&root().join(REFUSALS), &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .expect("a file")
                .to_string_lossy()
                .into_owned();
            let text = std::fs::read_to_string(&path).expect("refusal");
            let mut expected = Vec::new();
            let mut applications = None;
            for line in text.lines() {
                if let Some(expectation) = line.strip_prefix("# expect: ") {
                    let (location, fragment) = expectation
                        .split_once(" :: ")
                        .unwrap_or_else(|| panic!("{name}: `# expect: <location> :: <fragment>`"));
                    expected.push((location.trim().to_owned(), fragment.trim().to_owned()));
                } else if let Some(names) = line.strip_prefix("# applications:") {
                    applications = Some(
                        names
                            .split(',')
                            .map(str::trim)
                            .filter(|name| !name.is_empty())
                            .map(str::to_owned)
                            .collect(),
                    );
                }
            }
            assert!(!expected.is_empty(), "{name} expects no problem");
            Refusal {
                name,
                expected,
                applications,
                path,
            }
        })
        .collect()
}

/// The problems of a refusal: those of loading it, else those of compiling
/// it, else those of its plugins' own rules, as seeding checks them (3.10).
fn problems(refusal: &Refusal, temporary: &Path) -> Vec<DefinitionIssue> {
    let definition = match GraphDefinition::from_path(&refusal.path) {
        Ok(definition) => definition,
        Err(error) => return error.issues,
    };
    match compile_with_applications(&definition, refusal.applications.as_ref(), temporary) {
        Ok(desired) => check_plugin_rules(&host().factories, &desired)
            .err()
            .map(|error| error.issues)
            .unwrap_or_default(),
        Err(error) => error.issues,
    }
}

fn location(issue: &DefinitionIssue) -> String {
    if issue.location.is_empty() {
        DOCUMENT.to_owned()
    } else {
        issue.location.clone()
    }
}

fn listed(problems: &[DefinitionIssue]) -> String {
    problems
        .iter()
        .map(|issue| format!("\n    {}: {}", location(issue), issue.message))
        .collect()
}

/// How the problems reported for `refusal` differ from those it expects.
fn difference(refusal: &Refusal, temporary: &Path) -> Option<String> {
    let problems = problems(refusal, temporary);
    let reported: BTreeSet<String> = problems.iter().map(location).collect();
    let expected: BTreeSet<String> = refusal
        .expected
        .iter()
        .map(|(location, _)| location.clone())
        .collect();
    if reported != expected {
        return Some(format!(
            "{}: expected problems at {expected:?}, reported {}",
            refusal.name,
            listed(&problems)
        ));
    }
    refusal.expected.iter().find_map(|(at, fragment)| {
        (!problems
            .iter()
            .any(|issue| location(issue) == *at && issue.message.contains(fragment.as_str())))
        .then(|| {
            format!(
                "{}: no problem at {at} says `{fragment}`; reported {}",
                refusal.name,
                listed(&problems)
            )
        })
    })
}

#[test]
fn each_refusal_is_reported_at_exactly_its_locations() {
    let temporary = temporary_directory();
    let refusals = refusals();
    let failures: Vec<String> = refusals
        .iter()
        .filter_map(|refusal| difference(refusal, temporary.path()))
        .collect();
    assert!(
        failures.is_empty(),
        "{} of {} refusals differ:\n{}",
        failures.len(),
        refusals.len(),
        failures.join("\n")
    );
}
