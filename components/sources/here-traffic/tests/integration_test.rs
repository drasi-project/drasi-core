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

//! Integration test for HERE Traffic source using a mock HTTP server.

use anyhow::Result;
use drasi_source_here_traffic::{AuthMethod, HereTrafficClient};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;
use std::time::Instant;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, Respond, ResponseTemplate};

fn flow_body(speed: f64, jam_factor: f64) -> Value {
    json!({
        "results": [{
            "location": {
                "description": "Test Street",
                "length": 1500.0,
                "shape": {
                    "links": [{
                        "points": [
                            { "lat": 52.5, "lng": 13.4 }
                        ]
                    }]
                }
            },
            "currentFlow": {
                "speed": speed,
                "freeFlow": 13.9,
                "jamFactor": jam_factor,
                "confidence": 0.9
            }
        }]
    })
}

struct RateLimitResponder {
    counter: Arc<AtomicUsize>,
    flow_body: Value,
}

impl Respond for RateLimitResponder {
    fn respond(&self, _request: &wiremock::Request) -> ResponseTemplate {
        let attempt = self.counter.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            ResponseTemplate::new(429).insert_header("Retry-After", "1")
        } else {
            ResponseTemplate::new(200).set_body_json(self.flow_body.clone())
        }
    }
}

/// Convert user-format bbox (lat1,lon1,lat2,lon2) to HERE API format (west,south,east,north).
fn to_here_bbox(bbox: &str) -> String {
    let parts: Vec<f64> = bbox
        .split(',')
        .map(|s| s.trim().parse().expect("invalid bbox coordinate"))
        .collect();
    let (lat1, lon1, lat2, lon2) = (parts[0], parts[1], parts[2], parts[3]);
    let west = lon1.min(lon2);
    let south = lat1.min(lat2);
    let east = lon1.max(lon2);
    let north = lat1.max(lat2);
    format!("{west},{south},{east},{north}")
}

#[tokio::test]
async fn test_rate_limit_backoff() -> Result<()> {
    let mock_server = MockServer::start().await;
    let bbox = "52.5,13.3,52.6,13.5";
    let api_key = "test_key";

    let call_counter = Arc::new(AtomicUsize::new(0));
    let flow_body = flow_body(45.0, 3.5);
    let responder = RateLimitResponder {
        counter: Arc::clone(&call_counter),
        flow_body,
    };
    let here_bbox = to_here_bbox(bbox);
    Mock::given(method("GET"))
        .and(path("/v7/flow"))
        .and(query_param("in", format!("bbox:{here_bbox}")))
        .and(query_param("apiKey", api_key))
        .respond_with(responder)
        .expect(2)
        .mount(&mock_server)
        .await;

    let client = HereTrafficClient::new(
        AuthMethod::ApiKey {
            api_key: api_key.to_string(),
        },
        mock_server.uri(),
    )?;
    let start = Instant::now();
    client.get_flow(bbox).await?;
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_secs(1),
        "Expected backoff to wait at least 1s, waited {elapsed:?}"
    );

    Ok(())
}
