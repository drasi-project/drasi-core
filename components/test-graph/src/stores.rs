// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What outlives the instance of a logged graph: the log, in a store that follows a script,
//! and the configuration, which has the IDs of the components whose data is in the log.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Mutex, MutexGuard,
    },
};

use anyhow::ensure;
use async_trait::async_trait;
use drasi_contracts::{
    configuration_change::ConfigurationChange, resources::ProviderReference, sync::MutexExt as _,
    KindCapabilities,
};
use drasi_lib::{
    definition::{ProviderDescriptor, ProviderRegistry, ResourceRole},
    graph::{
        ComponentId, ComponentTypeRegistry, ConfigurationSchema, ImplementationIdentity,
        QueryStateStoreResource, ResourceEntry, ResourceHandle, ResourceSpecification,
    },
    management::{
        AcceptanceReceipt, AcceptedComponentCreation, CommittedConfiguration,
        ComponentUpdateCompletion, ConfigurationSeed, ConfigurationSession, ConfigurationStore,
        DesiredInstance, ManagementResourceResolver, StoredConfiguration, UnsupportedResourceEntry,
    },
    PluginSet,
};
use drasi_scripted_components::{Script, ScriptedStateStore, Scripts};

/// The kind `test.state-store/scripted`. Each store of it is the script with its name.
#[derive(Clone)]
pub(crate) struct TestStores(pub(crate) Scripts);

impl PluginSet for TestStores {
    fn component_types(&self) -> anyhow::Result<ComponentTypeRegistry> {
        Ok(ComponentTypeRegistry::default())
    }

    fn provider_factories(&self) -> anyhow::Result<ProviderRegistry> {
        ProviderRegistry::with([ProviderDescriptor {
            role: ResourceRole::StateStore,
            implementation: ImplementationIdentity::try_new(ScriptedStateStore::KIND, "1")?,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: false,
            },
            json_schema: None,
            kind_capabilities: KindCapabilities::new(),
            declare: None,
            validate: None,
        }])
    }

    fn management_resources(&self) -> anyhow::Result<Arc<dyn ManagementResourceResolver>> {
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait]
impl ManagementResourceResolver for TestStores {
    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let name = specification.id.as_str().strip_prefix("state-store/");
        match (entry, name) {
            (
                ResourceEntry::StateStore {
                    provider: ProviderReference::Factory(provider),
                    ..
                },
                Some(name),
            ) if provider.kind == ScriptedStateStore::KIND => {
                let store = ScriptedStateStore::new(&self.0.script(name));
                let purpose = specification.purpose;
                Ok(QueryStateStoreResource::handle(purpose, Arc::new(store)))
            }
            _ => Err(UnsupportedResourceEntry::new(entry).into()),
        }
    }
}

/// The configuration of a logged graph, which outlives the instance as one on disk does.
#[derive(Clone)]
pub(crate) struct KeptConfiguration {
    /// The store of the log, whose crash ends the process.
    log: Script,
    stored: Arc<Mutex<StoredConfiguration>>,
    snapshots: Arc<Mutex<BTreeMap<String, CommittedConfiguration>>>,
    /// Whether the process that has the configuration open is over.
    has_ended: Arc<Mutex<Arc<AtomicBool>>>,
}

impl KeptConfiguration {
    pub(crate) fn new(log: Script) -> Self {
        Self {
            log,
            stored: Arc::new(Mutex::new(StoredConfiguration::new(None, true))),
            snapshots: Arc::default(),
            has_ended: Arc::default(),
        }
    }

    /// Nothing of the present process is stored any more, also when the log goes on.
    pub(crate) fn ends_the_process(&self) {
        let ended = std::mem::take(&mut *self.has_ended.lock_recover());
        ended.store(true, SeqCst);
    }
}

#[async_trait]
impl ConfigurationStore for KeptConfiguration {
    fn is_persistent(&self) -> bool {
        true
    }

    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(Arc::new(Session {
            has_ended: self.has_ended.lock_recover().clone(),
            kept: self.clone(),
        }))
    }
}

/// The configuration, as one process has it open.
struct Session {
    kept: KeptConfiguration,
    has_ended: Arc<AtomicBool>,
}

impl Session {
    fn stored(&self) -> MutexGuard<'_, StoredConfiguration> {
        self.kept.stored.lock_recover()
    }

    fn for_a_write(&self) -> anyhow::Result<MutexGuard<'_, StoredConfiguration>> {
        let stored = self.stored();
        let has_ended = self.has_ended.load(SeqCst) || self.kept.log.crashed();
        ensure!(!has_ended, "the process has ended");
        Ok(stored)
    }
}

#[async_trait]
impl ConfigurationSession for Session {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.stored().load()
    }

    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        let mut stored = self.for_a_write()?;
        stored.commit(expected, request, desired, creation, change)
    }

    async fn configuration_changes(&self, after: u64) -> anyhow::Result<Vec<ConfigurationChange>> {
        self.stored().configuration_changes(after)
    }

    async fn initialize_if_absent(
        &self,
        request: &str,
        seed: ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let mut stored = self.for_a_write()?;
        if stored.is_configured() {
            return Ok(None);
        }
        let first = seed()?;
        let (creation, change) = (first.creation.as_ref(), first.change.as_ref());
        let receipt = stored.commit(0, request, &first.desired, creation, change);
        receipt.map(Some)
    }

    async fn complete_updates(
        &self,
        expected: u64,
        updates: &[ComponentUpdateCompletion],
    ) -> anyhow::Result<CommittedConfiguration> {
        self.for_a_write()?.complete_updates(expected, updates)
    }

    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        self.for_a_write()?.end_change(revision)
    }

    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        self.for_a_write()?.set_switch(component, is_on)
    }

    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self.stored().receipt(request))
    }

    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let snapshot = self.for_a_write()?.snapshot()?;
        let mut snapshots = self.kept.snapshots.lock_recover();
        snapshots.insert(name.to_owned(), snapshot.clone());
        Ok(snapshot)
    }

    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        Ok(self.kept.snapshots.lock_recover().get(name).cloned())
    }

    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}
