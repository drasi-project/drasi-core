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

use crate::builder::QueryConfigBuilder;
use crate::component_events::ComponentStatus;
use crate::error::DrasiError;
use crate::test_fixtures::creation::BuilderFixtures;
use crate::test_fixtures::creation::CoreFixtures as _;
use crate::DrasiLib;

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

    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();

    core.add_continuous_model_config(config).await.unwrap();

    // Query should appear in list
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert!(queries.iter().any(|entry| entry.name == "q1"));
}

#[tokio::test]
async fn add_continuous_model_missing_source_is_retained_as_waiting() {
    let core = build_core_with_source().await;

    let config = QueryConfigBuilder::cypher(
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
    core.remove_settled("q-bad").await.unwrap();
    core.shutdown().await.result.unwrap();
}

// ========================================================================
// remove_component (continuous model)
// ========================================================================

#[tokio::test]
async fn add_continuous_model_invalid_declaration_keeps_its_cause() {
    let core = build_core_with_source().await;
    // A query that reads its own output is refused before it is added.
    let config = QueryConfigBuilder::cypher(name("q-self"))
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
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn remove_continuous_model_happy_path() {
    let core = build_core_with_source().await;

    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-remove").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model_config(config).await.unwrap();

    // Remove should succeed
    core.remove_settled("q-remove").await.unwrap();

    // Query should no longer appear in list
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert!(!queries.iter().any(|entry| entry.name == "q-remove"));
}

#[tokio::test]
async fn remove_continuous_model_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core.remove_component("does-not-exist").await;
    assert!(result.is_err());
}

// ========================================================================
// components (continuous models)
// ========================================================================

#[tokio::test]
async fn list_continuous_models_empty_then_populated() {
    let core = build_core_with_source().await;

    // Initially no queries
    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    assert!(queries.is_empty(), "expected no queries initially");

    // Add two queries
    let config1 = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-list-1").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    let config2 = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-list-2").expect("fixture component name"),
    )
    .query("MATCH (n) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model_config(config1).await.unwrap();
    core.add_continuous_model_config(config2).await.unwrap();

    let queries = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap();
    let names: Vec<_> = queries.iter().map(|entry| entry.name.as_str()).collect();
    assert!(names.contains(&"q-list-1"));
    assert!(names.contains(&"q-list-2"));
    assert_eq!(queries.len(), 2);
}

// ========================================================================
// component state (continuous model)
// ========================================================================

#[tokio::test]
async fn get_continuous_model_status_returns_correct_status() {
    let core = build_core_with_source().await;

    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-status").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model_config(config).await.unwrap();

    // Query added without auto-start should be Added
    let status = core.component("q-status").await.unwrap().state;
    assert_eq!(status, crate::graph::LifecycleState::Stopped);
}

#[tokio::test]
async fn get_continuous_model_status_nonexistent_returns_error() {
    let core = build_core_with_source().await;

    let result = core.component("ghost-query").await.map(|c| c.state);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, DrasiError::NotFound { .. }),
        "expected NotFound, got: {err:?}"
    );
}

// ========================================================================
// start_component / stop_component lifecycle
// ========================================================================

#[tokio::test]
async fn start_and_stop_query_lifecycle() {
    let core = build_core_with_source().await;

    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
    )
    .query("MATCH (n:Test) RETURN n")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model_config(config).await.unwrap();

    // Subscribe to events before triggering actions
    let mut event_rx = core.component_graph().subscribe().unwrap();

    // Start the query
    core.start_component("q-lifecycle").await.unwrap();

    crate::test_fixtures::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Running,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core.component("q-lifecycle").await.unwrap().state;
    assert_eq!(status, crate::graph::LifecycleState::Running);

    // Stop the query
    core.stop_component("q-lifecycle").await.unwrap();

    crate::test_fixtures::wait_for_component_status_by_name(
        &mut event_rx,
        &core.component_graph(),
        &crate::ComponentName::try_new("q-lifecycle").expect("fixture component name"),
        ComponentStatus::Stopped,
        std::time::Duration::from_secs(5),
    )
    .await;
    let status = core.component("q-lifecycle").await.unwrap().state;
    assert_eq!(status, crate::graph::LifecycleState::Stopped);
}

// ========================================================================
// get_continuous_model_config
// ========================================================================

#[tokio::test]
async fn get_continuous_model_config_returns_correct_fields() {
    let core = build_core_with_source().await;

    let config = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q-config").expect("fixture component name"),
    )
    .query("MATCH (n:Person) RETURN n.name")
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build();
    core.add_continuous_model_config(config).await.unwrap();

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
        core.graph_control()
            .unwrap()
            .component_handle_by_name(&retrieved.name)
            .unwrap()
            .id()
    );
    assert_eq!(retrieved.name.as_str(), "q-config");
    assert_eq!(retrieved.query, "MATCH (n:Person) RETURN n.name");
    assert!(!retrieved.auto_start);
    assert_eq!(retrieved.inputs.len(), 1);
    assert_eq!(
        retrieved.inputs[0].component.as_id(),
        Some(
            core.graph_control()
                .unwrap()
                .component_handle_by_name(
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
    core.add_continuous_model_config(
        QueryConfigBuilder::cypher(name("q1"))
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
    let source = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&name("test-source"))
        .unwrap();

    let listed: Vec<_> = core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel,
        ))
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert!(listed.contains(&"q1".to_owned()) && listed.contains(&"cleaned".to_owned()));
    assert!(!listed.contains(&"test-source".to_owned()));

    let query = core.component("q1").await.unwrap();
    assert_eq!(query.kind.as_deref(), Some(crate::graph::TEST_QUERY_KIND));
    let model = core.component("cleaned").await.unwrap();
    assert_eq!(&model.id, handle.id());
    assert_eq!(
        model.kind.as_deref(),
        Some("drasi.continuous-model/transactional-middleware")
    );
    assert_eq!(model.dependencies, vec![source.id().clone()]);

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

    let configuration = core.configuration().unwrap();
    let stored: Vec<_> = configuration
        .desired
        .topology
        .components
        .iter()
        .map(|component| component.name.clone())
        .collect();
    assert!(stored.contains(&name("q1")));
    assert!(stored.contains(&name("cleaned")));

    // Its middleware registry is not provided here, so it waits for it.
    assert_eq!(
        core.component("cleaned")
            .await
            .unwrap()
            .waiting_for
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["resource 'middleware'"]
    );
    core.remove_settled("cleaned").await.unwrap();
    assert!(!core
        .components(crate::status::ComponentFilter::role(
            crate::ComponentRole::ContinuousModel
        ))
        .await
        .unwrap()
        .iter()
        .any(|entry| entry.name == "cleaned"));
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
    assert_eq!(
        core.component("test-source").await.unwrap().role,
        crate::ComponentRole::Source
    );
    let error = core
        .add_continuous_model_config(middleware_entry("taken"))
        .await
        .and(
            core.add_continuous_model_config(middleware_entry("taken"))
                .await,
        )
        .unwrap_err();
    assert!(
        matches!(error.classification(), DrasiError::OperationFailed { role, .. } if role == "continuousModel"),
        "{error:?}"
    );
}

// ========================================================================
// Inputs named before their producer exists (T2 of graph_topology.qnt)
// ========================================================================
//
// A definition refuses an input whose producer is absent, so these run on
// the query form's own route, `DrasiLib::declare_query`: the only route that
// admits a query naming an absent producer and binds it when one appears.

fn waiting_query(name: &str, input: &str, text: &str) -> crate::config::QueryConfig {
    QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
    )
    .query(text)
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new(input).expect("fixture component name"),
    )
    .enable_bootstrap(false)
    .auto_start(false)
    .build()
}

async fn query_form_core() -> DrasiLib {
    DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_test_query_factory()
        .build()
        .await
        .expect("instance")
}

fn component_name(value: &str) -> drasi_core_types::ComponentName {
    drasi_core_types::ComponentName::try_new(value).expect("fixture component name")
}

#[tokio::test]
async fn owned_admission_resolves_named_inputs_without_a_background_mirror() -> anyhow::Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let core = query_form_core().await;
        let query = core
            .declare_query(waiting_query("view", "plugin", "MATCH (n) RETURN n"))
            .await?;
        let plugin = core.add_graph_source("plugin").await?;
        let id = plugin.id().clone();
        core.graph_control()?
            .component_handle_by_id(query.id())?
            .wait_created()
            .await?;
        let bound = core.graph_runtime.query_configuration(query.id()).await?;
        assert_eq!(bound.inputs[0].component.as_id(), Some(&id));
        plugin.rename(component_name("renamed-plugin")).await?;
        let after = core.graph_runtime.query_configuration(query.id()).await?;
        assert_eq!(after.inputs[0].component.as_id(), Some(&id));
        core.shutdown().await.result?;
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

#[tokio::test]
async fn named_query_inputs_wait_then_bind_once_across_rename_and_name_reuse() -> anyhow::Result<()>
{
    use crate::graph::DependencyWait;
    let core = query_form_core().await;
    let query = core
        .declare_query(waiting_query("view", "orders", "MATCH (n:Item) RETURN n"))
        .await?;
    let waiting = query.observed()?;
    assert!(waiting.failure.is_none(), "{waiting:?}");
    assert!(waiting.waiting_for.iter().any(|wait| matches!(wait,
        DependencyWait::ComponentName { name: dependency } if dependency.as_str() == "orders")));
    let upstream = core.add_graph_source("incoming").await?;
    upstream.wait_created().await?;
    upstream.rename(component_name("orders")).await?;
    let query_id = query.id().clone();
    let query = core.graph_control()?.component_handle_by_id(&query_id)?;
    tokio::time::timeout(std::time::Duration::from_secs(10), query.wait_created()).await??;
    let bound = core.graph_runtime.query_configuration(&query_id).await?;
    assert_eq!(bound.inputs[0].component.as_id(), Some(upstream.id()));
    let before = core.graph_control()?.desired_snapshot();
    core.graph_control()?
        .component_handle_by_id(upstream.id())?
        .rename(component_name("purchases"))
        .await?;
    let replacement = core.add_graph_source("orders").await?;
    assert_ne!(replacement.id(), upstream.id());
    let after = core.graph_runtime.query_configuration(&query_id).await?;
    assert_eq!(after.inputs[0].component.as_id(), Some(upstream.id()));
    assert_eq!(
        before
            .edges
            .iter()
            .map(|edge| &edge.definition)
            .collect::<Vec<_>>(),
        core.graph_control()?
            .desired_snapshot()
            .edges
            .iter()
            .map(|edge| &edge.definition)
            .collect::<Vec<_>>()
    );
    core.graph_control()?
        .component_handle_by_id(&query_id)?
        .rename(component_name("renamed-view"))
        .await?;
    assert_eq!(
        core.graph_runtime
            .query_configuration(&query_id)
            .await?
            .name,
        component_name("renamed-view")
    );
    assert_eq!(
        core.graph_control()?
            .component_handle_by_name(&component_name("renamed-view"))?
            .id(),
        &query_id
    );
    core.shutdown().await.result?;
    Ok(())
}
