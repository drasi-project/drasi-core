// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Lifecycle-owned HTTP listener and snapshot-backed dashboard reaction.

use std::{
    collections::BTreeSet,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, RwLock as SyncRwLock,
    },
    time::Duration,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_network_common::{
    gate::RequestGate,
    security::{Authenticator, RateLimiter},
    server::{self, ServerOptions},
    wire,
};
use drasi_plugin_sdk::{
    contracts::{
        runtime::workers::{
            join_owned_worker_gracefully, spawn_owned_component_worker, WorkerCleanupError,
            WorkerCompletion,
        },
        sync::RwLockExt,
        ComponentDescriptor, DeliveryFailure, GraphChangeBatch, InputEnvelope, PortId,
        ReactionCompletion, ReactionOutputs, SnapshotReader,
    },
    lifecycle::{
        ApplyContext, ApplyError, Assessment, DisposeContext, LifecycleError, LifecycleResult,
        PauseContext, ResumeContext, StartContext, StopContext, StopMode,
    },
    update_planning,
    wire::{ApplyUpdateRequest, UpdateRequest},
    PluginComponent, PluginManagement, PluginReaction,
};
use serde_json::Value;
use tokio::{
    net::TcpListener,
    sync::{watch, RwLock},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config::{self, DashboardReactionConfig},
    dashboards::{Dashboard, Drafts},
    http::{self, Cors},
    snapshots::{Materialized, OutputRows, ReadFailure, Subscription},
};

/// A settings swap always replaces one whole, already validated value.
pub(crate) struct Live<T>(SyncRwLock<Arc<T>>);
impl<T> Live<T> {
    fn new(value: T) -> Self {
        Self(SyncRwLock::new(Arc::new(value)))
    }
    pub(crate) fn load(&self) -> Arc<T> {
        self.0.read_recover().clone()
    }
    fn store(&self, value: T) {
        *self.0.write_recover() = Arc::new(value);
    }
}

pub(crate) struct Settings {
    pub(crate) authenticator: Authenticator,
    pub(crate) allow_query_token: bool,
    pub(crate) cors: Cors,
    pub(crate) rate_limiter: Option<RateLimiter>,
    pub(crate) max_subscribers: usize,
    pub(crate) heartbeat: Duration,
    pub(crate) dashboards: Vec<Dashboard>,
    pub(crate) max_drafts: usize,
}

impl Settings {
    fn new(config: &DashboardReactionConfig) -> Result<Self> {
        let security = config.listener.security()?;
        Ok(Self {
            authenticator: Authenticator::new(security.auth_tokens),
            allow_query_token: config.allow_query_token,
            cors: Cors::from_config(&config.cors_allowed_origins),
            rate_limiter: security.rate_limit.map(RateLimiter::new),
            max_subscribers: config.max_subscribers,
            heartbeat: config.heartbeat(),
            dashboards: config.dashboards.clone(),
            max_drafts: config.max_draft_dashboards,
        })
    }
}

pub(crate) struct Activation {
    pub(crate) cancel: CancellationToken,
    pub(crate) gate: RequestGate,
    pub(crate) settings: Arc<Live<Settings>>,
    paused: watch::Sender<bool>,
    definitions: watch::Sender<u64>,
    pub(crate) sessions: Arc<AtomicUsize>,
    pub(crate) tasks: TaskTracker,
    pub(crate) outputs: Arc<ReactionOutputs>,
    pub(crate) view: Materialized,
    pub(crate) drafts: Arc<Drafts>,
    pub(crate) tls: bool,
}

impl Activation {
    fn new(
        settings: Arc<Live<Settings>>,
        outputs: ReactionOutputs,
        drafts: Arc<Drafts>,
        config: &DashboardReactionConfig,
        tls: bool,
    ) -> Self {
        let view = Materialized::new(
            outputs.aliases(),
            config.max_snapshot_rows,
            config.broadcast_capacity,
        );
        Self {
            cancel: CancellationToken::new(),
            gate: RequestGate::new(),
            settings,
            paused: watch::channel(false).0,
            definitions: watch::channel(0).0,
            sessions: Arc::default(),
            tasks: TaskTracker::new(),
            outputs: Arc::new(outputs),
            view,
            drafts,
            tls,
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.gate.is_paused()
    }
    pub(crate) fn paused(&self) -> watch::Receiver<bool> {
        self.paused.subscribe()
    }
    pub(crate) fn definitions(&self) -> watch::Receiver<u64> {
        self.definitions.subscribe()
    }
    pub(crate) fn definitions_changed(&self) {
        self.definitions
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }
    pub(crate) async fn subscribe(
        &self,
        aliases: &BTreeSet<String>,
    ) -> Result<Subscription, ReadFailure> {
        if self.cancel.is_cancelled() || self.is_paused() {
            return Err(ReadFailure::Interrupted);
        }
        self.view.subscribe(aliases.iter().map(String::as_str))
    }
    pub(crate) async fn read(&self, alias: &str) -> Result<OutputRows, ReadFailure> {
        if self.cancel.is_cancelled() || self.is_paused() {
            return Err(ReadFailure::Interrupted);
        }
        self.view
            .subscribe(std::iter::once(alias))?
            .snapshots
            .remove(alias)
            .ok_or(ReadFailure::UnknownOutput)
    }
}

struct Running {
    activation: Arc<Activation>,
    server: RwLock<Option<JoinHandle<Result<()>>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.activation.cancel.cancel();
        if let Some(server) = self.server.get_mut() {
            server.abort();
        }
    }
}

pub(crate) struct DashboardReaction {
    descriptor: ComponentDescriptor,
    config: DashboardReactionConfig,
    outputs: ReactionOutputs,
    settings: Arc<Live<Settings>>,
    drafts: Arc<Drafts>,
    running: Option<Running>,
    seeded: BTreeSet<String>,
}

impl DashboardReaction {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        config: DashboardReactionConfig,
        outputs: ReactionOutputs,
    ) -> Result<Self> {
        Ok(Self {
            descriptor,
            settings: Arc::new(Live::new(Settings::new(&config)?)),
            config,
            outputs,
            drafts: Arc::default(),
            running: None,
            seeded: BTreeSet::new(),
        })
    }

    fn activation(&self) -> Result<&Arc<Activation>> {
        let activation = &self
            .running
            .as_ref()
            .context("dashboard reaction is not running")?
            .activation;
        anyhow::ensure!(
            !activation.cancel.is_cancelled(),
            "dashboard listener stopped; cleanup required"
        );
        anyhow::ensure!(!activation.is_paused(), "dashboard reaction is paused");
        Ok(activation)
    }

    fn apply_input(&self, input: &InputEnvelope, replace: bool, snapshot: bool) -> Result<()> {
        let activation = self.activation()?;
        let output =
            wire::bound_output(input, &self.outputs).map_err(DeliveryFailure::permanent)?;
        let batch =
            GraphChangeBatch::from_envelope(&input.envelope).map_err(DeliveryFailure::permanent)?;
        activation
            .view
            .apply(
                output.alias,
                output.binding.component.as_str(),
                output.binding.port.as_str(),
                &batch,
                replace,
                snapshot,
            )
            // An incomplete view must never keep serving a success-shaped
            // snapshot, even when the graph's policy would otherwise skip.
            .map_err(|error| LifecycleError::terminal(error).into())
    }
}

#[async_trait]
impl PluginComponent for DashboardReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.config)?)
    }
    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);

    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if self.running.is_some() {
            return Err(
                anyhow::anyhow!("dashboard reaction is started or still needs cleanup").into(),
            );
        }
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        let security = self.config.listener.security()?;
        let tls = security
            .tls
            .as_ref()
            .map(|tls| tls.server_config(vec![b"h2".to_vec(), b"http/1.1".to_vec()]))
            .transpose()?;
        let address = SocketAddr::new(self.config.listener.ip()?, self.config.port);
        let listener = ctx
            .scope()
            .run(async {
                TcpListener::bind(address)
                    .await
                    .with_context(|| format!("bind dashboard listener to {address}"))
            })
            .await?;
        let address = listener
            .local_addr()
            .context("read dashboard listener address")?;
        let activation = Arc::new(Activation::new(
            self.settings.clone(),
            self.outputs.clone(),
            self.drafts.clone(),
            &self.config,
            tls.is_some(),
        ));
        let options = ServerOptions {
            tls,
            max_connections: self.config.listener.max_connections,
            header_read_timeout: self.config.listener.header_read_timeout(),
        };
        let router = http::router(activation.clone());
        let stopped = activation.cancel.clone();
        let running = self.running.insert(Running {
            activation,
            server: RwLock::new(None),
        });
        self.seeded.clear();
        if let Err(error) = spawn_owned_component_worker(&running.server, async move {
            let result =
                server::serve(listener, router, stopped.clone().cancelled_owned(), options).await;
            if !stopped.is_cancelled() {
                drasi_plugin_sdk::log::error!("dashboard listener ended unexpectedly: {result:?}");
            }
            stopped.cancel();
            result
        })
        .await
        {
            self.running = None;
            return Err(anyhow::Error::new(error).into());
        }
        drasi_plugin_sdk::log::info!("dashboard listener started at {address}");
        Ok(())
    }

    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        let activation = &self
            .running
            .as_ref()
            .context("dashboard reaction is not running")?
            .activation;
        activation.paused.send_replace(true);
        let outcome = activation
            .gate
            .pause(ctx.cancellation(), ctx.deadline(), || {})
            .await;
        if outcome.is_err() {
            activation.paused.send_replace(false);
        }
        outcome
    }
    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        let activation = &self
            .running
            .as_ref()
            .context("dashboard reaction is not running")?
            .activation;
        activation.gate.resume();
        activation.paused.send_replace(false);
        Ok(())
    }
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        let Some(running) = &mut self.running else {
            return Ok(());
        };
        running.activation.cancel.cancel();
        running.activation.tasks.close();
        if ctx.mode() == StopMode::Abort {
            if let Some(server) = running.server.get_mut() {
                server.abort();
            }
        }
        let deadline = ctx
            .deadline()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(30));
        match join_owned_worker_gracefully(
            running.server.get_mut(),
            deadline.saturating_duration_since(Instant::now()),
        )
        .await
        {
            Ok(WorkerCompletion::Completed(Err(error))) => {
                drasi_plugin_sdk::log::debug!("dashboard listener previously failed: {error:#}")
            }
            Err(error @ WorkerCleanupError::TimedOut { .. }) => {
                return Err(LifecycleError::retryable(error))
            }
            Err(WorkerCleanupError::Join(error)) if error.is_panic() => {
                drasi_plugin_sdk::log::debug!("dashboard listener previously panicked")
            }
            Err(error) => return Err(anyhow::Error::new(error).into()),
            _ => {}
        }
        if tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            running.activation.tasks.wait(),
        )
        .await
        .is_err()
        {
            return Err(LifecycleError::retryable(anyhow::anyhow!(
                "dashboard sessions are still closing"
            )));
        }
        self.running = None;
        Ok(())
    }
    async fn dispose(&mut self, _ctx: &DisposeContext) -> LifecycleResult {
        if self.running.is_some() {
            return Err(anyhow::anyhow!("dispose requires a stopped dashboard reaction").into());
        }
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for DashboardReaction {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        config::assess(request)
    }
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        let current = DashboardReactionConfig::parse(update.request.current.configuration.clone())
            .map_err(ApplyError::refused)?;
        update_planning::confirm_update(
            update,
            "dashboard reaction",
            current == self.config,
            || config::assess(&update.request).map_err(ApplyError::refused),
        )?;
        update_planning::ensure_plan_boundary(&update.plan, ctx.boundary())?;
        update_planning::instance_boundary(
            ctx.boundary(),
            "dashboard reaction",
            self.running.is_some(),
            self.running
                .as_ref()
                .is_some_and(|running| running.activation.is_paused()),
        )?;
        let proposed =
            DashboardReactionConfig::parse(update.request.proposed.configuration.clone())
                .map_err(ApplyError::refused)?;
        let settings = Settings::new(&proposed).map_err(ApplyError::refused)?;
        let changed = self.config.dashboards != proposed.dashboards
            || self.config.max_draft_dashboards != proposed.max_draft_dashboards;
        self.settings.store(settings);
        self.config = proposed;
        if changed {
            if let Some(running) = &self.running {
                running.activation.definitions_changed();
            }
        }
        Ok(())
    }
}

#[async_trait]
impl SnapshotReader for DashboardReaction {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> Result<()> {
        let stream = input.envelope.system().stream().to_string();
        let first = !self.seeded.contains(&stream);
        self.apply_input(&input, first, true)?;
        self.seeded.insert(stream);
        Ok(())
    }
    async fn complete_starting_state(&mut self, port: &PortId) -> Result<()> {
        anyhow::ensure!(port.as_str() == "in", "unknown dashboard snapshot port");
        self.activation()?.view.ready()
    }
}

#[async_trait]
impl PluginReaction for DashboardReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Accepted
    }
    fn snapshot_reader(&mut self, port: &PortId) -> Option<&mut dyn SnapshotReader> {
        (port.as_str() == "in").then_some(self as &mut dyn SnapshotReader)
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.apply_input(&input, false, false)
    }
}

pub(crate) struct SessionSlot(Arc<AtomicUsize>);
impl SessionSlot {
    pub(crate) fn acquire(count: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < limit).then_some(current + 1)
            })
            .ok()
            .map(|_| Self(count.clone()))
    }
}
impl Drop for SessionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
