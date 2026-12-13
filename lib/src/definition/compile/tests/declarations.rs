// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Each component a change adds or updates is declared before anything is
//! stored: a factory's refusal lands at the setting it names, and a claim
//! outside the kind's lists is a defect of the kind, reported at `kind`.

use super::*;
use crate::definition::compile::plugin_refusals;

fn issues(text: &str) -> Vec<(String, String)> {
    let desired = compile_yaml(text).expect("compiles");
    plugin_refusals(&factories(), None, &desired, None)
        .into_iter()
        .map(|issue| (issue.location, issue.message))
        .collect()
}

#[test]
fn a_declaration_within_the_kinds_lists_is_accepted() {
    assert_eq!(
        issues("version: 1\nsources:\n  c: {kind: test/claiming}\n"),
        []
    );
}

#[test]
fn a_claim_outside_the_kinds_lists_is_a_defect_reported_at_its_kind() {
    let issues = issues("version: 1\nsources:\n  d: {kind: test/defective}\n");
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].0, "sources.d.kind");
    assert!(issues[0].1.contains("test/defective"), "{}", issues[0].1);
    assert!(
        issues[0].1.contains("`secrets` at the component"),
        "{}",
        issues[0].1
    );
}

#[test]
fn a_refusal_of_the_declaration_lands_at_the_setting_it_names() {
    let issues =
        issues("version: 1\nsources:\n  c: {kind: test/claiming, config: {refuse: true}}\n");
    assert_eq!(
        issues,
        [(
            "sources.c.config.refuse".to_owned(),
            "is refused".to_owned()
        )]
    );
}

#[test]
fn an_unchanged_component_is_not_declared_again() {
    let text = "version: 1\nsources:\n  d: {kind: test/defective}\n";
    let current = compile_yaml(text).expect("compiles");
    let desired = compile_against(text, Some(&current), &[]).expect("compiles");
    assert!(plugin_refusals(&factories(), Some(&current.topology), &desired, None).is_empty());
}
