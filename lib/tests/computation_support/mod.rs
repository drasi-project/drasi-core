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

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use bytes::Bytes;
use drasi_lib::computation::v1::*;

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

pub fn values(envelope: &ChangeEnvelope) -> Vec<u16> {
    envelope
        .changes()
        .operations()
        .iter()
        .map(|operation| {
            let ChangeOperation::Added { after, .. } = operation else {
                panic!("expected an added reading");
            };
            let [_, high, low] = after.payload().as_ref() else {
                panic!("invalid reading bytes");
            };
            u16::from_be_bytes([*high, *low])
        })
        .collect()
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

pub fn endpoint(id: &ComponentId, name: &str) -> Endpoint {
    Endpoint::new(id.clone(), port(name))
}

pub fn edge(from: &ComponentId, to: &ComponentId) -> EdgeDefinition {
    EdgeDefinition::new(endpoint(from, "out"), endpoint(to, "in"))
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

pub fn output(envelope: ChangeEnvelope) -> OutputEnvelope {
    OutputEnvelope {
        execution_context: Default::default(),
        port: port("out"),
        envelope,
    }
}

pub fn derived(
    input: &ChangeEnvelope,
    producer: &ComponentId,
    namespace: &str,
    sequence: u64,
    changes: ChangeSetRef,
) -> ChangeEnvelope {
    let mut envelope = input.derive(
        emission_id(&stream(namespace), sequence).expect("derived ID"),
        changes,
        SystemMetadata::new(stream(namespace), sequence),
    );
    envelope
        .append_annotation(annotation(producer, namespace))
        .expect("branch context");
    envelope
}

pub struct FiniteSource {
    descriptor: ComponentDescriptor,
    outputs: VecDeque<OutputEnvelope>,
}

impl FiniteSource {
    pub fn new(id: ComponentId, outputs: Vec<OutputEnvelope>) -> Self {
        Self {
            descriptor: descriptor(&id, &[], &["out"]),
            outputs: outputs.into(),
        }
    }

    pub fn with_output_progress(mut self, progress: OutputProgress) -> Self {
        self.descriptor = self.descriptor.with_output_progress(progress);
        self
    }
}

type TransformFn =
    Box<dyn FnMut(InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> + Send + Sync>;

pub struct PluginTransform {
    descriptor: ComponentDescriptor,
    transform: TransformFn,
}

impl PluginTransform {
    pub fn new(
        id: ComponentId,
        transform: impl FnMut(InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self {
            descriptor: descriptor(&id, &["in"], &["out"]),
            transform: Box::new(transform),
        }
    }

    pub fn with_semantic_kind(mut self, kind: ComponentSemanticKind) -> Self {
        self.descriptor = self.descriptor.with_semantic_kind(kind);
        self
    }

    pub fn with_output_progress(mut self, progress: OutputProgress) -> Self {
        self.descriptor = self.descriptor.with_output_progress(progress);
        self
    }
}

pub type Received = Arc<Mutex<Vec<InputEnvelope>>>;

pub struct CollectSink {
    descriptor: ComponentDescriptor,
    annotation_label: String,
    received: Received,
    annotate: bool,
}

impl CollectSink {
    pub fn new(
        id: ComponentId,
        annotation_label: &str,
        inputs: &[&str],
        received: Received,
    ) -> Self {
        Self {
            descriptor: descriptor(&id, inputs, &[]),
            annotation_label: annotation_label.to_owned(),
            received,
            annotate: false,
        }
    }

    pub fn with_annotation(mut self) -> Self {
        self.annotate = true;
        self
    }
}

macro_rules! component_impl {
    ($type:ty) => {
        #[async_trait]
        impl ComputationComponent for $type {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
            fn descriptor(&self) -> &ComponentDescriptor {
                &self.descriptor
            }

            async fn start(&mut self, _context: &drasi_lib::computation::v1::StartContext) -> anyhow::Result<()> {
                // Keep consumed input and emission counters across clean restarts.
                Ok(())
            }

            async fn stop(&mut self, _context: &drasi_lib::computation::v1::StopContext) -> anyhow::Result<()> {
                Ok(())
            }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    async fn dispose(&mut self, context: &drasi_lib::computation::v1::DisposeContext) -> anyhow::Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        Ok(())
    }
}
    };
}

component_impl!(FiniteSource);
component_impl!(PluginTransform);
component_impl!(CollectSink);

#[async_trait]
impl EnvelopeSource for FiniteSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self.outputs.pop_front())
    }
}

#[async_trait]
impl Transformer for PluginTransform {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        assert_eq!(input.port, port("in"));
        (self.transform)(input)
    }
}

#[async_trait]
impl EnvelopeSink for CollectSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }

    async fn handle(&mut self, mut input: InputEnvelope) -> anyhow::Result<()> {
        if self.annotate {
            input
                .envelope
                .append_annotation(annotation(self.descriptor.id(), &self.annotation_label))?;
        }
        self.received.lock().expect("sink lock").push(input);
        Ok(())
    }
}

// Observe send attempts, not sink calls: cancellation can otherwise conceal a
// wrongly forwarded prefix of an invalid transform batch. Transport is still
// the real bounded pipe, with its real receiver, capacity, and control handle.
pub struct AuditedBoundedPipe {
    pub sends: Arc<AtomicUsize>,
}

impl PipeProvider for AuditedBoundedPipe {
    fn capabilities(&self) -> std::result::Result<PipeCapabilities, PipeError> {
        BoundedPipeConfig { capacity: 1 }.capabilities()
    }

    fn create(&self) -> std::result::Result<ProvidedPipe, PipeError> {
        self.create_with_capacity(1)
    }
}

impl AuditedBoundedPipe {
    pub fn create_with_capacity(
        &self,
        capacity: usize,
    ) -> std::result::Result<ProvidedPipe, PipeError> {
        let provided = BoundedPipeConfig { capacity }.create()?;
        Ok(ProvidedPipe {
            pipe: Box::new(AuditedPipe {
                inner: provided.pipe,
                sends: self.sends.clone(),
            }),
            control: provided.control,
        })
    }
}

struct AuditedPipe {
    inner: Box<dyn Pipe>,
    sends: Arc<AtomicUsize>,
}

impl Pipe for AuditedPipe {
    fn capabilities(&self) -> &PipeCapabilities {
        self.inner.capabilities()
    }

    fn sender(&self) -> Arc<dyn EnvelopeSender> {
        Arc::new(AuditedSender {
            inner: self.inner.sender(),
            sends: self.sends.clone(),
        })
    }

    fn take_receiver(&mut self) -> std::result::Result<Box<dyn EnvelopeReceiver>, PipeError> {
        self.inner.take_receiver()
    }
}

struct AuditedSender {
    inner: Arc<dyn EnvelopeSender>,
    sends: Arc<AtomicUsize>,
}

#[async_trait]
impl EnvelopeSender for AuditedSender {
    async fn send_message(
        &self,
        message: EnvelopeMessage,
    ) -> std::result::Result<EnqueueReceipt, SendFailure> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        self.inner.send_message(message).await
    }
}
