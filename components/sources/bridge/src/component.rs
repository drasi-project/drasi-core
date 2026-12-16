// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use async_trait::async_trait;
use drasi_bridge_common::{
    receiver::{Observations, Receiver},
    transport::Listener,
    BridgeConfig, BridgeError, ErrorCode, LinkStatus, Profile, StartingState, TlsResource,
};
use drasi_plugin_sdk::contracts::{
    runtime::workers::{
        join_owned_worker_gracefully, panic_message, spawn_component_worker, WorkerCleanupError,
    },
    ComponentDescriptor, ComponentRole, OutputEnvelope, OutputReadError, OutputReaders,
    OutputSnapshot, PortId, SnapshotProvider,
};
use drasi_plugin_sdk::{
    lifecycle::{
        DisposeContext, InitializeContext, LifecycleError, LifecycleResult, PauseContext,
        ResumeContext, StartContext, StopContext, StopMode,
    },
    HostAdmission, PluginComponent, PluginSource,
};
use futures::FutureExt;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

/// The receiver's two I/O workers, one per listener.
#[derive(Debug, Clone, Copy)]
enum WorkerRole {
    Data,
    Control,
}

impl WorkerRole {
    fn name(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Control => "control",
        }
    }

    async fn listen(
        self,
        receiver: Arc<Receiver>,
        listener: Listener,
    ) -> drasi_bridge_common::Result<()> {
        match self {
            Self::Data => receiver.listen_data(listener).await,
            Self::Control => receiver.listen_control(listener).await,
        }
    }
}

struct Runtime {
    receiver: Arc<Receiver>,
    queue: Option<mpsc::Receiver<OutputEnvelope>>,
    data: Option<JoinHandle<()>>,
    control: Option<JoinHandle<()>>,
    failures: watch::Receiver<Option<BridgeError>>,
}

/// The receiving endpoint. Construction binds nothing; Start binds the data
/// and control listeners and Stop joins their workers.
pub struct BridgeSource {
    config: BridgeConfig,
    graph_id: String,
    descriptor: ComponentDescriptor,
    admission: Option<HostAdmission>,
    observations: Arc<Observations>,
    starting: Arc<StartingState>,
    runtime: Option<Runtime>,
    /// The incarnation the host assigned this object's output and how many
    /// activations began a receiver numbering in its reserved block.
    incarnations: (u64, u64),
}

/// The source's output snapshot: the producer's current contents the link
/// carries, the starting state of its subscribers. A durable link carries none.
struct CurrentContents {
    starting: Arc<StartingState>,
    dataset: String,
    profile: Profile,
}

#[async_trait]
impl SnapshotProvider for CurrentContents {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        if self.profile == Profile::Durable {
            return Err(OutputReadError::invalid(
                "a durable bridge link carries no starting state",
            ));
        }
        self.starting.snapshot(&self.dataset).await
    }
}

impl BridgeSource {
    /// Creates the receiving endpoint; `admission` is the Host's admission
    /// service, required by a durable link and refused by a volatile one.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is not a valid receiver
    /// configuration, `graph_id` is not a valid identifier, or `admission`
    /// does not match the profile.
    pub fn new(
        config: BridgeConfig,
        graph_id: String,
        admission: Option<HostAdmission>,
    ) -> anyhow::Result<Self> {
        config.validate_role(ComponentRole::Source)?;
        let descriptor = config.descriptor(ComponentRole::Source)?;
        drasi_bridge_common::config::identifier(&graph_id)?;
        anyhow::ensure!(
            (config.profile == Profile::Durable) == admission.is_some(),
            "durable source requires admission; volatile source forbids it"
        );
        if let Some(admission) = &admission {
            let identity = admission.identity();
            // The journal's durability, subscribers and producer bound are
            // the Host's admission binding; only its scope is visible here.
            anyhow::ensure!(
                identity.component_id() == &config.receiver_endpoint
                    && identity.construction_scope() == config.receiver_instance
                    && identity.graph_id() == graph_id
                    && identity.stream() == &config.stream,
                "admission service scope, stream or component does not match bridge source"
            );
        }
        Ok(Self {
            config,
            graph_id,
            descriptor,
            admission,
            observations: Arc::new(Observations::default()),
            starting: Arc::new(StartingState::default()),
            runtime: None,
            incarnations: (0, 0),
        })
    }

    /// Returns the link's current status.
    pub fn status(&self) -> LinkStatus {
        self.observations.snapshot()
    }

    fn tls(&self) -> anyhow::Result<Option<Arc<TlsResource>>> {
        let Some(recipe) = &self.config.tls else {
            return Ok(None);
        };
        let tls = recipe.resolve(Path::new("."))?;
        tls.validate_role(true)?;
        Ok(Some(tls))
    }

    /// Joins every worker within `budget`. Unjoined workers stay owned, so a
    /// retried Stop finishes the join.
    async fn join(&mut self, budget: Duration) -> LifecycleResult {
        let Some(runtime) = &mut self.runtime else {
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + budget;
        for worker in [&mut runtime.data, &mut runtime.control] {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match join_owned_worker_gracefully(worker, remaining).await {
                Ok(_) => {}
                Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                    return Err(LifecycleError::retryable(
                        anyhow::Error::new(error)
                            .context("bridge workers did not finish before the stop deadline"),
                    ))
                }
                // The worker reports its own failures; a join failure is a
                // panic that escaped it.
                Err(error) => {
                    return Err(anyhow::Error::new(error)
                        .context("bridge worker failed")
                        .into())
                }
            }
        }
        self.runtime = None;
        Ok(())
    }
}

#[async_trait]
impl PluginComponent for BridgeSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    /// The settings it was given: without the one it learns from the graph.
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(self.config.settings(ComponentRole::Source))
    }

    fn output_readers(&self) -> OutputReaders {
        OutputReaders::new().with_snapshot(
            PortId::output(),
            Arc::new(CurrentContents {
                starting: self.starting.clone(),
                dataset: self.config.stream.to_string(),
                profile: self.config.profile,
            }),
        )
    }

    /// Does nothing: configuration parsing validated the TLS recipe, and
    /// nothing waits for the Host.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        Ok(())
    }

    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if self.runtime.is_some() {
            return Err(LifecycleError::terminal(anyhow::anyhow!(
                "previous bridge workers must be stopped and joined before restart"
            )));
        }
        let tls = self.tls()?;
        let timeout = self.config.limits.timeout();
        let bind = async {
            let data = Listener::bind(&self.config.transport, false, tls.clone(), timeout).await?;
            let control =
                Listener::bind(&self.config.transport, true, tls.clone(), timeout).await?;
            drasi_bridge_common::Result::Ok((data, control))
        };
        let (data, control) = ctx
            .scope()
            .run(async {
                bind.await
                    .map_err(|error| LifecycleError::from(anyhow::Error::from(error)))
            })
            .await?;
        let (send, receive) = if self.config.profile == Profile::Volatile {
            let (send, receive) = mpsc::channel(self.config.limits.queue_capacity);
            (Some(send), Some(receive))
        } else {
            (None, None)
        };
        self.observations.stopping.store(false, Ordering::Release);
        self.observations.generation.store(0, Ordering::Release);
        self.observations
            .connected_generation
            .store(0, Ordering::Release);
        self.observations.in_flight.store(false, Ordering::Release);
        self.observations
            .unknown_sequence
            .store(0, Ordering::Release);
        self.observations.accepted.store(0, Ordering::Release);
        self.starting.continue_after(
            ctx.output_sequence_floors()
                .get(&PortId::output())
                .copied()
                .unwrap_or(0),
        );
        // Each activation's receiver is a new numbering: the next incarnation
        // of the block the host reserved for this object.
        let assigned = ctx.output_incarnation(&PortId::output())?;
        if self.incarnations.0 != assigned {
            self.incarnations = (assigned, 0);
        }
        if self.incarnations.1 >= drasi_plugin_sdk::contracts::INCARNATION_BLOCK {
            return Err(anyhow::anyhow!(
                "the bridge source began every numbering the host reserved for it; recreate it"
            )
            .into());
        }
        let incarnation = self.incarnations.0 + self.incarnations.1;
        self.incarnations.1 += 1;
        let receiver = Receiver::new(
            self.config.contract(true),
            &self.graph_id,
            incarnation,
            self.admission.clone(),
            send,
            self.observations.clone(),
            self.starting.clone(),
        )?;
        let (failures, failure_receiver) = watch::channel(None);
        let spawn = |role: WorkerRole, listener: Listener| {
            let receiver = receiver.clone();
            let admission = self.admission.clone();
            let failures = failures.clone();
            spawn_component_worker(async move {
                let listening = std::panic::AssertUnwindSafe(role.listen(receiver, listener));
                let failure = match listening.catch_unwind().await {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error),
                    Err(payload) => Some(BridgeError::new(
                        ErrorCode::Closed,
                        format!(
                            "bridge {} worker panicked: {}",
                            role.name(),
                            panic_message(payload.as_ref())
                        ),
                    )),
                };
                if let Some(failure) = failure {
                    if let Some(admission) = admission {
                        let reason = format!(
                            "{:#}",
                            anyhow::Error::new(failure.clone())
                                .context(format!("bridge {} worker failed", role.name()))
                        );
                        let _ = admission.report_failure(&reason);
                    }
                    failures.send_replace(Some(failure));
                }
            })
        };
        let data = spawn(WorkerRole::Data, data);
        let control = spawn(WorkerRole::Control, control);
        self.runtime = Some(Runtime {
            receiver,
            queue: receive,
            data: Some(data),
            control: Some(control),
            failures: failure_receiver,
        });
        Ok(())
    }

    /// Refuses new data with a retryable `Busy` and waits for any admission
    /// in flight. Receipt and control requests stay live, and frames already
    /// admitted stay in the queue or journal for delivery after Resume.
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        let Some(runtime) = &self.runtime else {
            return Ok(());
        };
        let receiver = runtime.receiver.clone();
        let settled = async {
            match ctx.deadline() {
                Some(deadline) => tokio::time::timeout_at(deadline, receiver.pause())
                    .await
                    .is_ok(),
                None => {
                    receiver.pause().await;
                    true
                }
            }
        };
        let outcome = ctx
            .scope()
            .run(async {
                if settled.await {
                    Ok(())
                } else {
                    Err(LifecycleError::retryable(anyhow::anyhow!(
                        "bridge admission in flight did not finish before the pause deadline"
                    )))
                }
            })
            .await;
        if outcome.is_err() {
            runtime.receiver.resume();
        }
        outcome
    }

    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        if let Some(runtime) = &self.runtime {
            runtime.receiver.resume();
        }
        Ok(())
    }

    /// `Drain` stops taking connections and frames, lets the admission in
    /// flight complete and answer, and joins the workers; `Abort` cancels
    /// them at once. Both join within the hook's deadline, bounded by the
    /// link timeout; workers still running then stay owned, and a later Stop
    /// finishes the join.
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        let Some(runtime) = &self.runtime else {
            return Ok(());
        };
        self.observations.stopping.store(true, Ordering::Release);
        let receiver = runtime.receiver.clone();
        match ctx.mode() {
            StopMode::Drain => receiver.drain(),
            StopMode::Abort => {
                receiver.cancel.cancel();
                self.starting.end();
            }
        }
        let mut budget = self.config.limits.timeout();
        if let Some(remaining) = ctx.scope().remaining() {
            budget = budget.min(remaining);
        }
        ctx.scope().run(self.join(budget)).await?;
        // The admission a Drain let finish has updated the starting state.
        receiver.cancel.cancel();
        self.starting.end();
        Ok(())
    }

    /// Does nothing, erasing too: the source owns no state, and the Host
    /// erases the admission journal it keeps.
    async fn dispose(&mut self, _: &DisposeContext) -> LifecycleResult {
        Ok(())
    }
}

#[async_trait]
impl PluginSource for BridgeSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        let runtime = self
            .runtime
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("bridge source is not started"))?;
        let queue = runtime.queue.as_mut().ok_or_else(|| {
            anyhow::anyhow!("durable source must be driven through source admission")
        })?;
        loop {
            if let Some(failure) = runtime.failures.borrow().as_ref() {
                return Err(anyhow::Error::new(failure.clone()).context("bridge worker failed"));
            }
            tokio::select! {
                biased;
                _ = runtime.receiver.cancel.cancelled() => anyhow::bail!("bridge source stopped; EOF is not exhaustion"),
                changed = runtime.failures.changed() => { changed?; }
                envelope = queue.recv() => {
                    let envelope = envelope.ok_or_else(|| anyhow::anyhow!("bridge ingress closed unexpectedly"))?;
                    runtime.receiver.dequeued(envelope.envelope.system().sequence());
                    return Ok(Some(envelope));
                },
            }
        }
    }
}

impl Drop for BridgeSource {
    fn drop(&mut self) {
        if let Some(runtime) = &self.runtime {
            runtime.receiver.cancel.cancel();
        }
    }
}
