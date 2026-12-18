// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host-owned index sessions for opted-in continuous models.

use anyhow::Context;
use drasi_contracts::sync::MutexExt;
use drasi_core_types::{CheckpointKey, ComponentId, OutputPartition};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashMap,
    ffi::c_void,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

use drasi_core::{
    evaluation::functions::aggregation::ValueAccumulator,
    graph::{IndexBundle, QueryExecutionError, StateStore, Transaction},
    interface::{
        ElementStream, IndexError, IndexJoin, OutboxPageLimits, PushType, ResultKey, ResultOwner,
        RowMutation,
    },
    models::{Element, ElementReference, ElementTimestamp, TimestampBound, TimestampRange},
};
use drasi_plugin_abi::{self as abi, processing::*};
use drasi_plugin_sdk::{
    __host::processing::{index_error_from_failure, index_error_to_failure, AtomicStateInfo},
    __host::transport::{self, checked_table, take_status, Failure, OperationFuture},
    wire,
};
use futures::StreamExt;
use ordered_float::OrderedFloat;
use tokio::{runtime::Handle, sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use super::proxy::transaction::{RequestHandler, RequestScope};

mod binding;
mod bootstrap_state;
mod index_requests;
mod output;
mod progress;
mod publication;
pub(super) use progress::Call as ProcessingCall;
mod reset;
mod scheduling;
mod work;

use index_requests::*;
use publication::*;
use work::*;

const MAX_OPERATIONS: usize = 16;
type Opening = Pin<Box<dyn Future<Output = Result<IndexBundle, IndexError>> + Send>>;

struct CleanupAttempt {
    component: ComponentId,
    finished: bool,
}
impl CleanupAttempt {
    /// Read by `Drop`, which reports an interrupted cleanup.
    fn finish(&mut self) {
        self.finished = true;
    }
}
impl Drop for CleanupAttempt {
    fn drop(&mut self) {
        if !self.finished {
            log::error!(
                "processing cleanup for {} was interrupted before completion",
                self.component
            );
        }
    }
}

/// A provider owned by the graph, never a provider or storage pointer supplied
/// by the plugin library.
pub struct PluginProcessingResource {
    provider: Arc<dyn StateStore>,
    publication: drasi_lib::graph::QueryPublicationMode,
    scheduling_clock: Option<Arc<dyn drasi_contracts::PhysicalClock>>,
}

impl PluginProcessingResource {
    pub fn new(provider: Arc<dyn StateStore>) -> Self {
        Self {
            provider,
            publication: drasi_lib::graph::QueryPublicationMode::Atomic,
            scheduling_clock: None,
        }
    }

    pub fn with_publication(mut self, publication: drasi_lib::graph::QueryPublicationMode) -> Self {
        self.publication = publication;
        self
    }

    pub fn provider(&self) -> &Arc<dyn StateStore> {
        &self.provider
    }

    pub fn publication(&self) -> drasi_lib::graph::QueryPublicationMode {
        self.publication
    }

    /// Supply the physical clock for negotiated non-query scheduled processing.
    /// It does not change logical input timestamps or a test control's
    /// binding (`drasi_lib::test_support::ContinuousModelTestControl`).
    pub fn with_scheduling_clock(mut self, clock: Arc<dyn drasi_contracts::PhysicalClock>) -> Self {
        self.scheduling_clock = Some(clock);
        self
    }

    pub(super) fn scheduling_clock(&self) -> Option<Arc<dyn drasi_contracts::PhysicalClock>> {
        self.scheduling_clock.clone()
    }
}

struct Live {
    owner: Option<Arc<Transaction>>,
    active: bool,
    prepared: bool,
    cancel: CancellationToken,
    runtime: Option<Handle>,
    outstanding: usize,
    quiesced: bool,
}
struct State {
    component: ComponentId,
    progress: Option<Arc<progress::Progress>>,
    output: Option<Arc<output::Output>>,
    scheduling: Option<Arc<scheduling::Scheduling>>,
    live: Mutex<Live>,
    settled: Notify,
}

impl State {
    fn checkpoint_store(
        &self,
        resources: &IndexBundle,
    ) -> anyhow::Result<Arc<dyn drasi_core::interface::CheckpointStore>> {
        match &self.progress {
            Some(progress) => progress.checkpoint_store(resources),
            None => resources
                .checkpoint_store()
                .cloned()
                .context("missing processing checkpoint store"),
        }
    }

    fn progress_call(&self) -> anyhow::Result<Option<progress::Call>> {
        self.progress
            .as_ref()
            .map(|progress| {
                let call = progress.call()?;
                Ok(match &self.output {
                    Some(output) => call.with_failure(output.failure.clone()),
                    None => call,
                })
            })
            .transpose()
    }
}

pub(super) struct ProcessingBinding {
    state: Arc<State>,
    provider: Arc<dyn StateStore>,
    graph: String,
    component: ComponentId,
    opening: Mutex<Option<Opening>>,
    runtime: Option<Handle>,
    volatile_processing: bool,
    non_atomic_publication: bool,
    replacement: bool,
    /// A start failed after its cleanup reset the progress view, which stays
    /// fenced until the next start or stop.
    failed_start: bool,
}
