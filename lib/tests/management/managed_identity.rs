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

mod updates;

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("managed identity fixture")
}

#[derive(Default, Serialize, Deserialize)]
struct Document {
    current: CommittedConfiguration,
    receipts: BTreeMap<String, (DesiredInstance, AcceptanceReceipt)>,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

fn load(path: &Path) -> anyhow::Result<Document> {
    Ok(yaml_serde::from_slice(&std::fs::read(path)?)?)
}

fn save(path: &Path, value: &Document) -> anyhow::Result<()> {
    use std::io::Write;
    let staging = path.with_extension("next");
    let mut file = std::fs::File::create(&staging)?;
    file.write_all(yaml_serde::to_string(value)?.as_bytes())?;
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
    fn guarantees(&self) -> ConfigurationStoreGuarantees {
        ConfigurationStoreGuarantees::DURABLE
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
        Ok(load(&self.0.path)?.current)
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        updates: &[AcceptedComponentUpdate],
    ) -> anyhow::Result<AcceptanceReceipt> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        anyhow::ensure!(
            !self.0.reject_commit.swap(false, Ordering::SeqCst),
            "fixture rejected the configuration write"
        );
        let mut document = load(&self.0.path)?;
        if let Some((prior, receipt)) = document.receipts.get(request) {
            anyhow::ensure!(
                prior == desired
                    && receipt.creation.as_ref() == creation
                    && receipt.updates == updates,
                ManagementError::RequestConflict
            );
            return Ok(receipt.clone());
        }
        anyhow::ensure!(
            document.current.revision == expected,
            ManagementError::RevisionConflict {
                expected,
                actual: document.current.revision
            }
        );
        let mut pending = document.current.pending_updates.clone();
        for update in updates {
            anyhow::ensure!(
                !pending
                    .iter()
                    .any(|old| old.component_id == update.component_id),
                "component already has an incomplete update"
            );
            pending.push(update.clone());
        }
        pending.sort_by(|left, right| left.component_id.cmp(&right.component_id));
        if document.current.desired != *desired {
            document.current = CommittedConfiguration {
                revision: expected + 1,
                desired: desired.clone(),
                pending_updates: pending,
            };
        } else {
            document.current.pending_updates = pending;
        }
        let receipt = AcceptanceReceipt {
            request_id: request.into(),
            revision: document.current.revision,
            durable: true,
            creation: creation.cloned(),
            updates: updates.to_vec(),
        };
        document
            .receipts
            .insert(request.into(), (desired.clone(), receipt.clone()));
        save(&self.0.path, &document)?;
        anyhow::ensure!(
            !self.0.lose_reply.swap(false, Ordering::SeqCst),
            "lost commit acknowledgement"
        );
        Ok(receipt)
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
        anyhow::ensure!(
            document.current.revision == expected,
            ManagementError::RevisionConflict {
                expected,
                actual: document.current.revision
            }
        );
        for update in updates {
            if let Some(pending) = document
                .current
                .pending_updates
                .iter()
                .find(|pending| pending.component_id == update.component_id)
            {
                anyhow::ensure!(
                    pending.operation_id == update.operation_id,
                    ManagementError::RequestConflict
                );
            }
        }
        document.current.pending_updates.retain(|pending| {
            !updates.iter().any(|update| {
                update.component_id == pending.component_id
                    && update.operation_id == pending.operation_id
            })
        });
        save(&self.0.path, &document)?;
        anyhow::ensure!(
            !self.0.lose_complete_reply.swap(false, Ordering::AcqRel),
            "lost update completion acknowledgement"
        );
        Ok(document.current)
    }
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        Ok(load(&self.0.path)?
            .receipts
            .get(request)
            .map(|(_, receipt)| receipt.clone()))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let _lock = self.0.writes.lock().expect("managed identity fixture");
        let mut document = load(&self.0.path)?;
        let current = document.current.clone();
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

struct PluginService(ComponentDescriptor);

#[async_trait]
impl Component for PluginService {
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
impl Service for PluginService {
    async fn run(&mut self) -> anyhow::Result<()> {
        std::future::pending().await
    }
}

struct PluginComponentFactory(FactoryDescriptor);

#[async_trait]
impl ComponentFactory for PluginComponentFactory {
    fn describe(
        &self,
        _context: &drasi_lib::graph::ConstructionContext,
    ) -> anyhow::Result<drasi_lib::graph::ComponentDescription> {
        Ok(drasi_lib::graph::ComponentDescription::undeclared())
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
            // A public reaction, so the component management API can remove it.
            descriptor: ComponentDescriptor::try_new(id, vec![])?
                .with_semantic_kind(ComponentSemanticKind::Reaction),
            role: ComponentRole::Service,
            completion: None,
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
        Ok(ConstructedComponent::service(Box::new(PluginService(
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
        Ok(ResourceHandle::new(specification.role, Arc::new(())))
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
        role: ResourceRole::Component,
        ownership: ResourceOwnership::Borrowed,
        binding: "fixture".into(),
    });
    desired.topology.resource_configurations.insert(
        resource.clone(),
        ResourceEntry::custom("test.lib/fixture", serde_json::json!({"fail":true}))?,
    );
    let receipt = core
        .apply_desired_state(0, "resource", desired.clone())
        .await?;
    let failed = core.reconcile_desired_state().await?;
    assert!(!failed.topology_converged);
    let status = core.management_status().await?;
    assert!(!status.topology_converged);
    assert!(status.resource_errors.contains_key(&resource));
    desired.topology.resource_configurations.insert(
        resource,
        ResourceEntry::custom("test.lib/fixture", serde_json::json!({"fail":false}))?,
    );
    core.apply_desired_state(receipt.revision, "repair", desired)
        .await?;
    settle(&core).await?;
    assert!(core.management_status().await?.topology_converged);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn component_removal_is_replayable_and_erases_state() -> anyhow::Result<()> {
    let file = OwnedFile::new()?;
    let factory = Arc::new(PluginComponentFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("identity/plugin-service", "1")?,
        role: ComponentRole::Service,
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
    core.create_managed_component(
        0,
        "create",
        ComponentDefinition {
            name: name("consumer"),
            id: None,
            implementation: factory.0.implementation.clone(),
            configuration: serde_json::json!({}).into(),
            dependencies: BTreeMap::new(),
            streams: BTreeMap::new(),
            lifecycle: LifecyclePolicy { auto_start: false },
        },
    )
    .await?;
    settle(&core).await?;
    let reaction = core.component_by_name(&name("consumer"))?.id().clone();
    let mut described = core.desired_configuration()?;
    described.desired.configuration.components.insert(
        reaction.clone(),
        ComponentRecord {
            description: Some("Consumes orders.".into()),
            ..Default::default()
        },
    );
    core.apply_desired_state(described.revision, "describe", described.desired)
        .await?;
    settle(&core).await?;
    let committed = core.desired_configuration()?;
    assert_eq!(
        committed.desired.configuration.components[&reaction]
            .description
            .as_deref(),
        Some("Consumes orders.")
    );

    let stale = ComponentRemoval {
        request_id: Some("remove-stale".into()),
        expected_revision: Some(committed.revision + 1),
        erase_data: true,
    };
    assert!(core.remove_component(&reaction, stale).await.is_err());
    assert!(core
        .remove_component(&ComponentId::generate(), ComponentRemoval::default())
        .await
        .is_err());
    assert_eq!(load(&file.0)?.current.revision, committed.revision);

    let removal = ComponentRemoval {
        request_id: Some("remove-consumer".into()),
        expected_revision: Some(committed.revision),
        erase_data: true,
    };
    let receipt = core.remove_component(&reaction, removal.clone()).await?;
    settle(&core).await?;
    assert!(core.component_by_name(&name("consumer")).is_err());
    assert!(core
        .desired_configuration()?
        .desired
        .configuration
        .is_empty());
    assert_eq!(
        core.remove_component(&reaction, removal.clone()).await?,
        receipt
    );
    let keep_data = ComponentRemoval {
        erase_data: false,
        ..removal
    };
    assert!(core.remove_component(&reaction, keep_data).await.is_err());
    core.shutdown().await?;
    Ok(())
}
