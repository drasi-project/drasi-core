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

//! Pins the exact bytes this index stores for its future-reference model; the
//! shared storage models are pinned in `drasi-state-store-common`. A change here
//! breaks existing databases and needs a new storage format version.

use drasi_core::interface::FutureElementRef;
use drasi_core::models::ElementReference;
use prost::Message;

use super::{StoredFutureElementRef, StoredFutureElementRefWithContext};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn reference(id: &str) -> ElementReference {
    ElementReference::new("source", id)
}

fn future_ref() -> FutureElementRef {
    FutureElementRef {
        element_ref: reference("n1"),
        original_time: 1_000,
        due_time: 61_000,
        group_signature: 0xfeed_beef,
    }
}

#[test]
fn stored_future_bytes_are_pinned() {
    let stored = StoredFutureElementRef::from(future_ref());
    assert_eq!(
        hex(&stored.encode_to_vec()),
        "0a0c0a06736f7572636512026e3110e80718c8dc03"
    );
    let with_context = StoredFutureElementRefWithContext::from((future_ref(), 3));
    assert_eq!(
        hex(&with_context.encode_to_vec()),
        "0a150a0c0a06736f7572636512026e3110e80718c8dc0310effdb6f70f1803"
    );
    let decoded =
        StoredFutureElementRefWithContext::decode(with_context.encode_to_vec().as_slice())
            .expect("decode");
    assert_eq!(FutureElementRef::from(&decoded), future_ref());
}
