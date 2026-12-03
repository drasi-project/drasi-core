// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Replies and pending operations of plugin calls.

use super::*;

pub(super) enum ReplyPayload {
    Base(ReceivedBytes),
    Contextual(Vec<u8>),
}

pub(in crate::plugins) struct PluginReply {
    pub(super) payload: ReplyPayload,
    pub(super) contexts: Option<Vec<ExecutionContext>>,
    pub(super) timing_unavailable: bool,
}

impl std::fmt::Debug for PluginReply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PluginReply")
            .field("payload_bytes", &self.len())
            .field("contexts", &self.contexts.as_ref().map(Vec::len))
            .finish()
    }
}

impl PluginReply {
    pub(super) fn decode(
        bytes: ReceivedBytes,
        contextual: bool,
        timing: Option<&crate::plugins::telemetry::timing::HostBridge>,
        timing_gap: bool,
    ) -> std::result::Result<Self, Failure> {
        if contextual {
            let decoded = match timing {
                Some(timing) => {
                    drasi_plugin_sdk::__host::timing_transport::decode_reply(&bytes, timing)
                }
                None => telemetry_transport::decode_reply(&bytes),
            }
            .map_err(|error| Failure::protocol(error.to_string()))?;
            let outputs = decoded
                .outputs
                .into_iter()
                .map(|context| {
                    if (timing_gap || timing.is_some()) && context.handled_branch().is_none() {
                        context.with_handled_branch(
                            drasi_lib::observability::HandledBranchContext::Unavailable(
                                drasi_lib::observability::HandledBranchUnavailable::Unsupported,
                            ),
                        )
                    } else {
                        context
                    }
                })
                .collect();
            Ok(Self {
                payload: ReplyPayload::Contextual(decoded.payload),
                contexts: Some(outputs),
                timing_unavailable: false,
            })
        } else {
            Ok(Self {
                payload: ReplyPayload::Base(bytes),
                contexts: None,
                timing_unavailable: timing_gap,
            })
        }
    }

    pub(super) fn check_contexts(&self, count: usize) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.contexts
                .as_ref()
                .is_none_or(|contexts| contexts.len() == count),
            "output context count mismatch"
        );
        Ok(())
    }

    pub(super) fn context(&self, index: usize, count: usize) -> anyhow::Result<ExecutionContext> {
        self.check_contexts(count)?;
        match &self.contexts {
            Some(contexts) => contexts
                .get(index)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("output context index out of range")),
            None => Ok(if self.timing_unavailable {
                ExecutionContext::default().with_handled_branch(
                    drasi_lib::observability::HandledBranchContext::Unavailable(
                        drasi_lib::observability::HandledBranchUnavailable::Unsupported,
                    ),
                )
            } else {
                ExecutionContext::default()
            }),
        }
    }
}

impl Deref for PluginReply {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match &self.payload {
            ReplyPayload::Base(bytes) => bytes,
            ReplyPayload::Contextual(bytes) => bytes,
        }
    }
}

pub(in crate::plugins) struct PluginOperation {
    pub(super) operation: OperationFuture,
    pub(super) contextual: bool,
    pub(super) timing: Option<Arc<crate::plugins::telemetry::timing::HostBridge>>,
    pub(super) timing_gap: bool,
}

impl Future for PluginOperation {
    type Output = std::result::Result<PluginReply, Failure>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let contextual = self.contextual;
        let timing = self.timing.clone();
        let gap = self.timing_gap;
        Pin::new(&mut self.operation).poll(cx).map(|result| {
            result.and_then(|bytes| PluginReply::decode(bytes, contextual, timing.as_deref(), gap))
        })
    }
}
