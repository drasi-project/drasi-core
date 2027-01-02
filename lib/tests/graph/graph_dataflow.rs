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

#![cfg(test)]

use crate::support::graph_fixtures as graph_support;

use std::sync::Arc;

use bytes::Bytes;
use drasi_contracts::{data::RecordReference, error::ContractError};
use drasi_lib::graph::*;
use graph_support::*;

#[test]
fn fixture_schema_rejects_invalid_identities_and_record_images() {
    let descriptor = schema_descriptor();
    let schema = Schema::new(descriptor.clone(), Arc::new(ReadingValidator(descriptor)));
    for (namespace, identity) in
        [("other", vec![1]), ("readings", vec![0]), ("readings", vec![1, 2])]
    {
        assert!(matches!(
            RecordReference::try_new(
                &schema,
                RecordId::try_new(namespace, Bytes::from(identity)).expect("opaque identity"),
            ),
            Err(ContractError::RecordValidation { .. })
        ));
    }
    let identity = RecordId::try_new("readings", Bytes::from_static(&[1])).expect("identity");
    for (image, payload) in [
        (RecordImage::Full, vec![]),
        (RecordImage::Full, vec![1, 0]),
        (RecordImage::Full, vec![2, 0, 7]),
        (RecordImage::Patch, vec![1, 0, 7]),
        (RecordImage::Partial, vec![1]),
    ] {
        assert!(matches!(
            Record::try_new(&schema, identity.clone(), image, Bytes::from(payload)),
            Err(ContractError::RecordValidation { .. })
        ));
    }
    let valid = Record::try_new(
        &schema,
        identity,
        RecordImage::Full,
        Bytes::from_static(&[1, 0, 7]),
    )
    .expect("valid full reading");
    assert_eq!(valid.payload().as_ref(), &[1, 0, 7]);
}
