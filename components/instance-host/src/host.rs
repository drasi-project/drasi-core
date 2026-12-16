// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::{MutexExt, RwLockExt};
use std::{
    collections::BTreeMap,
    io::Read,
    os::unix::{
        fs::{FileTypeExt, PermissionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    thread::JoinHandle,
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use drasi_bridge_common::{BridgeConfig, BridgeEndpointControl, IngressCut};
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::{
    graph::{
        ComponentHealth, ComponentLifecycle, ComponentRole, GraphSelection, GraphState,
        RealizationState,
    },
    management::{isolation, ApplyOptions, DesiredInstance, SeedOutcome},
    DrasiLib,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{sync::mpsc, task::JoinSet};
use uuid::Uuid;

use crate::{
    config::{HostConfig, ResolvedStage, MAX_MANIFEST_BYTES},
    isolation::ChildInstances,
    platform,
    protocol::{
        self, ControlCommand, ControlReply, ControlRequest, ControlResponse, Credentials,
        OperationPhase, OperationStatus,
    },
    state::{self, StateDirectory},
    supervisor::{bounded, now_ms, ChildEnvironment, ChildObservation, ChildSupervisor, Launch},
    InstanceResources, CONTROL_VERSION,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPhase {
    Booting,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    CleanupRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentObservation {
    pub id: String,
    pub generation: u64,
    pub operation: u64,
    pub realization: String,
    pub lifecycle: String,
    pub health: String,
    pub started: bool,
    pub exhausted: bool,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostObservation {
    pub version: u32,
    pub instance_id: String,
    pub generation: Uuid,
    pub pid: u32,
    pub manifest_fingerprint: String,
    pub state_dir: PathBuf,
    pub phase: HostPhase,
    pub ready: bool,
    pub healthy: bool,
    pub graph_state: Option<String>,
    pub graph_revision: Option<u64>,
    pub configuration_revision: Option<u64>,
    pub configuration_persistent: bool,
    pub observed_at_ms: u64,
    pub loaded_plugins: Vec<String>,
    pub components: Vec<ComponentObservation>,
    pub children: Vec<ChildObservation>,
    pub error: Option<String>,
    #[serde(default)]
    pub observation_truncated: bool,
    #[serde(default)]
    pub stop_cuts: BTreeMap<String, IngressCut>,
}

struct State {
    phase: HostPhase,
    error: Option<String>,
    plugins: Vec<String>,
    stop_cuts: BTreeMap<String, IngressCut>,
    prepared_shutdown: bool,
}

struct Operation {
    id: Uuid,
    command: ControlCommand,
}

struct RecordedOperation {
    fingerprint: String,
    status: OperationStatus,
}

struct Shared {
    config: HostConfig,
    /// What the parent gave this instance, when it is the child instance
    /// of an isolation group.
    environment: Option<ChildEnvironment>,
    credentials: Credentials,
    core: RwLock<Option<Arc<DrasiLib>>>,
    resources: RwLock<Option<Arc<InstanceResources>>>,
    state: Mutex<State>,
    supervisor: ChildSupervisor,
    operations: Mutex<BTreeMap<Uuid, RecordedOperation>>,
    requests: mpsc::Sender<Operation>,
    server_stop: AtomicBool,
    allow_force_exit: bool,
}

impl Shared {
    fn core(&self) -> Result<Arc<DrasiLib>> {
        self.core
            .read_recover()
            .clone()
            .context("normal DrasiLib has not initialized; inspect host error")
    }

    fn phase(&self, phase: HostPhase, error: Option<String>) {
        let mut state = self.state.lock_recover();
        state.phase = phase;
        if error.is_some() {
            state.error = error.map(|value| bounded(&value, self.config.runtime.diagnostic_bytes));
        }
    }

    fn status(&self) -> HostObservation {
        let state = self.state.lock_recover();
        let mut observation = HostObservation {
            version: CONTROL_VERSION,
            instance_id: self.config.instance_id.clone(),
            generation: self.credentials.generation,
            pid: std::process::id(),
            manifest_fingerprint: self.credentials.manifest_fingerprint.clone(),
            state_dir: self.config.state_dir.clone(),
            phase: state.phase,
            ready: false,
            healthy: false,
            graph_state: None,
            graph_revision: None,
            configuration_revision: None,
            configuration_persistent: false,
            observed_at_ms: now_ms(),
            loaded_plugins: state.plugins.clone(),
            components: Vec::new(),
            children: self.supervisor.observations(),
            error: state.error.clone(),
            observation_truncated: false,
            stop_cuts: state.stop_cuts.clone(),
        };
        drop(state);
        let Ok(core) = self.core() else {
            return observation;
        };
        observation.configuration_persistent = core.configuration_is_persistent();
        let mut isolated: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let required = match core.desired_configuration() {
            Ok(configuration) => {
                observation.configuration_revision = Some(configuration.revision);
                for component in &configuration.desired.topology.components {
                    let id = component.descriptor.id();
                    if let Some(group) = isolation::group_of(&configuration.desired, id) {
                        isolated
                            .entry(group.to_owned())
                            .or_default()
                            .push(id.to_string());
                    }
                }
                Some(
                    isolation::share(&configuration.desired, None)
                        .topology
                        .components
                        .into_iter()
                        .map(|component| {
                            (
                                component.descriptor.id().clone(),
                                component.lifecycle.auto_start,
                            )
                        })
                        .collect::<BTreeMap<_, _>>(),
                )
            }
            Err(error) => {
                observation.error = Some(bounded(
                    &error.to_string(),
                    self.config.runtime.diagnostic_bytes,
                ));
                None
            }
        };
        let Ok(control) = core.graph_control() else {
            return observation;
        };
        let actual = control.observed();
        let desired = control.desired_snapshot();
        observation.graph_state = Some(format!("{:?}", control.state()));
        observation.graph_revision = Some(actual.revision.0);
        let mut healthy = !matches!(
            control.state(),
            GraphState::Failed | GraphState::CleanupRequired | GraphState::Cancelled
        );
        let mut ready = actual.components.len() == desired.nodes.len()
            && required.as_ref().is_some_and(|required| {
                required.keys().all(|id| actual.components.contains_key(id))
            });
        for (id, component) in &actual.components {
            let failure = component.failure.as_ref().map(|failure| {
                bounded(
                    &format!("{:?}: {}", failure.phase, failure.cause),
                    self.config.runtime.diagnostic_bytes,
                )
            });
            let requested = required
                .as_ref()
                .and_then(|required| required.get(id))
                .copied()
                .unwrap_or(false);
            if failure.is_some()
                || matches!(
                    component.health,
                    ComponentHealth::Degraded | ComponentHealth::Unavailable
                )
            {
                healthy = false;
            }
            if requested
                && !(component.realization == RealizationState::Created
                    && component.started
                    && !matches!(
                        component.health,
                        ComponentHealth::Degraded | ComponentHealth::Unavailable
                    )
                    && matches!(
                        component.lifecycle,
                        ComponentLifecycle::Running | ComponentLifecycle::Quiesced
                    ))
            {
                ready = false;
            }
            observation.components.push(ComponentObservation {
                id: id.to_string(),
                generation: component.generation.0,
                operation: component.operation.0,
                realization: format!("{:?}", component.realization),
                lifecycle: format!("{:?}", component.lifecycle),
                health: format!("{:?}", component.health),
                started: component.started,
                exhausted: component.exhausted,
                failure,
            });
        }
        for resource in actual.resources.values() {
            healthy &= resource.failure.is_none();
            ready &= resource.realization == drasi_lib::graph::ResourceRealization::Created;
        }
        // The components of an isolation group are reported from its child
        // instance, and as failed while the child does not run (4.6).
        for (group, ids) in isolated {
            let child = observation
                .children
                .iter()
                .find(|child| child.group == group)
                .cloned();
            let running = child
                .as_ref()
                .is_some_and(|child| !child.reaped && !child.stale);
            for id in ids {
                let reported = child
                    .as_ref()
                    .and_then(|child| child.last_known.as_ref())
                    .and_then(|host| host.components.iter().find(|component| component.id == id))
                    .filter(|_| running)
                    .cloned();
                let component = reported.unwrap_or_else(|| ComponentObservation {
                    id,
                    generation: 0,
                    operation: 0,
                    realization: "Unknown".into(),
                    lifecycle: "Unknown".into(),
                    health: "Unavailable".into(),
                    started: false,
                    exhausted: false,
                    failure: Some(match &child {
                        Some(child) => format!(
                            "isolation group `{group}`: its child instance is not running ({:?}{})",
                            child.phase,
                            child
                                .error
                                .as_deref()
                                .map(|error| format!(": {error}"))
                                .unwrap_or_default()
                        ),
                        None => {
                            format!("isolation group `{group}`: its child instance has not started")
                        }
                    }),
                });
                if component.failure.is_some() {
                    healthy = false;
                }
                ready &= component.started && component.failure.is_none();
                observation.components.push(component);
            }
        }
        healthy &= actual
            .relationships
            .values()
            .all(|relationship| relationship.failure.is_none());
        observation.healthy =
            healthy && matches!(observation.phase, HostPhase::Running | HostPhase::Stopped);
        observation.ready = ready && observation.healthy && observation.phase == HostPhase::Running;
        if observation.phase == HostPhase::Running && !healthy {
            observation.phase = HostPhase::Failed;
            if observation.error.is_none() {
                observation.error = observation
                    .components
                    .iter()
                    .find_map(|component| component.failure.clone())
                    .or_else(|| {
                        Some("DrasiLib reports unhealthy component or resource ownership".into())
                    });
            }
        }
        Self::bound_observation(
            &mut observation,
            self.config.runtime.max_control_frame_bytes / 2,
        );
        observation
    }

    fn record(&self, id: Uuid, command: &ControlCommand) -> Result<bool> {
        let fingerprint = crate::config::digest(&serde_json::to_vec(command)?);
        let mut operations = self.operations.lock_recover();
        if let Some(record) = operations.get(&id) {
            ensure!(
                record.fingerprint == fingerprint,
                "control request ID was reused with different content"
            );
            return Ok(false);
        }
        ensure!(
            operations.len() < self.config.runtime.max_control_operations,
            "control operation ledger is full; entries are not silently forgotten or replayed"
        );
        operations.insert(
            id,
            RecordedOperation {
                fingerprint,
                status: OperationStatus {
                    id,
                    phase: OperationPhase::Accepted,
                    result: None,
                    error: None,
                },
            },
        );
        Ok(true)
    }

    fn operation(
        &self,
        id: Uuid,
        phase: OperationPhase,
        result: Option<serde_json::Value>,
        error: Option<String>,
    ) {
        if let Some(operation) = self.operations.lock_recover().get_mut(&id) {
            operation.status.phase = phase;
            operation.status.result = result.map(|value| {
                if serde_json::to_vec(&value).is_ok_and(|bytes| bytes.len() <= self.config.runtime.max_control_frame_bytes / 2) {
                    value
                } else {
                    serde_json::json!({"result_unavailable":"operation result exceeds the bounded control response budget"})
                }
            });
            operation.status.error =
                error.map(|value| bounded(&value, self.config.runtime.diagnostic_bytes));
        }
    }

    fn bound_observation(observation: &mut HostObservation, budget: usize) {
        let oversized = |value: &HostObservation| {
            serde_json::to_vec(value).map_or(true, |bytes| bytes.len() > budget)
        };
        if !oversized(observation) {
            return;
        }
        observation.observation_truncated = true;
        for child in &mut observation.children {
            if let Some(previous) = &mut child.last_known {
                previous.components.clear();
                previous.children.clear();
                previous.observation_truncated = true;
            }
        }
        while oversized(observation) && !observation.components.is_empty() {
            observation
                .components
                .truncate(observation.components.len() / 2);
        }
        if oversized(observation) {
            for child in &mut observation.children {
                child.last_known = None;
            }
        }
    }

    async fn dispatch(self: &Arc<Self>, request: &ControlRequest) -> Result<ControlReply> {
        self.credentials.authorize(request)?;
        match &request.command {
            ControlCommand::Hello => Ok(ControlReply::Hello {
                runtime: "drasi-lib".into(),
                package_version: env!("CARGO_PKG_VERSION").into(),
                capabilities: vec![
                    "plugin-management-v1".into(),
                    "owned-local-children-v1".into(),
                    "ordered-composition-stop-v1".into(),
                ],
            }),
            ControlCommand::Status => Ok(ControlReply::Status {
                observation: Box::new(self.status()),
            }),
            ControlCommand::Configuration => Ok(ControlReply::Configuration {
                configuration: self.core()?.desired_configuration()?,
            }),
            ControlCommand::Operation { operation_id } => {
                let operation = self
                    .operations
                    .lock_recover()
                    .get(operation_id)
                    .context("unknown control operation; no completion can be inferred")?
                    .status
                    .clone();
                Ok(ControlReply::Operation { operation })
            }
            ControlCommand::ForceExit => {
                ensure!(
                    self.allow_force_exit,
                    "force-exit is available only to the owning generic executable"
                );
                platform::kill_instance()
            }
            ControlCommand::ForceChild { group, generation } => {
                if self.record(request.request_id, &request.command)? {
                    self.operation(request.request_id, OperationPhase::Running, None, None);
                    // This runs on the independent control executor, not a
                    // potentially blocked graph operation executor.
                    let result = self.supervisor.force(group, *generation).await;
                    match result {
                        Ok(observation) => self.operation(
                            request.request_id,
                            OperationPhase::Completed,
                            Some(serde_json::to_value(observation)?),
                            None,
                        ),
                        Err(error) => self.operation(
                            request.request_id,
                            OperationPhase::Incomplete,
                            None,
                            Some(format!("{error:#}")),
                        ),
                    }
                }
                Ok(ControlReply::Accepted {
                    operation_id: request.request_id,
                })
            }
            command => {
                if self.record(request.request_id, command)?
                    && self
                        .requests
                        .try_send(Operation {
                            id: request.request_id,
                            command: command.clone(),
                        })
                        .is_err()
                {
                    self.operations.lock_recover().remove(&request.request_id);
                    anyhow::bail!(
                        "host operation queue is full or closed; request was not accepted"
                    );
                }
                Ok(ControlReply::Accepted {
                    operation_id: request.request_id,
                })
            }
        }
    }
}

struct ControlThread {
    shared: Arc<Shared>,
    join: Option<JoinHandle<Result<()>>>,
}

impl ControlThread {
    fn start(shared: Arc<Shared>, listener: UnixListener) -> Result<Self> {
        listener.set_nonblocking(true)?;
        let server = shared.clone();
        let join = std::thread::Builder::new()
            .name("drasi-instance-control".into())
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(serve(server, listener))
            })?;
        Ok(Self {
            shared,
            join: Some(join),
        })
    }

    fn finish(&mut self) -> Result<()> {
        self.shared.server_stop.store(true, Ordering::Release);
        if let Some(thread) = self.join.take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("control thread panicked"))??;
        }
        Ok(())
    }
}

impl Drop for ControlThread {
    fn drop(&mut self) {
        self.shared.server_stop.store(true, Ordering::Release);
        self.shared.supervisor.request_emergency_cleanup();
        if let Some(thread) = self.join.take() {
            let _ = thread.join();
        }
    }
}

async fn serve(shared: Arc<Shared>, listener: UnixListener) -> Result<()> {
    let listener = tokio::net::UnixListener::from_std(listener)?;
    let mut connections = JoinSet::new();
    loop {
        if shared.server_stop.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            accepted = listener.accept(), if connections.len() < shared.config.runtime.max_control_connections => {
                let (mut socket, _) = accepted?;
                let shared = shared.clone();
                connections.spawn(async move {
                    let timeout = Duration::from_millis(shared.config.runtime.peer_timeout_ms);
                    let request: ControlRequest = tokio::time::timeout(timeout, protocol::read_async(&mut socket, shared.config.runtime.max_control_frame_bytes)).await??;
                    let result = shared.dispatch(&request).await;
                    let response = ControlResponse {
                        version: CONTROL_VERSION, instance_id: shared.config.instance_id.clone(),
                        generation: shared.credentials.generation, request_id: request.request_id,
                        reply: result.as_ref().ok().cloned(),
                        error: result.err().map(|error| bounded(&format!("{error:#}"), shared.config.runtime.diagnostic_bytes)),
                    };
                    tokio::time::timeout(timeout, protocol::write_async(&mut socket, &response, shared.config.runtime.max_control_frame_bytes)).await??;
                    Ok::<_, anyhow::Error>(())
                });
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
            _ = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
    Ok(())
}

/// Hosts the DrasiLib instance described by `config` on the caller's runtime
/// until it is stopped through its control channel.
///
/// The caller must honor the manifest's executor budget. Dropping the future
/// requests emergency cleanup of owned child instances; only a successful stop
/// operation proves graceful completion.
///
/// # Errors
///
/// Returns an error if the manifest cannot be realized (plugins, providers or
/// the graph fail to load), the state directory cannot be locked, or the
/// instance fails or stops uncleanly.
pub async fn run(config: HostConfig, credentials: Credentials, executable: PathBuf) -> Result<()> {
    run_inner(config, None, credentials, executable, false).await
}

async fn run_inner(
    config: HostConfig,
    environment: Option<ChildEnvironment>,
    credentials: Credentials,
    executable: PathBuf,
    allow_force_exit: bool,
) -> Result<()> {
    config.validate()?;
    credentials.validate(&config)?;
    let directory = Arc::new(StateDirectory::acquire(
        &config.state_dir,
        &config.instance_id,
    )?);
    if credentials.endpoint.exists() {
        ensure!(
            std::fs::symlink_metadata(&credentials.endpoint)?
                .file_type()
                .is_socket(),
            "control path is not a stale Unix socket"
        );
        std::fs::remove_file(&credentials.endpoint)?;
    }
    let listener = UnixListener::bind(&credentials.endpoint)?;
    std::fs::set_permissions(
        &credentials.endpoint,
        std::fs::Permissions::from_mode(0o600),
    )?;
    state::atomic_json(&directory.path().join("control.json"), &credentials)?;
    let supervisor = ChildSupervisor::new(
        executable,
        config.state_dir.clone(),
        config.instance_id.clone(),
        config.runtime.clone(),
    )?;
    supervisor.retain_parent_lease(directory.clone());
    let (send, mut receive) = mpsc::channel(32);
    let shared = Arc::new(Shared {
        config,
        environment,
        credentials,
        core: RwLock::new(None),
        resources: RwLock::new(None),
        state: Mutex::new(State {
            phase: HostPhase::Booting,
            error: None,
            plugins: Vec::new(),
            stop_cuts: BTreeMap::new(),
            prepared_shutdown: false,
        }),
        supervisor,
        operations: Mutex::new(BTreeMap::new()),
        requests: send,
        server_stop: AtomicBool::new(false),
        allow_force_exit,
    });
    let mut control = ControlThread::start(shared.clone(), listener)?;
    let initialization = initialize(&shared);
    tokio::pin!(initialization);
    let initialized = match tokio::time::timeout(
        Duration::from_millis(shared.config.runtime.startup_timeout_ms),
        &mut initialization,
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            shared.phase(HostPhase::CleanupRequired, Some("initialization deadline elapsed; initialization future and process ownership remain retained".into()));
            initialization.await
        }
    };
    if let Err(error) = initialized {
        shared.phase(
            HostPhase::Failed,
            Some(format!("initialize normal DrasiLib: {error:#}")),
        );
    }
    state::atomic_json(
        &directory.path().join("last-observation.json"),
        &shared.status(),
    )?;
    while let Some(operation) = receive.recv().await {
        shared.operation(operation.id, OperationPhase::Running, None, None);
        let stopping = matches!(operation.command, ControlCommand::StopTree);
        let execution = execute(&shared, operation.id, operation.command);
        tokio::pin!(execution);
        let result = match tokio::time::timeout(
            Duration::from_millis(shared.config.runtime.operation_timeout_ms),
            &mut execution,
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                shared.operation(
                    operation.id,
                    OperationPhase::Incomplete,
                    None,
                    Some(
                        "deadline elapsed; the accepted operation and its cleanup remain owned"
                            .into(),
                    ),
                );
                shared.phase(HostPhase::CleanupRequired, Some("operation remains in progress after its deadline; no channels were forcibly closed".into()));
                execution.await
            }
        };
        let completed = result.is_ok();
        match result {
            Ok(value) => {
                shared.operation(operation.id, OperationPhase::Completed, Some(value), None)
            }
            Err(error) => {
                shared.operation(
                    operation.id,
                    OperationPhase::Failed,
                    None,
                    Some(format!("{error:#}")),
                );
                if stopping {
                    shared.phase(
                        HostPhase::CleanupRequired,
                        Some(format!("composition stop incomplete: {error:#}")),
                    );
                }
            }
        }
        state::atomic_json(
            &directory.path().join("last-observation.json"),
            &shared.status(),
        )?;
        if stopping && completed {
            shared.supervisor.close().await?;
            // An accepted operation is independently queryable before endpoint
            // retirement. The owner also verifies the actual successful exit.
            tokio::time::sleep(Duration::from_millis(100)).await;
            control.finish()?;
            std::fs::remove_file(&shared.credentials.endpoint)?;
            return Ok(());
        }
    }
    anyhow::bail!("host operation owner exited without successful shutdown")
}

/// Host resources with the manifest's provider instances. The RocksDB state
/// store is statically linked and shares the host's memory budget; secret stores and
/// identity providers come from the allowlisted plugins already registered.
/// Secret stores are constructed first, since other providers may
/// reference them by name.
pub(crate) async fn provider_resources(
    config: &HostConfig,
    plugins: &mut PluginRegistry,
    middleware: drasi_core::middleware::MiddlewareTypeRegistry,
) -> Result<HostManagementResources> {
    // The RocksDB state store is statically linked and shares the host's budget.
    if config
        .providers
        .values()
        .any(|selector| selector.kind == drasi_state_store_rocksdb::provider::ROCKSDB_STATE_STORE)
    {
        let budget = drasi_state_store_rocksdb::RocksDbMemoryBudget::from_total_budget_bytes(
            config.runtime.index_memory_bytes,
        )?;
        plugins.register_plugin(PluginLibrary::from_definition(
            drasi_state_store_rocksdb::provider::plugin_with(budget)?,
        )?)?;
    }
    let mut resources = HostManagementResources::new(plugins, Arc::new(middleware))?
        .with_storage_root(config.state_dir.join("indexes"));
    // Secret stores first: other providers may reference them by name.
    let registry = plugins.provider_registry()?;
    let mut providers = Vec::new();
    for (name, selector) in &config.providers {
        let role = registry
            .lookup(&selector.kind, selector.version.as_deref())
            .with_context(|| format!("provider instance {name}"))?
            .metadata()
            .role;
        providers.push((
            role != drasi_host_sdk::plugins::ResourceRole::SecretStore,
            name,
            selector,
        ));
    }
    providers.sort_by_key(|(later, _, _)| *later);
    for (_, name, selector) in providers {
        resources = resources
            .with_provider_instance(name, selector.clone())
            .await?;
    }
    Ok(resources)
}

async fn initialize(shared: &Arc<Shared>) -> Result<()> {
    let mut plugins = PluginRegistry::new();
    for plugin in &shared.config.plugins {
        if let Some(expected) = &plugin.sha256 {
            let mut file = std::fs::File::open(&plugin.path)?;
            let mut hash = Sha256::new();
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hash.update(&buffer[..count]);
            }
            ensure!(
                format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected),
                "allowlisted plugin content changed"
            );
        }
        let loaded = drasi_host_sdk::plugins::load(&plugin.path)?;
        shared
            .state
            .lock_recover()
            .plugins
            .push(loaded.metadata().plugin.id.to_string());
        plugins.register_plugin(loaded)?;
    }
    // The bridge endpoints are statically linked plugins.
    for plugin in [
        drasi_source_bridge::plugin()?,
        drasi_reaction_bridge::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    let factories = plugins.factory_registry()?;
    let mut middleware = drasi_core::middleware::MiddlewareTypeRegistry::new();
    middleware.register(Arc::new(drasi_middleware::map::MapFactory::new()));
    middleware.register(Arc::new(
        drasi_middleware::relabel::RelabelMiddlewareFactory::new(),
    ));
    let resources = provider_resources(&shared.config, &mut plugins, middleware).await?;
    let resources = Arc::new(InstanceResources::new(Arc::new(resources)));
    *shared.resources.write_recover() = Some(resources.clone());
    let children = Arc::new(ChildInstances::new(
        shared.supervisor.clone(),
        shared.config.clone(),
    ));
    let mut builder = DrasiLib::builder()
        .with_component_factories(factories)
        .with_management_resources(resources)
        .with_isolation_host(children);
    builder = match &shared.environment {
        // The child of an isolation group runs under its parent's instance
        // ID, with the parent's values and IDs, and keeps no configuration
        // of its own: its parent sends it its share (4.6).
        Some(environment) => builder
            .with_id(&environment.instance_id)
            .with_allow_external_component_ids(true)
            .with_parameters(environment.parameters.clone())
            .with_temporary_directory(environment.temporary_directory.clone()),
        None => {
            let mut builder = builder
                .with_id(&shared.config.instance_id)
                .with_definition(shared.config.definition.clone());
            if let Some(directory) = &shared.config.temporary_directory {
                builder = builder.with_temporary_directory(directory.clone());
            }
            builder
        }
    };
    if let Some(storage) = &shared.config.configuration_store {
        let store = Arc::new(drasi_config_store_redb::RedbConfigurationStore::new(
            shared.config.state_dir.join("configuration.redb"),
            state::read_key(&storage.key_file)?,
        )?);
        builder = builder.with_configuration_store(store);
    }
    let core = Arc::new(builder.build().await?);
    *shared.core.write_recover() = Some(core.clone());
    // A stored configuration moves to the manifest's definition as its
    // desired state (8.2); a seeded one already is.
    if shared.environment.is_none() && matches!(core.seed_outcome(), SeedOutcome::Stored { .. }) {
        core.apply_definition(&shared.config.definition, ApplyOptions::default())
            .await?;
    }
    core.reconcile_desired_state().await?;
    shared.phase(HostPhase::Starting, None);
    core.start().await?;
    shared.phase(HostPhase::Running, None);
    Ok(())
}

async fn execute(
    shared: &Arc<Shared>,
    id: Uuid,
    command: ControlCommand,
) -> Result<serde_json::Value> {
    if matches!(command, ControlCommand::StopTree) {
        return stop_tree(shared)
            .await
            .map(|_| serde_json::json!({"stopped":true}));
    }
    ensure!(!shared.state.lock_recover().prepared_shutdown,
        "composition shutdown owns this instance; complete its cleanup before issuing new mutations");
    let core = shared.core()?;
    match command {
        ControlCommand::Apply {
            definition,
            mode,
            expected_revision,
            directives,
        } => {
            let mut candidate = shared.config.clone();
            candidate.definition = *definition;
            candidate.validate()?;
            let outcome = core
                .apply_definition(
                    &candidate.definition,
                    ApplyOptions {
                        mode,
                        request_id: Some(id.to_string()),
                        expected_revision,
                        directives,
                    },
                )
                .await?;
            Ok(serde_json::json!({
                "receipt": outcome.receipt,
                "change": outcome.change,
            }))
        }
        ControlCommand::ApplyOperations {
            expected_revision,
            operations,
            directives,
        } => {
            let receipt = core
                .apply_operations(expected_revision, id.to_string(), &operations, directives)
                .await?;
            let status = core.reconcile_desired_state().await?;
            if let Some(error) = &status.error {
                anyhow::bail!("the share was accepted and did not apply: {error}");
            }
            Ok(serde_json::json!({"receipt": receipt}))
        }
        ControlCommand::Reconcile => {
            Ok(serde_json::to_value(core.reconcile_desired_state().await?)?)
        }
        ControlCommand::Start => {
            core.start().await?;
            shared.phase(HostPhase::Running, None);
            Ok(serde_json::json!({"started":true}))
        }
        ControlCommand::StartComponents { components } => {
            ensure!(components.len() <= 1024, "start selection exceeds budget");
            let control = core.graph_control()?;
            let report = control
                .start_requested(
                    control.desired_snapshot().revision,
                    GraphSelection::Exact(components),
                )
                .await?;
            Ok(serde_json::json!({
                "summary": format!("{:?}", report.summary),
                "components": report.components.iter().map(|(id, result)| (id.to_string(), format!("{result:?}"))).collect::<BTreeMap<_,_>>()
            }))
        }
        ControlCommand::Quiesce { components } => {
            ensure!(components.len() <= 1024, "quiesce selection exceeds budget");
            let control = core.graph_control()?;
            let stopped = control
                .quiesce_components(
                    control.desired_snapshot().revision,
                    GraphSelection::Exact(components),
                )
                .await?;
            Ok(serde_json::to_value(stopped)?)
        }
        ControlCommand::StopChild { group, generation } => Ok(serde_json::to_value(
            shared.supervisor.stop(&group, generation).await?,
        )?),
        ControlCommand::RepairChild { group, generation } => {
            let children = shared.supervisor.observations();
            let current = children
                .iter()
                .find(|child| child.group == group)
                .context("child is not locally owned")?;
            ensure!(
                current.generation == Some(generation)
                    && (current.reaped || current.ownership_lost),
                "repair requires this exact reaped process generation"
            );
            if current.ownership_lost {
                shared
                    .supervisor
                    .confirm_previous_exit(&group, generation)
                    .await?;
            }
            // The group's synchronization sends the new process its share.
            let observation = shared.supervisor.repair(&group, generation).await?;
            Ok(serde_json::to_value(observation)?)
        }
        _ => anyhow::bail!("command is not a plain host operation"),
    }
}

/// Returns whether a durable bridge journal holds only the sealed cut and every
/// subscriber that is not retired has processed it. Subscribers come from the
/// journal's current read positions, including ones subscribed after the seal.
async fn journal_drained(journal: &drasi_lib::graph::QosChannel, cut: u64) -> Result<bool> {
    let progress = journal.progress().await?;
    ensure!(
        progress.accepted == cut,
        "the bridge journal includes history beyond the sealed cut"
    );
    Ok(progress
        .processed
        .iter()
        .filter(|(id, _)| !progress.retired.contains(*id))
        .all(|(_, position)| *position >= cut))
}

/// How often a durable bridge journal's progress is read while waiting for
/// its sealed cut to drain.
const JOURNAL_DRAIN_POLL: Duration = Duration::from_millis(5);

/// A bridge ingress observed over its own control lane, plus the durable
/// admission journal this instance owns.
struct Ingress {
    config: BridgeConfig,
    journal: Option<Arc<drasi_lib::graph::QosChannel>>,
}

impl Ingress {
    /// Observes the receiver locally: over TLS with the receiver's own
    /// identity, which the receiver admits to observing control only.
    async fn observe(&self) -> Result<BridgeEndpointControl> {
        let tls = self
            .config
            .tls
            .as_ref()
            .map(|tls| tls.resolve_local_observer(Path::new(".")))
            .transpose()?;
        Ok(BridgeEndpointControl::connect(self.config.clone(), ComponentRole::Source, tls).await?)
    }

    /// Volatile: every admitted frame left the receiver's queue. Durable:
    /// the journal holds only this link's cut and every subscriber that is
    /// not retired processed it.
    async fn drained(
        &self,
        observer: &mut BridgeEndpointControl,
        cut: &IngressCut,
    ) -> Result<bool> {
        let Some(journal) = &self.journal else {
            return Ok(observer.drain_status(cut).await?.drained);
        };
        journal_drained(journal, cut.position).await
    }

    /// Volatile: the receiver answers when the cut drains, so nothing polls.
    /// Durable: the journal has no progress notification, so its progress is
    /// read again every [`JOURNAL_DRAIN_POLL`].
    async fn wait_drained(
        &self,
        observer: &mut BridgeEndpointControl,
        cut: &IngressCut,
        timeout: Duration,
    ) -> Result<()> {
        let Some(journal) = &self.journal else {
            observer
                .wait_drained(cut, timeout)
                .await
                .context("bridge ingress has not drained its sealed cut")?;
            return Ok(());
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if journal_drained(journal, cut.position).await? {
                return Ok(());
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "bridge ingress has not drained its sealed cut"
            );
            tokio::time::sleep(JOURNAL_DRAIN_POLL).await;
        }
    }
}

/// A bridge endpoint's literal configuration, with what it learns from the
/// graph: the source's profile from its admission journal, the reaction's
/// stream from its one input connection.
fn bridge_config(
    component: &drasi_lib::graph::DesiredComponent,
    spec: &drasi_lib::graph::ComponentSpecification,
    desired: &DesiredInstance,
) -> Result<BridgeConfig> {
    let mut object = serde_json::Map::new();
    for (name, value) in &spec.configuration {
        match value.literal() {
            Some(value) => {
                object.insert(name.to_string(), value);
            }
            None => anyhow::bail!("composition stop requires a literal bridge configuration"),
        }
    }
    let id = component.descriptor.id();
    let inputs: Vec<_> = desired
        .topology
        .relationships
        .iter()
        .filter(|relationship| &relationship.definition.to.component == id)
        .filter_map(|relationship| {
            let from = &relationship.definition.from;
            desired
                .topology
                .components
                .iter()
                .find(|producer| producer.descriptor.id() == &from.component)
                .and_then(|producer| producer.streams.get(&from.port))
        })
        .collect();
    let role = if spec.implementation.name.as_ref() == drasi_bridge_common::BRIDGE_SOURCE {
        ComponentRole::Source
    } else {
        ComponentRole::Reaction
    };
    drasi_bridge_common::definition::endpoint_config(
        serde_json::Value::Object(object),
        role,
        spec.dependencies
            .get("admission")
            .is_some_and(|journals| !journals.is_empty()),
        &inputs,
    )
}

async fn stop_tree(shared: &Arc<Shared>) -> Result<()> {
    let core = shared.core().ok();
    if shared.state.lock_recover().prepared_shutdown {
        if let Some(core) = core {
            core.shutdown().await?;
        }
        shared.phase(HostPhase::Stopped, None);
        return Ok(());
    }
    let mut ingress: BTreeMap<String, Ingress> = BTreeMap::new();
    let mut egress: BTreeMap<String, BridgeConfig> = BTreeMap::new();
    let mut revision = None;
    // Without DrasiLib nothing runs that a stage could cut; every child is
    // stopped below.
    let mut stages = Vec::new();
    // The generated bridge reactions that send into children.
    let mut into_children = Vec::new();
    if let Some(core) = &core {
        let desired: DesiredInstance = core.desired_configuration()?.desired;
        stages = shared.config.stop_plan(&desired)?;
        let resources = shared
            .resources
            .read_recover()
            .clone()
            .context("instance resource resolver is unavailable")?;
        revision = Some(core.graph_control()?.desired_snapshot().revision);
        for component in &desired.topology.components {
            let drasi_lib::graph::ComponentConstruction::Factory(spec) = &component.construction
            else {
                continue;
            };
            // An isolated component's child stops it.
            if isolation::group_of(&desired, component.descriptor.id()).is_some() {
                continue;
            }
            let implementation = spec.implementation.name.as_ref();
            let generated = desired
                .configuration
                .origin(component.descriptor.id())
                .is_some();
            if generated && implementation == drasi_bridge_common::BRIDGE_REACTION {
                into_children.push(component.descriptor.id().clone());
            }
            // The generated bridges of isolated components need no cut:
            // their children stop first.
            if !matches!(
                implementation,
                drasi_bridge_common::BRIDGE_SOURCE | drasi_bridge_common::BRIDGE_REACTION
            ) || desired
                .configuration
                .origin(component.descriptor.id())
                .is_some()
            {
                continue;
            }
            let config = bridge_config(component, spec, &desired)?;
            let id = component.descriptor.id().to_string();
            if implementation == drasi_bridge_common::BRIDGE_SOURCE {
                let journal = match spec.dependencies.get("admission") {
                    Some(journals) => {
                        ensure!(
                            journals.len() == 1,
                            "a durable bridge ingress has exactly one admission journal"
                        );
                        Some(resources.journal(&journals[0])?)
                    }
                    None => None,
                };
                ingress.insert(id, Ingress { config, journal });
            } else {
                egress.insert(id, config);
            }
        }
        if !ingress.is_empty() || !egress.is_empty() {
            let management = core.management_status().await?;
            ensure!(
                !management.reconciling && management.applied,
                "finish current configuration reconciliation before composition shutdown"
            );
        }
    }
    shared.phase(HostPhase::Stopping, None);
    let timeout = Duration::from_millis(shared.config.runtime.operation_timeout_ms);
    let mut inlet_cuts = BTreeMap::new();
    for stage in &stages {
        match stage {
            ResolvedStage::Quiesce(components) => {
                let control = core
                    .as_ref()
                    .context("DrasiLib is unavailable for the configured stop cut")?
                    .graph_control()?;
                for id in components {
                    if let Some(input) = ingress.get(id.as_str()) {
                        let mut observer = input.observe().await?;
                        let cut = observer.sealed_cut().await?
                            .context("bridge ingress has no peer-sealed cut; its sender must finish first, and endpoints remain open")?;
                        input.wait_drained(&mut observer, &cut, timeout).await?;
                        inlet_cuts.insert(id.to_string(), cut.clone());
                        shared
                            .state
                            .lock_recover()
                            .stop_cuts
                            .insert(format!("ingress:{id}"), cut);
                    }
                }
                control
                    .quiesce_components(
                        revision.context("graph revision is unavailable")?,
                        GraphSelection::Exact(components.clone()),
                    )
                    .await?;
                let observed = control.observed();
                for id in components {
                    let component = observed
                        .components
                        .get(id)
                        .context("quiesced component is unavailable")?;
                    ensure!(
                        component.failure.is_none(),
                        "component {id} failed before its drain could be confirmed"
                    );
                    if let Some(output) = egress.get(id.as_str()) {
                        // The quiesced sender holds no unresolved input, so
                        // its receiver's cut is the egress frontier.
                        let mut endpoint = BridgeEndpointControl::connect(
                            output.clone(),
                            ComponentRole::Reaction,
                            output
                                .tls
                                .as_ref()
                                .map(|tls| tls.resolve(Path::new(".")))
                                .transpose()?,
                        )
                        .await?;
                        let cut = endpoint.seal(timeout).await?;
                        shared
                            .state
                            .lock_recover()
                            .stop_cuts
                            .insert(format!("egress:{id}"), cut);
                    }
                }
            }
            ResolvedStage::StopChild(group) => {
                let children = shared.supervisor.observations();
                let child = children
                    .iter()
                    .find(|child| child.group == *group)
                    .context("stop cut child was not realized")?;
                if let Some(generation) = child.generation {
                    let stopped = shared.supervisor.stop(&child.group, generation).await?;
                    if !ingress.is_empty() || !egress.is_empty() {
                        ensure!(
                            stopped.reaped
                                && stopped
                                    .last_known
                                    .as_ref()
                                    .is_some_and(|host| host.phase == HostPhase::Stopped),
                            "child termination is not evidence of completed normal DrasiLib drain"
                        );
                    }
                }
            }
        }
    }
    for (id, input) in &ingress {
        let cut = inlet_cuts
            .get(id)
            .context("bridge ingress has no validated drain stage")?;
        let mut observer = input.observe().await?;
        ensure!(
            observer.sealed_cut().await?.as_ref() == Some(cut)
                && input.drained(&mut observer, cut).await?,
            "bridge ingress cut changed before shutdown"
        );
    }
    // The instance stops sending into its children before they stop, so
    // that nothing it sends is left without a receiver; the children's
    // bridges into the instance deliver until the children stop.
    if let Some(core) = &core {
        // One that does not stop here is stopped by the shutdown below,
        // which reports why.
        for id in &into_children {
            let _ = core.stop_reaction_by_id(id).await;
        }
    }
    shared.supervisor.stop_all().await?;
    if let Some(core) = &core {
        if !ingress.is_empty() || !egress.is_empty() {
            let control = core.graph_control()?;
            control
                .quiesce_components(
                    revision.context("graph revision is unavailable")?,
                    GraphSelection::All,
                )
                .await?;
            ensure!(
                control
                    .observed()
                    .components
                    .values()
                    .all(|component| component.failure.is_none()),
                "graph failures prevent a positive composition drain"
            );
        }
    }
    shared.state.lock_recover().prepared_shutdown = true;
    if let Some(core) = core {
        core.shutdown().await?;
    }
    shared.phase(HostPhase::Stopped, None);
    Ok(())
}

pub(crate) fn main_entry() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut config_path = None;
    let mut owned = false;
    while let Some(argument) = args.next() {
        if argument == "--config" {
            config_path = Some(PathBuf::from(
                args.next().context("--config requires a manifest path")?,
            ));
        } else if argument == "--owned" {
            ensure!(!owned, "duplicate --owned");
            owned = true;
        } else {
            anyhow::bail!("usage: drasi-instance-host --config MANIFEST [--owned]");
        }
    }
    let config: HostConfig = state::read_json(
        &config_path.context("--config is required")?,
        MAX_MANIFEST_BYTES,
    )?;
    config.validate()?;
    platform::isolate_process_group()?;
    let (credentials, environment) = if owned {
        let launch: Launch =
            protocol::read_frame(&mut std::io::stdin().lock(), MAX_MANIFEST_BYTES)?;
        launch.credentials.validate(&config)?;
        crate::config::validate_name(&launch.owner_instance)?;
        // No Tokio task or graph heartbeat participates in parent-death
        // containment. Only this read endpoint is inherited by the host.
        std::thread::Builder::new()
            .name("drasi-owner-watchdog".into())
            .spawn(|| {
                let mut input = std::io::stdin().lock();
                let mut unexpected = [0_u8; 1];
                loop {
                    match input.read(&mut unexpected) {
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        _ => platform::kill_instance(),
                    }
                }
            })?;
        (launch.credentials, Some(launch.environment))
    } else {
        (Credentials::new(&config)?, None)
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(config.runtime.worker_threads)
        .max_blocking_threads(config.runtime.blocking_threads)
        .enable_all()
        .build()?;
    let executable = std::env::current_exe()?;
    let result = runtime.block_on(run_inner(
        config,
        environment,
        credentials,
        executable,
        true,
    ));
    runtime.shutdown_timeout(Duration::from_secs(2));
    result
}

#[cfg(test)]
mod tests;
