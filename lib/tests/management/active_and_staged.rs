// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The active and the staged object of a component (rules 35 to 43, 50, 51 and 61 of
//! `lib/spec/rules/drasilib-as-a-unit.md`), through the public API of DrasiLib only.
//!
//! The running example is the source `orders`, the continuous model `big-orders` that reads
//! it, and the reaction `email` that reads the model. A change gives `big-orders` a setting
//! that needs a new object, which goes on with the data. A test looks at the graph while a
//! hook waits at a gate.

use std::{
    future::IntoFuture as _,
    pin::pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use drasi_contracts::contract::prelude::*;
use drasi_core::{
    graph::{BundleCleanup, IndexBundle, StateStore, StorageDurability, StorageOwner},
    interface::IndexError,
};
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition, GraphDefinitionExt, ResourceRole},
    graph::LifecycleState,
    management::Request,
    status::{Cause, ChangeStatus, Fix, Problem},
    ComponentId, DrasiError, DrasiLib,
};
use drasi_scripted_components::{Gate, Hook, Keep, Script, Scripts, With};
use futures::poll;

use super::new_data_path::{
    builder, disposed_with, hooks, ids, in_time, numbers, push, running, settle, ALL, DEFINITION,
};
use super::{real_query as query, stores};
use crate::support::{definition::host_resources, query::Plugins, wait_status, HostAccess as _};

const BUILT: [Hook; 3] = [Hook::Build, Hook::Initialize, Hook::Start];

fn yaml(text: &str) -> anyhow::Result<GraphDefinition> {
    Ok(GraphDefinition::from_yaml(text)?)
}

/// [`DEFINITION`] with this setting of `big-orders`, which needs a new object.
fn big_orders_with(setting: u32) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let config = format!("config: {{ keptSetting: {setting} }}");
    DEFINITION.replace(inputs, &format!("{inputs}, {config}"))
}

/// The change is accepted. The graph has still to follow it.
async fn accepted(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<u64> {
    let change = in_time("the request", core.apply(request).into_future()).await?;
    Ok(change.revision)
}

async fn settled(core: &DrasiLib, revision: u64) -> anyhow::Result<()> {
    in_time("the change", core.settled(revision)).await?;
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    Ok(())
}

async fn applied(core: &DrasiLib, request: impl Into<Request>) -> anyhow::Result<()> {
    let revision = accepted(core, request).await?;
    settled(core, revision).await
}

async fn entered(gate: &Gate) -> anyhow::Result<()> {
    gate.entered().await.map_err(anyhow::Error::msg)
}

async fn records(script: &Script, records: usize) -> anyhow::Result<()> {
    let waited = script.wait_records(records).await;
    waited.map_err(anyhow::Error::msg)
}

async fn calls(script: &Script, hook: Hook, times: usize) -> anyhow::Result<()> {
    let waited = script.wait_count(hook, times).await;
    waited.map_err(anyhow::Error::msg)
}

async fn state(core: &DrasiLib, name: &str) -> anyhow::Result<LifecycleState> {
    Ok(core.component(name).await?.state)
}

async fn ended(core: DrasiLib, scripts: &Scripts) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    for name in ALL {
        let script = scripts.script(name);
        for object in script.objects() {
            let its = script.hooks().into_iter().filter(|(_, of)| *of == object);
            let its: Vec<_> = its.map(|(hook, _)| hook).collect();
            let disposals = its.iter().filter(|hook| **hook == Hook::Dispose).count();
            let was_built = its.contains(&Hook::Initialize);
            assert_eq!(disposals, usize::from(was_built), "{name}: {its:?}");
        }
    }
    Ok(())
}

/// The one thing that needs fixing: the object for the new settings of `big-orders` could not
/// be built. It holds back nothing.
async fn is_not_built(core: &DrasiLib, why: &str) -> anyhow::Result<()> {
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert_eq!(cause.component, "big-orders");
    assert!(
        matches!(&cause.problem, Problem::UpdateNotBuilt { failure } if failure.contains(why)),
        "{cause:?}"
    );
    assert_eq!((cause.fix, cause.cannot), (Fix::Retry, None));
    assert_eq!(cause.holds_back, [""; 0]);
    assert_eq!(core.component("big-orders").await?.needs_fixing, causes);
    Ok(())
}

/// Rule 43: the old object works while the new one is built, and nothing is paused.
#[tokio::test]
async fn u6_the_old_object_runs_until_the_new_one_is_built() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
    entered(&build).await?;
    for number in 1..=3 {
        push(&orders, number).await?;
        records(&email, number).await?;
    }
    for name in ALL {
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
    }
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.count(Hook::Stop), 0);

    build.release();
    settled(&core, revision).await?;
    push(&orders, 4).await?;
    records(&email, 4).await?;
    assert_eq!(ids(&email), numbers(1..=4));
    assert_eq!(model.objects().len(), 2);
    for script in [&orders, &email] {
        assert_eq!(hooks(script), BUILT, "{}", script.component());
    }
    ended(core, &scripts).await
}

/// `switchStop`, `switched` and `discard`: the state is the one of the active object, and the
/// old object is disposed only after the new one has started.
#[tokio::test]
async fn u6_the_switch_stops_the_old_object_and_starts_the_new_one() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    let [build, stop, start] =
        [Hook::Initialize, Hook::Stop, Hook::Start].map(|hook| model.hold(hook));
    let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
    for (gate, expected) in [
        (&build, LifecycleState::Running),
        (&stop, LifecycleState::Stopping),
        (&start, LifecycleState::Starting),
    ] {
        entered(gate).await?;
        assert_eq!(state(&core, "big-orders").await?, expected);
        assert_eq!(core.status().await?.change, ChangeStatus::Changing);
        assert_eq!(model.count(Hook::Dispose), 0);
        gate.release();
    }
    settled(&core, revision).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    let [old, new] = model.objects()[..] else {
        panic!("two objects: {:?}", model.objects());
    };
    let mut expected = BUILT.map(|hook| (hook, old)).to_vec();
    expected.extend([
        (Hook::Build, new),
        (Hook::Initialize, new),
        (Hook::Stop, old),
        (Hook::Start, new),
        (Hook::Dispose, old),
    ]);
    assert_eq!(model.hooks(), expected);
    let stopped = model
        .calls()
        .into_iter()
        .find(|call| call.hook == Hook::Stop);
    let mode = stopped.map(|call| call.with);
    assert_eq!(mode, Some(With::Stop(StopMode::Drain)));
    assert_eq!(disposed_with(&model), [Data::Keep]);
    ended(core, &scripts).await
}

/// Rule 36, `oldObjectStaysWhenNewCannotBeBuilt`: the definition is accepted, the component
/// goes on with its earlier settings, and nobody builds the object again by itself.
#[tokio::test]
async fn u6_a_build_that_fails_leaves_the_old_object_running() -> anyhow::Result<()> {
    for hook in [Hook::Build, Hook::Initialize] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let [orders, model, email] = ALL.map(|name| scripts.script(name));
        model.fail_next(hook, Error::retryable("no room"));
        applied(&core, yaml(&big_orders_with(2))?).await?;
        assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
        is_not_built(&core, "no room").await?;
        push(&orders, 1).await?;
        records(&email, 1).await?;
        let (_, entry) = core.component_entry("big-orders")?;
        let entry = serde_json::to_value(entry)?;
        assert_eq!(entry.pointer("/config/keptSetting"), Some(&2.into()));

        // A change of another component does not build it again either.
        let more = "version: 1\nreactions:\n  audit: \
             { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
        applied(&core, Request::merge(yaml(more)?)).await?;
        is_not_built(&core, "no room").await?;
        assert_eq!(model.count(Hook::Build), 2, "{hook:?}");
        assert_eq!(model.count(Hook::Stop), 0);
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// `requestRetry`: the component can be in any state, and the retry says when it fails again.
#[tokio::test]
async fn u6_a_retry_builds_the_new_object_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let refused = core.retry_component("big-orders").await;
    assert!(
        matches!(
            refused,
            Err(DrasiError::RequestRefused {
                fix: Fix::NotNeeded,
                ..
            })
        ),
        "{refused:?}"
    );
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    applied(&core, yaml(&big_orders_with(2))?).await?;
    is_not_built(&core, "no room").await?;

    model.fail_next(Hook::Initialize, Error::permanent("still no room"));
    let again = in_time("the retry", core.retry_component("big-orders")).await;
    let again = again.expect_err("it fails again").to_string();
    assert!(again.contains("still no room"), "{again}");
    is_not_built(&core, "still no room").await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);

    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(model.count(Hook::Build), 4);
    assert_eq!(core.configuration()?.pending_updates, []);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    ended(core, &scripts).await
}

/// `requestStop`: a stop of the component takes the failed build back too, and the new
/// object, which is built then, waits for a start.
#[tokio::test]
async fn u6_a_stop_of_a_component_that_runs_builds_the_new_object_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    applied(&core, yaml(&big_orders_with(2))?).await?;
    is_not_built(&core, "no room").await?;

    in_time("the stop", core.stop_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    assert_eq!(model.count(Hook::Build), 3);
    assert_eq!(model.count(Hook::Start), 1);
    in_time("the start", core.start_component("big-orders")).await?;
    let mut started = model.hooks().into_iter().rev();
    let started = started.find(|(hook, _)| *hook == Hook::Start);
    assert_eq!(started, Some((Hook::Start, model.objects()[2])));
    ended(core, &scripts).await
}

/// The same for a component that has failed: its error ends too.
#[tokio::test]
async fn u6_a_stop_of_a_failed_component_builds_the_new_object_again() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    model.fail_next(Hook::Initialize, Error::permanent("no room"));
    applied(&core, yaml(&big_orders_with(2))?).await?;
    is_not_built(&core, "no room").await?;
    model.fail_step(1, Error::permanent("no"));
    push(&scripts.script("orders"), 1).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?.len(), 2);

    in_time("the stop", core.stop_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    // The first one, the one that could not be initialized, and the new one.
    let [old, refused, new] = model.objects()[..] else {
        panic!("three objects: {:?}", model.objects());
    };
    let disposed = model.hooks().into_iter();
    let disposed = disposed.filter(|(hook, _)| *hook == Hook::Dispose);
    let disposed: Vec<_> = disposed.map(|(_, object)| object).collect();
    assert_eq!(disposed, [refused, old]);
    assert_eq!(model.count(Hook::Start), 1);
    in_time("the start", core.start_component("big-orders")).await?;
    let mut started = model.hooks().into_iter().rev();
    let started = started.find(|(hook, _)| *hook == Hook::Start);
    assert_eq!(started, Some((Hook::Start, new)));
    ended(core, &scripts).await
}

/// Rule 41: outside an open change nothing is put back.
#[tokio::test]
async fn u6_a_new_object_that_does_not_start_is_failed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    let failure = Error::permanent("the new one does not start");
    model.fail_next(Hook::Start, failure);
    applied(&core, yaml(&big_orders_with(2))?).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(
        matches!(&causes[0].problem, Problem::Failed { cause }
            if cause.contains("the new one does not start")),
        "{causes:?}"
    );
    let [old, new] = model.objects()[..] else {
        panic!("two objects: {:?}", model.objects());
    };
    let disposed = model.hooks().into_iter();
    let disposed = disposed.filter(|(hook, _)| *hook == Hook::Dispose);
    assert_eq!(disposed.collect::<Vec<_>>(), [(Hook::Dispose, old)]);
    // The way out is a start of the new one.
    in_time("the retry", core.retry_component("big-orders")).await?;
    wait_status(&core, "big-orders", LifecycleState::Running).await;
    let started = model.hooks().into_iter();
    let started = started.filter(|(hook, _)| *hook == Hook::Start);
    let started: Vec<_> = started.map(|(_, object)| object).collect();
    assert_eq!(started, [old, new, new]);
    ended(core, &scripts).await
}

/// `theOldObjectIsNotStartedAgain`: a start that comes while the old object stops is for the
/// new one, and so is one that comes after a stop that a person asked for meanwhile.
#[tokio::test]
async fn u6_a_start_during_the_switch_starts_the_new_object() -> anyhow::Result<()> {
    for is_stopped in [false, true] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let model = scripts.script("big-orders");
        let stop = model.hold(Hook::Stop);
        let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
        entered(&stop).await?;
        let (_, entry) = core.component_entry("big-orders")?;
        let id = entry.id.expect("its ID");
        let handle = core.graph_control()?.component_handle_by_id(&id)?;
        if is_stopped {
            let mut stopped = pin!(core.stop_component("big-orders"));
            assert!(poll!(stopped.as_mut()).is_pending());
            in_time("a read", core.status()).await?;
            stop.release();
            in_time("the stop", stopped).await?;
            settled(&core, revision).await?;
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
            assert_eq!(model.count(Hook::Start), 1);
            in_time("the start", core.start_component("big-orders")).await?;
        } else {
            let mut started = pin!(handle.start());
            assert!(poll!(started.as_mut()).is_pending());
            in_time("a read", core.status()).await?;
            assert!(poll!(started.as_mut()).is_pending());
            stop.release();
            in_time("the start", started).await?;
            // The handle is of the object that has gone, and it names the component (P9).
            in_time("a second start", handle.start()).await?;
        }
        settled(&core, revision).await?;
        wait_status(&core, "big-orders", LifecycleState::Running).await;
        let started = model.hooks().into_iter();
        let started = started.filter(|(hook, _)| *hook == Hook::Start);
        let started: Vec<_> = started.map(|(_, object)| object).collect();
        assert_eq!(started, model.objects(), "each object is started once");
        assert_eq!(model.count(Hook::Stop), 1);
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// `noStagedObjectIsLeft`: the component stays in Stopping with the failure, and the new
/// object waits until a later `stop` returns.
#[tokio::test]
async fn u6_a_stop_that_fails_keeps_the_new_object_waiting() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    model.fail_next(Hook::Stop, Error::permanent("not now"));
    applied(&core, yaml(&big_orders_with(2))?).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopping);
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(
        matches!(&causes[0].problem, Problem::CleanUpFailed { cause } if cause.contains("not now")),
        "{causes:?}"
    );
    let life = [&BUILT[..], &[Hook::Build, Hook::Initialize, Hook::Stop]].concat();
    assert_eq!(hooks(&model), life);

    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    let [old, new] = model.objects()[..] else {
        panic!("two objects: {:?}", model.objects());
    };
    let stops = model.hooks().split_off(life.len() - 1);
    assert_eq!(stops[..2], [(Hook::Stop, old), (Hook::Stop, old)]);
    // The component was to run, and nobody took that back.
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(stops[2..], [(Hook::Start, new), (Hook::Dispose, old)]);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(core.needs_fixing().await?, []);
    ended(core, &scripts).await
}

/// `discard`: the staged object of an older definition is disposed and never started.
#[tokio::test]
async fn u6_a_newer_definition_replaces_the_staged_object() -> anyhow::Result<()> {
    // The newer one comes while the older one is built, and while the old object stops.
    for hook in [Hook::Initialize, Hook::Stop] {
        let scripts = Scripts::new();
        let core = running(&scripts).await?;
        let model = scripts.script("big-orders");
        let gate = model.hold(hook);
        accepted(&core, yaml(&big_orders_with(2))?).await?;
        entered(&gate).await?;
        let build = (hook == Hook::Stop).then(|| model.hold(Hook::Initialize));
        let newer = accepted(&core, yaml(&big_orders_with(3))?).await?;
        if let Some(build) = &build {
            entered(build).await?;
        }
        gate.release();
        if let Some(build) = build {
            calls(&model, Hook::Start, 2).await?;
            build.release();
        }
        settled(&core, newer).await?;
        wait_status(&core, "big-orders", LifecycleState::Running).await;
        assert_eq!(core.needs_fixing().await?, []);

        let [first, older, newest] = model.objects()[..] else {
            panic!("{hook:?}: three objects: {:?}", model.objects());
        };
        let of = |object| {
            let its = model
                .hooks()
                .into_iter()
                .filter(move |(_, of)| *of == object);
            its.map(|(hook, _)| hook).collect::<Vec<_>>()
        };
        // The old object works while an object is built, also when it had just stopped for
        // the older one.
        let again = match hook {
            Hook::Stop => &[Hook::Stop, Hook::Start][..],
            _ => &[],
        };
        let whole = [&BUILT[..], again, &[Hook::Stop, Hook::Dispose]].concat();
        assert_eq!(of(first), whole, "{hook:?}");
        let staged = [Hook::Build, Hook::Initialize, Hook::Dispose];
        assert_eq!(of(older), staged, "{hook:?}");
        assert_eq!(of(newest), BUILT);
        let last = model.calls().into_iter().rev();
        let last = last.filter_map(|call| match call.with {
            With::Build { settings, .. } => settings.kept_setting,
            _ => None,
        });
        assert_eq!(last.take(1).collect::<Vec<_>>(), [3]);
        assert_eq!(core.configuration()?.pending_updates, []);
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// `onlyAStagedObjectIsKeptDamaged`, H3: a damaged object is of no use to anyone, so it does
/// not wait for the start of the new one.
#[tokio::test]
async fn u6_a_damaged_object_is_disposed_at_once_in_best_effort() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, _] = ALL.map(|name| scripts.script(name));
    model.panic_next(Hook::Step);
    push(&orders, 1).await?;
    wait_status(&core, "big-orders", LifecycleState::Failed).await;
    settle(&core).await?;

    let start = model.hold(Hook::Start);
    let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
    entered(&start).await?;
    calls(&model, Hook::Dispose, 1).await?;
    let old = model.objects()[0];
    let disposed = model.hooks().into_iter();
    let disposed = disposed.filter(|(hook, _)| *hook == Hook::Dispose);
    assert_eq!(disposed.collect::<Vec<_>>(), [(Hook::Dispose, old)]);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Starting);
    start.release();
    settled(&core, revision).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(model.objects().len(), 2);
    ended(core, &scripts).await
}

/// H3: the exchange of a component at rest is no reason to start it.
#[tokio::test]
async fn u6_a_stopped_component_is_switched_and_stays_stopped() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    in_time("the stop", core.stop_component("big-orders")).await?;
    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
    entered(&build).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    let life = [&BUILT[..], &[Hook::Stop, Hook::Build, Hook::Initialize, Hook::Dispose]];
    assert_eq!(hooks(&model), life.concat());
    assert_eq!(core.configuration()?.pending_updates, []);

    in_time("the start", core.start_component("big-orders")).await?;
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(model.objects().len(), 2);
    ended(core, &scripts).await
}

/// A store on disk that knows how many openings of one owner there were at most together.
struct Counted {
    disk: Arc<dyn StateStore>,
    /// The number of the opening that fails, once.
    fails: Option<usize>,
    openings: AtomicUsize,
    counts: Arc<Open>,
}

#[derive(Default)]
struct Open {
    now: AtomicUsize,
    most: AtomicUsize,
}

struct Closing {
    disk: Arc<dyn BundleCleanup>,
    counts: Arc<Open>,
}

#[async_trait::async_trait]
impl StateStore for Counted {
    async fn create_indexes(
        &self,
        scope: &str,
        owner: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        if scope.starts_with("owner-record") {
            return self.disk.create_indexes(scope, owner).await;
        }
        let opening = self.openings.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fails == Some(opening) {
            return Err(IndexError::other(std::io::Error::other("disk is gone")));
        }
        let bundle = self.disk.create_indexes(scope, owner).await?;
        let now = self.counts.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.counts.most.fetch_max(now, Ordering::SeqCst);
        let disk = bundle.cleanup().cloned().ok_or(IndexError::NotSupported)?;
        let counts = self.counts.clone();
        Ok(bundle.with_cleanup(Arc::new(Closing { disk, counts })))
    }

    fn durability(&self) -> StorageDurability {
        self.disk.durability()
    }

    async fn erase_owner(&self, owner: &StorageOwner) -> Result<(), IndexError> {
        self.disk.erase_owner(owner).await
    }
}

#[async_trait::async_trait]
impl BundleCleanup for Closing {
    fn cancel(&self) {
        self.disk.cancel();
    }

    async fn shutdown(&self) -> Result<(), IndexError> {
        self.disk.shutdown().await?;
        self.counts.now.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }

    async fn quiesce(&self) -> Result<(), IndexError> {
        self.disk.quiesce().await
    }
}

/// `big-orders` counts in a store, where the opening `fails` fails, and gets a new object.
/// Returns whether the graph had to start that one again.
async fn a_count_goes_on(fails: Option<usize>) -> anyhow::Result<bool> {
    let folder = tempfile::tempdir()?;
    let store = counted(folder.path(), fails)?;
    let scripts = Scripts::new();
    let text = stored(COUNT);
    let core = query::builder(&scripts, &text).with_state_store("disk", store.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let (orders, email) = (scripts.script("orders"), scripts.script("email"));
    query::push(&orders, Change::insert(query::order("1", 1))).await?;
    records(&email, 1).await?;

    let change = core.apply(yaml(&text)?).replace("big-orders");
    settled(&core, change.await?.revision).await?;
    let model = core.component("big-orders").await?;
    let was_failed = model.state == LifecycleState::Failed;
    if was_failed {
        let cause = &model.needs_fixing[0];
        assert!(
            matches!(&cause.problem, Problem::Failed { cause } if cause.contains("disk is gone")),
            "{cause:?}"
        );
        in_time("the retry", core.retry_component("big-orders")).await?;
        settle(&core).await?;
    }
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(core.needs_fixing().await?, []);
    query::push(&orders, Change::insert(query::order("2", 1))).await?;
    records(&email, 2).await?;
    let last = query::lines(&email).pop();
    assert_eq!(last.as_deref(), Some(r#"{"orders":1} > {"orders":2}"#));
    let openings = store.openings.load(Ordering::SeqCst);
    assert_eq!(
        openings,
        fails.unwrap_or(1).max(2) + usize::from(fails.is_some())
    );
    assert_eq!(store.counts.most.load(Ordering::SeqCst), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    assert_eq!(store.counts.now.load(Ordering::SeqCst), 0);
    Ok(was_failed)
}

/// Rule 40: the store closes for the old object before it opens for the new one, which goes
/// on with what is in it.
#[tokio::test]
async fn u6_the_two_objects_never_have_the_store_open_together() -> anyhow::Result<()> {
    assert!(!a_count_goes_on(None).await?);
    Ok(())
}

/// Rule 41: a store that does not open after the old object has stopped is a failure of the
/// new object. It is started again, and goes on with the data.
#[tokio::test]
async fn u6_a_store_that_does_not_open_at_the_switch_fails_the_new_object() -> anyhow::Result<()> {
    a_count_goes_on(Some(2)).await?;
    Ok(())
}

/// `shutdownLeavesNothingStaged`: the new object has the active place and the old one waits
/// for its `dispose`.
#[tokio::test]
async fn u6_a_shutdown_after_the_switch_disposes_both_objects() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    let start = model.hold(Hook::Start);
    accepted(&core, yaml(&big_orders_with(2))?).await?;
    entered(&start).await?;
    assert_eq!(model.count(Hook::Dispose), 0);
    let mut shutdown = pin!(core.shutdown());
    assert!(poll!(shutdown.as_mut()).is_pending());
    start.release();
    in_time("the shutdown", shutdown).await.result?;
    assert_eq!(model.objects().len(), 2);
    let disposed = model.hooks().into_iter();
    let disposed = disposed.filter(|(hook, _)| *hook == Hook::Dispose);
    let mut disposed: Vec<_> = disposed.map(|(_, object)| object).collect();
    disposed.sort_unstable();
    assert_eq!(disposed, model.objects());
    assert_eq!(disposed_with(&model), [Data::Keep, Data::Keep]);
    Ok(())
}

/// Rule 51: an export is the definition that was accepted.
#[tokio::test]
async fn u6_an_export_has_no_staged_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, yaml(&big_orders_with(2))?).await?;
    entered(&build).await?;
    let during = core.export_definition(ExportOptions::default()).await?;
    let during = serde_json::to_value(&during)?;
    let models = during["continuousModels"].as_object().expect("the models");
    assert_eq!(models.keys().collect::<Vec<_>>(), ["big-orders"]);
    assert_eq!(
        models["big-orders"]["config"],
        serde_json::json!({ "keptSetting": 2 })
    );
    assert_eq!(core.graph().await?.components.len(), 3);
    build.release();
    settled(&core, revision).await?;
    let after = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(during, serde_json::to_value(&after)?);
    ended(core, &scripts).await
}

/// Rule 39: the `dispose` of the old object is no matter of the component, which runs.
#[tokio::test]
async fn u6_a_dispose_of_the_old_object_that_fails_leaves_the_new_one_running() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    model.fail_next(Hook::Dispose, Error::permanent("it is in use"));
    applied(&core, yaml(&big_orders_with(2))?).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert_eq!(
        (cause.component.as_str(), cause.fix),
        ("big-orders", Fix::Retry)
    );
    assert!(
        matches!(&cause.problem, Problem::CleanUpFailed { cause } if cause.contains("in use")),
        "{cause:?}"
    );
    assert_eq!(cause.holds_back, [""; 0]);
    push(&orders, 1).await?;
    records(&email, 1).await?;

    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    let old = model.objects()[0];
    let disposed = model.hooks().into_iter();
    let disposed = disposed.filter(|(hook, _)| *hook == Hook::Dispose);
    let twice = [(Hook::Dispose, old), (Hook::Dispose, old)];
    assert_eq!(disposed.collect::<Vec<_>>(), twice);

    // One that can pass is tried again by the graph itself.
    model.fail_next(Hook::Dispose, Error::retryable("it is in use"));
    applied(&core, yaml(&big_orders_with(3))?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.count(Hook::Dispose), 4);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

/// P12: a newer object is not built while an older one could not be disposed, and only a person
/// ends that. So the graph is Settled.
#[tokio::test]
async fn u6_p12_a_new_object_waits_for_the_dispose_of_an_older_one() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let model = scripts.script("big-orders");
    for setting in 2..=3 {
        model.fail_next(Hook::Dispose, Error::permanent("it is in use"));
        applied(&core, yaml(&big_orders_with(setting))?).await?;
    }
    assert_eq!(model.count(Hook::Build), 2);
    let causes = core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [cause] if matches!(cause.problem, Problem::CleanUpFailed { .. })),
        "{causes:?}"
    );
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(model.count(Hook::Build), 3);
    assert_eq!(core.needs_fixing().await?, []);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

// ---------------------------------------------------------------------
// A new object with another place in the flow: other inputs, other ports, another way to
// start (rules 40, 41, 43 and 50, K2, P7, B7).
// ---------------------------------------------------------------------

/// [`DEFINITION`] with a second source, `returns`.
fn two_sources() -> String {
    let more = "sources:\n  returns: { kind: test.source/scripted }\n";
    DEFINITION.replace("sources:\n", more)
}

/// `big-orders` reads both sources.
fn reads_both(text: &str) -> String {
    text.replace(
        "inputs: [orders]",
        "inputs: [{ from: orders, toPort: in }, { from: returns, toPort: more }], \
         config: { inputs: [in, more] }",
    )
}

/// The three components run with `text`, and `big-orders` counts what it got.
async fn counting(scripts: &Scripts, text: &str) -> anyhow::Result<DrasiLib> {
    scripts.script("big-orders").keep(Keep::Count);
    let core = builder(scripts, text).build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    for name in ALL {
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
    }
    Ok(core)
}

fn counts(email: &Script) -> Vec<i64> {
    let received = email.received();
    let counts = received.iter().filter_map(|it| it.whole_number("count"));
    counts.collect()
}

/// `big-orders` ran on with one object while the second one was built, and `orders` and
/// `email` have the object that they had.
fn only_big_orders_is_switched(scripts: &Scripts) {
    is_switched_once(&scripts.script("big-orders"));
    for name in ["orders", "email"] {
        assert_eq!(hooks(&scripts.script(name)), BUILT, "{name}");
    }
}

/// Rule 43 and K2: the old object works with its old inputs while the new one is built, and
/// the new one begins again with the new inputs. The connection is there from the exchange on.
#[tokio::test]
async fn u6_a_change_of_the_inputs_is_built_beside() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = counting(&scripts, &two_sources()).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let returns = scripts.script("returns");
    push(&orders, 1).await?;
    records(&email, 1).await?;

    let [build, stop, start] =
        [Hook::Initialize, Hook::Stop, Hook::Start].map(|hook| model.hold(hook));
    let revision = accepted(&core, yaml(&reads_both(&two_sources()))?).await?;
    entered(&build).await?;
    push(&orders, 2).await?;
    push(&returns, 3).await?;
    records(&email, 2).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.count(Hook::Stop), 0);
    build.release();
    for (gate, expected) in [(&stop, LifecycleState::Stopping), (&start, LifecycleState::Starting)]
    {
        entered(gate).await?;
        assert_eq!(state(&core, "big-orders").await?, expected);
        gate.release();
    }
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&returns, 4).await?;
    records(&email, 3).await?;
    push(&orders, 5).await?;
    records(&email, 4).await?;
    assert_eq!(counts(&email), [1, 2, 1, 2]);
    only_big_orders_is_switched(&scripts);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    ended(core, &scripts).await
}

/// Rule 43: so are other ports, another transform, another size of a buffer and another way to
/// start. The reader keeps its object in each case (B7).
#[tokio::test]
async fn u6_other_ports_are_built_beside() -> anyhow::Result<()> {
    let model_entry = "bootstrap: none, inputs: [orders]";
    let with = |more: &str| DEFINITION.replace(model_entry, &format!("{model_entry}, {more}"));
    let relabel = "{ kind: relabel, config: { labelMappings: { Order: Sale } } }";
    for (what, text) in [
        (
            "other ports",
            with("config: { outputs: [out, more] }").replace(
                "inputs: [big-orders]",
                "inputs: [{ from: big-orders, port: out }]",
            ),
        ),
        (
            "a transform",
            with(&format!("ports: {{ in: {{ transforms: [{relabel}] }} }}")),
        ),
        ("a buffer", with("ports: { out: { buffer: 2 } }")),
        (
            "the way to start",
            DEFINITION.replace(model_entry, "inputs: [orders]"),
        ),
    ] {
        let scripts = Scripts::new();
        let core = counting(&scripts, DEFINITION).await?;
        let [orders, model, email] = ALL.map(|name| scripts.script(name));
        push(&orders, 1).await?;
        records(&email, 1).await?;
        let build = model.hold(Hook::Initialize);
        let revision = accepted(&core, yaml(&text)?).await?;
        entered(&build).await?;
        push(&orders, 2).await?;
        records(&email, 2).await?;
        assert_eq!(model.count(Hook::Stop), 0, "{what}");
        build.release();
        settled(&core, revision).await?;
        assert_eq!(core.needs_fixing().await?, [], "{what}");
        let before = email.records().len();
        push(&orders, 3).await?;
        records(&email, before + 1).await?;
        assert_eq!(counts(&email)[..2], [1, 2], "{what}");
        assert_eq!(counts(&email).last(), Some(&1), "{what}: it begins again");
        only_big_orders_is_switched(&scripts);
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// Rule 50, `oldObjectStaysWhenNewCannotBeBuilt`: the old inputs still flow, and the new one
/// comes with the object of the retry.
#[tokio::test]
async fn u6_a_build_with_other_inputs_that_fails_leaves_the_old_object_running(
) -> anyhow::Result<()> {
    for hook in [Hook::Build, Hook::Initialize] {
        let scripts = Scripts::new();
        let core = counting(&scripts, &two_sources()).await?;
        let [orders, model, email] = ALL.map(|name| scripts.script(name));
        let returns = scripts.script("returns");
        model.fail_next(hook, Error::permanent("no room"));
        applied(&core, yaml(&reads_both(&two_sources()))?).await?;
        assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
        is_not_built(&core, "no room").await?;
        push(&returns, 1).await?;
        for number in 1..=2 {
            push(&orders, number).await?;
            records(&email, number).await?;
        }
        assert_eq!(counts(&email), [1, 2]);
        assert_eq!(model.count(Hook::Stop), 0);

        // It can stop and start with the inputs that it has.
        in_time("the stop", core.stop_component("big-orders")).await?;
        settle(&core).await?;
        in_time("the start", core.start_component("big-orders")).await?;
        settle(&core).await?;
        assert_eq!(core.needs_fixing().await?, []);
        push(&returns, 3).await?;
        records(&email, 3).await?;
        assert_eq!(counts(&email), [1, 2, 1]);
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// Rule 50: two models change their order, and the first one waits for a secret store. The
/// new input of the second one makes a cycle until then, so the flow refuses its place. That
/// is a build that failed, and both work as they did.
#[tokio::test]
async fn u6_a_plan_that_the_flow_refuses_stops_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let rush = |input: &str, more: &str| {
        format!(
            "\n  rush-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, \
             inputs: [{input}]{more} }}\nreactions:"
        )
    };
    let before = DEFINITION.replace("\nreactions:", &rush("big-orders", ""));
    let secret = ", config: { password: '${secret:vault/key}' }";
    let after = DEFINITION
        .replace("inputs: [orders]", "inputs: [rush-orders]")
        .replace("\nreactions:", &rush("orders", secret));
    let core = running_with(&scripts, &before).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    applied(&core, yaml(&after)?).await?;
    let causes = core.needs_fixing().await?;
    let of = |name: &str| {
        let cause = causes.iter().find(|cause| cause.component == name);
        cause.map(|cause| cause.problem.clone())
    };
    assert!(
        matches!(of("big-orders"), Some(Problem::UpdateNotBuilt { failure }) if failure.contains("cycle")),
        "{causes:?}"
    );
    assert!(
        matches!(of("rush-orders"), Some(Problem::UpdateWaits { .. })),
        "{causes:?}"
    );
    assert_eq!(hooks(&model), BUILT);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    records(&scripts.script("rush-orders"), 1).await?;

    applied(&core, declares(&["vault"])?).await?;
    in_time("the retry", core.retry_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 2).await?;
    records(&email, 2).await?;
    records(&scripts.script("rush-orders"), 2).await?;
    only_big_orders_is_switched(&scripts);
    ended(core, &scripts).await
}

/// K2: two models change their order, and nothing is in the way. The one that is the first
/// now switches first, and the other one waits for that.
#[tokio::test]
async fn u6_two_models_change_their_order() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let rush = |input: &str| {
        format!(
            "\n  rush-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, \
             inputs: [{input}] }}\nreactions:"
        )
    };
    let core = running_with(
        &scripts,
        &DEFINITION.replace("\nreactions:", &rush("big-orders")),
    )
    .await?;
    let [orders, _, email] = ALL.map(|name| scripts.script(name));
    let after = DEFINITION
        .replace("inputs: [orders]", "inputs: [rush-orders]")
        .replace("\nreactions:", &rush("orders"));
    applied(&core, yaml(&after)?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    only_big_orders_is_switched(&scripts);
    is_switched_once(&scripts.script("rush-orders"));
    ended(core, &scripts).await
}

/// The definition of `big-orders` with this query, and with `disk`.
fn stored(query: &str) -> String {
    stores::stored(query) + stores::STORE
}

fn counted(folder: &std::path::Path, fails: Option<usize>) -> anyhow::Result<Arc<Counted>> {
    Ok(Arc::new(Counted {
        disk: stores::on_disk(folder, true)?,
        fails,
        openings: AtomicUsize::default(),
        counts: Arc::default(),
    }))
}

const COUNT: &str = "MATCH (o:Order) RETURN count(o) AS orders";

/// Rules 36 and 40: the kind of `big-orders` stays, and its new settings need the indexes of
/// a store for the first time. That store opens at the exchange.
#[tokio::test]
async fn u6_an_object_that_needs_an_index_for_the_first_time_is_built_beside() -> anyhow::Result<()>
{
    let folder = tempfile::tempdir()?;
    let store = counted(folder.path(), None)?;
    let scripts = Scripts::new();
    let text = format!("{DEFINITION}{}\n", stores::STORE);
    let core = builder(&scripts, &text).with_state_store("disk", store.clone());
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    assert_eq!(store.openings.load(Ordering::SeqCst), 0);
    let build = model.hold(Hook::Initialize);
    let inputs = "bootstrap: none, inputs: [orders]";
    let needs = format!("{inputs}, stateStore: disk, config: {{ needs: [indexStore] }}");
    let revision = accepted(&core, yaml(&text.replace(inputs, &needs))?).await?;
    entered(&build).await?;
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(store.openings.load(Ordering::SeqCst), 0);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 2).await?;
    records(&email, 2).await?;
    assert_eq!(store.openings.load(Ordering::SeqCst), 1);
    only_big_orders_is_switched(&scripts);
    ended(core, &scripts).await?;
    assert_eq!(store.counts.now.load(Ordering::SeqCst), 0);
    Ok(())
}

/// Rule 40: the store of the old plan closes, with nothing left in it, before the store of the
/// new one opens. Rule 41: an opening that fails then is a failure of the new object, and the
/// second try has the same result as a first one.
#[tokio::test]
async fn u6_the_stores_of_two_plans_are_never_open_together() -> anyhow::Result<()> {
    for fails in [None, Some(2)] {
        let folder = tempfile::tempdir()?;
        let store = counted(folder.path(), fails)?;
        let scripts = Scripts::new();
        let text = stored(COUNT);
        let core = query::builder(&scripts, &text).with_state_store("disk", store.clone());
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        let (orders, email) = (scripts.script("orders"), scripts.script("email"));
        query::push(&orders, Change::insert(query::order("1", 1))).await?;
        records(&email, 1).await?;

        let buffer = text.replace(
            "    bootstrap: none",
            "    ports: { out: { buffer: 2 } }\n    bootstrap: none",
        );
        applied(&core, yaml(&buffer)?).await?;
        // The graph can have started it again already.
        if state(&core, "big-orders").await? == LifecycleState::Failed {
            assert!(fails.is_some());
            in_time("the retry", core.retry_component("big-orders")).await?;
            settle(&core).await?;
        }
        assert_eq!(core.needs_fixing().await?, []);
        assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
        let before = email.records().len();
        query::push(&orders, Change::insert(query::order("2", 1))).await?;
        records(&email, before + 1).await?;
        let last = query::lines(&email).pop();
        assert!(
            last.as_deref()
                .is_some_and(|it| it.ends_with(r#"{"orders":1}"#)),
            "nothing of the old count is left: {last:?}"
        );
        assert_eq!(store.counts.most.load(Ordering::SeqCst), 1);
        assert_eq!(hooks(&email), BUILT);
        in_time("the shutdown", core.shutdown()).await.result?;
        assert_eq!(store.counts.now.load(Ordering::SeqCst), 0);
    }
    Ok(())
}

/// B7: `email` loads again when its sender begins again, with the object that it has.
#[tokio::test]
async fn u6_b7_a_reader_keeps_its_object_when_its_sender_gets_another_transform(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let reads = |text: &str| {
        text.replace(
            "bootstrap: none, inputs: [big-orders]",
            "inputs: [big-orders]",
        )
    };
    let core = counting(&scripts, &reads(DEFINITION)).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    assert_eq!(model.count(Hook::PresentState), 1);
    let inputs = "bootstrap: none, inputs: [orders]";
    let relabel = "{ kind: relabel, config: { labelMappings: { Order: Sale } } }";
    let text = DEFINITION.replace(
        inputs,
        &format!("{inputs}, ports: {{ in: {{ transforms: [{relabel}] }} }}"),
    );
    applied(&core, yaml(&reads(&text))?).await?;
    calls(&model, Hook::PresentState, 2).await?;
    let before = email.records().len();
    push(&orders, 1).await?;
    records(&email, before + 1).await?;
    only_big_orders_is_switched(&scripts);
    assert_eq!(model.count(Hook::PresentState), 2);
    ended(core, &scripts).await
}

/// Rule 43: the newest definition counts. This one has the inputs of the object that works, so
/// nothing of the flow waits any more, and no connection to `returns` is made.
#[tokio::test]
async fn u6_a_newer_definition_with_the_first_inputs_leaves_the_old_object_running(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, &two_sources()).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let waits = reads_both(&two_sources()).replace(
        "inputs: [in, more] }",
        "inputs: [in, more], password: '${secret:vault/key}' }",
    );
    applied(&core, yaml(&waits)?).await?;
    its_update_waits_for(&core, "vault").await?;
    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, yaml(&two_sources())?).await?;
    entered(&build).await?;
    push(&scripts.script("returns"), 1).await?;
    push(&orders, 2).await?;
    records(&email, 1).await?;
    assert_eq!(model.count(Hook::Stop), 0);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&scripts.script("returns"), 3).await?;
    push(&orders, 4).await?;
    records(&email, 2).await?;
    assert_eq!(ids(&email), ["2", "4"]);
    ended(core, &scripts).await
}

/// `big-orders` with the OUT ports `out` and `more`, and `email` reads `port`.
fn two_ports(port: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let config = "config: { outputs: [out, more] }";
    let text = DEFINITION.replace(inputs, &format!("{inputs}, {config}"));
    reads_port(&text, port)
}

fn reads_port(text: &str, port: &str) -> String {
    text.replace(
        "inputs: [big-orders]",
        &format!("inputs: [{{ from: big-orders, port: {port} }}]"),
    )
}

/// K2 and T2: `audit` comes with the port that it reads. The port is there after the exchange,
/// and then the graph makes the connection by itself.
#[tokio::test]
async fn u6_k2_a_new_reader_of_a_new_port_runs_after_the_switch() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let audit = scripts.script("audit");
    let build = model.hold(Hook::Initialize);
    let text = two_ports("out")
        + "  audit: { kind: test.reaction/scripted, bootstrap: none, \
           inputs: [{ from: big-orders, port: more }] }\n";
    let revision = accepted(&core, yaml(&text)?).await?;
    entered(&build).await?;
    calls(&audit, Hook::Initialize, 1).await?;
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);
    assert_eq!(audit.count(Hook::Start), 0);
    assert_eq!(core.needs_fixing().await?, []);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    push(&orders, 2).await?;
    records(&audit, 1).await?;
    records(&email, 2).await?;
    assert_eq!(ids(&audit), ["2"]);
    assert_eq!(hooks(&audit), BUILT);
    only_big_orders_is_switched(&scripts);
    ended(core, &scripts).await
}

/// The one finding names the port `more` of `big-orders`, which `email` reads.
async fn email_waits_for_the_port(core: &DrasiLib) -> anyhow::Result<()> {
    assert_eq!(state(core, "email").await?, LifecycleState::Blocked);
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert!(
        matches!(&cause.problem, Problem::DoesNotFit { producer, port, .. }
            if producer == "big-orders" && port.as_deref() == Some("more")),
        "{cause:?}"
    );
    assert_eq!(cause.holds_back, ["email"]);
    Ok(())
}

/// P7 and T2: `email` finishes its work, stops and is Blocked, with the object that it has.
/// It does not hold the switch of its sender back.
#[tokio::test]
async fn u6_p7_a_reader_of_a_port_that_goes_is_blocked_and_does_not_hold_its_sender_back(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, &two_ports("more")).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    push(&orders, 1).await?;
    records(&email, 1).await?;
    applied(&core, yaml(&reads_port(DEFINITION, "more"))?).await?;
    is_switched_once(&model);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(hooks(&email), [&BUILT[..], &[Hook::Stop]].concat());
    email_waits_for_the_port(&core).await?;
    push(&orders, 2).await?;
    records(&model, 2).await?;
    ended(core, &scripts).await
}

/// P7 and B7: the port is back, and the same object of `email` loads and runs again. `at_once`:
/// the port is back before its sender has lost it.
#[tokio::test]
async fn u6_p7_b7_the_port_is_back_and_its_reader_loads_again() -> anyhow::Result<()> {
    for at_once in [false, true] {
        let scripts = Scripts::new();
        let loads = |text: String| {
            text.replace(
                "kind: test.reaction/scripted, bootstrap: none",
                "kind: test.reaction/scripted",
            )
        };
        let core = running_with(&scripts, &loads(two_ports("more"))).await?;
        let [orders, model, email] = ALL.map(|name| scripts.script(name));
        let first = model.count(Hook::PresentState);
        let gone = yaml(&loads(reads_port(DEFINITION, "more")))?;
        if at_once {
            let build = model.hold(Hook::Initialize);
            accepted(&core, gone).await?;
            entered(&build).await?;
            let revision = accepted(&core, yaml(&loads(two_ports("more")))?).await?;
            build.release();
            settled(&core, revision).await?;
        } else {
            applied(&core, gone).await?;
            email_waits_for_the_port(&core).await?;
            applied(&core, yaml(&loads(two_ports("more")))?).await?;
        }
        assert_eq!(core.needs_fixing().await?, []);
        wait_status(&core, "email", LifecycleState::Running).await;
        calls(&model, Hook::PresentState, first + 1).await?;
        let before = email.records().len();
        push(&orders, 2).await?;
        records(&email, before + 1).await?;
        assert_eq!(email.objects().len(), 1, "at once: {at_once}");
        assert_eq!(email.count(Hook::Start), 2, "at once: {at_once}");
        ended(core, &scripts).await?;
    }
    Ok(())
}

/// A removal waits for no build: `returns` is gone at once. The old object of `big-orders`
/// has finished what `returns` had sent, and the flow holds it from then on (G2, G5): it is
/// Running and takes nothing more. After the switch the new one goes on without `returns`.
#[tokio::test]
async fn u6_a_sender_that_the_same_change_removes_leaves_at_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = counting(&scripts, &reads_both(&two_sources())).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let returns = scripts.script("returns");
    push(&returns, 1).await?;
    push(&orders, 2).await?;
    records(&email, 2).await?;
    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, yaml(DEFINITION)?).await?;
    entered(&build).await?;
    calls(&returns, Hook::Dispose, 1).await?;
    assert_eq!(disposed_with(&returns), [Data::Erase]);
    assert_eq!(core.component("returns").await.ok().map(|it| it.name), None);
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(model.count(Hook::Stop), 0);
    // S1: it goes on only when each of its senders works, and `returns` never does again.
    push(&orders, 5).await?;
    let metrics = core.progress_metrics()?;
    let sender = metrics.iter().find(|it| it.name == "orders");
    let reader = sender.map(|it| &it.outputs[0].readers[0]);
    let held = reader.map(|it| (it.name.as_str(), it.behind, it.activity));
    let waits = drasi_lib::status::Activity::WaitingForSender;
    assert_eq!(held, Some(("big-orders", 1, waits)));
    assert_eq!(counts(&email), [1, 2]);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    // The new object begins with what comes after its start.
    push(&orders, 3).await?;
    in_time("the data", core.idle()).await?;
    assert_eq!(counts(&email), [1, 2, 1]);
    only_big_orders_is_switched(&scripts);

    // The flow has forgotten it, so a component with its name comes as a new one.
    applied(&core, yaml(&reads_both(&two_sources()))?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&returns, 4).await?;
    in_time("the data", core.idle()).await?;
    assert_eq!(counts(&email).len(), 4);
    ended(core, &scripts).await
}

/// G10: the new object starts, and takes its place on its inputs only when each of their
/// components has an object. The old one runs until then, with what it had.
#[tokio::test]
async fn u6_g10_a_new_input_without_an_object_is_waited_for_after_the_switch() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = running(&scripts).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let returns = scripts.script("returns");
    returns.fail_next(Hook::Initialize, Error::permanent("no shop"));
    applied(&core, yaml(&reads_both(&two_sources()))?).await?;
    wait_status(&core, "returns", LifecycleState::CreationFailed).await;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    in_time("the data", core.idle()).await?;
    let info = core.component("big-orders").await?;
    assert_eq!(info.waits_for_the_object_of, ["returns"]);
    only_big_orders_is_switched(&scripts);

    in_time("the retry", core.retry_component("returns")).await?;
    settle(&core).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&returns, 1).await?;
    push(&orders, 2).await?;
    in_time("the data", core.idle()).await?;
    let mut got = ids(&email);
    got.sort_unstable();
    assert_eq!(got, ["1", "2"]);
    let info = core.component("big-orders").await?;
    assert_eq!(info.waits_for_the_object_of, [""; 0]);
    assert_eq!(model.objects().len(), 2);
    ended(core, &scripts).await
}

/// Rules 43 and 59: other inputs and a need that is not met wait together, and the old object
/// works with its old inputs.
#[tokio::test]
async fn u6_other_inputs_wait_for_a_resource_that_is_absent() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, &two_sources()).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let waits = reads_both(&two_sources()).replace(
        "inputs: [in, more] }",
        "inputs: [in, more], password: '${secret:vault/key}' }",
    );
    let told = core.preview(yaml(&waits)?).await?.findings;
    applied(&core, yaml(&waits)?).await?;
    let causes = its_update_waits_for(&core, "vault").await?;
    assert_eq!(told.will_wait, causes);
    push(&scripts.script("returns"), 1).await?;
    push(&orders, 2).await?;
    records(&email, 1).await?;
    assert_eq!(hooks(&model), BUILT);

    applied(&core, declares(&["vault"])?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    push(&scripts.script("returns"), 3).await?;
    records(&email, 2).await?;
    assert_eq!(ids(&email), ["2", "3"]);
    only_big_orders_is_switched(&scripts);
    ended(core, &scripts).await
}

/// P6: a resource of the old object is replaced, so that object goes before the next one is
/// built. (Other inputs or ports in the same change are refused: such an object must keep its
/// data.)
#[tokio::test]
async fn u6_p6_a_resource_that_is_replaced_disposes_first() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let inputs = "bootstrap: none, inputs: [orders]";
    let with = |user: &str| {
        let more = "identity: corp, config: { needs: [identity] }";
        let text = DEFINITION.replace(inputs, &format!("{inputs}, {more}"));
        let kind = "drasi.identity-provider/test";
        let corp = format!("corp: {{ kind: {kind}, config: {{ username: {user} }} }}");
        format!("{text}identityProviders: {{ {corp} }}\n")
    };
    let core = running_with(&scripts, &with("one")).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    applied(&core, yaml(&with("two"))?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    let life = [&BUILT[..], &[Hook::Stop, Hook::Dispose], &BUILT[..]];
    assert_eq!(hooks(&model), life.concat());
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(hooks(&email), BUILT);
    ended(core, &scripts).await
}

// ---------------------------------------------------------------------
// New settings that need what is not there (rules 43, 50 and 59).
// ---------------------------------------------------------------------

const CORP: &str = "identityProviders: { corp: { kind: drasi.identity-provider/test } }";

/// The plugins of a host with an identity provider and two secret stores. A definition says
/// which of them are there.
fn with_providers() -> anyhow::Result<Plugins> {
    let host = host_resources().with_secret("vault", "key", "made-up-1");
    let host = host.with_secret("safe", "key", "made-up-2");
    let kind = "drasi.identity-provider/test";
    let identities = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
    Ok(Plugins::new(Arc::new(host)).providers(identities))
}

/// [`DEFINITION`], where `big-orders` has a secret of `store` and `there` are the
/// secret stores that the definition declares.
fn with_secret_of(store: &str, there: &[&str]) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let config = format!("config: {{ password: '${{secret:{store}/key}}' }}");
    let text = DEFINITION.replace(inputs, &format!("{inputs}, {config}"));
    text + &secret_stores(there)
}

fn secret_stores(there: &[&str]) -> String {
    let entry = |name: &&str| format!("  {name}: {{ kind: drasi.secret-store/application }}\n");
    let entries: String = there.iter().map(entry).collect();
    match there {
        [] => String::new(),
        _ => format!("secretStores:\n{entries}"),
    }
}

fn declares(there: &[&str]) -> anyhow::Result<Request> {
    let text = format!("version: 1\n{}", secret_stores(there));
    Ok(Request::merge(yaml(&text)?))
}

/// The three components run, with what [`with_providers`] gives.
async fn running_with(scripts: &Scripts, text: &str) -> anyhow::Result<DrasiLib> {
    let core = builder(scripts, text).with_plugins(&with_providers()?);
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    for name in ALL {
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
    }
    Ok(core)
}

/// The one thing that needs fixing: the new settings of `big-orders` wait for this secret
/// store, and it goes on.
async fn its_update_waits_for(core: &DrasiLib, store: &str) -> anyhow::Result<Vec<Cause>> {
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    let resource = format!("secret store `{store}`");
    let on = Box::new(Problem::ResourceMissing { resource });
    assert_eq!(cause.component, "big-orders");
    assert_eq!(cause.problem, Problem::UpdateWaits { on });
    assert_eq!((cause.fix, cause.cannot), (Fix::ProvideResource, None));
    assert_eq!(cause.holds_back, [""; 0]);
    let info = core.component("big-orders").await?;
    assert_eq!(info.needs_fixing, causes);
    assert!(info.failure.is_none(), "{:?}", info.failure);
    Ok(causes)
}

/// The password that each object of `big-orders` was built with.
fn passwords(model: &Script) -> Vec<Option<String>> {
    let calls = model.calls().into_iter();
    calls
        .filter_map(|call| match call.with {
            With::Build { settings, .. } => Some(settings.password),
            _ => None,
        })
        .map(|password| password.map(|it| it.reveal().to_owned()))
        .collect()
}

/// The hooks of a switch of one object to another: one stop and one start.
fn is_switched_once(model: &Script) {
    let [old, new] = model.objects()[..] else {
        panic!("two objects: {:?}", model.objects());
    };
    let mut expected = BUILT.map(|hook| (hook, old)).to_vec();
    expected.extend([
        (Hook::Build, new),
        (Hook::Initialize, new),
        (Hook::Stop, old),
        (Hook::Start, new),
        (Hook::Dispose, old),
    ]);
    assert_eq!(model.hooks(), expected);
}

/// Rules 43, 50 and 59 (`canStage` needs `partOk`): nothing takes the old object away while
/// `vault` is absent. When it arrives, the graph builds the new object by itself.
#[tokio::test]
async fn u6_the_old_object_works_until_what_the_new_one_needs_is_there() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, DEFINITION).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    applied(&core, yaml(&with_secret_of("vault", &[]))?).await?;
    for number in 1..=3 {
        push(&orders, number).await?;
        records(&email, number).await?;
    }
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(hooks(&model), BUILT);

    // A change of another component begins nothing.
    let more = "version: 1\nreactions:\n  audit: \
         { kind: test.reaction/scripted, bootstrap: none, inputs: [orders] }";
    applied(&core, Request::merge(yaml(more)?)).await?;
    its_update_waits_for(&core, "vault").await?;
    assert_eq!(hooks(&model), BUILT);

    let build = model.hold(Hook::Initialize);
    let revision = accepted(&core, declares(&["vault"])?).await?;
    entered(&build).await?;
    push(&orders, 4).await?;
    records(&email, 4).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    is_switched_once(&model);
    assert_eq!(passwords(&model), [None, Some("made-up-1".to_owned())]);
    push(&orders, 5).await?;
    records(&email, 5).await?;
    assert_eq!(ids(&email), numbers(1..=5));
    for script in [&orders, &email] {
        assert_eq!(hooks(script), BUILT, "{}", script.component());
    }
    ended(core, &scripts).await
}

/// Resources are built before the components that use them, and the old object works until
/// then.
#[tokio::test]
async fn u6_a_resource_that_the_same_change_adds_is_built_before_the_new_object(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, DEFINITION).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let build = model.hold(Hook::Initialize);
    let change = yaml(&with_secret_of("vault", &["vault"]))?;
    assert_eq!(
        core.preview(change.clone()).await?.findings.will_wait,
        [],
        "nothing is absent"
    );
    let revision = accepted(&core, change).await?;
    entered(&build).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(model.count(Hook::Stop), 0);
    build.release();
    settled(&core, revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    is_switched_once(&model);
    assert_eq!(passwords(&model), [None, Some("made-up-1".to_owned())]);
    ended(core, &scripts).await
}

/// V1 and V2: `will_wait` of a preview and of the answer is what needs fixing after the
/// change. It holds back nothing, there is no failure, and there is nothing to retry.
#[tokio::test]
async fn u6_v1_a_host_reads_what_the_new_settings_wait_for() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, DEFINITION).await?;
    let change = yaml(&with_secret_of("vault", &[]))?;
    let told = core.preview(change.clone()).await?.findings;
    let outcome = in_time("the change", core.apply(change).into_future()).await?;
    settled(&core, outcome.revision).await?;
    let causes = its_update_waits_for(&core, "vault").await?;
    assert_eq!(
        causes[0].to_string(),
        "big-orders: the object for its new settings is not built yet, and it goes on with its \
         earlier settings (secret store `vault` absent)"
    );
    assert_eq!(told.will_wait, causes);
    assert_eq!(told.makes, causes);
    assert_eq!(outcome.findings, told);
    let refused = core.retry_component("big-orders").await;
    let not_needed = matches!(
        refused,
        Err(DrasiError::RequestRefused {
            fix: Fix::NotNeeded,
            ..
        })
    );
    assert!(not_needed, "{refused:?}");

    let there = core.apply(declares(&["vault"])?).await?;
    assert_eq!(there.findings.will_wait, []);
    assert_eq!(there.findings.clears, causes);
    settled(&core, there.revision).await?;
    assert_eq!(core.needs_fixing().await?, []);
    ended(core, &scripts).await
}

/// Not only a resource can be absent: here no entry gives the identity that the new settings
/// need. The update of a newer definition replaces the one that waits.
#[tokio::test]
async fn u6_a_newer_definition_replaces_the_update_that_waits() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let needs = big_orders_with(2).replace("keptSetting: 2", "needs: [identity]");
    let named = needs.replace("inputs: [orders]", "inputs: [orders], identity: corp");
    let core = running_with(&scripts, &(named + CORP)).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let told = core.apply(yaml(&(needs + CORP))?).await?;
    settled(&core, told.revision).await?;
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    let Problem::UpdateWaits { on } = &cause.problem else {
        panic!("a wait: {cause:?}");
    };
    assert!(
        matches!(&**on, Problem::NeedNotMet { key, .. } if key == "identity"),
        "{on:?}"
    );
    assert_eq!(told.findings.will_wait, causes);
    assert_eq!(hooks(&model), BUILT);

    // One that waits for something else, and then one that waits for nothing.
    let with_needs = |text: String| {
        let text = text.replace("config: {", "identity: corp, config: { needs: [identity],");
        yaml(&(text + CORP))
    };
    let waits = with_needs(with_secret_of("safe", &[]))?;
    applied(&core, waits).await?;
    its_update_waits_for(&core, "safe").await?;
    assert_eq!(hooks(&model), BUILT);
    applied(&core, with_needs(big_orders_with(3))?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    is_switched_once(&model);
    applied(&core, declares(&["safe"])?).await?;
    is_switched_once(&model);
    push(&orders, 1).await?;
    records(&email, 1).await?;
    ended(core, &scripts).await
}

/// `canStart`: a component that a person stops and starts during the wait starts with the
/// object that it has.
#[tokio::test]
async fn u6_a_start_during_the_wait_starts_the_old_object() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, DEFINITION).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    applied(&core, yaml(&with_secret_of("vault", &[]))?).await?;
    in_time("the stop", core.stop_component("big-orders")).await?;
    settle(&core).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    its_update_waits_for(&core, "vault").await?;
    in_time("the start", core.start_component("big-orders")).await?;
    settle(&core).await?;
    its_update_waits_for(&core, "vault").await?;
    push(&orders, 1).await?;
    records(&email, 1).await?;
    assert_eq!(model.objects().len(), 1);

    // One that is stopped gets its new object too, and stays stopped.
    in_time("the stop", core.stop_component("big-orders")).await?;
    applied(&core, declares(&["vault"])?).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Stopped);
    assert_eq!(model.objects().len(), 2);
    assert_eq!(model.count(Hook::Start), 2);
    in_time("the start", core.start_component("big-orders")).await?;
    push(&orders, 2).await?;
    records(&email, 2).await?;
    ended(core, &scripts).await
}

/// P6: a resource of the old object leaves, so that object goes before the resource is
/// released, also when the new settings wait. `at_once`: one change does both. Otherwise the
/// resource leaves while the update waits, and the accepted settings do not name it.
async fn the_old_object_goes_with_its_resource(at_once: bool) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = running_with(&scripts, &with_secret_of("vault", &["vault"])).await?;
    let model = scripts.script("big-orders");
    if !at_once {
        applied(&core, yaml(&with_secret_of("safe", &["vault"]))?).await?;
        its_update_waits_for(&core, "safe").await?;
        assert_eq!(hooks(&model), BUILT);
    }
    let without = yaml(&with_secret_of("safe", &[]))?;
    let told = in_time("the change", core.apply(without).into_future()).await?;
    settled(&core, told.revision).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Pending);
    let ends = [Hook::Stop, Hook::Dispose];
    assert_eq!(hooks(&model), [&BUILT[..], &ends].concat());
    let causes = core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    let resource = "secret store `safe`".to_owned();
    assert_eq!(cause.problem, Problem::ResourceMissing { resource });
    assert_eq!(cause.holds_back, ["big-orders"]);
    assert_eq!(told.findings.will_wait, causes);

    applied(&core, declares(&["safe"])?).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(
        hooks(&model),
        [&BUILT[..], &ends, &BUILT[..]].concat(),
        "at once: {at_once}"
    );
    let secrets = ["made-up-1", "made-up-2"].map(|it| Some(it.to_owned()));
    assert_eq!(passwords(&model), secrets);
    ended(core, &scripts).await
}

#[tokio::test]
async fn u6_p6_a_resource_of_the_old_object_that_leaves_wins_over_the_wait() -> anyhow::Result<()> {
    the_old_object_goes_with_its_resource(true).await
}

#[tokio::test]
async fn u6_p6_a_resource_of_the_old_object_that_leaves_during_the_wait_takes_it_away(
) -> anyhow::Result<()> {
    the_old_object_goes_with_its_resource(false).await
}

/// A resource that only the staged object has takes that one away, and the old object goes
/// on until the resource is there again.
#[tokio::test]
async fn u6_a_resource_of_the_staged_object_that_leaves_takes_only_that_one() -> anyhow::Result<()>
{
    let scripts = Scripts::new();
    let core = running_with(&scripts, DEFINITION).await?;
    let [orders, model, email] = ALL.map(|name| scripts.script(name));
    let build = model.hold(Hook::Initialize);
    accepted(&core, yaml(&with_secret_of("vault", &["vault"]))?).await?;
    entered(&build).await?;
    let without = core.apply(yaml(&with_secret_of("vault", &[]))?).await?;
    settled(&core, without.revision).await?;
    its_update_waits_for(&core, "vault").await?;
    assert_eq!(
        (model.count(Hook::Stop), model.count(Hook::Dispose)),
        (0, 1)
    );
    push(&orders, 1).await?;
    records(&email, 1).await?;
    build.release();
    applied(&core, declares(&["vault"])?).await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(model.objects().len(), 3);
    assert_eq!((model.count(Hook::Stop), model.count(Hook::Start)), (1, 2));
    push(&orders, 2).await?;
    records(&email, 2).await?;
    ended(core, &scripts).await
}

/// A store in memory is a part of the graph and no resource. A component that names another
/// store, which is absent, goes on with it. When the store of that name leaves, the object
/// goes, as with every other store (P6).
#[tokio::test]
async fn u6_p6_a_store_in_memory_is_kept_until_the_entry_of_it_leaves() -> anyhow::Result<()> {
    let stored_in = |store: &str, there: &str| {
        let inputs = "bootstrap: none, inputs: [orders]";
        let store = format!("{inputs}, stateStore: {store}, config: {{ needs: [indexStore] }}");
        yaml(&(DEFINITION.replace(inputs, &store) + there))
    };
    let memory = "stateStores: { quick: { kind: drasi.state-store/memory } }";
    for leaves in [false, true] {
        let scripts = Scripts::new();
        let core = running_with(&scripts, DEFINITION).await?;
        applied(&core, stored_in("quick", memory)?).await?;
        assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
        let before = hooks(&scripts.script("big-orders"));
        let change = match leaves {
            true => stored_in("quick", "")?,
            false => stored_in("disk", memory)?,
        };
        let told = in_time("the change", core.apply(change).into_future()).await?;
        settled(&core, told.revision).await?;
        let causes = core.needs_fixing().await?;
        assert_eq!(told.findings.will_wait, causes);
        let [cause] = &causes[..] else {
            panic!("one cause: {causes:?}");
        };
        let waits = matches!(cause.problem, Problem::UpdateWaits { .. });
        assert_eq!(waits, !leaves, "{cause:?}");
        let expected = match leaves {
            true => LifecycleState::Pending,
            false => LifecycleState::Running,
        };
        assert_eq!(state(&core, "big-orders").await?, expected);
        let after = hooks(&scripts.script("big-orders"));
        assert_eq!(after.len(), before.len() + if leaves { 2 } else { 0 });
        ended(core, &scripts).await?;
    }
    Ok(())
}
