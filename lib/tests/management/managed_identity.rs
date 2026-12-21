// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use async_trait::async_trait;
use drasi_lib::{graph::*, management::*, DrasiLib};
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

mod journal;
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
    fn capabilities(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::management::persistent_configuration_claims()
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
        _request_id: &str,
        _seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Err(drasi_lib::management::ManagementError::UnsupportedOperation("initialization").into())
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
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        Ok(load(&self.0.path)?.stored.receipt(request))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        let mut document = load(&self.0.path)?;
        let current = document.stored.load()?;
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
    let state =
        tokio::time::timeout(Duration::from_secs(10), core.reconcile_desired_state()).await??;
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

struct PluginReaction(ComponentDescriptor);

#[async_trait]
impl Component for PluginReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.0
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook start, StartContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
    drasi_lib::passive_component_lifecycle!(@hook stop, StopContext);
    // It owns no state, so an erasing disposal has nothing to remove.
    drasi_lib::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait]
impl Reaction for PluginReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, _: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

struct PluginComponentFactory(FactoryDescriptor);

#[async_trait]
impl ComponentFactory for PluginComponentFactory {
    fn declare(
        &self,
        _context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_lib::graph::InstanceDeclaration> {
        Ok(drasi_lib::graph::InstanceDeclaration::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        _: drasi_lib::graph::ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            // A reaction, so the component management API can remove it.
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?,
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: self.0.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        Ok(ConstructedComponent::reaction(Box::new(PluginReaction(
            context.specification.descriptor.clone(),
        ))))
    }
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
        .with_management_resources(Arc::new(PluginResources))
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
    let failed = core.reconcile_desired_state().await?;
    assert!(!failed.topology_converged);
    // A resource with no component is read through the graph-level
    // interface: no component's list of what needs fixing can name it.
    let status = core.reconcile_desired_state().await?;
    assert!(!status.topology_converged);
    assert!(status.resource_errors.contains_key(&resource));
    desired.topology.resource_configurations.insert(
        resource,
        ResourceEntry::custom("test.lib/fixture", serde_json::json!({"fail":false}))?,
    );
    crate::support::apply_desired(&core, receipt.revision, "repair", desired).await?;
    settle(&core).await?;
    assert!(core.reconcile_desired_state().await?.topology_converged);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn component_removal_is_replayable_and_erases_state() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let factory = Arc::new(PluginComponentFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("identity.reaction/plugin", "1")?,
        role: ComponentRole::Reaction,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: BTreeMap::new(),
            allow_additional: false,
        },
        dependencies: BTreeMap::new(),
    }));
    let mut factories = FactoryRegistry::default();
    factories.register(factory.clone())?;
    let core = DrasiLib::builder()
        .with_id("removal-owner")
        .with_component_factories(factories)
        .with_configuration_store(Arc::new(Provider(Arc::new(FileStore::new(file.0.clone())))))
        .build()
        .await?;
    core.apply(Request::merge(crate::support::one_entry(
        drasi_lib::definition::RoleSection::Reactions,
        "subscriber",
        drasi_lib::definition::ComponentEntry {
            kind: factory.0.implementation.name.to_string(),
            version: Some(factory.0.implementation.version.to_string()),
            config: serde_json::json!({}).as_object().cloned(),
            auto_start: Some(false),
            ..Default::default()
        },
    )))
    .expected_revision(0)
    .request_id("create")
    .await?;
    settle(&core).await?;
    let reaction = core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&name("subscriber"))?
        .id()
        .clone();
    let mut described = core.configuration()?;
    described.desired.configuration.components.insert(
        reaction.clone(),
        ComponentRecord {
            description: Some("Consumes orders.".into()),
            ..Default::default()
        },
    );
    crate::support::apply_desired(&core, described.revision, "describe", described.desired).await?;
    settle(&core).await?;
    let committed = core.configuration()?;
    assert_eq!(
        committed.desired.configuration.components[&reaction]
            .description
            .as_deref(),
        Some("Consumes orders.")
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

    let receipt = core
        .remove_component("subscriber")
        .request_id("remove-subscriber")
        .expected_revision(committed.revision)
        .await?
        .receipt;
    core.settled(receipt.revision).await?;
    settle(&core).await?;
    assert!(core
        .graph_control()
        .unwrap()
        .component_handle_by_name(&name("subscriber"))
        .is_err());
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
