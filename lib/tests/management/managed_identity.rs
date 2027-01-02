// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use async_trait::async_trait;
use drasi_contracts::contract::Data;
use drasi_lib::{graph::*, management::*, DrasiLib, Entry};
use drasi_scripted_components::{Hook, ScriptedReaction, Scripts};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use super::new_data_path::disposed_with;
use crate::support::REACTION;

mod journal;
mod removed_keys;
mod updates;

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("managed identity fixture")
}

#[derive(Serialize, Deserialize)]
struct Document {
    stored: StoredConfiguration,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            stored: StoredConfiguration::new(None, true),
            snapshots: BTreeMap::new(),
        }
    }
}

impl Document {
    /// The committed configuration, with its incomplete updates.
    fn current(&self) -> CommittedConfiguration {
        self.stored.load().expect("managed identity fixture")
    }
}

fn load(path: &Path) -> anyhow::Result<Document> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn save(path: &Path, value: &Document) -> anyhow::Result<()> {
    use std::io::Write;
    let staging = path.with_extension("next");
    let mut file = std::fs::File::create(&staging)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    std::fs::rename(staging, path)?;
    Ok(())
}

struct OwnedFile(PathBuf);
impl OwnedFile {
    fn new() -> anyhow::Result<Self> {
        let path = PathBuf::from(format!(".managed-identity-{}.yaml", uuid::Uuid::new_v4()));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        save(&path, &Document::default())?;
        Ok(Self(path))
    }
}
impl Drop for OwnedFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("next"));
    }
}

struct FileStore {
    path: PathBuf,
    writes: Mutex<()>,
    owned: Arc<AtomicBool>,
    lose_reply: AtomicBool,
    reject_commit: AtomicBool,
    reject_complete: AtomicBool,
    lose_complete_reply: AtomicBool,
}
impl FileStore {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            writes: Mutex::new(()),
            owned: Arc::new(AtomicBool::new(false)),
            lose_reply: AtomicBool::new(false),
            reject_commit: AtomicBool::new(false),
            reject_complete: AtomicBool::new(false),
            lose_complete_reply: AtomicBool::new(false),
        }
    }
}
struct Session(Arc<FileStore>);
struct Provider(Arc<FileStore>);

#[async_trait]
impl ConfigurationStore for Provider {
    fn is_persistent(&self) -> bool {
        true
    }

    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        anyhow::ensure!(
            !self.0.owned.swap(true, Ordering::SeqCst),
            "file already owned"
        );
        Ok(Arc::new(Session(self.0.clone())))
    }
}

#[async_trait]
impl ConfigurationSession for Session {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        load(&self.0.path)?.stored.load()
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&drasi_contracts::configuration_change::ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        anyhow::ensure!(
            !self.0.reject_commit.swap(false, Ordering::SeqCst),
            "fixture rejected the configuration write"
        );
        let mut document = load(&self.0.path)?;
        let receipt = document
            .stored
            .commit(expected, request, desired, creation, change)?;
        save(&self.0.path, &document)?;
        anyhow::ensure!(
            !self.0.lose_reply.swap(false, Ordering::SeqCst),
            "lost commit acknowledgement"
        );
        Ok(receipt)
    }
    async fn configuration_changes(
        &self,
        after: u64,
    ) -> anyhow::Result<Vec<drasi_contracts::configuration_change::ConfigurationChange>> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        load(&self.0.path)?.stored.configuration_changes(after)
    }
    async fn initialize_if_absent(
        &self,
        request: &str,
        seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let configured = {
            let _lock = self.0.writes.lock().expect("managed identity fixture");
            load(&self.0.path)?.stored.is_configured()
        };
        if configured {
            return Ok(None);
        }
        let initial = seed()?;
        let (creation, change) = (initial.creation.as_ref(), initial.change.as_ref());
        self.commit(0, request, &initial.desired, creation, change)
            .await
            .map(Some)
    }

    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        anyhow::ensure!(
            !self.0.reject_complete.load(Ordering::Acquire),
            "fixture rejected update completion"
        );
        let mut document = load(&self.0.path)?;
        let current = document.stored.complete_updates(expected, updates)?;
        save(&self.0.path, &document)?;
        anyhow::ensure!(
            !self.0.lose_complete_reply.swap(false, Ordering::AcqRel),
            "lost update completion acknowledgement"
        );
        Ok(current)
    }
    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        let mut document = load(&self.0.path)?;
        let current = document.stored.end_change(revision)?;
        save(&self.0.path, &document)?;
        Ok(current)
    }
    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        let mut document = load(&self.0.path)?;
        let current = document.stored.set_switch(component, is_on)?;
        save(&self.0.path, &document)?;
        Ok(current)
    }
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        Ok(load(&self.0.path)?.stored.receipt(request))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        let mut document = load(&self.0.path)?;
        let current = document.stored.snapshot()?;
        anyhow::ensure!(
            !document.snapshots.contains_key(name),
            ManagementError::SnapshotExists(name.into())
        );
        document.snapshots.insert(name.into(), current.clone());
        save(&self.0.path, &document)?;
        Ok(current)
    }
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        Ok(load(&self.0.path)?.snapshots.get(name).cloned())
    }
    async fn close(&self) -> anyhow::Result<()> {
        self.0.owned.store(false, Ordering::SeqCst);
        Ok(())
    }
}

async fn settle(core: &DrasiLib) -> anyhow::Result<()> {
    let state = tokio::time::timeout(Duration::from_secs(10), core.reconcile()).await??;
    anyhow::ensure!(
        state.error.is_none() && state.resource_errors.is_empty(),
        "reconciliation failed: {state:?}"
    );
    for (id, component) in core.graph_control()?.observed().components.iter() {
        anyhow::ensure!(
            component.failure.is_none(),
            "component {id} failed: {:?}",
            component.failure
        );
    }
    Ok(())
}

struct PluginResources;

#[async_trait]
impl ManagementResourceResolver for PluginResources {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        configuration: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let ResourceEntry::Custom { config, .. } = configuration else {
            anyhow::bail!("fixture resources are custom entries");
        };
        anyhow::ensure!(config["fail"] != true, "fixture resource is unavailable");
        Ok(ResourceHandle::new(specification.purpose, Arc::new(())))
    }
}

#[tokio::test]
async fn resource_only_failures_remain_visible_and_repairable() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let core = DrasiLib::builder()
        .with_id("resource-owner")
        .with_plugins(&Plugins::new(Arc::new(PluginResources)))
        .with_configuration_store(Arc::new(Provider(Arc::new(FileStore::new(file.0.clone())))))
        .build()
        .await?;
    let resource = ResourceId::try_new("metadata-only")?;
    let mut desired = DesiredInstance::default();
    desired.topology.resources.push(ResourceSpecification {
        id: resource.clone(),
        purpose: ResourcePurpose::Component,
        ownership: ResourceOwnership::Borrowed,
        binding: "fixture".into(),
    });
    desired.topology.resource_configurations.insert(
        resource.clone(),
        ResourceEntry::custom("test.lib/fixture", serde_json::json!({"fail":true}))?,
    );
    let receipt = crate::support::apply_desired(&core, 0, "resource", desired.clone()).await?;
    let failed = core.reconcile().await?;
    assert!(!failed.topology_converged);
    // A resource with no component is read through the graph-level
    // interface: no component's list of what needs fixing can name it.
    let status = core.reconcile().await?;
    assert!(!status.topology_converged);
    assert!(status.resource_errors.contains_key(&resource));
    desired.topology.resource_configurations.insert(
        resource,
        ResourceEntry::custom("test.lib/fixture", serde_json::json!({"fail":false}))?,
    );
    crate::support::apply_desired(&core, receipt.revision, "repair", desired).await?;
    settle(&core).await?;
    assert!(core.reconcile().await?.topology_converged);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn component_removal_is_replayable_and_erases_state() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let scripts = Scripts::new();
    let core = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component::<ScriptedReaction>()
        .with_configuration_store(Arc::new(Provider(Arc::new(FileStore::new(file.0.clone())))))
        .build()
        .await?;
    let entry = Entry::kind(REACTION).auto_start(false);
    core.add_reaction("subscriber", entry)
        .expected_revision(0)
        .request_id("create")
        .await?;
    settle(&core).await?;
    let reaction = core.component("subscriber").await?.id;
    let (section, mut entry) = core.component_entry("subscriber")?;
    entry.description = Some("Reads orders.".into());
    let described = crate::support::one_entry(section, "subscriber", entry);
    core.apply(Request::merge(described))
        .request_id("describe")
        .await?;
    settle(&core).await?;
    let committed = core.configuration()?;
    assert_eq!(
        committed.desired.configuration.components[&reaction]
            .description
            .as_deref(),
        Some("Reads orders.")
    );

    // A stale expected revision and an unknown name are refused and change
    // nothing.
    assert!(core
        .remove_component("subscriber")
        .request_id("remove-stale")
        .expected_revision(committed.revision + 1)
        .await
        .is_err());
    assert!(core.remove_component("absent").await.is_err());
    assert_eq!(load(&file.0)?.current().revision, committed.revision);
    let subscriber = scripts.script("subscriber");
    assert_eq!(subscriber.count(Hook::Dispose), 0);

    let receipt = core
        .remove_component("subscriber")
        .request_id("remove-subscriber")
        .expected_revision(committed.revision)
        .await?
        .receipt;
    core.settled(receipt.revision).await?;
    settle(&core).await?;
    assert!(core.component("subscriber").await.is_err());
    assert_eq!(disposed_with(&subscriber), [Data::Erase]);
    assert!(core.configuration()?.desired.configuration.is_empty());
    // The same request sent again returns the stored receipt.
    assert_eq!(
        core.remove_component("subscriber")
            .request_id("remove-subscriber")
            .expected_revision(committed.revision)
            .await?
            .receipt,
        receipt
    );
    // The same request ID for another component conflicts.
    assert!(core
        .remove_component("absent")
        .request_id("remove-subscriber")
        .await
        .is_err());
    core.shutdown().await.result?;
    Ok(())
}
