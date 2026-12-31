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

#![allow(
    dead_code,
    reason = "Independent integration binaries use different fixture capabilities"
)]

use std::sync::Arc;

use bytes::Bytes;
use drasi_lib::graph::*;

pub fn schema_descriptor() -> SchemaDescriptor {
    named_schema("test.reading")
}

pub fn named_schema(name: &str) -> SchemaDescriptor {
    SchemaDescriptor::try_new(
        SchemaId::try_new(name).expect("schema ID"),
        SchemaVersion::try_new(1).expect("schema version"),
        "reading-u16be",
        Bytes::from_static(b"id:nonzero-u8,value:u16be;full-only"),
    )
    .expect("schema descriptor")
}

pub struct ReadingValidator(pub SchemaDescriptor);

impl RecordValidator for ReadingValidator {
    fn validate_identity(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
    ) -> std::result::Result<(), RecordValidationError> {
        if schema != &self.0
            || identity.namespace() != "readings"
            || identity.value().len() != 1
            || identity.value()[0] == 0
        {
            return Err(RecordValidationError::new(
                "identity",
                "expected matching schema and nonzero one-byte readings identity",
            ));
        }
        Ok(())
    }

    fn validate(
        &self,
        schema: &SchemaDescriptor,
        identity: &RecordId,
        image: RecordImage,
        payload: &[u8],
    ) -> std::result::Result<(), RecordValidationError> {
        self.validate_identity(schema, identity)?;
        if image != RecordImage::Full || payload.len() != 3 || payload[..1] != identity.value()[..]
        {
            return Err(RecordValidationError::new(
                "image",
                "expected full three-byte reading with matching embedded identity",
            ));
        }
        Ok(())
    }
}

pub fn changes(producer: &str, sequence: u64, values: &[u16]) -> ChangeSetRef {
    changes_with_schema(schema_descriptor(), producer, sequence, values)
}

pub fn changes_with_schema(
    descriptor: SchemaDescriptor,
    producer: &str,
    sequence: u64,
    values: &[u16],
) -> ChangeSetRef {
    assert!(
        !values.is_empty(),
        "use actual records, not empty placeholder batches"
    );
    let schema = Schema::new(descriptor.clone(), Arc::new(ReadingValidator(descriptor)));
    let operations = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let id = u8::try_from(index + 1).expect("record ID");
            let [high, low] = value.to_be_bytes();
            ChangeOperation::Added {
                ordinal: u64::from(id),
                after: Record::try_new(
                    &schema,
                    RecordId::try_new("readings", Bytes::copy_from_slice(&[id]))
                        .expect("record identity"),
                    RecordImage::Full,
                    Bytes::from(vec![id, high, low]),
                )
                .expect("validated record"),
            }
        })
        .collect();
    ChangeSet::try_new(
        ChangeSetId::try_new(producer, Bytes::copy_from_slice(&sequence.to_be_bytes()))
            .expect("batch identity"),
        schema.descriptor().clone(),
        operations,
    )
    .expect("validated batch")
}

/// Stable test identities, separate from fixture names and business namespaces.
pub fn component(value: u128) -> ComponentId {
    ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

pub fn port(id: &str) -> PortId {
    PortId::try_new(id).expect("port ID")
}

pub fn stream(producer: &str) -> StreamId {
    StreamId::try_new(format!("{producer}/out")).expect("stream ID")
}

pub fn descriptor(id: &ComponentId, inputs: &[&str], outputs: &[&str]) -> ComponentDescriptor {
    let mut ports = Vec::new();
    let directions = [PortDirection::Input, PortDirection::Output];
    for (names, direction) in [inputs, outputs].into_iter().zip(directions) {
        for name in names {
            ports.push(PortDescriptor::new(
                port(name),
                direction,
                schema_descriptor(),
                PipeRequirements::default(),
            ));
        }
    }
    ComponentDescriptor::try_new(id.clone(), ports).expect("component descriptor")
}

pub fn annotation(id: &ComponentId, label: &str) -> ContextEntry {
    ContextEntry::try_new(
        id.clone(),
        "visited",
        ContextValue::String(Arc::from(label)),
    )
    .expect("context contribution")
}

pub fn root(
    producer: &ComponentId,
    namespace: &str,
    sequence: u64,
    readings: &[u16],
) -> ChangeEnvelope {
    // Deliberately opaque, non-UTF8 IDs, not the optional emission_id convention.
    let mut opaque_id = vec![0xff, 0, 0xfe];
    opaque_id.extend_from_slice(&sequence.to_le_bytes());
    let mut envelope = ChangeEnvelope::new(
        EnvelopeId::try_new(namespace, Bytes::from(opaque_id)).expect("opaque envelope ID"),
        changes(namespace, sequence, readings),
        SystemMetadata::new(stream(namespace), sequence),
    );
    envelope
        .append_annotation(annotation(producer, namespace))
        .expect("source context");
    envelope
}
