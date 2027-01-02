// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host stops the instance while a change is carried out, or while a start builds a component
//! again. Both go on, and the configuration has no error. Only the starts of components are held
//! back, and they come with the next start of the instance (rules 3 and 13 of
//! `lib/spec/rules/drasilib-as-a-unit.md`, `start` and `stop` of `lib/spec/drasilib_unit.qnt`).

use std::{future::IntoFuture as _, time::Duration};

use drasi_contracts::contract::{Data, Error};
use drasi_lib::{graph::LifecycleState, status::ChangeEnd, DrasiLib};
use drasi_scripted_components::{Gate, Hook, Scripts, With};

use crate::support::scripted_instance::{
    builder, disposed_with, entered, in_time, settle, started, starts_without, state, yaml,
    DEFINITION,
};

/// Each task has done what it can when this returns, because the clock goes on only then.
async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The host stops the instance while a hook waits at this gate.
async fn stops_meanwhile(core: &DrasiLib, gate: &Gate) -> anyhow::Result<()> {
    entered(gate).await?;
    let goes_on = async {
        a_moment().await;
        gate.release();
    };
    let (stopped, ()) = tokio::join!(in_time("the stop", core.stop()), goes_on);
    Ok(stopped?)
}

/// The change was carried out, and nothing of it needs fixing.
async fn is_applied(core: &DrasiLib, revision: u64) -> anyhow::Result<()> {
    let settled = in_time("the change", core.settled(revision)).await?;
    assert_eq!(settled.ended, ChangeEnd::Applied);
    assert_eq!(settled.needs_fixing, []);
    let status = core.status().await?;
    assert_eq!(status.applied_revision, Some(revision));
    assert_eq!((status.error, status.running), (None, false));
    Ok(())
}

/// The next start starts each of these, and there is no other component.
async fn starts(core: &DrasiLib, names: &[&str]) -> anyhow::Result<()> {
    in_time("the next start", core.start()).await?;
    settle(core).await?;
    for name in names {
        assert_eq!(state(core, name).await?, LifecycleState::Running, "{name}");
    }
    let all = core.components(Default::default()).await?;
    assert_eq!(all.len(), names.len());
    Ok(())
}

/// [`DEFINITION`], where `big-orders` has this in its entry.
fn with_model(entry: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    DEFINITION.replace(inputs, &format!("{inputs}, {entry}"))
}

#[tokio::test(start_paused = true)]
async fn u1_a_component_that_is_removed_leaves_when_the_instance_stops() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let email = scripts.script("email");
    let stops = email.hold(Hook::Stop);
    let change = core.remove_component("email").into_future();
    let revision = in_time("the request", change).await?.revision;
    stops_meanwhile(&core, &stops).await?;
    is_applied(&core, revision).await?;
    assert_eq!(disposed_with(&email), [Data::Erase]);
    starts(&core, &["orders", "big-orders"]).await
}

/// `big-orders` takes one of the settings while it works, and needs a new object for the other.
#[tokio::test(start_paused = true)]
async fn u1_a_component_has_its_new_setting_when_the_instance_stops() -> anyhow::Result<()> {
    let ways = [
        ("config: { liveSetting: 2 }", Hook::SettingsChanged),
        ("config: { setting: 2 }", Hook::Initialize),
    ];
    for (entry, hook) in ways {
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let model = scripts.script("big-orders");
        let gets_it = model.hold(hook);
        let change = core.apply(yaml(&with_model(entry))?).into_future();
        let revision = in_time("the request", change).await?.revision;
        stops_meanwhile(&core, &gets_it).await?;
        is_applied(&core, revision).await?;
        let calls = model.calls().into_iter();
        let settings = calls.filter_map(|call| match call.with {
            With::Build { settings, .. } | With::Settings(settings) => Some(settings),
            _ => None,
        });
        let last = settings.last().expect("it has settings");
        assert_eq!(
            last.setting.or(last.live_setting),
            Some(2.into()),
            "{entry}"
        );
        starts(&core, &["orders", "big-orders", "email"]).await?;
    }
    Ok(())
}

/// `email` could not be built. A start of the instance builds it again, or a person asks for it,
/// and the stop comes before it is built.
#[tokio::test(start_paused = true)]
async fn u1_a_component_is_built_again_when_the_instance_stops() -> anyhow::Result<()> {
    for a_person_asks in [false, true] {
        let scripts = Scripts::new();
        let email = scripts.script("email");
        email.fail_next(Hook::Initialize, Error::retryable("no mail server"));
        let tries_once = format!("{DEFINITION}instance: {{ retryLimit: 0 }}\n");
        let core = builder(&scripts, &tries_once).build().await?;
        if a_person_asks {
            email.fail_next(Hook::Initialize, Error::retryable("no mail server"));
            starts_without(&core, &["email"]).await;
        }
        settle(&core).await?;
        let now = state(&core, "email").await?;
        assert_eq!(now, LifecycleState::CreationFailed);

        let is_built = email.hold(Hook::Initialize);
        let asks = async {
            match a_person_asks {
                true => in_time("the retry", core.retry_component("email")).await,
                false => in_time("the start", core.start()).await,
            }
        };
        let (asked, stopped) = tokio::join!(asks, stops_meanwhile(&core, &is_built));
        stopped?;
        // The stop has ended the start, and not the retry.
        assert_eq!(asked.is_ok(), a_person_asks, "{asked:?}");
        is_applied(&core, 1).await?;
        assert_eq!(state(&core, "email").await?, LifecycleState::Stopped);
        starts(&core, &["orders", "big-orders", "email"]).await?;
    }
    Ok(())
}
