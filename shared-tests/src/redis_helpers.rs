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

//! Test utilities for Redis-based platform integration tests
//!
//! This module provides helper functions for testing platform sources and reactions
//! using testcontainers to provide a real Redis server environment.

use anyhow::Result;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use testcontainers::core::ContainerPort;
use testcontainers::{GenericImage, ImageExt};
use testcontainers_modules::redis::Redis;

/// Setup a Redis testcontainer and return a guard that manages cleanup
///
/// Returns a `RedisGuard` that manages the container lifecycle. The container
/// will be stopped and removed via blocking cleanup when the guard is dropped.
///
/// **RECOMMENDED**: Call `.cleanup().await` explicitly before the test ends for
/// the most reliable cleanup.
///
/// # Example
/// ```ignore
/// let redis = setup_redis().await;
/// // Use redis.url() to get the connection string
/// // ... test code ...
/// redis.cleanup().await; // Explicit cleanup (recommended)
/// Ok(())
/// ```
pub async fn setup_redis() -> RedisGuard {
    RedisGuard::new().await
}

/// Low-level setup function that returns raw container and URL
///
/// Internal use only. Prefer using `setup_redis()` which returns a `RedisGuard`
/// for automatic cleanup.
#[allow(clippy::unwrap_used)]
async fn setup_redis_raw() -> (testcontainers::ContainerAsync<Redis>, String) {
    use testcontainers::runners::AsyncRunner;

    // Docker Desktop has a known bug where `PublishAllPorts: true` sporadically
    // fails to map exposed ports, returning an empty binding array even though the
    // container is running and the port is listed in ExposedPorts. Work around this
    // by retrying the entire container creation when port mapping fails.
    for attempt in 0..5u32 {
        let container = Redis::default().with_tag("7-alpine").start().await.unwrap();

        match container.get_host_port_ipv4(6379).await {
            Ok(redis_port) => {
                let redis_url = format!("redis://127.0.0.1:{redis_port}");
                return (container, redis_url);
            }
            Err(e) => {
                log::warn!(
                    "Redis container port mapping failed (attempt {}/5): {e}. Retrying...",
                    attempt + 1
                );
                let _ = container.stop().await;
                drop(container);
            }
        }
    }
    panic!("Failed to start Redis container with mapped port after 5 attempts");
}

/// Guard wrapper for Redis container that ensures proper cleanup
///
/// This struct wraps the Redis container and uses blocking cleanup in Drop.
/// The testcontainers library's async drop may not complete before tests exit,
/// but we force a blocking cleanup using a runtime handle.
///
/// The container is wrapped in an Arc to allow cloning for multiple test accessors.
#[derive(Clone)]
pub struct RedisGuard {
    inner: Arc<RedisGuardInner>,
}

struct RedisGuardInner {
    container: std::sync::Mutex<Option<testcontainers::ContainerAsync<Redis>>>,
    url: String,
}

impl RedisGuard {
    /// Create a new Redis container with guaranteed cleanup
    pub async fn new() -> Self {
        let (container, url) = setup_redis_raw().await;
        Self {
            inner: Arc::new(RedisGuardInner {
                container: std::sync::Mutex::new(Some(container)),
                url,
            }),
        }
    }

    /// Get the Redis connection URL
    pub fn url(&self) -> &str {
        &self.inner.url
    }

    /// Explicitly stop and remove the container
    ///
    /// Call this at the end of your test to ensure the container is cleaned up.
    /// This is an async method that properly stops and removes the container.
    pub async fn cleanup(self) {
        // Take the container out while holding the lock, then drop the lock before awaiting
        let container_to_stop = {
            if let Ok(mut container_guard) = self.inner.container.lock() {
                container_guard.take()
            } else {
                None
            }
        };

        // Now await without holding the lock
        if let Some(container) = container_to_stop {
            let container_id = container.id().to_string();

            // Stop and remove the container
            match container.stop().await {
                Ok(_) => {
                    log::debug!("Successfully stopped Redis container: {container_id}");
                }
                Err(e) => {
                    log::warn!("Error stopping container {container_id}: {e}");
                }
            }

            // Explicit drop to trigger removal
            drop(container);
        }
    }
}

impl Drop for RedisGuardInner {
    fn drop(&mut self) {
        if let Ok(mut container_guard) = self.container.lock() {
            if let Some(container) = container_guard.take() {
                let container_id = container.id().to_string();

                // Block on cleanup to ensure it completes
                let cleanup_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        // We're inside a runtime — use spawn instead of block_on
                        // to avoid "Cannot start a runtime from within a runtime" panic.
                        handle.spawn(async move {
                            let _ = container.stop().await;
                            drop(container);
                        });
                    } else {
                        // We're not in a runtime, just drop it
                        drop(container);
                    }
                }));

                if cleanup_result.is_ok() {
                    log::debug!("Redis container {container_id} cleaned up in Drop");
                } else {
                    log::warn!("Failed to cleanup Redis container {container_id} in Drop");
                }
            }
        }
    }
}

/// Setup a Microsoft Garnet testcontainer and return a guard that manages cleanup.
///
/// Uses `ghcr.io/microsoft/garnet:latest` (overridable via `DRASI_GARNET_IMAGE`
/// and `DRASI_GARNET_TAG`) and waits until the server responds to `PING`.
pub async fn setup_garnet() -> GarnetGuard {
    GarnetGuard::new().await
}

#[allow(clippy::unwrap_used)]
async fn setup_garnet_raw() -> (testcontainers::ContainerAsync<GenericImage>, String) {
    use testcontainers::runners::AsyncRunner;

    let image_name = std::env::var("DRASI_GARNET_IMAGE")
        .unwrap_or_else(|_| "ghcr.io/microsoft/garnet".to_string());
    let image_tag = std::env::var("DRASI_GARNET_TAG").unwrap_or_else(|_| "latest".to_string());

    // Keep the same 5-attempt retry loop as `setup_redis_raw` to work around
    // Docker Desktop's sporadic empty port-binding bug.
    for attempt in 0..5u32 {
        let container = GenericImage::new(image_name.clone(), image_tag.clone())
            .with_exposed_port(ContainerPort::Tcp(6379))
            .start()
            .await
            .unwrap();

        match container.get_host_port_ipv4(6379).await {
            Ok(port) => {
                let url = format!("redis://127.0.0.1:{port}");
                wait_for_resp_ping(&url, Duration::from_secs(30)).await;
                return (container, url);
            }
            Err(e) => {
                log::warn!(
                    "Garnet container port mapping failed (attempt {}/5): {e}. Retrying...",
                    attempt + 1
                );
                let _ = container.stop().await;
                drop(container);
            }
        }
    }
    panic!("Failed to start Garnet container with mapped port after 5 attempts");
}

#[allow(clippy::unwrap_used)]
async fn wait_for_resp_ping(url: &str, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(client) = redis::Client::open(url) {
            if let Ok(mut conn) = client.get_multiplexed_async_connection().await {
                let pong: Result<String, _> = redis::cmd("PING").query_async(&mut conn).await;
                if pong.as_deref() == Ok("PONG") {
                    return;
                }
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Timed out waiting for RESP server at {url} to respond to PING"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Guard wrapper for a Microsoft Garnet container that ensures proper cleanup.
#[derive(Clone)]
pub struct GarnetGuard {
    inner: Arc<GarnetGuardInner>,
}

struct GarnetGuardInner {
    container: std::sync::Mutex<Option<testcontainers::ContainerAsync<GenericImage>>>,
    url: String,
}

impl GarnetGuard {
    /// Create a new Garnet container with guaranteed cleanup.
    pub async fn new() -> Self {
        let (container, url) = setup_garnet_raw().await;
        Self {
            inner: Arc::new(GarnetGuardInner {
                container: std::sync::Mutex::new(Some(container)),
                url,
            }),
        }
    }

    /// Get the Garnet connection URL (`redis://127.0.0.1:<port>`).
    pub fn url(&self) -> &str {
        &self.inner.url
    }

    /// Explicitly stop and remove the container.
    pub async fn cleanup(self) {
        let container_to_stop = {
            if let Ok(mut container_guard) = self.inner.container.lock() {
                container_guard.take()
            } else {
                None
            }
        };

        if let Some(container) = container_to_stop {
            let container_id = container.id().to_string();
            match container.stop().await {
                Ok(_) => log::debug!("Successfully stopped Garnet container: {container_id}"),
                Err(e) => log::warn!("Error stopping Garnet container {container_id}: {e}"),
            }
            drop(container);
        }
    }
}

impl Drop for GarnetGuardInner {
    fn drop(&mut self) {
        if let Ok(mut container_guard) = self.container.lock() {
            if let Some(container) = container_guard.take() {
                let container_id = container.id().to_string();
                let cleanup_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let _ = container.stop().await;
                            drop(container);
                        });
                    } else {
                        drop(container);
                    }
                }));

                if cleanup_result.is_ok() {
                    log::debug!("Garnet container {container_id} cleaned up in Drop");
                } else {
                    log::warn!("Failed to cleanup Garnet container {container_id} in Drop");
                }
            }
        }
    }
}

// /// Publish a platform CloudEvent to a Redis stream
// ///
// /// # Arguments
// /// * `redis_url` - Redis connection URL
// /// * `stream_key` - Stream key to publish to
// /// * `cloud_event` - CloudEvent JSON value to publish
// ///
// /// # Returns
// /// The stream ID of the published event
#[allow(dead_code)]
pub async fn publish_platform_event(
    redis_url: &str,
    stream_key: &str,
    cloud_event: Value,
) -> Result<String> {
    let client = redis::Client::open(redis_url)?;
    let mut conn = client.get_multiplexed_async_connection().await?;

    // Serialize CloudEvent to JSON string
    let event_json = serde_json::to_string(&cloud_event)?;

    // Publish to Redis stream with "data" field
    let stream_id: String = redis::cmd("XADD")
        .arg(stream_key)
        .arg("*") // Auto-generate stream ID
        .arg("data")
        .arg(event_json)
        .query_async(&mut conn)
        .await?;

    Ok(stream_id)
}

/// Read events from a Redis stream
///
/// # Arguments
/// * `redis_url` - Redis connection URL
/// * `stream_key` - Stream key to read from
/// * `start_id` - Stream ID to start reading from ("0" for all, ">" for new)
/// * `count` - Maximum number of events to read
///
/// # Returns
/// Vec of (stream_id, event_data) tuples
#[allow(dead_code)]
pub async fn read_from_stream(
    redis_url: &str,
    stream_key: &str,
    start_id: &str,
    count: usize,
) -> Result<Vec<(String, HashMap<String, String>)>> {
    use redis::streams::StreamReadReply;

    let client = redis::Client::open(redis_url)?;
    let mut conn = client.get_multiplexed_async_connection().await?;

    // Use XREAD command directly
    let results: StreamReadReply = redis::cmd("XREAD")
        .arg("COUNT")
        .arg(count)
        .arg("STREAMS")
        .arg(stream_key)
        .arg(start_id)
        .query_async(&mut conn)
        .await?;

    let mut events = Vec::new();
    for stream_key in results.keys {
        for stream_id in stream_key.ids {
            let mut data = HashMap::new();
            for (key, value) in stream_id.map {
                // Handle redis::Value - use FromRedisValue trait
                if let Ok(value_str) = redis::from_redis_value::<String>(&value) {
                    data.insert(key, value_str);
                }
            }
            events.push((stream_id.id, data));
        }
    }

    Ok(events)
}

/// Build a platform insert event in CloudEvent format
///
/// # Arguments
/// * `element_id` - Element ID
/// * `labels` - Element labels
/// * `properties` - Element properties
/// * `element_type` - "node" or "rel"
/// * `start_id` - Start node ID (for relations only)
/// * `end_id` - End node ID (for relations only)
pub fn build_platform_insert_event(
    element_id: &str,
    labels: Vec<&str>,
    properties: HashMap<String, Value>,
    element_type: &str,
    start_id: Option<&str>,
    end_id: Option<&str>,
) -> Value {
    let ts_ns = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;

    let mut after = json!({
        "id": element_id,
        "labels": labels,
        "properties": properties,
    });

    // Add relation-specific fields
    if element_type == "rel" || element_type == "relation" {
        after["startId"] = json!(start_id.unwrap_or(""));
        after["endId"] = json!(end_id.unwrap_or(""));
    }

    json!({
        "data": [{
            "op": "i",
            "payload": {
                "after": after,
                "source": {
                    "table": element_type,
                    "ts_ns": ts_ns,
                }
            }
        }]
    })
}

/// Build a platform update event in CloudEvent format
pub fn build_platform_update_event(
    element_id: &str,
    labels: Vec<&str>,
    old_properties: HashMap<String, Value>,
    new_properties: HashMap<String, Value>,
    element_type: &str,
    start_id: Option<&str>,
    end_id: Option<&str>,
) -> Value {
    let ts_ns = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;

    let mut after = json!({
        "id": element_id,
        "labels": labels,
        "properties": new_properties,
    });

    let mut before = json!({
        "id": element_id,
        "labels": labels,
        "properties": old_properties,
    });

    // Add relation-specific fields
    if element_type == "rel" || element_type == "relation" {
        after["startId"] = json!(start_id.unwrap_or(""));
        after["endId"] = json!(end_id.unwrap_or(""));
        before["startId"] = json!(start_id.unwrap_or(""));
        before["endId"] = json!(end_id.unwrap_or(""));
    }

    json!({
        "data": [{
            "op": "u",
            "payload": {
                "after": after,
                "before": before,
                "source": {
                    "table": element_type,
                    "ts_ns": ts_ns,
                }
            }
        }]
    })
}

/// Build a platform delete event in CloudEvent format
pub fn build_platform_delete_event(
    element_id: &str,
    labels: Vec<&str>,
    properties: HashMap<String, Value>,
    element_type: &str,
    start_id: Option<&str>,
    end_id: Option<&str>,
) -> Value {
    let ts_ns = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0) as u64;

    let mut before = json!({
        "id": element_id,
        "labels": labels,
        "properties": properties,
    });

    // Add relation-specific fields
    if element_type == "rel" || element_type == "relation" {
        before["startId"] = json!(start_id.unwrap_or(""));
        before["endId"] = json!(end_id.unwrap_or(""));
    }

    json!({
        "data": [{
            "op": "d",
            "payload": {
                "before": before,
                "source": {
                    "table": element_type,
                    "ts_ns": ts_ns,
                }
            }
        }]
    })
}

/// Verify CloudEvent structure has all required fields
///
/// # Arguments
/// * `cloud_event` - CloudEvent JSON value to verify
///
/// # Returns
/// Ok if valid, Err with description if invalid
pub fn verify_cloudevent_structure(cloud_event: &Value) -> Result<()> {
    // Required fields
    let required_fields = vec![
        "id",
        "source",
        "specversion",
        "type",
        "datacontenttype",
        "topic",
        "time",
        "data",
    ];

    for field in required_fields {
        if cloud_event.get(field).is_none() {
            return Err(anyhow::anyhow!("Missing required field: {field}"));
        }
    }

    // Verify values
    if cloud_event["specversion"] != "1.0" {
        return Err(anyhow::anyhow!("Invalid specversion, expected '1.0'"));
    }

    if cloud_event["datacontenttype"] != "application/json" {
        return Err(anyhow::anyhow!(
            "Invalid datacontenttype, expected 'application/json'"
        ));
    }

    if cloud_event["type"] != "com.dapr.event.sent" {
        return Err(anyhow::anyhow!(
            "Invalid type, expected 'com.dapr.event.sent'"
        ));
    }

    // Verify ID is a valid UUID v4
    let id = cloud_event["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("id is not a string"))?;
    uuid::Uuid::parse_str(id).map_err(|_| anyhow::anyhow!("id is not a valid UUID"))?;

    // Verify timestamp is ISO 8601
    let time = cloud_event["time"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("time is not a string"))?;
    chrono::DateTime::parse_from_rfc3339(time)
        .map_err(|_| anyhow::anyhow!("time is not valid ISO 8601 format"))?;

    Ok(())
}

/// Get stream length using XLEN command
#[allow(dead_code)]
pub async fn get_stream_length(redis_url: &str, stream_key: &str) -> Result<usize> {
    let client = redis::Client::open(redis_url)?;
    let mut conn = client.get_multiplexed_async_connection().await?;

    let length: usize = redis::cmd("XLEN")
        .arg(stream_key)
        .query_async(&mut conn)
        .await?;

    Ok(length)
}

/// Get pending entries count for a consumer group
#[allow(dead_code)]
pub async fn get_pending_count(
    redis_url: &str,
    stream_key: &str,
    group_name: &str,
) -> Result<usize> {
    let client = redis::Client::open(redis_url)?;
    let mut conn = client.get_multiplexed_async_connection().await?;

    let result: Vec<redis::Value> = redis::cmd("XPENDING")
        .arg(stream_key)
        .arg(group_name)
        .query_async(&mut conn)
        .await?;

    // XPENDING returns [count, min_id, max_id, consumers]
    // We want the count (first element)
    if let Some(redis::Value::Int(count)) = result.first() {
        Ok(*count as usize)
    } else {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_setup_redis() {
        // Use setup_redis() which returns RedisGuard
        let redis = setup_redis().await;
        assert!(redis.url().starts_with("redis://127.0.0.1:"));

        // Verify we can connect
        let client = redis::Client::open(redis.url()).unwrap();
        let mut conn = client.get_multiplexed_async_connection().await.unwrap();
        let _: String = redis::cmd("PING").query_async(&mut conn).await.unwrap();

        // Explicitly cleanup the container
        redis.cleanup().await;
    }

    #[test]
    fn test_build_platform_insert_event_node() {
        let mut props = HashMap::new();
        props.insert("name".to_string(), json!("Alice"));
        props.insert("age".to_string(), json!(30));

        let event = build_platform_insert_event("1", vec!["Person"], props, "node", None, None);

        assert_eq!(event["data"][0]["op"], "i");
        assert_eq!(event["data"][0]["payload"]["after"]["id"], "1");
        assert_eq!(event["data"][0]["payload"]["after"]["labels"][0], "Person");
        assert_eq!(
            event["data"][0]["payload"]["after"]["properties"]["name"],
            "Alice"
        );
        assert_eq!(event["data"][0]["payload"]["source"]["table"], "node");
    }

    #[test]
    fn test_build_platform_insert_event_relation() {
        let mut props = HashMap::new();
        props.insert("since".to_string(), json!("2020"));

        let event =
            build_platform_insert_event("r1", vec!["KNOWS"], props, "rel", Some("1"), Some("2"));

        assert_eq!(event["data"][0]["op"], "i");
        assert_eq!(event["data"][0]["payload"]["after"]["startId"], "1");
        assert_eq!(event["data"][0]["payload"]["after"]["endId"], "2");
    }

    #[test]
    fn test_build_platform_update_event() {
        let mut old_props = HashMap::new();
        old_props.insert("value".to_string(), json!(10));

        let mut new_props = HashMap::new();
        new_props.insert("value".to_string(), json!(20));

        let event = build_platform_update_event(
            "1",
            vec!["Counter"],
            old_props,
            new_props,
            "node",
            None,
            None,
        );

        assert_eq!(event["data"][0]["op"], "u");
        assert_eq!(
            event["data"][0]["payload"]["before"]["properties"]["value"],
            10
        );
        assert_eq!(
            event["data"][0]["payload"]["after"]["properties"]["value"],
            20
        );
    }

    #[test]
    fn test_build_platform_delete_event() {
        let mut props = HashMap::new();
        props.insert("name".to_string(), json!("Bob"));

        let event = build_platform_delete_event("2", vec!["Person"], props, "node", None, None);

        assert_eq!(event["data"][0]["op"], "d");
        assert_eq!(event["data"][0]["payload"]["before"]["id"], "2");
        assert!(event["data"][0]["payload"]["after"].is_null());
    }

    #[test]
    fn test_verify_cloudevent_structure_valid() {
        let cloud_event = json!({
            "id": "550e8400-e29b-41d4-a716-446655440000",
            "source": "drasi-core",
            "specversion": "1.0",
            "type": "com.dapr.event.sent",
            "datacontenttype": "application/json",
            "topic": "test-results",
            "time": "2025-01-01T00:00:00.000Z",
            "data": {},
            "pubsubname": "drasi-pubsub",
        });

        assert!(verify_cloudevent_structure(&cloud_event).is_ok());
    }

    #[test]
    fn test_verify_cloudevent_structure_missing_field() {
        let cloud_event = json!({
            "id": "550e8400-e29b-41d4-a716-446655440000",
            "source": "drasi-core",
            // Missing specversion
            "type": "com.dapr.event.sent",
            "datacontenttype": "application/json",
            "topic": "test-results",
            "time": "2025-01-01T00:00:00.000Z",
            "data": {},
        });

        assert!(verify_cloudevent_structure(&cloud_event).is_err());
    }

    #[test]
    fn test_verify_cloudevent_structure_invalid_uuid() {
        let cloud_event = json!({
            "id": "not-a-uuid",
            "source": "drasi-core",
            "specversion": "1.0",
            "type": "com.dapr.event.sent",
            "datacontenttype": "application/json",
            "topic": "test-results",
            "time": "2025-01-01T00:00:00.000Z",
            "data": {},
        });

        assert!(verify_cloudevent_structure(&cloud_event).is_err());
    }
}
