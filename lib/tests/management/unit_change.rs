// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A host asks for a change that is applied whole or put back (rules 7, 11, 12, 16, 18 to 23,
//! 28, 33, 34 and 52 to 56 of `lib/spec/rules/drasilib-as-a-unit.md`; `answer`, `putBack`,
//! `timeLimit`, `withdraw` and `newInstance` of `lib/spec/drasilib_unit.qnt`).
//!
//! The running example is the source `orders`, the continuous model `big-orders` and the
//! reaction `email`. In the first tests the change gives `big-orders` a secret of the store
//! `vault`, which nothing gives, so the change stays open until the test ends it. The last
//! tests have a change that can be applied: it gives `big-orders` a setting, adds `audit` and
//! removes `email`.

use std::{pin::pin, sync::Arc, time::Duration};

use drasi_contracts::{
    configuration_change::{ChangeMode, ConfigurationChange},
    contract::prelude::*,
};
use drasi_lib::{
    definition::{ExportOptions, GraphDefinition},
    graph::LifecycleState,
    management::{ApplyOptions, HostChange, PermanentValues, Request},
    status::{ChangeEnd, ChangeStatus, PutBackReason, Settled},
    DrasiError, DrasiLib, Entry,
};
use drasi_scripted_components::{Hook, Scripts, With};
use futures::{future::ready, poll, StreamExt};

use super::active_and_staged::{reads_port, two_ports};
use crate::support::{
    component_id,
    kept_store::KeptStore,
    scripted_instance::{
        builder, called, disposed_with, entered, hooks, in_time, settle, started, starts_without,
        state, yaml, ALL, DEFINITION as SHOP, STARTED,
    },
};

/// The time limit of a change that no test waits for.
pub(super) const HOUR: Duration = Duration::from_secs(3600);

const SECRET: &str = "config: { password: '${secret:vault/key}' }";

/// [`SHOP`], where `big-orders` waits for `vault`.
fn waits() -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    SHOP.replace(inputs, &format!("{inputs}, {SECRET}"))
}

/// The change of the running example: [`waits`] without `email`.
fn changed() -> anyhow::Result<GraphDefinition> {
    let mut changed = yaml(&waits())?;
    changed.reactions.remove("email");
    Ok(changed)
}

/// `audit`, which waits for `vault`.
fn audit() -> Entry {
    Entry::kind("test.reaction/scripted")
        .input("orders")
        .setting("password", "${secret:vault/key}")
}

fn with_audit() -> anyhow::Result<Request> {
    let audit = format!("audit: {{ kind: test.reaction/scripted, inputs: [orders], {SECRET} }}");
    let text = format!("version: 1\nreactions:\n  {audit}\n");
    Ok(Request::merge(yaml(&text)?))
}

/// Opens the change of the running example, and gives its revision.
async fn opens(core: &DrasiLib) -> anyhow::Result<u64> {
    let change = core.apply(changed()?).all_or_nothing(HOUR);
    Ok(in_time("the request", async { change.await })
        .await?
        .revision)
}

pub(super) async fn settled(core: &DrasiLib, revision: u64) -> anyhow::Result<Settled> {
    Ok(in_time("the end of the change", core.settled(revision)).await?)
}

pub(super) async fn withdraw(core: &DrasiLib, revision: u64) -> drasi_lib::Result<u64> {
    in_time("the withdrawal", core.withdraw(revision)).await
}

/// The journal has the entry of `revision`.
async fn entry(core: &DrasiLib, revision: u64) -> anyhow::Result<ConfigurationChange> {
    let later = core.configuration_changes(revision - 1).await?;
    let entry = later.into_iter().next();
    let entry = entry.filter(|entry| entry.revision == revision);
    entry.ok_or_else(|| anyhow::anyhow!("no entry of revision {revision}"))
}

/// Nothing is stored after `revision`, and no change is open.
async fn is_at(core: &DrasiLib, revision: u64) -> anyhow::Result<()> {
    let status = core.status().await?;
    assert_eq!(status.accepted_revision, revision);
    assert_eq!(status.applied_revision, Some(revision));
    assert_eq!(status.change, ChangeStatus::Settled);
    Ok(())
}

async fn shut_down(core: DrasiLib) -> anyhow::Result<()> {
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

pub(super) fn put_back(revision: u64, reason: PutBackReason) -> ChangeEnd {
    ChangeEnd::PutBack { revision, reason }
}

/// The places of the faults of a request that is refused for them.
fn places<T>(answer: drasi_lib::Result<T>) -> (Vec<String>, String) {
    match answer {
        Err(DrasiError::Refused(refused)) => {
            let places = refused.issues.iter().map(|it| it.location.clone());
            (places.collect(), refused.to_string())
        }
        Err(other) => panic!("another refusal: {other}"),
        Ok(_) => panic!("it is accepted"),
    }
}

/// Rule 18: the entry in the journal has the mode that the request said.
#[tokio::test]
async fn u5_a_request_says_which_of_the_two_it_is() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let choice = |change_mode, time_limit| ApplyOptions {
        change_mode,
        time_limit,
        ..ApplyOptions::default()
    };
    let (best, whole) = (ChangeMode::BestEffort, ChangeMode::AllOrNothing);
    // Each request changes `big-orders`: one that is best effort goes back to the start.
    let request = || anyhow::Ok(core.apply(changed()?));
    let cases = [
        (request()?, best),
        (request()?.best_effort(), best),
        (request()?.all_or_nothing(HOUR), whole),
        (request()?.all_or_nothing_default(), whole),
        // The last word counts.
        (request()?.all_or_nothing(HOUR).best_effort(), best),
        (request()?.best_effort().all_or_nothing(HOUR), whole),
        (request()?.options(choice(None, None)), best),
        (request()?.options(choice(Some(best), None)), best),
        (request()?.options(choice(Some(whole), None)), whole),
        (request()?.options(choice(Some(whole), Some(HOUR))), whole),
        (
            request()?.all_or_nothing(HOUR).options(choice(None, None)),
            whole,
        ),
        (
            request()?
                .all_or_nothing_default()
                .options(choice(None, Some(HOUR))),
            whole,
        ),
        (
            request()?
                .all_or_nothing(HOUR)
                .options(choice(Some(best), None)),
            best,
        ),
    ];
    for (number, (request, mode)) in cases.into_iter().enumerate() {
        let accepted = in_time("the request", async { request.await }).await?;
        assert_eq!(accepted.change.mode, mode, "case {number}");
        assert_eq!(entry(&core, accepted.revision).await?, accepted.change);
        if mode == whole {
            withdraw(&core, accepted.revision).await?;
        } else {
            core.apply(yaml(SHOP)?).await?;
        }
        settle(&core).await?;
    }
    shut_down(core).await
}

/// Rules 18 and 28.
#[tokio::test]
async fn u5_every_kind_of_request_can_be_all_or_nothing() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let stays = core.apply(yaml(&waits())?).await?;
    settled(&core, stays.revision).await?;
    core.save_snapshot("with-a-secret").await?;
    let back = core.apply(yaml(SHOP)?).await?;
    settled(&core, back.revision).await?;

    let password = |entry: Entry| entry.setting("password", "${secret:vault/key}");
    let source = password(Entry::kind("test.source/scripted"));
    let model = password(Entry::kind("test.continuous-model/scripted").input("orders"));
    let mut parts = yaml(&waits())?;
    parts.sources.clear();
    parts.reactions.clear();
    let requests = [
        ("a definition", core.apply(changed()?)),
        ("a partial one", core.apply(with_audit()?)),
        ("a source", core.add_source("returns", source)),
        ("a model", core.add_continuous_model("rush-orders", model)),
        ("a reaction", core.add_reaction("audit", audit())),
        ("an update", core.update_component("big-orders", password)),
        (
            "a removal in a partial definition",
            core.apply(Request::merge(parts).remove("email")),
        ),
        ("a snapshot", core.apply_snapshot("with-a-secret")),
    ];
    for (what, request) in requests {
        let request = request.all_or_nothing(HOUR);
        let accepted = in_time(what, async { request.await }).await?;
        let entry = entry(&core, accepted.revision).await?;
        assert_eq!(entry.mode, ChangeMode::AllOrNothing, "{what}");
        let ended = withdraw(&core, accepted.revision).await?;
        let expected = put_back(ended, PutBackReason::Withdrawn);
        assert_eq!(settled(&core, accepted.revision).await?.ended, expected);
    }

    // It answers with the view, and the status has the revision.
    let view = core.add_results_view("dashboard", ["big-orders"]);
    let view = view.all_or_nothing(HOUR);
    in_time("a view", async { view.await }).await?;
    let revision = core.status().await?.accepted_revision;
    assert_eq!(entry(&core, revision).await?.mode, ChangeMode::AllOrNothing);
    shut_down(core).await?;

    // A removal names no part that can be absent.
    let core = started(&Scripts::new(), SHOP).await?;
    let removal = core.remove_component("email").all_or_nothing(HOUR);
    let removal = in_time("a removal", async { removal.await }).await?;
    let entry = entry(&core, removal.revision).await?;
    assert_eq!(entry.mode, ChangeMode::AllOrNothing);
    shut_down(core).await
}

/// Rule 12.
#[tokio::test]
async fn u5_a_preview_of_an_all_or_nothing_change_opens_nothing() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let preview = core.preview(changed()?).all_or_nothing(HOUR).await?;
    assert_eq!(preview.change.mode, ChangeMode::AllOrNothing);
    let lost: Vec<_> = preview.loses.iter().map(|it| &it.component[..]).collect();
    assert_eq!(lost, ["big-orders", "email"]);
    let unchanged = core.preview(yaml(SHOP)?).all_or_nothing_default().await?;
    assert_eq!(unchanged.change.mode, ChangeMode::AllOrNothing);
    assert_eq!(unchanged.change.operations, []);
    is_at(&core, 1).await?;

    let email = "email: { kind: test.reaction/scripted, bootstrap: none";
    let view = "email: { kind: drasi.reaction/results-view";
    let other_kind = SHOP.replace(email, view);
    assert_ne!(other_kind, SHOP);
    macro_rules! same_refusal {
        ($request:expr, $($word:tt)+) => {{
            let (at, why) = places(core.preview($request).$($word)+.await);
            assert_eq!(places(core.apply($request).$($word)+.await), (at.clone(), why));
            is_at(&core, 1).await?;
            at
        }};
    }
    let whole = same_refusal!(changed()?, all_or_nothing(HOUR).replace("orders"));
    assert_eq!(whole, ["replace[0]"]);
    let whole = same_refusal!(changed()?, begin_again("orders").all_or_nothing_default());
    assert_eq!(whole, ["begin_again[0]"]);
    let kind = same_refusal!(yaml(&other_kind)?, all_or_nothing(HOUR));
    assert_eq!(kind, ["reactions.email.kind"]);
    let zero = same_refusal!(changed()?, all_or_nothing(Duration::ZERO));
    assert_eq!(zero, ["all_or_nothing"]);
    shut_down(core).await
}

/// Rule 53: the definition gives `email` another ID. Until the end of an all-or-nothing change the
/// graph keeps what it has, and a name has one component.
#[tokio::test]
async fn u5_another_id_under_a_name_is_refused() -> anyhow::Result<()> {
    let text = format!("{SHOP}instance: {{ allowExternalComponentIds: true }}\n");
    let with_id = "email: { id: 00000000-0000-4000-8000-000000000003, kind";
    let other = text.replace("email: { kind", with_id);
    assert_ne!(other, text);
    let core = started(&Scripts::new(), &text).await?;
    let refusal = places(core.preview(yaml(&other)?).all_or_nothing(HOUR).await);
    assert_eq!(refusal.0, ["reactions.email.id"]);
    let refused = places(core.apply(yaml(&other)?).all_or_nothing(HOUR).await);
    assert_eq!(refused, refusal);
    is_at(&core, 1).await?;
    shut_down(core).await
}

/// The components of the definition stay, and only names go from one to another: two exchange
/// their names, one gives its name away, and two of other kinds exchange theirs. The graph has
/// every component of the change already, so each keeps its object.
#[tokio::test]
async fn u5_components_that_stay_exchange_their_names_in_a_whole_change() -> anyhow::Result<()> {
    let shop = |[email, audit, model]: [&str; 3]| {
        let of_kind = |id, role| {
            let id = component_id(id);
            format!("id: {id}, kind: test.{role}/scripted, bootstrap: none")
        };
        let [first, second] = [1, 2].map(|id| of_kind(id, "reaction"));
        let third = of_kind(3, "continuous-model");
        format!(
            "
version: 1
instance: {{ allowExternalComponentIds: true }}
sources:
  orders: {{ kind: test.source/scripted }}
continuousModels:
  {model}: {{ {third}, inputs: [orders] }}
reactions:
  {email}: {{ {first}, inputs: [{model}] }}
  {audit}: {{ {second}, inputs: [orders] }}
"
        )
    };
    let before = ["email", "audit", "big-orders"];
    for after in [
        ["audit", "email", "big-orders"],
        ["first-email", "email", "big-orders"],
        ["email", "big-orders", "audit"],
    ] {
        let scripts = Scripts::new();
        let core = started(&scripts, &shop(before)).await?;
        let change = core.apply(yaml(&shop(after))?).all_or_nothing(HOUR);
        let change = in_time("the request", async { change.await }).await?;
        let told = settled(&core, change.revision).await?;
        assert_eq!(told.ended, ChangeEnd::Applied, "{after:?}");
        for (name, id) in after.into_iter().zip(1..) {
            let its = core.component(name).await?.id.to_string();
            assert_eq!(its, component_id(id).to_string(), "{name}: {after:?}");
        }
        // An object found its script by the name that it was built with.
        for name in before {
            let hooks = hooks(&scripts.script(name));
            assert_eq!(hooks, STARTED, "{name}: {after:?}");
        }
        shut_down(core).await?;
    }
    Ok(())
}

/// The same with a snapshot, in which `email` has the ID from before it was removed. A best-effort
/// request brings that one back.
#[tokio::test]
async fn u5_a_snapshot_with_another_id_under_a_name_is_refused() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    core.save_snapshot("before").await?;
    let first = core.component("email").await?.id;
    let removal = core.remove_component("email").await?.revision;
    settled(&core, removal).await?;
    let now = core.apply(yaml(SHOP)?).await?.revision;
    settled(&core, now).await?;
    assert_ne!(core.component("email").await?.id, first);

    let refused = places(core.apply_snapshot("before").all_or_nothing(HOUR).await);
    assert_eq!(refused.0, ["reactions.email.id"]);
    is_at(&core, now).await?;

    let back = core.apply_snapshot("before").await?.revision;
    settled(&core, back).await?;
    assert_eq!(core.component("email").await?.id, first);
    shut_down(core).await
}

/// Rule 53, `aRefusalHasItsCause`.
#[tokio::test]
async fn u5_another_definition_is_refused_while_a_change_is_open() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    core.save_snapshot("before").await?;
    let revision = opens(&core).await?;
    let requests = || {
        anyhow::Ok([
            ("a definition", core.apply(yaml(SHOP)?)),
            ("a partial one", core.apply(with_audit()?)),
            ("an addition", core.add_reaction("audit", audit())),
            (
                "an update",
                core.update_component("orders", |entry| entry.setting("setting", 2)),
            ),
            ("a removal", core.remove_component("big-orders")),
            ("a snapshot", core.apply_snapshot("before")),
        ])
    };
    for is_whole in [false, true] {
        for (what, request) in requests()? {
            let request = match is_whole {
                true => request.all_or_nothing(HOUR),
                false => request,
            };
            let refused = in_time(what, async { request.await }).await;
            let refused = refused.expect_err(what);
            assert!(
                matches!(&refused, DrasiError::ChangeInProgress { open } if *open == revision),
                "{what}: {refused:?}"
            );
            let text = refused.to_string();
            assert!(text.contains(&format!("withdraw({revision})")), "{text}");
        }
    }
    let view = core.add_results_view("dashboard", ["big-orders"]).await;
    assert!(
        matches!(view, Err(DrasiError::ChangeInProgress { open }) if open == revision),
        "a view"
    );

    // `email` leaves with the change, and is in the graph until then.
    in_time("the stop", core.stop_component("email")).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Stopped);
    in_time("the start", core.start_component("email")).await?;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);

    assert_eq!(core.status().await?.accepted_revision, revision);
    withdraw(&core, revision).await?;
    let next = core.add_reaction("audit", audit()).await?;
    assert_eq!(next.revision, revision + 2);
    settled(&core, next.revision).await?;
    shut_down(core).await
}

/// Rule 16, `changing` and `anOpenChangeDoesNotWaitWithoutEnd`: an update of the change is no
/// work of the graph yet, and an addition has not even an update.
#[tokio::test]
async fn u5_an_open_change_is_changing() -> anyhow::Result<()> {
    for only_adds in [false, true] {
        let core = started(&Scripts::new(), SHOP).await?;
        let request = match only_adds {
            true => with_audit()?,
            false => changed()?.into(),
        };
        let revision = core.apply(request).all_or_nothing(HOUR).await?.revision;
        assert_eq!(core.configuration()?.pending_updates, []);
        {
            let mut of_the_change = pin!(core.settled(revision));
            let mut of_the_first = pin!(core.settled(1));
            let mut idle = pin!(core.idle());
            let waits = if only_adds { "audit" } else { "big-orders" };
            let mut told = pin!(core.watch().filter(|it| ready(!it.needs_fixing.is_empty())));
            in_time("the absent part", told.next()).await;
            for _ in 0..20 {
                assert!(poll!(of_the_change.as_mut()).is_pending());
                assert!(poll!(of_the_first.as_mut()).is_pending());
                assert!(poll!(idle.as_mut()).is_pending());
                // A turn of the driver, and a read.
                in_time("a request ID", core.receipt("none")).await?;
                in_time("a preview", async { core.preview(changed()?).await }).await?;
                let status = core.status().await?;
                assert_eq!(status.change, ChangeStatus::Changing);
                assert_eq!(status.accepted_revision, revision);
                assert_eq!(status.applied_revision, None);
                // The part that the preparation waits for, at the component that needs it.
                let causes = &status.needs_fixing;
                assert_eq!(causes.len(), 1, "{causes:?}");
                assert_eq!(causes[0].component, waits);
                assert!(causes[0].to_string().contains("vault"), "{causes:?}");
            }
            for name in ALL {
                assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
            }
            let ended = withdraw(&core, revision).await?;
            let expected = put_back(ended, PutBackReason::Withdrawn);
            assert_eq!(in_time("the end", of_the_change).await?.ended, expected);
            let first = in_time("the first revision", of_the_first).await?.ended;
            assert_eq!(first, ChangeEnd::Replaced { by: ended });
            in_time("the data", idle).await?;
            is_at(&core, ended).await?;
        }
        shut_down(core).await?;
    }
    Ok(())
}

/// Rules 22 and 52, `putBackRestoresTheConfiguration`.
#[tokio::test]
async fn u5_a_withdrawal_is_told_to_the_host() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let before = core.export_definition(ExportOptions::default()).await?;
    let is_not_open = |answer: drasi_lib::Result<u64>| {
        assert!(
            matches!(answer, Err(DrasiError::NoOpenChange)),
            "{answer:?}"
        );
    };
    is_not_open(withdraw(&core, 1).await);
    let revision = opens(&core).await?;
    let open = core.export_definition(ExportOptions::default()).await?;
    assert_ne!(open, before);
    for other in [0, 1, revision + 1] {
        is_not_open(withdraw(&core, other).await);
    }
    assert_eq!(core.status().await?.change, ChangeStatus::Changing);

    let ended = withdraw(&core, revision).await?;
    assert_eq!(ended, revision + 1);
    let told = settled(&core, revision).await?;
    assert_eq!(told.ended, put_back(ended, PutBackReason::Withdrawn));
    assert_eq!(told.needs_fixing, []);
    let entry = entry(&core, ended).await?;
    assert_eq!(entry.reverses, Some(revision));
    assert_eq!(entry.reason, Some(PutBackReason::Withdrawn));
    let after = core.export_definition(ExportOptions::default()).await?;
    assert_eq!(after, before);
    // The put-back itself is a change that is applied.
    assert_eq!(settled(&core, ended).await?.ended, ChangeEnd::Applied);
    for other in [revision, ended] {
        is_not_open(withdraw(&core, other).await);
    }
    is_at(&core, ended).await?;

    in_time("the shutdown", core.shutdown()).await.result?;
    let after = withdraw(&core, revision).await;
    assert!(matches!(after, Err(DrasiError::ShutDown)), "{after:?}");
    Ok(())
}

/// Rules 16 and 22: the store refuses the put-back at first. The change stays withdrawn, and
/// `settled` waits for the put-back that DrasiLib writes again.
#[tokio::test(start_paused = true)]
async fn u5_a_put_back_that_the_store_refuses_at_first_is_told() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let program = builder(&Scripts::new(), SHOP).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    for is_withdrawn_again in [false, true] {
        let revision = opens(&core).await?;
        store.refuse_commits(1);
        let refused = withdraw(&core, revision).await;
        assert!(matches!(&refused, Err(DrasiError::Store(_))), "{refused:?}");
        if is_withdrawn_again {
            assert_eq!(withdraw(&core, revision).await?, revision + 1);
        }
        let ended = settled(&core, revision).await?.ended;
        assert_eq!(ended, put_back(revision + 1, PutBackReason::Withdrawn));
        is_at(&core, revision + 1).await?;
    }
    shut_down(core).await
}

/// The change `revision` is open until its limit passes, and then the host is told.
async fn ends_after(core: &DrasiLib, revision: u64, limit: Duration) -> anyhow::Result<()> {
    let mut told = pin!(core.settled(revision));
    let short = Duration::from_millis(100);
    tokio::time::advance(limit - short).await;
    // A turn of the driver, which looks at the limit before it takes one.
    in_time("a preview", async { core.preview(changed()?).await }).await?;
    assert!(poll!(told.as_mut()).is_pending());
    assert_eq!(core.status().await?.accepted_revision, revision);
    tokio::time::advance(2 * short).await;
    let ended = in_time("the end of the change", told).await?.ended;
    assert_eq!(ended, put_back(revision + 1, PutBackReason::TimeLimit));
    Ok(())
}

/// Rules 33 and 52, `timeLimit`.
#[tokio::test(start_paused = true)]
async fn u5_the_time_limit_is_told_to_the_host() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let limit = Duration::from_secs(20);
    let change = core.apply(changed()?).all_or_nothing(limit).await?;
    ends_after(&core, change.revision, limit).await?;

    // It counts while the instance is stopped too.
    let change = core.apply(changed()?).all_or_nothing(limit).await?;
    in_time("the stop", core.stop()).await?;
    ends_after(&core, change.revision, limit).await?;
    shut_down(core).await
}

/// Rule 52, `everyOpenChangeHasATimeLimit`: the limit is the setting of the instance as it was
/// when the instance was built.
#[tokio::test(start_paused = true)]
async fn u5_the_default_limit_is_the_one_of_the_instance() -> anyhow::Result<()> {
    let of = |limit: &str| format!("{SHOP}instance: {{ changeTimeLimitMs: {limit} }}\n");
    let parameter = format!(
        "{}parameters: {{ LIMIT: {{ default: 7000 }} }}\n",
        of("'${param:LIMIT}'")
    );
    for (text, set, limit) in [
        (SHOP.to_owned(), None, 60),
        (of("5000"), Some(5000), 5),
        (parameter, Some(7000), 7),
    ] {
        let core = started(&Scripts::new(), &text).await?;
        assert_eq!(core.settings().change_time_limit_ms, set);
        let limit = Duration::from_secs(limit);
        let change = core.apply(changed()?).all_or_nothing_default().await?;
        ends_after(&core, change.revision, limit).await?;

        // Another limit in a later definition counts for the next instance.
        let later = core.apply(yaml(&of("90000"))?).await?;
        settled(&core, later.revision).await?;
        let change = core.apply(changed()?).all_or_nothing_default().await?;
        ends_after(&core, change.revision, limit).await?;
        shut_down(core).await?;
    }
    Ok(())
}

/// Rule 56, `newInstanceStartsFromItsConfiguration`: a later process has the reason from the
/// journal.
#[tokio::test]
async fn u5_a_new_process_tells_why_a_change_was_put_back() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let open = |scripts: &Scripts| {
        let program = builder(scripts, SHOP).with_configuration_store(Arc::new(store.clone()));
        async {
            let core = program.build().await?;
            in_time("the start", core.start()).await?;
            anyhow::Ok(core)
        }
    };
    let core = open(&Scripts::new()).await?;
    let before = core.export_definition(ExportOptions::default()).await?;
    let revision = opens(&core).await?;
    shut_down(core).await?;
    for _ in 0..2 {
        let scripts = Scripts::new();
        let core = open(&scripts).await?;
        let ended = settled(&core, revision).await?.ended;
        assert_eq!(ended, put_back(revision + 1, PutBackReason::NewInstance));
        is_at(&core, revision + 1).await?;
        let after = core.export_definition(ExportOptions::default()).await?;
        assert_eq!(after, before);
        shut_down(core).await?;
    }
    Ok(())
}

/// The end of a change stays what it was.
#[tokio::test]
async fn u5_a_put_back_is_told_after_later_changes() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    let first = opens(&core).await?;
    let first_end = put_back(withdraw(&core, first).await?, PutBackReason::Withdrawn);
    let update = |setting: u32| {
        core.update_component("big-orders", move |entry| entry.setting("setting", setting))
    };
    let one = update(2).await?.revision;
    let two = update(3).await?.revision;
    assert_eq!(settled(&core, first).await?.ended, first_end);
    let replaced = settled(&core, one).await?.ended;
    assert_eq!(replaced, ChangeEnd::Replaced { by: two });
    assert_eq!(settled(&core, two).await?.ended, ChangeEnd::Applied);

    let second = opens(&core).await?;
    let second_end = put_back(withdraw(&core, second).await?, PutBackReason::Withdrawn);
    assert_eq!(settled(&core, second).await?.ended, second_end);
    assert_eq!(settled(&core, first).await?.ended, first_end);
    shut_down(core).await
}

/// Rule 34: the removals come last, so a change that goes back has erased nothing.
#[tokio::test]
async fn u5_a_put_back_erases_nothing() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let revision = opens(&core).await?;
    let removed = core.component_entry("email");
    assert!(matches!(removed, Err(DrasiError::NotFound { .. })));
    withdraw(&core, revision).await?;
    settled(&core, revision).await?;
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(script.count(Hook::Stop), 0, "{name}");
        assert_eq!(script.count(Hook::Dispose), 0, "{name}");
        assert_eq!(script.objects().len(), 1, "{name}");
    }
    let order = Change::insert(Node::new("Order", "1"));
    let orders = scripts.script("orders");
    in_time("the push", orders.push("out", order)).await?;
    let email = scripts.script("email");
    email.wait_records(1).await.map_err(anyhow::Error::msg)?;
    shut_down(core).await
}

/// Rules 7 and 23.
#[tokio::test]
async fn u5_a_refusal_names_its_word() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let whole = || anyhow::Ok(core.apply(changed()?).all_or_nothing(HOUR));
    for (word, request) in [
        ("replace", whole()?.replace("big-orders")),
        ("begin_again", whole()?.begin_again("big-orders")),
    ] {
        let (at, why) = places(request.await);
        assert_eq!(at, [format!("{word}[0]")]);
        assert!(why.contains(&format!("`{word}`")), "{why}");
        is_at(&core, 1).await?;
    }

    let model = scripts.script("big-orders");
    model.loses(Err(Error::permanent("not this change")));
    let refused = whole()?.await.expect_err("the type refuses the change");
    assert!(refused.to_string().contains("not this change"), "{refused}");
    is_at(&core, 1).await?;
    assert_eq!(core.configuration_changes(0).await?.len(), 1);
    shut_down(core).await
}

/// Rule 19, `onlyAllOrNothingIsPutBack`.
#[tokio::test]
async fn u5_best_effort_puts_nothing_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let no_room = Error::permanent("no room");
    scripts.script("big-orders").fail_next(Hook::Build, no_room);
    let change = core
        .update_component("big-orders", |entry| entry.setting("setting", 2))
        .best_effort()
        .await?;
    let told = settled(&core, change.revision).await?;
    assert_eq!(told.ended, ChangeEnd::Applied);
    assert_eq!(told.needs_fixing.len(), 1, "{:?}", told.needs_fixing);
    is_at(&core, 2).await?;
    let journal = core.configuration_changes(0).await?;
    assert_eq!(journal.len(), 2);
    assert!(journal.iter().all(|entry| entry.reverses.is_none()));
    let (_, entry) = core.component_entry("big-orders")?;
    let setting = entry.config.as_ref().and_then(|it| it.get("setting"));
    assert_eq!(setting, Some(&2.into()));
    shut_down(core).await
}

/// P8: the graph tries a build that can pass again as often as the instance says.
#[tokio::test]
async fn p8_the_retry_limit_of_the_instance_is_used() -> anyhow::Result<()> {
    let standard = drasi_lib::internals::DEFAULT_RETRY_LIMIT;
    for (setting, limit) in [(None, standard), (Some(2), 2), (Some(0), 0)] {
        let scripts = Scripts::new();
        let instance = setting.map(|limit| format!("instance: {{ retryLimit: {limit} }}\n"));
        let text = format!("version: 1\n{}", instance.unwrap_or_default());
        let core = started(&scripts, &text).await?;
        assert_eq!(core.settings().retry_limit, setting);
        let orders = scripts.script("orders");
        for _ in 0..standard + 3 {
            orders.fail_next(Hook::Build, Error::retryable("no shop"));
        }
        let entry = Entry::kind("test.source/scripted");
        let added = core.add_source("orders", entry).await?;
        settled(&core, added.revision).await?;
        let failed = state(&core, "orders").await?;
        assert_eq!(failed, LifecycleState::CreationFailed);
        assert_eq!(orders.count(Hook::Build), 1 + limit as usize);
        shut_down(core).await?;
    }
    Ok(())
}

/// A builder call gives the retry limit of one process. The definition keeps its own, and the
/// next process without the call uses that one.
#[tokio::test]
async fn p8_a_builder_call_overrides_the_retry_limit_for_this_process() -> anyhow::Result<()> {
    let store = KeptStore::default();
    let text = "version: 1\ninstance: { retryLimit: 2 }\nsources: { orders: { kind: \
                test.source/scripted } }\n";
    for (call, limit) in [(Some(0), 0), (None, 2)] {
        let scripts = Scripts::new();
        let orders = scripts.script("orders");
        for _ in 0..5 {
            orders.fail_next(Hook::Build, Error::retryable("no shop"));
        }
        let program = builder(&scripts, text).with_configuration_store(Arc::new(store.clone()));
        let program = match call {
            Some(limit) => program.with_retry_limit(limit),
            None => program,
        };
        let core = program.build().await?;
        starts_without(&core, &["orders"]).await;
        settle(&core).await?;
        assert_eq!(core.settings().retry_limit, Some(limit));
        // One with the program, one that its start asks for, and those of the graph by itself.
        assert_eq!(orders.count(Hook::Build), 2 + limit as usize);
        let exported = core.export_definition(ExportOptions::default()).await?;
        let instance = exported.instance.expect("the section");
        let exported = instance.retry_limit.expect("its own number");
        assert_eq!(exported.value(), Some(&2));
        assert_eq!(core.configuration_changes(0).await?.len(), 1);
        shut_down(core).await?;
    }
    Ok(())
}

/// Every request takes the word. What stays refused for one that sends no definition is what
/// each request is refused for: a limit that is none, and a word that a put-back cannot undo.
#[tokio::test]
async fn u5_a_word_is_refused_where_no_definition_is_sent() -> anyhow::Result<()> {
    let program = builder(&Scripts::new(), SHOP).with_host_owner("console");
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let host = || {
        Request::host(HostChange {
            owner: "console".into(),
            put: GraphDefinition::new(),
            remove: Vec::new(),
        })
    };
    let permanent = || Request::make_permanent(PermanentValues::All);
    let object = super::supplied::Report::default();
    let zero = Duration::ZERO;
    let refusals = [
        places(core.apply(host()).all_or_nothing(zero).await),
        places(core.preview(host()).all_or_nothing(zero).await),
        places(core.apply(permanent()).all_or_nothing(zero).await),
        places(core.preview(permanent()).all_or_nothing(zero).await),
        places(
            core.add_reaction("invoice", super::supplied::Email::entry(&object))
                .all_or_nothing(zero)
                .await,
        ),
    ];
    for (at, why) in refusals {
        assert_eq!(at, ["all_or_nothing"]);
        let expected = "the time limit of `all_or_nothing` must be positive and representable";
        assert!(why.contains(expected), "{why}");
    }
    assert_eq!(object.calls(), ["drop"]);

    let words = [
        places(
            core.apply(permanent())
                .all_or_nothing(HOUR)
                .replace("big-orders")
                .await,
        ),
        places(
            core.preview(permanent())
                .all_or_nothing(HOUR)
                .begin_again("big-orders")
                .await,
        ),
    ];
    for ((at, why), word) in words.into_iter().zip(["replace", "begin_again"]) {
        assert_eq!(at, [format!("{word}[0]")]);
        let expected = "has no place in an all-or-nothing change; send it in a best-effort request";
        assert!(why.contains(expected), "{why}");
    }
    // A host's change takes neither of the two in any mode.
    let refused = core.apply(host()).all_or_nothing(HOUR).replace("orders");
    let refused = refused.await.expect_err("no word for a host").to_string();
    assert!(refused.contains("takes no `replace`"), "{refused}");
    is_at(&core, 1).await?;
    shut_down(core).await
}

#[tokio::test]
async fn u5_a_limit_of_zero_is_refused() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    for limit in [Duration::ZERO, Duration::MAX] {
        let options = ApplyOptions {
            change_mode: Some(ChangeMode::AllOrNothing),
            time_limit: Some(limit),
            ..ApplyOptions::default()
        };
        for request in [
            core.apply(changed()?).all_or_nothing(limit),
            core.apply(changed()?).options(options),
        ] {
            let (at, why) = places(request.await);
            assert_eq!(at, ["all_or_nothing"]);
            assert!(why.contains("positive"), "{why}");
        }
        is_at(&core, 1).await?;
    }
    shut_down(core).await?;

    let zero = format!("{SHOP}instance: {{ changeTimeLimitMs: 0 }}\n");
    let refused = builder(&Scripts::new(), &zero).build().await;
    let refused = refused.err().expect("the setting is refused").to_string();
    assert!(refused.contains("changeTimeLimitMs"), "{refused}");
    Ok(())
}

#[tokio::test]
async fn u5_a_limit_with_best_effort_is_refused() -> anyhow::Result<()> {
    let core = started(&Scripts::new(), SHOP).await?;
    for change_mode in [None, Some(ChangeMode::BestEffort)] {
        let options = || ApplyOptions {
            change_mode,
            time_limit: Some(HOUR),
            ..ApplyOptions::default()
        };
        for (at, why) in [
            places(core.apply(changed()?).options(options()).await),
            places(core.preview(changed()?).options(options()).await),
        ] {
            assert_eq!(at, ["time_limit"]);
            assert!(why.contains("best effort"), "{why}");
        }
    }
    is_at(&core, 1).await?;
    shut_down(core).await
}

/// The change that can be applied: `big-orders` gets the setting 2 and loses its data, `audit`
/// comes and `email` leaves.
fn complete() -> anyhow::Result<GraphDefinition> {
    with_reactions(&[AUDIT])
}

const AUDIT: &str = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [orders]";

/// `orders`, `big-orders` with the setting 2, and these reactions, each without its last brace.
fn with_reactions(reactions: &[&str]) -> anyhow::Result<GraphDefinition> {
    let inputs = "bootstrap: none, inputs: [orders]";
    let text = SHOP.replace(inputs, &format!("{inputs}, config: {{ setting: 2 }}"));
    let (kept, _) = text.split_once("  email:").expect("the reaction");
    let reactions = reactions.iter().map(|it| format!("  {it} }}\n"));
    yaml(&format!("{kept}{}", reactions.collect::<String>()))
}

/// Sends [`complete`], and gives its revision.
async fn applies(core: &DrasiLib) -> anyhow::Result<u64> {
    let change = core.apply(complete()?).all_or_nothing(HOUR);
    let accepted = in_time("the request", async { change.await }).await?;
    Ok(accepted.revision)
}

/// The setting that each object of the component was built with.
fn settings(scripts: &Scripts, name: &str) -> Vec<Option<u64>> {
    let calls = scripts.script(name).calls().into_iter();
    let built = calls.filter_map(|call| match call.with {
        With::Build { settings, .. } => Some(settings.setting.and_then(|it| it.as_u64())),
        _ => None,
    });
    built.collect()
}

/// The change `revision` was put back because `component` failed with `cause`, and the
/// configuration from before it is whole again.
async fn failed(
    core: &DrasiLib,
    revision: u64,
    component: &str,
    cause: &str,
) -> anyhow::Result<Settled> {
    let told = settled(core, revision).await?;
    let ChangeEnd::PutBack {
        revision: back,
        reason:
            PutBackReason::Failed {
                component: its,
                cause: why,
            },
    } = &told.ended
    else {
        panic!("another end: {:?}", told.ended);
    };
    assert_eq!((*back, its.as_str()), (revision + 1, component));
    assert!(why.contains(cause), "{why}");
    assert_eq!(entry(core, *back).await?.reverses, Some(revision));
    is_at(core, *back).await?;
    let missing = core.component_entry("audit");
    assert!(matches!(missing, Err(DrasiError::NotFound { .. })));
    core.component_entry("email")?;
    Ok(told)
}

async fn all_run(core: &DrasiLib) -> anyhow::Result<()> {
    for name in ALL {
        assert_eq!(state(core, name).await?, LifecycleState::Running, "{name}");
    }
    Ok(())
}

/// `anAppliedChangeIsWhole`, and rule 59: a new component that is Blocked holds nothing open.
#[tokio::test]
async fn u5_an_applied_change_ends_as_applied() -> anyhow::Result<()> {
    for is_blocked in [false, true] {
        let scripts = Scripts::new();
        let core = started(&scripts, SHOP).await?;
        let ledger = "ledger: { kind: test.reaction/scripted, inputs: [nobody]";
        let change = match is_blocked {
            true => with_reactions(&[AUDIT, ledger])?,
            false => complete()?,
        };
        let revision = core.apply(change).all_or_nothing(HOUR).await?.revision;
        let told = settled(&core, revision).await?;
        assert_eq!(told.ended, ChangeEnd::Applied);
        assert_eq!(told.needs_fixing.len(), usize::from(is_blocked));
        is_at(&core, revision).await?;
        for name in ["orders", "big-orders", "audit"] {
            assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
        }
        if is_blocked {
            assert_eq!(state(&core, "ledger").await?, LifecycleState::Blocked);
        }
        assert_eq!(settings(&scripts, "big-orders"), [None, Some(2)]);
        assert_eq!(disposed_with(&scripts.script("email")), [Data::Erase]);
        assert_eq!(core.configuration_changes(0).await?.len(), 2);
        assert!(matches!(
            withdraw(&core, revision).await,
            Err(DrasiError::NoOpenChange)
        ));
        shut_down(core).await?;
    }
    Ok(())
}

/// Rules 20 and 33: a failure that could pass at a second try puts the change back too.
#[tokio::test]
async fn u5_a_build_that_fails_puts_the_change_back() -> anyhow::Result<()> {
    for (hook, error) in [
        (Hook::Build, Error::permanent("no room")),
        (Hook::Build, Error::retryable("no room")),
        (Hook::Initialize, Error::permanent("no room")),
    ] {
        let scripts = Scripts::new();
        let core = started(&scripts, SHOP).await?;
        scripts.script("big-orders").fail_next(hook, error);
        let revision = applies(&core).await?;
        failed(&core, revision, "big-orders", "no room").await?;
        all_run(&core).await?;
        for name in ALL {
            assert_eq!(scripts.script(name).count(Hook::Stop), 0, "{name}");
        }
        assert_eq!(scripts.script("audit").count(Hook::Start), 0);
        shut_down(core).await?;
    }
    Ok(())
}

/// Rule 55, `aFailureWithTheNewSettingsPutsTheChangeBack`.
#[tokio::test]
async fn u5_a_start_that_fails_puts_the_change_back() -> anyhow::Result<()> {
    for name in ["big-orders", "audit"] {
        let scripts = Scripts::new();
        let core = started(&scripts, SHOP).await?;
        let refuses = Error::permanent("the warehouse says no");
        scripts.script(name).fail_next(Hook::Start, refuses);
        let revision = applies(&core).await?;
        failed(&core, revision, name, "the warehouse says no").await?;
        all_run(&core).await?;
        assert_eq!(scripts.script("email").count(Hook::Dispose), 0);
        let order = Change::insert(Node::new("Order", "1"));
        let orders = scripts.script("orders");
        in_time("the push", orders.push("out", order)).await?;
        let email = scripts.script("email");
        email.wait_records(1).await.map_err(anyhow::Error::msg)?;
        shut_down(core).await?;
    }
    Ok(())
}

/// Rule 55: the `stop` of the old object used up its retries.
#[tokio::test]
async fn u5_an_old_object_that_cannot_stop_fails_the_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let still_busy = Error::permanent("still busy");
    scripts
        .script("big-orders")
        .fail_next(Hook::Stop, still_busy);
    let revision = applies(&core).await?;
    failed(&core, revision, "big-orders", "still busy").await?;
    assert_eq!(scripts.script("email").count(Hook::Dispose), 0);
    shut_down(core).await
}

/// Rule 55 for a reader (P7). `big-orders` loses the port that `email` reads, and its exchange waits
/// until `email` is at rest. That never comes: a person has stopped `email`, and its `stop` has
/// failed for good. So the change is put back at once, and not at its limit.
#[tokio::test(start_paused = true)]
async fn u5_p7_a_reader_that_cannot_stop_fails_the_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, &two_ports("more")).await?;
    let still_busy = Error::permanent("still busy");
    scripts.script("email").fail_next(Hook::Stop, still_busy);
    let stopped = in_time("the stop", core.stop_component("email")).await;
    assert!(stopped.is_err(), "{stopped:?}");
    let change = core.apply(yaml(&reads_port(SHOP, "more"))?);
    let change = change.all_or_nothing(HOUR);
    let revision = in_time("the request", async { change.await }).await?;
    failed(&core, revision.revision, "email", "still busy").await?;
    assert_eq!(scripts.script("big-orders").count(Hook::Start), 1);
    in_time("the retry", core.retry_component("email")).await?;
    in_time("the start", core.start_component("email")).await?;
    settle(&core).await?;
    all_run(&core).await?;
    shut_down(core).await
}

/// Rule 58, `nothingIsAppliedWhilePreparing`.
#[tokio::test]
async fn u5_nothing_reaches_the_graph_meanwhile() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let gate = scripts.script("audit").hold(Hook::Initialize);
    let revision = applies(&core).await?;
    entered(&gate).await?;
    called(&scripts.script("big-orders"), Hook::Initialize, 2).await?;
    all_run(&core).await?;
    let order = Change::insert(Node::new("Order", "1"));
    let orders = scripts.script("orders");
    in_time("the push", orders.push("out", order)).await?;
    called(&scripts.script("email"), Hook::Step, 1).await?;
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(
            (script.count(Hook::Start), script.count(Hook::Stop)),
            (1, 0)
        );
    }
    assert_eq!(core.status().await?.applied_revision, None);
    gate.release();
    assert_eq!(settled(&core, revision).await?.ended, ChangeEnd::Applied);
    shut_down(core).await
}

/// Rule 58: a component whose creation had failed is built from its settings from before.
#[tokio::test]
async fn u5_an_unbuilt_component_gets_its_old_settings() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let no_room = Error::permanent("no room");
    scripts.script("big-orders").fail_next(Hook::Build, no_room);
    let core = builder(&scripts, SHOP).build().await?;
    starts_without(&core, &["big-orders"]).await;
    let change = with_reactions(&[&format!("{AUDIT}, {SECRET}")])?;
    let revision = core.apply(change).all_or_nothing(HOUR).await?.revision;
    in_time("the retry", core.retry_component("big-orders")).await?;
    assert_eq!(state(&core, "big-orders").await?, LifecycleState::Running);
    // The first two builds are from before the change: the one that failed, and the retry.
    assert_eq!(settings(&scripts, "big-orders")[..2], [None, None]);
    let ended = withdraw(&core, revision).await?;
    settled(&core, revision).await?;
    is_at(&core, ended).await?;
    all_run(&core).await?;
    let big_orders = scripts.script("big-orders");
    assert_eq!(
        (big_orders.count(Hook::Start), big_orders.count(Hook::Stop)),
        (1, 0)
    );
    shut_down(core).await
}

/// Rule 55, `anEarlierFailureDoesNotFailTheChange`.
#[tokio::test]
async fn u5_a_component_that_failed_before_does_not_fail_the_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let email = scripts.script("email");
    email.fail_step(1, Error::permanent("no such address"));
    let order = Change::insert(Node::new("Order", "1"));
    let orders = scripts.script("orders");
    in_time("the push", orders.push("out", order)).await?;
    let mut has_failed = pin!(core.watch().filter(|it| ready(!it.needs_fixing.is_empty())));
    in_time("the failure", has_failed.next()).await;
    assert_eq!(state(&core, "email").await?, LifecycleState::Failed);

    let email = "email: { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders]";
    let change = with_reactions(&[AUDIT, email])?;
    let revision = core.apply(change).all_or_nothing(HOUR).await?.revision;
    let told = settled(&core, revision).await?;
    assert_eq!(told.ended, ChangeEnd::Applied);
    assert_eq!(told.needs_fixing.len(), 1, "{:?}", told.needs_fixing);
    assert_eq!(told.needs_fixing[0].component, "email");
    assert_eq!(state(&core, "email").await?, LifecycleState::Failed);
    shut_down(core).await
}

/// Rule 57, `aNewNodeWaitsForItsChange`.
#[tokio::test]
async fn u5_an_added_component_waits_for_its_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let gate = scripts.script("big-orders").hold(Hook::Initialize);
    let revision = applies(&core).await?;
    entered(&gate).await?;
    let audit = scripts.script("audit");
    called(&audit, Hook::Initialize, 1).await?;
    assert_eq!(audit.count(Hook::Start), 0);
    let now = state(&core, "audit").await?;
    assert_eq!(now, LifecycleState::Pending);
    gate.release();
    assert_eq!(settled(&core, revision).await?.ended, ChangeEnd::Applied);
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    assert_eq!(audit.objects().len(), 1);
    shut_down(core).await
}

/// Rule 34, `removalsAreLast`.
#[tokio::test]
async fn u5_a_removal_is_last() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = started(&scripts, SHOP).await?;
    let gate = scripts.script("big-orders").hold(Hook::Start);
    let revision = applies(&core).await?;
    entered(&gate).await?;
    let email = scripts.script("email");
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(email.count(Hook::Stop), 0);
    gate.release();
    settled(&core, revision).await?;
    let calls = scripts.calls();
    let place = |name: &str, hook, object| {
        let mut calls = calls.iter();
        let found = calls
            .position(|call| call.component == name && call.hook == hook && call.object == object);
        found.expect("the call")
    };
    let last = |name: &str| *scripts.script(name).objects().last().expect("an object");
    let stops = place("email", Hook::Stop, last("email"));
    assert!(place("big-orders", Hook::Start, last("big-orders")) < stops);
    assert!(place("audit", Hook::Start, last("audit")) < stops);
    assert_eq!(disposed_with(&email), [Data::Erase]);
    shut_down(core).await
}

/// Rule 56: the store has the end of the change, and the process ends before `email` is gone.
#[tokio::test]
async fn u5_a_new_process_finishes_the_removals_of_an_applied_change() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let store = KeptStore::default();
    let program = builder(&scripts, SHOP).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    let gate = scripts.script("email").hold(Hook::Stop);
    let revision = applies(&core).await?;
    entered(&gate).await?;
    let at_the_crash = store.stored().clone();
    gate.release();
    shut_down(core).await?;

    let scripts = Scripts::new();
    let store = KeptStore::of(at_the_crash);
    let program = builder(&scripts, SHOP).with_configuration_store(Arc::new(store.clone()));
    let core = program.build().await?;
    in_time("the start", core.start()).await?;
    assert_eq!(settled(&core, revision).await?.ended, ChangeEnd::Applied);
    is_at(&core, revision).await?;
    assert_eq!(disposed_with(&scripts.script("email")), [Data::Erase]);
    assert_eq!(settings(&scripts, "big-orders"), [Some(2)]);
    assert_eq!(state(&core, "audit").await?, LifecycleState::Running);
    let left = store.stored().load()?;
    assert_eq!(
        (left.pending_updates, left.pending_directives),
        (vec![], vec![])
    );
    shut_down(core).await
}

/// A `stop` that can pass at a later try is tried again during the apply, and only one that
/// used up its retries fails the change.
#[tokio::test(start_paused = true)]
async fn u5_a_stop_is_tried_again_during_an_apply() -> anyhow::Result<()> {
    for (failures, is_applied) in [(1, true), (3, false)] {
        let scripts = Scripts::new();
        let text = format!("{SHOP}instance: {{ retryLimit: 2 }}\n");
        let core = started(&scripts, &text).await?;
        let big_orders = scripts.script("big-orders");
        for _ in 0..failures {
            big_orders.fail_next(Hook::Stop, Error::retryable("still busy"));
        }
        let began = tokio::time::Instant::now();
        let revision = applies(&core).await?;
        if is_applied {
            let ended = settled(&core, revision).await?.ended;
            assert_eq!(ended, ChangeEnd::Applied, "{failures}");
            assert_eq!(big_orders.count(Hook::Stop), failures + 1);
            assert_eq!(settings(&scripts, "big-orders"), [None, Some(2)]);
            assert_eq!(disposed_with(&scripts.script("email")), [Data::Erase]);
            assert_eq!(scripts.script("audit").objects().len(), 1);
        } else {
            failed(&core, revision, "big-orders", "still busy").await?;
            assert_eq!(scripts.script("email").count(Hook::Dispose), 0);
        }
        assert!(began.elapsed() < Duration::from_secs(20));
        shut_down(core).await?;
    }
    Ok(())
}
