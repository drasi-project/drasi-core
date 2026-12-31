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

//! Integration tests for observability metrics.
//!
//! These tests verify that metrics structs are correctly incremented during
//! normal operation using DrasiLib's public API.

use anyhow::Result;
use std::sync::Arc;

// ============================================================================
// Helper
// ============================================================================

// ============================================================================
// Tests
// ============================================================================

/// The metrics of a component that is not in the graph are an error.
#[tokio::test]
async fn query_output_metrics_error_for_nonexistent() -> Result<()> {
    let core = Arc::new(
        crate::support::definition::builder(
            r#"
version: 1
sources:
  test-source: {kind: test.source/scripted}
continuousModels:
  q1:
    kind: drasi.continuous-model/query
    bootstrap: none
    inputs: [test-source]
    config: {query: "MATCH (p:Person) RETURN p.name AS name"}
"#,
        )
        .with_id("no-metrics-test")
        .build()
        .await?,
    );

    core.start().await?;

    let result = core.component_metrics("nonexistent").await;
    assert!(result.is_err(), "Expected error for non-existent query");

    Ok(())
}
