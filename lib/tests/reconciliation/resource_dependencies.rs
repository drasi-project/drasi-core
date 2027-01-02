// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Resources that depend on one another: the identity provider `a-leaf` is made with a
//! secret of the secret store `m-middle`, which is made with a value of the environment.
//! The environment is the resource `configuration`. The reaction `email` uses `a-leaf`.

use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};

use anyhow::Result;
use async_trait::async_trait;
use drasi_contracts::contract::Loss;
use drasi_lib::internals::{GraphEntityLink, GraphEntityLinkKind, GraphSelection};
use drasi_lib::{
    definition::{ProviderDescriptor, ProviderRegistry, ResourceRole},
    graph::*,
    management::ManagementResourceResolver,
    status::{Fix, Problem},
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::Scripts;
use tokio::sync::Notify;

use crate::support::scripted_instance::{builder, in_time, settle, yaml};
use crate::support::{apply_desired, declared_id, wait_status};

const LEAF: &str = "a-leaf";
const MIDDLE: &str = "m-middle";

const ROOT: &str = "configuration";
const OPENED: [&str; 3] = ["open:configuration", "open:m-middle", "open:a-leaf"];
const CLOSED: [&str; 3] = ["close:a-leaf", "close:m-middle", "close:configuration"];

/// The name in a definition of a declared resource.
fn name_of(resource: &ResourceId) -> &str {
    resource
        .as_str()
        .split_once('/')
        .map_or(resource.as_str(), |(_, name)| name)
}

/// The resource with this name.
fn id(name: &str) -> ResourceId {
    let id = match name {
        LEAF => format!("identity-provider/{name}"),
        ROOT => name.to_owned(),
        _ => format!("secret-store/{name}"),
    };
    ResourceId::try_new(id).expect("resource ID")
}

#[derive(Default)]
struct State {
    calls: Mutex<Vec<String>>,
    latest: Mutex<BTreeMap<String, Weak<Owner>>>,
    fail_create: AtomicBool,
    fail_cleanup: AtomicBool,
    gate_create: AtomicBool,
    gate_cleanup: AtomicBool,
    entered: Notify,
    release: Notify,
    created: AtomicUsize,
    dropped: AtomicUsize,
}

impl State {
    fn record(&self, operation: &str, name: &str) {
        let call = format!("{operation}:{name}");
        self.calls.lock().expect("calls").push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }

    fn owner(&self, name: &str) -> Arc<Owner> {
        self.latest.lock().expect("owners")[name]
            .upgrade()
            .expect("live owner")
    }

    fn live(&self) -> usize {
        self.created.load(Ordering::SeqCst) - self.dropped.load(Ordering::SeqCst)
    }
}

/// The object of a resource. A secret store has one secret, `key`.
struct Owner {
    name: String,
    state: Arc<State>,
    dependencies: Vec<Arc<Owner>>,
    closed: AtomicBool,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.state.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl ConfigurationResolver for Owner {
    fn validate_reference(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn resolve(&self, _: &str) -> Result<serde_json::Value> {
        Ok("a-key".into())
    }
}

#[async_trait]
impl ResourceCleanup for Owner {
    async fn shutdown(&self) -> Result<()> {
        anyhow::ensure!(!self.closed.load(Ordering::Acquire), "duplicate cleanup");
        anyhow::ensure!(
            self.dependencies
                .iter()
                .all(|owner| !owner.closed.load(Ordering::Acquire)),
            "dependency was closed before its user"
        );
        self.state.record("close", &self.name);
        if self.name == LEAF {
            if self.state.gate_cleanup.load(Ordering::Acquire) {
                self.state.entered.notify_one();
                self.state.release.notified().await;
            }
            if self.state.fail_cleanup.load(Ordering::Acquire) {
                self.state.entered.notify_one();
                anyhow::bail!("injected leaf cleanup failure");
            }
        }
        self.closed.store(true, Ordering::Release);
        Ok(())
    }
}

struct Resolver(Arc<State>);

#[async_trait]
impl ManagementResourceResolver for Resolver {
    /// A changed secret store or identity provider is made again.
    fn plan_update(
        &self,
        _: &ResourceId,
        _: &DesiredTopology,
        _: &DesiredTopology,
    ) -> Result<Loss> {
        Ok(Loss::Object)
    }

    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        let none = BTreeMap::new();
        self.resolve_with_dependencies(instance, graph, specification, entry, &none)
            .await
    }

    async fn resolve_with_dependencies(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> Result<ResourceHandle> {
        let name = name_of(&specification.id);
        self.0.record("open", name);
        if name == MIDDLE {
            if self.0.gate_create.load(Ordering::Acquire) {
                self.0.entered.notify_one();
                self.0.release.notified().await;
            }
            anyhow::ensure!(
                !self.0.fail_create.load(Ordering::Acquire),
                "injected creation failure"
            );
        }
        let mut owners = Vec::new();
        for (id, handle) in dependencies {
            let owner = self.0.owner(name_of(id));
            let given = handle.get::<ConfigurationResolverResource>()?;
            anyhow::ensure!(
                std::ptr::addr_eq(Arc::as_ptr(&given.0), Arc::as_ptr(&owner)),
                "not the actual dependency"
            );
            anyhow::ensure!(
                !owner.closed.load(Ordering::Acquire),
                "dependency is closed"
            );
            owners.push(owner);
        }
        let owner = Arc::new(Owner {
            name: name.to_owned(),
            state: self.0.clone(),
            dependencies: owners,
            closed: AtomicBool::new(false),
        });
        self.0.created.fetch_add(1, Ordering::SeqCst);
        let mut latest = self.0.latest.lock().expect("owners");
        latest.insert(name.to_owned(), Arc::downgrade(&owner));
        let purpose = specification.purpose;
        let handle = match purpose {
            ResourcePurpose::SecretStore => ResourceHandle::new(
                purpose,
                Arc::new(ConfigurationResolverResource(owner.clone())),
            ),
            _ => ResourceHandle::new(purpose, owner.clone()),
        };
        Ok(handle.with_cleanup(owner))
    }
}

/// The kinds of the program: both take a `key` that is a secret, and a `revision`.
fn kinds() -> Result<ProviderRegistry> {
    let kind = |role, name: &str| -> Result<ProviderDescriptor> {
        let field = |value_type, secret| ConfigurationField {
            constraint: None,
            value_type,
            required: false,
            secret,
        };
        Ok(ProviderDescriptor {
            role,
            implementation: ImplementationIdentity::try_new(name, "1")?,
            configuration_version: 1,
            configuration: ConfigurationSchema {
                fields: BTreeMap::from([
                    (Arc::from("key"), field(ConfigurationType::String, true)),
                    (Arc::from("revision"), field(ConfigurationType::Json, false)),
                ]),
                allow_additional: false,
            },
            json_schema: None,
            kind_capabilities: drasi_contracts::KindCapabilities::new(),
            declare: None,
            validate: None,
        })
    };
    ProviderRegistry::with([
        kind(ResourceRole::SecretStore, "test.secret-store/owner")?,
        kind(
            ResourceRole::IdentityProvider,
            "test.identity-provider/owner",
        )?,
    ])
}

const EMAIL: &str = "reactions:
  email: { kind: test.reaction/scripted, bootstrap: none, identity: a-leaf, config: { needs: [identity] } }
";
const LEAF_ENTRY: &str = "identityProviders:
  a-leaf: { kind: test.identity-provider/owner, config: { key: '${secret:m-middle/key}' } }
";

/// The resources, without a component.
fn resources(revision: u32) -> String {
    format!(
        "version: 1
{LEAF_ENTRY}secretStores:
  m-middle: {{ kind: test.secret-store/owner, config: {{ key: '${{env:PATH}}', revision: {revision} }} }}
"
    )
}

/// The resources and `email`.
fn definition(revision: u32) -> String {
    resources(revision) + EMAIL
}

/// What each resource is made with.
fn dependencies() -> BTreeMap<ResourceId, BTreeMap<ResourceId, ResourcePurpose>> {
    let on = |name| BTreeMap::from([(id(name), ResourcePurpose::SecretStore)]);
    BTreeMap::from([(id(LEAF), on(MIDDLE)), (id(MIDDLE), on(ROOT))])
}

fn builder_of(
    scripts: &Scripts,
    definition: &str,
    resolver: impl ManagementResourceResolver + 'static,
) -> Result<DrasiLibBuilder> {
    Ok(builder(scripts, definition)
        .with_plugins(&Plugins::new(Arc::new(resolver)).providers(kinds()?)))
}

/// An instance that runs, with nothing in it.
async fn open(state: &Arc<State>) -> Result<DrasiLib> {
    let resolver = Resolver(state.clone());
    let core = builder_of(&Scripts::new(), "version: 1", resolver)?;
    let core = core.build().await?;
    core.start().await?;
    Ok(core)
}

/// Accepts the definition and waits until the graph has carried it out.
async fn apply(core: &DrasiLib, text: &str) -> Result<()> {
    core.apply(yaml(text)?).await?;
    settle(core).await
}

/// The resources of the graph that failed, with the reason: read from the graph, because
/// the list of what needs fixing names components only.
fn resource_errors(core: &DrasiLib) -> Result<BTreeMap<ResourceId, String>> {
    let observed = core.graph_control()?.observed();
    let failures = observed.resources.iter().filter_map(|(id, state)| {
        let failure = state.failure.as_ref()?;
        Some((id.clone(), failure.cause.to_string()))
    });
    Ok(failures.collect())
}

/// Waits until the graph records the failure of a resource.
async fn failing(core: &DrasiLib) -> Result<()> {
    let mut observed = core.graph_control()?.subscribe_observed();
    let failed = observed.wait_for(|graph| {
        let mut resources = graph.resources.values();
        resources.any(|state| state.failure.is_some())
    });
    in_time("the failure", failed).await?;
    Ok(())
}

/// The names of the resources that `email` waits for because they could not be made.
async fn missing(core: &DrasiLib) -> Result<Vec<String>> {
    let causes = core.needs_fixing().await?;
    let mut missing = Vec::new();
    for cause in causes {
        assert_eq!(cause.component, "email", "{cause:?}");
        assert_eq!(cause.fix, Fix::ProvideResource);
        assert_eq!(cause.holds_back, ["email"]);
        match cause.problem {
            Problem::ResourceMissing { resource } => missing.push(resource),
            other => anyhow::bail!("not a missing resource: {other:?}"),
        }
    }
    missing.sort();
    Ok(missing)
}

const BOTH_MISSING: [&str; 2] = ["identity provider `a-leaf`", "secret store `m-middle`"];

#[tokio::test]
async fn actual_dependencies_order_construction_replacement_and_shutdown() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    assert_eq!(state.calls(), OPENED);
    let old = state.owner(MIDDLE);
    let root = state.owner(ROOT);
    assert_eq!(state.owner(LEAF).dependencies.len(), 1);
    let topology = core
        .graph_control()?
        .desired_snapshot()
        .select(GraphSelection::All)?;
    assert_eq!(topology.resource_dependencies, dependencies());
    assert_eq!(
        DesiredTopology::from_json(&topology.to_json()?)?.resource_dependencies,
        topology.resource_dependencies
    );

    apply(&core, &definition(1)).await?;
    assert!(old.closed.load(Ordering::Acquire));
    assert!(!Arc::ptr_eq(&old, &state.owner(MIDDLE)));
    assert!(Arc::ptr_eq(&root, &state.owner(ROOT)));
    core.shutdown().await.result?;
    let mut expected = OPENED.to_vec();
    expected.extend(["close:a-leaf", "close:m-middle", "open:m-middle", "open:a-leaf"]);
    expected.extend(CLOSED);
    assert_eq!(state.calls(), expected);
    Ok(())
}

#[tokio::test]
async fn failed_cleanup_retains_all_dependencies_until_retry() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    let middle = state.owner(MIDDLE);
    state.fail_cleanup.store(true, Ordering::Release);
    core.apply(yaml(&definition(1))?).await?;
    failing(&core).await?;
    assert!(!middle.closed.load(Ordering::Acquire));
    let mut expected = OPENED.to_vec();
    expected.push("close:a-leaf");
    assert_eq!(state.calls(), expected);
    state.fail_cleanup.store(false, Ordering::Release);
    assert!(core.reconcile().await?.converged());
    assert!(middle.closed.load(Ordering::Acquire));
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_failed_cleanup_is_in_the_list_of_what_needs_fixing() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    state.fail_cleanup.store(true, Ordering::Release);
    core.apply(yaml(&definition(1))?).await?;
    // The change ends with an error, because the clean-up did not end.
    assert!(settle(&core).await.is_err());
    let causes = core.needs_fixing().await?;
    state.fail_cleanup.store(false, Ordering::Release);
    core.shutdown().await.result?;
    assert!(
        causes.iter().any(|cause| cause.component == "email"),
        "{causes:?}"
    );
    Ok(())
}

async fn sustained_dependency_churn() -> Result<()> {
    const CYCLES: u32 = 128;
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    for cycle in 0..CYCLES {
        state.calls.lock().expect("calls").clear();
        apply(&core, &resources(cycle)).await?;
        let old: Vec<_> = [LEAF, MIDDLE]
            .into_iter()
            .map(|name| Arc::downgrade(&state.owner(name)))
            .collect();
        assert_eq!(state.live(), 3);

        state.fail_cleanup.store(true, Ordering::Release);
        core.apply(yaml(&resources(cycle + CYCLES))?).await?;
        state.entered.notified().await;
        failing(&core).await?;
        assert!(old.iter().all(|owner| {
            owner
                .upgrade()
                .is_some_and(|owner| !owner.closed.load(Ordering::Acquire))
        }));
        assert_eq!(
            state.live(),
            3,
            "failed cleanup must not construct a replacement generation"
        );
        state.fail_cleanup.store(false, Ordering::Release);
        assert!(core.reconcile().await?.converged());
        assert!(old.iter().all(|owner| owner.upgrade().is_none()));

        apply(&core, "version: 1").await?;
        assert!(state
            .latest
            .lock()
            .expect("owners")
            .values()
            .all(|owner| owner.upgrade().is_none()));
        assert_eq!(
            state.created.load(Ordering::SeqCst),
            (cycle as usize + 1) * 5
        );
        assert_eq!(
            state.live(),
            0,
            "resource owners accumulated after cycle {cycle}"
        );
        let mut expected = OPENED.to_vec();
        expected.extend(["close:a-leaf", "close:a-leaf", "close:m-middle"]);
        expected.extend(["open:m-middle", "open:a-leaf"]);
        expected.extend(CLOSED);
        assert_eq!(state.calls(), expected);
    }
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sustained_dependency_churn_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), sustained_dependency_churn()).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sustained_dependency_churn_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), sustained_dependency_churn()).await?
}

#[tokio::test]
async fn managed_startup_failure_reports_each_typed_cause() -> Result<()> {
    let state = Arc::new(State::default());
    state.fail_create.store(true, Ordering::Release);
    let resolver = Resolver(state.clone());
    let core = builder_of(&Scripts::new(), &definition(0), resolver)?;
    let core = core.build().await?;
    let error = core
        .start()
        .await
        .expect_err("a failed managed resource makes startup partial");
    let partial = error
        .downcast_ref::<drasi_lib::error::PartialStartError>()
        .expect("partial startup");
    let failures = partial
        .cause
        .downcast_ref::<drasi_lib::error::OperationFailures>()
        .expect("managed startup keeps each failure");
    assert!(!failures.failures().is_empty());
    for failure in failures.failures() {
        assert!(
            failure.chain().any(|cause| cause.is::<GraphError>()),
            "{failure:#}"
        );
    }
    let message = format!("{error:#}");
    assert!(
        message.contains("m-middle") && message.contains("injected creation failure"),
        "{message}"
    );
    assert!(core.status().await?.running);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn failed_dependency_blocks_only_its_descendants_and_retry_reuses_parent() -> Result<()> {
    let state = Arc::new(State::default());
    state.fail_create.store(true, Ordering::Release);
    let core = open(&state).await?;
    let unrelated = "  zz-unrelated: { kind: test.secret-store/owner }\n";
    apply(&core, &(resources(0) + unrelated + EMAIL)).await?;
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    assert_eq!(
        state.calls(),
        ["open:configuration", "open:m-middle", "open:zz-unrelated"]
    );
    let root = state.owner(ROOT);
    state.fail_create.store(false, Ordering::Release);
    assert!(core.reconcile().await?.converged());
    assert!(Arc::ptr_eq(&root, &state.owner(ROOT)));
    assert_eq!(state.calls()[3..], ["open:m-middle", "open:a-leaf"]);
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn dependency_construction_timeout_keeps_parent_and_does_not_construct_descendants(
) -> Result<()> {
    let state = Arc::new(State::default());
    state.gate_create.store(true, Ordering::Release);
    let core = open(&state).await?;
    core.apply(yaml(&definition(0))?).await?;
    state.entered.notified().await;
    tokio::time::advance(Duration::from_secs(31)).await;
    failing(&core).await?;
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    assert_eq!(state.calls(), ["open:configuration", "open:m-middle"]);
    assert!(!state.owner(ROOT).closed.load(Ordering::Acquire));
    state.gate_create.store(false, Ordering::Release);
    assert!(core.reconcile().await?.converged());
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result?;
    Ok(())
}

/// The program that asked for the shutdown does not wait for its end, and asks again.
#[tokio::test]
async fn cancelled_dispose_retains_dependencies_and_retry_finishes_in_reverse_order() -> Result<()>
{
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    let owners = [LEAF, MIDDLE, ROOT].map(|name| state.owner(name));
    state.gate_cleanup.store(true, Ordering::Release);
    tokio::select! {
        outcome = core.shutdown() => panic!("cleanup unexpectedly finished: {:?}", outcome.result),
        () = state.entered.notified() => {}
    }
    for owner in &owners {
        assert!(!owner.closed.load(Ordering::Acquire), "{}", owner.name);
    }
    assert_eq!(
        state.calls()[3..],
        CLOSED[..1],
        "cancelling the waiter retains the original shutdown operation"
    );
    state.release.notify_one();
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(state.calls()[3..], CLOSED);
    core.shutdown().await.result?;
    assert_eq!(state.calls()[3..], CLOSED);
    Ok(())
}

#[tokio::test]
async fn invalid_dependency_definitions_are_rejected_before_acceptance_or_effects() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    let revision = core.configuration()?.revision;
    for (key, location) in [
        // A cycle, of one store and of two.
        ("${secret:m-middle/key}", "secretStores.m-middle.config.key"),
        ("${secret:second/key}", "secretStores.m-middle.config.key"),
    ] {
        let second = "  second: { kind: test.secret-store/owner, config: { key: '${secret:m-middle/key}' } }\n";
        let text = resources(0).replace("${env:PATH}", key) + second + EMAIL;
        match core.apply(yaml(&text)?).request_id(key).await {
            Err(drasi_lib::DrasiError::Refused(faults)) => {
                let mut issues = faults.issues.iter();
                assert!(issues.any(|issue| issue.location == location), "{faults:?}");
            }
            other => anyhow::bail!("{key}: {other:?}"),
        }
        assert!(core.receipt(key).await?.is_none());
    }
    assert!(state.calls().is_empty());
    assert_eq!(core.configuration()?.revision, revision);

    // A definition cannot say these. The operations of a program can.
    apply(&core, &definition(0)).await?;
    let calls = state.calls();
    let accepted = core.configuration()?;
    for (request, fault) in [
        ("cycle", "resource dependency cycle"),
        (
            "wrong-role",
            "resource identity-provider/a-leaf dependency secret-store/m-middle has the wrong role",
        ),
        (
            "borrowed",
            "a borrowed resource cannot retain a graph-owned dependency",
        ),
    ] {
        let mut desired = accepted.desired.clone();
        let topology = &mut desired.topology;
        let mut depend = |from, on, purpose| {
            let of = topology.resource_dependencies.entry(id(from)).or_default();
            of.insert(id(on), purpose);
        };
        match request {
            "cycle" => depend(ROOT, LEAF, ResourcePurpose::Identity),
            "wrong-role" => depend(LEAF, MIDDLE, ResourcePurpose::StateStore),
            _ => {
                let mut resources = topology.resources.iter_mut();
                let leaf = resources.find(|resource| resource.id == id(LEAF));
                leaf.expect("the leaf").ownership = ResourceOwnership::Borrowed;
            }
        }
        match apply_desired(&core, accepted.revision, request, desired).await {
            Err(drasi_lib::DrasiError::Internal(error)) => match error.downcast_ref() {
                Some(GraphError::Topology { reason, .. }) => assert_eq!(reason, fault),
                _ => anyhow::bail!("{request}: {error:?}"),
            },
            other => anyhow::bail!("{request}: {other:?}"),
        }
        assert!(core.receipt(request).await?.is_none());
    }
    assert_eq!(state.calls(), calls);
    assert_eq!(core.configuration()?.revision, accepted.revision);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn missing_resource_definitions_wait_until_their_prerequisites_are_declared() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &format!("version: 1\n{LEAF_ENTRY}{EMAIL}")).await?;
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    assert!(state.calls().is_empty(), "{:?}", state.calls());
    apply(&core, &definition(0)).await?;
    assert!(missing(&core).await?.is_empty());
    assert!(resource_errors(&core)?.is_empty());
    assert_eq!(state.calls(), OPENED);
    wait_status(&core, "email", LifecycleState::Running).await;
    core.shutdown().await.result?;
    Ok(())
}

/// A removal is never refused for its users (T3): they are cleaned up first, and wait.
#[tokio::test]
async fn a_removed_resource_leaves_after_its_users_which_wait() -> Result<()> {
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    let without = format!("version: 1\n{LEAF_ENTRY}{EMAIL}");
    let preview = core.preview(yaml(&without)?).await?;
    let mut waits = preview.findings.will_wait.iter();
    assert!(waits.any(|cause| cause.component == "email"));
    apply(&core, &without).await?;
    assert_eq!(state.calls()[3..5], CLOSED[..2]);
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    apply(&core, &definition(0)).await?;
    wait_status(&core, "email", LifecycleState::Running).await;
    let before = state.calls().len();
    apply(&core, "version: 1").await?;
    assert_eq!(state.calls()[before..], CLOSED);
    assert_eq!(state.live(), 0);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn selected_snapshots_and_inspection_preserve_transitive_resource_dependencies() -> Result<()>
{
    let state = Arc::new(State::default());
    let core = open(&state).await?;
    let unrelated = "  zz-unrelated: { kind: test.secret-store/owner }\n";
    apply(&core, &(resources(0) + unrelated + EMAIL)).await?;
    let email = declared_id(&core, "email")?;
    let desired = core.graph_control()?.desired_snapshot();
    let selected = desired.select(GraphSelection::Exact(vec![email]))?;
    let mut used: Vec<_> = selected.resources.iter().map(|used| &used.id).collect();
    used.sort();
    assert_eq!(used, [&id(ROOT), &id(LEAF), &id(MIDDLE)]);
    assert_eq!(selected.resource_dependencies, dependencies());
    selected.validate_structure()?;
    let topology = core.graph_control()?.inspector().topology();
    for (user, used) in [(LEAF, MIDDLE), (MIDDLE, ROOT)] {
        assert!(topology.links.contains(&GraphEntityLink {
            from: GraphEntityId::Resource(id(user)),
            to: GraphEntityId::Resource(id(used)),
            kind: GraphEntityLinkKind::UsesResource,
        }));
    }
    core.shutdown().await.result?;
    Ok(())
}

/// A resolver that does not say how it makes a resource out of others.
struct IndependentResolver(Resolver);

#[async_trait]
impl ManagementResourceResolver for IndependentResolver {
    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        entry: &ResourceEntry,
    ) -> Result<ResourceHandle> {
        self.0.resolve(instance, graph, specification, entry).await
    }
}

#[tokio::test]
async fn existing_resolvers_cannot_silently_ignore_declared_dependencies() -> Result<()> {
    let state = Arc::new(State::default());
    let resolver = IndependentResolver(Resolver(state.clone()));
    let core = builder_of(&Scripts::new(), &definition(0), resolver)?;
    let core = core.build().await?;
    let status = core.reconcile().await?;
    assert!(!status.converged());
    assert_eq!(state.calls(), ["open:configuration"]);
    assert!(status.resource_errors.contains_key(&id(MIDDLE)));
    assert!(status.resource_errors.contains_key(&id(LEAF)));
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    core.shutdown().await.result?;
    assert_eq!(state.calls(), ["open:configuration", "close:configuration"]);
    Ok(())
}

/// `lib/spec/dependency_wait.qnt`, W4: a resource that cannot be made holds
/// the build of the component that needs it, also through the resources it
/// depends on, and the list of what needs fixing names each such resource
/// as "resource missing" at that component. Once the resource is made the
/// list is empty.
#[tokio::test]
async fn a_resource_that_cannot_be_made_is_a_cause_at_the_component_that_needs_it() -> Result<()> {
    let state = Arc::new(State::default());
    state.fail_create.store(true, Ordering::Release);
    let core = open(&state).await?;
    apply(&core, &definition(0)).await?;
    assert_eq!(missing(&core).await?, BOTH_MISSING);
    wait_status(&core, "email", LifecycleState::Pending).await;

    state.fail_create.store(false, Ordering::Release);
    let status = core.reconcile().await?;
    assert!(status.resource_errors.is_empty(), "{status:?}");
    let revision = core.configuration()?.revision;
    let settled = in_time("the change", core.settled(revision)).await?;
    assert!(
        settled.needs_fixing.is_empty(),
        "{:?}",
        settled.needs_fixing
    );
    wait_status(&core, "email", LifecycleState::Running).await;
    let email = core.component("email").await?;
    assert!(email.waiting_for.is_empty(), "{email:?}");
    core.shutdown().await.result?;
    Ok(())
}
