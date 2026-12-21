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

//! End-to-end integration tests for the data flow Source → Query → results,
//! read through application results views:
//! - dependencies declared out of order (a query before its named source)
//!   activate the pipeline once the source arrives;
//! - aggregation results are stored in the query's current results.
//!
//! Delivery of query results to an application reaction is covered by
//! `application_reaction.rs`.

use drasi_lib::application::{ApplicationSource, ApplicationSourceHandle};
use drasi_lib::graph::{ComponentBatch, StreamId};
use drasi_lib::test_support::results::ViewEvent;
use drasi_lib::{ComponentStatus, Query};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

/// Built-in graph input named `name`, ready to add to the instance `scope`.
fn application_input(
    scope: &str,
    name: &str,
    id: &str,
) -> (ComponentBatch, ApplicationSourceHandle) {
    let id = drasi_core::ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let (source, handle) = ApplicationSource::channel(
        scope,
        ComponentBatch::GRAPH_ID,
        id,
        stream.clone(),
        NonZeroUsize::new(16).expect("capacity"),
    )
    .expect("application source");
    let output = source.output();
    let batch = ComponentBatch::builder()
        .source(
            drasi_core::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(source),
        )
        .bind_stream(output, stream)
        .build()
        .expect("source batch");
    (batch, handle)
}

// ============================================================================
// Tests
// ============================================================================

async fn dependencies_arriving_out_of_order_activate_the_complete_pipeline(
    stop_before_source: bool,
    declare_before_start: bool,
) {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    use drasi_lib::graph::{DependencyWait, RealizationState};

    let drasi = lib_integration_tests::query_builder()
        .with_id("late-dependencies")
        .build()
        .await
        .expect("instance");
    if !declare_before_start {
        drasi.start().await.expect("start instance");
    }
    let mut changes = drasi.graph_control().expect("control").subscribe_observed();

    let query = drasi
        .add_continuous_model_with_handle(
            Query::cypher(
                drasi_core::ComponentName::try_new("late-query").expect("fixture component name"),
            )
            .query("MATCH (s:Sensor) RETURN s.temperature AS temperature")
            .with_input_by_name(
                drasi_core::ComponentName::try_new("late-source").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build(),
        )
        .await
        .expect("declare query");
    let query_id = query.id().clone();
    let source_wait = DependencyWait::ComponentName {
        name: drasi_core::ComponentName::try_new("late-source").expect("fixture component name"),
    };
    let _ = timeout(
        Duration::from_secs(5),
        changes.wait_for(|state| {
            state.components.get(&query_id).is_some_and(|component| {
                component.failure.is_some() || component.waiting_for.contains(&source_wait)
            })
        }),
    )
    .await
    .expect("query dependency observation deadline")
    .expect("query observations closed");
    let observed = query.observed().expect("query observation");
    assert_eq!(
        observed.realization,
        RealizationState::Pending,
        "{observed:#?}"
    );
    assert!(observed.build_deferred(), "{observed:#?}");
    assert!(observed.waiting_for.contains(&source_wait));
    assert!(observed.failure.is_none());
    let saved = drasi
        .desired_configuration()
        .expect("accepted waiting configuration");
    assert!(saved
        .desired
        .topology
        .components
        .iter()
        .any(|component| component.descriptor.id() == &query_id));
    if declare_before_start {
        timeout(Duration::from_secs(5), drasi.start())
            .await
            .expect("instance startup must not wait for an absent dependency")
            .expect("start with waiting declarations");
    }
    if stop_before_source {
        drasi
            .stop_continuous_model_by_name(
                &drasi_core::ComponentName::try_new("late-query").expect("fixture component name"),
            )
            .await
            .expect("withdraw pending startup");
    }

    let (source, injector) = application_input(
        "late-dependencies",
        "late-source",
        "00000000-0000-0000-0000-0000000003df",
    );
    drasi.add_components(source).await.expect("declare source");
    if stop_before_source {
        let query = timeout(Duration::from_secs(5), async {
            let _ = changes
                .wait_for(|state| {
                    state.components.get(&query_id).is_some_and(|component| {
                        component.realization == RealizationState::Created
                            || component.failure.is_some()
                    })
                })
                .await
                .expect("query observations closed");
            let query = drasi.component_by_id(&query_id).expect("current query");
            query
                .wait_created()
                .await
                .expect("query constructs without activation");
            query
        })
        .await
        .expect("creation deadline");
        let control = drasi.graph_control().expect("control");
        timeout(Duration::from_secs(3), async {
            loop {
                match control
                    .preview(control.desired_snapshot().revision, Vec::new())
                    .await
                {
                    Ok(_) => break,
                    Err(drasi_lib::graph::GraphError::StaleRevision { .. }) => {}
                    Err(error) => panic!("controller barrier failed: {error}"),
                }
            }
        })
        .await
        .expect("controller barrier deadline");
        assert_eq!(
            query.observed().expect("stopped query").lifecycle,
            drasi_lib::graph::ComponentLifecycle::Stopped
        );
        drasi
            .start_continuous_model_by_name(
                &drasi_core::ComponentName::try_new("late-query").expect("fixture component name"),
            )
            .await
            .expect("explicitly activate the stopped query");
    }
    let query = timeout(Duration::from_secs(5), async {
        // Binding a late name replaces the waiting generation, not its declaration ID.
        let _ = changes
            .wait_for(|state| {
                state
                    .components
                    .get(&query_id)
                    .is_some_and(|value| value.failure.is_some() || value.started)
            })
            .await
            .expect("pipeline observations closed");
        let query = drasi.component_by_id(&query_id).expect("current query");
        query
            .wait_started()
            .await
            .expect("query automatically starts");
        query
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "dependency arrival did not activate the original declaration: {:#?}",
            drasi.graph_control().expect("control").observed()
        )
    });
    assert!(query.observed().expect("query").waiting_for.is_empty());
    let view = lib_integration_tests::add_results_view(&drasi, "late-view", &["late-query"])
        .await
        .expect("results view");
    let mut results = view.subscribe();
    let mut captured = Vec::new();

    let metadata = ElementMetadata {
        reference: ElementReference::new("late-source", "sensor"),
        labels: Arc::from([Arc::from("Sensor")]),
        effective_from: 1000,
    };
    for (index, value) in [Some(23), Some(31), None].into_iter().enumerate() {
        let change = match value {
            Some(temperature) => {
                let element = Element::Node {
                    metadata: ElementMetadata {
                        effective_from: 1000 + index as u64,
                        ..metadata.clone()
                    },
                    properties: ElementPropertyMap::from(
                        serde_json::json!({"temperature": temperature}),
                    ),
                };
                if index == 0 {
                    SourceChange::Insert { element }
                } else {
                    SourceChange::update(element)
                }
            }
            None => SourceChange::Delete {
                metadata: ElementMetadata {
                    effective_from: 1000 + index as u64,
                    ..metadata.clone()
                },
            },
        };
        injector.send(change).await.expect("source change");
        captured.push(
            timeout(Duration::from_secs(5), results.recv())
                .await
                .expect("exact result delivery")
                .expect("results view closed"),
        );
        let expected: Vec<_> = value
            .into_iter()
            .map(|temperature| serde_json::json!({"temperature": temperature}))
            .collect();
        assert_eq!(view.rows(query_id.as_str()), expected);
    }
    drop(results);
    assert_eq!(captured.len(), 3);
    let changed = |event: &ViewEvent| match event {
        ViewEvent::Changed {
            input,
            before,
            after,
            ..
        } if input.starts_with(query_id.as_str()) => Some((before.is_some(), after.is_some())),
        _ => None,
    };
    assert_eq!(changed(&captured[0]), Some((false, true)), "an addition");
    assert_eq!(changed(&captured[1]), Some((true, true)), "an update");
    assert_eq!(changed(&captured[2]), Some((true, false)), "a deletion");
    drasi.shutdown().await.expect("complete cleanup");
}

#[tokio::test(flavor = "current_thread")]
async fn late_dependencies_activate_the_query_current_thread() {
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(false, false).await;
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(true, false).await;
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(false, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_dependencies_activate_the_query_multi_thread() {
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(false, false).await;
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(true, false).await;
    dependencies_arriving_out_of_order_activate_the_complete_pipeline(false, true).await;
}

/// Aggregation results are stored in the query's current results: a results
/// view added after they were produced starts from them.
///
/// This validates that when a continuous query produces `Aggregation` results,
/// they are stored in the query's result set — not silently discarded.
#[tokio::test]
async fn test_aggregation_results_stored_in_current_results() {
    let (source, injector) = application_input(
        "aggregation-results",
        "agg-src",
        "00000000-0000-0000-0000-0000000003e2",
    );

    let drasi = lib_integration_tests::query_builder()
        .with_id("aggregation-results")
        .with_components(source)
        .build()
        .await
        .unwrap();
    drasi
        .add_continuous_model(
            Query::cypher(
                drasi_core::ComponentName::try_new("agg-query").expect("fixture component name"),
            )
            .query(
                "MATCH (p:Product)<-[:REVIEWED]-(r:Review) \
                     RETURN p.name AS product_name, count(r) AS review_count",
            )
            .with_input_by_name(
                drasi_core::ComponentName::try_new("agg-src").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build(),
        )
        .await
        .unwrap();

    drasi.start().await.unwrap();

    drasi_lib::wait_for_status_by_id(
        &drasi.component_graph(),
        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000003e2")
            .expect("fixture UUID"),
        &[ComponentStatus::Running],
        Duration::from_secs(5),
    )
    .await
    .expect("source reaches Running");
    let query_id = drasi
        .component_by_name(
            &drasi_core::ComponentName::try_new("agg-query").expect("fixture component name"),
        )
        .expect("declared query")
        .id()
        .clone();
    drasi_lib::wait_for_status_by_id(
        &drasi.component_graph(),
        &query_id,
        &[ComponentStatus::Running],
        Duration::from_secs(5),
    )
    .await
    .expect("query reaches Running");
    let view = lib_integration_tests::add_results_view(&drasi, "agg-view", &["agg-query"])
        .await
        .unwrap();

    // Insert a Product node
    let product = drasi_core::models::Element::Node {
        metadata: drasi_core::models::ElementMetadata {
            reference: drasi_core::models::ElementReference::new("agg-src", "p1"),
            labels: Arc::from(vec![Arc::from("Product")]),
            effective_from: 1000,
        },
        properties: drasi_core::models::ElementPropertyMap::from(serde_json::json!({
            "name": "Widget"
        })),
    };
    injector
        .send(drasi_core::models::SourceChange::Insert { element: product })
        .await
        .unwrap();

    // Insert a Review node
    let review = drasi_core::models::Element::Node {
        metadata: drasi_core::models::ElementMetadata {
            reference: drasi_core::models::ElementReference::new("agg-src", "r1"),
            labels: Arc::from(vec![Arc::from("Review")]),
            effective_from: 1001,
        },
        properties: drasi_core::models::ElementPropertyMap::from(serde_json::json!({
            "rating": 5
        })),
    };
    injector
        .send(drasi_core::models::SourceChange::Insert { element: review })
        .await
        .unwrap();

    // Insert the REVIEWED relationship: (r1)-[:REVIEWED]->(p1)
    // in_node = start of arrow = r1, out_node = end of arrow = p1
    let rel = drasi_core::models::Element::Relation {
        metadata: drasi_core::models::ElementMetadata {
            reference: drasi_core::models::ElementReference::new("agg-src", "r1-p1"),
            labels: Arc::from(vec![Arc::from("REVIEWED")]),
            effective_from: 1002,
        },
        properties: drasi_core::models::ElementPropertyMap::default(),
        in_node: drasi_core::models::ElementReference::new("agg-src", "r1"),
        out_node: drasi_core::models::ElementReference::new("agg-src", "p1"),
    };
    injector
        .send(drasi_core::models::SourceChange::Insert { element: rel })
        .await
        .unwrap();

    // Wait for the aggregation result to reach the view.
    view.wait_rows(
        query_id.as_str(),
        |rows| !rows.is_empty(),
        Duration::from_secs(5),
    )
    .await
    .expect("Timed out waiting for aggregation results");

    // A view added now starts from the query's current results. This is the
    // key assertion: aggregation results must be stored in current_results.
    let stored = lib_integration_tests::add_results_view(&drasi, "agg-stored", &["agg-query"])
        .await
        .unwrap();
    let query_results = stored.rows(query_id.as_str());

    assert!(
        !query_results.is_empty(),
        "the query's current results should hold the aggregation results, but are empty"
    );

    // Verify the aggregation result contains the expected data
    let result = &query_results[0];
    assert_eq!(
        result.get("product_name").and_then(|v| v.as_str()),
        Some("Widget"),
        "Aggregation result should contain product_name='Widget'"
    );
    assert_eq!(
        result.get("review_count").and_then(|v| v.as_i64()),
        Some(1),
        "Aggregation result should have review_count=1"
    );

    let _ = drasi.stop().await;
}
