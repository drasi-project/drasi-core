// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Addressed endpoints of a component's bootstrap relationships.
//!
//! Bootstrap edges are ordinary graph edges with their own pipes, but the graph
//! does not fan them out or feed them through the data runner. Instead it binds
//! each component's bootstrap pipe ends here: a subscriber reads the reply pipe of
//! one producer, and a producer sends a session reply only on the pipe to the
//! subscriber that requested it.

use anyhow::Context as _;
use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use crate::graph::{
    bootstrap::window::Window, ChangeEnvelope, ComponentId, EnvelopeReceiver, EnvelopeSender,
    OutputEndpoint, PortId,
};
use tokio::sync::watch;

/// The producer side of one bootstrap edge, as seen by its subscriber.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BootstrapInputEdge {
    /// The producer's bootstrap output.
    pub producer: OutputEndpoint,
    /// This component's bootstrap input port.
    pub input_port: PortId,
    /// The producer is a dedicated bootstrap provider rather than one of this
    /// component's data inputs. Its snapshot is not attributed to an input.
    pub local: bool,
}

/// The subscriber side of one bootstrap edge, as seen by its producer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BootstrapOutputEdge {
    /// This component's bootstrap output port.
    pub output_port: PortId,
    pub subscriber: ComponentId,
    pub input_port: PortId,
}

#[derive(Clone, Copy)]
struct ReadProgress {
    session: crate::graph::BootstrapSessionId,
    committed_intent: u64,
}

pub(in crate::graph) struct BindingReceiver {
    receiver: tokio::sync::Mutex<Box<dyn EnvelopeReceiver>>,
    current: watch::Sender<Option<ReadProgress>>,
}
pub(in crate::graph) type SharedReceiver = Arc<BindingReceiver>;

impl BindingReceiver {
    pub(in crate::graph) fn release(&self, session: crate::graph::BootstrapSessionId) {
        self.current
            .send_if_modified(|current| current.take_if(|read| read.session == session).is_some());
    }

    pub(in crate::graph) fn confirm_intent(
        &self,
        session: crate::graph::BootstrapSessionId,
        sequence: u64,
    ) -> anyhow::Result<()> {
        let confirmed = self.current.send_if_modified(|current| {
            if let Some(read) = current
                .as_mut()
                .filter(|read| read.session == session && read.committed_intent < sequence)
            {
                read.committed_intent = sequence;
                true
            } else {
                false
            }
        });
        anyhow::ensure!(
            confirmed,
            "bootstrap intent is stale or already acknowledged"
        );
        Ok(())
    }
}

/// Kept by both ends of the addressed read. A slow read must notice its
/// owner disappearing even if it never yields another row or pipe permit.
#[derive(Clone)]
pub(in crate::graph) struct ReadLifetime {
    session: crate::graph::BootstrapSessionId,
    current: watch::Receiver<Option<ReadProgress>>,
}

impl ReadLifetime {
    pub(in crate::graph) async fn ended(mut self) {
        let _ = self
            .current
            .wait_for(|read| read.is_none_or(|read| read.session != self.session))
            .await;
    }

    pub(in crate::graph) async fn intent_committed(mut self, sequence: u64) -> anyhow::Result<()> {
        let read = *self
            .current
            .wait_for(|read| {
                read.is_none_or(|read| {
                    read.session != self.session || read.committed_intent >= sequence
                })
            })
            .await?;
        anyhow::ensure!(
            read.is_some_and(
                |read| read.session == self.session && read.committed_intent == sequence
            ),
            "bootstrap reader retired before acknowledging provider intent"
        );
        Ok(())
    }
}

struct BoundInput {
    index: usize,
    binding: SharedReceiver,
}

impl Drop for BoundInput {
    fn drop(&mut self) {
        self.binding.current.send_replace(None);
    }
}

struct BoundOutput {
    index: usize,
    sender: Arc<dyn EnvelopeSender>,
    reader: Option<crate::graph::CurrentStateOptions>,
    current: watch::Receiver<Option<ReadProgress>>,
    served: Option<crate::graph::BootstrapSessionId>,
    /// The subscriber is rebuilt and takes a new starting state, or keeps
    /// nothing durable and has not read one from this output since it was
    /// built: until it reads one, it holds nothing of this output that a
    /// reset strands.
    awaiting: bool,
    /// The subscriber keeps nothing durable: rebuilding it gives it the
    /// new starting state.
    rebuildable: bool,
}

pub(in crate::graph) enum StateDelivery {
    Duplicate,
    Open {
        sender: Arc<dyn EnvelopeSender>,
        options: crate::graph::CurrentStateOptions,
        lifetime: ReadLifetime,
    },
}

#[derive(Default)]
struct Table {
    inputs: BTreeMap<BootstrapInputEdge, BoundInput>,
    outputs: BTreeMap<BootstrapOutputEdge, BoundOutput>,
    windows: BTreeMap<usize, std::sync::Weak<Window>>,
    /// The output cuts of the state reads this component completed since
    /// they were last taken.
    cuts: Vec<crate::graph::OutputCursor>,
    /// Whether the component's input connections kept everything sent
    /// through its last stop, so they hold everything it has not read.
    inputs_kept: bool,
    /// The producers this constructed component has begun reading a
    /// starting state from.
    read: std::collections::BTreeSet<crate::graph::ComponentId>,
    /// The readers a refused reset of this component's outputs waits to
    /// see rebuilt.
    rebuilds: std::collections::BTreeSet<crate::graph::ComponentId>,
}

/// Cloneable view of one component's currently bound bootstrap edges.
#[derive(Clone)]
pub struct BootstrapPorts {
    table: Arc<Mutex<Table>>,
    window_changes: watch::Sender<()>,
}

impl Default for BootstrapPorts {
    fn default() -> Self {
        Self {
            table: Default::default(),
            window_changes: watch::channel(()).0,
        }
    }
}

impl std::fmt::Debug for BootstrapPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (inputs, outputs) = (self.inputs(), self.outputs());
        f.debug_struct("BootstrapPorts")
            .field("inputs", &inputs)
            .field("outputs", &outputs)
            .finish()
    }
}

impl BootstrapPorts {
    pub(in crate::graph) fn window_for(
        &self,
        index: usize,
        limits: crate::graph::BootstrapWindowLimits,
        control: Arc<dyn crate::graph::PipeControl>,
    ) -> Arc<Window> {
        let window = Window::new(index, limits, self.window_changes.clone(), control);
        self.table().windows.insert(index, Arc::downgrade(&window));
        window
    }

    pub(in crate::graph) fn arm_windows(&self) {
        for window in self
            .table()
            .windows
            .values()
            .filter_map(std::sync::Weak::upgrade)
        {
            window.arm();
        }
    }

    pub(in crate::graph) fn check_windows(&self) -> anyhow::Result<()> {
        for window in self
            .table()
            .windows
            .values()
            .filter_map(std::sync::Weak::upgrade)
        {
            window.check()?;
        }
        Ok(())
    }

    /// Records the cut of a completed read of a producer's current state.
    pub(in crate::graph) fn note_cut(&self, cut: crate::graph::OutputCursor) {
        self.table().cuts.push(cut);
    }

    /// The cuts recorded since the last call.
    pub(in crate::graph) fn take_cuts(&self) -> Vec<crate::graph::OutputCursor> {
        std::mem::take(&mut self.table().cuts)
    }

    /// Records, as the component starts, whether its input connections kept
    /// everything sent through its last stop.
    pub(in crate::graph) fn set_inputs_kept(&self, kept: bool) {
        self.table().inputs_kept = kept;
    }

    /// Whether the component's input connections kept everything sent
    /// through its last stop.
    pub(in crate::graph) fn inputs_kept(&self) -> bool {
        self.table().inputs_kept
    }

    /// Whether this constructed component has begun reading a starting state
    /// from `producer`.
    pub(in crate::graph) fn has_read_from(&self, producer: &crate::graph::ComponentId) -> bool {
        self.table().read.contains(producer)
    }

    /// The producers this constructed component has begun reading a
    /// starting state from.
    pub(in crate::graph) fn read_producers(
        &self,
    ) -> std::collections::BTreeSet<crate::graph::ComponentId> {
        self.table().read.clone()
    }

    fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        self.table.lock_recover()
    }

    /// Bound bootstrap inputs, ordered by producer endpoint.
    pub fn inputs(&self) -> Vec<BootstrapInputEdge> {
        self.table().inputs.keys().cloned().collect()
    }

    /// Bound bootstrap outputs, ordered by output port then subscriber.
    pub fn outputs(&self) -> Vec<BootstrapOutputEdge> {
        self.table().outputs.keys().cloned().collect()
    }

    /// Dropping an output generation without a correction would strand these
    /// subscribers. A stopped subscriber can still own a durable baseline; a
    /// subscriber rebuilt with this output (7.3), or one that keeps nothing
    /// durable and has read nothing of it since it was built, takes a new one.
    /// When only readers that keep nothing durable hold one, the refusal
    /// names them for reconciliation to rebuild ([`Self::take_reader_rebuilds`]).
    pub fn check_output_reset(&self) -> Result<(), crate::graph::OutputBindingError> {
        let mut table = self.table();
        let held: Vec<_> = table
            .outputs
            .iter()
            .filter(|(_, bound)| !bound.awaiting)
            .map(|(edge, bound)| (edge.clone(), bound.rebuildable))
            .collect();
        if let Some((edge, _)) = held.iter().find(|(_, rebuildable)| !rebuildable) {
            return Err(
                crate::graph::OutputBindingError::ResetRequiresDownstreamRecovery {
                    output: edge.output_port.clone(),
                    subscriber: edge.subscriber.clone(),
                    input: edge.input_port.clone(),
                },
            );
        }
        if let Some((edge, _)) = held.first() {
            table
                .rebuilds
                .extend(held.iter().map(|(edge, _)| edge.subscriber.clone()));
            return Err(crate::graph::OutputBindingError::ResetAwaitsReaderRebuild {
                output: edge.output_port.clone(),
                subscriber: edge.subscriber.clone(),
                input: edge.input_port.clone(),
            });
        }
        Ok(())
    }

    /// Marks the subscriber of the output bound on edge `index` as keeping
    /// nothing durable, so rebuilding it gives it a new starting state.
    pub(in crate::graph) fn mark_rebuildable(&self, index: usize) {
        for bound in self
            .table()
            .outputs
            .values_mut()
            .filter(|bound| bound.index == index)
        {
            bound.rebuildable = true;
        }
    }

    /// The readers a refused reset waits to see rebuilt, taken once. Each is
    /// rebuilt on its existing connection and reads a new starting state, so
    /// its outputs await one from here on and the reset no longer waits.
    pub(in crate::graph) fn take_reader_rebuilds(
        &self,
    ) -> std::collections::BTreeSet<crate::graph::ComponentId> {
        let mut table = self.table();
        let readers = std::mem::take(&mut table.rebuilds);
        for (_, bound) in table
            .outputs
            .iter_mut()
            .filter(|(edge, _)| readers.contains(&edge.subscriber))
        {
            bound.awaiting = true;
        }
        readers
    }

    pub(in crate::graph) fn reply_to(
        &self,
        edge: &BootstrapOutputEdge,
        session: crate::graph::BootstrapSessionId,
    ) -> Option<(Arc<dyn EnvelopeSender>, ReadLifetime)> {
        let mut table = self.table();
        let bound = table.outputs.get_mut(edge)?;
        if bound
            .current
            .borrow()
            .is_none_or(|read| read.session != session)
        {
            return None;
        }
        bound.awaiting = false;
        Some((
            bound.sender.clone(),
            ReadLifetime {
                session,
                current: bound.current.clone(),
            },
        ))
    }

    pub(in crate::graph) fn materialized_output(
        &self,
        edge: &BootstrapOutputEdge,
        session: crate::graph::BootstrapSessionId,
    ) -> Option<StateDelivery> {
        let mut table = self.table();
        let bound = table.outputs.get_mut(edge)?;
        let options = bound.reader?;
        if bound
            .current
            .borrow()
            .is_none_or(|read| read.session != session)
            || bound.served == Some(session)
        {
            return Some(StateDelivery::Duplicate);
        }
        bound.served = Some(session);
        bound.awaiting = false;
        Some(StateDelivery::Open {
            sender: bound.sender.clone(),
            options,
            lifetime: ReadLifetime {
                session,
                current: bound.current.clone(),
            },
        })
    }
    /// Receive the next reply envelope from one producer. `None` means the
    /// edge is closed and drained, or no longer bound.
    pub async fn receive(
        &self,
        edge: &BootstrapInputEdge,
    ) -> anyhow::Result<Option<ChangeEnvelope>> {
        let Some(receiver) = self.input_receiver(edge) else {
            return Ok(None);
        };
        self.receive_on(edge, &receiver, None).await
    }

    pub(in crate::graph) fn input_receiver(
        &self,
        edge: &BootstrapInputEdge,
    ) -> Option<SharedReceiver> {
        self.table()
            .inputs
            .get(edge)
            .map(|bound| bound.binding.clone())
    }

    pub(in crate::graph) fn begin_read(
        &self,
        edge: &BootstrapInputEdge,
        session: crate::graph::BootstrapSessionId,
    ) -> Option<SharedReceiver> {
        let mut table = self.table();
        table.read.insert(edge.producer.component.clone());
        let binding = &table.inputs.get(edge)?.binding;
        binding.current.send_replace(Some(ReadProgress {
            session,
            committed_intent: 0,
        }));
        Some(binding.clone())
    }

    pub(in crate::graph) fn is_current(
        &self,
        edge: &BootstrapInputEdge,
        receiver: &SharedReceiver,
    ) -> bool {
        self.table()
            .inputs
            .get(edge)
            .is_some_and(|bound| Arc::ptr_eq(&bound.binding, receiver))
    }

    pub(in crate::graph) async fn receive_on(
        &self,
        edge: &BootstrapInputEdge,
        binding: &SharedReceiver,
        session: Option<crate::graph::BootstrapSessionId>,
    ) -> anyhow::Result<Option<ChangeEnvelope>> {
        let mut receiver = binding.receiver.lock().await;
        anyhow::ensure!(
            self.is_current(edge, binding),
            "bootstrap binding was replaced"
        );
        let mut changes = self.window_changes.subscribe();
        let mut sessions = binding.current.subscribe();
        let receive = receiver.receive();
        tokio::pin!(receive);
        let delivery = loop {
            self.check_windows()?;
            anyhow::ensure!(
                session.is_none()
                    || sessions.borrow_and_update().map(|read| read.session) == session,
                "bootstrap session was replaced"
            );
            tokio::select! {
                biased;
                changed = changes.changed() => { changed?; }
                changed = sessions.changed(), if session.is_some() => { changed?; }
                result = &mut receive => break result?,
            }
        };
        self.check_windows()?;
        let Some(delivery) = delivery else {
            return Ok(None);
        };
        anyhow::ensure!(
            self.is_current(edge, binding),
            "bootstrap binding was replaced"
        );
        let (envelope, _, acknowledgement) = delivery.into_parts();
        if let Some(acknowledgement) = acknowledgement {
            acknowledgement
                .complete(crate::graph::HandlingOutcome::Handled)
                .await
                .context("acknowledge bootstrap reply")?;
        }
        Ok(Some(envelope))
    }

    pub(in crate::graph) fn bind_session_pipe(
        &self,
        subscriber: &Self,
        index: usize,
        output: BootstrapOutputEdge,
        input: BootstrapInputEdge,
        ends: (Arc<dyn EnvelopeSender>, Box<dyn EnvelopeReceiver>),
        reader: Option<crate::graph::CurrentStateOptions>,
        awaiting: bool,
    ) {
        let (sender, receiver) = ends;
        let (tx, current) = watch::channel(None);
        let binding = Arc::new(BindingReceiver {
            receiver: tokio::sync::Mutex::new(receiver),
            current: tx,
        });
        subscriber
            .table()
            .inputs
            .insert(input, BoundInput { index, binding });
        self.table().outputs.insert(
            output,
            BoundOutput {
                index,
                sender,
                reader,
                current,
                served: None,
                awaiting,
                rebuildable: false,
            },
        );
    }

    /// Release both ends of one graph edge, if bound here.
    pub(crate) fn remove_edge(&self, index: usize) {
        let mut table = self.table();
        table.inputs.retain(|_, bound| bound.index != index);
        table.outputs.retain(|_, bound| bound.index != index);
        table.windows.remove(&index);
    }

    pub(crate) fn clear(&self) {
        let mut table = self.table();
        table.inputs.clear();
        table.outputs.clear();
        table.windows.clear();
    }
}
