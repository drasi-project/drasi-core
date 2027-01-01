// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! An all-or-nothing change is open while the removal of an earlier change waits for its
//! clean-up (P5, P10 and U5), and a start meets such a removal (P9 and P12).
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`.

use std::{
    future::IntoFuture as _,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::{
        DesiredTopology, LifecycleState, ResourceCleanup, ResourceEntry, ResourceHandle,
        ResourceId, ResourceSpecification,
    },
    management::{ManagementResourceResolver, Request},
    status::{ChangeEnd, ChangeStatus, Fix, PutBackReason, Started},
    DrasiError, DrasiLib,
};
use drasi_scripted_components::{Hook, Script, Scripts, With};
use tokio::task::JoinHandle;

use super::{
    answers::{
        a_moment, cannot_leave_yet, ends, is_a_clean_up_of, removes_orders, says_that_it_waits,
        starts, waits_for_orders, with, StopsLater,
    },
    stores,
};
use crate::support::{
    query::Plugins,
    scripted_instance::{
        builder, called, disposed_with, entered, hooks, in_time, push, settle, started, state,
        stopped_with, yaml, DEFINITION,
    },
    wait_status, HostAccess as _,
};

pub(super) const HOUR: Duration = Duration::from_secs(3600);

/// A second reader of `big-orders`.
pub(super) const AUDIT: &str =
    "  audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }\n";

/// The identity provider of a component that needs one.
const CORP: &str = "identityProviders: { corp: { kind: drasi.identity-provider/test } }\n";

/// [`DEFINITION`] with this setting of `email`, which needs a new object.
pub(super) fn with_email(setting: usize) -> String {
    let inputs = "bootstrap: none, inputs: [big-orders]";
    let setting = format!("{inputs}, config: {{ keptSetting: {setting} }}");
    DEFINITION.replacen(inputs, &setting, 1)
}

/// `definition` with this setting of `big-orders`, which needs a new object.
pub(super) fn with_model(setting: usize, definition: &str) -> String {
    let inputs = "inputs: [orders]";
    let setting = format!("{inputs}, config: {{ keptSetting: {setting} }}");
    definition.replacen(inputs, &setting, 1)
}

/// The same without `orders`, which `big-orders` names still.
pub(super) fn without_orders(definition: &str) -> anyhow::Result<GraphDefinition> {
    let mut definition = yaml(definition)?;
    definition.sources.clear();
    Ok(definition)
}

/// The setting of each object that was built.
pub(super) fn built_with(script: &Script) -> Vec<Option<i64>> {
    let calls = script.calls().into_iter();
    let settings = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => Some(settings.kept_setting.and_then(|it| it.as_i64())),
        _ => None,
    });
    settings.collect()
}

/// The graph tries again to remove `orders`, and fails again or not. One such try calls the
/// `stop` for what has failed, and once more for the removal.
pub(super) async fn tries_again(orders: &Script, fails: bool) -> anyhow::Result<()> {
    let calls = orders.count(Hook::Stop);
    if fails {
        for _ in 0..2 {
            orders.fail_next(Hook::Stop, Error::retryable("busy still"));
        }
    }
    called(orders, Hook::Stop, calls + if fails { 2 } else { 1 }).await?;
    a_moment().await;
    Ok(())
}

pub(super) fn is_put_back_for(ended: &ChangeEnd, name: &str) -> bool {
    matches!(ended, ChangeEnd::PutBack { reason: PutBackReason::Failed { component, .. }, .. }
        if component == name)
}

/// The change is withdrawn, or applied. Then `gate` lets its object be built.
pub(super) async fn comes_to_its_end(
    core: &DrasiLib,
    revision: u64,
    is_withdrawn: bool,
    gate: &drasi_scripted_components::Gate,
) -> anyhow::Result<()> {
    if is_withdrawn {
        in_time("the withdrawal", core.withdraw(revision)).await?;
    }
    gate.release();
    let ended = in_time("the change", core.settled(revision)).await?.ended;
    let says = match &ended {
        ChangeEnd::PutBack {
            reason: PutBackReason::Withdrawn,
            ..
        } => is_withdrawn,
        ended => *ended == ChangeEnd::Applied && !is_withdrawn,
    };
    assert!(says, "{is_withdrawn}: {ended:?}");
    settle(core).await?;
    Ok(())
}

/// A try of the graph comes while the change builds its object. Each removal of an accepted
/// change erases the data then, and the next change is carried out.
#[tokio::test(start_paused = true)]
async fn p10_a_removal_erases_the_data_when_it_is_tried_during_an_open_change() -> anyhow::Result<()>
{
    for is_withdrawn in [false, true] {
        for fails in [true, false] {
            for removes_audit in [false, true] {
                let what = format!("{is_withdrawn} {fails} {removes_audit}");
                let scripts = Scripts::new();
                let core = started(&scripts, &(DEFINITION.to_owned() + AUDIT)).await?;
                let [orders, email, audit] =
                    ["orders", "email", "audit"].map(|name| scripts.script(name));
                cannot_leave_yet(&core, &orders, StopsLater::ItIsBusy).await?;
                let builds = email.hold(Hook::Initialize);
                let mut next = with_email(2);
                if !removes_audit {
                    next.push_str(AUDIT);
                }
                let change = core.apply(without_orders(&next)?).all_or_nothing(HOUR);
                let revision = in_time("the change", change.into_future()).await?.revision;
                entered(&builds).await?;
                tries_again(&orders, fails).await?;
                comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
                assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
                let erases: &[Data] = match removes_audit && !is_withdrawn {
                    true => &[Data::Erase],
                    false => &[],
                };
                assert_eq!(disposed_with(&audit), erases, "{what}");
                let later = without_orders(&with_email(3))?;
                in_time("the change", core.apply(later).into_future()).await?;
                settle(&core).await?;
                assert_eq!(built_with(&email).last(), Some(&Some(3)), "{what}");
                assert_eq!(core.status().await?.error, None, "{what}");
                waits_for_orders(&core, &what).await?;
                ends(&core).await?;
            }
        }
    }
    Ok(())
}

/// What the open change makes of the setting 2, which an earlier change gives.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Makes {
    Three,
    /// It takes the setting back, and gives one to `big-orders`.
    Nothing,
    /// The earlier change also adds the component that gets it.
    ThreeOfAnAddition,
}

/// One change removes `orders` and gives `email` the setting 2, which waits with the removal.
/// Then an all-or-nothing change gives it another one: 2 comes only when that is withdrawn.
#[tokio::test(start_paused = true)]
async fn u5_an_earlier_setting_does_not_come_in_the_place_of_the_one_of_the_open_change(
) -> anyhow::Result<()> {
    for makes in [Makes::Three, Makes::Nothing, Makes::ThreeOfAnAddition] {
        for is_withdrawn in [false, true] {
            for fails in [true, false] {
                let what = format!("{makes:?} {is_withdrawn} {fails}");
                let of = |setting: usize| {
                    let its = format!("config: {{ needs: [identity], keptSetting: {setting} }}");
                    let audit =
                        AUDIT.replacen("none,", &format!("none, identity: corp, {its},"), 1);
                    match makes {
                        Makes::ThreeOfAnAddition => DEFINITION.to_owned() + &audit + CORP,
                        _ => with_email(setting),
                    }
                };
                let scripts = Scripts::new();
                let core = builder(&scripts, DEFINITION);
                let core = core
                    .with_plugins(&stores::with_identities()?)
                    .build()
                    .await?;
                core.start().await?;
                settle(&core).await?;
                let [orders, model, email, audit] =
                    ["orders", "big-orders", "email", "audit"].map(|name| scripts.script(name));
                orders.fail_next(Hook::Stop, Error::retryable("busy"));
                let earlier = core.apply(without_orders(&of(2))?);
                in_time("the change", earlier.into_future()).await?;
                called(&orders, Hook::Stop, 1).await?;
                a_moment().await;
                let (changed, builds, next) = match makes {
                    Makes::Three => (&email, email.hold(Hook::Initialize), of(3)),
                    Makes::Nothing => (
                        &email,
                        model.hold(Hook::Initialize),
                        with_model(4, DEFINITION),
                    ),
                    Makes::ThreeOfAnAddition => (&audit, audit.hold(Hook::Initialize), of(3)),
                };
                let change = core.apply(without_orders(&next)?).all_or_nothing(HOUR);
                let revision = in_time("the change", change.into_future()).await?.revision;
                entered(&builds).await?;
                tries_again(&orders, fails).await?;
                assert!(!built_with(changed).contains(&Some(2)), "{what}");
                comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
                let built = built_with(changed);
                let last = match (is_withdrawn, makes) {
                    (true, _) => Some(2),
                    (false, Makes::Nothing) => None,
                    (false, _) => Some(3),
                };
                assert_eq!(built.last(), Some(&last), "{what}: {built:?}");
                assert_eq!(built.contains(&Some(2)), is_withdrawn, "{what}: {built:?}");
                let (starts, stops) = (changed.count(Hook::Start), changed.count(Hook::Stop));
                assert_eq!(starts, stops + 1, "{what}: {:?}", hooks(changed));
                assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
                waits_for_orders(&core, &what).await?;
                ends(&core).await?;
            }
        }
    }
    Ok(())
}

/// The same, and the open change leaves the setting 2 as it is.
#[tokio::test(start_paused = true)]
async fn u5_an_earlier_setting_comes_also_when_the_open_change_leaves_it() -> anyhow::Result<()> {
    for is_withdrawn in [false, true] {
        for fails in [true, false] {
            let what = format!("{is_withdrawn} {fails}");
            let scripts = Scripts::new();
            let core = started(&scripts, DEFINITION).await?;
            let [orders, model, email] =
                ["orders", "big-orders", "email"].map(|name| scripts.script(name));
            orders.fail_next(Hook::Stop, Error::retryable("busy"));
            let earlier = core.apply(without_orders(&with_email(2))?);
            in_time("the change", earlier.into_future()).await?;
            called(&orders, Hook::Stop, 1).await?;
            a_moment().await;
            let builds = model.hold(Hook::Initialize);
            let both = without_orders(&with_model(4, &with_email(2)))?;
            let change = core.apply(both).all_or_nothing(HOUR);
            let revision = in_time("the change", change.into_future()).await?.revision;
            entered(&builds).await?;
            tries_again(&orders, fails).await?;
            comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
            // It comes once, with the change that gave it.
            assert_eq!(built_with(&email), [None, Some(2)], "{what}");
            assert_eq!(state(&core, "email").await?, LifecycleState::Running);
            assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
            assert_eq!(core.status().await?.error, None, "{what}");
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// When `orders` leaves with its data.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Left {
    BeforeTheChange,
    /// With a try of the graph, while the change is prepared.
    Meanwhile,
    /// Such a try fails, so the change finds it in the graph.
    Never,
}

/// [`DEFINITION`] with this setting of `big-orders`, and of `orders` too when that has an
/// identity provider, which nobody else uses.
fn with_a_setting(setting: usize, has_its_own: bool) -> String {
    let definition = with_model(setting, DEFINITION);
    if !has_its_own {
        return definition;
    }
    let orders = "kind: test.source/scripted";
    let its = format!("config: {{ needs: [identity], keptSetting: {setting} }}");
    definition.replacen(orders, &format!("{orders}, identity: corp, {its}"), 1) + CORP
}

/// A snapshot, as an all-or-nothing change, gives `orders` back and `big-orders` another
/// setting. One that has left is added by the change: it has its node and its object, and
/// waits for the change. `big-orders` does not start with the object from before again.
#[tokio::test(start_paused = true)]
async fn p5_u5_a_change_has_the_sender_that_it_gives_back_also_when_that_leaves_meanwhile(
) -> anyhow::Result<()> {
    // Which step of the graph comes first after the apply is left to chance.
    let rounds = [true].into_iter().chain([false; 6]);
    for (left, has_its_own) in [Left::BeforeTheChange, Left::Meanwhile, Left::Never]
        .into_iter()
        .flat_map(|left| [(left, false), (left, true)])
    {
        for can_start in rounds.clone() {
            let what = format!("{left:?} {has_its_own} {can_start}");
            let of = |setting| with_a_setting(setting, has_its_own);
            let scripts = Scripts::new();
            let core = builder(&scripts, &of(1)).with_plugins(&stores::with_identities()?);
            let core = core.build().await?;
            core.start().await?;
            settle(&core).await?;
            core.save_snapshot("before").await?;
            in_time("the change", core.apply(yaml(&of(2))?).into_future()).await?;
            settle(&core).await?;
            let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
            let (built, started) = (orders.count(Hook::Build), orders.count(Hook::Start));
            let tries = orders.count(Hook::Stop);
            if left != Left::BeforeTheChange {
                orders.fail_next(Hook::Stop, Error::retryable("busy"));
            }
            let mut without = without_orders(&of(2))?;
            without.identity_providers.clear();
            in_time("the change", core.apply(without).into_future()).await?;
            called(&orders, Hook::Stop, tries + 1).await?;
            a_moment().await;
            let builds = model.hold(Hook::Initialize);
            let change = core.apply_snapshot("before").all_or_nothing(HOUR);
            let revision = in_time("the change", change.into_future()).await?.revision;
            entered(&builds).await?;
            if left != Left::BeforeTheChange {
                tries_again(&orders, left == Left::Never).await?;
            }
            a_moment().await;
            let erased = |orders: &Script| {
                let data = disposed_with(orders).into_iter();
                data.filter(|data| *data == Data::Erase).count()
            };
            if left != Left::Never {
                assert_eq!(erased(&orders), 1, "{what}");
                assert_eq!(state(&core, "orders").await?, LifecycleState::Pending);
            }
            // The object beside the one that leaves goes with it.
            let objects = usize::from(left != Left::Never)
                + usize::from(has_its_own && left != Left::BeforeTheChange);
            assert_eq!(orders.count(Hook::Build), built + objects, "{what}");
            assert_eq!(orders.count(Hook::Start), started, "{what}");
            if !can_start {
                model.fail_next(Hook::Start, Error::permanent("no"));
            }
            builds.release();
            let ended = in_time("the change", core.settled(revision)).await?.ended;
            settle(&core).await?;
            let before = model.objects()[1];
            let starts = model.hooks().into_iter();
            let starts = starts.filter(|call| *call == (Hook::Start, before)).count();
            assert_eq!(starts, 1, "{what}: {:?}", model.hooks());
            assert_eq!(orders.count(Hook::Build), built + objects, "{what}");
            if can_start {
                assert_eq!(ended, ChangeEnd::Applied, "{what}");
                for name in ["orders", "big-orders", "email"] {
                    let now = state(&core, name).await?;
                    assert_eq!(now, LifecycleState::Running, "{what}: {name}");
                }
                assert_eq!(core.needs_fixing().await?, [], "{what}");
            } else {
                assert!(is_put_back_for(&ended, "big-orders"), "{what}: {ended:?}");
                let erases = 1 + usize::from(left != Left::Never);
                assert_eq!(erased(&orders), erases, "{what}");
                waits_for_orders(&core, &what).await?;
            }
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An identity provider, which counts how often it was made and closed.
#[derive(Default)]
pub(super) struct Corp {
    pub(super) made: AtomicUsize,
    pub(super) closed: AtomicUsize,
}

#[async_trait]
impl ResourceCleanup for Corp {
    async fn shutdown(&self) -> anyhow::Result<()> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

pub(super) struct Host(pub(super) Arc<Corp>);

#[async_trait]
impl ManagementResourceResolver for Host {
    fn plan_update(
        &self,
        _: &ResourceId,
        _: &DesiredTopology,
        _: &DesiredTopology,
    ) -> anyhow::Result<Loss> {
        Ok(Loss::Object)
    }

    async fn resolve(
        &self,
        _: &str,
        _: &str,
        specification: &ResourceSpecification,
        _: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        self.0.made.fetch_add(1, Ordering::SeqCst);
        let handle = ResourceHandle::new(specification.purpose, self.0.clone());
        Ok(handle.with_cleanup(self.0.clone()))
    }
}

/// The identity provider of `orders` leaves with it. The open change gives it to `email`, so it
/// stays, and goes when that change is withdrawn.
#[tokio::test(start_paused = true)]
async fn u5_a_resource_of_the_open_change_does_not_leave_with_an_earlier_one() -> anyhow::Result<()>
{
    for is_withdrawn in [false, true] {
        for fails in [true, false] {
            let what = format!("{is_withdrawn} {fails}");
            let kind = "test.identity-provider/corp";
            let kinds = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
            let corp = Arc::new(Corp::default());
            let host = Plugins::new(Arc::new(Host(corp.clone()))).providers(kinds);
            let uses = "{ identity: corp, config: { needs: [identity] }, kind";
            let of = |name: &str| {
                let its =
                    DEFINITION.replacen(&format!("{name}: {{ kind"), &format!("{name}: {uses}"), 1);
                format!("{its}identityProviders: {{ corp: {{ kind: {kind} }} }}\n")
            };
            let scripts = Scripts::new();
            let core = builder(&scripts, &of("orders"))
                .with_plugins(&host)
                .build()
                .await?;
            core.start().await?;
            settle(&core).await?;
            let [orders, email] = ["orders", "email"].map(|name| scripts.script(name));
            orders.fail_next(Hook::Stop, Error::retryable("busy"));
            let earlier = core.apply(without_orders(DEFINITION)?).into_future();
            in_time("the change", earlier).await?;
            called(&orders, Hook::Stop, 1).await?;
            a_moment().await;
            let builds = email.hold(Hook::Initialize);
            let change = core
                .apply(without_orders(&of("email"))?)
                .all_or_nothing(HOUR);
            let revision = in_time("the change", change.into_future()).await?.revision;
            entered(&builds).await?;
            tries_again(&orders, fails).await?;
            comes_to_its_end(&core, revision, is_withdrawn, &builds).await?;
            let now = [&corp.made, &corp.closed].map(|it| it.load(Ordering::SeqCst));
            let there = core.graph_control()?.desired_snapshot().resources.len();
            let is_there = usize::from(!is_withdrawn);
            assert_eq!((now, there), ([1, 1 - is_there], is_there), "{what}");
            // Its object was built once, whatever the removal does.
            assert_eq!(email.count(Hook::Build), 2, "{what}");
            assert_eq!(state(&core, "email").await?, LifecycleState::Running);
            assert_eq!(email.count(Hook::Start), 1 + is_there, "{what}");
            assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
            waits_for_orders(&core, &what).await?;
            ends(&core).await?;
        }
    }
    Ok(())
}

/// One change removes `orders` and adds `audit`, which waits with the removal. The next change
/// does not have `audit`, so there is nothing to erase.
#[tokio::test(start_paused = true)]
async fn p10_a_component_that_never_came_has_nothing_to_erase() -> anyhow::Result<()> {
    for limit in [None, Some(HOUR)] {
        let what = format!("{limit:?}");
        let scripts = Scripts::new();
        let core = started(&scripts, DEFINITION).await?;
        let [orders, email, audit] = ["orders", "email", "audit"].map(|name| scripts.script(name));
        orders.fail_next(Hook::Stop, Error::retryable("busy"));
        let earlier = core.apply(without_orders(&(DEFINITION.to_owned() + AUDIT))?);
        in_time("the change", earlier.into_future()).await?;
        called(&orders, Hook::Stop, 1).await?;
        a_moment().await;
        let builds = email.hold(Hook::Initialize);
        let change = core.apply(without_orders(&with_email(3))?);
        let change = match limit {
            Some(limit) => change.all_or_nothing(limit),
            None => change,
        };
        let revision = in_time("the change", change.into_future()).await?.revision;
        if limit.is_some() {
            entered(&builds).await?;
            tries_again(&orders, true).await?;
        }
        builds.release();
        let ended = in_time("the change", core.settled(revision)).await?.ended;
        assert_eq!(ended, ChangeEnd::Applied, "{what}");
        settle(&core).await?;
        assert_eq!(hooks(&audit), [], "{what}");
        assert_eq!(core.configuration()?.pending_directives, [], "{what}");
        assert_eq!(disposed_with(&orders), [Data::Erase], "{what}");
        assert_eq!(core.status().await?.error, None, "{what}");
        ends(&core).await?;
    }
    Ok(())
}

/// What the change gives `big-orders` beside its sender.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gets {
    Nothing,
    /// A setting that a running object takes.
    ALiveSetting,
    AnotherObject,
}

impl Gets {
    /// Everybody has this setting.
    fn definition(self, setting: usize) -> String {
        let inputs = "inputs: [orders]";
        let its = match self {
            Self::Nothing => inputs.to_owned(),
            Self::ALiveSetting => format!("{inputs}, config: {{ liveSetting: {setting} }}"),
            Self::AnotherObject => format!("{inputs}, config: {{ keptSetting: {setting} }}"),
        };
        with_email(setting).replacen(inputs, &its, 1)
    }
}

/// A snapshot, as an all-or-nothing change, gives `orders` back and `email` another setting.
/// `big-orders` starts, `email` cannot or the change is withdrawn, and it is put back. `orders`
/// is to leave then, also when a person has asked for its clean-up meanwhile.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_is_blocked_when_a_put_back_takes_its_sender() -> anyhow::Result<()> {
    for gets in [Gets::Nothing, Gets::ALiveSetting, Gets::AnotherObject] {
        for (given_up, is_withdrawn, is_retried) in [
            (true, false, false),
            (true, true, false),
            (true, true, true),
            (false, false, false),
            (false, true, false),
        ] {
            let what = format!("{gets:?} {given_up} {is_withdrawn} {is_retried}");
            let scripts = Scripts::new();
            let core = started(&scripts, &gets.definition(1)).await?;
            core.save_snapshot("before").await?;
            let later = Request::merge(yaml(&gets.definition(2))?);
            in_time("the change", core.apply(later).into_future()).await?;
            settle(&core).await?;
            let [orders, model, email] =
                ["orders", "big-orders", "email"].map(|name| scripts.script(name));
            push(&orders, 1).await?;
            a_moment().await;
            if given_up {
                // It is in the graph still, and waits for a retry of a person.
                orders.fail_next(Hook::Stop, Error::permanent("no"));
            }
            removes_orders(&core).await?;
            settle(&core).await?;
            assert_eq!(state(&core, "big-orders").await?, LifecycleState::Blocked);
            let (built, since) = (model.count(Hook::Build), hooks(&model).len());
            let start = email.hold(Hook::Start);
            if !is_withdrawn {
                email.clear(Hook::Start);
                email.fail_next(Hook::Start, Error::permanent("no"));
            }
            let change = core.apply_snapshot("before").all_or_nothing(HOUR);
            let revision = in_time("the change", change.into_future()).await?.revision;
            if is_withdrawn {
                entered(&start).await?;
                wait_status(&core, "big-orders", LifecycleState::Running).await;
                if is_retried {
                    in_time("the retry", core.retry_component("orders")).await?;
                    wait_status(&core, "orders", LifecycleState::Running).await;
                }
                if !given_up {
                    push(&orders, 2).await?;
                    a_moment().await;
                }
                in_time("the withdrawal", core.withdraw(revision)).await?;
                start.release();
            }
            let ended = in_time("the change", core.settled(revision)).await?.ended;
            assert!(
                matches!(ended, ChangeEnd::PutBack { .. }),
                "{what}: {ended:?}"
            );
            settle(&core).await?;
            // It finishes its work and stops. The object from before is there again, or still:
            // that its sender comes back is no change for it, and a live setting needs no other
            // object (P5, UF4).
            let more = usize::from(gets == Gets::AnotherObject);
            assert_eq!(model.count(Hook::Build), built + more, "{what}");
            let now = hooks(&model).split_off(since);
            assert!(now.contains(&Hook::Start), "{what}: {now:?}");
            assert_eq!(model.count(Hook::Start), model.count(Hook::Stop), "{what}");
            let drains = vec![StopMode::Drain; model.count(Hook::Stop)];
            assert_eq!(stopped_with(&model), drains, "{what}");
            if given_up && !is_retried {
                let now = state(&core, "big-orders").await?;
                assert_eq!(now, LifecycleState::Blocked, "{what}");
                let causes = core.needs_fixing().await?;
                assert!(is_a_clean_up_of("orders", &causes), "{what}: {causes:?}");
                let held = &causes[0].holds_back;
                assert!(held.iter().any(|it| it == "big-orders"), "{what}: {held:?}");
                in_time("the retry", core.retry_component("orders")).await?;
                settle(&core).await?;
            }
            waits_for_orders(&core, &what).await?;
            assert_eq!(model.count(Hook::Build), built + more, "{what}");
            ends(&core).await?;
        }
    }
    Ok(())
}

/// An all-or-nothing change gives `big-orders` another sender, and is withdrawn while the old
/// object stops for that. It has its sender still, and goes on with the data that it has.
#[tokio::test(start_paused = true)]
async fn p5_u5_a_reader_keeps_its_object_when_the_put_back_comes_before_its_switch(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let others = "sources:\n  others: { kind: test.source/scripted }\n";
    let first = DEFINITION.replacen("sources:\n", others, 1);
    let core = started(&scripts, &first).await?;
    let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
    push(&orders, 1).await?;
    a_moment().await;
    let stop = model.hold(Hook::Stop);
    let next = yaml(&first.replacen("inputs: [orders]", "inputs: [others]", 1))?;
    let change = core.apply(next).all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    entered(&stop).await?;
    comes_to_its_end(&core, revision, true, &stop).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    push(&orders, 2).await?;
    a_moment().await;
    assert_eq!(model.received().len(), 2);
    let first = model.objects()[0];
    assert_eq!(model.hooks().last(), Some(&(Hook::Start, first)));
    assert_eq!(model.count(Hook::Build), 2);
    ends(&core).await
}

/// An all-or-nothing change gives `big-orders`, which has never run, another sender, and a
/// person starts it. When the change is withdrawn it gets `orders` again. Its object has run
/// with the other one, so it gets a new one for that (K2).
#[tokio::test(start_paused = true)]
async fn p5_u5_a_reader_that_began_in_a_change_begins_again_at_its_sender_from_before(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let first = DEFINITION.replacen("inputs: [orders]", "inputs: [orders], autoStart: false", 1);
    let others = "sources:\n  others: { kind: test.source/scripted }\n";
    let first = first.replacen("sources:\n", others, 1);
    let core = started(&scripts, &first).await?;
    let [orders, others, model, email] =
        ["orders", "others", "big-orders", "email"].map(|name| scripts.script(name));
    let start = email.hold(Hook::Start);
    let inputs = "bootstrap: none, inputs: [big-orders]";
    let next = first.replacen(
        inputs,
        &format!("{inputs}, config: {{ keptSetting: 2 }}"),
        1,
    );
    let next = yaml(&next.replacen("inputs: [orders]", "inputs: [others]", 1))?;
    let change = core.apply(next).all_or_nothing(HOUR).into_future();
    let revision = in_time("the change", change).await?.revision;
    entered(&start).await?;
    assert_eq!(
        in_time("the start", starts(&core)).await??,
        Started::Running
    );
    push(&others, 1).await?;
    a_moment().await;
    assert_eq!(model.received().len(), 1);
    comes_to_its_end(&core, revision, true, &start).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    assert_eq!(core.needs_fixing().await?, []);
    push(&orders, 2).await?;
    push(&others, 3).await?;
    a_moment().await;
    assert_eq!(model.received().len(), 2);
    assert_eq!(model.count(Hook::Build), 2);
    ends(&core).await
}

/// The `start` of the new object of `big-orders` is cut at its time limit, which damages the
/// object, and the removal of `orders` has waited for that. The old object is there still when
/// a person starts `big-orders`.
#[tokio::test(start_paused = true)]
async fn p9_p12_a_start_gets_another_object_while_the_old_one_is_to_go() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let limited = |of: &str| format!("{of}instance: {{ activationTimeoutMs: 500 }}\n");
    let core = started(&scripts, &limited(DEFINITION)).await?;
    let [orders, model] = ["orders", "big-orders"].map(|name| scripts.script(name));
    let start = model.hold(Hook::Start);
    let change = Request::merge(yaml(&limited(&with("keptSetting: 2")))?);
    in_time("the change", core.apply(change).into_future()).await?;
    entered(&start).await?;
    let leaves = orders.hold(Hook::Stop);
    removes_orders(&core).await?;
    entered(&leaves).await?;
    a_moment().await;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Failed);
    assert_eq!(model.count(Hook::Dispose), 0);
    let answer = starts(&core);
    a_moment().await;
    assert!(!answer.is_finished());
    leaves.release();
    let answer = in_time("the start", answer).await??;
    assert!(says_that_it_waits(&answer), "{answer:?}");
    settle(&core).await?;
    assert_eq!(built_with(&model), [None, Some(2), Some(2)]);
    assert_eq!(model.count(Hook::Dispose), 2);
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}

/// A person starts `orders`, which was stopped and is to leave when `big-orders` has finished.
async fn starts_what_leaves(
    core: &DrasiLib,
    scripts: &Scripts,
) -> anyhow::Result<(
    JoinHandle<drasi_lib::Result<Started>>,
    drasi_scripted_components::Gate,
)> {
    in_time("the stop", core.stop_component("orders")).await?;
    let finishes = scripts.script("big-orders").hold(Hook::Stop);
    removes_orders(core).await?;
    entered(&finishes).await?;
    a_moment().await;
    let asks = core.clone();
    let answer = tokio::spawn(async move { asks.start_component("orders").await });
    a_moment().await;
    assert!(!answer.is_finished());
    Ok((answer, finishes))
}

/// The `dispose` of `orders` fails for good, so it does not leave before a retry.
#[tokio::test(start_paused = true)]
async fn p9_a_start_that_waits_for_a_removal_is_refused_when_that_waits_for_a_retry(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Dispose, Error::permanent("no"));
    let (answer, finishes) = starts_what_leaves(&core, &scripts).await?;
    finishes.release();
    let is_refused = |answer: &drasi_lib::Result<Started>| {
        matches!(
            answer,
            Err(DrasiError::RequestRefused {
                state: LifecycleState::Disposing,
                fix: Fix::Retry,
                ..
            })
        )
    };
    let answer = in_time("the start", answer).await?;
    assert!(is_refused(&answer), "{answer:?}");
    settle(&core).await?;
    // The next one gets the same answer.
    let answer = in_time("the start", core.start_component("orders")).await;
    assert!(is_refused(&answer), "{answer:?}");
    let causes = core.needs_fixing().await?;
    assert!(is_a_clean_up_of("orders", &causes), "{causes:?}");
    in_time("the retry", core.retry_component("orders")).await?;
    settle(&core).await?;
    assert_eq!(orders.count(Hook::Start), 1);
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}

/// The instance is stopped during the removal. The start does not wait for the end of that, and
/// the next start of the instance does not wait for it either.
#[tokio::test(start_paused = true)]
async fn p9_a_start_that_waits_for_a_removal_ends_when_the_instance_is_stopped(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, DEFINITION).await?;
    let (answer, finishes) = starts_what_leaves(&core, &scripts).await?;
    let stops = core.clone();
    let stop = tokio::spawn(async move { stops.stop().await });
    let answer = in_time("the start", answer).await??;
    assert_eq!(answer, Started::InstanceNotRunning);
    finishes.release();
    in_time("the stop", stop).await??;
    in_time("the start of the instance", core.start()).await?;
    settle(&core).await?;
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    assert_eq!(scripts.script("orders").count(Hook::Start), 1);
    waits_for_orders(&core, "at the end").await?;
    ends(&core).await
}
