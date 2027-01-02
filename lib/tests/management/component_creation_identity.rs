// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::new_data_path::{builder, settle};
use crate::support::HostAccess as _;
use crate::support::{self as fixture_support, settled_handle, SOURCE};
use async_trait::async_trait;
use drasi_lib::internals::{DesiredMutation, GraphSelection, TopologyBindings};
use drasi_lib::{
    definition::{ComponentEntry, GraphDefinition, GraphDefinitionExt, InputEntry, RoleSection},
    graph::*,
    management::*,
    status::ComponentFilter,
    DrasiLib, Entry, Query,
};
use drasi_scripted_components::{ScriptedSource, Scripts};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

fn name(value: &str) -> ComponentName {
    ComponentName::try_new(value).expect("component creation identity fixture")
}

/// An instance of the scripted kinds with nothing in it.
fn empty(scripts: &Scripts) -> drasi_lib::DrasiLibBuilder {
    builder(scripts, "version: 1")
}

/// The scripted source `name` as a partial definition. It is not started.
fn source(name: &str) -> GraphDefinition {
    let text = format!("version: 1\nsources:\n  {name}: {{ kind: {SOURCE}, autoStart: false }}");
    GraphDefinition::from_yaml(&text).expect("component creation identity fixture")
}

/// The id of the component that has this name now.
async fn id_of(core: &DrasiLib, name: &str) -> anyhow::Result<ComponentId> {
    Ok(core.component(name).await?.id)
}

/// Whether a component of the instance has this id now.
async fn in_the_instance(core: &DrasiLib, id: &ComponentId) -> anyhow::Result<bool> {
    let components = core.components(ComponentFilter::all()).await?;
    Ok(components.iter().any(|component| &component.id == id))
}

/// Gives the component `from` the name `to`: its entry with its id under the new name.
async fn rename(core: &DrasiLib, from: &str, to: &str) -> anyhow::Result<ApplyOutcome> {
    let (section, entry) = core.component_entry(from)?;
    assert!(entry.id.is_some());
    let renamed = fixture_support::one_entry(section, to, entry);
    Ok(core.apply(Request::merge(renamed)).await?)
}

#[tokio::test]
async fn graph_inspection_works_without_an_observer_source() -> anyhow::Result<()> {
    let core = empty(&Scripts::new()).build().await?;
    let added = core.add_source("orders", Entry::kind(SOURCE)).await?;
    let source = settled_handle(&core, added.revision, "orders").await?;
    source.wait_created().await?;
    assert_eq!(&id_of(&core, "orders").await?, source.id());
    let renamed = rename(&core, "orders", "purchases").await?;
    core.settled(renamed.revision).await?;
    let graph = core.graph().await?;
    assert_eq!(graph.components.len(), 1);
    let component = &graph.components[0];
    assert_eq!(&component.id, source.id());
    assert_eq!(component.role, drasi_lib::ComponentRole::Source);
    assert_eq!(component.name, "purchases");
    let desired = core.configuration()?.desired.topology;
    assert_eq!(desired.components.len(), 1);
    assert_eq!(desired.components[0].descriptor.id(), source.id());
    let renamed = rename(&core, "purchases", "renamed").await?;
    core.settled(renamed.revision).await?;
    let graph = core.graph().await?;
    assert_eq!(graph.components.len(), 1);
    assert_eq!(&graph.components[0].id, source.id());
    assert_eq!(graph.components[0].name, "renamed");
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn empty_instance_stays_live_without_implicit_components() -> anyhow::Result<()> {
    let core = empty(&Scripts::new()).build().await?;
    let declared = |core: &DrasiLib| {
        core.configuration()
            .map(|it| it.desired.topology.components)
    };
    let sources = || ComponentFilter::role(drasi_lib::ComponentRole::Source);
    assert!(core.components(sources()).await?.is_empty());
    assert!(declared(&core)?.is_empty());
    assert!(core.components(ComponentFilter::all()).await?.is_empty());
    let graph = core.graph().await?;
    assert!(graph.components.is_empty());
    assert!(graph.connections.is_empty());

    core.start().await?;
    let added = core.add_source("orders", Entry::kind(SOURCE)).await?;
    let first = settled_handle(&core, added.revision, "orders").await?;
    tokio::time::timeout(Duration::from_secs(10), first.wait_started()).await??;
    crate::support::remove(&core, "orders").await?;
    assert!(declared(&core)?.is_empty());
    assert!(core.components(ComponentFilter::all()).await?.is_empty());
    assert!(first.observed().is_err());
    core.stop().await?;
    core.start().await?;

    let added = core.add_source("orders", Entry::kind(SOURCE)).await?;
    let replacement = settled_handle(&core, added.revision, "orders").await?;
    tokio::time::timeout(Duration::from_secs(10), replacement.wait_started()).await??;
    assert_ne!(replacement.id(), first.id());
    assert!(first.observed().is_err());
    assert_eq!(core.components(sources()).await?.len(), 1);
    assert_eq!(&id_of(&core, "orders").await?, replacement.id());
    crate::support::remove(&core, "orders").await?;
    assert!(declared(&core)?.is_empty());
    core.shutdown().await.result?;
    Ok(())
}

/// Whether `error` refuses a component ID the instance did not allocate:
/// a definition is refused at the entry's `id`, and a supplied component
/// with the graph's error.
fn external(error: &drasi_lib::DrasiError) -> bool {
    if let drasi_lib::DrasiError::Refused(refused) = error {
        return refused.issues.iter().any(|issue| {
            issue.location.ends_with(".id") && issue.message.contains("allowExternalComponentIds")
        });
    }
    error
        .downcast_ref::<GraphError>()
        .is_some_and(|error| matches!(cause(error), GraphError::ExternalComponentId { .. }))
}

fn cause(error: &GraphError) -> &GraphError {
    match error {
        GraphError::Reported { cause: error } => cause(error),
        other => other,
    }
}

#[tokio::test]
async fn default_creation_owns_uuid_and_rejects_all_external_admission_paths() -> anyhow::Result<()>
{
    let core = DrasiLib::builder()
        .with_id("not-a-component-uuid")
        .with_component::<ScriptedSource>()
        .build()
        .await?;
    assert!(!core.settings().allow_external_component_ids);
    assert!(!core.graph_control()?.allows_external_component_ids());
    let outcome = core.apply(Request::merge(source("orders"))).await?;
    let created = settled_handle(&core, outcome.revision, "orders").await?;
    created.wait_created().await?;
    assert_eq!(&id_of(&core, "orders").await?, created.id());
    let external_id = ComponentId::generate();
    let external_entry = ComponentEntry {
        id: Some(external_id.clone()),
        kind: SOURCE.into(),
        ..Default::default()
    };
    let add = fixture_support::one_entry(RoleSection::Sources, "external", external_entry);
    let refused = core.apply(Request::merge(add.clone())).await;
    assert!(external(&refused.unwrap_err()));
    let mut whole = core.export_definition(Default::default()).await?;
    whole.sources.extend(add.sources);
    assert!(external(&core.apply(whole).await.unwrap_err()));
    let control = core.graph_control()?;
    let mut components = core.configuration()?.desired.topology.components;
    let ComponentConstruction::Factory(mut specification) = components.remove(0).construction
    else {
        panic!("the graph builds `orders`");
    };
    let ports = specification.descriptor.ports().to_vec();
    specification.descriptor = ComponentDescriptor::try_new(external_id, ports)?;
    let declaration = DesiredComponent::declaration(name("reconcile"), specification);
    let mut desired = control.desired_snapshot().select(GraphSelection::All)?;
    desired.components.push(declaration);
    let revision = desired.revision;
    let preview = control
        .preview(revision, vec![DesiredMutation::SetTopology(desired)])
        .await?;
    assert!(control
        .reconcile(preview, TopologyBindings::default())
        .await
        .unwrap_err()
        .to_string()
        .contains("managed configuration"));
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn fresh_instances_allocate_new_ids_and_explicit_query_ids_require_opt_in(
) -> anyhow::Result<()> {
    async fn build() -> anyhow::Result<DrasiLib> {
        Ok(crate::support::definition::builder(
            r#"
version: 1
sources:
  orders: {kind: test.source/scripted}
continuousModels:
  view:
    kind: drasi.continuous-model/query
    autoStart: false
    inputs: [orders]
    config: {query: "MATCH (n) RETURN n"}
"#,
        )
        .build()
        .await?)
    }
    let first = build().await?;
    let second = build().await?;
    assert_ne!(id_of(&first, "view").await?, id_of(&second, "view").await?);
    let error = first
        .add_continuous_model(
            "external",
            Query::cypher("MATCH (n) RETURN n").id(ComponentId::generate()),
        )
        .await
        .unwrap_err();
    assert!(external(&error));
    first.shutdown().await.result?;
    second.shutdown().await.result?;
    Ok(())
}

pub struct Store {
    state: Mutex<StoreState>,
    fail_after_commit: AtomicBool,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            state: Mutex::new(StoreState {
                stored: StoredConfiguration::new(None, true),
                snapshots: BTreeMap::new(),
            }),
            fail_after_commit: AtomicBool::new(false),
        }
    }
}

struct StoreState {
    stored: StoredConfiguration,
    snapshots: BTreeMap<String, CommittedConfiguration>,
}

pub struct StoreOwner(pub Arc<Store>);

#[async_trait]
impl ConfigurationStore for StoreOwner {
    fn is_persistent(&self) -> bool {
        true
    }

    async fn open(&self, _: &str) -> anyhow::Result<Arc<dyn ConfigurationSession>> {
        Ok(self.0.clone())
    }
}

#[async_trait]
impl ConfigurationSession for Store {
    async fn load(&self) -> anyhow::Result<CommittedConfiguration> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .load()
    }
    async fn commit(
        &self,
        expected: u64,
        request: &str,
        desired: &DesiredInstance,
        creation: Option<&AcceptedComponentCreation>,
        change: Option<&drasi_contracts::configuration_change::ConfigurationChange>,
    ) -> anyhow::Result<AcceptanceReceipt> {
        let receipt = self
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .commit(expected, request, desired, creation, change)?;
        anyhow::ensure!(
            !self.fail_after_commit.swap(false, Ordering::SeqCst),
            "lost commit acknowledgement"
        );
        Ok(receipt)
    }
    async fn configuration_changes(
        &self,
        after: u64,
    ) -> anyhow::Result<Vec<drasi_contracts::configuration_change::ConfigurationChange>> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .configuration_changes(after)
    }
    async fn initialize_if_absent(
        &self,
        request: &str,
        seed: drasi_lib::management::ConfigurationSeed<'_>,
    ) -> anyhow::Result<Option<AcceptanceReceipt>> {
        let configured = self
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .is_configured();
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
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .complete_updates(expected, updates)
    }
    async fn end_change(&self, revision: u64) -> anyhow::Result<CommittedConfiguration> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .end_change(revision)
    }
    async fn set_switch(
        &self,
        component: &ComponentId,
        is_on: bool,
    ) -> anyhow::Result<CommittedConfiguration> {
        self.state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .set_switch(component, is_on)
    }
    async fn receipt(&self, request: &str) -> anyhow::Result<Option<AcceptanceReceipt>> {
        Ok(self
            .state
            .lock()
            .expect("component creation identity fixture")
            .stored
            .receipt(request))
    }
    async fn snapshot(&self, name: &str) -> anyhow::Result<CommittedConfiguration> {
        let mut state = self
            .state
            .lock()
            .expect("component creation identity fixture");
        let current = state.stored.snapshot()?;
        state.snapshots.insert(name.into(), current.clone());
        Ok(current)
    }
    async fn load_snapshot(&self, name: &str) -> anyhow::Result<Option<CommittedConfiguration>> {
        Ok(self
            .state
            .lock()
            .expect("component creation identity fixture")
            .snapshots
            .get(name)
            .cloned())
    }
    async fn close(&self) -> anyhow::Result<()> {
        Ok(())
    }
}

/// An instance that keeps its configuration in `store`. The program builds each source
/// itself, after its entry is in the store, and counts them.
async fn managed(
    scripts: &Scripts,
    store: &Arc<Store>,
    creations: &Arc<AtomicUsize>,
) -> anyhow::Result<DrasiLib> {
    let (stored, creations) = (store.clone(), creations.clone());
    let core = DrasiLib::builder()
        .with_id(scripts.instance().as_str())
        .with_component_fn::<ScriptedSource>(move |settings, build| {
            assert!(stored
                .state
                .lock()
                .expect("component creation identity fixture")
                .stored
                .load()
                .expect("component creation identity fixture")
                .desired
                .topology
                .components
                .iter()
                .any(|component| component.descriptor.id() == &build.component_id));
            creations.fetch_add(1, Ordering::SeqCst);
            <ScriptedSource as drasi_lib::contract::Component>::build(settings, build)
        })
        .with_configuration_store(Arc::new(StoreOwner(store.clone())));
    Ok(core.build().await?)
}

#[tokio::test]
async fn managed_receipts_and_trusted_restoration_preserve_ids_without_external_adoption(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let store = Arc::new(Store::default());
    let creations = Arc::new(AtomicUsize::new(0));
    let core = managed(&scripts, &store, &creations).await?;
    store.fail_after_commit.store(true, Ordering::SeqCst);
    assert!(core
        .apply(Request::merge(source("managed")))
        .expected_revision(0)
        .request_id("create")
        .await
        .is_err());
    let receipt = core
        .apply(Request::merge(source("managed")))
        .expected_revision(0)
        .request_id("create")
        .await?
        .receipt;
    let id = fixture_support::declared_id(&core, "managed")?;
    assert!(receipt.durable);
    let old = settled_handle(&core, receipt.revision, "managed").await?;
    assert_eq!(old.id(), &id);
    old.wait_created().await?;
    core.save_snapshot("saved").await?;
    let saved = core
        .export_snapshot(
            "saved",
            drasi_lib::definition::ExportOptions {
                exact: true,
                ..Default::default()
            },
        )
        .await?;
    let removed = core
        .apply(Request::removal("managed"))
        .expected_revision(receipt.revision)
        .request_id("remove")
        .await?
        .receipt;
    settle(&core).await?;
    assert!(old.observed().is_err());
    let error = core
        .apply(saved)
        .expected_revision(removed.revision)
        .request_id("import")
        .await
        .unwrap_err();
    assert!(external(&error), "{error:#}");
    assert_eq!(
        core.apply(Request::merge(source("managed")))
            .expected_revision(0)
            .request_id("create")
            .await?
            .receipt,
        receipt
    );
    assert!(!in_the_instance(&core, &id).await?);
    let restored = core
        .apply_snapshot("saved")
        .expected_revision(removed.revision)
        .request_id("restore")
        .await?
        .receipt;
    let restored_handle = settled_handle(&core, restored.revision, "managed").await?;
    assert_eq!(id_of(&core, "managed").await?, id);
    assert_eq!(restored_handle.id(), &id);
    assert!(old.observed().is_err());
    let before_rename = creations.load(Ordering::SeqCst);
    let outcome = rename(&core, "managed", "owner-routed").await?;
    let renamed = core.configuration()?;
    assert!(renamed.revision > restored.revision);
    assert_eq!(
        renamed.desired.topology.components[0].name,
        name("owner-routed")
    );
    assert_eq!(
        restored_handle.generation(),
        settled_handle(&core, outcome.revision, "owner-routed")
            .await?
            .generation()
    );
    assert_eq!(creations.load(Ordering::SeqCst), before_rename);
    let (section, owned) = core.component_entry("owner-routed")?;
    assert_eq!(owned.id.as_ref(), Some(&id));
    core.apply(Request::merge(fixture_support::one_entry(
        section, "renamed", owned,
    )))
    .expected_revision(renamed.revision)
    .request_id("rename")
    .await?;
    settle(&core).await?;
    assert_eq!(creations.load(Ordering::SeqCst), before_rename);
    core.shutdown().await.result?;
    let restarted = managed(&scripts, &store, &creations).await?;
    assert!(!restarted.settings().allow_external_component_ids);
    assert_eq!(id_of(&restarted, "renamed").await?, id);
    settle(&restarted).await?;
    assert!(creations.load(Ordering::SeqCst) >= 3);
    let mut external_source = source("managed");
    external_source
        .section_mut(RoleSection::Sources)
        .get_mut("managed")
        .expect("component creation identity fixture")
        .id = Some(ComponentId::generate());
    assert!(external(
        &restarted
            .apply(Request::merge(external_source))
            .expected_revision(restarted.configuration()?.revision)
            .request_id("external")
            .await
            .unwrap_err()
    ));
    restarted.shutdown().await.result?;
    Ok(())
}

#[test]
fn identity_authoring_is_explicit_and_untrusted_flags_are_rejected() -> anyhow::Result<()> {
    let id = ComponentId::generate();
    // The text of an ID as an input is a name: an entry reads a component by its name only.
    let input: InputEntry = serde_json::from_value(serde_json::json!(id.to_string()))?;
    assert_eq!(input, InputEntry::Name(id.to_string()));
    assert!(serde_json::from_value::<InputEntry>(serde_json::json!({"id": id})).is_err());
    let query = serde_json::json!({"kind": "drasi.continuous-model/query", "trusted": true});
    assert!(serde_json::from_value::<ComponentEntry>(query).is_err());
    let mut old = serde_json::to_value(DesiredInstance::default())?;
    old["version"] = 1.into();
    assert!(serde_json::from_value::<DesiredInstance>(old).is_err());
    let mut future = DesiredInstance::default();
    future.version += 1;
    assert!(future.normalized().is_err());
    Ok(())
}

/// An ID DrasiLib allocated is not given again after its component is
/// removed: an entry added again under the same name is a new component,
/// with the memory store and with a persistent store.
#[tokio::test]
async fn an_allocated_id_is_not_reused_after_removal() -> anyhow::Result<()> {
    for persistent in [false, true] {
        let mut builder = empty(&Scripts::new());
        if persistent {
            builder =
                builder.with_configuration_store(Arc::new(StoreOwner(Arc::new(Store::default()))));
        }
        let core = builder.build().await?;
        let mut seen = Vec::new();
        for _ in 0..3 {
            let added = core.apply(Request::merge(source("plugin"))).await?;
            core.settled(added.revision).await?;
            let id = id_of(&core, "plugin").await?;
            assert!(
                !seen.contains(&id),
                "persistent={persistent}: {id} was given again"
            );
            seen.push(id);
            crate::support::remove(&core, "plugin").await?;
        }
        core.shutdown().await.result?;
    }
    Ok(())
}
