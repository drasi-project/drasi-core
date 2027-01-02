// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A hook that does not end holds nothing but its own component, and what a caller gives up
//! is not lost: through the public API of DrasiLib, on one thread and on two.

#![cfg(test)]

use crate::support::HostAccess as _;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use drasi_contracts::contract::{prelude::*, Data};
use drasi_lib::graph::{GraphError, LifecycleState};
use drasi_lib::{DrasiError, DrasiLib};
use drasi_scripted_components::{Hook, Scripts};

use crate::support::scripted_instance::{
    builder, disposed_with, entered, hooks, in_time, settle, started, starts_without, state,
    STARTED,
};
use crate::support::{declared_id, wait_status};

macro_rules! both_flavors {
    ($(#[$ignored:meta])? $name:ident, $scenario:ident) => {
        mod $name {
            #[tokio::test(flavor = "current_thread")]
            $(#[$ignored])?
            async fn current_thread() -> anyhow::Result<()> {
                super::in_time("the test", super::$scenario()).await
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            $(#[$ignored])?
            async fn multi_thread() -> anyhow::Result<()> {
                super::in_time("the test", super::$scenario()).await
            }
        }
    };
}

/// Two sources that nothing reads, which are started by a request only.
const DISJOINT: &str = "
version: 1
sources:
  held: { kind: test.source/scripted, autoStart: false }
  healthy: { kind: test.source/scripted, autoStart: false }
";

async fn independent_start_and_stop() -> anyhow::Result<()> {
    for starting in [true, false] {
        let scripts = Scripts::new();
        let core = started(&scripts, DISJOINT).await?;
        let (held, healthy) = (scripts.script("held"), scripts.script("healthy"));
        let gate = held.hold(if starting { Hook::Start } else { Hook::Stop });
        if !starting {
            core.start_component("held").await?;
        }
        let request = async {
            match starting {
                true => core.start_component("held").await.map(drop),
                false => core.stop_component("held").await,
            }
        };
        let others = async {
            entered(&gate).await?;
            for _ in 0..3 {
                let limit = Duration::from_millis(500);
                tokio::time::timeout(limit, core.start_component("healthy"))
                    .await
                    .expect("unrelated start was blocked")?;
                tokio::time::timeout(limit, core.stop_component("healthy"))
                    .await
                    .expect("unrelated stop was blocked")?;
            }
            assert_eq!(healthy.count(Hook::Start), 3);
            assert_eq!(healthy.count(Hook::Stop), 3);
            let waits = if starting {
                LifecycleState::Starting
            } else {
                LifecycleState::Stopping
            };
            assert_eq!(state(&core, "held").await?, waits);
            gate.release();
            anyhow::Ok(())
        };
        let (held_result, others) = tokio::join!(request, others);
        others?;
        held_result?;
        // The call that waited is the one that ended.
        let hook = if starting { Hook::Start } else { Hook::Stop };
        assert_eq!(held.count(hook), 1);
        assert!(held
            .calls()
            .iter()
            .any(|call| call.hook == hook && call.succeeded));
        if starting {
            core.stop_component("held").await?;
        }
        core.shutdown().await.result?;
    }
    Ok(())
}

both_flavors!(disjoint_pending_start_and_stop, independent_start_and_stop);

/// The program gives up its call of `shutdown` while the `stop` of `orders` waits. The next
/// call joins that `stop`, and calls no second one.
async fn dropped_cleanup_keeps_the_actual_stop_task() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let orders = scripts.script("orders");
    let one = "version: 1\nsources: { orders: { kind: test.source/scripted } }";
    let core = started(&scripts, one).await?;
    wait_status(&core, "orders", LifecycleState::Running).await;
    let gate = orders.hold(Hook::Stop);
    tokio::select! {
        outcome = core.shutdown() => panic!("the shutdown ended before the gate: {outcome:?}"),
        reached = entered(&gate) => reached?,
    }
    assert_eq!(orders.count(Hook::Stop), 1);
    assert!(core.start().await.is_err(), "a start during the shutdown");
    gate.release();
    core.shutdown().await.result?;
    let expected = [&STARTED[..], &[Hook::Stop, Hook::Dispose]].concat();
    assert_eq!(
        hooks(&orders),
        expected,
        "the next call must join the old stop, not call it again"
    );
    assert!(orders
        .calls()
        .iter()
        .all(|call| call.hook == Hook::Run || call.succeeded));
    Ok(())
}

both_flavors!(
    cancelled_cleanup_retains_join_and_instance,
    dropped_cleanup_keeps_the_actual_stop_task
);

async fn slow_cleanup_does_not_starve_independent_owners() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let (held, healthy) = (scripts.script("held"), scripts.script("healthy"));
    let limited = DISJOINT.replace(
        "version: 1\n",
        "version: 1\ninstance: {cleanupTimeoutMs: 400}\n",
    );
    let core = builder(&scripts, &limited).build().await?;
    core.start().await?;
    for name in ["held", "healthy"] {
        core.start_component(name).await?;
    }
    let held_id = declared_id(&core, "held")?;
    let gate = held.hold(Hook::Stop);
    let look = async {
        entered(&gate).await?;
        tokio::time::timeout(Duration::from_millis(200), async {
            while healthy.count(Hook::Stop) != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("independent cleanup waited behind a slow owner");
        anyhow::Ok(())
    };
    let (ended, look) = tokio::join!(core.shutdown(), look);
    look?;
    let Err(DrasiError::Internal(error)) = ended.result else {
        anyhow::bail!("the stop of `held` did not end");
    };
    let late = error.chain().find_map(|cause| match cause.downcast_ref() {
        Some(GraphError::StopTimeout { component }) => Some(component.clone()),
        _ => None,
    });
    assert_eq!(late, Some(held_id), "{error:#}");
    let stop = held
        .calls()
        .into_iter()
        .find(|call| call.hook == Hook::Stop);
    assert!(stop.is_some_and(|call| !call.succeeded));
    gate.release();
    // The `stop` ends now, and this shutdown finishes the clean-up.
    core.shutdown().await.result?;
    assert_eq!(healthy.count(Hook::Stop), 1);
    assert_eq!(healthy.count(Hook::Dispose), 1);
    assert_eq!(hooks(&held).last(), Some(&Hook::Dispose));
    Ok(())
}

both_flavors!(
    independent_cleanup_gets_its_budget,
    slow_cleanup_does_not_starve_independent_owners
);

/// A source that panics when it is dropped, and in its first hook unless it `initializes`.
struct Fragile {
    initializes: bool,
}

#[derive(Settings)]
struct FragileSettings {
    #[setting(default = false)]
    initializes: bool,
}

/// How many were dropped.
static DROPPED: AtomicUsize = AtomicUsize::new(0);

impl Drop for Fragile {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, Ordering::SeqCst);
        panic!("destructor panic");
    }
}

impl Component for Fragile {
    type Settings = FragileSettings;
    const KIND: &'static str = "test.source/fragile";
    fn ports(_: &FragileSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }
    fn build(settings: FragileSettings, _: &Build) -> Result<Self> {
        Ok(Self {
            initializes: settings.initializes,
        })
    }
    async fn initialize(&mut self) -> Result<()> {
        assert!(self.initializes, "synchronous panic");
        Ok(())
    }
    fn into_object(self) -> drasi_contracts::contract::ComponentObject {
        drasi_contracts::contract::ComponentObject::Source(Box::new(self))
    }
}

impl Source for Fragile {
    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    }
}

/// `bad` panics in its first hook, and `healthy` starts, stops and starts.
async fn the_others_run(scripts: &Scripts, bad: &str) -> anyhow::Result<DrasiLib> {
    let both = format!(
        "
version: 1
sources:
  bad: {{ kind: {bad} }}
  healthy: {{ kind: test.source/scripted }}
"
    );
    let core = builder(scripts, &both)
        .with_component::<Fragile>()
        .build()
        .await?;
    starts_without(&core, &["bad"]).await;
    wait_status(&core, "healthy", LifecycleState::Running).await;
    wait_status(&core, "bad", LifecycleState::CreationFailed).await;
    let failure = core.component("bad").await?.failure.expect("a failure");
    assert!(failure.cause.contains("panic"), "{failure:?}");
    core.stop_component("healthy").await?;
    core.start_component("healthy").await?;
    assert_eq!(scripts.script("healthy").objects().len(), 1);
    Ok(core)
}

/// It has nothing to stop, and it is disposed.
async fn a_panic_stays_in_its_component() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let bad = scripts.script("bad");
    bad.panic_next(Hook::Initialize);
    let core = the_others_run(&scripts, "test.source/scripted").await?;
    core.shutdown().await.result?;
    assert_eq!(hooks(&bad), [Hook::Build, Hook::Initialize, Hook::Dispose]);
    let healthy = scripts.script("healthy");
    assert_eq!(disposed_with(&healthy), [Data::Keep]);
    Ok(())
}

both_flavors!(
    a_callback_that_panics_stays_in_its_component,
    a_panic_stays_in_its_component
);

/// The object panics again when it is dropped, and the program sees no panic.
async fn synchronous_callbacks_and_retirement_are_contained() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = the_others_run(&scripts, Fragile::KIND).await?;
    core.shutdown().await.result?;
    assert!(DROPPED.load(Ordering::SeqCst) > 0, "the object is dropped");
    Ok(())
}

both_flavors!(
    synchronous_callback_and_destructor_faults,
    synchronous_callbacks_and_retirement_are_contained
);

/// T3: a removal is never refused.
async fn a_component_that_panicked_is_removed() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    scripts.script("bad").panic_next(Hook::Initialize);
    let core = the_others_run(&scripts, "test.source/scripted").await?;
    core.remove_component("bad").await?;
    settle(&core).await?;
    assert!(
        matches!(
            core.component("bad").await,
            Err(DrasiError::NotFound { .. })
        ),
        "a panic must not keep the component in the graph"
    );
    // No program has ever built it, so there is nothing to erase that another object is built for.
    assert_eq!(scripts.script("bad").objects().len(), 1);
    assert_eq!(state(&core, "healthy").await?, LifecycleState::Running);
    core.shutdown().await.result?;
    Ok(())
}

both_flavors!(
    a_removal_after_a_panic,
    a_component_that_panicked_is_removed
);

/// `bad` runs and is removed, and its destructor panics.
async fn removed_with_a_bad_destructor() -> anyhow::Result<DrasiLib> {
    let both = format!(
        "
version: 1
sources:
  bad: {{ kind: {}, config: {{ initializes: true }} }}
  healthy: {{ kind: test.source/scripted }}
",
        Fragile::KIND
    );
    let core = builder(&Scripts::new(), &both)
        .with_component::<Fragile>()
        .build()
        .await?;
    core.start().await?;
    wait_status(&core, "bad", LifecycleState::Running).await;
    let before = DROPPED.load(Ordering::SeqCst);
    core.remove_component("bad").await?;
    settle(&core).await?;
    assert!(DROPPED.load(Ordering::SeqCst) > before, "it is dropped");
    Ok(core)
}

/// The panic comes after the removal is accepted, and does not undo it.
async fn a_destructor_panic_does_not_undo_a_removal() -> anyhow::Result<()> {
    let core = removed_with_a_bad_destructor().await?;
    let gone = core.component("bad").await;
    assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
    let accepted = core.configuration()?;
    assert_eq!(accepted.revision, 2);
    assert_eq!(accepted.desired.topology.components.len(), 1);
    let status = core.reconcile().await?;
    assert!(status.applied && status.converged(), "{status:?}");
    core.stop_component("healthy").await?;
    core.start_component("healthy").await?;
    core.shutdown().await.result?;
    Ok(())
}

both_flavors!(
    a_removal_with_a_destructor_that_panics,
    a_destructor_panic_does_not_undo_a_removal
);

/// The removal ended with a failure, and the program can see it in one of the places where
/// it sees the end of a change.
async fn the_failure_of_a_destructor_is_told() -> anyhow::Result<()> {
    let core = removed_with_a_bad_destructor().await?;
    let settled = core.settled(core.configuration()?.revision).await?;
    let status = core.reconcile().await?;
    let observed = core.graph_control()?.observed();
    let seen = format!("{settled:?} {status:?} {observed:?}");
    core.shutdown().await.result?;
    assert!(seen.contains("destructor panic"), "{seen}");
    Ok(())
}

both_flavors!(
    a_destructor_failure_in_a_removal_is_told,
    the_failure_of_a_destructor_is_told
);
