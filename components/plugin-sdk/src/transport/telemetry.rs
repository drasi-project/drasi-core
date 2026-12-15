// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Negotiated context capsules. Event bytes and all base wire records are unchanged.

use crate::{abi, wire, wire::CreateRequest, FactoryMetadata};
use drasi_contracts::{
    telemetry::{ExecutionContext, ExecutionScope, TelemetryScope},
    ComponentSemanticKind,
};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

const CREATION_PREFIX: &[u8] = b"DTC1";
/// The most bytes the execution-context frame adds to a payload.
pub const CONTEXT_FRAME_OVERHEAD: usize = crate::telemetry::MAX_EXECUTION_CONTEXT_BYTES + 128;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Creation {
    execution_context: ByteBuf,
    semantic_kind: Option<ComponentSemanticKind>,
    request: ByteBuf,
}

/// Wraps a creation request with the current execution context and the
/// component's semantic kind.
///
/// # Errors
///
/// Returns an error when the context cannot be encoded or the frame exceeds
/// [`abi::MAX_MESSAGE_BYTES`].
pub fn encode_creation(request: &[u8]) -> anyhow::Result<Vec<u8>> {
    let component = ExecutionScope::current_component();
    let frame = Creation {
        execution_context: ExecutionContext::current()
            .without_handled_branch()
            .encode()?
            .into(),
        semantic_kind: component.and_then(|component| component.identity.semantic_kind()),
        request: request.to_vec().into(),
    };
    let mut bytes = CREATION_PREFIX.to_vec();
    bytes.extend(wire::encode(&frame)?);
    anyhow::ensure!(
        bytes.len() <= abi::MAX_MESSAGE_BYTES,
        "contextual creation exceeds frame limit"
    );
    Ok(bytes)
}

pub(crate) fn decode_creation(
    bytes: &[u8],
    factory: &FactoryMetadata,
) -> anyhow::Result<(CreateRequest, ExecutionScope, bool)> {
    let creation: Option<Creation> = bytes
        .strip_prefix(CREATION_PREFIX)
        .map(wire::decode)
        .transpose()?;
    let request = crate::providers::activation_credentials::decode_create_request(
        creation
            .as_ref()
            .map_or(bytes, |frame| frame.request.as_ref()),
    )?;
    let context = creation
        .as_ref()
        .map(|frame| ExecutionContext::decode(&frame.execution_context))
        .transpose()?
        .unwrap_or_default();
    let binding = ExecutionScope::current_plugin_telemetry();
    let mut scope = ExecutionScope::new(context)
        .with_plugin_telemetry(binding.clone())
        .with_disabled_plugin_metrics(binding.is_none());
    if let Some(binding) = &binding {
        let config = binding.config();
        // A transaction constructs its steps under its own binding; steps are not
        // graph nodes, so their telemetry is attributed to the owning transaction.
        anyhow::ensure!(
            (config.scope.component_id() == Some(&request.id)
                || factory.capabilities.transactional)
                && config.scope.role() == Some(factory.role),
            "telemetry binding does not match the constructed component"
        );
        if let Some(request_scope) = &request.scope {
            anyhow::ensure!(
                request_scope.instance_id == config.scope.instance_id()
                    && request_scope.graph_id == config.scope.graph_id()
                    && request_scope.generation == config.generation,
                "telemetry binding does not match construction scope"
            );
        }
        scope = scope.with_component(config.scope.clone(), config.generation);
    } else if let Some(binding) = &request.scope {
        let descriptor = factory.descriptor(request.id.clone())?;
        scope = scope.with_component(
            TelemetryScope::graph(binding.instance_id.as_str(), binding.graph_id.as_str())?
                .component(
                    request.id.clone(),
                    factory.role,
                    creation
                        .as_ref()
                        .and_then(|frame| frame.semantic_kind)
                        .unwrap_or_else(|| {
                            ComponentSemanticKind::for_component(factory.role, &descriptor)
                        }),
                ),
            binding.generation,
        );
    }
    if binding.is_some() {
        scope = scope.with_adapter(Some(std::sync::Arc::new(
            crate::telemetry::capture::PluginContextAdapter,
        )));
    } else {
        #[cfg(feature = "otel-context")]
        {
            scope = scope.with_adapter(Some(std::sync::Arc::new(
                crate::telemetry::OpenTelemetryContextAdapter,
            )));
        }
    }
    Ok((request, scope, creation.is_some()))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    operation: Option<ByteBuf>,
    input_count: usize,
    inputs: Vec<ContextEntry>,
    payload: ByteBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    version: u32,
    output_count: usize,
    outputs: Vec<ContextEntry>,
    payload: ByteBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextEntry {
    index: usize,
    context: ByteBuf,
}

/// The execution contexts of one operation and its inputs.
#[derive(Debug)]
pub struct OperationContexts {
    /// The operation's context.
    pub operation: ExecutionContext,
    /// One context per input, in input order.
    pub inputs: Vec<ExecutionContext>,
}

impl OperationContexts {
    /// Checks that there is one context per input.
    ///
    /// # Errors
    ///
    /// Returns an error unless there are exactly `total` input contexts.
    pub fn require_inputs(&self, total: usize) -> anyhow::Result<()> {
        anyhow::ensure!(self.inputs.len() == total, "input context count mismatch");
        Ok(())
    }

    /// Returns the context of input `index` of `total`.
    ///
    /// # Errors
    ///
    /// Returns an error when the count is not `total` or `index` is out of range.
    pub fn input(&self, index: usize, total: usize) -> anyhow::Result<ExecutionContext> {
        self.require_inputs(total)?;
        self.inputs
            .get(index)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("input context index out of range"))
    }

    /// Checks that there are no input contexts.
    ///
    /// # Errors
    ///
    /// Returns an error when there are input contexts.
    pub fn require_empty_inputs(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.inputs.is_empty(), "unexpected input contexts");
        Ok(())
    }
}

/// A request with its execution contexts removed.
pub struct DecodedRequest {
    /// The operation's and inputs' contexts.
    pub contexts: OperationContexts,
    /// The request payload.
    pub payload: Vec<u8>,
}

/// A reply with its execution contexts removed.
pub struct DecodedReply {
    /// One context per output.
    pub outputs: Vec<ExecutionContext>,
    /// The reply payload.
    pub payload: Vec<u8>,
}

fn encode_contexts(contexts: &[ExecutionContext]) -> anyhow::Result<Vec<ContextEntry>> {
    anyhow::ensure!(
        contexts.len() <= abi::telemetry::MAX_CONTEXTS,
        "too many execution contexts"
    );
    contexts
        .iter()
        .enumerate()
        .filter(|(_, context)| !context.is_empty())
        .map(|(index, context)| {
            Ok(ContextEntry {
                index,
                context: context.encode()?.into(),
            })
        })
        .collect()
}

fn decode_contexts(
    count: usize,
    contexts: Vec<ContextEntry>,
) -> anyhow::Result<Vec<ExecutionContext>> {
    anyhow::ensure!(
        count <= abi::telemetry::MAX_CONTEXTS && contexts.len() <= count,
        "too many execution contexts"
    );
    let mut result = vec![ExecutionContext::default(); count];
    let mut previous = None;
    for entry in contexts {
        anyhow::ensure!(
            entry.index < count && previous.is_none_or(|index| entry.index > index),
            "context indices must be unique, ordered and in range"
        );
        let context = ExecutionContext::decode(&entry.context)?;
        anyhow::ensure!(!context.is_empty(), "redundant empty context entry");
        result[entry.index] = context;
        previous = Some(entry.index);
    }
    Ok(result)
}

/// Wraps a request payload with the operation's and inputs' contexts.
///
/// # Errors
///
/// Returns an error when a context cannot be encoded or there are too many.
pub fn encode_request(
    operation: &ExecutionContext,
    inputs: &[ExecutionContext],
    payload: &[u8],
) -> anyhow::Result<Vec<u8>> {
    wire::encode(&Request {
        version: abi::telemetry::VERSION,
        operation: (!operation.is_empty())
            .then(|| operation.encode().map(ByteBuf::from))
            .transpose()?,
        input_count: inputs.len(),
        inputs: encode_contexts(inputs)?,
        payload: payload.to_vec().into(),
    })
}

/// Decodes a request written by [`encode_request`].
///
/// # Errors
///
/// Returns an error for malformed bytes or an unsupported frame version.
pub fn decode_request(bytes: &[u8]) -> anyhow::Result<DecodedRequest> {
    let request: Request = wire::decode(bytes)?;
    anyhow::ensure!(
        request.version == abi::telemetry::VERSION,
        "unsupported context request version"
    );
    Ok(DecodedRequest {
        contexts: OperationContexts {
            operation: request
                .operation
                .as_ref()
                .map(|bytes| ExecutionContext::decode(bytes))
                .transpose()?
                .unwrap_or_default(),
            inputs: decode_contexts(request.input_count, request.inputs)?,
        },
        payload: request.payload.into_vec(),
    })
}

/// Wraps a reply payload with its outputs' contexts. Without negotiated
/// context transport (`contextual` is `false`) the payload is returned
/// unchanged.
///
/// # Errors
///
/// Returns an error when a context cannot be encoded, or when context
/// transport was not negotiated and an output carries a context.
pub fn encode_reply(
    payload: Vec<u8>,
    outputs: &[ExecutionContext],
    contextual: bool,
) -> anyhow::Result<Vec<u8>> {
    if let Some(transport) = ExecutionScope::current_timing_transport() {
        return super::timing::encode_reply(payload, outputs, transport.as_ref());
    }
    if !contextual {
        anyhow::ensure!(
            outputs.iter().all(ExecutionContext::is_empty),
            "execution context transport was not negotiated"
        );
        return Ok(payload);
    }
    wire::encode(&Reply {
        version: abi::telemetry::VERSION,
        output_count: outputs.len(),
        outputs: encode_contexts(outputs)?,
        payload: payload.into(),
    })
}

/// Decodes a reply written by [`encode_reply`].
///
/// # Errors
///
/// Returns an error for malformed bytes or an unsupported frame version.
pub fn decode_reply(bytes: &[u8]) -> anyhow::Result<DecodedReply> {
    let reply: Reply = wire::decode(bytes)?;
    anyhow::ensure!(
        reply.version == abi::telemetry::VERSION,
        "unsupported context reply version"
    );
    Ok(DecodedReply {
        outputs: decode_contexts(reply.output_count, reply.outputs)?,
        payload: reply.payload.into_vec(),
    })
}

pub(crate) fn input_context(
    contexts: Option<&OperationContexts>,
    index: usize,
    total: usize,
) -> anyhow::Result<ExecutionContext> {
    contexts
        .map(|contexts| contexts.input(index, total))
        .transpose()
        .map(|context| context.unwrap_or_default())
}

pub(crate) fn export_operation(
    future: impl std::future::Future<Output = Result<Vec<u8>, super::Failure>> + Send + 'static,
    runtime: Option<std::sync::Arc<tokio::runtime::Runtime>>,
    damaged: std::sync::Arc<super::PanicState>,
    cleanup: bool,
    scope: Option<ExecutionScope>,
) -> abi::OperationHandle {
    let scope = scope
        .or_else(|| ExecutionScope::current_plugin_telemetry().map(|_| ExecutionScope::capture()));
    match scope {
        Some(scope) => super::export_timing_operation(
            scope.scope(future),
            runtime,
            damaged,
            cleanup,
            ExecutionScope::current_timing_transport(),
        ),
        None => super::export_component_operation(future, runtime, damaged, cleanup),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::*;
    use drasi_contracts::ImplementationIdentity;
    use std::sync::Arc;

    fn context(id: u8) -> ExecutionContext {
        ExecutionContext::new(TraceContext::new([id; 16], [id; 8], 0, None).unwrap())
    }

    #[test]
    fn operation_and_input_contexts_are_distinct_and_event_payload_is_unchanged() {
        let payload = vec![0, 0xff, 1, 2];
        let inputs = [context(2), ExecutionContext::default()];
        let request =
            decode_request(&encode_request(&context(1), &inputs, &payload).unwrap()).unwrap();
        assert_eq!(request.payload, payload);
        assert_eq!(request.contexts.operation, context(1));
        assert_eq!(request.contexts.input(0, 2).unwrap(), context(2));
        assert!(request.contexts.input(1, 2).unwrap().is_empty());
        assert!(request.contexts.input(0, 1).is_err());
        let reply = decode_reply(&encode_reply(payload.clone(), &inputs, true).unwrap()).unwrap();
        assert_eq!(reply.payload, payload);
        assert_eq!(reply.outputs, inputs);
        assert!(encode_reply(payload.clone(), &[context(1)], false).is_err());
        assert_eq!(
            encode_reply(payload.clone(), &[ExecutionContext::default()], false).unwrap(),
            payload
        );
    }

    #[test]
    fn malformed_and_oversized_context_capsules_are_rejected() {
        let frame = Request {
            version: 2,
            operation: None,
            input_count: 0,
            inputs: Vec::new(),
            payload: Vec::new().into(),
        };
        assert!(decode_request(&wire::encode(&frame).unwrap()).is_err());
        let frame = Request {
            version: 1,
            operation: Some(vec![0; crate::telemetry::MAX_EXECUTION_CONTEXT_BYTES + 1].into()),
            input_count: 0,
            inputs: Vec::new(),
            payload: Vec::new().into(),
        };
        assert!(decode_request(&wire::encode(&frame).unwrap()).is_err());
        assert!(encode_request(
            &ExecutionContext::default(),
            &vec![ExecutionContext::default(); abi::telemetry::MAX_CONTEXTS + 1],
            &[]
        )
        .is_err());
        for indices in [vec![0, 0], vec![1, 0], vec![2]] {
            let frame = Request {
                version: 1,
                operation: None,
                input_count: 2,
                inputs: indices
                    .into_iter()
                    .map(|index| ContextEntry {
                        index,
                        context: context(1).encode().unwrap().into(),
                    })
                    .collect(),
                payload: Vec::new().into(),
            };
            assert!(decode_request(&wire::encode(&frame).unwrap()).is_err());
        }
    }

    #[test]
    fn frozen_base_envelope_wire_matches_its_pre_context_bytes() {
        let frame = wire::Envelope {
            port: drasi_contracts::PortId::try_new("in").unwrap(),
            envelope: std::borrow::Cow::Borrowed(&[1, 2, 3]),
        };
        assert_eq!(
            wire::encode(&frame).unwrap(),
            [
                0x82, 0xa4, b'p', b'o', b'r', b't', 0xa2, b'i', b'n', 0xa8, b'e', b'n', b'v', b'e',
                b'l', b'o', b'p', b'e', 0xc4, 3, 1, 2, 3,
            ]
        );
    }

    #[test]
    fn sparse_context_framing_fits_the_declared_message_budget() {
        let state = format!("a={},b={}", "x".repeat(256), "y".repeat(251));
        let maximum = ExecutionContext::new(
            TraceContext::new([255; 16], [255; 8], 255, Some(state.into())).unwrap(),
        );
        for count in [0, 1, 16, 1024] {
            for traced in [false, true] {
                let contexts = (0..count)
                    .map(|index| {
                        if traced && index % 2 == 0 {
                            maximum.clone()
                        } else {
                            ExecutionContext::default()
                        }
                    })
                    .collect::<Vec<_>>();
                let payload = vec![0x80; 65_536];
                let encoded = encode_request(&maximum, &contexts, &payload).unwrap();
                let budget = payload.len()
                    + CONTEXT_FRAME_OVERHEAD
                    + contexts
                        .iter()
                        .map(ExecutionContext::transport_size)
                        .sum::<usize>();
                assert!(encoded.len() <= budget, "{} > {budget}", encoded.len());
                assert_eq!(decode_request(&encoded).unwrap().contexts.inputs, contexts);
            }
        }
    }

    #[derive(Debug)]
    struct Binding {
        config: PluginTelemetryConfig,
        diagnostics: TelemetryDiagnostics,
    }
    impl PluginTelemetryBackend for Binding {
        fn config(&self) -> &PluginTelemetryConfig {
            &self.config
        }
        fn diagnostics(&self) -> &TelemetryDiagnostics {
            &self.diagnostics
        }
        fn for_plugin(&self, _: &str) -> crate::telemetry::Result<PluginTelemetry> {
            Err(TelemetryError::Unsupported("test rebind"))
        }
        fn register_metric(
            &self,
            _: &PluginMetricRegistration,
        ) -> crate::telemetry::Result<RegisteredMetric> {
            Err(TelemetryError::Unsupported("test metrics"))
        }
        fn register_metric_handle(
            &self,
            _: &PluginMetricRegistration,
        ) -> crate::telemetry::Result<Option<PluginMetricHandle>> {
            Err(TelemetryError::Unsupported("test handles"))
        }
        fn update_metric(&self, _: PluginMetricUpdate) -> crate::telemetry::Result<()> {
            Err(TelemetryError::Unsupported("test updates"))
        }
        fn has_span_collector(&self) -> bool {
            false
        }
        fn submit_encoded_span(&self, _: &[u8]) -> TelemetrySubmission {
            TelemetrySubmission::Invalid
        }
        fn submit_span(&self, _: &CompletedSpan) -> TelemetrySubmission {
            TelemetrySubmission::Invalid
        }
        fn submit_log(&self, _: &TelemetryLogRecord) -> TelemetrySubmission {
            TelemetrySubmission::Invalid
        }
        fn sample_root(&self, _: &RootSpanRequest) -> crate::telemetry::Result<RootSpanDecision> {
            Err(TelemetryError::Unsupported("test sampling"))
        }
    }

    #[test]
    fn transactional_steps_construct_under_their_owning_transaction_binding() {
        use drasi_contracts::{ComponentId, ComponentRole};
        let owner = ComponentId::try_new("00000000-0000-0000-0000-000000000006").unwrap();
        let step = ComponentId::try_new("00000000-0000-0000-0000-000000000003").unwrap();
        let owner_scope = TelemetryScope::graph("instance", "graph")
            .unwrap()
            .component(
                owner.clone(),
                ComponentRole::ContinuousModel,
                ComponentSemanticKind::ContinuousModel,
            );
        let binding = PluginTelemetry::new(Arc::new(Binding {
            config: PluginTelemetryConfig {
                scope: owner_scope.clone(),
                generation: 1,
                plugin_kind: "test".into(),
                tracing: false,
                metrics: false,
                plugin_metrics_required: false,
                plugin_query_observations_required: false,
                trace_directives: "off".into(),
                log_directives: "off".into(),
                metric_exclusions: vec![],
                sampling: PluginRootSampling::Always,
                limits: Default::default(),
            },
            diagnostics: Default::default(),
        }));
        let mut factory = crate::FactoryMetadata {
            implementation: ImplementationIdentity::try_new("test.continuous-model/step", "1")
                .unwrap(),
            role: ComponentRole::ContinuousModel,
            configuration_version: 1,
            configuration: Default::default(),
            ports: vec![],
            completion: None,
            capabilities: Default::default(),
            kind_capabilities: Default::default(),
            fingerprint_version: 1,
        };
        let create = |factory: &crate::FactoryMetadata| {
            let request = CreateRequest {
                id: step.clone(),
                implementation: factory.implementation.clone(),
                configuration_version: 1,
                configuration: serde_json::Value::Null,
                scope: None,
                inputs: vec![],
                activation_credentials_bound: false,
                update_directive: None,
            };
            let bytes = wire::encode_create_request(&request).unwrap();
            ExecutionScope::new(ExecutionContext::default())
                .with_plugin_telemetry(Some(binding.clone()))
                .in_scope(|| decode_creation(&bytes, factory))
        };
        let error = create(&factory).expect_err("a foreign component binding");
        assert!(error
            .to_string()
            .contains("does not match the constructed component"));
        factory.capabilities.transactional = true;
        let (request, scope, _) = create(&factory).unwrap();
        assert_eq!(request.id, step);
        let attributed = scope.in_scope(ExecutionScope::current_component).unwrap();
        assert_eq!(attributed.identity, owner_scope);
    }
}
