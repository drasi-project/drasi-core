// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The state store kit (features `test-support` and `state-stores`): a
//! factory's declaration against its durability, refusals, the location
//! rules, temporary stores, owner isolation, bundle cleanup, reopening, and
//! inventory and erasure.

use std::{path::PathBuf, sync::Arc};

use anyhow::{ensure, Context, Result};
use drasi_contracts::{Capability, Claim, ComponentId, ConfigurationRefusal, KindCapabilities};
use drasi_core::graph::{IndexBundle, StateStore, StorageOwner, StoreInventory};
use drasi_core_types::{
    interface::StorageDurability,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
};
use serde_json::Value;

use super::host;
use crate::{
    providers::{ProviderCreateRequest, ProviderScope, StateStoreFactory, StateStoreRequest},
    ResourceRole,
};

/// One configuration of a state store, with the durability its stores
/// report.
#[derive(Debug, Clone)]
pub struct StateStoreCase {
    /// The configuration.
    pub configuration: Value,
    /// The durability a store of it reports.
    pub durability: StorageDurability,
}

/// Runs the state store scenarios against one factory. Every store it
/// creates lives under `root`, a directory the test owns.
pub struct StateStoreConformance<'a> {
    factory: &'a dyn StateStoreFactory,
    root: PathBuf,
}

fn owner(index: u8) -> Result<ComponentId> {
    Ok(ComponentId::try_new(format!(
        "00000000-0000-4000-8000-0000000000{index:02x}"
    ))?)
}

fn element(owner: &ComponentId) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(owner.as_str(), "conformance"),
            labels: Arc::from([Arc::from("Conformance")]),
            effective_from: 1,
        },
        properties: ElementPropertyMap::default(),
    }
}

async fn write(bundle: &IndexBundle, element: &Element) -> Result<()> {
    let indexes = bundle.indexes();
    indexes.session_control.begin().await?;
    indexes.element_index.set_element(element, &vec![0]).await?;
    indexes.session_control.commit().await?;
    Ok(())
}

async fn holds(bundle: &IndexBundle, reference: &ElementReference) -> Result<bool> {
    let indexes = bundle.indexes();
    indexes.session_control.begin().await?;
    let found = indexes.element_index.get_element(reference).await;
    indexes.session_control.rollback()?;
    Ok(found?.is_some())
}

async fn close(bundle: IndexBundle) -> Result<()> {
    if let Some(cleanup) = bundle.cleanup() {
        cleanup.shutdown().await?;
    }
    drop(bundle);
    Ok(())
}

fn reference(element: &Element) -> ElementReference {
    match element {
        Element::Node { metadata, .. } | Element::Relation { metadata, .. } => {
            metadata.reference.clone()
        }
    }
}

impl<'a> StateStoreConformance<'a> {
    /// Runs against `factory`, keeping every store under `root`.
    pub fn new(factory: &'a dyn StateStoreFactory, root: impl Into<PathBuf>) -> Self {
        Self {
            factory,
            root: root.into(),
        }
    }

    fn request(&self, configuration: Value, storage_root: Option<PathBuf>) -> StateStoreRequest {
        let metadata = self.factory.metadata();
        StateStoreRequest {
            request: ProviderCreateRequest {
                implementation: metadata.implementation,
                configuration_version: metadata.configuration_version,
                configuration,
                scope: ProviderScope {
                    instance: host::INSTANCE.into(),
                    graph: Some(host::GRAPH.into()),
                    resource: "conformance-store".into(),
                },
            },
            storage_root,
        }
    }

    /// A fresh storage root under the kit's root.
    fn fresh_root(&self, name: &str) -> Result<PathBuf> {
        let root = self
            .root
            .join(format!("{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root)?;
        Ok(root)
    }

    async fn create(
        &self,
        configuration: &Value,
        root: Option<PathBuf>,
    ) -> Result<Arc<dyn StateStore>> {
        let request = self.request(configuration.clone(), root);
        self.factory.validate(&request)?;
        self.factory.create(&request).await
    }

    /// The name of the schema's location setting, if it marks one.
    fn location(&self) -> Option<String> {
        self.factory
            .metadata()
            .configuration
            .fields
            .iter()
            .find(|(_, field)| field.location)
            .map(|(name, _)| name.clone())
    }

    /// Checks the kind and, for each case, its declaration: the kind's
    /// role and lists (`indexedState` and `keyValueState` provided,
    /// `persistence` may be provided, `temporaryStorage` may be required
    /// exactly when the schema marks a location); `durability` is the
    /// case's and the built store's; `declare` is the claims of that
    /// durability, within the lists. Nothing is opened.
    pub async fn declaration(&self, cases: &[StateStoreCase]) -> Result<()> {
        let metadata = self.factory.metadata();
        ensure!(
            metadata.role == ResourceRole::StateStore,
            "the factory is a state store's"
        );
        let lists = &metadata.kind_capabilities;
        let role = KindCapabilities::state_store();
        ensure!(
            lists.provides == role.provides,
            "a state store provides exactly the two storage services"
        );
        ensure!(
            role.may_provide
                .iter()
                .all(|claim| lists.may_provide.contains(claim)),
            "a state store may provide persistence"
        );
        let temporary = Claim::component(Capability::TemporaryStorage);
        ensure!(
            lists.may_require.contains(&temporary) == self.location().is_some(),
            "temporaryStorage is may-required exactly when the schema marks a location"
        );
        crate::config::ensure_camel_case(&metadata.configuration)?;
        for case in cases {
            let root = self.fresh_root("declaration")?;
            let durability = self.factory.durability(&case.configuration)?;
            ensure!(
                durability == case.durability,
                "{} declares {durability:?}, expected {:?}",
                case.configuration,
                case.durability
            );
            let store = self.create(&case.configuration, Some(root)).await?;
            ensure!(
                store.durability() == durability,
                "the built store reports the durability the factory declares"
            );
            let claims = (self.factory as &dyn StateStoreFactory).declare(&case.configuration)?;
            ensure!(
                claims == drasi_contracts::state_store_claims(durability),
                "declare gives the claims of the declared durability"
            );
            for claim in &claims {
                ensure!(
                    lists.provides.contains(claim) || lists.may_provide.contains(claim),
                    "{claim:?} is outside the kind's lists"
                );
            }
        }
        Ok(())
    }

    /// Checks that each configuration is refused by `validate` or
    /// `durability`, naming the setting.
    pub fn refusals(&self, cases: &[(Value, &str)]) -> Result<()> {
        for (configuration, setting) in cases {
            let validated = self
                .factory
                .validate(&self.request(configuration.clone(), None));
            let refused = validated
                .err()
                .or_else(|| self.factory.durability(configuration).err())
                .with_context(|| format!("{configuration} must be refused"))?;
            let field = ConfigurationRefusal::of(&refused).and_then(|r| r.field.clone());
            ensure!(
                field.as_deref() == Some(*setting),
                "the refusal of {configuration} names {setting}, not {field:?}: {refused:#}"
            );
        }
        Ok(())
    }

    /// For a store with a location setting, configured as `base`: a relative
    /// location resolves under the storage root and a missing directory is
    /// created; an absolute one is refused with a root and accepted without;
    /// a parent-directory component is refused in either case. A store
    /// without a location passes.
    pub async fn location_rules(&self, base: &Value) -> Result<()> {
        let Some(location) = self.location() else {
            return Ok(());
        };
        let with = |value: Value| {
            let mut configuration = base.clone();
            if let Some(object) = configuration.as_object_mut() {
                object.insert(location.clone(), value);
            }
            configuration
        };
        let root = self.fresh_root("location")?;
        let store = self
            .create(&with(Value::from("nested/store")), Some(root.clone()))
            .await
            .context("a relative location resolves under the storage root")?;
        let bundle = store.create_indexes(host::GRAPH, &owner(1)?).await?;
        ensure!(
            root.join("nested").join("store").exists(),
            "a relative location is created under the storage root"
        );
        close(bundle).await?;
        let absolute = self.fresh_root("absolute")?.join("store");
        ensure!(
            self.create(
                &with(Value::from(absolute.to_string_lossy().into_owned())),
                Some(root.clone())
            )
            .await
            .is_err(),
            "an absolute location is refused when there is a storage root"
        );
        self.create(
            &with(Value::from(absolute.to_string_lossy().into_owned())),
            None,
        )
        .await
        .context("an absolute location is used as given without a storage root")?;
        for root in [Some(root), None] {
            ensure!(
                self.create(&with(Value::from("../escape")), root)
                    .await
                    .is_err(),
                "a parent-directory component is always refused"
            );
        }
        Ok(())
    }

    /// For a store with a location setting: a `temporary` store, whose
    /// location DrasiLib fills with a new directory and which has no storage
    /// root, is built and opens there. A store without a location passes.
    pub async fn temporary(&self, base: &Value) -> Result<()> {
        let Some(location) = self.location() else {
            return Ok(());
        };
        let directory = self.fresh_root("temporary")?.join("store");
        let mut configuration = base.clone();
        configuration
            .as_object_mut()
            .context("a configuration is an object")?
            .insert(
                location,
                Value::from(directory.to_string_lossy().into_owned()),
            );
        let store = self.create(&configuration, None).await?;
        let bundle = store.create_indexes(host::GRAPH, &owner(2)?).await?;
        write(&bundle, &element(&owner(2)?)).await?;
        ensure!(
            directory.exists(),
            "a temporary store opens at its location"
        );
        close(bundle).await
    }

    /// Checks one owner's bundle: it carries the store's durability and a
    /// cleanup owner; its outputs commit together when the store provides
    /// persistence, whose checkpoint store is then persistent; two owners,
    /// and one owner in two graphs, never see each other's data; and a
    /// cancelled bundle refuses new work and shuts down.
    pub async fn bundles(&self, configuration: &Value) -> Result<()> {
        let store = self
            .create(configuration, Some(self.fresh_root("bundles")?))
            .await?;
        let persistent = drasi_contracts::state_store_claims(store.durability())
            .contains(&Claim::component(Capability::Persistence));
        let (first, second) = (owner(3)?, owner(4)?);
        let bundle = store.create_indexes(host::GRAPH, &first).await?;
        ensure!(
            bundle.durability() == store.durability(),
            "every bundle carries the store's durability"
        );
        ensure!(
            bundle.cleanup().is_some(),
            "every bundle owns its outstanding work"
        );
        if persistent {
            bundle
                .atomic_result_transaction()
                .context("a persistent store commits a bundle's outputs together")?;
            ensure!(
                bundle
                    .checkpoint_store()
                    .is_some_and(|store| store.is_persistent()),
                "a persistent store's checkpoint store is persistent"
            );
        }
        let written = element(&first);
        write(&bundle, &written).await?;
        let other_owner = store.create_indexes(host::GRAPH, &second).await?;
        let other_graph = store
            .create_indexes("conformance-other-graph", &first)
            .await?;
        ensure!(
            holds(&bundle, &reference(&written)).await?,
            "a bundle reads its own data"
        );
        for other in [&other_owner, &other_graph] {
            ensure!(
                !holds(other, &reference(&written)).await?,
                "another owner, or the owner in another graph, has its own partition"
            );
        }
        close(other_owner).await?;
        close(other_graph).await?;
        let cleanup = bundle
            .cleanup()
            .cloned()
            .context("every bundle owns its outstanding work")?;
        cleanup.cancel();
        ensure!(
            write(&bundle, &written).await.is_err(),
            "a cancelled bundle refuses new work"
        );
        cleanup.shutdown().await?;
        Ok(())
    }

    /// For a store whose data survives a process restart: data committed by
    /// one store is read by a store built again from the same configuration
    /// and root.
    pub async fn reopen(&self, configuration: &Value) -> Result<()> {
        if self.factory.durability(configuration)? == StorageDurability::VOLATILE {
            return Ok(());
        }
        let root = self.fresh_root("reopen")?;
        let id = owner(5)?;
        let written = element(&id);
        {
            let store = self.create(configuration, Some(root.clone())).await?;
            let bundle = store.create_indexes(host::GRAPH, &id).await?;
            write(&bundle, &written).await?;
            close(bundle).await?;
        }
        let store = self.create(configuration, Some(root)).await?;
        let bundle = store.create_indexes(host::GRAPH, &id).await?;
        ensure!(
            holds(&bundle, &reference(&written)).await?,
            "a reopened store reads what was committed"
        );
        close(bundle).await
    }

    /// For a store whose data survives a process restart: `inventory`
    /// lists owners of two graphs, `erase_owner` is refused while the
    /// owner's bundle is open, then removes exactly that owner, and
    /// succeeds again when there is nothing left. A volatile store, whose
    /// defaults list nothing, passes.
    pub async fn inventory(&self, configuration: &Value) -> Result<()> {
        if self.factory.durability(configuration)? == StorageDurability::VOLATILE {
            return Ok(());
        }
        let store = self
            .create(configuration, Some(self.fresh_root("inventory")?))
            .await?;
        let erased = StorageOwner {
            scope: host::GRAPH.into(),
            owner: owner(6)?,
        };
        let kept = StorageOwner {
            scope: "conformance-other-graph".into(),
            owner: owner(7)?,
        };
        let mut open = Vec::new();
        for entry in [&erased, &kept] {
            let bundle = store.create_indexes(&entry.scope, &entry.owner).await?;
            write(&bundle, &element(&entry.owner)).await?;
            open.push(bundle);
        }
        let listed = |inventory: StoreInventory| match inventory {
            StoreInventory::Listed { owners, .. } => Ok(owners),
            StoreInventory::Unlisted => {
                anyhow::bail!("a store whose data survives a restart lists its owners")
            }
        };
        let owners = listed(store.inventory().await?)?;
        ensure!(
            owners.contains(&erased) && owners.contains(&kept),
            "inventory lists the owners of both graphs: {owners:?}"
        );
        ensure!(
            store.erase_owner(&erased).await.is_err(),
            "erase_owner is refused while the owner's data is open"
        );
        for bundle in open {
            close(bundle).await?;
        }
        store.erase_owner(&erased).await?;
        store
            .erase_owner(&erased)
            .await
            .context("erase_owner succeeds when there is nothing to erase")?;
        let owners = listed(store.inventory().await?)?;
        ensure!(
            !owners.contains(&erased) && owners.contains(&kept),
            "erase_owner removes exactly its owner: {owners:?}"
        );
        Ok(())
    }
}
