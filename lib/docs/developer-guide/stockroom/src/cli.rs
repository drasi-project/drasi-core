// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::Context;
use drasi_lib::{graph::*, DrasiLib};
use rand::RngCore;
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt, sync::watch};

pub(super) struct Shutdown {
    #[cfg(unix)]
    signal: tokio::signal::unix::Signal,
    #[cfg(windows)]
    signal: tokio::signal::windows::CtrlC,
}

impl Shutdown {
    pub(super) fn new() -> anyhow::Result<Self> {
        #[cfg(unix)]
        let signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        #[cfg(windows)]
        let signal = tokio::signal::windows::ctrl_c()?;
        Ok(Self { signal })
    }

    pub(super) async fn requested(&mut self) -> anyhow::Result<()> {
        self.signal.recv().await.context("Ctrl-C listener closed")
    }
}

pub(super) struct Health {
    inspector: GraphInspector,
    changes: watch::Receiver<Arc<GraphInspection>>,
    sequence: u64,
    retrying: BTreeSet<ComponentId>,
    #[cfg(test)]
    pub(super) notices: Vec<String>,
}

impl Health {
    pub(super) fn new(core: &DrasiLib) -> anyhow::Result<Self> {
        let inspector = core.graph_control()?.inspector();
        let mut changes = inspector.subscribe();
        let initial = changes.borrow_and_update().clone();
        let mut health = Self {
            inspector,
            changes,
            sequence: initial.sequence,
            retrying: BTreeSet::new(),
            #[cfg(test)]
            notices: Vec::new(),
        };
        health.inspect(&initial)?;
        Ok(health)
    }

    // ANCHOR: health-inspect
    fn inspect(&mut self, snapshot: &GraphInspection) -> anyhow::Result<()> {
        let mut failures = Vec::new();
        for (id, component) in &snapshot.observed.components {
            let label = snapshot
                .desired
                .component_by_id(id)
                .map_or_else(|| id.to_string(), |node| node.name.to_string());
            match &component.failure {
                // The graph keeps retrying this input; the component has not failed.
                Some(failure)
                    if failure.phase == FailurePhase::Processing
                        && failure.disposition == FailureDisposition::Retryable
                        && component.lifecycle != ComponentLifecycle::Failed =>
                {
                    if self.retrying.insert(id.clone()) {
                        let cause = delivery_cause(&failure.cause);
                        self.notice(format!("component '{label}' is retrying: {cause}"));
                    }
                }
                Some(failure) => failures.push(
                    anyhow::Error::new(GraphError::Reported {
                        cause: failure.cause.clone(),
                    })
                    .context(format!("component '{label}' failed")),
                ),
                None => {
                    if self.retrying.remove(id) && component.health == ComponentHealth::Healthy {
                        self.notice(format!("component '{label}' recovered"));
                    }
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(
                drasi_lib::error::OperationFailures::new("Stockroom component failure", failures)
                    .into(),
            )
        }
    }
    // ANCHOR_END: health-inspect

    fn notice(&mut self, message: String) {
        eprintln!("{message}");
        #[cfg(test)]
        self.notices.push(message);
    }

    pub(super) fn check(&mut self) -> anyhow::Result<()> {
        drop(self.changes.borrow_and_update());
        // A watch can coalesce a failure followed by cleanup; inspect every retained publication.
        for snapshot in self
            .inspector
            .history(self.sequence)
            .context("component observation history was lost; stop and inspect the graph")?
        {
            self.inspect(&snapshot)?;
            self.sequence = snapshot.sequence;
        }
        Ok(())
    }

    pub(super) async fn failed(&mut self) -> anyhow::Result<()> {
        loop {
            self.check()?;
            self.changes
                .changed()
                .await
                .context("component observation closed")?;
        }
    }
}

pub(super) async fn wait_started(
    core: &DrasiLib,
    name: &str,
    deadline: Duration,
) -> anyhow::Result<()> {
    let component = core
        .graph_control()?
        .component_handle_by_name(&ComponentName::try_new(name)?)?;
    match tokio::time::timeout(deadline, component.wait_started()).await {
        Ok(result) => result.with_context(|| format!("start component '{name}'")),
        Err(error) => {
            let mut waiting = component
                .observed()
                .with_context(|| format!("inspect component '{name}' after readiness timeout"))?
                .waiting_reason()
                .map(|reason| reason.to_string())
                .into_iter()
                .collect::<Vec<_>>();
            // A connection that could not be bound keeps its failure in the
            // graph's observation rather than in the component's.
            let failures = core
                .inspect_graph()?
                .snapshot()
                .observed
                .relationships
                .values()
                .filter_map(|relationship| relationship.failure.as_ref())
                .map(|failure| format!("a connection failed: {}", failure.cause))
                .collect::<BTreeSet<_>>();
            waiting.extend(failures);
            let waiting = if waiting.is_empty() {
                String::new()
            } else {
                format!(" ({})", waiting.join("; "))
            };
            Err(anyhow::Error::new(error)
                .context(format!("wait for component '{name}' readiness{waiting}")))
        }
    }
}

#[cfg(any(test, feature = "plugins"))]
pub(super) async fn accepted_component(
    core: &DrasiLib,
    receipt: &drasi_lib::management::AcceptanceReceipt,
    name: &ComponentName,
) -> anyhow::Result<ComponentHandle> {
    let id = receipt
        .creation
        .as_ref()
        .and_then(|creation| {
            creation
                .components
                .iter()
                .find(|component| &component.name == name)
        })
        .with_context(|| format!("creation receipt did not assign '{name}'"))?
        .id
        .clone();
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(
        status.error.is_none(),
        "accepted component '{name}' could not be realized: {status:?}"
    );
    declared_component(core, &id, name).await
}

pub(super) async fn declared_component(
    core: &DrasiLib,
    id: &ComponentId,
    name: &ComponentName,
) -> anyhow::Result<ComponentHandle> {
    let control = core.graph_control()?;
    let inspector = control.inspector();
    let mut publications = inspector.subscribe();
    tokio::time::timeout(
        Duration::from_secs(10),
        publications.wait_for(|snapshot| snapshot.observed.components.contains_key(id)),
    )
    .await
    .with_context(|| format!("wait for accepted component '{name}' publication"))??;
    Ok(core.graph_control()?.component_handle_by_id(id)?)
}

/// The outermost context and the root cause of one failure.
fn summary<'a>(
    causes: impl IntoIterator<Item = &'a (dyn std::error::Error + 'static)>,
) -> Option<String> {
    let causes: Vec<_> = causes.into_iter().collect();
    let root = causes.last()?.to_string();
    let context = causes.iter().find_map(|cause| {
        cause.source()?;
        let message = cause.to_string();
        // Framework displays may already embed the root cause several times.
        (!message.contains(&root)).then_some(message)
    });
    Some(context.map_or_else(|| root.clone(), |context| format!("{context}: {root}")))
}

/// What a reaction reported, without the graph's component and delivery-class wrappers.
fn delivery_cause(cause: &GraphError) -> String {
    let error: &(dyn std::error::Error + 'static) = cause;
    let chain: Vec<_> = std::iter::successors(Some(error), |error| error.source()).collect();
    // The reaction's own error starts below its delivery classification, if it has one.
    let own = chain
        .iter()
        .rposition(|error| error.is::<DeliveryFailure>())
        .or_else(|| chain.iter().rposition(|error| error.is::<GraphError>()))
        .map_or(0, |wrapper| wrapper + 1);
    summary(chain[own..].iter().copied()).unwrap_or_else(|| error.to_string())
}

pub(super) fn error_messages(error: &anyhow::Error) -> Vec<String> {
    use drasi_lib::error::OperationFailures;
    fn collect(
        error: &anyhow::Error,
        context: Option<&str>,
        messages: &mut Vec<String>,
        seen: &mut BTreeSet<String>,
    ) {
        let within = |message: String| match context {
            Some(context) => format!("{context}: {message}"),
            None => message,
        };
        if let Some(group) = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<OperationFailures>())
        {
            // Keep what was being done, such as shutting down, when a group is wrapped.
            // Transparent wrappers repeat the group's own message; skip those.
            let shown = group.to_string();
            let outer = error
                .chain()
                .take_while(|cause| !cause.is::<OperationFailures>())
                .map(|cause| cause.to_string())
                .find(|message| !message.contains(&shown))
                .map(within);
            for failure in group.failures() {
                collect(failure, outer.as_deref().or(context), messages, seen);
            }
            return;
        }
        if let Some(report) = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<LifecycleReportError>())
        {
            let failures: Vec<_> = match report {
                LifecycleReportError::Start(report) => report
                    .components
                    .iter()
                    .filter_map(|(id, outcome)| {
                        if let StartOutcome::StartFailed(failure) = outcome {
                            Some((format!("start component '{id}'"), failure.cause.clone()))
                        } else {
                            None
                        }
                    })
                    .collect(),
                LifecycleReportError::Stop(report) => report
                    .components
                    .iter()
                    .filter_map(|(id, outcome)| {
                        if let StopOutcome::StopFailed(failure) = outcome {
                            Some((format!("stop component '{id}'"), failure.cause.clone()))
                        } else {
                            None
                        }
                    })
                    .collect(),
                LifecycleReportError::Reconciliation(report) => report
                    .failures
                    .iter()
                    .map(|failure| ("reconcile graph".to_owned(), failure.cause.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            if !failures.is_empty() {
                for (operation, cause) in failures {
                    collect(
                        &anyhow::Error::new(GraphError::Reported { cause }).context(operation),
                        context,
                        messages,
                        seen,
                    );
                }
                return;
            }
        }
        let message = within(summary(error.chain()).unwrap_or_default());
        if seen.insert(message.clone()) {
            messages.push(message);
        }
    }
    let mut messages = Vec::new();
    collect(error, None, &mut messages, &mut BTreeSet::new());
    messages
}

pub(super) async fn keygen(path: &Path) -> anyhow::Result<()> {
    let mut key = [0; 32];
    rand::rngs::OsRng.try_fill_bytes(&mut key)?;
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(path)
        .await
        .with_context(|| format!("create new key file {}", path.display()))?;
    file.write_all(&key).await?;
    file.sync_all().await?;
    println!(
        "Created {}. Keep it private and preserve it with your backups.",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keygen_is_private_and_never_overwrites() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("key");
        keygen(&path).await?;
        let original = tokio::fs::read(&path).await?;
        assert_eq!(original.len(), 32);
        assert!(keygen(&path).await.is_err());
        assert_eq!(tokio::fs::read(&path).await?, original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(path)?.permissions().mode() & 0o077, 0);
        }
        Ok(())
    }

    #[test]
    fn errors_preserve_distinct_causes_without_repeating_context() {
        let error = anyhow::anyhow!("duplicate record key: bolts")
            .context("load")
            .context("start");
        assert_eq!(
            error_messages(&error),
            ["start: duplicate record key: bolts"]
        );
        let group = drasi_lib::error::OperationFailures::new(
            "work and cleanup",
            vec![
                error,
                anyhow::anyhow!("shutdown failed"),
                anyhow::anyhow!("duplicate record key: bolts").context("start"),
            ],
        );
        assert_eq!(
            error_messages(&group.into()),
            ["start: duplicate record key: bolts", "shutdown failed"]
        );
    }

    #[test]
    fn equal_causes_keep_distinct_operation_targets() {
        let group = drasi_lib::error::OperationFailures::new(
            "destinations failed",
            vec![
                anyhow::anyhow!("connection refused").context("webhook A"),
                anyhow::anyhow!("connection refused").context("webhook B"),
            ],
        );
        assert_eq!(
            error_messages(&group.into()),
            ["webhook A: connection refused", "webhook B: connection refused"]
        );
    }

    #[test]
    fn lifecycle_reports_preserve_every_failed_component() -> anyhow::Result<()> {
        let mut components = std::collections::BTreeMap::new();
        for value in [772_u128, 773] {
            let id = drasi_lib::ComponentId::try_new(format!("{value:032x}"))?;
            components.insert(
                id.clone(),
                StartOutcome::StartFailed(ComponentFailure {
                    phase: FailurePhase::Activation,
                    disposition: FailureDisposition::Terminal,
                    cause: Arc::new(GraphError::Component {
                        component: id,
                        operation: "start",
                        source: anyhow::anyhow!("connection refused"),
                    }),
                    timestamp: std::time::SystemTime::now().into(),
                }),
            );
        }
        let error = LifecycleReportError::Start(StartReport {
            revision: GraphRevision(0),
            summary: OperationSummary::CompletedWithFailures,
            components,
        });
        assert_eq!(
            error_messages(&error.into()),
            [
                "start component '00000000-0000-0000-0000-000000000304': connection refused",
                "start component '00000000-0000-0000-0000-000000000305': connection refused"
            ]
        );
        Ok(())
    }
}
