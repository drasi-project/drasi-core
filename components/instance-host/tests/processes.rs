// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(unix)]
#![allow(clippy::unwrap_used)]

use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use drasi_instance_host::{
    config::{ConfigurationStorage, PluginLibrary},
    protocol::{OperationPhase, OperationStatus},
    ChildPhase, ControlClient, ControlCommand, ControlReply, Credentials, HostConfig,
    HostObservation, HostPhase, StopStage,
};
use drasi_lib::{definition::RoleSection, graph::*, management::ApplyMode};
use serde_json::json;
use uuid::Uuid;

const WATCHDOG: Duration = Duration::from_secs(25);

#[path = "network/mod.rs"]
mod network;

struct Directory(PathBuf);
impl Directory {
    /// A fresh directory beneath `DRASI_INSTANCE_HOST_TEST_ROOT`, else the
    /// symlink-free `/tmp`: bridge socket paths beneath it must stay within
    /// 100 bytes, whatever the checkout's path.
    fn new() -> Result<Self> {
        let root = match std::env::var_os("DRASI_INSTANCE_HOST_TEST_ROOT") {
            Some(root) => PathBuf::from(root),
            None => std::fs::canonicalize("/tmp")?,
        };
        let path = root.join(format!(".ih-{}", &Uuid::new_v4().simple().to_string()[..8]));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
    fn join(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct HostProcess {
    child: Child,
    state: PathBuf,
    diagnostics: PathBuf,
}

impl HostProcess {
    fn spawn(config: &HostConfig, directory: &Directory) -> Result<Self> {
        config.validate()?;
        let manifest = directory.join(&format!("{}.json", config.instance_id));
        let diagnostics = directory.join(&format!("{}.log", config.instance_id));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&manifest)?;
        file.write_all(&serde_json::to_vec(config)?)?;
        let child = Command::new(env!("CARGO_BIN_EXE_drasi-instance-host"))
            .args(["--config"])
            .arg(manifest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&diagnostics)?)
            .env("DRASI_INSTANCE_FIXTURE_LOAD_LOG", directory.join("loads"))
            .process_group(0)
            .spawn()?;
        Ok(Self {
            child,
            state: config.state_dir.clone(),
            diagnostics,
        })
    }

    fn client(&self) -> Result<ControlClient> {
        let mut client = ControlClient::new(Credentials::load(&self.state)?);
        client.timeout = Duration::from_secs(2);
        Ok(client)
    }

    fn status(&self) -> Result<HostObservation> {
        self.client()?.status()
    }

    fn wait(&mut self, predicate: impl Fn(&HostObservation) -> bool) -> Result<HostObservation> {
        let deadline = Instant::now() + WATCHDOG;
        let mut last = None;
        while Instant::now() < deadline {
            if let Some(exit) = self.child.try_wait()? {
                anyhow::bail!(
                    "host exited {exit}: {}",
                    std::fs::read_to_string(&self.diagnostics).unwrap_or_default()
                );
            }
            if let Ok(observation) = self.status() {
                if predicate(&observation) {
                    return Ok(observation);
                }
                last = Some(observation);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::bail!(
            "host watchdog expired; last observation={last:?}; stderr={}",
            std::fs::read_to_string(&self.diagnostics).unwrap_or_default()
        )
    }

    fn operation(&self, command: ControlCommand) -> Result<Uuid> {
        let id = Uuid::new_v4();
        ensure!(
            matches!(self.client()?.request(id, command)?, ControlReply::Accepted { operation_id } if operation_id == id),
            "operation not accepted"
        );
        Ok(id)
    }

    fn operation_status(&self, operation_id: Uuid) -> Result<OperationStatus> {
        match self
            .client()?
            .request(Uuid::new_v4(), ControlCommand::Operation { operation_id })?
        {
            ControlReply::Operation { operation } => Ok(operation),
            _ => anyhow::bail!("unexpected operation response"),
        }
    }

    fn wait_operation(&self, id: Uuid) -> Result<OperationStatus> {
        let deadline = Instant::now() + WATCHDOG;
        while Instant::now() < deadline {
            let status = self.operation_status(id)?;
            if matches!(
                status.phase,
                OperationPhase::Completed | OperationPhase::Failed | OperationPhase::Incomplete
            ) {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::bail!("operation watchdog expired")
    }

    fn wait_exit(&mut self) -> Result<ExitStatus> {
        let deadline = Instant::now() + WATCHDOG;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::bail!(
            "host process did not exit; {}",
            std::fs::read_to_string(&self.diagnostics).unwrap_or_default()
        )
    }

    fn kill(&mut self) -> Result<()> {
        self.child.kill()?;
        self.wait_exit()?;
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        self.operation(ControlCommand::StopTree)?;
        ensure!(self.wait_exit()?.success(), "normal host shutdown failed");
        Ok(())
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        // SAFETY: scoped to this test's process group; descendants have their own
        // inherited ownership pipe and independent watchdog.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn id(value: u128) -> ComponentId {
    ComponentId::try_new(format!("{value:032x}")).expect("numeric fixture UUID")
}

fn insert(
    config: &mut HostConfig,
    section: RoleSection,
    name: &str,
    entry: serde_json::Value,
) -> Result<()> {
    config
        .definition
        .section_mut(section)
        .insert(name.into(), serde_json::from_value(entry)?);
    Ok(())
}

/// Lets the definition fix component IDs, as bridge endpoints need.
fn external_ids(config: &mut HostConfig) -> Result<()> {
    config.definition.instance = Some(serde_json::from_value(
        json!({"allowExternalComponentIds": true}),
    )?);
    Ok(())
}

/// A parent host with a temporary directory, as isolated components need.
fn parent(directory: &Directory) -> HostConfig {
    let mut config = HostConfig::empty("parent", directory.join("a"));
    config.temporary_directory = Some(directory.join("t"));
    config
}

/// Runs component `name` in isolation group `group`, or in the instance
/// itself for `None` (4.6).
fn isolate(config: &mut HostConfig, name: &str, group: Option<&str>) {
    for section in RoleSection::ALL {
        if let Some(entry) = config.definition.section_mut(section).get_mut(name) {
            entry.isolation = group.map(str::to_owned);
        }
    }
}

/// The client of the child instance of `group` of the parent `config`.
fn child_client(config: &HostConfig, group: &str) -> Result<ControlClient> {
    Ok(ControlClient::new(Credentials::load(
        &config.state_dir.join("i").join(group),
    )?))
}

/// Applies `config`'s definition to the running `host` and waits for it.
fn apply(host: &HostProcess, config: &HostConfig) -> Result<()> {
    apply_with(host, config, Vec::new())
}

/// Applies `config`'s definition with `directives` and waits for it.
fn apply_with(
    host: &HostProcess,
    config: &HostConfig,
    directives: Vec<drasi_contracts::configuration_change::Directive>,
) -> Result<()> {
    let apply = host.operation(ControlCommand::Apply {
        definition: Box::new(config.definition.clone()),
        mode: ApplyMode::Replace,
        expected_revision: None,
        directives,
    })?;
    let applied = host.wait_operation(apply)?;
    ensure!(
        applied.phase == OperationPhase::Completed,
        "the apply failed: {applied:?}"
    );
    Ok(())
}

/// Waits until `path` holds `expected`.
fn wait_file(path: &Path, expected: &str) -> Result<()> {
    let deadline = Instant::now() + WATCHDOG;
    while std::fs::read_to_string(path).unwrap_or_default() != expected {
        ensure!(
            Instant::now() < deadline,
            "{} does not hold {expected}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The ID the instance behind `client` gave its component `name`.
fn component_id(client: &ControlClient, name: &str) -> Result<ComponentId> {
    let ControlReply::Configuration { configuration } =
        client.request(Uuid::new_v4(), ControlCommand::Configuration)?
    else {
        anyhow::bail!("configuration reply");
    };
    configuration
        .desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id().clone())
        .with_context(|| format!("no component {name}"))
}

fn fixture() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("DRASI_INSTANCE_HOST_FIXTURE") {
        return Ok(path.into());
    }
    let executable = PathBuf::from(env!("CARGO_BIN_EXE_drasi-instance-host"));
    let name = if cfg!(target_os = "macos") {
        "libinstance_host_fixture.dylib"
    } else {
        "libinstance_host_fixture.so"
    };
    let path = executable
        .parent()
        .unwrap()
        .join("plugins/examples")
        .join(name);
    ensure!(
        path.is_file(),
        "first run make build-test-plugins (missing {})",
        path.display()
    );
    Ok(path)
}

fn fixture_component(
    config: &mut HostConfig,
    mode: &str,
    marker: impl serde::Serialize,
    start_ms: u64,
    stop_ms: u64,
) -> Result<()> {
    fixture_service(config, "plugin", mode, marker, start_ms, stop_ms)
}

fn fixture_service(
    config: &mut HostConfig,
    name: &str,
    mode: &str,
    marker: impl serde::Serialize,
    start_ms: u64,
    stop_ms: u64,
) -> Result<()> {
    let path = fixture()?;
    if !config.plugins.iter().any(|plugin| plugin.path == path) {
        config.plugins.push(PluginLibrary { path, sha256: None });
    }
    insert(
        config,
        RoleSection::Services,
        name,
        json!({"kind": "fixture/instance-host", "config": {
            "mode": mode, "marker": marker, "start_delay_ms": start_ms, "stop_delay_ms": stop_ms
        }}),
    )
}

fn gone(pid: u32) -> Result<()> {
    let deadline = Instant::now() + WATCHDOG;
    while Instant::now() < deadline {
        if unsafe { libc::kill(pid as i32, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    anyhow::bail!("owned descendant {pid} survived its owner")
}

/// A component of an isolation group runs in a child instance the parent
/// starts with its own plugins and the environment it gives it; the child
/// keeps no configuration of its own, runs under the parent's IDs and names,
/// and a new parent starts it again with its share.
#[test]
fn an_isolation_group_runs_in_a_child_the_parent_starts_with_its_share() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    fixture_component(&mut config, "healthy", directory.join("plugin"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.ready)?;
    let child = &status.children[0];
    assert_eq!(child.group, "gpu");
    let child_status = child.last_known.as_ref().context("child observation")?;
    assert_eq!(child_status.instance_id, "parent.gpu");
    assert_eq!(child_status.state_dir, config.state_dir.join("i/gpu"));
    assert_eq!(child_status.loaded_plugins, ["instance-host-fixture"]);
    assert!(!child_status.configuration_persistent);
    assert_ne!(child_status.generation, status.generation);
    // The component runs in the child, under the ID the parent gave it, and
    // the parent reports it.
    assert_eq!(
        std::fs::read_to_string(directory.join("plugin"))?,
        child_status.pid.to_string()
    );
    let plugin = component_id(&host.client()?, "plugin")?;
    assert_eq!(
        component_id(&child_client(&config, "gpu")?, "plugin")?,
        plugin
    );
    assert!(status
        .components
        .iter()
        .any(|component| component.id == plugin.to_string() && component.failure.is_none()));
    let child_pid = child_status.pid;
    host.stop()?;
    gone(child_pid)?;
    let mut restarted = HostProcess::spawn(&config, &directory)?;
    let status = restarted.wait(|status| status.ready)?;
    let pid = status.children[0].pid.context("restarted child")?;
    assert_ne!(pid, child_pid);
    wait_file(&directory.join("plugin"), &pid.to_string())?;
    restarted.stop()
}

/// A change to a component of an isolation group, and a component added to
/// it, apply in the running child, in the same process.
#[test]
fn a_change_inside_a_group_applies_in_the_running_child() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    fixture_component(&mut config, "healthy", directory.join("first"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.ready)?;
    let seeded = status.children[0].clone();
    let pid = seeded.pid.context("child process")?.to_string();
    assert_eq!(std::fs::read_to_string(directory.join("first"))?, pid);

    fixture_service(
        &mut config,
        "second",
        "healthy",
        directory.join("second"),
        0,
        0,
    )?;
    isolate(&mut config, "second", Some("gpu"));
    apply(&host, &config)?;
    wait_file(&directory.join("second"), &pid)?;
    component_id(&child_client(&config, "gpu")?, "second")?;
    let status = host.wait(|status| status.ready)?;
    assert_eq!(status.children[0].generation, seeded.generation);
    host.stop()
}

/// A component that fails in a child is reported failed in the parent's
/// status; the child process keeps running.
#[test]
fn a_failure_in_a_child_is_reported_in_the_parent() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    fixture_component(&mut config, "start-error", directory.join("failed"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut host = HostProcess::spawn(&config, &directory)?;
    let plugin = loop {
        if let Ok(id) = host
            .client()
            .and_then(|client| component_id(&client, "plugin"))
        {
            break id.to_string();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let status = host.wait(|status| {
        status.components.iter().any(|component| {
            component.id == plugin
                && component
                    .failure
                    .as_deref()
                    .is_some_and(|failure| failure.contains("deliberate initialization failure"))
        })
    })?;
    assert!(!status.ready);
    assert!(!status.healthy);
    let generation = status.children[0].generation;
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        host.status()?.children[0].generation,
        generation,
        "a failed component is no reason to start the child again"
    );
    host.stop()
}

#[test]
fn accepted_stop_survives_disconnected_caller_and_force_reaps_pending_cleanup() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    config.runtime.operation_timeout_ms = 500;
    fixture_component(&mut config, "pending-stop", directory.join("pending"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut parent = HostProcess::spawn(&config, &directory)?;
    let status = parent.wait(|status| status.ready)?;
    let generation = status.children[0].generation.unwrap();
    let pid = status.children[0].pid.unwrap();
    let group = status.children[0].group.clone();
    let credentials = parent.client()?.credentials;
    let operation_id = Uuid::new_v4();
    let request = serde_json::to_vec(&json!({
        "version":2, "instance_id":credentials.instance_id, "generation":credentials.generation,
        "token":credentials.token, "request_id":operation_id,
        "command":{"kind":"stop_child", "group":group, "generation":generation}
    }))?;
    let mut socket = UnixStream::connect(&credentials.endpoint)?;
    socket.write_all(&(request.len() as u32).to_be_bytes())?;
    socket.write_all(&request)?;
    drop(socket);
    parent.wait(|status| status.children[0].phase == ChildPhase::CleanupRequired)?;
    assert!(
        unsafe { libc::kill(pid as i32, 0) } == 0,
        "timed-out stop must retain, not silently kill"
    );
    let forced = parent.operation(ControlCommand::ForceChild {
        group: group.clone(),
        generation,
    })?;
    let outcome = parent.wait_operation(forced)?;
    assert_eq!(outcome.phase, OperationPhase::Completed, "{outcome:?}");
    let status = parent.wait(|status| status.children[0].reaped)?;
    assert_eq!(status.children[0].phase, ChildPhase::Terminated);
    gone(pid)?;
    parent.stop()
}

/// A child that stops unexpectedly has its components reported failed, is
/// started again under supervision and sent its share again; a request for
/// the old process generation cannot reach the new one.
#[test]
fn a_child_that_crashes_is_restarted_and_sent_its_share_again() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    fixture_component(&mut config, "healthy", directory.join("plugin"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut parent = HostProcess::spawn(&config, &directory)?;
    let status = parent.wait(|status| status.ready)?;
    let old = status.children[0].clone();
    let plugin = component_id(&parent.client()?, "plugin")?.to_string();
    let old_credentials = Credentials::load(&config.state_dir.join("i/gpu"))?;
    unsafe {
        libc::kill(old.pid.unwrap() as i32, libc::SIGKILL);
    }
    parent.wait(|status| {
        status.children[0].generation == old.generation
            && status.children[0].reaped
            && status.components.iter().any(|component| {
                component.id == plugin
                    && component
                        .failure
                        .as_deref()
                        .is_some_and(|failure| failure.contains("isolation group `gpu`"))
            })
    })?;
    let replaced =
        parent.wait(|status| status.ready && status.children[0].generation != old.generation)?;
    let pid = replaced.children[0].pid.context("restarted child")?;
    wait_file(&directory.join("plugin"), &pid.to_string())?;
    assert_eq!(
        component_id(&child_client(&config, "gpu")?, "plugin")?.to_string(),
        plugin
    );
    assert!(ControlClient::new(old_credentials)
        .request(Uuid::new_v4(), ControlCommand::StopTree)
        .is_err());
    let stale = parent.operation(ControlCommand::ForceChild {
        group: old.group.clone(),
        generation: old.generation.unwrap(),
    })?;
    assert_ne!(
        parent.wait_operation(stale)?.phase,
        OperationPhase::Completed
    );
    assert_eq!(
        parent.status()?.children[0].generation,
        replaced.children[0].generation
    );
    parent.stop()
}

#[test]
fn abrupt_parent_death_terminates_a_noncooperative_child_without_graph_heartbeat() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    config.runtime.worker_threads = 1;
    fixture_component(&mut config, "block", directory.join("busy"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let mut parent = HostProcess::spawn(&config, &directory)?;
    let deadline = Instant::now() + WATCHDOG;
    while !directory.join("busy.blocked").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        directory.join("busy.blocked").exists(),
        "fixture did not enter genuine noncooperative run"
    );
    let child_pid: u32 = std::fs::read_to_string(directory.join("busy.blocked"))?.parse()?;
    // Health/control is independently serviceable even with one blocked graph worker.
    let busy = child_client(&config, "gpu")?.status()?;
    assert_eq!(busy.pid, child_pid);
    parent.kill()?;
    gone(child_pid)?;
    Ok(())
}

#[test]
fn plugin_allowlist_failure_remains_an_observable_host_not_a_ready_listening_socket() -> Result<()>
{
    let directory = Directory::new()?;
    let mut config = HostConfig::empty("bad-plugin", directory.join("a"));
    config.plugins.push(PluginLibrary {
        path: directory.join("not-a-plugin.dylib"),
        sha256: None,
    });
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.phase == HostPhase::Failed)?;
    assert!(!status.ready);
    assert!(!status.healthy);
    assert!(status
        .error
        .as_deref()
        .is_some_and(|error| error.contains("initialize normal DrasiLib")));
    assert_eq!(status.manifest_fingerprint, config.fingerprint()?);
    host.stop()
}

/// A durable host seeds its configuration once and applies its manifest's
/// definition as the desired state at every later start: an accepted
/// configuration that the manifest also holds is kept as it is, failed state
/// included, and a manifest without it removes it.
#[test]
fn persisted_management_applies_the_manifest_and_excludes_duplicate_owner() -> Result<()> {
    for mode in ["unknown-mode", "start-error"] {
        let directory = Directory::new()?;
        let key_path = directory.join("key");
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&key_path)?
            .write_all(&[73; 32])?;
        let mut config = HostConfig::empty("persistent", directory.join("a"));
        config.configuration_store = Some(ConfigurationStorage { key_file: key_path });
        let mut changed = config.clone();
        fixture_component(&mut changed, mode, directory.join("plugin"), 0, 0)?;
        config.plugins = changed.plugins.clone();
        let mut host = HostProcess::spawn(&config, &directory)?;
        let ready = host.wait(|status| status.ready)?;
        assert!(ready.configuration_persistent);
        let mut duplicate = HostProcess::spawn(&config, &directory)?;
        assert!(!duplicate
            .wait_exit()
            .with_context(|| format!("{mode}: duplicate host must be rejected"))?
            .success());
        assert_eq!(host.status()?.generation, ready.generation);
        let apply = host.operation(ControlCommand::Apply {
            definition: Box::new(changed.definition.clone()),
            mode: ApplyMode::Replace,
            expected_revision: ready.configuration_revision,
            directives: Vec::new(),
        })?;
        let applied = host.wait_operation(apply)?;
        assert_eq!(
            applied.phase,
            OperationPhase::Completed,
            "{mode}: {applied:?}"
        );
        let receipt = &applied.result.as_ref().unwrap()["receipt"];
        assert_eq!(receipt["durable"], true);
        let revision = receipt["revision"].as_u64().unwrap();
        let ControlReply::Configuration {
            configuration: expected,
        } = host
            .client()?
            .request(Uuid::new_v4(), ControlCommand::Configuration)?
        else {
            panic!("configuration response")
        };
        let component = component_id(&host.client()?, "plugin")?.to_string();
        host.stop()
            .with_context(|| format!("{mode}: stop after apply; status={:?}", host.status()))?;
        let mut restored = HostProcess::spawn(&changed, &directory)?;
        let observed = restored.wait(|status| {
            status.configuration_revision == Some(revision) && status.phase == HostPhase::Failed
        })?;
        assert!(!observed.ready, "{mode}");
        assert!(!observed.healthy);
        let state = observed
            .components
            .iter()
            .find(|node| node.id == component.as_str())
            .context("persisted component observation")?;
        assert!(state.failure.is_some(), "{mode}: {state:?}");
        let ControlReply::Configuration { configuration } = restored
            .client()?
            .request(Uuid::new_v4(), ControlCommand::Configuration)?
        else {
            panic!("configuration response")
        };
        assert_eq!(configuration.desired, expected.desired, "{mode}");
        restored.stop().with_context(|| {
            format!(
                "{mode}: stop after reconstruction; status={:?}",
                restored.status()
            )
        })?;
        let mut reverted = HostProcess::spawn(&config, &directory)?;
        let status = reverted.wait(|status| status.ready)?;
        assert_eq!(status.configuration_revision, Some(revision + 1), "{mode}");
        assert!(component_id(&reverted.client()?, "plugin").is_err());
        reverted.stop()?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_embedded_host_retains_independent_child_reaping() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = HostConfig::empty("embedded", directory.join("a"));
    config.temporary_directory = Some(directory.join("t"));
    fixture_component(&mut config, "healthy", directory.join("plugin"), 0, 0)?;
    isolate(&mut config, "plugin", Some("gpu"));
    let credentials = Credentials::new(&config)?;
    let client = ControlClient::new(credentials.clone());
    let task = tokio::spawn(drasi_instance_host::run(
        config,
        credentials,
        PathBuf::from(env!("CARGO_BIN_EXE_drasi-instance-host")),
    ));
    let deadline = Instant::now() + WATCHDOG;
    let mut pid = None;
    while Instant::now() < deadline {
        if let Ok(ControlReply::Status { observation }) = client
            .request_async(Uuid::new_v4(), ControlCommand::Status)
            .await
        {
            if observation.ready {
                pid = observation.children[0].pid;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pid = pid.context("embedded host did not start its real child")?;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let observation_path = directory.join("a/children/gpu/observation.json");
    while Instant::now() < deadline {
        if let Ok(bytes) = std::fs::read(&observation_path) {
            if let Ok(observed) =
                serde_json::from_slice::<drasi_instance_host::ChildObservation>(&bytes)
            {
                if observed.reaped && observed.phase == ChildPhase::Terminated {
                    assert_eq!(observed.pid, Some(pid));
                    gone(pid)?;
                    use std::os::fd::AsRawFd;
                    let lock = OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(directory.join("a/owner.lock"))?;
                    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0
                    {
                        return Ok(());
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    anyhow::bail!("embedded cancellation did not reap its child and release the parent namespace")
}

fn standard_plugin(implementation: &str) -> Result<(&'static str, PathBuf)> {
    let package = match implementation {
        "drasi.standard/counter" => "drasi-source-counter",
        "drasi.standard/middleware" => "drasi-transformer-middleware",
        "drasi.standard/arithmetic" => "drasi-transformer-arithmetic",
        "drasi.standard/capture" => "drasi-reaction-capture",
        "drasi.sqlite/changes" => "drasi-source-sqlite",
        "drasi.sqlite/snapshot" => "drasi-bootstrap-sqlite",
        "drasi.query/indexed" => "drasi-transformer-query",
        "drasi.test/keyed-total" | "drasi.test/results-view" => "drasi-test-components",
        _ => anyhow::bail!("unknown test implementation {implementation}"),
    };
    let executable = PathBuf::from(env!("CARGO_BIN_EXE_drasi-instance-host"));
    let directory = std::env::var_os("DRASI_PLUGIN_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| executable.parent().unwrap().join("plugins"));
    let path = directory.join(format!(
        "{}{}{}",
        std::env::consts::DLL_PREFIX,
        package.replace('-', "_"),
        std::env::consts::DLL_SUFFIX
    ));
    ensure!(
        path.is_file(),
        "build the component library: cargo build -p {package} --features dynamic-plugin"
    );
    Ok((package, path))
}

/// A component of a standard plugin, with its library in the allowlist.
fn standard(
    config: &mut HostConfig,
    section: RoleSection,
    name: &str,
    entry: serde_json::Value,
) -> Result<()> {
    let (_, plugin) = standard_plugin(entry["kind"].as_str().context("kind")?)?;
    if !config.plugins.iter().any(|value| value.path == plugin) {
        config.plugins.push(PluginLibrary {
            path: plugin,
            sha256: None,
        });
    }
    insert(config, section, name, entry)
}

/// A bridge endpoint with its configured component ID. The source's output
/// keeps the link's stream; the reaction reads `inputs`.
fn bridge(
    config: &mut HostConfig,
    name: &str,
    value: &drasi_bridge_common::BridgeConfig,
    role: ComponentRole,
    inputs: &[&str],
) -> Result<()> {
    let source = role == ComponentRole::Source;
    let mut settings = value.settings(role);
    let members = settings.as_object_mut().context("bridge settings")?;
    let derived: &[&str] = if source {
        &["receiverInstance", "receiverEndpoint", "stream"]
    } else {
        &["senderInstance", "senderEndpoint"]
    };
    for key in derived {
        members.remove(*key);
    }
    let entry = if source {
        json!({
            "kind": drasi_bridge_common::BRIDGE_SOURCE, "id": value.receiver_endpoint,
            "config": settings, "streams": {"out": value.stream}
        })
    } else {
        json!({
            "kind": drasi_bridge_common::BRIDGE_REACTION, "id": value.sender_endpoint,
            "config": settings, "inputs": inputs
        })
    };
    let section = if source {
        RoleSection::Sources
    } else {
        RoleSection::Reactions
    };
    insert(config, section, name, entry)
}

/// Authored bridges between the instance and its isolation group's child,
/// stopped through ordered cuts: the child's own cut is the parent's quiesce
/// stage that names only the child's components. Both ends of each link run
/// under the parent's instance ID.
#[test]
fn real_bidirectional_data_drains_through_cuts_before_process_exit() -> Result<()> {
    use drasi_bridge_common::{
        BridgeConfig, Limits, Namespace, PortableDelivery, Profile, Transport,
    };
    let directory = Directory::new()?;
    let mut parent_config = parent(&directory);
    let outgoing = BridgeConfig {
        link_id: "input".into(),
        sender_instance: "parent".into(),
        receiver_instance: "parent".into(),
        sender_endpoint: id(798).clone(),
        receiver_endpoint: id(799).clone(),
        stream: StreamId::try_new("p/input")?,
        peer_stream: StreamId::try_new("c/input")?,
        delivery: PortableDelivery::Events,
        profile: Profile::Volatile,
        failure_scope: drasi_core::interface::FailureMode::ProcessRestart,
        on_permanent_failure: Default::default(),
        namespace: Namespace {
            version: 1,
            source_prefixes: vec![id(962).to_string()],
        },
        transport: Transport::Unix {
            data_path: directory.join("in.d").to_string_lossy().into_owned(),
            control_path: directory.join("in.c").to_string_lossy().into_owned(),
        },
        limits: Limits::default(),
        tls: None,
        mapping_directory: None,
    };
    let mut incoming = outgoing.clone();
    std::mem::swap(&mut incoming.stream, &mut incoming.peer_stream);
    let returning = BridgeConfig {
        link_id: "output".into(),
        sender_instance: "parent".into(),
        receiver_instance: "parent".into(),
        sender_endpoint: id(800).clone(),
        receiver_endpoint: id(801).clone(),
        stream: StreamId::try_new("c/output")?,
        peer_stream: StreamId::try_new("p/output")?,
        transport: Transport::Unix {
            data_path: directory.join("out.d").to_string_lossy().into_owned(),
            control_path: directory.join("out.c").to_string_lossy().into_owned(),
        },
        ..outgoing.clone()
    };
    let mut returned = returning.clone();
    std::mem::swap(&mut returned.stream, &mut returned.peer_stream);
    let name = |value: &str| ComponentName::try_new(value);
    external_ids(&mut parent_config)?;
    standard(
        &mut parent_config,
        RoleSection::Sources,
        "input",
        json!({
            "kind": "drasi.standard/counter", "id": id(962), "autoStart": false,
            "config": {"count": 64, "intervalMs": 20}, "streams": {"out": "p/input"}
        }),
    )?;
    let output = directory.join("results");
    standard(
        &mut parent_config,
        RoleSection::Reactions,
        "capture",
        json!({"kind": "drasi.standard/capture", "config": {"path": output}, "inputs": ["from-child"]}),
    )?;
    bridge(
        &mut parent_config,
        "to-child",
        &outgoing,
        ComponentRole::Reaction,
        &["input"],
    )?;
    // The counter starts later; its link carries changes only, so the
    // bridge does not wait for it to run.
    parent_config
        .definition
        .reactions
        .get_mut("to-child")
        .context("to-child")?
        .inputs = vec![serde_json::from_value(
        json!({"from": "input", "initialState": false}),
    )?];
    bridge(
        &mut parent_config,
        "from-child",
        &returned,
        ComponentRole::Source,
        &[],
    )?;
    bridge(
        &mut parent_config,
        "from-parent",
        &incoming,
        ComponentRole::Source,
        &[],
    )?;
    bridge(
        &mut parent_config,
        "to-parent",
        &returning,
        ComponentRole::Reaction,
        &["arithmetic"],
    )?;
    standard(
        &mut parent_config,
        RoleSection::Transformers,
        "arithmetic",
        json!({
            "kind": "drasi.standard/arithmetic", "config": {"add": 10},
            "inputs": ["from-parent"], "streams": {"out": "c/output"}
        }),
    )?;
    for name in ["from-parent", "arithmetic", "to-parent"] {
        isolate(&mut parent_config, name, Some("child"));
    }
    parent_config.stop_stages = vec![
        StopStage::Quiesce {
            components: vec![
                name("from-parent")?,
                name("arithmetic")?,
                name("to-parent")?,
            ],
        },
        StopStage::Quiesce {
            components: vec![name("input")?, name("to-child")?],
        },
        StopStage::StopChild {
            group: "child".into(),
        },
        StopStage::Quiesce {
            components: vec![name("from-child")?, name("capture")?],
        },
    ];
    let mut parent = HostProcess::spawn(&parent_config, &directory)?;
    let initial = parent.wait(|status| status.ready)?;
    let start = parent.operation(ControlCommand::StartComponents {
        components: vec![id(962)],
    })?;
    assert_eq!(
        parent.wait_operation(start)?.phase,
        OperationPhase::Completed
    );
    let deadline = Instant::now() + WATCHDOG;
    while Instant::now() < deadline {
        if std::fs::read_to_string(&output)
            .unwrap_or_default()
            .lines()
            .count()
            >= 8
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        std::fs::read_to_string(&output)?.lines().count() < 64,
        "the stop request must overlap live bidirectional traffic"
    );
    let stop = parent.operation(ControlCommand::StopTree)?;
    let completed = parent.wait_operation(stop)?;
    assert_eq!(completed.phase, OperationPhase::Completed, "{completed:?}");
    ensure!(
        parent.wait_exit()?.success(),
        "host did not complete graceful process exit"
    );
    let final_observation: HostObservation = serde_json::from_slice(&std::fs::read(
        parent_config.state_dir.join("last-observation.json"),
    )?)?;
    let to_child_cut = format!("egress:{}", id(798));
    let from_child_cut = format!("ingress:{}", id(801));
    let expected = final_observation.stop_cuts[&to_child_cut].client_sequence;
    assert!((8..=64).contains(&expected));
    assert_eq!(
        final_observation.stop_cuts[&from_child_cut].client_sequence,
        expected
    );
    let codec = FactoryRegistry::standard()
        .envelope_codec(std::num::NonZeroUsize::new(1024 * 1024).unwrap())?;
    let mut values = Vec::new();
    for line in std::fs::read_to_string(&output)?.lines() {
        let envelope = codec.decode(line.as_bytes())?;
        for change in GraphChangeCodec::decode_changes(&envelope)? {
            let drasi_core::models::SourceChange::Insert {
                element:
                    drasi_core::models::Element::Node {
                        metadata,
                        properties,
                    },
            } = change
            else {
                panic!("expected graph insertion")
            };
            assert_eq!(metadata.reference.namespace.as_ref(), id(962).as_str());
            let drasi_core::models::ElementValue::Integer(value) = properties.get("value").unwrap()
            else {
                panic!("expected arithmetic value")
            };
            values.push(*value);
        }
    }
    assert_eq!(values, (10..10 + expected as i64).collect::<Vec<i64>>());
    let child = &initial.children[0];
    gone(child.pid.unwrap())?;
    Ok(())
}

#[test]
fn an_empty_bridge_queue_without_a_peer_cut_cannot_claim_graceful_stop() -> Result<()> {
    use drasi_bridge_common::{
        BridgeConfig, BridgeEndpointControl, Limits, Namespace, PortableDelivery, Profile,
        Transport,
    };
    let directory = Directory::new()?;
    let mut config = HostConfig::empty("receiver", directory.join("a"));
    let incoming = BridgeConfig {
        link_id: "inlet".into(),
        sender_instance: "external".into(),
        receiver_instance: "receiver".into(),
        sender_endpoint: id(802).clone(),
        receiver_endpoint: id(803).clone(),
        stream: StreamId::try_new("receiver/in")?,
        peer_stream: StreamId::try_new("external/out")?,
        delivery: PortableDelivery::Events,
        profile: Profile::Volatile,
        failure_scope: drasi_core::interface::FailureMode::ProcessRestart,
        on_permanent_failure: Default::default(),
        namespace: Namespace {
            version: 1,
            source_prefixes: vec!["external/".into()],
        },
        transport: Transport::Unix {
            data_path: directory.join("in.d").to_string_lossy().into_owned(),
            control_path: directory.join("in.c").to_string_lossy().into_owned(),
        },
        limits: Limits::default(),
        tls: None,
        mapping_directory: None,
    };
    external_ids(&mut config)?;
    bridge(&mut config, "inlet", &incoming, ComponentRole::Source, &[])?;
    standard(
        &mut config,
        RoleSection::Reactions,
        "capture",
        json!({
            "kind": "drasi.standard/capture", "config": {"path": directory.join("output")},
            "inputs": ["inlet"]
        }),
    )?;
    config.stop_stages = vec![StopStage::Quiesce {
        components: vec![
            ComponentName::try_new("inlet")?,
            ComponentName::try_new("capture")?,
        ],
    }];
    let mut host = HostProcess::spawn(&config, &directory)?;
    host.wait(|status| status.ready)?;
    let attempt = host.operation(ControlCommand::StopTree)?;
    let refused = host.wait_operation(attempt)?;
    assert_eq!(refused.phase, OperationPhase::Failed);
    assert!(refused
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("no peer-sealed cut"));
    assert!(host
        .status()?
        .components
        .iter()
        .any(|component| component.id == id(803).to_string() && component.lifecycle == "Running"));

    let mut sender = incoming;
    std::mem::swap(&mut sender.stream, &mut sender.peer_stream);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let mut endpoint =
                BridgeEndpointControl::connect(sender, ComponentRole::Reaction, None).await?;
            let cut = endpoint.seal(Duration::from_secs(5)).await?;
            ensure!(cut.client_sequence == 0, "unexpected admitted input");
            Ok::<_, anyhow::Error>(())
        })?;
    host.stop()
}

/// Each value the capture at `path` holds, as the counter's sequence of
/// its element and the difference from the counter's value there.
fn deltas(path: &Path) -> Result<Vec<(u64, i64)>> {
    let codec = FactoryRegistry::standard()
        .envelope_codec(std::num::NonZeroUsize::new(1024 * 1024).unwrap())?;
    let mut deltas = Vec::new();
    for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
        // A line being written is complete at the next read.
        let Ok(envelope) = codec.decode(line.as_bytes()) else {
            continue;
        };
        for change in GraphChangeCodec::decode_changes(&envelope)? {
            let drasi_core::models::SourceChange::Insert {
                element:
                    drasi_core::models::Element::Node {
                        metadata,
                        properties,
                    },
            } = change
            else {
                anyhow::bail!("expected a graph insertion");
            };
            let sequence: u64 = metadata.reference.element_id.parse()?;
            let Some(drasi_core::models::ElementValue::Integer(value)) = properties.get("value")
            else {
                anyhow::bail!("expected an arithmetic value");
            };
            deltas.push((sequence, value - (sequence as i64 - 1)));
        }
    }
    Ok(deltas)
}

/// Waits until the capture at `path` holds a value later than `after` with
/// difference `delta`, and returns the latest sequence it holds.
fn wait_delta(path: &Path, after: u64, delta: i64) -> Result<u64> {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let captured = deltas(path)?;
        if captured
            .iter()
            .any(|(sequence, each)| *sequence > after && *each == delta)
        {
            return Ok(captured
                .iter()
                .map(|(sequence, _)| *sequence)
                .max()
                .unwrap_or(after));
        }
        ensure!(
            Instant::now() < deadline,
            "no value after {after} differs by {delta}; captured={:?}",
            captured.last(),
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Data crosses into an isolation group and back through generated bridges;
/// a change inside the group applies in its child; the component moves out
/// of its group and into another, a new component each time, and its child
/// restarts after a crash, and the data keeps flowing.
#[test]
fn data_crosses_isolation_boundaries_and_follows_changes_moves_and_crashes() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    standard(
        &mut config,
        RoleSection::Sources,
        "input",
        json!({"kind": "drasi.standard/counter", "config": {"count": 100000, "intervalMs": 20}}),
    )?;
    standard(
        &mut config,
        RoleSection::Transformers,
        "arithmetic",
        json!({
            "kind": "drasi.standard/arithmetic", "config": {"add": 10},
            "inputs": ["input"], "isolation": "gpu"
        }),
    )?;
    let output = directory.join("results");
    standard(
        &mut config,
        RoleSection::Reactions,
        "capture",
        json!({"kind": "drasi.standard/capture", "config": {"path": output}, "inputs": ["arithmetic"]}),
    )?;
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.ready)?;
    assert_eq!(status.children[0].group, "gpu");
    let generation = status.children[0].generation;
    let seen = wait_delta(&output, 0, 10)?;
    assert!(deltas(&output)?.iter().all(|(_, delta)| *delta == 10));

    // A change inside the group is planned as one outside it would be:
    // arithmetic is updated only by building it again.
    let mut changed = config.clone();
    changed
        .definition
        .transformers
        .get_mut("arithmetic")
        .context("arithmetic")?
        .config = Some(serde_json::from_value(json!({"add": 20}))?);
    let refused = apply(&host, &changed).unwrap_err().to_string();
    assert!(refused.contains("`replace` directive"), "{refused}");
    // The group's components change in the running child.
    let mut arithmetic = config
        .definition
        .transformers
        .remove("arithmetic")
        .context("arithmetic")?;
    arithmetic.config = Some(serde_json::from_value(json!({"add": 20}))?);
    config
        .definition
        .transformers
        .insert("plus-twenty".into(), arithmetic);
    config
        .definition
        .reactions
        .get_mut("capture")
        .context("capture")?
        .inputs = vec![serde_json::from_value(json!("plus-twenty"))?];
    apply(&host, &config)?;
    let seen = wait_delta(&output, seen, 20)?;
    assert_eq!(host.status()?.children[0].generation, generation);

    // Out of its group: the group's child stops and the data stays local,
    // through a new component.
    let isolated = component_id(&host.client()?, "plus-twenty")?;
    isolate(&mut config, "plus-twenty", None);
    apply(&host, &config)?;
    host.wait(|status| status.children.is_empty())?;
    let seen = wait_delta(&output, seen, 20)?;
    let local = component_id(&host.client()?, "plus-twenty")?;
    assert_ne!(local, isolated);

    // Into another group: a new child runs another new component.
    isolate(&mut config, "plus-twenty", Some("cpu"));
    apply(&host, &config)?;
    assert_ne!(component_id(&host.client()?, "plus-twenty")?, local);
    let status = host
        .wait(|status| status.ready && status.children.iter().any(|child| child.group == "cpu"))?;
    let old = status.children[0].clone();
    let seen = wait_delta(&output, seen, 20)?;

    // A crash: the child starts again, receives its share and the data
    // flows again.
    unsafe {
        libc::kill(old.pid.context("child process")? as i32, libc::SIGKILL);
    }
    host.wait(|status| status.children[0].generation != old.generation)?;
    wait_delta(&output, seen, 20)?;
    host.wait(|status| status.ready)?;

    // The instance stops sending into its children before they stop: the
    // tree stops cleanly while data flows both ways.
    let stop = host.operation(ControlCommand::StopTree)?;
    let outcome = host.wait_operation(stop)?;
    ensure!(
        outcome.phase == OperationPhase::Completed,
        "tree stop failed: {:?}",
        outcome.error
    );
    ensure!(host.wait_exit()?.success(), "normal host shutdown failed");
    Ok(())
}

/// A free loopback port.
fn free_port() -> Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// A SQLite source `items` on `database`, with its file snapshot provider:
/// its table holds three rows when it starts, and `port` takes writes.
fn items(config: &mut HostConfig, database: &Path, port: u16) -> Result<()> {
    let tables = json!(["items"]);
    standard(
        config,
        RoleSection::Sources,
        "items",
        json!({
            "kind": "drasi.sqlite/changes",
            "bootstrap": {"provider": "items-rows"},
            "config": {
                "path": database, "tables": tables, "restApi": true, "restPort": port,
                "initSql": "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, grp TEXT NOT NULL, value INTEGER NOT NULL); INSERT OR IGNORE INTO items (id, grp, value) VALUES (1, 'a', 10), (2, 'a', 20), (3, 'b', 30);"
            }
        }),
    )?;
    standard(
        config,
        RoleSection::BootstrapProviders,
        "items-rows",
        json!({"kind": "drasi.sqlite/snapshot", "config": {"path": database, "tables": tables}}),
    )
}

/// Inserts a row into the SQLite source's table through its REST API.
fn insert_item(port: u16, id: u64, group: &str, value: i64) -> Result<()> {
    use std::io::Read;
    let body = json!({"id": id, "grp": group, "value": value}).to_string();
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let attempt = (|| -> Result<String> {
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            write!(
                stream,
                "POST /api/tables/items HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
            let mut response = String::new();
            stream.read_to_string(&mut response)?;
            Ok(response)
        })();
        match attempt {
            Ok(response) if response.starts_with("HTTP/1.1 200") => return Ok(()),
            // Not listening yet, or paused while its instance changes.
            other => ensure!(
                Instant::now() < deadline,
                "inserting item {id} failed: {other:?}"
            ),
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A results view of `input`, which appends what it applies to `journal`.
fn view(config: &mut HostConfig, name: &str, input: &str, journal: &Path) -> Result<()> {
    standard(
        config,
        RoleSection::Reactions,
        name,
        json!({"kind": "drasi.test/results-view", "config": {"journal": journal}, "inputs": [input]}),
    )
}

/// The events a results view's journal holds: for each, whether it replaced
/// the view's results (a starting state) and the IDs the view held after it.
fn view_events(journal: &Path) -> Result<Vec<(bool, std::collections::BTreeSet<String>)>> {
    let mut held = std::collections::BTreeSet::new();
    let mut events = Vec::new();
    for line in std::fs::read_to_string(journal).unwrap_or_default().lines() {
        // A line being written is complete at the next read.
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            break;
        };
        let replaced = event["event"] == "replaced";
        if replaced {
            held.clear();
        }
        let elements = if replaced {
            event["results"].as_array().cloned().unwrap_or_default()
        } else {
            vec![event["element"].clone()]
        };
        for element in elements {
            // A SQLite row's element ID names its key: `...["integer",<id>]...`.
            let id = element["id"]
                .as_str()
                .unwrap_or_default()
                .split("[\"integer\",")
                .nth(1)
                .unwrap_or_default()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            if element["image"].is_null() {
                held.remove(&id);
            } else {
                held.insert(id);
            }
        }
        events.push((replaced, held.clone()));
    }
    Ok(events)
}

/// Waits until the results view's journal holds a starting state of exactly
/// `ids` after its first `after` events, and returns how many it holds.
fn wait_view_start(journal: &Path, after: usize, ids: &[u64]) -> Result<usize> {
    let expected: std::collections::BTreeSet<String> =
        ids.iter().map(ToString::to_string).collect();
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let events = view_events(journal)?;
        if let Some((_, held)) = events.iter().skip(after).find(|(replaced, _)| *replaced) {
            ensure!(
                held == &expected,
                "the view started from {held:?}, not {expected:?}: {events:?}"
            );
            return Ok(events.len());
        }
        ensure!(
            Instant::now() < deadline,
            "no starting state after event {after}: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until the results view holds exactly `ids`, by changes only after
/// its first `after` events.
fn wait_view_holds(journal: &Path, after: usize, ids: &[u64]) -> Result<()> {
    let expected: std::collections::BTreeSet<String> =
        ids.iter().map(ToString::to_string).collect();
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let events = view_events(journal)?;
        if events.last().is_some_and(|(_, held)| held == &expected) {
            ensure!(
                events.iter().skip(after).all(|(replaced, _)| !replaced),
                "the view started again: {events:?}"
            );
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "the view does not hold {expected:?}: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The values of property `name` of every element the capture at `path`
/// received, in order.
fn captured(path: &Path, name: &str) -> Result<Vec<i64>> {
    let codec = FactoryRegistry::standard()
        .envelope_codec(std::num::NonZeroUsize::new(1024 * 1024).unwrap())?;
    let mut values = Vec::new();
    for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
        // A line being written is complete at the next read.
        let Ok(envelope) = codec.decode(line.as_bytes()) else {
            continue;
        };
        for change in GraphChangeCodec::decode_changes(&envelope)? {
            let element = match change {
                drasi_core::models::SourceChange::Insert { element }
                | drasi_core::models::SourceChange::Update { element, .. }
                | drasi_core::models::SourceChange::Replace { element } => element,
                _ => continue,
            };
            match element.properties().get(name) {
                Some(drasi_core::models::ElementValue::Integer(value)) => values.push(*value),
                Some(drasi_core::models::ElementValue::Float(value)) if value.fract() == 0.0 => {
                    values.push(value.0 as i64)
                }
                _ => {}
            }
        }
    }
    Ok(values)
}

/// Waits until the capture at `path` received an element whose `name` is
/// `value`, and checks that none had `refused`.
fn wait_captured(path: &Path, name: &str, value: i64, refused: &[i64]) -> Result<()> {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let values = captured(path, name)?;
        ensure!(
            !values.iter().any(|seen| refused.contains(seen)),
            "`{name}` was one of {refused:?}: {values:?}"
        );
        if values.contains(&value) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "`{name}` never became {value}: {values:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Readers in an isolation group start from the current contents of a
/// source in the parent, exactly as beside it, then follow its changes: a
/// query, a total and a results view. After the child crashes they start
/// again from the contents as they are then, and so does a reader that
/// restarts on its own.
#[test]
fn readers_in_a_child_start_from_a_parent_sources_current_contents() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    let port = free_port()?;
    items(&mut config, &directory.join("items.db"), port)?;
    standard(
        &mut config,
        RoleSection::Transformers,
        "summary",
        json!({
            "kind": "drasi.query/indexed", "inputs": ["items"], "isolation": "gpu",
            "config": {"query": "MATCH (n:items) RETURN count(n) AS count, sum(n.value) AS total"}
        }),
    )?;
    standard(
        &mut config,
        RoleSection::Transformers,
        "totals",
        json!({
            "kind": "drasi.test/keyed-total", "inputs": ["items"], "isolation": "gpu",
            "config": {"groupBy": "grp", "sum": "value", "scale": 1, "label": "Total"}
        }),
    )?;
    let (summary, totals) = (directory.join("summary"), directory.join("totals"));
    for (name, input, path) in [
        ("summary-out", "summary", &summary),
        ("totals-out", "totals", &totals),
    ] {
        standard(
            &mut config,
            RoleSection::Reactions,
            name,
            json!({
                "kind": "drasi.standard/capture", "config": {"path": path},
                "inputs": [input], "isolation": "gpu"
            }),
        )?;
    }
    let journal = directory.join("view");
    view(&mut config, "view", "items", &journal)?;
    isolate(&mut config, "view", Some("gpu"));
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.ready)?;
    assert_eq!(status.children[0].group, "gpu");

    // Each reader starts from the three rows, then follows a change.
    let seen = wait_view_start(&journal, 0, &[1, 2, 3])?;
    insert_item(port, 4, "b", 40)?;
    wait_view_holds(&journal, seen, &[1, 2, 3, 4])?;
    wait_captured(&summary, "count", 4, &[1])?;
    wait_captured(&summary, "total", 100, &[40])?;
    wait_captured(&totals, "total", 70, &[40])?;

    // The child crashes and starts again: its readers start from the four
    // rows the source holds now, and follow the next change.
    let old = host.status()?.children[0].clone();
    unsafe {
        libc::kill(old.pid.context("child process")? as i32, libc::SIGKILL);
    }
    host.wait(|status| status.ready && status.children[0].generation != old.generation)?;
    let seen = wait_view_start(&journal, seen, &[1, 2, 3, 4])?;
    insert_item(port, 5, "a", 50)?;
    wait_view_holds(&journal, seen, &[1, 2, 3, 4, 5])?;
    wait_captured(&summary, "count", 5, &[1, 2])?;
    wait_captured(&summary, "total", 150, &[50, 90])?;
    wait_captured(&totals, "total", 80, &[50])?;

    // The view alone restarts (a new journal): it starts from all five.
    let restarted = directory.join("view-again");
    config
        .definition
        .reactions
        .get_mut("view")
        .context("view")?
        .config = Some(serde_json::from_value(json!({"journal": restarted}))?);
    apply(&host, &config)?;
    let seen = wait_view_start(&restarted, 0, &[1, 2, 3, 4, 5])?;
    insert_item(port, 6, "b", 60)?;
    wait_view_holds(&restarted, seen, &[1, 2, 3, 4, 5, 6])?;
    host.stop()
}

/// A source in an isolation group: readers in the parent start from its
/// current contents and follow its changes, also after the child crashes
/// and its side of the link starts again, with nothing lost or repeated.
#[test]
fn readers_in_the_parent_start_from_a_child_sources_current_contents() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    let port = free_port()?;
    items(&mut config, &directory.join("items.db"), port)?;
    isolate(&mut config, "items", Some("db"));
    isolate(&mut config, "items-rows", Some("db"));
    standard(
        &mut config,
        RoleSection::Transformers,
        "summary",
        json!({
            "kind": "drasi.query/indexed", "inputs": ["items"],
            "config": {"query": "MATCH (n:items) RETURN count(n) AS count, sum(n.value) AS total"}
        }),
    )?;
    let summary = directory.join("summary");
    standard(
        &mut config,
        RoleSection::Reactions,
        "summary-out",
        json!({"kind": "drasi.standard/capture", "config": {"path": summary}, "inputs": ["summary"]}),
    )?;
    let journal = directory.join("view");
    view(&mut config, "view", "items", &journal)?;
    let mut host = HostProcess::spawn(&config, &directory)?;
    let status = host.wait(|status| status.ready)?;
    assert_eq!(status.children[0].group, "db");

    let seen = wait_view_start(&journal, 0, &[1, 2, 3])?;
    insert_item(port, 4, "b", 40)?;
    wait_view_holds(&journal, seen, &[1, 2, 3, 4])?;
    wait_captured(&summary, "count", 4, &[1])?;

    // The source's child crashes and starts again; its bridge reads the
    // source's contents again, and the parent's readers keep theirs.
    let old = host.status()?.children[0].clone();
    unsafe {
        libc::kill(old.pid.context("child process")? as i32, libc::SIGKILL);
    }
    host.wait(|status| status.ready && status.children[0].generation != old.generation)?;
    insert_item(port, 5, "a", 50)?;
    wait_view_holds(&journal, seen, &[1, 2, 3, 4, 5])?;
    wait_captured(&summary, "count", 5, &[1, 2])?;
    wait_captured(&summary, "total", 150, &[50, 90])?;
    host.stop()
}

/// The events of a results view of keyed totals: for each, whether it
/// replaced the view's results (a starting state), and each group's total
/// after it.
fn total_events(journal: &Path) -> Result<Vec<(bool, std::collections::BTreeMap<String, i64>)>> {
    let mut held = std::collections::BTreeMap::new();
    let mut events = Vec::new();
    for line in std::fs::read_to_string(journal).unwrap_or_default().lines() {
        // A line being written is complete at the next read.
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            break;
        };
        let replaced = event["event"] == "replaced";
        if replaced || event["event"] == "disconnected" {
            held.clear();
        }
        let elements = match event["event"].as_str() {
            Some("replaced") => event["results"].as_array().cloned().unwrap_or_default(),
            Some("changed") => vec![event["element"].clone()],
            _ => Vec::new(),
        };
        for element in elements {
            let group = element["id"].as_str().unwrap_or_default().to_owned();
            match element["image"]["properties"]["total"]
                .as_str()
                .and_then(|total| total.parse().ok())
            {
                Some(total) => held.insert(group, total),
                None => held.remove(&group),
            };
        }
        events.push((replaced, held.clone()));
    }
    Ok(events)
}

/// Waits until the results view of keyed totals at `journal` took a
/// starting state of exactly `totals` after its first `after` events and
/// holds them, and returns how many events it holds.
fn wait_totals_start(journal: &Path, after: usize, totals: &[(&str, i64)]) -> Result<usize> {
    let expected: std::collections::BTreeMap<String, i64> = totals
        .iter()
        .map(|(group, total)| ((*group).to_owned(), *total))
        .collect();
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let events = total_events(journal)?;
        if events
            .iter()
            .skip(after)
            .any(|(replaced, held)| *replaced && held == &expected)
            && events.last().is_some_and(|(_, held)| held == &expected)
        {
            return Ok(events.len());
        }
        ensure!(
            Instant::now() < deadline,
            "no starting state of {expected:?} after event {after}: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Keyed totals of the SQLite rows by group (`totals`), and the totals of
/// those by group (`sums`, ten times them), with a results view of each.
fn rebuilt_totals(
    config: &mut HostConfig,
    directory: &Directory,
    totals: Option<&str>,
    readers: Option<&str>,
) -> Result<(PathBuf, PathBuf)> {
    standard(
        config,
        RoleSection::Transformers,
        "totals",
        json!({
            "kind": "drasi.test/keyed-total", "inputs": ["items"],
            "config": {"groupBy": "grp", "sum": "value", "scale": 1, "label": "Total"}
        }),
    )?;
    isolate(config, "totals", totals);
    standard(
        config,
        RoleSection::Transformers,
        "sums",
        json!({
            "kind": "drasi.test/keyed-total", "inputs": ["totals"],
            "config": {"groupBy": "group", "sum": "total", "scale": 10, "label": "Sum"}
        }),
    )?;
    let (view, sums) = (directory.join("totals-view"), directory.join("sums-view"));
    self::view(config, "totals-view", "totals", &view)?;
    self::view(config, "sums-view", "sums", &sums)?;
    for name in ["sums", "totals-view", "sums-view"] {
        isolate(config, name, readers);
    }
    Ok((view, sums))
}

/// Sets the scale of `totals`, which rebuilds it from its input.
fn rescale(config: &mut HostConfig, scale: i64) -> Result<()> {
    config
        .definition
        .transformers
        .get_mut("totals")
        .context("totals")?
        .config = Some(serde_json::from_value(
        json!({"groupBy": "grp", "sum": "value", "scale": scale, "label": "Total"}),
    )?);
    Ok(())
}

/// Waits until the results view of keyed totals at `journal` holds exactly
/// `totals`, by changes only after its first `after` events.
fn wait_totals_follow(journal: &Path, after: usize, totals: &[(&str, i64)]) -> Result<()> {
    let expected: std::collections::BTreeMap<String, i64> = totals
        .iter()
        .map(|(group, total)| ((*group).to_owned(), *total))
        .collect();
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let events = total_events(journal)?;
        ensure!(
            events.iter().skip(after).all(|(replaced, _)| !replaced),
            "the view started again: {events:?}"
        );
        if events.last().is_some_and(|(_, held)| held == &expected) {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "the view does not hold {expected:?}: {events:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until the parent holds no incomplete update and every component,
/// in the parent and its children, runs.
fn wait_settled(host: &HostProcess) -> Result<()> {
    let deadline = Instant::now() + WATCHDOG;
    loop {
        let pending = match host
            .client()?
            .request(Uuid::new_v4(), ControlCommand::Configuration)
        {
            Ok(ControlReply::Configuration { configuration }) => {
                configuration.pending_updates.len()
            }
            _ => usize::MAX,
        };
        let status = host.status()?;
        if pending == 0
            && status
                .components
                .iter()
                .all(|component| component.lifecycle == "Running")
        {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "the instance does not settle: {pending} incomplete updates, {:?}",
            status.components
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A rebuild in the parent cascades into an isolation group (7.3, 4.6): a
/// reader there that takes a starting state gets a new one, and a stateful
/// one is rebuilt from the rebuilt producer's new contents, which the
/// bridge pair delivers, then both follow its changes; also when the
/// producer is rebuilt while the child is down.
#[test]
fn a_rebuild_in_the_parent_cascades_into_a_child() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    let port = free_port()?;
    items(&mut config, &directory.join("items.db"), port)?;
    let (view, sums) = rebuilt_totals(&mut config, &directory, None, Some("gpu"))?;
    let mut host = HostProcess::spawn(&config, &directory)?;
    host.wait(|status| status.ready)?;
    let seen_view = wait_totals_start(&view, 0, &[("a", 30), ("b", 30)])?;
    let seen_sums = wait_totals_start(&sums, 0, &[("a", 300), ("b", 300)])?;

    rescale(&mut config, 2)?;
    apply(&host, &config)?;
    let seen_view = wait_totals_start(&view, seen_view, &[("a", 60), ("b", 60)])?;
    let seen_sums = wait_totals_start(&sums, seen_sums, &[("a", 600), ("b", 600)])?;
    insert_item(port, 4, "b", 40)?;
    wait_totals_follow(&view, seen_view, &[("a", 60), ("b", 140)])?;
    wait_totals_follow(&sums, seen_sums, &[("a", 600), ("b", 1400)])?;

    // The child is down while the producer is rebuilt: its readers start
    // again from the new contents and follow them.
    let old = host.status()?.children[0].clone();
    unsafe {
        libc::kill(old.pid.context("child process")? as i32, libc::SIGKILL);
    }
    rescale(&mut config, 3)?;
    apply(&host, &config)?;
    host.wait(|status| status.ready && status.children[0].generation != old.generation)?;
    wait_settled(&host)?;
    let seen_view = wait_totals_start(&view, seen_view, &[("a", 90), ("b", 210)])?;
    let seen_sums = wait_totals_start(&sums, seen_sums, &[("a", 900), ("b", 2100)])?;
    insert_item(port, 5, "a", 50)?;
    wait_totals_follow(&view, seen_view, &[("a", 240), ("b", 210)])?;
    wait_totals_follow(&sums, seen_sums, &[("a", 2400), ("b", 2100)])?;
    host.stop()
}

/// A rebuild in an isolation group cascades into the parent (7.3, 4.6): the
/// parent's readers of the rebuilt producer take its new contents, then
/// follow its changes.
#[test]
fn a_rebuild_in_a_child_cascades_into_the_parent() -> Result<()> {
    let directory = Directory::new()?;
    let mut config = parent(&directory);
    let port = free_port()?;
    items(&mut config, &directory.join("items.db"), port)?;
    isolate(&mut config, "items", Some("db"));
    isolate(&mut config, "items-rows", Some("db"));
    let (view, sums) = rebuilt_totals(&mut config, &directory, Some("db"), None)?;
    let mut host = HostProcess::spawn(&config, &directory)?;
    host.wait(|status| status.ready)?;
    let seen_view = wait_totals_start(&view, 0, &[("a", 30), ("b", 30)])?;
    let seen_sums = wait_totals_start(&sums, 0, &[("a", 300), ("b", 300)])?;

    rescale(&mut config, 2)?;
    apply(&host, &config)?;
    let seen_view = wait_totals_start(&view, seen_view, &[("a", 60), ("b", 60)])?;
    let seen_sums = wait_totals_start(&sums, seen_sums, &[("a", 600), ("b", 600)])?;
    insert_item(port, 4, "b", 40)?;
    wait_totals_follow(&view, seen_view, &[("a", 60), ("b", 140)])?;
    wait_totals_follow(&sums, seen_sums, &[("a", 600), ("b", 1400)])?;
    host.stop()
}
