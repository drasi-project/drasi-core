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

use serde::{Deserialize, Serialize};

/// Inline storage for one query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum StateStoreSpec {
    /// The memory state store (`drasi.state-store/memory`): volatile
    /// in-process indexes owned by the query.
    #[serde(rename = "drasi.state-store/memory")]
    Memory {
        /// Keep element history for time-travel functions.
        #[serde(default)]
        enable_archive: bool,
    },
}

/// The storage a query uses: a state store registered on the instance,
/// by name, or inline storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StateStoreRef {
    Named(String),
    Inline(StateStoreSpec),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_inline_memory_storage_round_trip() {
        let memory: StateStoreRef =
            yaml_serde::from_str("kind: drasi.state-store/memory\nenableArchive: true").unwrap();
        assert_eq!(
            memory,
            StateStoreRef::Inline(StateStoreSpec::Memory {
                enable_archive: true
            })
        );
        assert_eq!(
            serde_json::to_value(&memory).unwrap(),
            serde_json::json!({
                // The tag is the memory store's kind, the one spelling.
                "kind": drasi_contracts::definition::MEMORY_STATE_STORE_KIND,
                "enableArchive": true
            })
        );
        let named: StateStoreRef = serde_json::from_value(serde_json::json!("rocks")).unwrap();
        assert_eq!(named, StateStoreRef::Named("rocks".into()));
        assert!(serde_json::from_value::<StateStoreRef>(
            serde_json::json!({"kind": "rocksdb", "path": "/data"})
        )
        .is_err());
    }
}
