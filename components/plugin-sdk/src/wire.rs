// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The payloads that cross the plugin ABI, wire version 1
//! ([`abi::WIRE_VERSION`]). Discovery and configuration use JSON; operation
//! payloads use bounded named MessagePack with binary buffers and binary
//! envelopes.

use crate::{abi, metadata::Capabilities};
use anyhow::Context as _;
use drasi_contracts::{
    decode_bounded_messagepack, encode_bounded_messagepack, BinaryEnvelopeCodec, ChangeEnvelope,
    ComponentDescriptor, ComponentId, ComponentUpdatePlan, ImplementationIdentity, InputBinding,
    InputEnvelope, OutputEnvelope, PortId, RecordId, Schema, SchemaDescriptor,
};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, num::NonZeroUsize, sync::Arc};

/// Encodes a value as bounded named MessagePack.
///
/// # Errors
///
/// Returns an error when the value cannot be encoded or exceeds
/// [`abi::MAX_MESSAGE_BYTES`].
pub fn encode<T: Serialize>(value: &T) -> anyhow::Result<Vec<u8>> {
    Ok(encode_bounded_messagepack(value, abi::MAX_MESSAGE_BYTES)?)
}

/// Encodes bytes as one bounded MessagePack binary value.
///
/// # Errors
///
/// Returns an error when the bytes exceed [`abi::MAX_MESSAGE_BYTES`].
pub fn encode_buffer(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    encode(&serde_bytes::Bytes::new(bytes))
}
/// Decodes one bounded named MessagePack value, refusing trailing bytes.
///
/// # Errors
///
/// Returns an error for malformed, oversized or trailing bytes.
pub fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> anyhow::Result<T> {
    Ok(decode_bounded_messagepack(bytes, abi::MAX_MESSAGE_BYTES)?)
}
/// Returns a binary envelope codec that knows `schemas`, bounded by
/// [`abi::MAX_MESSAGE_BYTES`].
///
/// # Errors
///
/// Returns an error when a schema cannot be registered.
pub fn codec(schemas: &[Arc<Schema>]) -> anyhow::Result<BinaryEnvelopeCodec> {
    let mut codec =
        BinaryEnvelopeCodec::new(NonZeroUsize::new(abi::MAX_MESSAGE_BYTES).context("constant")?);
    for schema in schemas {
        codec.register_schema(schema.clone())?;
    }
    Ok(codec)
}

/// The DrasiLib instance, graph and generation a component is created in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    /// The DrasiLib instance.
    pub instance_id: String,
    /// The graph.
    pub graph_id: String,
    /// The component's construction generation.
    pub generation: u64,
}

/// A request to construct a component: its identity, implementation and
/// configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    /// The component's ID.
    pub id: ComponentId,
    /// The implementation to construct.
    pub implementation: ImplementationIdentity,
    /// The version of the configuration's schema.
    pub configuration_version: u32,
    /// The configuration.
    pub configuration: serde_json::Value,
    /// Where the component is created, if known.
    pub scope: Option<Scope>,
    /// The graph's declared incoming edges, supplied at construction only to
    /// factories whose capabilities set `binds_inputs`, and in every update
    /// planning request. Each names the receiving input port, the producer's
    /// actual output port and that output's stream.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<InputBinding>,
    /// Local SDK annotation set only by the negotiated activation-credentials
    /// creation envelope. Not a new field in the frozen base wire request.
    #[serde(skip)]
    pub activation_credentials_bound: bool,
    /// Local execution annotation populated only by the separately tagged
    /// reconstruction envelope. Never serialized as a planning description or
    /// configuration field. Initial construction has no update directive.
    #[serde(skip)]
    pub update_directive: Option<UpdateDirective>,
}

/// Persisted, owner-approved reconstruction intent, not a pure planning input or
/// permission to discard state. The factory must honor the requested state
/// treatment or reject construction; Core validates actual data safety.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateDirective {
    /// The update operation that approved the reconstruction.
    pub operation_id: String,
    /// The approved plan; always a Recreate plan.
    pub plan: ComponentUpdatePlan,
}

impl UpdateDirective {
    /// Checks the operation identity and that the plan is a Recreate plan.
    ///
    /// # Errors
    ///
    /// Returns an error otherwise.
    pub fn validate(&self) -> anyhow::Result<()> {
        drasi_contracts::validate_identifier("update operation", &self.operation_id)?;
        anyhow::ensure!(
            self.plan.mode == drasi_contracts::ComponentUpdateMode::Recreate,
            "reconstruction directive requires a Recreate plan"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateCreation {
    update_creation_version: u32,
    request: CreateRequest,
    directive: UpdateDirective,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    activation_credentials_version: Option<u32>,
}

/// Encodes a creation request for construction, retaining the negotiated credentials marker and
/// optional owner-approved reconstruction directive in execution-only envelopes.
/// Use ordinary serde JSON for pure UpdateRequest planning descriptions.
///
/// # Errors
///
/// Returns an error for an invalid directive or an encoding failure.
pub fn encode_create_request(request: &CreateRequest) -> anyhow::Result<Vec<u8>> {
    if let Some(directive) = &request.update_directive {
        directive.validate()?;
        return encode(&UpdateCreation {
            update_creation_version: 1,
            request: request.clone(),
            directive: directive.clone(),
            activation_credentials_version: request
                .activation_credentials_bound
                .then_some(abi::activation_credentials::VERSION),
        });
    }
    if request.activation_credentials_bound {
        crate::providers::activation_credentials::encode_bound_create_request(request)
    } else {
        encode(request)
    }
}

pub(crate) fn decode_update_creation(bytes: &[u8]) -> anyhow::Result<CreateRequest> {
    let mut creation: UpdateCreation = decode(bytes)?;
    anyhow::ensure!(
        creation.update_creation_version == 1
            && creation
                .activation_credentials_version
                .is_none_or(|version| version == abi::activation_credentials::VERSION),
        "unsupported reconstruction envelope version"
    );
    creation.directive.validate()?;
    creation.request.activation_credentials_bound =
        creation.activation_credentials_version.is_some();
    creation.request.update_directive = Some(creation.directive);
    Ok(creation.request)
}

/// A proposed configuration change: the current and proposed creation requests
/// of the same logical component.
///
/// Pure factory inspection of two configurations.
/// UUID, scope, implementation and configuration version must match. Factory
/// planning uses bounded JSON, not a component operation or construction callback.
/// Current-request matching excludes both execution-only creation annotations;
/// a retained reconstruction directive never authorizes another update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    /// The component's current creation request.
    pub current: CreateRequest,
    /// The proposed creation request.
    pub proposed: CreateRequest,
}

/// The input of a factory's pure configuration check
/// ([`crate::Factory::validate`]): the creation request it would construct
/// from, without its scope. Its `inputs` are the graph's declared incoming
/// edges for a factory that binds its inputs, as at construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValidateRequest {
    /// The creation request to check.
    pub request: CreateRequest,
    /// The JSON pointers, within the configuration, of the secret values
    /// the host does not resolve for a check: each is given as a
    /// placeholder string, and a refusal of one of them is ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<String>,
    /// The Host services the component is bound to, by dependency name
    /// (`admission`, `identity`, ...), for a rule that depends on one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<String>,
}

impl ValidateRequest {
    /// Whether the component is bound to the service `dependency`.
    pub fn bound(&self, dependency: &str) -> bool {
        self.bindings.iter().any(|name| name == dependency)
    }
}

/// The input of a factory's pure describer: the creation request it would
/// construct from, the component's descriptor and the declared capabilities
/// of the resources bound to each of its dependencies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescribeRequest {
    /// The creation request to describe.
    pub request: CreateRequest,
    /// The component's descriptor.
    pub descriptor: drasi_contracts::ComponentDescriptor,
    /// The declared capabilities of the resources bound to each dependency.
    pub dependencies: drasi_contracts::DependencyCapabilities,
}

impl DescribeRequest {
    /// Returns the declared durability of the single resource bound to
    /// `dependency`,
    /// or `None` when nothing is bound to it.
    pub fn bound_durability(
        &self,
        dependency: &str,
    ) -> Option<drasi_contracts::ResourceDurability> {
        self.dependencies
            .get(dependency)
            .and_then(|resources| resources.first())
            .map(|resource| resource.durability)
    }

    /// Returns a source's description: outputs published through a Host admission
    /// channel carry that channel's producer identity (durable or volatile, as
    /// the channel declares); otherwise every output is `unadmitted`.
    pub fn source_description(
        &self,
        unadmitted: drasi_contracts::OutputDescription,
        unadmitted_progress: drasi_contracts::ProgressPersistence,
    ) -> drasi_contracts::ComponentDescription {
        use drasi_contracts::{
            ComponentDescription, OutputDescription, ProgressPersistence, ResourceDurability,
        };
        let (output, progress) = match self.bound_durability("admission") {
            None => (unadmitted, unadmitted_progress),
            Some(ResourceDurability::Durable) => {
                (OutputDescription::DURABLE, ProgressPersistence::Durable)
            }
            Some(ResourceDurability::Volatile) => {
                (OutputDescription::VOLATILE, ProgressPersistence::Volatile)
            }
            Some(ResourceDurability::Undeclared) => (
                OutputDescription::UNDECLARED,
                ProgressPersistence::Undeclared,
            ),
        };
        ComponentDescription::new(progress).with_outputs(&self.descriptor, output)
    }

    /// Returns the description of a source whose outputs carry only source
    /// replay progress, kept in the progress resource bound to `dependency`
    /// (`source_progress`).
    ///
    /// A
    /// `durable` source requires that resource to declare durability, so
    /// wiring it to volatile progress is refused at binding, and its own
    /// progress then survives a restart; otherwise its progress is volatile
    /// and any progress resource is accepted.
    pub fn progress_source_description(
        &self,
        dependency: &str,
        durable: bool,
    ) -> drasi_contracts::ComponentDescription {
        progress_source_description(&self.descriptor, dependency, durable)
    }

    /// Returns the description of a transformer whose outputs carry a new
    /// volatile producer identity on every construction.
    pub fn volatile_transformer(&self) -> drasi_contracts::ComponentDescription {
        drasi_contracts::ComponentDescription::new(drasi_contracts::ProgressPersistence::Volatile)
            .with_outputs(
                &self.descriptor,
                drasi_contracts::OutputDescription::VOLATILE,
            )
    }

    /// Returns the description of a reaction whose inputs do not key delivery
    /// on producer identity.
    pub fn unkeyed_reaction(
        &self,
        on_permanent_failure: drasi_contracts::PermanentFailurePolicy,
    ) -> drasi_contracts::ComponentDescription {
        drasi_contracts::ComponentDescription::new(drasi_contracts::ProgressPersistence::Stateless)
            .with_inputs(&self.descriptor, drasi_contracts::InputDelivery::Unkeyed)
            .with_permanent_failure(on_permanent_failure)
    }

    /// Returns the description of a delivery reaction whose inputs deliver
    /// keyed on producer identity with `guarantee`, applying `on_permanent_failure` to an operation that can
    /// never be delivered (under `skip` the reaction settles it itself; see
    /// `DeliveryFailure::skipped`).
    pub fn delivery_reaction(
        &self,
        guarantee: drasi_contracts::DeliveryGuarantee,
        on_permanent_failure: drasi_contracts::PermanentFailurePolicy,
    ) -> drasi_contracts::ComponentDescription {
        drasi_contracts::ComponentDescription::new(drasi_contracts::ProgressPersistence::Durable)
            .with_inputs(&self.descriptor, guarantee.into())
            .with_permanent_failure(on_permanent_failure)
    }
}

/// An accepted update to apply to a retained component.
///
/// Approved plugin-authored intent for a retained object. The caller must first
/// validate actual data boundaries and storage/downstream requirements; this
/// payload and the factory's metadata cannot establish them. Encoded as bounded
/// named MessagePack when passed to the management APPLY operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyUpdateRequest {
    /// Stable host operation identity, unchanged for retries of this intent.
    pub operation_id: String,
    /// The assessed update.
    pub request: UpdateRequest,
    /// The accepted plan.
    pub plan: ComponentUpdatePlan,
    /// The accepted assessment's fingerprint; re-checked before apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

/// A constructed component's metadata: its descriptor, capabilities, state
/// reads and query descriptions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceMetadata {
    /// The component's descriptor.
    pub descriptor: ComponentDescriptor,
    /// The component's capabilities.
    pub capabilities: Capabilities,
    /// Selection for configurable state outputs only. Omitted means no view.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub state_reads: std::collections::BTreeMap<PortId, StateReadMode>,
    /// Descriptions captured at construction or the last successfully validated
    /// APPLY_UPDATE. Re-inspect after update success; an earlier decoded metadata
    /// value is a snapshot and never updates itself. Reader identities stay fixed.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub queries: std::collections::BTreeMap<PortId, drasi_contracts::QueryDescription>,
}

/// How a configurable state output is read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StateReadMode {
    /// From the component's materialized state.
    Materialized,
    /// By projecting an input's state, without a materialized copy.
    Projected {
        /// The producer identity projected cuts are stamped with, if the projection
        /// emits one envelope per input.
        cut_namespace: Option<drasi_contracts::GraphProducerIdentity>,
    },
}

/// One envelope on a port, in its binary form.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope<'a> {
    /// The port.
    pub port: PortId,
    /// The binary-encoded envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub envelope: Cow<'a, [u8]>,
}
impl Envelope<'_> {
    /// Returns the wire form of an input envelope.
    ///
    /// # Errors
    ///
    /// Returns an error when the envelope cannot be encoded.
    pub fn input(input: &InputEnvelope, codec: &BinaryEnvelopeCodec) -> anyhow::Result<Self> {
        Ok(Self {
            port: input.port.clone(),
            envelope: Cow::Owned(codec.encode(&input.envelope)?),
        })
    }
    /// Returns the wire form of an output envelope.
    ///
    /// # Errors
    ///
    /// Returns an error when the envelope cannot be encoded.
    pub fn output(output: &OutputEnvelope, codec: &BinaryEnvelopeCodec) -> anyhow::Result<Self> {
        Ok(Self {
            port: output.port.clone(),
            envelope: Cow::Owned(codec.encode(&output.envelope)?),
        })
    }
    /// Decodes an input envelope, with an empty execution context.
    ///
    /// # Errors
    ///
    /// Returns an error when the envelope cannot be decoded.
    pub fn into_input(self, codec: &BinaryEnvelopeCodec) -> anyhow::Result<InputEnvelope> {
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: self.port,
            envelope: codec.decode(&self.envelope)?,
        })
    }
    /// Decodes an output envelope, with an empty execution context.
    ///
    /// # Errors
    ///
    /// Returns an error when the envelope cannot be decoded.
    pub fn into_output(self, codec: &BinaryEnvelopeCodec) -> anyhow::Result<OutputEnvelope> {
        Ok(OutputEnvelope {
            execution_context: Default::default(),
            port: self.port,
            envelope: codec.decode(&self.envelope)?,
        })
    }
}

/// The outputs of one operation.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputBatch<'a> {
    /// The output envelopes.
    #[serde(borrow)]
    pub outputs: Vec<Envelope<'a>>,
    /// Whether the component has more outputs for a continuation.
    pub pending: bool,
    /// A query's output gauges after the operation, if it reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_observation: Option<crate::output_reads::WireQueryObservation>,
}

/// A record to validate against a schema.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordValidation<'a> {
    /// The record's schema.
    pub schema: SchemaDescriptor,
    /// The record identity's namespace.
    #[serde(borrow)]
    pub namespace: Cow<'a, str>,
    /// The record identity's key.
    #[serde(borrow, with = "serde_bytes")]
    pub identity: Cow<'a, [u8]>,
    /// None is an identity-only reference; 0=full, 1=patch, 2=partial.
    pub image: Option<u32>,
    /// The schema-encoded payload.
    #[serde(borrow, with = "serde_bytes")]
    pub payload: Cow<'a, [u8]>,
}
impl RecordValidation<'_> {
    /// Returns the record's identity.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid identity.
    pub fn identity(&self) -> anyhow::Result<RecordId> {
        Ok(RecordId::try_new(
            self.namespace.as_ref(),
            bytes::Bytes::copy_from_slice(&self.identity),
        )?)
    }
}

/// A request to derive an output envelope from an input envelope.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeriveRequest<'a> {
    /// The binary-encoded input envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub input: Cow<'a, [u8]>,
    /// The binary-encoded proposed output envelope.
    #[serde(borrow, with = "serde_bytes")]
    pub output: Cow<'a, [u8]>,
}

/// Checks that an envelope matches a declared port's direction and schema.
///
/// # Errors
///
/// Returns an error for an unknown port or a direction or schema mismatch.
pub fn check_port(
    descriptor: &ComponentDescriptor,
    port: &PortId,
    envelope: &ChangeEnvelope,
    direction: drasi_contracts::PortDirection,
) -> anyhow::Result<()> {
    let declared = descriptor
        .ports()
        .iter()
        .find(|p| p.id() == port)
        .ok_or_else(|| anyhow::anyhow!("unknown component port {port}"))?;
    anyhow::ensure!(
        declared.direction() == direction && declared.schema() == envelope.changes().schema(),
        "port direction/schema mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::{GraphChangeCodec, StreamId};

    #[test]
    fn envelope_operation_uses_borrowed_binary_payload() {
        let codec = codec(&[GraphChangeCodec::schema()]).unwrap();
        let output = OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").unwrap(),
            envelope: GraphChangeCodec::encode_changes(
                &[],
                StreamId::try_new("source").unwrap(),
                1,
                None,
            )
            .unwrap(),
        };
        let packet = encode(&Envelope::output(&output, &codec).unwrap()).unwrap();
        let decoded: Envelope<'_> = decode(&packet).unwrap();
        assert!(matches!(decoded.envelope, Cow::Borrowed(_)));
        let restored = decoded.into_output(&codec).unwrap();
        assert_eq!(restored.envelope.id(), output.envelope.id());
        assert_eq!(
            restored.envelope.system().as_ref(),
            output.envelope.system().as_ref()
        );
        assert_eq!(restored.port, output.port);
        drop(packet);
        assert!(
            codec.encode(&restored.envelope).is_ok(),
            "restored data owns its storage"
        );
    }

    #[test]
    fn batches_validation_and_transaction_buffers_are_binary_and_borrowed() {
        let bytes = [0u8, 127, 128, 255];
        let request = RecordValidation {
            schema: GraphChangeCodec::schema().descriptor().clone(),
            namespace: Cow::Borrowed("record"),
            identity: Cow::Borrowed(&bytes),
            image: Some(0),
            payload: Cow::Borrowed(&bytes),
        };
        let packet = encode(&request).unwrap();
        let decoded: RecordValidation<'_> = decode(&packet).unwrap();
        assert!(matches!(decoded.identity, Cow::Borrowed(_)));
        assert!(matches!(decoded.payload, Cow::Borrowed(_)));
        assert_eq!(decoded.payload.as_ref(), &bytes);
        let request = DeriveRequest {
            input: Cow::Borrowed(&bytes),
            output: Cow::Borrowed(&bytes),
        };
        let packet = encode(&request).unwrap();
        let decoded: DeriveRequest<'_> = decode(&packet).unwrap();
        assert!(matches!(decoded.input, Cow::Borrowed(_)));
        assert!(matches!(decoded.output, Cow::Borrowed(_)));
        let packet = encode_buffer(&bytes).unwrap();
        assert_eq!(packet, [0xc4, 4, 0, 127, 128, 255]);
        assert_eq!(
            decode::<serde_bytes::ByteBuf>(&packet).unwrap().as_ref(),
            &bytes
        );
        let batch = OutputBatch {
            outputs: vec![Envelope {
                port: PortId::try_new("out").unwrap(),
                envelope: Cow::Borrowed(&bytes),
            }],
            pending: true,
            query_observation: None,
        };
        let packet = encode(&batch).unwrap();
        let decoded: OutputBatch<'_> = decode(&packet).unwrap();
        assert!(decoded.pending);
        assert!(matches!(decoded.outputs[0].envelope, Cow::Borrowed(_)));
    }

    #[test]
    fn operation_messages_reject_extra_and_impossible_values() {
        let mut bytes = encode(&true).unwrap();
        bytes.push(0xc0);
        assert!(decode::<bool>(&bytes).is_err());
        assert!(decode::<Vec<Envelope<'_>>>(&[0xdd, 255, 255, 255, 255]).is_err());
        assert!(decode::<serde_bytes::ByteBuf>(&[0xc6, 255, 255, 255, 255]).is_err());
    }
}

/// Returns the description [`DescribeRequest::progress_source_description`]
/// returns, for in-process wrappers that describe the same source without a
/// request.
pub fn progress_source_description(
    descriptor: &drasi_contracts::ComponentDescriptor,
    dependency: &str,
    durable: bool,
) -> drasi_contracts::ComponentDescription {
    use drasi_contracts::{
        ComponentDescription, DependencyRequirement, DurabilityRequirement, OutputDescription,
        ProgressPersistence,
    };
    let (progress, durability) = if durable {
        (ProgressPersistence::Durable, DurabilityRequirement::Durable)
    } else {
        (ProgressPersistence::Volatile, DurabilityRequirement::Any)
    };
    ComponentDescription::new(progress)
        .with_outputs(descriptor, OutputDescription::UNTRACKED)
        .with_dependency(dependency, DependencyRequirement { durability })
}

/// Lifecycle operation payload: the context of INITIALIZE, START, PAUSE,
/// RESUME, STOP, DISPOSE and the management APPLY operation. Encoded as
/// bounded named MessagePack. Unknown optional fields are ignored; any entry in
/// `required` that this SDK does not understand rejects the operation.
#[derive(Clone, Serialize, Deserialize)]
pub struct LifecycleRequest {
    /// The request version, [`LifecycleRequest::VERSION`].
    pub version: u32,
    /// The operation's identity, stable for retries.
    pub operation_id: String,
    /// The component the operation acts on.
    pub component_id: String,
    /// The component's construction generation.
    pub generation: u64,
    /// Milliseconds the host waits from issuing the operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    /// Optional fields the receiver must understand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    /// START and an erasing DISPOSE, only for activation-credential
    /// factories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<crate::Credentials>,
    /// START only, for sources: `Some(true)` when no consumer has a saved
    /// live position or a completed configured bootstrap, so this is the source's very
    /// first start; `Some(false)` when one does; `None` when the host does not
    /// know yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh_start: Option<bool>,
    /// START of a graph-owned bootstrap subscriber with no configured inputs and
    /// no local seed. Not a completed snapshot of an unavailable producer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unconnected_inputs: bool,
    /// START only: a bound state connection has installed this output's
    /// current view, so replacing that view must publish its difference.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub state_subscribers: bool,
    /// START only: the last sequence each output port has carried. A
    /// restarted producer numbers its outputs above these floors.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub output_sequence_floors: std::collections::BTreeMap<PortId, u64>,
    /// STOP only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_mode: Option<crate::lifecycle::StopMode>,
    /// DISPOSE only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispose: Option<DisposeRequest>,
    /// APPLY only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<ApplyUpdateRequest>,
}

impl std::fmt::Debug for LifecycleRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LifecycleRequest")
            .field("operation_id", &self.operation_id)
            .field("component_id", &self.component_id)
            .field("generation", &self.generation)
            .field(
                "credentials",
                &self.credentials.as_ref().map(|_| "<redacted>"),
            )
            .field("fresh_start", &self.fresh_start)
            .field("output_sequence_floors", &self.output_sequence_floors)
            .field("stop_mode", &self.stop_mode)
            .field("dispose", &self.dispose)
            .finish_non_exhaustive()
    }
}

/// The context of DISPOSE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisposeRequest {
    /// Why the component is retired.
    pub reason: crate::lifecycle::DisposeReason,
    /// Whether its owned state is preserved or erased.
    pub intent: crate::lifecycle::StateIntent,
    /// The attempt number, from one.
    pub attempt: u32,
}

impl LifecycleRequest {
    /// The current request version.
    pub const VERSION: u32 = 1;

    /// Returns a request of the current version with no optional fields.
    pub fn new(
        operation_id: impl Into<String>,
        component_id: impl Into<String>,
        generation: u64,
    ) -> Self {
        Self {
            version: Self::VERSION,
            operation_id: operation_id.into(),
            component_id: component_id.into(),
            generation,
            deadline_ms: None,
            required: Vec::new(),
            credentials: None,
            fresh_start: None,
            unconnected_inputs: false,
            state_subscribers: false,
            output_sequence_floors: std::collections::BTreeMap::new(),
            stop_mode: None,
            dispose: None,
            update: None,
        }
    }

    /// Returns the request with a deadline, in milliseconds from issue.
    pub fn with_deadline(mut self, deadline: Option<std::time::Duration>) -> Self {
        self.deadline_ms = deadline.map(|value| value.as_millis().min(u64::MAX as u128) as u64);
        self
    }

    /// Returns the request with a STOP mode.
    pub fn with_stop_mode(mut self, mode: crate::lifecycle::StopMode) -> Self {
        self.stop_mode = Some(mode);
        self
    }

    /// Returns the request with a DISPOSE context.
    pub fn with_dispose(
        mut self,
        reason: crate::lifecycle::DisposeReason,
        intent: crate::lifecycle::StateIntent,
        attempt: u32,
    ) -> Self {
        self.dispose = Some(DisposeRequest {
            reason,
            intent,
            attempt,
        });
        self
    }

    /// Returns the request with activation credentials.
    pub fn with_credentials(mut self, credentials: crate::Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// Returns the request with a source's fresh-start flag.
    pub fn with_fresh_start(mut self, fresh_start: Option<bool>) -> Self {
        self.fresh_start = fresh_start;
        self
    }

    /// Returns the request with the output sequence floors.
    pub fn with_output_sequence_floors(
        mut self,
        floors: std::collections::BTreeMap<PortId, u64>,
    ) -> Self {
        self.output_sequence_floors = floors;
        self
    }

    /// Returns the request with an APPLY update.
    pub fn with_update(mut self, update: ApplyUpdateRequest) -> Self {
        self.update = Some(update);
        self
    }

    /// Returns the operation scope, with the deadline measured from now.
    pub fn scope(
        &self,
        cancellation: crate::lifecycle::CancellationToken,
    ) -> crate::lifecycle::OperationScope {
        crate::lifecycle::OperationScope::new(
            self.operation_id.as_str(),
            self.component_id.as_str(),
            self.generation,
            self.deadline_ms
                .map(|ms| tokio::time::Instant::now() + std::time::Duration::from_millis(ms)),
            cancellation,
        )
    }
}
