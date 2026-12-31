// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The table of actions in the crate's documentation, the list of actions in
//! the code and the model's action `step` name the same actions. The second
//! table, of the flow with the states of the components, names definitions of
//! `graph_flow.qnt`. The third and the fourth table are the same two for the
//! logged graph, of `lcg.qnt` and `graph_flow_logged.qnt`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use drasi_graph_flow::Action;

pub(crate) fn text(path: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The names in `action step = any { ... }` of a model.
fn actions_of(model: &str) -> Vec<String> {
    names_in(&text(&format!("../lib/spec/{model}.qnt")), "step")
}

/// The names in the list of an action that is `any { ... }`. The list can have
/// other lists in it, with what a step leaves as it is (`g' = g`).
fn names_in(model: &str, action: &str) -> Vec<String> {
    let (_, rest) = model
        .split_once(&format!("\n  action {action} = any {{"))
        .unwrap_or_else(|| panic!("the model has no action `{action}`"));
    let mut open = 1;
    let end = rest.find(|c| {
        open += i32::from(c == '{') - i32::from(c == '}');
        open == 0
    });
    let list = &rest[..end.expect("the list ends")];
    list.replace("all {", ",")
        .replace("any {", ",")
        .replace('}', ",")
        .split(',')
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty() && !name.contains('='))
        .collect()
}

/// The rows of a table in `src/lib.rs`: the model's action, the function and the rules.
type Rows = Vec<(String, String, Vec<String>)>;

/// The table of the flow, the table of the flow with the states of the components, and the same two of the logged graph.
fn tables() -> [Rows; 4] {
    let lib = text("src/lib.rs");
    let mut rest = lib.as_str();
    let mut before = |heading: &str| {
        let (table, after) = rest
            .split_once(&format!("//! # {heading}\n"))
            .unwrap_or_else(|| panic!("no heading `{heading}`"));
        rest = after;
        rows(table)
    };
    let flow = before("The states of the components");
    let states = before("The logged graph");
    let logged = before("The states of the components of a logged graph");
    [flow, states, logged, rows(rest)]
}

fn rows(text: &str) -> Rows {
    text.lines()
        .filter_map(|line| line.strip_prefix("//! | `"))
        .map(|row| {
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            let rules = cells[4].split(", ").map(str::to_string).collect();
            (
                cells[0].trim_matches('`').to_string(),
                cells[1].to_string(),
                rules,
            )
        })
        .collect()
}

pub(crate) fn snake_case(name: &str) -> String {
    name.chars().fold(String::new(), |mut done, c| {
        if c.is_ascii_uppercase() {
            done.push('_');
        }
        done.push(c.to_ascii_lowercase());
        done
    })
}

#[test]
fn the_code_has_the_actions_of_the_models() {
    for (actions, model) in [(Action::ALL, "mcg"), (Action::LOGGED, "lcg")] {
        let code: Vec<&str> = actions.iter().map(|action| action.model_name()).collect();
        assert_eq!(code, actions_of(model));
    }
}

#[test]
fn the_tables_have_a_row_for_each_action() {
    let [flow, _, logged, _] = tables();
    for (rows, model) in [(flow, "mcg"), (logged, "lcg")] {
        let rows: Vec<(String, String)> = rows
            .into_iter()
            .map(|(action, function, _)| (action, function))
            .filter(|(action, _)| action != "after")
            .collect();
        let expected: Vec<(String, String)> = actions_of(model)
            .into_iter()
            .map(|action| {
                let function = format!("[`Flow::{}`]", snake_case(&action));
                (action, function)
            })
            .collect();
        assert_eq!(rows, expected);
    }
}

/// L1, A14: an action is on the line where the model calls `logged`, and not where it calls `inMemory`.
#[test]
fn a14_the_same_actions_go_onto_the_line_as_in_the_model() {
    let model = text("../lib/spec/lcg.qnt");
    for action in Action::LOGGED {
        let name = action.model_name();
        let (_, rest) = model
            .split_once(&format!("\n  action {name} = "))
            .unwrap_or_else(|| panic!("the model has no action `{name}`"));
        let end = ["\n  }", "\n  action ", "\n  //"];
        let ends = end.iter().filter_map(|end| rest.find(end));
        let body = &rest[..ends.min().expect("the action ends")];
        let logged = body.contains(" logged(");
        let in_memory = body.contains(" inMemory(");
        let line = ["store", "accept", "crash"].contains(&name);
        assert_ne!(logged || line, in_memory, "`{name}`");
        assert_eq!(action.is_logged(), logged, "`{name}`");
    }
}

/// The model defines the name, or takes it from a model that it joins.
fn assert_defined(model: &str, names: &Rows) {
    for (name, _, _) in names {
        let is_there = ["action", "def", "pure def"].iter().any(|kind| {
            [" ", "(", ":"]
                .iter()
                .any(|end| model.contains(&format!("\n  {kind} {name}{end}")))
        });
        assert!(is_there, "the model has no `{name}`");
    }
}

#[test]
fn the_fourth_table_names_what_the_model_of_the_states_has() {
    let [_, _, _, states] = tables();
    assert_defined(&text("../lib/spec/graph_flow_logged.qnt"), &states);
}

#[test]
fn the_second_table_names_what_the_model_of_the_states_has() {
    let model = text("../lib/spec/graph_flow.qnt");
    let [_, states, ..] = tables();
    assert_defined(&model, &states);
    let (_, functions, _) = states
        .iter()
        .find(|(name, _, _)| name == "dataStep")
        .expect("the row of the steps of the data");
    let steps: Vec<String> = names_in(&model, "dataStep")
        .iter()
        .map(|name| name.trim_start_matches("F::"))
        .map(|name| format!("[`GraphFlow::{}`]", snake_case(name)))
        .collect();
    assert_eq!(functions, &steps.join(", "));
}

#[test]
fn the_tables_name_rules_of_the_rules_page_that_the_models_have() {
    let page = text("../lib/spec/rules/computation-graph.md");
    let [flow, states, logged, logged_states] = tables();
    let joined = ["graph_flow", "unit_flow"].map(|m| text(&format!("../lib/spec/{m}.qnt")));
    let mut named = BTreeSet::new();
    for (rows, model) in [
        (flow, text("../lib/spec/mcg.qnt")),
        (states, joined.concat()),
        (logged, text("../lib/spec/lcg.qnt")),
        (logged_states, text("../lib/spec/graph_flow_logged.qnt")),
    ] {
        for rule in rows.into_iter().flat_map(|(_, _, rules)| rules) {
            assert!(
                model.contains(&format!("\n// - {rule}. "))
                    || model.contains(&format!("\n// - {rule}, for "))
                    || model.contains(&format!("\n// - {rule} (")),
                "{rule} is not in the header of the model"
            );
            assert!(
                page.contains(&format!("**{rule}. "))
                    || page.contains(&format!("**{rule}** "))
                    || page.contains(&format!("**† {rule}. "))
                    || page.contains(&format!("**† {rule}, for ")),
                "{rule} is not on the rules page"
            );
            named.insert(rule);
        }
    }
    // No row names G8: the graph refuses the cycle when it is made. None names L5: it is about a call.
    let missing: Vec<String> = (1..=10)
        .map(|n| format!("G{n}"))
        .chain((1..=5).map(|n| format!("UF{n}")))
        .chain((1..=6).map(|n| format!("L{n}")))
        .chain((14..=16).map(|n| format!("A{n}")))
        .chain((1..=6).map(|n| format!("LG{n}")))
        .filter(|rule| !named.contains(rule))
        .collect();
    assert_eq!(missing, ["G8", "L5"]);
}
