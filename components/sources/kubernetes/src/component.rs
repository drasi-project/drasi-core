// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use drasi_kubernetes_common::{
    access, targets, ApiFailure, Selection, SharedClientProvider, Target,
};
use drasi_plugin_sdk::contracts::{
    runtime::{
        pause::{PauseControl, PauseGate},
        reconnect::{reconnect_loop, Reconnect, ReconnectStatus, Reconnection},
        workers::{
            join_owned_worker, own_component_worker, StopSignal, WorkerCleanupError,
            WorkerCompletion,
        },
    },
    sync::MutexExt,
    ComponentDescriptor, GraphProducerIdentity, OutputEnvelope, OutputReaders, PortId,
};
use drasi_plugin_sdk::lifecycle::{
    LifecycleError, LifecycleResult, PauseContext, ResumeContext, StartContext, StopContext,
};
use drasi_plugin_sdk::{wire::Scope, CredentialService, PluginComponent, PluginSource};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};

use crate::credentials::ActivationClient;
use crate::{
    config::KubernetesSourceConfig,
    worker::{Activation, CurrentView, Emitted, Item},
};

const STOP_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct KubernetesSource {
    descriptor: ComponentDescriptor,
    config: KubernetesSourceConfig,
    client: SharedClientProvider,
    scope: (String, String),
    emitted: Arc<Mutex<Emitted>>,
    sender: mpsc::Sender<Item>,
    receiver: mpsc::Receiver<Item>,
    pause: PauseControl,
    shutdown: StopSignal,
    worker: Option<JoinHandle<Result<()>>>,
    renewal: Option<CredentialService>,
}

impl KubernetesSource {
    pub(super) fn new(
        descriptor: ComponentDescriptor,
        config: KubernetesSourceConfig,
        scope: Option<&Scope>,
        client: SharedClientProvider,
        renewal: Option<CredentialService>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel(256);
        Self {
            descriptor,
            config,
            client,
            scope: scope
                .map(|scope| (scope.instance_id.to_string(), scope.graph_id.to_string()))
                .unwrap_or_else(|| ("standalone".into(), "standalone".into())),
            emitted: Arc::default(),
            sender,
            receiver,
            pause: PauseControl::new(),
            shutdown: StopSignal::default(),
            worker: None,
            renewal,
        }
    }
}

struct Preparation {
    client: kube::Client,
    selection: Selection,
    resolved: Option<Vec<Target>>,
    gate: PauseGate,
}

impl Reconnect for Preparation {
    fn pause_gate(&mut self) -> &mut PauseGate {
        &mut self.gate
    }
    fn is_transient(&self, error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<ApiFailure>()
            .is_some_and(|error| !error.is_fatal())
            || error.is::<tokio::time::error::Elapsed>()
    }
    async fn disconnect(&mut self) {
        self.resolved = None;
    }
    async fn reopen(&mut self) -> Result<()> {
        let resolved = targets::resolve(&self.client, &self.selection).await?;
        for target in &resolved {
            access::check(&self.client, &self.selection, target).await?;
        }
        self.resolved = Some(resolved);
        Ok(())
    }
    fn report(&mut self, _: ReconnectStatus) {}
}

#[async_trait]
impl PluginComponent for KubernetesSource {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        self.config.to_value()
    }
    fn output_readers(&self) -> OutputReaders {
        OutputReaders::new().with_snapshot(
            PortId::output(),
            Arc::new(CurrentView(self.emitted.clone())),
        )
    }
    // All pure checks happened at creation. Start owns all external I/O.
    drasi_plugin_sdk::passive_lifecycle!(initialize);

    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.worker.is_some() {
            return Err(LifecycleError::terminal(anyhow!(
                "Kubernetes source already started; Stop is required"
            )));
        }
        self.pause.reopen();
        self.pause.resume();
        let identity = GraphProducerIdentity::volatile(
            self.scope.0.clone(),
            self.scope.1.clone(),
            self.descriptor.id().clone(),
            self.config.stream.clone(),
            ctx.output_incarnation(&PortId::output())?,
        )?;
        let credentials = ctx.take_credentials();
        let activation_client = ActivationClient::new(
            self.client.clone(),
            self.config.connection.clone(),
            credentials,
            self.renewal.clone(),
        );
        let provider = activation_client.clone();
        let config = self.config.clone();
        let gate = self.pause.gate();
        let (client, resolved) = ctx
            .scope()
            .run(async move {
                let client = provider.connect().await?;
                let mut preparation = Preparation {
                    client,
                    selection: config.selection,
                    resolved: None,
                    gate,
                };
                if let Err(failure) = preparation.reopen().await {
                    reconnect_loop(
                        &mut preparation,
                        failure,
                        Reconnection {
                            database: "Kubernetes",
                            budget: Duration::from_millis(config.reconnect_budget_ms),
                            reopen_timeout: Duration::from_secs(10),
                            deliberate: false,
                        },
                    )
                    .await?;
                }
                Result::<_>::Ok((
                    preparation.client,
                    preparation
                        .resolved
                        .context("Kubernetes targets were not prepared")?,
                ))
            })
            .await
            .map_err(|error| {
                LifecycleError::from(drasi_kubernetes_common::errors::classify(error))
            })?;
        {
            let mut record = self
                .emitted
                .lock_checked("Kubernetes emitted image")
                .map_err(LifecycleError::terminal)?;
            if let Some(floor) = ctx.output_sequence_floors().get(&PortId::output()) {
                record.sequence = record.sequence.max(*floor);
            }
            record
                .begin(identity.clone())
                .map_err(LifecycleError::terminal)?;
        }
        own_component_worker(
            &mut self.worker,
            Activation {
                source: self.descriptor.id().to_string(),
                stream: self.config.stream.clone(),
                identity,
                selection: self.config.selection.clone(),
                client,
                targets: resolved,
                emitted: self.emitted.clone(),
                output: self.sender.clone(),
                gate: self.pause.gate(),
                shutdown: self.shutdown.arm(),
                reconnect_budget: Duration::from_millis(self.config.reconnect_budget_ms),
                activation_client,
            }
            .run(),
        )
        .map_err(LifecycleError::terminal)?;
        log::info!("Kubernetes source started");
        Ok(())
    }

    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        if self.worker.is_none() {
            return Ok(());
        }
        self.pause.pause(ctx.deadline(), ctx.cancellation()).await
    }
    async fn resume(&mut self, _: &ResumeContext) -> LifecycleResult {
        self.pause.resume();
        Ok(())
    }

    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        self.emitted.lock_recover().deactivate();
        self.shutdown.stop(ctx.mode());
        self.pause.close();
        let timeout = ctx.deadline().map_or(STOP_TIMEOUT, |deadline| {
            deadline.saturating_duration_since(tokio::time::Instant::now())
        });
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancellation().cancelled() => return Err(LifecycleError::cancelled()),
            outcome = join_owned_worker(&mut self.worker, timeout) => outcome,
        };
        match outcome {
            Ok(WorkerCompletion::Completed(Err(error))) => {
                log::debug!("Kubernetes watch had failed: {error:#}")
            }
            Ok(_) => {}
            Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                return Err(LifecycleError::retryable(error))
            }
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                log::debug!("Kubernetes watch had panicked: {error}")
            }
            Err(error) => return Err(LifecycleError::terminal(error)),
        }
        Ok(())
    }

    // Read-only watch owns no external state, under either disposal intent.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

#[async_trait]
impl PluginSource for KubernetesSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        match self.receiver.try_recv() {
            Ok(item) => item.map(Some),
            Err(mpsc::error::TryRecvError::Empty) if self.worker.is_none() => {
                anyhow::bail!("Kubernetes source is not running")
            }
            Err(_) => self
                .receiver
                .recv()
                .await
                .context("Kubernetes watch output closed")?
                .map(Some),
        }
    }
}

impl Drop for KubernetesSource {
    fn drop(&mut self) {
        self.emitted.lock_recover().deactivate();
        self.shutdown
            .stop(drasi_plugin_sdk::lifecycle::StopMode::Abort);
        self.pause.close();
        if let Some(worker) = &self.worker {
            worker.abort();
            log::warn!(
                "Kubernetes source {} dropped before awaited cleanup",
                self.descriptor.id()
            );
        }
    }
}
