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

//! Wire-format types emitted by the HTTP reaction.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Wire payload POSTed to a configured `batchEndpoint` in adaptive mode.
///
/// Pattern C (batched envelopes) from the reaction developer guide: a single
/// container object whose `batch` field is a JSON array of items, in order. The
/// array is always present even when it holds a single item.
///
/// Each item is either a **rendered per-query body template**, or — when no body
/// template applies — the change context.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchEnvelope {
    /// The coalesced batch items, in order. Each item is arbitrary JSON: a
    /// rendered body template, or the change context.
    pub batch: Vec<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn batch_envelope_serializes_with_batch_array() {
        let env = BatchEnvelope {
            batch: vec![json!({"operation": "ADD"})],
        };
        let v = serde_json::to_value(&env).unwrap();
        let batch = v.get("batch").and_then(|b| b.as_array());
        assert!(batch.is_some(), "batch must be a JSON array");
        assert_eq!(batch.unwrap().len(), 1);
        assert_eq!(v["batch"][0].get("operation"), Some(&json!("ADD")));
        assert_eq!(
            v.as_object().map(|o| o.len()),
            Some(1),
            "the container has only the 'batch' key"
        );
    }
}
