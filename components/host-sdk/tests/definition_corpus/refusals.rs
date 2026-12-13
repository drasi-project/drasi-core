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
//! `# applications: a, b` names the ones it supplies instead. The host is
//! the test host's ([`crate::host::host_facts`]); `# host: <fact>, ...`
//! changes it, with `memory-configuration-store` (no stable component IDs),
//! `no-temporary-directory` and `child-instances`.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use drasi_lib::definition::{
    check_configuration, CheckContext, DefinitionIssue, GraphDefinition, GraphDefinitionExt,
};

use crate::corpus::{collect, root, REFUSALS};
use crate::host::{host, temporary_directory};

const DOCUMENT: &str = "<document>";

struct Refusal {
    name: String,
    expected: Vec<(String, String)>,
    applications: Option<BTreeSet<String>>,
    host: BTreeSet<String>,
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
            let mut host = BTreeSet::new();
            for line in text.lines() {
                if let Some(expectation) = line.strip_prefix("# expect: ") {
                    let (location, fragment) = expectation
                        .split_once(" :: ")
                        .unwrap_or_else(|| panic!("{name}: `# expect: <location> :: <fragment>`"));
                    expected.push((location.trim().to_owned(), fragment.trim().to_owned()));
                } else if let Some(facts) = line.strip_prefix("# host:") {
                    host.extend(
                        facts
                            .split(',')
                            .map(str::trim)
                            .filter(|fact| !fact.is_empty())
                            .map(str::to_owned),
                    );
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
                host,
                path,
            }
        })
        .collect()
}

/// The problems of a refusal: those of loading it, else those of compiling
/// it, else those of matching the whole state it describes (check point 1,
/// 5.5), as seeding does.
fn problems(refusal: &Refusal, temporary: &Path) -> Vec<DefinitionIssue> {
    let definition = match GraphDefinition::from_path(&refusal.path) {
        Ok(definition) => definition,
        Err(error) => return error.issues,
    };
    let host = host();
    let applications = refusal
        .applications
        .clone()
        .unwrap_or_else(|| crate::host::application_components(&definition));
    let mut facts = crate::host::host_facts(temporary, applications);
    for fact in &refusal.host {
        match fact.as_str() {
            "memory-configuration-store" => {
                facts.configuration_store = drasi_lib::graph::InstanceClaims::new();
            }
            "no-temporary-directory" => facts.temporary_directory = None,
            "child-instances" => facts.child_instances = true,
            other => panic!("{}: unknown host fact `{other}`", refusal.name),
        }
    }
    let parameters = crate::host::parameters(&definition);
    let instance = crate::host::instance_id(&definition);
    let compiled = drasi_lib::definition::compile(
        &definition,
        &drasi_lib::definition::CompileContext::new(&host.factories, &instance)
            .with_provider_registry(&host.providers)
            .with_host_facts(&facts)
            .with_parameters(&parameters),
    );
    match compiled {
        Ok(desired) => check_configuration(
            &desired,
            &CheckContext::new(&host.factories, &host.providers, &facts),
        )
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
