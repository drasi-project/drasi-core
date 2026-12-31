// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A member of an isolation group that reads a secret of its scope, or needs
//! an identity (`graph_topology.qnt`, T2, `ScopeNotProvided`): it runs when the group's
//! scope has a secret store, named by it or not, or the identity provider that its entry
//! or the default names, and otherwise waits in Pending for it, with one cause. It never
//! fails its build in the child instance.
//!
//! The parent runs the group's child instance in this process
//! ([`Children`]): the child is a DrasiLib with the same scripted kinds that
//! applies the operations of its share, as the instance host's child does.
//! The running example is the group `edge` with the source `orders` and the
//! reaction `email` reading it, both in the group, so no bridge crosses the
//! boundary.

use crate::support::query::Plugins;
use crate::support::ExternalIds as _;
use crate::support::HostAccess as _;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use anyhow::Context as _;
use async_trait::async_trait;
use drasi_contracts::configuration_change::ConfigurationOperation;
use drasi_contracts::contract::{prelude::*, ComponentType, Loss};
use drasi_lib::definition::{
    GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry, ResourceRole,
};
use drasi_lib::graph::{
    ComponentTypeRegistry, ConfigurationSchema, ImplementationIdentity, KindCapabilities,
    LifecycleState, ResourcePurpose,
};
use drasi_lib::management::isolation::{applicable_directives, IsolatedShare, IsolationHost};
use drasi_lib::management::{diff, Request};
use drasi_lib::status::{Cause, Fix, Problem};
use drasi_lib::{DrasiLib, DrasiLibBuilder};
use drasi_scripted_components::WAIT;
use tokio::sync::Mutex;

use crate::support::{definition::host_resources, query, wait_status, REACTION, SOURCE};

/// An identity provider kind the hosts of these tests offer.
const IDENTITY_PROVIDER: &str = "drasi.identity-provider/scripted";

/// The provider factory of the hosts: [`IDENTITY_PROVIDER`], with no settings.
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
    ProviderRegistry::with([descriptor(ResourceRole::IdentityProvider, IDENTITY_PROVIDER)?])
}

/// No settings.
#[derive(Settings)]
struct NoSettings {}

/// A bridge kind a host registers to run isolation groups. In these tests no
/// connection crosses a boundary, so no bridge is ever built.
struct BridgeSource;

#[component("drasi/bridge")]
impl Source for BridgeSource {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("no bridge is built in these tests"))
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        Ok(())
    }
}

/// The other end of [`BridgeSource`], as unused.
struct BridgeReaction;

#[component("drasi/bridge")]
impl Reaction for BridgeReaction {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("no bridge is built in these tests"))
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// The two bridge kinds.
fn component_types() -> anyhow::Result<ComponentTypeRegistry> {
    let mut component_types = ComponentTypeRegistry::default();
    let bridges = [ComponentType::of::<BridgeSource>(), ComponentType::of::<BridgeReaction>()];
    for bridge in bridges {
        component_types.register(bridge.map_err(|error| anyhow::anyhow!("{error}"))?)?;
    }
    Ok(component_types)
}

/// A builder with the scripted kinds and the hosts' providers.
fn builder() -> anyhow::Result<DrasiLibBuilder> {
    Ok(query::builder().with_plugins(
        &Plugins::new(Arc::new(host_resources().with_secret(
            "vault",
            "mail-password",
            "a-password",
        )))
        .kinds(component_types()?)
        .providers(provider_registry()?),
    ))
}

/// Runs each isolation group's child instance in this process, as the
/// instance host does in a process of its own: a DrasiLib under the
/// parent's instance ID, with the parent's IDs and values, that applies the
/// operations which make its configuration its share.
struct Children {
    children: Arc<Mutex<BTreeMap<String, Arc<DrasiLib>>>>,
    requests: AtomicU64,
}

impl Children {
    fn new() -> Self {
        Self {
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
    children: Arc<Mutex<BTreeMap<String, Arc<DrasiLib>>>>,
    share: IsolatedShare,
    request: u64,
) -> anyhow::Result<()> {
    let mut running = children.lock().await;
    let child = match running.get(&share.group) {
        Some(child) => child.clone(),
        None => {
            let child = Arc::new(
                builder()?
                    .with_id(&share.instance_id)
                    .with_external_component_ids()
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
    let operations = diff(&configuration.desired, &share.desired)?;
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
    let status = child.reconcile().await?;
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
        tokio::spawn(apply_share(self.children.clone(), share, request)).await?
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
async fn parent() -> anyhow::Result<(DrasiLib, Arc<Children>, tempfile::TempDir)> {
    let directory = tempfile::tempdir()?;
    let children = Arc::new(Children::new());
    let lib = builder()?
        .with_temporary_directory(directory.path())
        .with_isolation_host(children.clone())
        .build()
        .await?;
    lib.start().await?;
    Ok((lib, children, directory))
}

/// The running example, with the settings `config` of `email`, and `more` after it.
fn edge(config: &str, more: &str) -> anyhow::Result<GraphDefinition> {
    // `config` can have other keys of the entry after it.
    Ok(GraphDefinition::from_yaml(&format!(
        "version: 1\nisolation:\n  edge: {{}}\nsources:\n  orders: {{kind: {SOURCE}, isolation: edge}}\nreactions:\n  email: {{kind: {REACTION}, isolation: edge, inputs: [orders], config: {config}}}\n{more}"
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

/// The password is a secret of the scope, and names no store.
const A_SECRET: &str = "{password: '${secret:mail-password}'}";

/// A store or provider of a role for the group's scope.
struct Part {
    /// The settings of the member that requires it of its scope.
    config: &'static str,
    /// The definition's section that declares one, with one entry.
    declared: String,
    /// The cause of a member that waits for one.
    cause: &'static str,
}

fn secret_store() -> Part {
    Part {
        config: A_SECRET,
        declared: "secretStores:\n  vault: {kind: drasi.secret-store/application}\n".to_owned(),
        cause: "a secret store",
    }
}

fn identity_provider() -> Part {
    Part {
        config: "{needs: [identity]}, identity: corp",
        declared: format!("identityProviders:\n  corp: {{kind: {IDENTITY_PROVIDER}}}\n"),
        cause: "identity provider `corp`",
    }
}

/// Waits until `child` has nothing more to do: `email` says what it waits for then.
async fn settled(child: &DrasiLib) -> anyhow::Result<()> {
    let settled = child.settled(child.configuration()?.revision);
    tokio::time::timeout(WAIT, settled).await??;
    Ok(())
}

/// The definition declares the part and the entry of `email` does not name it: `email`
/// is built in the child and runs; nothing waits.
async fn declared_and_not_named(part: Part) -> anyhow::Result<()> {
    let (lib, children, _directory) = parent().await?;
    let definition = edge(part.config, &part.declared)?;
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
    let (lib, children, _directory) = parent().await?;
    let definition = edge(part.config, "")?;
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
    settled(&child).await?;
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

/// Test 1. A secret store is declared and `email`, which reads a secret
/// of its scope, does not refer to it: `email` runs.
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

/// Test 3a. `email` needs an identity, and its entry names no provider: it runs with the
/// one that the default of the definition names.
#[tokio::test]
async fn a_member_that_requires_identity_runs_with_the_identity_provider_that_the_default_names(
) -> anyhow::Result<()> {
    let provider = identity_provider();
    declared_and_not_named(Part {
        config: "{needs: [identity]}",
        declared: format!("defaults: {{identity: corp}}\n{}", provider.declared),
        ..provider
    })
    .await
}

/// Test 3b. `email` names the identity provider `corp`, which is not declared: it waits
/// for `corp` by name until a merge declares it.
#[tokio::test]
async fn a_member_that_requires_identity_waits_for_an_identity_provider() -> anyhow::Result<()> {
    absent_then_declared(identity_provider()).await
}

/// Test 4. The definition's only "secret" is an `${env:...}` value, which
/// the instance's own settings resolve (the `configuration` resource): it
/// is no secret store, so `email` waits for one.
#[tokio::test]
async fn an_env_value_is_no_secret_store() -> anyhow::Result<()> {
    let (lib, children, _directory) = parent().await?;
    // `feed` reads `PATH` and runs in the instance itself.
    let definition = GraphDefinition::from_yaml(&format!(
        "version: 1\nisolation:\n  edge: {{}}\nsources:\n  orders: {{kind: {SOURCE}, isolation: edge}}\n  feed: {{kind: {SOURCE}, config: {{setting: \"${{env:PATH}}\"}}}}\nreactions:\n  email: {{kind: {REACTION}, isolation: edge, inputs: [orders], config: {A_SECRET}}}\n"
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
    settled(&child).await?;
    let causes = child.needs_fixing().await?;
    assert!(cause(&causes, "email", &waits).is_some(), "{causes:?}");
    lib.shutdown().await.result?;
    children.shutdown().await
}

/// The words `replace` and `begin_again` of a request reach the child that runs `email`, and
/// the child plans its new object. The preview of the parent says what it would lose.
#[tokio::test]
async fn a_word_for_an_isolated_member_reaches_its_child() -> anyhow::Result<()> {
    let (lib, children, _directory) = parent().await?;
    lib.apply(edge("{}", "")?).await?;
    let child = children.child("edge").await?;
    wait_status(&child, "email", LifecycleState::Running).await;
    for (begins_again, loss) in [(false, Loss::Object), (true, Loss::Data)] {
        let nothing = || Request::merge(GraphDefinition::new());
        let preview = lib.preview(nothing());
        let request = lib.apply(nothing());
        let (preview, request) = match begins_again {
            true => (preview.begin_again("email"), request.begin_again("email")),
            false => (preview.replace("email"), request.replace("email")),
        };
        let loses = preview.await?.loses;
        let loses: Vec<_> = loses
            .iter()
            .map(|it| (it.component.as_str(), it.loss))
            .collect();
        assert_eq!(loses, [("email", loss)]);
        let before = child.configuration()?.revision;
        let accepted = request.await?;
        tokio::time::timeout(WAIT, lib.settled(accepted.revision)).await??;
        settled(&child).await?;
        let changes = child.configuration_changes(before).await?;
        let plans = changes.iter().flat_map(|change| &change.operations);
        let plans: Vec<_> = plans
            .filter_map(|operation| match operation {
                ConfigurationOperation::Updated { plan, .. } => plan.as_ref(),
                _ => None,
            })
            .map(|plan| plan.loses)
            .collect();
        assert_eq!(plans, [loss]);
        wait_status(&child, "email", LifecycleState::Running).await;
    }
    lib.shutdown().await.result?;
    children.shutdown().await
}
