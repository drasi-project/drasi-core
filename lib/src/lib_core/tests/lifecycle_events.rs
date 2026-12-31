// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The states that a component goes through in its life, from its addition to its removal,
//! as the graph publishes them.

use crate::graph::LifecycleState::{self, Running, Starting, Stopped, Stopping};
use crate::lib_core::DrasiLib;
use crate::test_fixtures::creation::CoreFixtures;
use crate::test_fixtures::scripted::{self, MODEL, REACTION, SOURCE};
use crate::test_fixtures::{publication, states_since};
use crate::{ComponentId, ComponentRole};
use drasi_scripted_components::Scripts;

/// A minimal DrasiLib instance that knows the scripted types, for testing.
async fn create_test_core() -> DrasiLib {
    scripted::builder(&Scripts::new())
        .build()
        .await
        .expect("Failed to build test DrasiLib")
}

/// The component `name` is new since the publication `before`: it was not in the graph, and
/// it is now built and Stopped, with this role and kind. Gives its ID.
async fn is_added(
    core: &DrasiLib,
    name: &str,
    role: ComponentRole,
    kind: &str,
    before: u64,
) -> ComponentId {
    let component = core.component(name).await.unwrap();
    assert_eq!(component.role, role);
    assert_eq!(component.kind.as_deref(), Some(kind));
    let states = states_since(core, &component.id, before);
    let first = states.iter().flatten().next();
    assert_eq!(first, Some(&LifecycleState::Pending), "{name}: {states:?}");
    assert_eq!(states.last(), Some(&Some(Stopped)), "{name}: {states:?}");
    component.id
}

async fn starts(core: &DrasiLib, name: &str, id: &ComponentId) {
    let before = publication(core);
    core.start_component(name).await.unwrap();
    let states = states_since(core, id, before);
    let after: Vec<_> = states
        .into_iter()
        .skip_while(|it| *it == Some(Stopped))
        .collect();
    assert_eq!(after, [Some(Starting), Some(Running)], "{name}");
}

async fn stops(core: &DrasiLib, name: &str, id: &ComponentId) {
    let before = publication(core);
    core.stop_component(name).await.unwrap();
    let states = states_since(core, id, before);
    let after: Vec<_> = states
        .into_iter()
        .skip_while(|it| *it == Some(Running))
        .collect();
    assert_eq!(after, [Some(Stopping), Some(Stopped)], "{name}");
}

async fn is_removed(core: &DrasiLib, name: &str, id: &ComponentId) {
    let before = publication(core);
    core.remove_settled(name).await.unwrap();
    let states = states_since(core, id, before);
    assert_eq!(states.last(), Some(&None), "{name}: {states:?}");
    assert!(core.component(name).await.is_err());
}

#[tokio::test]
async fn test_source_full_lifecycle_events() {
    let core = create_test_core().await;
    let before = publication(&core);
    let source = scripted::add_source(&core, "test-src", false)
        .await
        .unwrap();
    source.wait_created().await.unwrap();
    core.start().await.unwrap();
    let id = is_added(&core, "test-src", ComponentRole::Source, SOURCE, before).await;
    starts(&core, "test-src", &id).await;
    stops(&core, "test-src", &id).await;
    is_removed(&core, "test-src", &id).await;
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_query_full_lifecycle_events() {
    // Queries depend on sources, so add a source first.
    let core = scripted::builder(&Scripts::new())
        .with_source("q-src", scripted::source(true))
        .build()
        .await
        .unwrap();
    let before = publication(&core);
    let query = scripted::add_model(&core, "test-query", &["q-src"], false)
        .await
        .unwrap();
    query.wait_created().await.unwrap();
    let role = ComponentRole::ContinuousModel;
    core.start().await.unwrap();
    let id = is_added(&core, "test-query", role, MODEL, before).await;
    starts(&core, "test-query", &id).await;
    stops(&core, "test-query", &id).await;
    is_removed(&core, "test-query", &id).await;
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_reaction_full_lifecycle_events() {
    // Reactions depend on queries, which depend on sources.
    let core = scripted::builder(&Scripts::new())
        .with_source("r-src", scripted::source(true))
        .with_continuous_model("r-query", scripted::model(&["r-src"], false))
        .build()
        .await
        .unwrap();
    let before = publication(&core);
    let reaction = scripted::add_reaction(&core, "test-rxn", &["r-query"], false)
        .await
        .unwrap();
    reaction.wait_created().await.unwrap();
    let id = is_added(&core, "test-rxn", ComponentRole::Reaction, REACTION, before).await;
    core.start().await.unwrap();
    core.start_component("r-query").await.unwrap();
    starts(&core, "test-rxn", &id).await;
    stops(&core, "test-rxn", &id).await;
    is_removed(&core, "test-rxn", &id).await;
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_multi_component_full_lifecycle_events() {
    let core = create_test_core().await;

    let before = publication(&core);
    let source = scripted::add_source(&core, "mc-src", false).await.unwrap();
    source.wait_created().await.unwrap();
    let source = is_added(&core, "mc-src", ComponentRole::Source, SOURCE, before).await;

    let before = publication(&core);
    let query = scripted::add_model(&core, "mc-query", &["mc-src"], false)
        .await
        .unwrap();
    query.wait_created().await.unwrap();
    let role = ComponentRole::ContinuousModel;
    let query = is_added(&core, "mc-query", role, MODEL, before).await;

    let before = publication(&core);
    let reaction = scripted::add_reaction(&core, "mc-rxn", &["mc-query"], false)
        .await
        .unwrap();
    reaction.wait_created().await.unwrap();
    let reaction = is_added(&core, "mc-rxn", ComponentRole::Reaction, REACTION, before).await;

    core.start().await.unwrap();
    // Start in dependency order, stop and remove in the reverse order.
    let all = [("mc-src", source), ("mc-query", query), ("mc-rxn", reaction)];
    for (name, id) in &all {
        starts(&core, name, id).await;
    }
    for (name, id) in all.iter().rev() {
        stops(&core, name, id).await;
    }
    for (name, id) in all.iter().rev() {
        is_removed(&core, name, id).await;
    }
    core.shutdown().await.result.unwrap();
}

// ========================================================================
// Error-path lifecycle tests
// ========================================================================

#[tokio::test]
async fn test_add_duplicate_source_fails() {
    let core = create_test_core().await;
    scripted::add_source(&core, "dup-src", false).await.unwrap();

    let result = scripted::add_source(&core, "dup-src", false).await;
    assert!(result.is_err(), "Adding duplicate source should fail");
}

#[tokio::test]
async fn test_add_duplicate_query_fails() {
    let core = scripted::builder(&Scripts::new())
        .with_source("dup-q-src", scripted::source(true))
        .build()
        .await
        .unwrap();

    scripted::add_model(&core, "dup-q", &["dup-q-src"], false)
        .await
        .unwrap();

    let result = scripted::add_model(&core, "dup-q", &["dup-q-src"], false).await;
    assert!(result.is_err(), "Adding duplicate query should fail");
}

#[tokio::test]
async fn test_add_duplicate_reaction_fails() {
    let core = create_test_core().await;
    scripted::add_reaction(&core, "dup-rxn", &[], false)
        .await
        .unwrap();

    let result = scripted::add_reaction(&core, "dup-rxn", &[], false).await;
    assert!(result.is_err(), "Adding duplicate reaction should fail");
}

#[tokio::test]
async fn test_start_already_running_source_fails() {
    let core = create_test_core().await;
    let source = scripted::add_source(&core, "run-src", false).await.unwrap();
    core.start().await.unwrap();
    core.start_component("run-src").await.unwrap();
    source.wait_started().await.unwrap();

    let result = core.start_component("run-src").await;
    assert!(
        result.is_err(),
        "Starting an already-running source should fail"
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn test_stop_already_stopped_source_fails() {
    let core = create_test_core().await;
    scripted::add_source(&core, "stop-src", false)
        .await
        .unwrap();

    // Source is in Stopped state; stopping again should fail
    let result = core.stop_component("stop-src").await;
    assert!(
        result.is_err(),
        "Stopping an already-stopped source should fail"
    );
}

#[tokio::test]
async fn test_start_nonexistent_source_fails() {
    let core = create_test_core().await;
    let result = core.start_component("no-such-source").await;
    assert!(result.is_err(), "Starting a nonexistent source should fail");
}

#[tokio::test]
async fn test_stop_nonexistent_source_fails() {
    let core = create_test_core().await;
    let result = core.stop_component("no-such-source").await;
    assert!(result.is_err(), "Stopping a nonexistent source should fail");
}
