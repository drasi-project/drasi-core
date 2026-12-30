// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A member of an isolation group whose kind requires `secrets` or
//! `identity` of its scope (`graph_topology.qnt`, T2, `ScopeNotProvided`):
//! it runs when the group's scope has a secret store or an identity
//! provider, named by it or not, and otherwise waits in Pending for one,
//! with one cause. It never fails its build in the child instance.
//!
//! The parent runs the group's child instance in this process
//! ([`Children`]): the child is a DrasiLib with the same scripted kinds that
//! applies the operations of its share, as the instance host's child does.
//! The running example is the group `edge` with the source `orders` and the
//! reaction `email` reading it, both in the group, so no bridge crosses the
//! boundary.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_lib::definition::{
    GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry, ResourceRole,
};
use drasi_lib::graph::{
    ComponentCreationError, ComponentFactory, ComponentId, ComponentRole, ComponentSpecification,
    ConfigurationSchema, ConfigurationValue, ConstructedComponent, ConstructionContext,
    DeclareContext, FactoryDescriptor, FactoryRegistry, ImplementationIdentity,
    InstanceDeclaration, KindCapabilities, LifecycleState, ResourceEntry, ResourceHandle,
    ResourceId, ResourcePurpose, ResourceSpecification,
};
use drasi_lib::management::isolation::{
    applicable_directives, share_operations, IsolatedShare, IsolationHost,
};
use drasi_lib::management::{ManagementResourceResolver, Request};
use drasi_lib::status::{Cause, Fix, Problem};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use tokio::sync::Mutex;

use crate::support::scripted::{wait_status, Script, SECRETS_REACTION, SIGNED_REACTION, SOURCE};

/// A secret store kind the hosts of these tests offer.
const SECRET_STORE: &str = "drasi.secret-store/scripted";
/// An identity provider kind the hosts of these tests offer.
const IDENTITY_PROVIDER: &str = "drasi.identity-provider/scripted";

/// The provider factories of the hosts: [`SECRET_STORE`] and
/// [`IDENTITY_PROVIDER`], with no settings.
fn provider_registry() -> anyhow::Result<ProviderRegistry> {
    let descriptor = |role: ResourceRole, kind: &str| -> anyhow::Result<ProviderDescriptor> {
        Ok(ProviderDescriptor {
            role,
            implementation: ImplementationIdentity::try_new(kind, "1")?,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: false,
            },
            json_schema: None,
            kind_capabilities: KindCapabilities::new(),
            declare: None,
            validate: None,
        })
    };
    ProviderRegistry::with([
        descriptor(ResourceRole::SecretStore, SECRET_STORE)?,
        descriptor(ResourceRole::IdentityProvider, IDENTITY_PROVIDER)?,
    ])
}

/// The hosts' resources: a store or provider of the scripted kinds is an
/// object nothing reads; every other entry is the Host SDK's.
struct Resources(drasi_host_sdk::management::HostManagementResources);

impl Resources {
    fn new() -> anyhow::Result<Self> {
        Ok(Self(
            drasi_host_sdk::management::HostManagementResources::new(
                &drasi_host_sdk::PluginRegistry::new(),
                Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
            )?,
        ))
    }
}

#[async_trait]
impl ManagementResourceResolver for Resources {
    async fn resolve(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        self.resolve_with_dependencies(
            instance_id,
            graph_id,
            specification,
            entry,
            &BTreeMap::new(),
        )
        .await
    }

    async fn resolve_with_dependencies(
        &self,
        instance_id: &str,
        graph_id: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        match entry {
            ResourceEntry::SecretStore { .. } | ResourceEntry::IdentityProvider { .. } => {
                Ok(ResourceHandle::new(specification.purpose, Arc::new(())))
            }
            _ => {
                self.0
                    .resolve_with_dependencies(
                        instance_id,
                        graph_id,
                        specification,
                        entry,
                        dependencies,
                    )
                    .await
            }
        }
    }
}

/// A bridge kind a host registers to run isolation groups. In these tests no
/// connection crosses a boundary, so no bridge is ever built.
struct UnusedBridge(FactoryDescriptor);

impl UnusedBridge {
    fn new(kind: &str, role: ComponentRole) -> anyhow::Result<Self> {
        Ok(Self(FactoryDescriptor {
            implementation: ImplementationIdentity::try_new(kind, "1")?,
            role,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::new(),
                allow_additional: true,
            },
            dependencies: BTreeMap::new(),
        }))
    }
}

#[async_trait]
impl ComponentFactory for UnusedBridge {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }

    fn declare(&self, _: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::undeclared())
    }

    fn specification_from_config(
        &self,
        _: ComponentId,
        _: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        anyhow::bail!("no bridge is built in these tests")
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        _: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        Err(ComponentCreationError::terminal(anyhow::anyhow!(
            "no bridge is built in these tests"
        )))
    }
}

/// The scripted kinds and the two bridge kinds.
fn factories(script: &Script) -> anyhow::Result<FactoryRegistry> {
    let mut factories = script.factories();
    factories.register(Arc::new(UnusedBridge::new(
        "drasi.source/bridge",
        ComponentRole::Source,
    )?))?;
    factories.register(Arc::new(UnusedBridge::new(
        "drasi.reaction/bridge",
        ComponentRole::Reaction,
    )?))?;
    Ok(factories)
}

/// A builder with the scripted kinds and the hosts' providers.
fn builder(script: &Script) -> anyhow::Result<DrasiLibBuilder> {
    Ok(DrasiLib::builder()
        .with_component_factories(factories(script)?)
        .with_provider_registry(provider_registry()?)
        .with_management_resources(Arc::new(Resources::new()?)))
}

/// Runs each isolation group's child instance in this process, as the
/// instance host does in a process of its own: a DrasiLib under the
/// parent's instance ID, with the parent's IDs and values, that applies the
/// operations which make its configuration its share.
struct Children {
    script: Script,
    children: Arc<Mutex<BTreeMap<String, Arc<DrasiLib>>>>,
    requests: AtomicU64,
}

impl Children {
    fn new(script: &Script) -> Self {
        Self {
            script: script.clone(),
            children: Arc::new(Mutex::new(BTreeMap::new())),
            requests: AtomicU64::new(0),
        }
    }

    /// The child instance of `group`.
    async fn child(&self, group: &str) -> anyhow::Result<Arc<DrasiLib>> {
        self.children
            .lock()
            .await
            .get(group)
            .cloned()
            .with_context(|| format!("isolation group `{group}` runs no child"))
    }

    async fn shutdown(&self) -> anyhow::Result<()> {
        let children = std::mem::take(&mut *self.children.lock().await);
        for child in children.into_values() {
            child.shutdown().await.result?;
        }
        Ok(())
    }
}

/// Has the child of `share`'s group run it: starts the child when it does
/// not run, then applies the operations that make its configuration the
/// share.
async fn apply_share(
    script: Script,
    children: Arc<Mutex<BTreeMap<String, Arc<DrasiLib>>>>,
    share: IsolatedShare,
    request: u64,
) -> anyhow::Result<()> {
    let mut running = children.lock().await;
    let child = match running.get(&share.group) {
        Some(child) => child.clone(),
        None => {
            let child = Arc::new(
                builder(&script)?
                    .with_id(&share.instance_id)
                    .with_allow_external_component_ids(true)
                    .with_parameters(share.parameters.clone())
                    .with_temporary_directory(share.temporary_directory.clone())
                    .build()
                    .await?,
            );
            child.start().await?;
            running.insert(share.group.clone(), child.clone());
            child
        }
    };
    drop(running);
    let configuration = child.configuration()?;
    let operations = share_operations(&configuration.desired, &share)?;
    let directives = applicable_directives(&share.desired, &share.directives);
    if operations.is_empty() && directives.is_empty() {
        return Ok(());
    }
    child
        .apply_operations(
            configuration.revision,
            format!("share-{}-{request}", share.revision),
            &operations,
            directives,
        )
        .await?;
    let status = child.reconcile_desired_state().await?;
    if let Some(error) = status.error {
        anyhow::bail!("the share was accepted and did not apply: {error}");
    }
    Ok(())
}

#[async_trait]
impl IsolationHost for Children {
    /// The child runs in a task of its own, as it would in a process of its
    /// own: its work is not polled inside the parent's driver.
    async fn apply(&self, share: IsolatedShare) -> anyhow::Result<()> {
        let request = self.requests.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(apply_share(
            self.script.clone(),
            self.children.clone(),
            share,
            request,
        ))
        .await?
    }

    async fn retain(&self, groups: &BTreeSet<String>) -> anyhow::Result<()> {
        let removed: Vec<Arc<DrasiLib>> = {
            let mut children = self.children.lock().await;
            let names: Vec<String> = children
                .keys()
                .filter(|name| !groups.contains(*name))
                .cloned()
                .collect();
            names
                .iter()
                .filter_map(|name| children.remove(name))
                .collect()
        };
        for child in removed {
            child.shutdown().await.result?;
        }
        Ok(())
    }
}

/// A started parent instance with no configuration, its children and its
/// temporary directory.
async fn parent(script: &Script) -> anyhow::Result<(DrasiLib, Arc<Children>, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let children = Arc::new(Children::new(script));
    let lib = builder(script)?
        .with_temporary_directory(directory.path())
        .with_isolation_host(children.clone())
        .build()
        .await?;
    lib.start().await?;
    Ok((lib, children, directory))
}

/// The running example, with `email` of kind `kind`, and `more` after it.
fn edge(kind: &str, more: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(&format!(
        "version: 1\nisolation:\n  edge: {{}}\nsources:\n  orders: {{kind: {SOURCE}, isolation: edge}}\nreactions:\n  email: {{kind: {kind}, isolation: edge, inputs: [orders]}}\n{more}"
    ))?)
}

fn missing(resource: &str) -> Problem {
    Problem::ResourceMissing {
        resource: resource.into(),
    }
}

fn cause<'a>(causes: &'a [Cause], component: &str, problem: &Problem) -> Option<&'a Cause> {
    causes
        .iter()
        .find(|cause| cause.component == component && &cause.problem == problem)
}

/// A store or provider of a role for the group's scope.
struct Part {
    /// The kind of the member that requires it of its scope.
    kind: &'static str,
    /// The definition's section that declares one, with one entry.
    declared: String,
    /// The cause of a member that waits for one.
    cause: &'static str,
}

fn secret_store() -> Part {
    Part {
        kind: SECRETS_REACTION,
        declared: format!("secretStores:\n  vault: {{kind: {SECRET_STORE}}}\n"),
        cause: "a secret store",
    }
}

fn identity_provider() -> Part {
    Part {
        kind: SIGNED_REACTION,
        declared: format!("identityProviders:\n  corp: {{kind: {IDENTITY_PROVIDER}}}\n"),
        cause: "an identity provider",
    }
}

/// The definition declares the part and `email` does not name it: `email`
/// is built in the child and runs; nothing waits.
async fn declared_and_not_named(part: Part) -> anyhow::Result<()> {
    let script = Script::default();
    let (lib, children, _directory) = parent(&script).await?;
    let definition = edge(part.kind, &part.declared)?;
    let validation = lib.validate(&definition).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert!(
        validation.will_wait.is_empty(),
        "{:?}",
        validation.will_wait
    );
    let outcome = lib.apply(definition).await?;
    assert!(
        outcome.findings.will_wait.is_empty(),
        "{:?}",
        outcome.findings
    );
    let child = children.child("edge").await?;
    for name in ["orders", "email"] {
        wait_status(&child, name, LifecycleState::Running).await;
    }
    assert!(child.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    children.shutdown().await
}

/// No definition declares the part: `validate` finds no fault and lists
/// `email` as waiting; `email` is Pending in the child with the one cause;
/// a merge that declares one builds and starts it.
async fn absent_then_declared(part: Part) -> anyhow::Result<()> {
    let script = Script::default();
    let (lib, children, _directory) = parent(&script).await?;
    let definition = edge(part.kind, "")?;
    let waits = missing(part.cause);
    let validation = lib.validate(&definition).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert!(
        cause(&validation.will_wait, "email", &waits).is_some(),
        "{:?}",
        validation.will_wait
    );
    let outcome = lib.apply(definition).await?;
    assert_eq!(outcome.findings.will_wait, validation.will_wait);
    let child = children.child("edge").await?;
    wait_status(&child, "orders", LifecycleState::Running).await;
    wait_status(&child, "email", LifecycleState::Pending).await;
    let causes = child.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert_eq!(causes[0].component, "email");
    assert_eq!(causes[0].problem, waits);
    assert_eq!(causes[0].fix, Fix::ProvideResource);
    let id = child.component("email").await?.id;
    for info in child
        .components(drasi_lib::status::ComponentFilter::all())
        .await?
    {
        assert_ne!(info.state, LifecycleState::CreationFailed, "{}", info.name);
    }

    let merged = lib
        .apply(Request::merge(GraphDefinition::from_yaml(&format!(
            "version: 1\n{}",
            part.declared
        ))?))
        .await?;
    assert!(
        cause(&merged.findings.clears, "email", &waits).is_some(),
        "{:?}",
        merged.findings
    );
    assert!(
        merged.findings.will_wait.is_empty(),
        "{:?}",
        merged.findings
    );
    wait_status(&child, "email", LifecycleState::Running).await;
    assert_eq!(child.component("email").await?.id, id);
    assert!(child.needs_fixing().await?.is_empty());
    lib.shutdown().await.result?;
    children.shutdown().await
}

/// Test 1. A secret store is declared and `email`, whose kind requires
/// `secrets` of its scope, does not refer to it: `email` runs.
#[tokio::test]
async fn a_member_that_requires_secrets_runs_with_a_secret_store_it_does_not_name(
) -> anyhow::Result<()> {
    declared_and_not_named(secret_store()).await
}

/// Test 2. No secret store is declared: `email` waits for "a secret store"
/// until a merge declares one.
#[tokio::test]
async fn a_member_that_requires_secrets_waits_for_a_secret_store() -> anyhow::Result<()> {
    absent_then_declared(secret_store()).await
}

/// Test 3a. An identity provider is declared and `email`, whose kind
/// requires `identity` of its scope, does not name it: `email` runs.
#[tokio::test]
async fn a_member_that_requires_identity_runs_with_an_identity_provider_it_does_not_name(
) -> anyhow::Result<()> {
    declared_and_not_named(identity_provider()).await
}

/// Test 3b. No identity provider is declared: `email` waits for "an
/// identity provider" until a merge declares one.
#[tokio::test]
async fn a_member_that_requires_identity_waits_for_an_identity_provider() -> anyhow::Result<()> {
    absent_then_declared(identity_provider()).await
}

/// Test 4. The definition's only "secret" is an `${env:...}` value, which
/// the instance's own settings resolve (the `configuration` resource): it
/// is no secret store, so `email` waits for one.
#[tokio::test]
async fn an_env_value_is_no_secret_store() -> anyhow::Result<()> {
    let script = Script::default();
    let (lib, children, _directory) = parent(&script).await?;
    // `feed` reads `PATH` and runs in the instance itself.
    let definition = GraphDefinition::from_yaml(&format!(
        "version: 1\nisolation:\n  edge: {{}}\nsources:\n  orders: {{kind: {SOURCE}, isolation: edge}}\n  feed: {{kind: {SOURCE}, config: {{setting: \"${{env:PATH}}\"}}}}\nreactions:\n  email: {{kind: {SECRETS_REACTION}, isolation: edge, inputs: [orders]}}\n"
    ))?;
    let waits = missing("a secret store");
    let validation = lib.validate(&definition).await?;
    assert!(validation.faults.is_empty(), "{:?}", validation.faults);
    assert!(
        cause(&validation.will_wait, "email", &waits).is_some(),
        "{:?}",
        validation.will_wait
    );
    lib.apply(definition).await?;
    let configuration = lib.configuration()?;
    assert!(
        configuration
            .desired
            .topology
            .resources
            .iter()
            .any(|resource| resource.purpose == ResourcePurpose::SecretStore),
        "the `${{env:...}}` value is read through a resource of purpose secret store"
    );
    let child = children.child("edge").await?;
    wait_status(&child, "email", LifecycleState::Pending).await;
    let causes = child.needs_fixing().await?;
    assert!(cause(&causes, "email", &waits).is_some(), "{causes:?}");
    lib.shutdown().await.result?;
    children.shutdown().await
}
