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

//! Integration tests for the Kafka source.
//!
//! These tests require Docker to be running and available.
//! Run with: `cargo test -p drasi-source-kafka --test integration -- --ignored`

#![allow(clippy::unwrap_used)]

use drasi_bootstrap_kafka::KafkaBootstrapProvider;
use drasi_core::models::SourceChange;
use drasi_lib::channels::SourceEvent;
use drasi_lib::config::SourceSubscriptionSettings;
use drasi_lib::{ComponentStatus, Source};
use drasi_source_kafka::KafkaSource;
use rdkafka::admin::{AdminClient, AdminOptions, NewTopic, TopicReplication};
use rdkafka::client::DefaultClientContext;
use rdkafka::error::RDKafkaErrorCode;
use rdkafka::producer::{FutureProducer, FutureRecord};
use rdkafka::ClientConfig;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::kafka::apache;
use tokio::time::sleep;

/// Start a Kafka container and return the bootstrap servers address.
async fn start_kafka() -> (testcontainers::ContainerAsync<apache::Kafka>, String) {
    let kafka_node = apache::Kafka::default().start().await.unwrap();
    let port = kafka_node
        .get_host_port_ipv4(apache::KAFKA_PORT)
        .await
        .unwrap();
    let bootstrap_servers = format!("127.0.0.1:{port}");
    (kafka_node, bootstrap_servers)
}

/// Create a Kafka producer for test message publishing.
fn create_producer(bootstrap_servers: &str) -> FutureProducer {
    ClientConfig::new()
        .set("bootstrap.servers", bootstrap_servers)
        .set("message.timeout.ms", "5000")
        .create::<FutureProducer>()
        .expect("Failed to create Kafka FutureProducer")
}

/// Ensure test topic exists before starting the source.
async fn ensure_topic(bootstrap_servers: &str, topic: &str, partitions: i32) {
    let admin: AdminClient<DefaultClientContext> = ClientConfig::new()
        .set("bootstrap.servers", bootstrap_servers)
        .create()
        .expect("Failed to create Kafka admin client");

    let new_topic = NewTopic::new(topic, partitions, TopicReplication::Fixed(1));
    let result = admin
        .create_topics(&[new_topic], &AdminOptions::new())
        .await
        .expect("Failed to create topic");

    for topic_result in result {
        if let Err((_, code)) = topic_result {
            assert_eq!(
                code,
                RDKafkaErrorCode::TopicAlreadyExists,
                "Failed creating topic '{topic}': {code:?}"
            );
        }
    }
}

async fn produce_order(producer: &FutureProducer, topic: &str, id: &str, total: i64) {
    let payload = format!(r#"{{"id":"{id}","customer":"handover","total":{total}}}"#);
    producer
        .send(
            FutureRecord::to(topic).key(id).payload(&payload),
            Duration::from_secs(5),
        )
        .await
        .expect("Failed to produce order");
}
#[tokio::test]
#[ignore = "requires Docker: Kafka container"]
async fn test_kafka_bootstrap_source_overlap_handover() {
    let _logging = drasi_lib::init_default_subscriber().expect("initialize component logging");
    let (_kafka_container, bootstrap_servers) = start_kafka().await;
    let topic = format!(
        "test-handover-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    ensure_topic(&bootstrap_servers, &topic, 3).await;
    let producer = create_producer(&bootstrap_servers);

    // Produce the initial messages BEFORE subscribing. These are consumed as the
    // bootstrap snapshot (low watermark → high watermark captured at bootstrap
    // time). The high watermark becomes the boundary; CDC starts there so these
    // messages must never be replayed.
    let initial_count = 50;
    for i in 0..initial_count {
        produce_order(&producer, &topic, &format!("initial-{i}"), 100).await;
    }

    let source = KafkaSource::builder(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000077")
            .expect("fixture UUID"),
    )
    .bootstrap_servers(&bootstrap_servers)
    .topic(&topic)
    .group_id("drasi-test-handover")
    .node_label("Order")
    .build()
    .unwrap();
    let bootstrap_provider = KafkaBootstrapProvider::builder()
        .bootstrap_servers(&bootstrap_servers)
        .topic(&topic)
        .node_label("Order")
        .build()
        .unwrap();
    source
        .set_bootstrap_provider(Box::new(bootstrap_provider))
        .await;

    let (update_tx, mut update_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move { while update_rx.recv().await.is_some() {} });
    source
        .bind_runtime_context(drasi_lib::context::SourceRuntimeContext::new(
            "kafka-integration",
            source.id().clone(),
            None,
            update_tx,
            None,
        ))
        .await;
    source.start().await.unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if source.status().await == ComponentStatus::Running {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(source.status().await, ComponentStatus::Running);

    // Subscribe directly to the source so we observe both the bootstrap snapshot
    // and the CDC stream deterministically.
    let settings = SourceSubscriptionSettings {
        source_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-000000000077")
            .expect("fixture UUID"),
        enable_bootstrap: true,
        query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000003a")
            .expect("fixture UUID"),
        nodes: HashSet::from(["Order".to_string()]),
        relations: HashSet::new(),
        resume_from: None,
        resume_sequence: None,
        request_position_handle: true,
    };
    let response = source.subscribe(settings).await.unwrap();
    let mut bootstrap_rx = response
        .bootstrap_receiver
        .expect("bootstrap_receiver should be present when enable_bootstrap is true");
    let mut cdc_rx = response.receiver;

    // Drain the entire bootstrap snapshot. Bootstrap events stop (channel closes)
    // once the snapshot completes and the boundary is published.
    let mut bootstrap_ids: HashMap<String, usize> = HashMap::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), bootstrap_rx.recv()).await {
            Ok(Some(event)) => {
                if let SourceChange::Insert { element } = &event.change {
                    let id = element.get_reference().element_id.to_string();
                    *bootstrap_ids.entry(id).or_default() += 1;
                }
            }
            Ok(None) => break,
            Err(_) => panic!("Timed out draining bootstrap snapshot"),
        }
    }

    assert_eq!(
        bootstrap_ids.len(),
        initial_count as usize,
        "bootstrap should snapshot every initial message exactly once (got {})",
        bootstrap_ids.len()
    );
    for i in 0..initial_count {
        let id = format!("initial-{i}");
        assert_eq!(
            bootstrap_ids.get(&id).copied().unwrap_or_default(),
            1,
            "initial message {id} missing or duplicated in bootstrap snapshot"
        );
    }

    // Bootstrap is complete and the boundary (high watermark) is published.
    // Messages produced now are strictly after the boundary and must each be
    // delivered exactly once by CDC, with no initial messages replayed.
    let concurrent_count = 25;
    for i in 0..concurrent_count {
        produce_order(&producer, &topic, &format!("concurrent-{i}"), 100).await;
    }

    let mut cdc_ids: HashMap<String, usize> = HashMap::new();
    let started = Instant::now();
    let mut idle_since = Instant::now();
    while started.elapsed() < Duration::from_secs(30) {
        match tokio::time::timeout(Duration::from_millis(500), cdc_rx.recv()).await {
            Ok(Ok(wrapper)) => {
                idle_since = Instant::now();
                if let SourceEvent::Change(change) = &wrapper.event {
                    if let SourceChange::Insert { .. } | SourceChange::Update { .. } = change {
                        let id = change.get_reference().element_id.to_string();
                        *cdc_ids.entry(id).or_default() += 1;
                    }
                }
            }
            Ok(Err(_)) => break,
            Err(_) => {
                let all_seen = (0..concurrent_count)
                    .all(|i| cdc_ids.get(&format!("concurrent-{i}")) == Some(&1));
                if all_seen && idle_since.elapsed() >= Duration::from_secs(2) {
                    break;
                }
            }
        }
    }

    // No gap: every post-boundary message delivered exactly once.
    for i in 0..concurrent_count {
        let id = format!("concurrent-{i}");
        assert_eq!(
            cdc_ids.get(&id).copied().unwrap_or_default(),
            1,
            "post-boundary message {id} missing or duplicated in CDC stream"
        );
    }

    // No overlap: CDC must not replay any pre-boundary initial message.
    for id in cdc_ids.keys() {
        assert!(
            !id.starts_with("initial-"),
            "CDC replayed pre-boundary message {id}"
        );
    }
    assert_eq!(
        cdc_ids.len(),
        concurrent_count as usize,
        "CDC delivered unexpected extra messages: {cdc_ids:?}"
    );

    source.stop().await.unwrap();
}
