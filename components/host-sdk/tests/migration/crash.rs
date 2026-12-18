// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A crash between the commit of a change and its reconciliation (7.7): a
//! worker process seeds a durable graph on a redb configuration store,
//! drives its source, and applies a change; its store exits the process as
//! soon as the change is committed. This process then opens the same stores,
//! drives the source again, and checks every recorder (each also appends its
//! records to a journal file, read back here) against the oracle: nothing
//! the worker emitted is lost or repeated, and the committed change is in
//! effect.

use std::{path::Path, sync::Arc};

use anyhow::Result;
use async_trait::async_trait;
use drasi_contracts::configuration_change::ConfigurationChange;
use drasi_lib::management::{
    AcceptanceReceipt, AcceptedComponentCreation, ApplyMode, ApplyOptions, CommittedConfiguration,
    ComponentUpdateCompletion, ConfigurationSession, ConfigurationSnapshotSummary,
    ConfigurationStore, DesiredInstance,
};
use drasi_lib::test_support::reconciliation::harness;

use crate::lab::{self, Configuration, Lab};
use crate::run::Run;
use crate::spec::{Spec, Store};

const REQUEST: &str = "crash-request";
const EXIT: i32 = 73;

/// The graph, with every recorder journaled in `directory`.
fn spec(directory: &Path) -> Spec {
    let mut spec = crate::cases::base(Store::Durable);
    for (name, recorder) in &mut spec.recorders {
        recorder.journal = Some(
            directory
                .join(format!("{name}.jsonl"))
                .to_string_lossy()
                .into_owned(),
        );
    }
    spec
}

/// The change the worker commits: the source's seed and the total's label,
/// both in place.
fn changed(spec: &Spec) -> Spec {
    let mut changed = spec.clone();
    changed.sources.get_mut("rows").expect("rows").seed = 23;
    changed.totals.get_mut("totals").expect("totals").label = "Changed".into();
    changed
}

struct ExitAfterCommit(Arc<dyn ConfigurationStore>);
struct ExitSession(Arc<dyn ConfigurationSession>);

#[async_trait]
impl ConfigurationStore for ExitAfterCommit {
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        self.0.capabilities()
    }
    async fn open(&self, id: &str) -> Result<Arc<dyn ConfigurationSession>> {
        Ok(Arc::new(ExitSession(self.0.open(id).await?)))
    }
}

#[async_trait]
impl ConfigurationSession for ExitSession {
    async fn new_request_id(&self) -> Result<String> {
        self.0.new_request_id().await
    }
    async fn load(&self) -> Result<CommittedConfiguration> {
        self.0.load().await
    }
    async fn commit(
        &self,
        expected: u64,
        id: &str,
        definition: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> Result<AcceptanceReceipt> {
        let receipt = self
            .0
            .commit(expected, id, definition, creation, change)
            .await?;
        if id == REQUEST {
            // SAFETY: `_exit` takes no pointers and bypasses native exit
            // handlers while the graph's workers still use RocksDB.
            unsafe { libc::_exit(EXIT) }
        }
        Ok(receipt)
    }
    async fn configuration_changes(&self, after: u64) -> Result<Vec<ConfigurationChange>> {
        self.0.configuration_changes(after).await
    }
    async fn initialize_if_absent(
        &self,
        request_id: &str,
        seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> Result<Option<AcceptanceReceipt>> {
        self.0.initialize_if_absent(request_id, seed).await
    }
    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> Result<CommittedConfiguration> {
        self.0.complete_updates(expected, updates).await
    }
    async fn receipt(&self, id: &str) -> Result<Option<AcceptanceReceipt>> {
        self.0.receipt(id).await
    }
    async fn snapshot(&self, id: &str) -> Result<CommittedConfiguration> {
        self.0.snapshot(id).await
    }
    async fn load_snapshot(&self, id: &str) -> Result<Option<CommittedConfiguration>> {
        self.0.load_snapshot(id).await
    }
    async fn list_snapshots(
        &self,
        after: Option<&str>,
        limit: std::num::NonZeroUsize,
    ) -> Result<Vec<ConfigurationSnapshotSummary>> {
        self.0.list_snapshots(after, limit).await
    }
    async fn delete_snapshot(&self, name: &str, expected: u64) -> Result<bool> {
        self.0.delete_snapshot(name, expected).await
    }
    async fn journal_incarnation(&self) -> Result<Option<u64>> {
        self.0.journal_incarnation().await
    }
    async fn keep_journal_incarnation(&self, incarnation: u64) -> Result<u64> {
        self.0.keep_journal_incarnation(incarnation).await
    }
    async fn close(&self) -> Result<()> {
        self.0.close().await
    }
}

/// The worker: seeds the graph, drives 20 steps until every recorder has
/// them, and applies the change; the store exits the process at its commit.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "the subprocess crash worker, run only by migration_crash_recovers_without_loss_or_duplication"]
async fn migration_crash_worker() -> Result<()> {
    let directory = std::path::PathBuf::from(
        std::env::var_os("DRASI_MIGRATION_CRASH_DIRECTORY").expect("the worker's directory"),
    );
    let spec = spec(&directory);
    let store: Arc<dyn ConfigurationStore> = Arc::new(ExitAfterCommit(lab::redb(&directory)?));
    let core = lab::builder_on(&directory, Some(store), &spec.definition())?
        .build()
        .await?;
    let lab = Lab {
        core,
        directory: directory.clone(),
        configuration: Configuration::Redb,
        owned: None,
    };
    lab.start().await?;
    let mut run = Run::adopt(lab, &spec);
    run.emit("rows", 20).await?;
    run.check().await?;
    run.lab
        .core
        .apply_definition(
            &changed(&spec).definition(),
            ApplyOptions {
                mode: ApplyMode::Replace,
                request_id: Some(REQUEST.into()),
                ..ApplyOptions::default()
            },
        )
        .await?;
    harness::settle(&run.lab.core).await?;
    anyhow::bail!("the worker was not interrupted at its commit")
}

#[test]
fn migration_crash_recovers_without_loss_or_duplication() -> Result<()> {
    let directory = lab::directory();
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "crash::migration_crash_worker",
            "--ignored",
            "--nocapture",
        ])
        .env("DRASI_MIGRATION_CRASH_DIRECTORY", directory.path())
        .output()?;
    anyhow::ensure!(
        output.status.code() == Some(EXIT),
        "the worker ended with {:?}:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let recovered = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let seeded = spec(directory.path());
            let changed = changed(&seeded);
            let lab = Lab::open(directory.path(), Configuration::Redb, &seeded).await?;
            let committed = lab.core.desired_configuration()?;
            anyhow::ensure!(
                lab.core.configuration_receipt(REQUEST).await?.is_some(),
                "the change was not committed"
            );
            lab.start().await?;
            harness::converged(&lab.core, Some(&changed.definition())).await?;
            anyhow::ensure!(committed.revision >= 2);
            let mut run = Run::adopt(lab, &seeded);
            run.model.emit("rows", 20);
            run.model.spec = changed;
            run.emit("rows", 20).await?;
            run.check().await?;
            run.lab.core.shutdown().await?;
            Ok(())
        });
    crate::findings::judge(
        "migration_crash_recovers_without_loss_or_duplication",
        Some(Store::Durable),
        recovered,
    )
}
