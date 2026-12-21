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

use crate::component_events::ComponentStatus;
use crate::error::DrasiError;
use crate::test_fixtures::creation::BuilderFixtures;
use crate::{DrasiLib, Query};

/// Build a DrasiLib with a single mock source, started and ready for queries.
async fn build_core_with_source() -> DrasiLib {
    let (builder, _source) = DrasiLib::builder()
        .with_query_factory(crate::graph::test_query_factory())
        .with_id("test")
        .with_application_source("test-source");
    let core = builder.build().await.unwrap();
    core.start().await.unwrap();
    core
}

// ========================================================================
// add_continuous_model
// ========================================================================

#[tokio::test]
async fn add_continuous_model_happy_path() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();

    core.add_continuous_model(config).await.unwrap();

    // Query should appear in list
    let queries = core.list_continuous_models().await.unwrap();
    assert!(queries
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("q1").unwrap()));
}

#[tokio::test]
async fn add_continuous_model_missing_source_is_retained_as_waiting() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-bad").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("nonexistent-source")
            .expect("fixture component name"),
    )
    .auto_start(false)
    .build();

    let handle = core.add_continuous_model_with_handle(config).await.unwrap();
    let observed = handle.observed().unwrap();
    assert_eq!(
        observed.realization,
        crate::graph::RealizationState::Pending
    );
    assert!(observed.build_deferred());
    assert!(observed.failure.is_none());
    assert!(observed
        .waiting_reason()
        .unwrap()
        .contains("nonexistent-source"));
    core.remove_continuous_model_by_name(
        &drasi_core_types::ComponentName::try_new("q-bad").expect("fixture component name"),
    )
    .await
    .unwrap();
    core.shutdown().await.unwrap();
}

// ========================================================================
// remove_continuous_model
// ========================================================================

#[tokio::test]
async fn add_continuous_model_invalid_declaration_keeps_its_cause() {
    let core = build_core_with_source().await;
    // A query that reads its own output is refused before it is added.
    let config = Query::cypher(name("q-self"))
        .query("MATCH (n) RETURN n")
        .with_input_by_name(name("q-self"))
        .auto_start(false)
        .build();

    let error = core
        .add_continuous_model_with_handle(config)
        .await
        .expect_err("a self input is refused");
    assert!(
        matches!(error.classification(), DrasiError::Validation { .. }),
        "{error:?}"
    );
    // The declaration check's own InvalidConfig error stays the cause.
    let mut causes =
        std::iter::successors(std::error::Error::source(&error), |cause| cause.source());
    assert!(
        causes.any(|cause| cause
            .downcast_ref::<DrasiError>()
            .is_some_and(|cause| matches!(
                cause.classification(),
                DrasiError::InvalidConfig { .. }
            ))),
        "{error:?}"
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn remove_continuous_model_happy_path() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-remove").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model(config).await.unwrap();

    // Remove should succeed
    core.remove_continuous_model_by_name(
        &drasi_core_types::ComponentName::try_new("q-remove").expect("fixture component name"),
    )
    .await
    .unwrap();

    // Query should no longer appear in list
    let queries = core.list_continuous_models().await.unwrap();
    assert!(!queries
        .iter()
        .any(|entry| entry.name == crate::ComponentName::try_new("q-remove").unwrap()));
}

#[tokio::test]
async fn remove_continuous_model_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core
        .remove_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("does-not-exist")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());
}

#[tokio::test]
async fn remove_continuous_model_does_not_deregister_a_source() {
    let core = build_core_with_source().await;

    let result = core
        .remove_continuous_model_by_name(
            &drasi_core_types::ComponentName::try_new("test-source")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());

    let sources = core.list_sources().await.unwrap();
    assert!(
        sources
            .iter()
            .any(|entry| entry.name == crate::ComponentName::try_new("test-source").unwrap()),
        "remove_continuous_model must not deregister a source id, got {sources:?}"
    );
}

// ========================================================================
// list_continuous_models
// ========================================================================

#[tokio::test]
async fn list_continuous_models_empty_then_populated() {
    let core = build_core_with_source().await;

    // Initially no queries
    let queries = core.list_continuous_models().await.unwrap();
    assert!(queries.is_empty(), "expected no queries initially");

    // Add two queries
    let config1 = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-list-1").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let config2 = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-list-2").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model(config1).await.unwrap();
    core.add_continuous_model(config2).await.unwrap();

    let queries = core.list_continuous_models().await.unwrap();
    let names: Vec<_> = queries.iter().map(|entry| &entry.name).collect();
    assert!(names.contains(&&crate::ComponentName::try_new("q-list-1").unwrap()));
    assert!(names.contains(&&crate::ComponentName::try_new("q-list-2").unwrap()));
    assert_eq!(queries.len(), 2);
}

// ========================================================================
// get_continuous_model_status
// ========================================================================

#[tokio::test]
async fn get_continuous_model_status_returns_correct_status() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-status").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model(config).await.unwrap();

    // Query added without auto-start should be Added
    let status = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-status").expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Added);
}

#[tokio::test]
async fn get_continuous_model_status_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("ghost-query")
                .expect("fixture component name"),
        )
        .await;
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, DrasiError::ComponentNotFound { .. }),
        "expected ComponentNotFound, got: {err:?}"
    );
}

// ========================================================================
// start_continuous_model / stop_continuous_model lifecycle
// ========================================================================

#[tokio::test]
async fn start_and_stop_query_lifecycle() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model(config).await.unwrap();

    // Subscribe to events before triggering actions
    let mut event_rx = core.subscribe_all_component_events();

    // Start the query
    core.start_continuous_model_by_name(
        &drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .await
    .unwrap();

    crate::test_fixtures::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Running,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-lifecycle")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Running);

    // Stop the query
    core.stop_continuous_model_by_name(
        &drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .await
    .unwrap();

    crate::test_fixtures::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Stopped,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core
        .get_continuous_model_status_by_name(
            &drasi_core_types::ComponentName::try_new("q-lifecycle")
                .expect("fixture component name"),
        )
        .await
        .unwrap();
    assert_eq!(status, ComponentStatus::Stopped);
}

// ========================================================================
// get_continuous_model_config
// ========================================================================

#[tokio::test]
async fn get_continuous_model_config_returns_correct_fields() {
    let core = build_core_with_source().await;

    let config = Query::cypher(
        drasi_core_types::ComponentName::try_new("q-config").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model(config).await.unwrap();

    let retrieved = core
        .get_continuous_model_config_by_name(
            &drasi_core_types::ComponentName::try_new("q-config").expect("fixture component name"),
        )
        .await
        .unwrap()
        .into_query()
        .expect("query form");
    assert_eq!(
        &retrieved.id,
        core.component_by_name(&retrieved.name).unwrap().id()
    );
    assert_eq!(retrieved.name.as_str(), "q-config");
    assert_eq!(retrieved.query, "MATCH (n:Person) RETURN n.name");
    assert!(!retrieved.auto_start);
    assert_eq!(retrieved.inputs.len(), 1);
    assert_eq!(
        retrieved.inputs[0].component.as_id(),
        Some(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("test-source")
                    .expect("fixture component name")
            )
            .unwrap()
            .id()
        )
    );
}

// ========================================================================
// Every kind of continuous model
// ========================================================================

fn name(value: &str) -> crate::ComponentName {
    crate::ComponentName::try_new(value).expect("fixture component name")
}

/// The built-in middleware model as a definition entry, reading the source.
fn middleware_entry(description: &str) -> crate::config::ContinuousModelEntry {
    crate::config::ContinuousModelEntry {
        name: name("cleaned"),
        entry: serde_json::from_value(serde_json::json!({
            "kind": "drasi.continuous-model/transactional-middleware",
            "description": description,
            "inputs": ["test-source"],
            "config": {"middleware": [], "pipeline": []}
        }))
        .unwrap(),
    }
}

#[tokio::test]
async fn every_kind_of_continuous_model_shares_one_collection() {
    let core = build_core_with_source().await;
    core.add_continuous_model(
        Query::cypher(name("q1"))
            .query("MATCH (n:Test) RETURN n")
            .with_input_by_name(name("test-source"))
            .enable_bootstrap(false)
            .auto_start(false)
            .build(),
    )
    .await
    .unwrap();
    let handle = core
        .add_continuous_model_with_handle(middleware_entry("first"))
        .await
        .unwrap();
    let source = core.component_by_name(&name("test-source")).unwrap();

    let listed: Vec<_> = core
        .list_continuous_models()
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(listed.contains(&name("q1")) && listed.contains(&name("cleaned")));
    assert!(!listed.contains(&name("test-source")));

    let query = core
        .get_continuous_model_info_by_name(&name("q1"))
        .await
        .unwrap();
    assert_eq!(query.kind.as_deref(), Some(crate::graph::TEST_QUERY_KIND));
    let model = core
        .get_continuous_model_info_by_id(handle.id())
        .await
        .unwrap();
    assert_eq!(
        model.kind.as_deref(),
        Some("drasi.continuous-model/transactional-middleware")
    );
    assert_eq!(
        model.inputs,
        vec![crate::config::ComponentReference::by_id(source.id().clone())]
    );

    assert!(core
        .get_continuous_model_config_by_name(&name("q1"))
        .await
        .unwrap()
        .query()
        .is_some());
    let crate::config::AssignedContinuousModelConfig::Entry { id, entry, .. } = core
        .get_continuous_model_config_by_name(&name("cleaned"))
        .await
        .unwrap()
    else {
        panic!("a definition entry reports its entry");
    };
    assert_eq!(&id, handle.id());
    assert_eq!(
        entry.kind,
        "drasi.continuous-model/transactional-middleware"
    );

    let config = core.current_config().await.unwrap();
    assert!(config
        .continuous_models
        .iter()
        .any(|model| model.as_query().is_some() && model.name() == &name("q1")));
    assert!(config.continuous_models.iter().any(|model| matches!(
        model,
        crate::config::ContinuousModelConfig::Entry(entry) if entry.name == name("cleaned")
    )));
    let snapshot = core.snapshot_configuration().await.unwrap();
    let models: Vec<_> = snapshot
        .continuous_models
        .iter()
        .map(|model| (model.name.clone(), model.query.is_some()))
        .collect();
    assert!(models.contains(&(name("q1"), true)));
    assert!(models.contains(&(name("cleaned"), false)));

    // Its middleware registry is not provided here, so it waits for it.
    assert_eq!(
        core.get_continuous_model_info_by_name(&name("cleaned"))
            .await
            .unwrap()
            .error_message
            .as_deref(),
        Some("Waiting for resource 'middleware'")
    );
    core.remove_continuous_model_by_name(&name("cleaned"))
        .await
        .unwrap();
    assert!(!core
        .list_continuous_models()
        .await
        .unwrap()
        .iter()
        .any(|entry| entry.name == name("cleaned")));
}

#[tokio::test]
async fn a_definition_entry_updates_its_continuous_model_in_place_of_its_id() {
    let core = build_core_with_source().await;
    let handle = core
        .add_continuous_model_with_handle(middleware_entry("first"))
        .await
        .unwrap();
    core.update_continuous_model_by_name(&name("cleaned"), middleware_entry("second"))
        .await
        .unwrap();
    let crate::config::AssignedContinuousModelConfig::Entry { id, entry, .. } = core
        .get_continuous_model_config_by_id(handle.id())
        .await
        .unwrap()
    else {
        panic!("a definition entry reports its entry");
    };
    assert_eq!(&id, handle.id());
    assert_eq!(entry.description.as_deref(), Some("second"));

    let mut other = middleware_entry("third");
    other.entry.id = Some(crate::ComponentId::generate());
    let error = core
        .update_continuous_model_by_id(handle.id(), other)
        .await
        .unwrap_err();
    assert!(
        matches!(error.classification(), DrasiError::InvalidConfig { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn sources_and_reactions_are_not_continuous_models() {
    let core = build_core_with_source().await;
    let error = core
        .get_continuous_model_status_by_name(&name("test-source"))
        .await
        .unwrap_err();
    assert!(
        matches!(error.classification(), DrasiError::ComponentNotFound { .. }),
        "{error:?}"
    );
    let error = core
        .add_continuous_model(middleware_entry("taken"))
        .await
        .and(core.add_continuous_model(middleware_entry("taken")).await)
        .unwrap_err();
    assert!(
        matches!(error.classification(), DrasiError::OperationFailed { role, .. } if role == "continuousModel"),
        "{error:?}"
    );
}
