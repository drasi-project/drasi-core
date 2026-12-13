// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_contracts::sync::MutexExt;
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, ChildStderr, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

use crate::{
    config::{HostConfig, RuntimeBudget},
    platform,
    protocol::{ControlClient, ControlCommand, ControlReply, Credentials, OperationPhase},
    state, HostObservation,
};

/// The first delay before an exited child is started again; it doubles on
/// each further exit, up to [`MAX_RESTART_DELAY`], until the child is ready.
const FIRST_RESTART_DELAY: Duration = Duration::from_millis(100);
const MAX_RESTART_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildPhase {
    Defined,
    Launching,
    Ready,
    Stopping,
    Stopped,
    Failed,
    CleanupRequired,
    Terminated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildIntent {
    Running,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildObservation {
    /// The isolation group the child instance runs.
    pub group: String,
    pub instance_id: String,
    pub manifest_fingerprint: String,
    pub generation: Option<Uuid>,
    pub pid: Option<u32>,
    pub intent: ChildIntent,
    pub phase: ChildPhase,
    pub reaped: bool,
    #[serde(default)]
    pub ownership_lost: bool,
    #[serde(default)]
    pub exit_verified: bool,
    pub last_known: Option<Box<HostObservation>>,
    pub last_observed_ms: u64,
    pub stale: bool,
    pub error: Option<String>,
    pub diagnostics: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Launch {
    pub credentials: Credentials,
    pub owner_instance: String,
    pub environment: ChildEnvironment,
}

/// What a parent gives the child instance of an isolation group when it
/// starts it (4.6), besides its manifest and environment variables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChildEnvironment {
    /// The instance ID its DrasiLib runs under: the parent's.
    pub instance_id: String,
    /// The parameter values of the parent's run.
    pub parameters: std::collections::BTreeMap<String, serde_json::Value>,
    /// Its temporary directory, beneath the parent's.
    pub temporary_directory: PathBuf,
}

type Reply = oneshot::Sender<std::result::Result<ChildObservation, String>>;

enum Action {
    Start,
    Stop,
    Force,
    Repair,
    ConfirmPreviousExit,
}

enum Request {
    Register {
        group: String,
        config: Box<HostConfig>,
        environment: Box<ChildEnvironment>,
        reply: oneshot::Sender<Result<Registration>>,
    },
    Action {
        group: String,
        registration: Option<Uuid>,
        generation: Option<Uuid>,
        action: Action,
        reply: Reply,
    },
    /// Releases a child whose process has exited.
    Release {
        group: String,
        reply: oneshot::Sender<Result<()>>,
    },
}

/// A registered child: its group and the observations of its process.
#[derive(Clone)]
pub(crate) struct Registration {
    pub(crate) group: String,
    pub(crate) token: Uuid,
    pub(crate) observed: watch::Receiver<ChildObservation>,
}

struct Process {
    child: Child,
    credentials: Credentials,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    force_requested: bool,
    stop_operation: Option<Uuid>,
    handshaken: bool,
}

struct Slot {
    registration: Uuid,
    config: HostConfig,
    environment: ChildEnvironment,
    directory: PathBuf,
    /// When an exited child is started again, under the supervision policy.
    restart_at: Option<Instant>,
    restart_delay: Duration,
    observed: watch::Sender<ChildObservation>,
    process: Option<Process>,
    pending: Vec<Reply>,
    deadline: Option<Instant>,
    next_health: Instant,
}

struct Shared {
    observations: Mutex<BTreeMap<String, ChildObservation>>,
    /// The control client of each child's running process.
    clients: Mutex<BTreeMap<String, ControlClient>>,
    leases: Mutex<Vec<Arc<dyn std::any::Any + Send + Sync>>>,
    closing: AtomicBool,
    /// Set by the owner thread when it exits; `close` waits on it.
    finished: tokio::sync::watch::Sender<bool>,
}

struct Owner {
    requests: mpsc::SyncSender<Request>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        // The worker retains every Child until wait/try_wait actually reaps it.
        // If the OS cannot finish a kill promptly, it remains a cleanup owner.
        let deadline = Instant::now() + Duration::from_secs(2);
        // Drop cannot wait asynchronously; it polls within its deadline.
        while !*self.shared.finished.borrow() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if *self.shared.finished.borrow() {
            if let Some(thread) = self.thread.lock_recover().take() {
                let _ = thread.join();
            }
        }
    }
}

#[derive(Clone)]
pub struct ChildSupervisor(Arc<Owner>);

impl ChildSupervisor {
    pub(crate) fn request_emergency_cleanup(&self) {
        self.0.shared.closing.store(true, Ordering::Release);
    }

    pub(crate) fn retain_parent_lease<T: Send + Sync + 'static>(&self, lease: Arc<T>) {
        self.0.shared.leases.lock_recover().push(lease);
    }

    /// The executable is a host-selected capability, not a manifest-supplied
    /// shell command. The generic CLI supplies current_exe at every level.
    pub fn new(
        executable: PathBuf,
        state_dir: PathBuf,
        instance_id: String,
        budget: RuntimeBudget,
    ) -> Result<Self> {
        budget.validate()?;
        ensure!(
            executable.is_absolute() && executable.is_file(),
            "host executable is unavailable"
        );
        let directory = state_dir.join("children");
        let lease = Arc::new(state::StateDirectory::acquire(&directory, &instance_id)?);
        let shared = Arc::new(Shared {
            observations: Mutex::new(BTreeMap::new()),
            clients: Mutex::new(BTreeMap::new()),
            leases: Mutex::new(vec![lease]),
            closing: AtomicBool::new(false),
            finished: tokio::sync::watch::channel(false).0,
        });
        let (send, receive) = mpsc::sync_channel(64);
        let worker_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("drasi-child-owner".into())
            .spawn(move || {
                let mut worker = Worker {
                    executable,
                    directory,
                    instance_id,
                    budget,
                    slots: BTreeMap::new(),
                    shared: worker_shared,
                };
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker.run(&receive))).is_err() {
                    worker.shared.closing.store(true, Ordering::Release);
                    for slot in worker.slots.values_mut() {
                        set_error(slot, "child owner thread panicked; emergency instance termination is required");
                    }
                    worker.run(&receive);
                }
            })?;
        Ok(Self(Arc::new(Owner {
            requests: send,
            shared,
            thread: Mutex::new(Some(thread)),
        })))
    }

    pub fn observations(&self) -> Vec<ChildObservation> {
        self.0
            .shared
            .observations
            .lock_recover()
            .values()
            .cloned()
            .collect()
    }

    /// Registers the child instance of `group`, to be started with
    /// [`Self::start`]; a registered child keeps its slot until it is
    /// released.
    pub(crate) async fn register(
        &self,
        group: String,
        config: HostConfig,
        environment: ChildEnvironment,
    ) -> Result<Registration> {
        let (reply, receive) = oneshot::channel();
        self.0
            .requests
            .try_send(Request::Register {
                group,
                config: Box::new(config),
                environment: Box::new(environment),
                reply,
            })
            .map_err(|_| anyhow::anyhow!("child owner queue is full or closed"))?;
        receive
            .await
            .context("child owner stopped during registration")?
    }

    /// The control client of the running process of `group`'s child.
    pub(crate) fn client(&self, group: &str) -> Option<ControlClient> {
        self.0.shared.clients.lock_recover().get(group).cloned()
    }

    /// Releases the slot of `group`'s child, whose process has exited.
    pub(crate) async fn release(&self, group: &str) -> Result<()> {
        let (reply, receive) = oneshot::channel();
        self.0
            .requests
            .try_send(Request::Release {
                group: group.to_owned(),
                reply,
            })
            .map_err(|_| anyhow::anyhow!("child owner queue is full or closed"))?;
        receive
            .await
            .context("child owner stopped during release")?
    }

    async fn action(
        &self,
        group: &str,
        registration: Option<Uuid>,
        generation: Option<Uuid>,
        action: Action,
    ) -> Result<ChildObservation> {
        ensure!(
            !self.0.shared.closing.load(Ordering::Acquire),
            "child owner is shutting down"
        );
        let (reply, receive) = oneshot::channel();
        self.0
            .requests
            .try_send(Request::Action {
                group: group.to_owned(),
                registration,
                generation,
                action,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("child owner queue is full or closed"))?;
        receive
            .await
            .context("child owner stopped while an operation was pending")?
            .map_err(anyhow::Error::msg)
    }

    /// Starts the registered child of `registration` and waits until it is
    /// ready.
    pub(crate) async fn start(&self, registration: &Registration) -> Result<ChildObservation> {
        self.action(
            &registration.group,
            Some(registration.token),
            None,
            Action::Start,
        )
        .await
    }

    /// Stops the registered child of `registration`, whatever its process
    /// generation.
    pub(crate) async fn stop_registered(
        &self,
        registration: &Registration,
    ) -> Result<ChildObservation> {
        self.action(
            &registration.group,
            Some(registration.token),
            None,
            Action::Stop,
        )
        .await
    }

    pub async fn stop(&self, group: &str, generation: Uuid) -> Result<ChildObservation> {
        self.action(group, None, Some(generation), Action::Stop)
            .await
    }

    pub async fn force(&self, group: &str, generation: Uuid) -> Result<ChildObservation> {
        self.action(group, None, Some(generation), Action::Force)
            .await
    }

    pub async fn repair(&self, group: &str, generation: Uuid) -> Result<ChildObservation> {
        self.action(group, None, Some(generation), Action::Repair)
            .await
    }

    pub(crate) async fn confirm_previous_exit(
        &self,
        group: &str,
        generation: Uuid,
    ) -> Result<ChildObservation> {
        self.action(group, None, Some(generation), Action::ConfirmPreviousExit)
            .await
    }

    pub async fn stop_all(&self) -> Result<()> {
        for child in self.observations() {
            if let Some(generation) = child.generation {
                self.stop(&child.group, generation).await?;
            }
        }
        Ok(())
    }

    pub async fn close(&self) -> Result<()> {
        ensure!(
            self.observations()
                .iter()
                .all(|child| child.reaped || child.exit_verified),
            "live child ownership remains; explicitly stop or force each instance"
        );
        self.0.shared.closing.store(true, Ordering::Release);
        let _ = self
            .0
            .shared
            .finished
            .subscribe()
            .wait_for(|finished| *finished)
            .await;
        if let Some(thread) = self.0.thread.lock_recover().take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("child owner thread failed"))?;
        }
        Ok(())
    }
}

struct Worker {
    executable: PathBuf,
    directory: PathBuf,
    instance_id: String,
    budget: RuntimeBudget,
    slots: BTreeMap<String, Slot>,
    shared: Arc<Shared>,
}

impl Worker {
    fn run(&mut self, requests: &mpsc::Receiver<Request>) {
        loop {
            let closing = self.shared.closing.load(Ordering::Acquire);
            if closing {
                for slot in self.slots.values_mut() {
                    if let Some(process) = slot.process.as_mut() {
                        if !process.force_requested {
                            match platform::kill_owned(&mut process.child) {
                                Ok(()) => process.force_requested = true,
                                Err(error) => set_error(
                                    slot,
                                    &format!("emergency child termination: {error:#}"),
                                ),
                            }
                        }
                    }
                }
            } else {
                match requests.recv_timeout(Duration::from_millis(10)) {
                    Ok(request) => self.handle(request),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        self.shared.closing.store(true, Ordering::Release)
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            for (group, slot) in &mut self.slots {
                if !closing
                    && slot.process.is_none()
                    && slot
                        .restart_at
                        .is_some_and(|restart| Instant::now() >= restart)
                {
                    slot.restart_at = None;
                    if let Err(error) = Self::start(&self.executable, &self.instance_id, slot, true)
                    {
                        set_error(slot, &format!("restarting the child: {error:#}"));
                    }
                }
                Self::poll_slot(&self.budget, slot);
                let mut clients = self.shared.clients.lock_recover();
                match &slot.process {
                    Some(process) => {
                        clients.insert(group.clone(), client(process, &self.budget));
                    }
                    None => {
                        clients.remove(group);
                    }
                }
                drop(clients);
                self.shared
                    .observations
                    .lock_recover()
                    .insert(group.clone(), slot.observed.borrow().clone());
            }
            if closing {
                if self.slots.values().all(|slot| slot.process.is_none()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.shared.finished.send_replace(true);
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Register {
                group,
                config,
                environment,
                reply,
            } => {
                let result = self.register(group, *config, *environment);
                let _ = reply.send(result);
            }
            Request::Release { group, reply } => {
                let result = match self.slots.get(&group) {
                    Some(slot) if slot.process.is_some() => Err(anyhow::anyhow!(
                        "the child of isolation group `{group}` still runs"
                    )),
                    Some(_) => {
                        self.slots.remove(&group);
                        self.shared.observations.lock_recover().remove(&group);
                        self.shared.clients.lock_recover().remove(&group);
                        Ok(())
                    }
                    None => Ok(()),
                };
                let _ = reply.send(result);
            }
            Request::Action {
                group,
                registration,
                generation,
                action,
                reply,
            } => {
                let Some(slot) = self.slots.get_mut(&group) else {
                    let _ = reply.send(Err("child is not locally owned".into()));
                    return;
                };
                if registration.is_some_and(|token| token != slot.registration)
                    || generation.is_some_and(|generation| {
                        slot.observed.borrow().generation != Some(generation)
                    })
                {
                    let _ =
                        reply.send(Err("stale child registration or process generation".into()));
                    return;
                }
                if slot.pending.len() >= 8 {
                    let _ = reply.send(Err("child lifecycle waiter budget exceeded".into()));
                    return;
                }
                let result = match action {
                    Action::Start => {
                        slot.restart_at = None;
                        Self::start(&self.executable, &self.instance_id, slot, false)
                    }
                    Action::Repair => Self::start(&self.executable, &self.instance_id, slot, true),
                    Action::Stop => {
                        slot.restart_at = None;
                        Self::stop(&self.budget, slot)
                    }
                    Action::Force => {
                        slot.restart_at = None;
                        Self::force(&self.budget, slot)
                    }
                    Action::ConfirmPreviousExit => Self::confirm_previous_exit(slot),
                };
                match result {
                    Ok(true) => {
                        let _ = reply.send(Ok(slot.observed.borrow().clone()));
                    }
                    Ok(false) => slot.pending.push(reply),
                    Err(error) => {
                        set_error(slot, &format!("{error:#}"));
                        let _ = reply.send(Err(format!("{error:#}")));
                    }
                }
            }
        }
    }

    fn register(
        &mut self,
        group: String,
        config: HostConfig,
        environment: ChildEnvironment,
    ) -> Result<Registration> {
        config.validate()?;
        ensure!(
            config.instance_id != self.instance_id
                && Some(config.state_dir.as_path()) != self.directory.parent(),
            "a child must have a distinct instance and state namespace"
        );
        let fingerprint = config.fingerprint()?;
        let previous = self.slots.get(&group);
        ensure!(
            previous.is_none_or(|slot| slot.process.is_none()),
            "previous child generation is still owned"
        );
        ensure!(
            previous.is_some() || self.slots.len() < self.budget.max_owned_children,
            "owned-child budget exceeded"
        );
        for (other, slot) in &self.slots {
            ensure!(
                other == &group
                    || (slot.config.state_dir != config.state_dir
                        && slot.config.instance_id != config.instance_id),
                "another owned child has this instance identity or state namespace"
            );
        }
        let directory = self.directory.join(&group);
        state::private_directory(&directory)?;
        let path = directory.join("observation.json");
        let mut observation = ChildObservation {
            group: group.clone(),
            instance_id: config.instance_id.clone(),
            manifest_fingerprint: fingerprint.clone(),
            generation: None,
            pid: None,
            intent: ChildIntent::Running,
            phase: ChildPhase::Defined,
            reaped: true,
            ownership_lost: false,
            exit_verified: true,
            last_known: None,
            last_observed_ms: now_ms(),
            stale: true,
            error: None,
            diagnostics: String::new(),
        };
        if let Some(previous) = previous {
            observation = previous.observed.borrow().clone();
        } else if path.exists() {
            observation = state::read_json(&path, 2 * crate::config::MAX_MANIFEST_BYTES)?;
            observation.stale = true;
            if !observation.reaped {
                observation.phase = ChildPhase::Failed;
                observation.error = Some(
                    "previous owner ended without joined cleanup; explicit repair is required"
                        .into(),
                );
                observation.ownership_lost = true;
                observation.exit_verified = false;
            } else {
                // A new parent starts its children again: the share is sent
                // to each new process.
                observation.intent = ChildIntent::Running;
                observation.phase = ChildPhase::Defined;
                observation.error = None;
            }
        }
        ensure!(
            observation.group == group,
            "supervisor state belongs to another isolation group"
        );
        observation.instance_id = config.instance_id.clone();
        observation.manifest_fingerprint = fingerprint;
        state::atomic_json(&directory.join("manifest.json"), &config)?;
        state::atomic_json(&path, &observation)?;
        let (observed, receive) = watch::channel(observation);
        let registration = Uuid::new_v4();
        self.slots.insert(
            group.clone(),
            Slot {
                registration,
                config,
                environment,
                directory,
                restart_at: None,
                restart_delay: FIRST_RESTART_DELAY,
                observed,
                process: None,
                pending: Vec::new(),
                deadline: None,
                next_health: Instant::now(),
            },
        );
        Ok(Registration {
            group,
            token: registration,
            observed: receive,
        })
    }

    /// Starts the slot's child. `repair` starts it again after an exit:
    /// an explicit repair, or the supervision policy's restart.
    fn start(executable: &PathBuf, owner: &str, slot: &mut Slot, repair: bool) -> Result<bool> {
        if slot.process.is_some() {
            ensure!(
                !repair,
                "cannot repair until the old process has exited and been reaped"
            );
            return Ok(slot.observed.borrow().phase == ChildPhase::Ready);
        }
        if !repair {
            if slot.observed.borrow().intent == ChildIntent::Stopped {
                return Ok(true);
            }
            ensure!(
                slot.observed.borrow().phase != ChildPhase::Failed,
                "terminal child failure requires explicit repair"
            );
        }
        if slot.observed.borrow().ownership_lost {
            ensure!(repair, "lost process ownership needs explicit repair");
            Self::confirm_previous_exit(slot)?;
        }
        let credentials = Credentials::new(&slot.config)?;
        slot.observed.send_modify(|observed| {
            observed.generation = Some(credentials.generation);
            observed.intent = ChildIntent::Running;
            observed.phase = ChildPhase::Launching;
            observed.reaped = false;
            observed.ownership_lost = false;
            observed.exit_verified = false;
            observed.pid = None;
            observed.stale = true;
            observed.error = None;
            observed.diagnostics.clear();
        });
        // Persist/reserve ownership before an executable can run.
        persist(slot)?;
        let child = Command::new(executable)
            .arg("--config")
            .arg(slot.directory.join("manifest.json"))
            .arg("--owned")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn();
        let child = match child {
            Ok(child) => child,
            Err(error) => {
                slot.observed.send_modify(|value| {
                    value.reaped = true;
                    value.exit_verified = true;
                    value.phase = ChildPhase::Failed;
                });
                return Err(error.into());
            }
        };
        slot.process = Some(Process {
            child,
            credentials: credentials.clone(),
            stdout: None,
            stderr: None,
            force_requested: false,
            stop_operation: None,
            handshaken: false,
        });
        let process = slot.process.as_mut().context("reserved process")?;
        process.stdout = process.child.stdout.take();
        process.stderr = process.child.stderr.take();
        slot.observed
            .send_modify(|value| value.pid = Some(process.child.id()));
        // Even a bootstrap write or pipe setup failure retains this Child.
        if let Some(stdout) = &process.stdout {
            platform::nonblocking(stdout)?;
        }
        if let Some(stderr) = &process.stderr {
            platform::nonblocking(stderr)?;
        }
        crate::protocol::write_frame(
            process
                .child
                .stdin
                .as_mut()
                .context("missing child ownership pipe")?,
            &Launch {
                credentials,
                owner_instance: owner.into(),
                environment: slot.environment.clone(),
            },
            crate::config::MAX_MANIFEST_BYTES,
        )?;
        process
            .child
            .stdin
            .as_mut()
            .context("ownership pipe")?
            .flush()?;
        slot.deadline =
            Some(Instant::now() + Duration::from_millis(slot.config.runtime.startup_timeout_ms));
        slot.next_health = Instant::now();
        persist(slot)?;
        Ok(false)
    }

    fn stop(budget: &RuntimeBudget, slot: &mut Slot) -> Result<bool> {
        slot.observed.send_modify(|value| {
            value.intent = ChildIntent::Stopped;
        });
        persist(slot)?;
        let Some(process) = slot.process.as_mut() else {
            ensure!(!slot.observed.borrow().ownership_lost || slot.observed.borrow().exit_verified,
                "old process ownership was lost; explicit repair must verify exit before cleanup can complete");
            slot.observed.send_modify(|value| {
                value.phase = ChildPhase::Stopped;
            });
            persist(slot)?;
            return Ok(true);
        };
        if process.force_requested {
            return Ok(false);
        }
        let operation = match process.stop_operation {
            Some(previous) => {
                match client(process, budget).request(
                    Uuid::new_v4(),
                    ControlCommand::Operation {
                        operation_id: previous,
                    },
                ) {
                    Ok(ControlReply::Operation { operation })
                        if operation.phase == OperationPhase::Failed =>
                    {
                        Uuid::new_v4()
                    }
                    // An unknown or incomplete attempt can still be running.
                    // Retry its same id rather than overlap a retained drain.
                    _ => previous,
                }
            }
            None => Uuid::new_v4(),
        };
        process.stop_operation = Some(operation);
        slot.observed
            .send_modify(|value| value.phase = ChildPhase::Stopping);
        slot.deadline =
            Some(Instant::now() + Duration::from_millis(slot.config.runtime.operation_timeout_ms));
        let reply = client(process, budget).request(operation, ControlCommand::StopTree)?;
        ensure!(
            matches!(reply, ControlReply::Accepted { operation_id } if operation_id == operation),
            "child did not accept the stop operation"
        );
        persist(slot)?;
        Ok(false)
    }

    fn force(budget: &RuntimeBudget, slot: &mut Slot) -> Result<bool> {
        slot.observed.send_modify(|value| {
            value.intent = ChildIntent::Stopped;
            value.phase = ChildPhase::Stopping;
        });
        persist(slot)?;
        let Some(process) = slot.process.as_mut() else {
            ensure!(slot.observed.borrow().reaped || slot.observed.borrow().exit_verified,
                "cannot force an unowned old PID; process-generation ownership must be re-established");
            return Ok(true);
        };
        platform::kill_owned(&mut process.child)?;
        process.force_requested = true;
        slot.deadline = Some(Instant::now() + Duration::from_millis(budget.operation_timeout_ms));
        Ok(false)
    }

    fn confirm_previous_exit(slot: &mut Slot) -> Result<bool> {
        ensure!(
            slot.process.is_none(),
            "a live owned process must be stopped and reaped, not reconstructed"
        );
        if slot.observed.borrow().ownership_lost {
            if let Some(pid) = slot.observed.borrow().pid {
                ensure!(platform::process_absent(pid)?, "prior process PID is still present; no replacement or stale-PID termination is permitted");
            }
            let _state =
                state::StateDirectory::acquire(&slot.config.state_dir, &slot.config.instance_id)?;
            slot.observed
                .send_modify(|value| value.exit_verified = true);
            persist(slot)?;
        }
        Ok(true)
    }

    fn poll_slot(budget: &RuntimeBudget, slot: &mut Slot) {
        let Some(process) = slot.process.as_mut() else {
            return;
        };
        let mut diagnostics = Vec::new();
        drain(
            &mut process.stdout,
            &mut diagnostics,
            budget.diagnostic_bytes,
        );
        drain(
            &mut process.stderr,
            &mut diagnostics,
            budget.diagnostic_bytes,
        );
        if !diagnostics.is_empty() {
            slot.observed.send_modify(|value| {
                let mut bytes = value.diagnostics.as_bytes().to_vec();
                bytes.extend_from_slice(&diagnostics);
                let start = bytes.len().saturating_sub(budget.diagnostic_bytes);
                value.diagnostics = bounded(
                    &String::from_utf8_lossy(&bytes[start..]),
                    budget.diagnostic_bytes,
                );
            });
        }
        match process.child.try_wait() {
            Ok(Some(status)) => {
                let final_observation = state::read_json::<HostObservation>(
                    &slot.config.state_dir.join("last-observation.json"),
                    2 * crate::config::MAX_MANIFEST_BYTES,
                )
                .ok()
                .filter(|value| {
                    value.generation == process.credentials.generation
                        && value.instance_id == slot.config.instance_id
                        && value.manifest_fingerprint == process.credentials.manifest_fingerprint
                });
                let expected = process.stop_operation.is_some()
                    && status.success()
                    && final_observation
                        .as_ref()
                        .is_some_and(|value| value.phase == crate::HostPhase::Stopped);
                let forced = process.force_requested;
                slot.observed.send_modify(|value| {
                    if let Some(observation) = final_observation {
                        value.last_known = Some(Box::new(observation));
                    }
                    value.reaped = true;
                    value.exit_verified = true;
                    value.stale = true;
                    value.last_observed_ms = now_ms();
                    value.phase = if forced { ChildPhase::Terminated } else if expected { ChildPhase::Stopped } else { ChildPhase::Failed };
                    if !expected && !forced { value.error = Some(format!("child exited before graceful completion: {status}")); }
                    if forced { value.error = Some("explicit instance termination; prior data/commit outcomes remain unresolved".into()); }
                });
                slot.process = None;
                slot.deadline = None;
                // The supervision policy starts a child that stopped on its
                // own again, with a growing delay; its share is sent again.
                if !expected && !forced && slot.observed.borrow().intent == ChildIntent::Running {
                    slot.restart_at = Some(Instant::now() + slot.restart_delay);
                    slot.restart_delay = (slot.restart_delay * 2).min(MAX_RESTART_DELAY);
                }
                if let Err(error) = persist(slot) {
                    set_error(slot, &format!("persist child exit: {error:#}"));
                }
                finish(slot, expected || forced);
                return;
            }
            Ok(None) => {}
            Err(error) => {
                set_error(slot, &format!("wait for child: {error}"));
                return;
            }
        }
        if Instant::now() >= slot.next_health && !process.force_requested {
            slot.next_health = Instant::now() + Duration::from_millis(budget.health_interval_ms);
            let result = (|| {
                let client = client(process, budget);
                if !process.handshaken {
                    let ControlReply::Hello {
                        runtime,
                        package_version,
                        capabilities,
                    } = client.request(Uuid::new_v4(), ControlCommand::Hello)?
                    else {
                        anyhow::bail!("child did not negotiate host capabilities");
                    };
                    ensure!(
                        runtime == "drasi-lib"
                            && package_version == env!("CARGO_PKG_VERSION")
                            && capabilities
                                .iter()
                                .any(|value| value == "plugin-management-v1")
                            && capabilities
                                .iter()
                                .any(|value| value == "ordered-composition-stop-v1"),
                        "child does not run the compatible normal DrasiLib host"
                    );
                    process.handshaken = true;
                }
                client.status()
            })();
            match result {
                Ok(observation) => {
                    if observation.manifest_fingerprint
                        != slot.observed.borrow().manifest_fingerprint
                        || observation.generation != process.credentials.generation
                    {
                        set_error(
                            slot,
                            "child readiness identity does not match the owned launch",
                        );
                    } else {
                        let ready = observation.ready && observation.healthy;
                        let failed = matches!(
                            observation.phase,
                            crate::HostPhase::Failed | crate::HostPhase::CleanupRequired
                        );
                        let error = observation.error.clone();
                        slot.observed.send_modify(|value| {
                            value.last_observed_ms = now_ms();
                            value.stale = false;
                            value.last_known = Some(Box::new(observation));
                            if value.phase == ChildPhase::Launching && ready {
                                value.phase = ChildPhase::Ready;
                            }
                            if failed && value.phase != ChildPhase::Stopping {
                                value.phase = ChildPhase::Failed;
                                value.error = error;
                            }
                        });
                        if slot.observed.borrow().phase == ChildPhase::Ready
                            && slot.deadline.is_some()
                        {
                            slot.deadline = None;
                            slot.restart_delay = FIRST_RESTART_DELAY;
                            if let Err(error) = persist(slot) {
                                set_error(slot, &format!("persist child readiness: {error:#}"));
                            }
                            finish(slot, true);
                        } else if failed {
                            let _ = persist(slot);
                            finish(slot, false);
                        }
                    }
                }
                Err(error) => {
                    slot.observed.send_modify(|value| {
                        value.stale = true;
                        if value.phase != ChildPhase::Launching {
                            value.error = Some(bounded(&format!("child control unavailable; process is not proven dead: {error:#}"), budget.diagnostic_bytes));
                            if value.phase == ChildPhase::Ready { value.phase = ChildPhase::CleanupRequired; }
                        }
                    });
                }
            }
        }
        if slot
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            slot.deadline = None;
            slot.observed.send_modify(|value| {
                value.phase = ChildPhase::CleanupRequired;
                value.error = Some("child lifecycle deadline elapsed; ownership, control and data paths remain retained".into());
            });
            let _ = persist(slot);
            finish(slot, false);
        }
    }
}

fn client(process: &Process, budget: &RuntimeBudget) -> ControlClient {
    ControlClient {
        credentials: process.credentials.clone(),
        max_frame_bytes: budget.max_control_frame_bytes,
        timeout: Duration::from_millis(budget.peer_timeout_ms),
    }
}

fn drain<T: Read>(reader: &mut Option<T>, output: &mut Vec<u8>, limit: usize) {
    let Some(reader) = reader else { return };
    let mut buffer = [0_u8; 1024];
    while output.len() < limit {
        let count = (limit - output.len()).min(buffer.len());
        match reader.read(&mut buffer[..count]) {
            Ok(0) => return,
            Ok(count) => output.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
}

fn persist(slot: &Slot) -> Result<()> {
    state::atomic_json(
        &slot.directory.join("observation.json"),
        &*slot.observed.borrow(),
    )
}

fn set_error(slot: &mut Slot, error: &str) {
    slot.observed.send_modify(|value| {
        value.error = Some(bounded(error, 4096));
        value.phase = if slot.process.is_some() {
            ChildPhase::CleanupRequired
        } else {
            ChildPhase::Failed
        };
    });
    let _ = persist(slot);
}

fn finish(slot: &mut Slot, success: bool) {
    let observation = slot.observed.borrow().clone();
    for reply in slot.pending.drain(..) {
        let result = if success {
            Ok(observation.clone())
        } else {
            Err(observation
                .error
                .clone()
                .unwrap_or_else(|| "child is not healthy".into()))
        };
        let _ = reply.send(result);
    }
}

pub(crate) fn bounded(value: &str, bytes: usize) -> String {
    let mut end = value.len().min(bytes);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}
