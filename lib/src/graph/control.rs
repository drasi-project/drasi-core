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

//! Volatile, low-volume peer notifications on dedicated bounded control queues.
//!
//! Public sends never await queue capacity, data operations, or handlers. They briefly
//! serialize against other control/topology operations and reserve capacity for
//! every recipient before enqueueing anything. An error accepts no messages and
//! changes no readiness state. Success means enqueue acceptance, not handling,
//! durability, or survival of receiver cancellation.
//! Graph-owned status notices instead coalesce per peer, direction and category,
//! independently of command capacity, and are invalidated by the same topology tokens.
//!
//! Each queue bounds message count; notification contents and JSON nesting have
//! separate limits. Caller-owned allocations and in-flight handlers are outside
//! those bounds. Routing scans current connections; fanout copies one bounded
//! payload per neighbor. Hosts and handlers must remain cooperative and use this
//! channel for low-volume control, not bulk data. The host owns polling,
//! cancellation, and error policy; this module starts no tasks. Closing a plane
//! permanently revokes all attachments; reopening requires a new plane.

use drasi_contracts::sync::MutexExt;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    io::{self, Write},
    sync::{Arc, Mutex, MutexGuard, Weak},
};

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use super::{ComponentGeneration, ComponentId};

/// Maximum UTF-8 reason length, or combined UTF-8 kind and encoded JSON length.
///
/// This excludes fixed notification metadata and component identifiers.
pub(super) use drasi_contracts::MAX_CONTROL_PAYLOAD_BYTES;

/// Maximum JSON child depth, counting the root value as depth zero.
pub(super) use drasi_contracts::MAX_CONTROL_JSON_DEPTH;

/// Direction of travel relative to the sender and the graph's data edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlDirection {
    Upstream,
    Downstream,
}

/// Readiness describes the sender, not the recipient or the data queue.
///
/// A successful `Ready` or `NotReady` send also updates the sender's persistent
/// readiness state, even when there are no recipients. Availability and custom
/// notifications do not implicitly change readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlNotification {
    Ready,
    NotReady,
    Available,
    Unavailable {
        reason: String,
    },
    Custom {
        kind: String,
        payload: Value,
    },
    /// A subscriber asks the producer of one of its bootstrap edges to open a
    /// session. The reply travels only on that edge's bootstrap pipe.
    BootstrapRequest(drasi_contracts::BootstrapRequest),
}

/// An accepted notification with unforgeable attachment and connection tokens.
///
/// The host must subscribe to control changes before validating delivery and
/// dispatching. While a callback is pending, revalidate its message on each watch
/// change and drop the callback on validation failure, including plane closure.
/// Prioritize invalidation over polling the callback when both are ready.
/// Cancellation is cooperative, not rollback of effects already performed.
#[derive(Debug, Clone)]
pub struct PeerMessage {
    pub from: ComponentId,
    pub generation: ComponentGeneration,
    pub direction: ControlDirection,
    pub notification: ControlNotification,
    recipient: ComponentId,
    recipient_generation: ComponentGeneration,
    sender_attachment: Arc<()>,
    recipient_attachment: Arc<()>,
    connection: Arc<()>,
}

/// Explicit rejection of a control operation. Enqueue errors accept no fanout.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("control queue capacity must be in 1..=Semaphore::MAX_PERMITS, got {capacity}")]
    InvalidCapacity { capacity: usize },
    #[error("control plane is closed")]
    PlaneClosed,
    #[error("control queue for {recipient} is closed or not attached")]
    Closed { recipient: ComponentId },
    #[error("control queue for {recipient} is full; no recipients accepted the notification")]
    QueueFull { recipient: ComponentId },
    #[error("{to} is not an immediate control neighbor of {from}")]
    NotNeighbor { from: ComponentId, to: ComponentId },
    #[error("stale control attachment for {id} at generation {generation:?}")]
    StaleComponent {
        id: ComponentId,
        generation: ComponentGeneration,
    },
    #[error("stale control connection from {from} to {to}")]
    StaleConnection { from: ComponentId, to: ComponentId },
    #[error("a control connection cannot connect {id} to itself")]
    SelfConnection { id: ComponentId },
    #[error("control notification exceeds the {limit}-byte payload limit")]
    PayloadTooLarge { limit: usize },
    #[error("control notification exceeds the maximum JSON child depth of {limit}")]
    PayloadTooDeep { limit: usize },
    #[error("control notification payload is invalid")]
    InvalidPayload {
        #[source]
        source: InvalidPayloadCause,
    },
    #[error(transparent)]
    Poisoned(#[from] drasi_contracts::sync::Poisoned),
}

/// Why a control notification's payload is invalid. Clones share the cause;
/// two values are equal only when they share it.
#[derive(Debug, Clone)]
pub struct InvalidPayloadCause(Arc<anyhow::Error>);

impl From<anyhow::Error> for InvalidPayloadCause {
    fn from(error: anyhow::Error) -> Self {
        Self(Arc::new(error))
    }
}

impl PartialEq for InvalidPayloadCause {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for InvalidPayloadCause {}

impl fmt::Display for InvalidPayloadCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl std::error::Error for InvalidPayloadCause {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
}

/// A cloneable, restricted sender belonging to one component attachment.
///
/// Clones cannot impersonate another component, address arbitrary nodes, or keep
/// the graph alive. Reattaching the same ID invalidates all previous clones,
/// including when its generation is unchanged. A surviving attachment follows
/// the current connections; it cannot send through a removed connection.
#[derive(Clone)]
pub struct ComponentControl {
    id: ComponentId,
    generation: ComponentGeneration,
    attachment: Arc<()>,
    plane: Weak<ControlPlane>,
}

impl fmt::Debug for ComponentControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComponentControl")
            .field("id", &self.id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl ComponentControl {
    // INVARIANT: validated attachment
    #[allow(clippy::expect_used)]
    /// Graph-owned state notification. Latest state is retained per peer/category,
    /// independently of the bounded custom-command queue.
    pub(crate) fn publish_status(
        &self,
        direction: ControlDirection,
        notification: ControlNotification,
    ) -> Result<(), ControlError> {
        let plane = self.plane.upgrade().ok_or(ControlError::PlaneClosed)?;
        notification.validate_payload()?;
        let category = match notification {
            ControlNotification::Ready | ControlNotification::NotReady => 0,
            ControlNotification::Available | ControlNotification::Unavailable { .. } => 1,
            ControlNotification::Custom { .. } | ControlNotification::BootstrapRequest(_) => {
                return self.notify(Target::Direction(direction), notification)
            }
        };
        let mut state = plane.lock_open()?;
        state.validate_attachment(&self.id, self.generation, &self.attachment)?;
        let recipients = state.recipients(&self.id, Target::Direction(direction))?;
        for (recipient, direction, connection) in recipients {
            let Some(endpoint) = state.components.get(&recipient) else {
                continue;
            };
            let message = PeerMessage {
                from: self.id.clone(),
                generation: self.generation,
                direction,
                notification: notification.clone(),
                recipient: recipient.clone(),
                recipient_generation: endpoint.generation,
                sender_attachment: self.attachment.clone(),
                recipient_attachment: endpoint.attachment.clone(),
                connection,
            };
            let direction_key = match direction {
                ControlDirection::Upstream => 0,
                ControlDirection::Downstream => 2,
            };
            state.pending_status.insert(
                (recipient, self.id.clone(), direction_key + category),
                message,
            );
        }
        if matches!(
            notification,
            ControlNotification::Ready | ControlNotification::NotReady
        ) {
            state
                .components
                .get_mut(&self.id)
                .expect("validated attachment")
                .ready = notification == ControlNotification::Ready;
        }
        drop(state);
        plane.changed();
        Ok(())
    }

    pub(crate) fn publish_not_ready(&self) -> Result<(), ControlError> {
        self.publish_status(ControlDirection::Upstream, ControlNotification::NotReady)
    }

    pub fn id(&self) -> &ComponentId {
        &self.id
    }

    pub fn generation(&self) -> ComponentGeneration {
        self.generation
    }

    /// Atomically accept a notification into every immediate upstream queue.
    pub fn notify_upstream(&self, notification: ControlNotification) -> Result<(), ControlError> {
        self.notify(Target::Direction(ControlDirection::Upstream), notification)
    }

    /// Atomically accept a notification into every immediate downstream queue.
    pub fn notify_downstream(&self, notification: ControlNotification) -> Result<(), ControlError> {
        self.notify(
            Target::Direction(ControlDirection::Downstream),
            notification,
        )
    }

    /// Notify one currently connected peer, rejecting unrelated or indirect nodes.
    pub fn notify_neighbor(
        &self,
        neighbor: &ComponentId,
        notification: ControlNotification,
    ) -> Result<(), ControlError> {
        self.notify(Target::Neighbor(neighbor), notification)
    }

    /// Publish readiness and notify upstream peers. Failure leaves state unchanged.
    pub fn ready(&self) -> Result<(), ControlError> {
        self.notify_upstream(ControlNotification::Ready)
    }

    /// Withdraw readiness and notify upstream peers. Failure leaves state unchanged.
    pub fn not_ready(&self) -> Result<(), ControlError> {
        self.notify_upstream(ControlNotification::NotReady)
    }

    fn notify(
        &self,
        target: Target<'_>,
        notification: ControlNotification,
    ) -> Result<(), ControlError> {
        let plane = self.plane.upgrade().ok_or(ControlError::PlaneClosed)?;
        notification.validate_payload()?;
        let mut state = plane.lock_open()?;
        state.validate_attachment(&self.id, self.generation, &self.attachment)?;

        let recipients = state.recipients(&self.id, target)?;
        let has_recipients = !recipients.is_empty();
        let mut pending = Vec::with_capacity(recipients.len());
        for (recipient, direction, connection) in recipients {
            let endpoint =
                state
                    .components
                    .get(&recipient)
                    .ok_or_else(|| ControlError::Closed {
                        recipient: recipient.clone(),
                    })?;
            let permit = endpoint.sender.try_reserve().map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => ControlError::QueueFull {
                    recipient: recipient.clone(),
                },
                mpsc::error::TrySendError::Closed(_) => ControlError::Closed {
                    recipient: recipient.clone(),
                },
            })?;
            pending.push((
                permit,
                PeerMessage {
                    from: self.id.clone(),
                    generation: self.generation,
                    direction,
                    notification: notification.clone(),
                    recipient,
                    recipient_generation: endpoint.generation,
                    sender_attachment: self.attachment.clone(),
                    recipient_attachment: endpoint.attachment.clone(),
                    connection,
                },
            ));
        }

        // No fallible operation follows the reservations. Holding the state lock
        // makes enqueue/readiness commit linearizable with attachment and rebind.
        for (permit, message) in pending {
            permit.send(message);
        }
        let readiness = match notification {
            ControlNotification::Ready => Some(true),
            ControlNotification::NotReady => Some(false),
            _ => None,
        };
        let mut readiness_changed = false;
        if let Some(ready) = readiness {
            if let Some(endpoint) = state.components.get_mut(&self.id) {
                readiness_changed = endpoint.ready != ready;
                endpoint.ready = ready;
            }
        }
        drop(state);
        if has_recipients || readiness_changed {
            plane.changed();
        }
        Ok(())
    }
}

/// A separately polled control callback, independent of mutable data operations.
///
/// Implementations must be cooperative and bound their work. Returning success
/// does not acknowledge data, and failures require the host's explicit policy.
#[async_trait]
pub trait ControlHandler: Send + Sync {
    async fn on_message(
        &self,
        message: PeerMessage,
        control: ComponentControl,
    ) -> anyhow::Result<()>;
}

struct Endpoint {
    generation: ComponentGeneration,
    attachment: Arc<()>,
    sender: mpsc::Sender<PeerMessage>,
    ready: bool,
}

#[derive(Default)]
struct State {
    closed: bool,
    components: BTreeMap<ComponentId, Endpoint>,
    connections: BTreeMap<(ComponentId, ComponentId), Arc<()>>,
    pending_status: BTreeMap<(ComponentId, ComponentId, u8), PeerMessage>,
}

enum Target<'a> {
    Direction(ControlDirection),
    Neighbor(&'a ComponentId),
}

impl State {
    fn prune_status(&mut self) {
        self.pending_status.retain(|_, message| {
            let valid = |id: &ComponentId, generation, attachment: &Arc<()>| {
                self.components.get(id).is_some_and(|endpoint| {
                    endpoint.generation == generation
                        && Arc::ptr_eq(&endpoint.attachment, attachment)
                })
            };
            let pair = match message.direction {
                ControlDirection::Downstream => (message.from.clone(), message.recipient.clone()),
                ControlDirection::Upstream => (message.recipient.clone(), message.from.clone()),
            };
            valid(
                &message.from,
                message.generation,
                &message.sender_attachment,
            ) && valid(
                &message.recipient,
                message.recipient_generation,
                &message.recipient_attachment,
            ) && self
                .connections
                .get(&pair)
                .is_some_and(|connection| Arc::ptr_eq(connection, &message.connection))
        });
    }

    fn validate_attachment(
        &self,
        id: &ComponentId,
        generation: ComponentGeneration,
        attachment: &Arc<()>,
    ) -> Result<(), ControlError> {
        match self.components.get(id) {
            Some(endpoint)
                if endpoint.generation == generation
                    && Arc::ptr_eq(&endpoint.attachment, attachment) =>
            {
                Ok(())
            }
            _ => Err(ControlError::StaleComponent {
                id: id.clone(),
                generation,
            }),
        }
    }

    fn recipients(
        &self,
        from: &ComponentId,
        target: Target<'_>,
    ) -> Result<Vec<(ComponentId, ControlDirection, Arc<()>)>, ControlError> {
        let direction = match target {
            Target::Neighbor(to) => {
                for (pair, direction) in [
                    ((from.clone(), to.clone()), ControlDirection::Downstream),
                    ((to.clone(), from.clone()), ControlDirection::Upstream),
                ] {
                    if let Some(connection) = self.connections.get(&pair) {
                        return Ok(vec![(to.clone(), direction, connection.clone())]);
                    }
                }
                return Err(ControlError::NotNeighbor {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
            Target::Direction(direction) => direction,
        };
        let mut recipients = Vec::new();
        for ((upstream, downstream), connection) in &self.connections {
            let peer = match direction {
                ControlDirection::Downstream if upstream == from => Some(downstream),
                ControlDirection::Upstream if downstream == from => Some(upstream),
                _ => None,
            };
            if let Some(peer) = peer {
                recipients.push((peer.clone(), direction, connection.clone()));
            }
        }
        Ok(recipients)
    }
}

/// Host-only ownership and topology for dedicated peer-control mailboxes.
pub(crate) struct ControlPlane {
    capacity: usize,
    state: Mutex<State>,
    revision: watch::Sender<u64>,
    weak_self: Weak<Self>,
    readiness_observer: Option<Arc<ReadinessObserver>>,
}

type ReadinessObserver = dyn Fn(&ControlPlane) + Send + Sync;

pub(crate) struct ControlTopologyCommit<'a> {
    plane: &'a ControlPlane,
    state: MutexGuard<'a, State>,
    removed: Vec<ComponentId>,
    connections: BTreeMap<(ComponentId, ComponentId), Arc<()>>,
}

impl ControlTopologyCommit<'_> {
    pub(crate) fn commit(mut self) {
        for id in &self.removed {
            self.state.components.remove(id);
        }
        self.state.connections = self.connections;
        self.state.prune_status();
        drop(self.state);
        self.plane.changed();
    }
}

impl ControlPlane {
    pub(crate) fn take_status(
        &self,
        id: &ComponentId,
        generation: ComponentGeneration,
    ) -> Result<Option<PeerMessage>, ControlError> {
        let mut state = self.lock_open()?;
        if state
            .components
            .get(id)
            .is_none_or(|endpoint| endpoint.generation != generation)
        {
            return Err(ControlError::StaleComponent {
                id: id.clone(),
                generation,
            });
        }
        let key = state
            .pending_status
            .keys()
            .find(|(recipient, _, _)| recipient == id)
            .cloned();
        Ok(key.and_then(|key| state.pending_status.remove(&key)))
    }

    pub(crate) fn prepare_topology_commit(
        &self,
        removed: &[(ComponentId, ComponentGeneration)],
        pairs: BTreeSet<(ComponentId, ComponentId)>,
        rebound: &BTreeSet<(ComponentId, ComponentId)>,
    ) -> Result<ControlTopologyCommit<'_>, ControlError> {
        Self::validate_connections(&pairs)?;
        let state = self.lock_open()?;
        for (id, generation) in removed {
            if state
                .components
                .get(id)
                .is_none_or(|endpoint| endpoint.generation != *generation)
            {
                return Err(ControlError::StaleComponent {
                    id: id.clone(),
                    generation: *generation,
                });
            }
        }
        let connections = pairs
            .into_iter()
            .map(|pair| {
                let token = state
                    .connections
                    .get(&pair)
                    .filter(|_| !rebound.contains(&pair))
                    .cloned()
                    .unwrap_or_else(|| Arc::new(()));
                (pair, token)
            })
            .collect();
        Ok(ControlTopologyCommit {
            plane: self,
            state,
            removed: removed.iter().map(|(id, _)| id.clone()).collect(),
            connections,
        })
    }

    pub(crate) fn new(capacity: usize) -> Result<Arc<Self>, ControlError> {
        Self::with_readiness_observer(capacity, None)
    }

    pub(crate) fn with_readiness_observer(
        capacity: usize,
        readiness_observer: Option<Arc<ReadinessObserver>>,
    ) -> Result<Arc<Self>, ControlError> {
        if capacity == 0 || capacity > tokio::sync::Semaphore::MAX_PERMITS {
            return Err(ControlError::InvalidCapacity { capacity });
        }
        let (revision, _) = watch::channel(0);
        Ok(Arc::new_cyclic(|weak_self| Self {
            readiness_observer,
            capacity,
            state: Mutex::new(State::default()),
            revision,
            weak_self: weak_self.clone(),
        }))
    }

    /// Install a fresh, initially not-ready attachment and invalidate its prior
    /// handles and mailbox, even for a same-generation rebind. An older generation
    /// cannot replace a currently newer attachment.
    pub(crate) fn attach(
        self: &Arc<Self>,
        id: ComponentId,
        generation: ComponentGeneration,
    ) -> Result<(ComponentControl, mpsc::Receiver<PeerMessage>), ControlError> {
        let mut state = self.lock_open()?;
        if state
            .components
            .get(&id)
            .is_some_and(|endpoint| endpoint.generation > generation)
        {
            return Err(ControlError::StaleComponent { id, generation });
        }
        let attachment = Arc::new(());
        let (sender, receiver) = mpsc::channel(self.capacity);
        state.components.insert(
            id.clone(),
            Endpoint {
                generation,
                attachment: attachment.clone(),
                sender,
                ready: false,
            },
        );
        state.prune_status();
        let control = ComponentControl {
            id,
            generation,
            attachment,
            plane: Arc::downgrade(self),
        };
        drop(state);
        self.changed();
        Ok((control, receiver))
    }

    /// Obtain a sealed sender for an existing attachment without replacing its
    /// inbox or resetting readiness. Available immediately after `attach`, before
    /// realization or handler installation. Missing or mismatched generations
    /// are rejected; this does not create or revive a component.
    pub(crate) fn sender(
        &self,
        id: &ComponentId,
        generation: ComponentGeneration,
    ) -> Result<ComponentControl, ControlError> {
        let state = self.lock_open()?;
        let endpoint = state
            .components
            .get(id)
            .filter(|endpoint| endpoint.generation == generation)
            .ok_or_else(|| ControlError::StaleComponent {
                id: id.clone(),
                generation,
            })?;
        Ok(ComponentControl {
            id: id.clone(),
            generation,
            attachment: endpoint.attachment.clone(),
            plane: self.weak_self.clone(),
        })
    }

    /// Remove only the matching generation. Declared connections remain until the
    /// host updates them, so a missing downstream attachment cannot appear ready.
    pub(crate) fn remove(
        &self,
        id: &ComponentId,
        generation: ComponentGeneration,
    ) -> Result<(), ControlError> {
        let mut state = self.lock_open()?;
        match state.components.get(id) {
            Some(endpoint) if endpoint.generation == generation => {}
            _ => {
                return Err(ControlError::StaleComponent {
                    id: id.clone(),
                    generation,
                })
            }
        }
        state.components.remove(id);
        state.prune_status();
        drop(state);
        self.changed();
        Ok(())
    }

    /// Permanently revoke every attachment and binding, clear readiness, and drop
    /// all mailbox senders. Idempotent; a closed plane cannot be reattached.
    ///
    /// Buffered messages may still be received but fail delivery validation.
    /// The watch is notified so host-supervised pending callbacks can be dropped.
    /// This method waits for no data operation or handler and starts no tasks.
    pub(crate) fn close(&self) -> Result<(), ControlError> {
        let mut state = self.state.lock_checked("control plane")?;
        if state.closed {
            return Ok(());
        }
        state.closed = true;
        state.components.clear();
        state.connections.clear();
        state.pending_status.clear();
        drop(state);
        self.changed();
        Ok(())
    }

    /// Replace directed `(upstream, downstream)` bindings. Duplicate pairs collapse.
    ///
    /// Every call is a rebind boundary, including identical pairs: all previously
    /// queued messages become stale. Call at binding changes, not on each polling
    /// tick. Component attachments and their readiness survive; reattach a
    /// component to invalidate its handles too. Unattached peers are permitted for
    /// declared subscriptions but cannot receive or satisfy downstream readiness.
    /// Use `sync_connections` to preserve bindings during incremental topology updates.
    #[cfg(test)]
    pub(crate) fn set_connections(
        &self,
        pairs: impl IntoIterator<Item = (ComponentId, ComponentId)>,
    ) -> Result<(), ControlError> {
        let pairs: BTreeSet<_> = pairs.into_iter().collect();
        Self::validate_connections(&pairs)?;
        let connections = pairs.into_iter().map(|pair| (pair, Arc::new(()))).collect();
        let mut state = self.lock_open()?;
        state.connections = connections;
        state.prune_status();
        drop(state);
        self.changed();
        Ok(())
    }

    /// Synchronize adjacency without invalidating retained bindings, except for
    /// pairs explicitly listed in `rebound`. New or rebound pairs receive fresh
    /// tokens; removed pairs cannot validate old messages, even if later re-added.
    ///
    /// Both inputs reject self-connections before mutation and collapse duplicate
    /// pairs. Rebound entries outside `pairs` do not create connections. Readiness
    /// and attachments are unchanged; an unchanged synchronization emits no wakeup.
    pub(crate) fn sync_connections(
        &self,
        pairs: impl IntoIterator<Item = (ComponentId, ComponentId)>,
        rebound: impl IntoIterator<Item = (ComponentId, ComponentId)>,
    ) -> Result<(), ControlError> {
        let pairs: BTreeSet<_> = pairs.into_iter().collect();
        let rebound: BTreeSet<_> = rebound.into_iter().collect();
        Self::validate_connections(&pairs)?;
        Self::validate_connections(&rebound)?;
        let mut state = self.lock_open()?;
        if state.connections.keys().eq(pairs.iter()) && pairs.is_disjoint(&rebound) {
            return Ok(());
        }
        let connections = pairs
            .into_iter()
            .map(|pair| {
                let connection = match state.connections.get(&pair) {
                    Some(connection) if !rebound.contains(&pair) => connection.clone(),
                    _ => Arc::new(()),
                };
                (pair, connection)
            })
            .collect();
        state.connections = connections;
        state.prune_status();
        drop(state);
        self.changed();
        Ok(())
    }

    /// Check both current endpoints and the exact binding before host dispatch
    /// and on control-watch changes while that handler is pending.
    pub(crate) fn validate_delivery(&self, message: &PeerMessage) -> Result<(), ControlError> {
        let state = self.lock_open()?;
        state.validate_attachment(
            &message.from,
            message.generation,
            &message.sender_attachment,
        )?;
        state.validate_attachment(
            &message.recipient,
            message.recipient_generation,
            &message.recipient_attachment,
        )?;
        let pair = match message.direction {
            ControlDirection::Upstream => (message.recipient.clone(), message.from.clone()),
            ControlDirection::Downstream => (message.from.clone(), message.recipient.clone()),
        };
        match state.connections.get(&pair) {
            Some(connection) if Arc::ptr_eq(connection, &message.connection) => Ok(()),
            _ => Err(ControlError::StaleConnection {
                from: message.from.clone(),
                to: message.recipient.clone(),
            }),
        }
    }

    /// Whether the current attachment at this generation has explicitly become
    /// ready. Missing, stale, initially not-ready, closed, or poisoned state
    /// returns false. This read does not publish a watch notification.
    pub(crate) fn is_ready(&self, id: &ComponentId, generation: ComponentGeneration) -> bool {
        let Ok(state) = self.lock_open() else {
            return false;
        };
        state
            .components
            .get(id)
            .is_some_and(|endpoint| endpoint.generation == generation && endpoint.ready)
    }

    /// Clear readiness at a host-owned activation boundary without enqueueing a
    /// notification or requiring mailbox capacity. Always wakes the watch on
    /// success, even if already not ready. Existing queued messages are unchanged.
    pub(crate) fn reset_ready(
        &self,
        id: &ComponentId,
        generation: ComponentGeneration,
    ) -> Result<(), ControlError> {
        let mut state = self.lock_open()?;
        let endpoint = state
            .components
            .get_mut(id)
            .filter(|endpoint| endpoint.generation == generation)
            .ok_or_else(|| ControlError::StaleComponent {
                id: id.clone(),
                generation,
            })?;
        endpoint.ready = false;
        drop(state);
        self.changed();
        Ok(())
    }

    /// Whether every immediately downstream attachment has explicitly become
    /// ready. An attached leaf is ready vacuously; an unknown ID, missing peer,
    /// closed plane, or poisoned state fails closed. No data queue is inspected.
    pub(crate) fn downstream_ready(&self, id: &ComponentId) -> bool {
        let Ok(state) = self.lock_open() else {
            return false;
        };
        state.components.contains_key(id)
            && state
                .connections
                .keys()
                .filter(|(upstream, _)| upstream == id)
                .all(|(_, downstream)| {
                    state
                        .components
                        .get(downstream)
                        .is_some_and(|endpoint| endpoint.ready)
                })
    }

    /// Coalescing wakeups for accepted messages, readiness, topology, and closure.
    /// The revision is a wrapping wakeup token, not a delivery count or epoch.
    /// Drop borrowed revision guards before making mutating control calls.
    /// Subscribe before validating delivery so a subsequent rebind cannot be
    /// missed by an in-flight handler's cancellation check.
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    fn validate_connections(
        pairs: &BTreeSet<(ComponentId, ComponentId)>,
    ) -> Result<(), ControlError> {
        if let Some((id, _)) = pairs
            .iter()
            .find(|(upstream, downstream)| upstream == downstream)
        {
            return Err(ControlError::SelfConnection { id: id.clone() });
        }
        Ok(())
    }

    fn lock_open(&self) -> Result<MutexGuard<'_, State>, ControlError> {
        let state = self.state.lock_checked("control plane")?;
        if state.closed {
            return Err(ControlError::PlaneClosed);
        }
        Ok(state)
    }

    fn changed(&self) {
        // Do not hold the state lock while acquiring watch's write lock: a host
        // may inspect readiness while borrowing the watch revision.
        self.revision.send_modify(|revision| {
            *revision = revision.wrapping_add(1);
        });
        if let Some(observer) = &self.readiness_observer {
            observer(self);
        }
    }
}

impl ControlNotification {
    fn validate_payload(&self) -> Result<(), ControlError> {
        match self {
            Self::Unavailable { reason } => {
                PayloadBudget::new(MAX_CONTROL_PAYLOAD_BYTES).consume(reason.len())
            }
            Self::Custom { kind, payload } => {
                let mut budget = PayloadBudget::new(MAX_CONTROL_PAYLOAD_BYTES);
                budget.consume(kind.len())?;
                validate_json_shape(payload, budget.remaining)?;
                serde_json::to_writer(&mut budget, payload).map_err(|error| {
                    if error.is_io() {
                        payload_too_large()
                    } else {
                        invalid_payload(error.into())
                    }
                })
            }
            Self::BootstrapRequest(request) => {
                if request
                    .state
                    .as_ref()
                    .is_some_and(|state| state.len() > drasi_contracts::MAX_BOOTSTRAP_STATE_BYTES)
                {
                    return Err(ControlError::PayloadTooLarge {
                        limit: drasi_contracts::MAX_BOOTSTRAP_STATE_BYTES,
                    });
                }
                request.validate().map_err(invalid_payload)
            }
            _ => Ok(()),
        }
    }
}

fn invalid_payload(error: anyhow::Error) -> ControlError {
    ControlError::InvalidPayload {
        source: error.into(),
    }
}

fn payload_too_large() -> ControlError {
    ControlError::PayloadTooLarge {
        limit: MAX_CONTROL_PAYLOAD_BYTES,
    }
}

/// Bound the traversal before recursive serialization/cloning, including wide
/// arrays. Charging children before pushing keeps the traversal stack bounded.
fn validate_json_shape(value: &Value, remaining: usize) -> Result<(), ControlError> {
    let mut budget = PayloadBudget::new(remaining);
    budget.consume(1)?;
    let mut pending = vec![(value, 0)];
    while let Some((value, depth)) = pending.pop() {
        if depth > MAX_CONTROL_JSON_DEPTH {
            return Err(ControlError::PayloadTooDeep {
                limit: MAX_CONTROL_JSON_DEPTH,
            });
        }
        match value {
            Value::String(value) => budget.consume(value.len())?,
            Value::Array(values) => {
                budget.consume(values.len())?;
                pending.extend(values.iter().map(|value| (value, depth + 1)));
            }
            Value::Object(values) => {
                budget.consume(values.len())?;
                for (key, value) in values {
                    budget.consume(key.len())?;
                    pending.push((value, depth + 1));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

struct PayloadBudget {
    remaining: usize,
}

impl PayloadBudget {
    fn new(remaining: usize) -> Self {
        Self { remaining }
    }

    fn consume(&mut self, bytes: usize) -> Result<(), ControlError> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(payload_too_large)?;
        Ok(())
    }
}

impl Write for PayloadBudget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.consume(bytes.len()).map_err(io::Error::other)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
