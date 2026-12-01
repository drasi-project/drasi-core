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
pub enum StorageBackendSpec {
    /// Volatile in-process indexes owned by the query.
    #[serde(rename = "memory")]
    Memory {
        /// Keep element history for time-travel functions.
        #[serde(default)]
        enable_archive: bool,
    },
}

/// The storage a query uses: an index provider registered on the instance,
/// by name, or inline storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StorageBackendRef {
    Named(String),
    Inline(StorageBackendSpec),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_and_inline_memory_storage_round_trip() {
        let memory: StorageBackendRef =
            yaml_serde::from_str("kind: memory\nenableArchive: true").unwrap();
        assert_eq!(
            memory,
            StorageBackendRef::Inline(StorageBackendSpec::Memory {
                enable_archive: true
            })
        );
        assert_eq!(
            serde_json::to_value(&memory).unwrap(),
            serde_json::json!({"kind": "memory", "enableArchive": true})
        );
        let named: StorageBackendRef = serde_json::from_value(serde_json::json!("rocks")).unwrap();
        assert_eq!(named, StorageBackendRef::Named("rocks".into()));
        assert!(serde_json::from_value::<StorageBackendRef>(
            serde_json::json!({"kind": "rocksdb", "path": "/data"})
        )
        .is_err());
    }
}
