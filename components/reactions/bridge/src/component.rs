// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The bridge sender: its link to the receiver, the link keeper and the
//! lifecycle.

use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_bridge_common::{
    client::{BridgeControl, Client},
    encode_contents,
    protocol::{Receipt, StateFrame, Welcome},
    state::{LogicalInput, MappingFile, SenderState},
    BridgeConfig, BridgeError, ErrorCode, PortableEnvelopeCodec, Profile, TlsResource,
};
use drasi_plugin_sdk::contracts::{
    runtime::workers::{join_owned_worker_gracefully, spawn_component_worker, WorkerCleanupError},
    ComponentDescriptor, ComponentRole, DeliveryFailure, DeliveryScope, InputEnvelope, PortId,
    ProducerSession, ReactionCompletion, SnapshotReader,
};
use drasi_plugin_sdk::{
    continuous_model::{apply_operations, Rows},
    lifecycle::{
        DisposeContext, InitializeContext, LifecycleError, LifecycleResult, PauseContext,
        ResumeContext, StartContext, StopContext,
    },
    log, PluginComponent, PluginReaction,
};
use tokio::{
    sync::{watch, Mutex},
    task::JoinHandle,
};

/// How often an idle link is checked: a receiver that started again is sent
/// the producer's current contents within this time.
const LINK_CHECK_INTERVAL: Duration = Duration::from_millis(250);

/// What the link carries of the producer's current contents.
#[derive(Clone)]
enum Carried {
    /// No starting state was ended: a session begins with its first change.
    Unknown,
    /// The producer gave no starting state.
    Absent,
    /// The producer's current contents: its starting state and every change
    /// the receiver has taken since.
    Rows(Rows),
}

/// The link of one activation: the sender mapping, the connection and what
/// the link carries of the producer's contents.
struct Link {
    config: BridgeConfig,
    scope: DeliveryScope,
    codec: Arc<PortableEnvelopeCodec>,
    state: SenderState,
    client: Client,
    carried: Carried,
    /// The receiver session that has the producer's current contents.
    settled: Option<ProducerSession>,
}

impl Link {
    fn check_receiver_state(&self, welcome: &Welcome) -> anyhow::Result<()> {
        let last = self.state.last();
        let expected = last.map_or(Some(1), |mapping| {
            if mapping.receipt.is_some() {
                mapping.client_sequence.checked_add(1)
            } else {
                Some(mapping.client_sequence)
            }
        });
        let pending_next = last
            .filter(|mapping| mapping.receipt.is_none())
            .and_then(|mapping| mapping.client_sequence.checked_add(1));
        anyhow::ensure!(
            welcome.next_sequence == expected
                || (pending_next.is_some() && welcome.next_sequence == pending_next),
            BridgeError::new(
                ErrorCode::StateLost,
                "receiver progress differs from the saved sender mapping"
            )
        );
        Ok(())
    }

    /// Whether `error` says the receiver of a volatile link started again,
    /// keeping nothing of the link; the sender then forgets it, to open a new
    /// one. A durable link's state is never forgotten.
    fn restarted_receiver(&mut self, error: &BridgeError) -> anyhow::Result<bool> {
        if error.code != ErrorCode::StateLost || self.config.profile != Profile::Volatile {
            return Ok(false);
        }
        self.state.forget_volatile_link()?;
        self.settled = None;
        Ok(true)
    }

    /// Sends the producer's current contents to `session`, once, before its
    /// first change.
    async fn settle(&mut self, session: &ProducerSession) -> Result<(), BridgeError> {
        if self.settled.as_ref() == Some(session) {
            return Ok(());
        }
        match &self.carried {
            Carried::Unknown => {}
            Carried::Absent => {
                self.client
                    .send_state(session, StateFrame::Absent, &[])
                    .await?
            }
            Carried::Rows(rows) => {
                let parts = encode_contents(
                    &self.codec,
                    &self.config.stream,
                    rows,
                    self.config.limits.max_operations,
                )?;
                let count = parts.len();
                for (index, part) in parts.into_iter().enumerate() {
                    let frame = StateFrame::Contents {
                        first: index == 0,
                        last: index + 1 == count,
                    };
                    self.client.send_state(session, frame, &part).await?;
                }
            }
        }
        self.settled = Some(session.clone());
        Ok(())
    }

    /// Connects, and sends the producer's current contents to a session
    /// that does not have them yet: one attempt, for an idle link.
    async fn check(&mut self) -> anyhow::Result<()> {
        let expected = self.state.session().cloned();
        let error = match self.client.connect(expected.as_ref()).await {
            Ok(welcome) => match self.check_receiver_state(&welcome) {
                Err(error) => error.downcast::<BridgeError>()?,
                Ok(()) => {
                    self.state.bind_session(welcome.session.clone()).await?;
                    match self.settle(&welcome.session).await {
                        Ok(()) => return Ok(()),
                        Err(error) => error,
                    }
                }
            },
            Err(error) => error,
        };
        self.client.invalidate().await;
        // The next check opens a new link.
        self.restarted_receiver(&error)?;
        Err(error.into())
    }

    async fn deliver(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            input.port.as_str() == "in" && input.envelope.system().stream() == &self.config.stream,
            "bridge reaction accepts only its configured input stream and port"
        );
        let bytes = self.codec.encode(&input.envelope)?;
        let identity = LogicalInput::identify(
            self.config.profile,
            &self.scope,
            &input,
            &self.codec,
            &bytes,
        )?;
        let carried = match &self.carried {
            Carried::Rows(rows) => {
                let mut rows = rows.clone();
                apply_operations(&mut rows, input.envelope.changes().operations())?;
                Some(rows)
            }
            _ => None,
        };
        // Dropping this future (an aborting Stop or the host's deadline)
        // ends a retry wait at once; a draining Stop waits at most for the
        // rest of the retry budget.
        let mut retry = self.config.limits.retry_policy().start();
        loop {
            let expected = self.state.session().cloned();
            let welcome = self.client.connect(expected.as_ref()).await;
            let error = match welcome {
                Ok(welcome) => {
                    if let Err(error) = self.check_receiver_state(&welcome) {
                        match error.downcast::<BridgeError>() {
                            Ok(error) if self.restarted_receiver(&error)? => {
                                if !retry.wait().await {
                                    return Err(delivery_failure(error));
                                }
                                continue;
                            }
                            Ok(error) => return Err(error.into()),
                            Err(error) => return Err(error),
                        }
                    }
                    self.state.bind_session(welcome.session.clone()).await?;
                    match self.settle(&welcome.session).await {
                        Err(error) => error,
                        Ok(()) => {
                            // This commit precedes every first data transmission.
                            self.state.prepare(identity.clone(), bytes.clone()).await?;
                            let mapping = self.state.last().ok_or_else(|| {
                                anyhow::anyhow!("prepared sender mapping is missing")
                            })?;
                            if mapping.receipt.is_some() {
                                return Ok(());
                            }
                            let sequence = mapping.client_sequence;
                            let receipt = match self
                                .client
                                .control()
                                .receipt(&welcome.session, sequence)
                                .await
                            {
                                Ok(Some(receipt)) => Ok(receipt),
                                Ok(None) => {
                                    self.client
                                        .send(&welcome.session, sequence, &mapping.envelope)
                                        .await
                                }
                                Err(error) => Err(error),
                            };
                            match receipt {
                                Ok(receipt) => {
                                    self.state.complete(receipt).await?;
                                    if let Some(rows) = carried {
                                        self.carried = Carried::Rows(rows);
                                    }
                                    return Ok(());
                                }
                                Err(error) => error,
                            }
                        }
                    }
                }
                Err(error) => error,
            };
            // Unknown/partial I/O can only reconnect with the saved mapping.
            // Even Busy reopens, fencing any delayed old-connection bytes.
            self.client.invalidate().await;
            if !(error.retryable() || self.restarted_receiver(&error)?) || !retry.wait().await {
                return Err(delivery_failure(error));
            }
        }
    }

    async fn release(mut self) -> anyhow::Result<()> {
        self.client.invalidate().await;
        self.state.shutdown().await
    }
}

/// Checks an idle link every [`LINK_CHECK_INTERVAL`], and at once when the
/// starting state is complete, until `stopping`: a receiver session that
/// does not have the producer's current contents is sent them, so the
/// source's subscribers can start without waiting for a change.
async fn keep(
    link: Arc<Mutex<Option<Link>>>,
    paused: Arc<AtomicBool>,
    mut settle: watch::Receiver<u64>,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            biased;
            _ = stopping.wait_for(|stopping| *stopping) => return,
            changed = settle.changed() => if changed.is_err() { return },
            _ = tokio::time::sleep(LINK_CHECK_INTERVAL) => {}
        }
        if paused.load(Ordering::Acquire) {
            continue;
        }
        // A delivery holding the link settles the session itself.
        let Ok(mut guard) = link.try_lock() else {
            continue;
        };
        let Some(link) = guard.as_mut() else {
            return;
        };
        if matches!(link.carried, Carried::Unknown) {
            continue;
        }
        tokio::select! {
            biased;
            _ = stopping.wait_for(|stopping| *stopping) => return,
            checked = link.check() => {
                if let Err(error) = checked {
                    log::debug!("Bridge link check failed: {error:#}");
                }
            }
        }
    }
}

/// The keeper of one activation's link.
struct Keeper {
    worker: Option<JoinHandle<()>>,
    settle: watch::Sender<u64>,
    stopping: watch::Sender<bool>,
}

/// The sending endpoint. Construction opens nothing; Start loads (and owns)
/// the sender mapping and Stop releases it. Its input is a snapshot input:
/// at each start it receives the producer's current contents, keeps them
/// current with every change the receiver takes, and sends them at the
/// start of each receiver session, before any change.
pub struct BridgeReaction {
    config: BridgeConfig,
    graph_id: String,
    descriptor: ComponentDescriptor,
    scope: DeliveryScope,
    codec: Arc<PortableEnvelopeCodec>,
    link: Arc<Mutex<Option<Link>>>,
    control: Option<BridgeControl>,
    keeper: Option<Keeper>,
    /// Whether the activation is paused: the keeper checks no link.
    paused: Arc<AtomicBool>,
    /// The starting state received in this activation, until it is ended.
    seed: Option<Rows>,
}

impl BridgeReaction {
    /// Creates the sending endpoint; nothing is opened until Start.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is not a valid sender
    /// configuration or `graph_id` is not a valid identifier.
    pub fn new(config: BridgeConfig, graph_id: String) -> anyhow::Result<Self> {
        config.validate_role(ComponentRole::Reaction)?;
        let descriptor = config.descriptor(ComponentRole::Reaction)?;
        drasi_bridge_common::config::identifier(&graph_id)?;
        let scope = DeliveryScope::new(
            config.sender_instance.clone(),
            graph_id.clone(),
            descriptor.id().clone(),
        )?;
        let codec = Arc::new(PortableEnvelopeCodec::new(
            config.delivery,
            config.namespace.clone(),
            config.limits.clone(),
        )?);
        Ok(Self {
            config,
            graph_id,
            descriptor,
            scope,
            codec,
            link: Arc::new(Mutex::new(None)),
            control: None,
            keeper: None,
            paused: Arc::new(AtomicBool::new(false)),
            seed: None,
        })
    }

    /// Returns the link's read-only control lane while started.
    pub fn control(&self) -> Option<BridgeControl> {
        self.control.clone()
    }

    /// Returns the last receipt, while no delivery or link check holds the
    /// link: local evidence only, which proves receiver admission, never
    /// graph drain.
    pub fn last_receipt(&self) -> Option<Receipt> {
        self.link
            .try_lock()
            .ok()?
            .as_ref()?
            .state
            .last()
            .and_then(|mapping| mapping.receipt.clone())
    }

    fn mapping(&self) -> anyhow::Result<Option<MappingFile>> {
        self.config
            .mapping_directory
            .as_ref()
            .map(|directory| {
                Ok(MappingFile::new(
                    Path::new(directory),
                    &self.config.sender_instance,
                    &self.graph_id,
                    self.config.sender_endpoint.as_str(),
                )?
                .with_component(self.descriptor.id().clone()))
            })
            .transpose()
    }

    fn tls(&self) -> anyhow::Result<Option<Arc<TlsResource>>> {
        let Some(recipe) = &self.config.tls else {
            return Ok(None);
        };
        let tls = recipe.resolve(Path::new("."))?;
        tls.validate_role(false)?;
        Ok(Some(tls))
    }

    /// Stops the keeper within `budget`, then releases the link.
    async fn release(&mut self, budget: Duration) -> anyhow::Result<()> {
        if let Some(keeper) = &mut self.keeper {
            keeper.stopping.send_replace(true);
            match join_owned_worker_gracefully(&mut keeper.worker, budget).await {
                Ok(_) => {}
                // The SDK reported the panic to the graph when it happened.
                Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                    log::debug!("Bridge link keeper had panicked before stop");
                }
                Err(error) => {
                    return Err(
                        anyhow::Error::new(error).context("bridge link keeper did not finish")
                    )
                }
            }
        }
        self.keeper = None;
        self.control = None;
        self.seed = None;
        if let Some(link) = self.link.lock().await.take() {
            link.release().await?;
        }
        Ok(())
    }
}

#[async_trait]
impl PluginComponent for BridgeReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// The settings it was given: without the one it learns from the graph.
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.config.settings(ComponentRole::Reaction))
    }

    /// Does nothing: configuration parsing validated the TLS recipe, and
    /// nothing waits for the Host.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        Ok(())
    }

    /// Loads (and locks) the sender mapping within the Start scope, opens the
    /// client lazily and spawns the link keeper. A pre-cancelled Start loads
    /// nothing and leaves the sender startable.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.keeper.is_some() || self.link.lock().await.is_some() {
            return Err(LifecycleError::terminal(anyhow::anyhow!(
                "bridge reaction requires completed cleanup before restart"
            )));
        }
        let tls = self.tls()?;
        let mut state = SenderState::new(self.config.contract(false), self.mapping()?)?;
        let loaded = ctx
            .scope()
            .run(async { state.load().await.map_err(LifecycleError::from) })
            .await;
        if let Err(error) = loaded {
            state.shutdown().await?;
            return Err(error);
        }
        let client = Client::new(self.config.clone(), tls);
        self.control = Some(client.control());
        *self.link.lock().await = Some(Link {
            config: self.config.clone(),
            scope: self.scope.clone(),
            codec: self.codec.clone(),
            state,
            client,
            carried: Carried::Unknown,
            settled: None,
        });
        self.paused.store(false, Ordering::Release);
        self.seed = None;
        let (settle, settled) = watch::channel(0);
        let (stopping, stopped) = watch::channel(false);
        let worker = spawn_component_worker(keep(
            self.link.clone(),
            self.paused.clone(),
            settled,
            stopped,
        ));
        self.keeper = Some(Keeper {
            worker: Some(worker),
            settle,
            stopping,
        });
        Ok(())
    }

    /// Pauses the link checks; the Host calls no `handle` while paused and
    /// lets the one in flight settle first.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        self.paused.store(true, Ordering::Release);
        Ok(())
    }

    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused.store(false, Ordering::Release);
        if let Some(keeper) = &self.keeper {
            keeper
                .settle
                .send_modify(|version| *version = version.wrapping_add(1));
        }
        Ok(())
    }

    /// Stops the link keeper within the link timeout and the Stop deadline,
    /// then releases the connection and the mapping lock. The Host has
    /// already settled or dropped the in-flight `handle`. On expiry the
    /// keeper is kept and the error is retryable.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        let mut budget = self.config.limits.timeout();
        if let Some(remaining) = ctx.scope().remaining() {
            budget = budget.min(remaining);
        }
        self.release(budget).await?;
        Ok(())
    }

    /// Under `Erase`, removes the durable sender mapping, idempotently; a volatile
    /// sender owns nothing. The SDK disposes only a stopped reaction, whose
    /// Stop already released the mapping.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() {
            if let Some(mapping) = self.mapping()? {
                tokio::task::spawn_blocking(move || mapping.erase())
                    .await
                    .map_err(anyhow::Error::from)??;
            }
        }
        Ok(())
    }
}

#[async_trait]
impl SnapshotReader for BridgeReaction {
    /// Takes part of the producer's current contents: the first part of an
    /// activation begins them, later ones add to them.
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.config.profile == Profile::Volatile,
            "a durable bridge link carries no starting state; its input asks for none"
        );
        let rows = self.seed.get_or_insert_with(Rows::new);
        apply_operations(rows, input.envelope.changes().operations())
    }

    /// The producer's current contents are complete: the link carries them,
    /// or that the producer gives no starting state, and sends them at
    /// once.
    async fn complete_starting_state(&mut self, _port: &PortId) -> anyhow::Result<()> {
        let carried = match self.seed.take() {
            Some(rows) => Carried::Rows(rows),
            None if self.config.profile == Profile::Volatile => Carried::Absent,
            None => Carried::Unknown,
        };
        let mut link = self.link.lock().await;
        let link = link
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("bridge reaction is not started"))?;
        link.carried = carried;
        link.settled = None;
        if let Some(keeper) = &self.keeper {
            keeper
                .settle
                .send_modify(|version| *version = version.wrapping_add(1));
        }
        Ok(())
    }
}

#[async_trait]
impl PluginReaction for BridgeReaction {
    fn completion(&self) -> ReactionCompletion {
        self.config.completion()
    }

    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        (port.as_str() == "in").then_some(self as &mut dyn SnapshotReader)
    }

    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let mut link = self.link.lock().await;
        let link = link
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("bridge reaction is not started"))?;
        link.deliver(input).await
    }
}

/// Classifies a bridge failure for the graph's delivery-failure model: link
/// and connection failures are transient; a receiver that rejects this
/// input's content can never accept it; lost, conflicting or expired link
/// state ends the activation, because no retry of this input can repair it.
fn delivery_failure(error: BridgeError) -> anyhow::Error {
    if error.retryable() {
        DeliveryFailure::transient(error).into()
    } else if matches!(error.code, ErrorCode::Invalid | ErrorCode::Incompatible) {
        DeliveryFailure::permanent(error).into()
    } else {
        LifecycleError::terminal(error).into()
    }
}
