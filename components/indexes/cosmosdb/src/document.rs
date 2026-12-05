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

//! Cosmos DB JSON document models shared across all index traits.
//!
//! Every item for a query resides in the same logical partition (`pk = query_id`)
//! and is discriminated by `docType`.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use drasi_core::interface::IndexError;
use serde::{Deserialize, Serialize};

/// Discriminator constants matching the serialized `docType` JSON values.
pub(crate) mod doc_type {
    pub const ELEMENT: &str = "element";
    pub const SLOT_IN: &str = "slot_in";
    pub const SLOT_OUT: &str = "slot_out";
    pub const PARTIAL_JOIN: &str = "partial_join";
    pub const ARCHIVE: &str = "archive";
    pub const ACCUMULATOR: &str = "accumulator";
    pub const LSS: &str = "lss";
    pub const RESULT_SEQ: &str = "result_seq";
    pub const FUTURE: &str = "future";
    pub const CHECKPOINT: &str = "checkpoint";
    pub const CHECKPOINT_META: &str = "checkpoint_meta";
    pub const OUTBOX: &str = "outbox";
    pub const LIVE_RESULT: &str = "live_result";
}

/// Top-level Cosmos DB item envelope stored in the index container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CosmosDoc {
    pub id: String,
    pub pk: String,
    #[serde(flatten)]
    pub body: DocBody,
}

impl CosmosDoc {
    pub fn new(id: impl Into<String>, pk: impl Into<String>, body: DocBody) -> Self {
        Self {
            id: id.into(),
            pk: pk.into(),
            body,
        }
    }
}

/// Typed payload variants tagged by `"docType"` in JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "docType", rename_all = "snake_case")]
pub(crate) enum DocBody {
    Element {
        #[serde(rename = "sourceId")]
        source_id: String,
        #[serde(rename = "elementId")]
        element_id: String,
        /// Base64-encoded `StoredElementContainer` protobuf bytes.
        data: String,
        /// Base64-encoded `BitSet` bytes.
        slots: String,
    },
    SlotIn {
        slot: u64,
        #[serde(rename = "targetKey")]
        target_key: String,
        #[serde(rename = "relKey")]
        rel_key: String,
        #[serde(rename = "relSourceId")]
        rel_source_id: String,
        #[serde(rename = "relElementId")]
        rel_element_id: String,
    },
    SlotOut {
        slot: u64,
        #[serde(rename = "targetKey")]
        target_key: String,
        #[serde(rename = "relKey")]
        rel_key: String,
        #[serde(rename = "relSourceId")]
        rel_source_id: String,
        #[serde(rename = "relElementId")]
        rel_element_id: String,
    },
    PartialJoin {
        #[serde(rename = "joinKey")]
        join_key: String,
        #[serde(rename = "elemSourceId")]
        elem_source_id: String,
        #[serde(rename = "elemElementId")]
        elem_element_id: String,
    },
    Archive {
        #[serde(rename = "elementKey")]
        element_key: String,
        #[serde(rename = "effectiveFrom")]
        effective_from: u64,
        #[serde(rename = "effectiveFromKey")]
        effective_from_key: String,
        /// Base64-encoded `StoredElementContainer` protobuf bytes.
        data: String,
    },
    Accumulator {
        /// Base64-encoded `StoredValueAccumulatorContainer` protobuf bytes.
        data: String,
    },
    Lss {
        #[serde(rename = "setId")]
        set_id: String,
        #[serde(rename = "sortKey")]
        sort_key: String,
        count: i64,
    },
    ResultSeq {
        sequence: String,
        #[serde(rename = "sourceChangeId")]
        source_change_id: String,
    },
    Future {
        #[serde(rename = "positionInQuery")]
        position_in_query: u64,
        #[serde(rename = "groupSignature")]
        group_signature: String,
        #[serde(rename = "dueTime")]
        due_time: u64,
        #[serde(rename = "dueTimeKey")]
        due_time_key: String,
        /// Base64-encoded `StoredFutureElementRefWithContext` protobuf bytes.
        data: String,
    },
    Checkpoint {
        #[serde(rename = "sourceId")]
        source_id: String,
        sequence: String,
        #[serde(rename = "sourcePosition", skip_serializing_if = "Option::is_none")]
        source_position: Option<String>,
    },
    CheckpointMeta {
        value: String,
    },
    Outbox {
        sequence: String,
        #[serde(rename = "seqKey")]
        seq_key: String,
        data: String,
    },
    LiveResult {
        #[serde(rename = "rowSignature")]
        row_signature: String,
        data: String,
    },
}

/// Minimal projection used for `SELECT c.id FROM c ...` cleanup queries.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct IdOnly {
    pub id: String,
}

pub(crate) fn encode_b64(bytes: &[u8]) -> String {
    BASE64.encode(bytes)
}

pub(crate) fn decode_b64(encoded: &str) -> Result<Vec<u8>, IndexError> {
    BASE64.decode(encoded).map_err(IndexError::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosmos_doc_roundtrips_json_with_expected_doctype() {
        let doc = CosmosDoc::new(
            "el:abc",
            "query-1",
            DocBody::Element {
                source_id: "src".into(),
                element_id: "e1".into(),
                data: encode_b64(b"hello"),
                slots: encode_b64(&[0x01]),
            },
        );
        let value = serde_json::to_value(&doc).expect("serialize");
        assert_eq!(value["id"], "el:abc");
        assert_eq!(value["pk"], "query-1");
        assert_eq!(value["docType"], doc_type::ELEMENT);
        assert_eq!(value["sourceId"], "src");
        assert_eq!(value["elementId"], "e1");

        let back: CosmosDoc = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, doc);
    }

    #[test]
    fn all_doc_types_match_constants() {
        let cases = vec![
            (
                DocBody::SlotIn {
                    slot: 0,
                    target_key: "t".into(),
                    rel_key: "r".into(),
                    rel_source_id: "s".into(),
                    rel_element_id: "e".into(),
                },
                doc_type::SLOT_IN,
            ),
            (
                DocBody::SlotOut {
                    slot: 1,
                    target_key: "t".into(),
                    rel_key: "r".into(),
                    rel_source_id: "s".into(),
                    rel_element_id: "e".into(),
                },
                doc_type::SLOT_OUT,
            ),
            (
                DocBody::PartialJoin {
                    join_key: "j".into(),
                    elem_source_id: "s".into(),
                    elem_element_id: "e".into(),
                },
                doc_type::PARTIAL_JOIN,
            ),
            (
                DocBody::Archive {
                    element_key: "k".into(),
                    effective_from: 100,
                    effective_from_key: "00000000000000000100".into(),
                    data: "".into(),
                },
                doc_type::ARCHIVE,
            ),
            (
                DocBody::Accumulator { data: "".into() },
                doc_type::ACCUMULATOR,
            ),
            (
                DocBody::Lss {
                    set_id: "1".into(),
                    sort_key: "8000000000000000".into(),
                    count: 2,
                },
                doc_type::LSS,
            ),
            (
                DocBody::ResultSeq {
                    sequence: "1".into(),
                    source_change_id: "c1".into(),
                },
                doc_type::RESULT_SEQ,
            ),
            (
                DocBody::Future {
                    position_in_query: 0,
                    group_signature: "1".into(),
                    due_time: 10,
                    due_time_key: "00000000000000000010".into(),
                    data: "".into(),
                },
                doc_type::FUTURE,
            ),
            (
                DocBody::Checkpoint {
                    source_id: "s".into(),
                    sequence: "1".into(),
                    source_position: None,
                },
                doc_type::CHECKPOINT,
            ),
            (
                DocBody::CheckpointMeta { value: "42".into() },
                doc_type::CHECKPOINT_META,
            ),
            (
                DocBody::Outbox {
                    sequence: "1".into(),
                    seq_key: "00000000000000000001".into(),
                    data: "".into(),
                },
                doc_type::OUTBOX,
            ),
            (
                DocBody::LiveResult {
                    row_signature: "7".into(),
                    data: "".into(),
                },
                doc_type::LIVE_RESULT,
            ),
        ];

        for (body, expected) in cases {
            let v = serde_json::to_value(CosmosDoc::new("id", "pk", body)).expect("serialize");
            assert_eq!(v["docType"], expected);
        }
    }
}
