// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! From a definition to objects: what is refused before an object is built, and what is
//! built before a component starts.

use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use drasi_contracts::contract::{prelude::*, ComponentObject, Secret};
use drasi_lib::{error::DrasiError, graph::LifecycleState, DrasiLib};
use drasi_scripted_components::{Hook, Scripts, With};
use tokio::sync::Notify;

use crate::support::{
    definition::host_resources,
    scripted_instance::{builder, hooks, in_time, settle, state, yaml, DEFINITION, STARTED},
    wait_status,
};

/// The definition is checked as a whole: one fault in `orders`, and no object of the
/// definition is built.
#[tokio::test]
async fn entire_definition_preflight_happens_before_any_build() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, "version: 1").build().await?;
    core.start().await?;
    let revision = core.configuration()?.revision;
    let orders = "orders: { kind: test.source/scripted";
    for (fault, entry, location) in [
        (
            "version",
            "orders: { kind: test.source/scripted, version: '2'",
            "sources.orders",
        ),
        (
            "role",
            "orders: { kind: test.reaction/scripted",
            "sources.orders.kind",
        ),
        (
            "unknown-field",
            "orders: { kind: test.source/scripted, config: { unknown: 1 }",
            "sources.orders.config.unknown",
        ),
        (
            "component-type",
            "orders: { kind: test.source/missing",
            "sources.orders.kind",
        ),
        (
            "resource-role",
            "orders: { kind: test.source/scripted, identity: vault",
            "sources.orders.identity",
        ),
        (
            "secret-literal",
            "orders: { kind: test.source/scripted, config: { password: must-not-be-seen }",
            "sources.orders.config.password",
        ),
    ] {
        let vault = "secretStores: { vault: { kind: drasi.secret-store/application } }";
        let text = DEFINITION.replace(orders, entry) + vault;
        match core.apply(yaml(&text)?).await {
            Err(DrasiError::Refused(faults)) => {
                let at: Vec<_> = faults.issues.iter().map(|issue| &issue.location).collect();
                assert!(
                    at.iter().any(|at| at.starts_with(location)),
                    "{fault}: {at:?}"
                );
                assert!(
                    !format!("{faults:?}").contains("must-not-be-seen"),
                    "{fault}"
                );
            }
            other => anyhow::bail!("{fault}: {other:?}"),
        }
        assert!(scripts.calls().is_empty(), "{fault}");
        assert_eq!(core.configuration()?.revision, revision, "{fault}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn valid_specs_are_constructed_and_bound_before_activation() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    let core = builder(&scripts, DEFINITION).build().await?;
    settle(&core).await?;
    let built = [Hook::Build, Hook::Initialize];
    for name in ["orders", "big-orders", "email"] {
        assert_eq!(state(&core, name).await?, LifecycleState::Stopped, "{name}");
        assert_eq!(hooks(&scripts.script(name)), built, "{name}");
    }
    let graph = core.graph().await?;
    let mut read = graph.connections.iter().filter(|it| it.from == "orders");
    assert_eq!(read.next().map(|it| it.to.as_str()), Some("big-orders"));
    assert_eq!(read.next(), None);
    core.start().await?;
    settle(&core).await?;
    for name in ["orders", "big-orders", "email"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    assert_eq!(hooks(&orders)[..3], STARTED);
    assert_eq!(orders.count(Hook::Build), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn failed_creation_retains_desired_spec_and_independent_instances() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let bad = scripts.script("orders");
    let good = scripts.script("good");
    bad.fail_next(
        Hook::Build,
        Error::permanent("invalid external component definition"),
    );
    let text = DEFINITION.replace(
        "sources:",
        "sources:\n  good: { kind: test.source/scripted }",
    )
        + "  good-reaction: { kind: test.reaction/scripted, bootstrap: none, inputs: [good] }\n";
    let core = builder(&scripts, &text).build().await?;
    let started = core.start().await;
    assert!(started.is_err(), "a start that is not whole says so");
    settle(&core).await?;
    let info = core.component("orders").await?;
    assert_eq!(info.state, LifecycleState::CreationFailed);
    let failure = format!("{:?}", info.failure.expect("the failure"));
    assert!(
        failure.contains("invalid external component definition"),
        "{failure}"
    );
    // What its producer does changes nothing in it (P4).
    for name in ["big-orders", "email", "good", "good-reaction"] {
        wait_status(&core, name, LifecycleState::Running).await;
    }
    let desired = core.configuration()?.desired.topology;
    assert_eq!(desired.components.len(), 5);
    assert_eq!(hooks(&bad), [Hook::Build]);
    assert_eq!(good.count(Hook::Build), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn secret_resolution_is_runtime_only_and_missing_resource_stays_visible() -> anyhow::Result<()>
{
    const RESOLVED: &str = "resolved-private-value";
    for supplied in [false, true] {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        let mut resources = host_resources();
        if supplied {
            resources = resources.with_secret("vault", "credential", RESOLVED);
        }
        let text = "version: 1
sources:
  orders: { kind: test.source/scripted, config: { password: '${secret:credential}' } }
secretStores: { vault: { kind: drasi.secret-store/application } }
";
        let core = builder(&scripts, text).with_plugins(&Plugins::new(Arc::new(resources)));
        let core = core.build().await?;
        let started = core.start().await;
        settle(&core).await?;
        assert_eq!(orders.count(Hook::Build), usize::from(supplied));
        if supplied {
            started?;
            wait_status(&core, "orders", LifecycleState::Running).await;
            let password = orders.calls().into_iter().find_map(|call| match call.with {
                With::Build { settings, .. } => settings.password,
                _ => None,
            });
            assert_eq!(password.as_ref().map(Secret::reveal), Some(RESOLVED));
        } else {
            assert_eq!(state(&core, "orders").await?, LifecycleState::Pending);
            let causes = core.needs_fixing().await?;
            let missing = causes.iter().any(|cause| cause.component == "orders");
            assert!(missing, "{causes:?}");
        }
        let desired = core.graph_control()?.desired_snapshot();
        assert!(!format!("{desired:?}").contains(RESOLVED));
        assert!(!format!("{:?}", core.configuration()?).contains(RESOLVED));
        in_time("the shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

/// A source whose `initialize` never ends.
struct Endless;

#[derive(Settings)]
struct EndlessSettings {}

/// It gets a permit when an [`Endless`] is in its `initialize`.
static INITIALIZING: Notify = Notify::const_new();
/// How many were built and how many were dropped.
static BUILT: AtomicUsize = AtomicUsize::new(0);
static DROPPED: AtomicUsize = AtomicUsize::new(0);

impl Drop for Endless {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, Ordering::SeqCst);
    }
}

impl Component for Endless {
    type Settings = EndlessSettings;
    const KIND: &'static str = "test.source/endless";
    fn ports(_: &EndlessSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }
    fn build(_: EndlessSettings, _: &Build) -> Result<Self> {
        BUILT.fetch_add(1, Ordering::SeqCst);
        Ok(Self)
    }
    async fn initialize(&mut self) -> Result<()> {
        INITIALIZING.notify_one();
        std::future::pending().await
    }
    fn into_object(self) -> ComponentObject {
        ComponentObject::Source(Box::new(self))
    }
}

impl Source for Endless {
    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    }
}

/// P14: the object that was being made is dropped, and the shutdown does not wait for it.
#[tokio::test(flavor = "current_thread")]
async fn a_shutdown_ends_a_pending_construction() -> anyhow::Result<()> {
    let one = "version: 1\nsources: { orders: { kind: test.source/endless } }";
    let core: DrasiLib = builder(&Scripts::new(), one)
        .with_component::<Endless>()
        .build()
        .await?;
    in_time("the build", INITIALIZING.notified()).await;
    assert_eq!(DROPPED.load(Ordering::SeqCst), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(BUILT.load(Ordering::SeqCst), 1);
    assert_eq!(DROPPED.load(Ordering::SeqCst), 1, "the object is gone");
    Ok(())
}
