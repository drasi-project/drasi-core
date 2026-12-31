// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a script can do, shown on one component or on a state store without a graph.

mod finding;
mod hooks;
mod needs;
mod sender;
mod settings;
mod source;
mod starting_data;
mod state_store;
mod step;
mod waits;

use drasi_contracts::contract::{prelude::*, testing::LoneComponent};
use drasi_scripted_components::{Script, Scripts};

/// A component `a` in an instance of its own, with its script. It is started.
async fn lone<C: Component>(settings: serde_json::Value) -> Result<(LoneComponent, Script)> {
    let (mut lone, script) = built::<C>(settings)?;
    lone.start().await?;
    Ok((lone, script))
}

/// As [`lone`], before any hook.
fn built<C: Component>(settings: serde_json::Value) -> Result<(LoneComponent, Script)> {
    let scripts = Scripts::new();
    let lone = LoneComponent::named::<C>(scripts.instance(), "a", settings)?;
    Ok((lone, scripts.script("a")))
}

fn none() -> serde_json::Value {
    serde_json::json!({})
}

/// An order at the Graph Time of the tests. A change that goes on keeps its time.
fn order(id: &str, total: i64) -> Change {
    Change::insert(Node::new("Order", id).set("total", total)).at(SourceTime::default())
}

/// The items of the changes, for what a component kept without a time.
fn items(changes: &[Change]) -> Vec<Option<Item>> {
    changes
        .iter()
        .map(|change| change.item().cloned())
        .collect()
}

fn text<T>(result: Result<T>) -> String {
    result
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default()
}
