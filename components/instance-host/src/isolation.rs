// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The child instances of isolation groups (4.6): the host's
//! [`IsolationHost`]. Each group's child is this executable in its own
//! process, started under the host's supervision with the parent's plugins,
//! providers and budgets and the environment its share names, and with no
//! configuration of its own. A task per group sends the child the
//! operations that make its configuration the latest share, whenever the
//! share changes and whenever the child starts again.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_lib::management::isolation::{
    applicable_directives, share_operations, IsolatedShare, IsolationHost,
};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use uuid::Uuid;

use crate::{
    config::{HostConfig, StopStage},
    protocol::{ControlCommand, ControlReply, OperationPhase},
    supervisor::{ChildEnvironment, ChildIntent, ChildObservation, ChildSupervisor, Registration},
};

/// How often an operation the child accepted is read while it runs, and how
/// long the group's task waits before it tries an unavailable child again.
const POLL: Duration = Duration::from_millis(20);

/// The child instances of this host's isolation groups.
pub struct ChildInstances {
    supervisor: ChildSupervisor,
    parent: HostConfig,
    groups: tokio::sync::Mutex<BTreeMap<String, Group>>,
    /// The number of the latest share given to any group.
    shares: std::sync::atomic::AtomicU64,
}

struct Group {
    registration: Registration,
    share: watch::Sender<Option<(u64, IsolatedShare)>>,
    synced: watch::Receiver<Synced>,
    task: tokio::task::JoinHandle<()>,
}

/// What the child of a group last applied.
#[derive(Clone, Default)]
struct Synced {
    /// The number of the share the child last tried to apply.
    share: Option<u64>,
    /// Why it did not apply it.
    error: Option<String>,
}

impl ChildInstances {
    /// The child instances of the host whose manifest is `parent`, started
    /// by `supervisor`.
    pub fn new(supervisor: ChildSupervisor, parent: HostConfig) -> Self {
        Self {
            supervisor,
            parent,
            groups: tokio::sync::Mutex::new(BTreeMap::new()),
            shares: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The manifest of `group`'s child: the parent's plugins, providers and
    /// budgets, its own state directory beneath the parent's, the parent's
    /// quiesce stages that name only components of `share`, no graph and no
    /// configuration store.
    fn child_config(&self, group: &str, share: &IsolatedShare) -> HostConfig {
        let mut config = HostConfig::empty(
            format!("{}.{group}", self.parent.instance_id),
            self.parent.state_dir.join("i").join(group),
        );
        config.plugins = self.parent.plugins.clone();
        config.providers = self.parent.providers.clone();
        config.runtime = self.parent.runtime.clone();
        let names: BTreeSet<&str> = share
            .desired
            .topology
            .components
            .iter()
            .map(|component| component.name.as_str())
            .collect();
        config.stop_stages = self
            .parent
            .stop_stages
            .iter()
            .filter(|stage| match stage {
                StopStage::Quiesce { components } => {
                    components.iter().all(|name| names.contains(name.as_str()))
                }
                StopStage::StopChild { .. } => false,
            })
            .cloned()
            .collect();
        config
    }

    async fn register(&self, share: &IsolatedShare) -> Result<Group> {
        let environment = ChildEnvironment {
            instance_id: share.instance_id.clone(),
            parameters: share.parameters.clone(),
            temporary_directory: share.temporary_directory.clone(),
        };
        let registration = self
            .supervisor
            .register(
                share.group.clone(),
                self.child_config(&share.group, share),
                environment,
            )
            .await?;
        let observation = registration.observed.borrow().clone();
        match observation.generation {
            Some(generation) if observation.ownership_lost => {
                self.supervisor.repair(&share.group, generation).await?;
            }
            _ => {
                self.supervisor.start(&registration).await?;
            }
        }
        let (send, shares) = watch::channel(None);
        let (synced_send, synced) = watch::channel(Synced::default());
        let task = tokio::spawn(synchronize(
            self.supervisor.clone(),
            share.group.clone(),
            registration.observed.clone(),
            shares,
            synced_send,
            Duration::from_millis(self.parent.runtime.operation_timeout_ms),
        ));
        Ok(Group {
            registration,
            share: send,
            synced,
            task,
        })
    }
}

#[async_trait]
impl IsolationHost for ChildInstances {
    async fn apply(&self, share: IsolatedShare) -> Result<()> {
        let group_name = share.group.clone();
        let number = self
            .shares
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let mut groups = self.groups.lock().await;
        if !groups.contains_key(&group_name) {
            let group = self.register(&share).await?;
            groups.insert(group_name.clone(), group);
        }
        let group = groups
            .get(&group_name)
            .context("registered isolation group")?;
        anyhow::ensure!(
            group.registration.observed.borrow().intent == ChildIntent::Running,
            "the child instance of isolation group `{group_name}` is stopped"
        );
        group.share.send_replace(Some((number, share)));
        let mut synced = group.synced.clone();
        drop(groups);
        let deadline = Duration::from_millis(
            self.parent
                .runtime
                .startup_timeout_ms
                .saturating_add(self.parent.runtime.operation_timeout_ms),
        );
        let outcome = tokio::time::timeout(
            deadline,
            synced.wait_for(|synced| synced.share.is_some_and(|share| share >= number)),
        )
        .await
        .context("the child instance did not apply its share in time")?
        .context("the child instance's synchronization stopped")?
        .clone();
        match outcome.error {
            None => Ok(()),
            Some(error) => anyhow::bail!("the child instance refused its share: {error}"),
        }
    }

    async fn retain(&self, keep: &BTreeSet<String>) -> Result<()> {
        let mut groups = self.groups.lock().await;
        let removed: Vec<String> = groups
            .keys()
            .filter(|group| !keep.contains(*group))
            .cloned()
            .collect();
        for name in removed {
            if let Some(group) = groups.remove(&name) {
                group.task.abort();
                self.supervisor.stop_registered(&group.registration).await?;
                self.supervisor.release(&name).await?;
            }
        }
        Ok(())
    }
}

/// Sends `group`'s child the operations that make its configuration the
/// latest share: after each new share, and after each start of the child.
async fn synchronize(
    supervisor: ChildSupervisor,
    group: String,
    mut observed: watch::Receiver<ChildObservation>,
    mut shares: watch::Receiver<Option<(u64, IsolatedShare)>>,
    synced: watch::Sender<Synced>,
    timeout: Duration,
) {
    // The last share sent to the child, its process generation and why the
    // child refused it, if it did.
    let mut applied: Option<(Uuid, IsolatedShare, Option<String>)> = None;
    // The rebuilds the child of that generation took: each is sent once.
    let mut delivered = BTreeSet::new();
    loop {
        let observation = observed.borrow_and_update().clone();
        let share = shares.borrow_and_update().clone();
        let generation = observation.generation.filter(|_| !observation.reaped);
        let mut retry = false;
        match (generation, share) {
            (None, _) => {
                applied = None;
                delivered.clear();
                if synced.borrow().share.is_some() {
                    synced.send_replace(Synced::default());
                }
            }
            (Some(generation), Some((number, mut share))) => {
                if applied
                    .as_ref()
                    .is_some_and(|(applied, _, _)| *applied != generation)
                {
                    delivered.clear();
                }
                share
                    .rebuilds
                    .retain(|_, plan| !delivered.contains(&plan.operation_id));
                let current = applied.as_ref().filter(|(applied, last, _)| {
                    *applied == generation
                        && last.desired == share.desired
                        && last.directives == share.directives
                        && last.rebuilds == share.rebuilds
                });
                if let Some((_, _, error)) = current {
                    if synced.borrow().share.is_none_or(|synced| synced < number) {
                        synced.send_replace(Synced {
                            share: Some(number),
                            error: error.clone(),
                        });
                    }
                } else {
                    if applied
                        .as_ref()
                        .is_some_and(|(applied, _, _)| *applied != generation)
                    {
                        synced.send_replace(Synced::default());
                    }
                    match send(&supervisor, &group, generation, &share, timeout).await {
                        Ok(()) => {
                            synced.send_replace(Synced {
                                share: Some(number),
                                error: None,
                            });
                            delivered.extend(
                                share
                                    .rebuilds
                                    .values()
                                    .map(|plan| plan.operation_id.clone()),
                            );
                            applied = Some((generation, share, None));
                        }
                        Err(Failure::Refused(error)) => {
                            synced.send_replace(Synced {
                                share: Some(number),
                                error: Some(error.clone()),
                            });
                            applied = Some((generation, share, Some(error)));
                        }
                        Err(Failure::Unavailable) => retry = true,
                    }
                }
            }
            (Some(_), None) => {}
        }
        let wait = async {
            if retry {
                tokio::time::sleep(POLL).await;
                true
            } else {
                std::future::pending::<bool>().await
            }
        };
        tokio::select! {
            changed = observed.changed() => if changed.is_err() { return },
            changed = shares.changed() => if changed.is_err() { return },
            _ = wait => {}
        }
    }
}

enum Failure {
    /// The child refused the operations: trying again changes nothing.
    Refused(String),
    /// The child could not be asked, or did not answer: it is starting, has
    /// stopped or is busy.
    Unavailable,
}

/// Sends the child of `group`, in process generation `generation`, the
/// operations and directives that make its configuration `share`, with the
/// parent's plans of the rebuilds that cross into it, and waits until it
/// applied them.
async fn send(
    supervisor: &ChildSupervisor,
    group: &str,
    generation: Uuid,
    share: &IsolatedShare,
    timeout: Duration,
) -> std::result::Result<(), Failure> {
    let client = supervisor
        .client(group)
        .filter(|client| client.credentials.generation == generation)
        .ok_or(Failure::Unavailable)?;
    let ControlReply::Configuration { configuration } = client
        .request_async(Uuid::new_v4(), ControlCommand::Configuration)
        .await
        .map_err(|_| Failure::Unavailable)?
    else {
        return Err(Failure::Refused(
            "the child did not report its configuration".into(),
        ));
    };
    if configuration.desired.topology.components.is_empty() {
        remove_stale_sockets(share);
    }
    let operations = share_operations(&configuration.desired, share)
        .map_err(|error| Failure::Refused(format!("{error:#}")))?;
    let directives = applicable_directives(&share.desired, &share.directives);
    if operations.is_empty() && directives.is_empty() {
        return Ok(());
    }
    let command = ControlCommand::ApplyOperations {
        expected_revision: configuration.revision,
        operations,
        directives,
    };
    let request = request_id(generation, share.revision, &command)
        .map_err(|error| Failure::Refused(format!("{error:#}")))?;
    match client
        .request_async(request, command)
        .await
        .map_err(|_| Failure::Unavailable)?
    {
        ControlReply::Accepted { operation_id } if operation_id == request => {}
        _ => {
            return Err(Failure::Refused(
                "the child did not accept its share".into(),
            ))
        }
    }
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(ControlReply::Operation { operation }) = client
            .request_async(
                Uuid::new_v4(),
                ControlCommand::Operation {
                    operation_id: request,
                },
            )
            .await
        {
            match operation.phase {
                OperationPhase::Completed => return Ok(()),
                OperationPhase::Failed => {
                    return Err(Failure::Refused(
                        operation
                            .error
                            .unwrap_or_else(|| "no reason given".to_owned()),
                    ))
                }
                OperationPhase::Accepted | OperationPhase::Running | OperationPhase::Incomplete => {
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(Failure::Unavailable);
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Removes what an earlier process of the child left at the socket paths its
/// bridge sources bind: a child that runs nothing yet has bound none of
/// them, and an earlier process that stopped unexpectedly left its sockets.
/// A child's paths are its own (`place_bridges` marks them with its group).
fn remove_stale_sockets(share: &IsolatedShare) {
    use std::os::unix::fs::FileTypeExt;
    for component in &share.desired.topology.components {
        let drasi_lib::graph::ComponentConstruction::Factory(specification) =
            &component.construction
        else {
            continue;
        };
        if specification.implementation.name.as_ref() != drasi_bridge_common::BRIDGE_SOURCE {
            continue;
        }
        let Some(transport) = specification
            .configuration
            .get("transport")
            .and_then(drasi_lib::graph::ConfigurationValue::literal)
        else {
            continue;
        };
        if transport.get("kind").and_then(serde_json::Value::as_str) != Some("unix") {
            continue;
        }
        for key in ["dataPath", "controlPath"] {
            let Some(path) = transport.get(key).and_then(serde_json::Value::as_str) else {
                continue;
            };
            if std::fs::symlink_metadata(path)
                .is_ok_and(|metadata| metadata.file_type().is_socket())
            {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// The control request of one share for one process generation: a retry of
/// the same operations is the same request to the child.
fn request_id(generation: Uuid, revision: u64, command: &ControlCommand) -> Result<Uuid> {
    let mut digest = Sha256::new();
    digest.update(b"drasi/isolation/1\0");
    digest.update(generation.as_bytes());
    digest.update(revision.to_be_bytes());
    digest.update(serde_json::to_vec(command)?);
    let digest = digest.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    Ok(Uuid::from_bytes(bytes))
}
