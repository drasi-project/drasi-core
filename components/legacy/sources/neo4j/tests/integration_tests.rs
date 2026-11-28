// Copyright 2026 The Drasi Authors.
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

mod neo4j_helpers;

use anyhow::Result;
use drasi_bootstrap_neo4j::{Neo4jBootstrapConfig, Neo4jBootstrapProvider};
use drasi_core::models::{Element, ElementValue, SourceChange};
use drasi_lib::bootstrap::{BootstrapContext, BootstrapProvider, BootstrapRequest};
use drasi_lib::DrasiLib;
use drasi_source_neo4j::Neo4jSource;
use neo4j_helpers::{reset_graph, setup_neo4j};
use neo4rs::query;
use serial_test::serial;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

fn init_logging() {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");
}

async fn wait_for_core_source_running(
    core: &DrasiLib,
    source_name: &drasi_core::ComponentName,
) -> Result<()> {
    let start = Instant::now();
    loop {
        if core.get_source_status_by_name(source_name).await?
            == drasi_lib::channels::ComponentStatus::Running
        {
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(30) {
            anyhow::bail!("Timed out waiting for source `{source_name}` to run")
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn build_person_core(config: &neo4j_helpers::Neo4jConfig) -> Result<Arc<DrasiLib>> {
    let bootstrap_provider = Neo4jBootstrapProvider::new(Neo4jBootstrapConfig {
        uri: format!("bolt://{}", config.bolt_uri()),
        user: config.user.clone(),
        password: config.password.clone(),
        database: config.database.clone(),
        labels: vec!["Person".to_string(), "Movie".to_string()],
        rel_types: vec!["ACTED_IN".to_string()],
    });

    let source = Neo4jSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000006e")
            .expect("fixture UUID"),
    )
    .with_uri(format!("bolt://{}", config.bolt_uri()))
    .with_user(config.user.clone())
    .with_password(config.password.clone())
    .with_database(config.database.clone())
    .with_labels(vec!["Person".to_string(), "Movie".to_string()])
    .with_rel_types(vec!["ACTED_IN".to_string()])
    .with_poll_interval(Duration::from_millis(200))
    .with_bootstrap_provider(bootstrap_provider)
    .start_from_now()
    .build()?;

    Ok(Arc::new(
        DrasiLib::builder()
            .with_allow_external_component_ids(true)
            .with_id("neo4j-test-core")
            .with_source(
                drasi_core::ComponentName::try_new("neo4j-test-source")
                    .expect("fixture component name"),
                source,
            )
            .build()
            .await?,
    ))
}

#[tokio::test]
#[serial]
#[ignore = "requires Docker: Neo4j container"]
async fn test_source_connects_and_starts() -> Result<()> {
    init_logging();
    let neo = setup_neo4j().await?;
    let graph = neo.get_graph().await?;
    reset_graph(&graph).await?;

    let core = build_person_core(neo.config()).await?;
    core.start().await?;

    wait_for_core_source_running(
        &core,
        &drasi_core::ComponentName::try_new("neo4j-test-source").expect("fixture component name"),
    )
    .await?;
    let status = core
        .get_source_status_by_name(
            &drasi_core::ComponentName::try_new("neo4j-test-source")
                .expect("fixture component name"),
        )
        .await?;
    assert_eq!(status, drasi_lib::channels::ComponentStatus::Running);

    core.stop().await?;
    neo.cleanup().await;
    Ok(())
}

#[tokio::test]
#[serial]
#[ignore = "requires Docker: Neo4j container"]
async fn test_relationship_detection() -> Result<()> {
    init_logging();
    let neo = setup_neo4j().await?;
    let graph = neo.get_graph().await?;
    reset_graph(&graph).await?;

    graph
        .run(query("CREATE (:Person {id:'1', name:'Keanu'})"))
        .await?;
    graph
        .run(query("CREATE (:Movie {id:'2', title:'The Matrix'})"))
        .await?;
    graph
        .run(query(
            "MATCH (p:Person {id:'1'}), (m:Movie {id:'2'}) CREATE (p)-[:ACTED_IN {role:'Neo'}]->(m)",
        ))
        .await?;

    let provider = Neo4jBootstrapProvider::new(Neo4jBootstrapConfig {
        uri: format!("bolt://{}", neo.config().bolt_uri()),
        user: neo.config().user.clone(),
        password: neo.config().password.clone(),
        database: neo.config().database.clone(),
        labels: vec!["Person".to_string(), "Movie".to_string()],
        rel_types: vec!["ACTED_IN".to_string()],
    });
    let request = BootstrapRequest {
        query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000006f")
            .expect("fixture UUID"),
        node_labels: vec!["Person".to_string(), "Movie".to_string()],
        relation_labels: vec!["ACTED_IN".to_string()],
        request_id: "relationship-bootstrap".to_string(),
    };
    let context = BootstrapContext::new_minimal(
        "test-server".to_string(),
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000070")
            .expect("fixture UUID"),
    );
    let (tx, mut rx) = mpsc::channel(64);
    let emitted = provider.bootstrap(request, &context, tx, None).await?;
    assert!(emitted.event_count >= 3);

    let mut saw_relation = false;
    for _ in 0..emitted.event_count {
        if let Some(event) = rx.recv().await {
            if let SourceChange::Insert {
                element:
                    Element::Relation {
                        metadata,
                        properties,
                        in_node,
                        out_node,
                    },
            } = event.change
            {
                if metadata
                    .labels
                    .iter()
                    .any(|label| label.as_ref() == "ACTED_IN")
                {
                    let role = properties.get("role").and_then(|value| match value {
                        ElementValue::String(v) => Some(v.as_ref()),
                        _ => None,
                    });
                    assert_eq!(role, Some("Neo"));
                    assert!(!in_node.element_id.is_empty());
                    assert!(!out_node.element_id.is_empty());
                    saw_relation = true;
                }
            }
        }
    }
    assert!(
        saw_relation,
        "Expected ACTED_IN relationship in bootstrap output"
    );

    neo.cleanup().await;
    Ok(())
}
