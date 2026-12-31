// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change that is applied whole or put back, and that brings or removes an object of the
//! program (rules 12, 18, 34, 40, 45, 52, 55, 57 and 58 of
//! `lib/spec/rules/drasilib-as-a-unit.md`; `stage`, `putBack`, `timeLimit`, `withdraw` and
//! `takeSnapshot` of `lib/spec/drasilib_unit.qnt`), through the public API of DrasiLib only.
//!
//! The running example is that of [`super::supplied`]: `orders`, `big-orders`, and the
//! reaction `email`, whose object the program hands over. Each test reads from the report of
//! the object what was called on it, and that it was dropped once.

use std::{sync::Arc, time::Duration};

use drasi_contracts::{configuration_change::ChangeMode, contract::prelude::*};
use drasi_lib::{
    definition::{Bootstrap, Entry, ExportOptions},
    graph::{DependencyWait, LifecycleState},
    management::{ApplyOptions, PermanentValues, Request},
    status::{ChangeEnd, ChangeStatus, PutBackReason},
    DrasiError, DrasiLib, ObjectEntry,
};
use drasi_scripted_components::{Hook, Scripts};

use super::new_data_path::{builder, in_time, push, settle};
use super::supplied::{ended, shop, state, yaml, Email, NoSettings, Report, AUDIT, SHOP};
use crate::support::{kept_store::KeptStore, scripted_instance::entered};

/// The time limit of a change that no test waits for.
const HOUR: Duration = Duration::from_secs(3600);

/// A source that the program builds.
struct Orders(Report);

impl Orders {
    fn entry(report: &Report) -> ObjectEntry {
        Entry::object(Self(report.clone()))
    }
}

impl Drop for Orders {
    fn drop(&mut self) {
        self.0.is_dropped();
    }
}

#[component("shop/orders")]
impl Source for Orders {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output("out");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("the graph builds one of the program"))
    }

    async fn initialize(&mut self) -> Result<()> {
        self.0.comes_to("initialize").await
    }

    async fn start(&mut self) -> Result<()> {
        self.0.comes_to("start").await
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        self.0.disposed(data).await
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    }
}

/// A continuous model that the program builds.
struct Totals(Report);

impl Drop for Totals {
    fn drop(&mut self) {
        self.0.is_dropped();
    }
}

#[component("shop/totals")]
impl ContinuousModel for Totals {
    type Settings = NoSettings;

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Err(Error::permanent("the graph builds one of the program"))
    }

    async fn initialize(&mut self) -> Result<()> {
        self.0.comes_to("initialize").await
    }

    async fn start(&mut self) -> Result<()> {
        self.0.comes_to("start").await
    }

    async fn dispose(&mut self, data: Data) -> Result<()> {
        self.0.disposed(data).await
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

/// Sends `email` as an all-or-nothing change, and gives its revision.
async fn opens(core: &DrasiLib, entry: ObjectEntry) -> anyhow::Result<u64> {
    let request = core.add_reaction("email", entry).all_or_nothing(HOUR);
    let accepted = in_time("the request", async { request.await }).await?;
    assert_eq!(accepted.change.mode, ChangeMode::AllOrNothing);
    Ok(accepted.revision)
}

async fn end_of(core: &DrasiLib, revision: u64) -> anyhow::Result<ChangeEnd> {
    let settled = in_time("the end of the change", core.settled(revision)).await?;
    Ok(settled.ended)
}

/// The instance has `email` with this object, and the change that brought it is over.
async fn has_email(core: &DrasiLib, report: &Report) -> anyhow::Result<()> {
    let revision = opens(core, Email::entry(report)).await?;
    assert_eq!(end_of(core, revision).await?, ChangeEnd::Applied);
    assert_eq!(state(core, "email").await?, LifecycleState::Running);
    Ok(())
}

/// The graph has no node `name`, and no change is open.
async fn is_gone(core: &DrasiLib, name: &str) -> anyhow::Result<()> {
    let gone = core.component(name).await;
    assert!(matches!(gone, Err(DrasiError::NotFound { .. })), "{gone:?}");
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    Ok(())
}

/// The change `revision` was put back because the component `name` failed with `cause`.
async fn failed(core: &DrasiLib, revision: u64, name: &str, cause: &str) -> anyhow::Result<()> {
    match end_of(core, revision).await? {
        ChangeEnd::PutBack {
            revision: back,
            reason:
                PutBackReason::Failed {
                    component,
                    cause: why,
                },
        } => {
            assert_eq!((back, component.as_str()), (revision + 1, name));
            assert!(why.contains(cause), "{why}");
        }
        other => panic!("another end: {other:?}"),
    }
    Ok(())
}

async fn withdraws(core: &DrasiLib, revision: u64) -> anyhow::Result<()> {
    let back = in_time("the withdrawal", core.withdraw(revision)).await?;
    let expected = ChangeEnd::PutBack {
        revision: back,
        reason: PutBackReason::Withdrawn,
    };
    assert_eq!(end_of(core, revision).await?, expected);
    Ok(())
}

async fn waits_for_its_change(core: &DrasiLib, name: &str, change: u64) -> anyhow::Result<()> {
    let component = core.component(name).await?;
    assert_eq!(component.state, LifecycleState::Pending);
    let waits = &component.waiting_for;
    let is_its_change = |wait: &DependencyWait| matches!(wait, DependencyWait::ItsChange { revision } if *revision == change);
    assert!(waits.iter().any(is_its_change), "{waits:?}");
    Ok(())
}

/// [`SHOP`], where `big-orders` has this in its `config`.
fn big_orders_with(config: &str) -> String {
    let inputs = "bootstrap: none, inputs: [orders]";
    let changed = SHOP.replace(inputs, &format!("{inputs}, config: {{ {config} }}"));
    assert_ne!(changed, SHOP);
    changed
}

/// Rule 18: each way to say the word, and each role.
#[tokio::test]
async fn u6_a_request_with_an_object_takes_the_word() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let options = ApplyOptions {
        change_mode: Some(ChangeMode::AllOrNothing),
        ..ApplyOptions::default()
    };
    let reports = [(); 5].map(|()| Report::default());
    let totals = Entry::object(Totals(reports[4].clone()))
        .input("orders")
        .bootstrap(Bootstrap::None);
    let requests = [
        (
            "email",
            core.add_reaction("email", Email::entry(&reports[0]))
                .all_or_nothing(HOUR),
        ),
        (
            "invoice",
            core.add_reaction("invoice", Email::entry(&reports[1]))
                .all_or_nothing_default(),
        ),
        (
            "letter",
            core.add_reaction("letter", Email::entry(&reports[2]))
                .options(options),
        ),
        (
            "returns",
            core.add_source("returns", Orders::entry(&reports[3]))
                .all_or_nothing(HOUR),
        ),
        (
            "totals",
            core.add_continuous_model("totals", totals)
                .all_or_nothing(HOUR),
        ),
    ];
    for ((name, request), report) in requests.into_iter().zip(&reports) {
        let accepted = in_time(name, async { request.await }).await?;
        assert_eq!(accepted.change.mode, ChangeMode::AllOrNothing, "{name}");
        assert_eq!(end_of(&core, accepted.revision).await?, ChangeEnd::Applied);
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
        assert_eq!(report.calls(), ["initialize", "start"], "{name}");
    }
    ended(core).await?;
    for (report, stops) in reports.iter().zip([true, true, true, false, false]) {
        let mut expected = vec!["initialize", "start", "stop", "dispose", "drop"];
        expected.retain(|call| stops || *call != "stop");
        assert_eq!(report.calls(), expected);
    }
    Ok(())
}

/// Rules 40, 57 and 58, `aNewNodeWaitsForItsChange`.
#[tokio::test]
async fn u6_an_added_object_waits_for_its_change() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("initialize");
    let revision = opens(&core, Email::entry(&email)).await?;
    email.has("initialize").await;
    waits_for_its_change(&core, "email", revision).await?;
    assert_eq!(core.status().await?.applied_revision, None);
    assert_eq!(email.calls(), ["initialize"]);
    email.release();
    assert_eq!(end_of(&core, revision).await?, ChangeEnd::Applied);
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(email.calls(), ["initialize", "start"]);
    ended(core).await?;
    let all = ["initialize", "start", "stop", "dispose", "drop"];
    assert_eq!(email.calls(), all);
    Ok(())
}

/// Rule 55, `aFailureWithTheNewSettingsPutsTheChangeBack`.
#[tokio::test]
async fn u6_an_object_whose_initialize_fails_puts_the_change_back() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let email = Report::failing("initialize");
    let revision = opens(&core, Email::entry(&email)).await?;
    failed(&core, revision, "email", "no mail server").await?;
    is_gone(&core, "email").await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);
    ended(core).await
}

/// Rule 55, after the apply has begun.
#[tokio::test]
async fn u6_an_object_whose_start_fails_puts_the_change_back() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let email = Report::failing("start");
    let revision = opens(&core, Email::entry(&email)).await?;
    failed(&core, revision, "email", "no mail server").await?;
    is_gone(&core, "email").await?;
    assert_eq!(core.needs_fixing().await?, []);
    assert_eq!(
        email.calls(),
        ["initialize", "start", "stop", "dispose and erase", "drop"]
    );
    ended(core).await
}

/// Rule 52, `everyOpenChangeHasATimeLimit`.
#[tokio::test(start_paused = true)]
async fn u6_the_time_limit_puts_an_object_back() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let limit = Duration::from_secs(5);
    let email = Report::holding("initialize");
    let began = tokio::time::Instant::now();
    let request = core.add_reaction("email", Email::entry(&email));
    let revision = request.all_or_nothing(limit).await?.revision;
    let expected = ChangeEnd::PutBack {
        revision: revision + 1,
        reason: PutBackReason::TimeLimit,
    };
    assert_eq!(end_of(&core, revision).await?, expected);
    assert!(began.elapsed() >= limit);
    is_gone(&core, "email").await?;
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);
    ended(core).await
}

/// Rule 52, `aWithdrawalPutsTheChangeBack`.
#[tokio::test]
async fn u6_a_withdrawal_puts_an_object_back() -> anyhow::Result<()> {
    // The store `disk` is absent, so nothing is built.
    let core = shop(&Scripts::new()).await?;
    let email = Report::default();
    let entry = Email::entry(&email).state_store("disk");
    let revision = opens(&core, entry).await?;
    let causes = core.needs_fixing().await?;
    assert_eq!(causes.len(), 1, "{causes:?}");
    assert!(email.calls().is_empty());
    withdraws(&core, revision).await?;
    is_gone(&core, "email").await?;
    assert_eq!(email.calls(), ["drop"]);

    // The object is in its `initialize`.
    let email = Report::holding("initialize");
    let revision = opens(&core, Email::entry(&email)).await?;
    email.has("initialize").await;
    withdraws(&core, revision).await?;
    is_gone(&core, "email").await?;
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);
    ended(core).await?;

    // The apply has begun, and the object is in its `start`, which goes on to its end.
    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("start");
    let revision = opens(&core, Email::entry(&email)).await?;
    email.has("start").await;
    in_time("the withdrawal", core.withdraw(revision)).await?;
    email.release();
    let expected = ChangeEnd::PutBack {
        revision: revision + 1,
        reason: PutBackReason::Withdrawn,
    };
    assert_eq!(end_of(&core, revision).await?, expected);
    is_gone(&core, "email").await?;
    assert_eq!(
        email.calls(),
        ["initialize", "start", "stop", "dispose and erase", "drop"]
    );
    ended(core).await
}

/// Rule 45: the program builds another object, and sends another request.
#[tokio::test]
async fn u6_a_new_object_is_taken_after_a_put_back() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let first = Report::failing("initialize");
    let request = core.add_reaction("email", Email::entry(&first));
    let request = request.request_id("first").all_or_nothing(HOUR);
    let revision = in_time("the request", async { request.await })
        .await?
        .revision;
    failed(&core, revision, "email", "no mail server").await?;

    // The ID of the first request has its answer already.
    let repeated = Report::default();
    let request = core.add_reaction("email", Email::entry(&repeated));
    let answer = request.request_id("first").all_or_nothing(HOUR).await?;
    assert_eq!(answer.revision, revision);
    is_gone(&core, "email").await?;
    assert_eq!(repeated.calls(), ["drop"]);

    let second = Report::default();
    has_email(&core, &second).await?;
    push(&scripts.script("orders"), 1).await?;
    second.has("row").await;
    ended(core).await?;
    assert_eq!(first.calls(), ["initialize", "dispose", "drop"]);
    let all = ["initialize", "start", "row", "stop", "dispose", "drop"];
    assert_eq!(second.calls(), all);
    Ok(())
}

/// Rules 9 and 53: a request that is refused lets its object go, and the open change goes on.
#[tokio::test]
async fn u6_a_refused_request_with_the_word_lets_its_object_go() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let late = Report::default();
    let request = core.add_reaction("email", Email::entry(&late));
    let answer = request.all_or_nothing(HOUR).expected_revision(77).await;
    assert!(
        matches!(answer, Err(DrasiError::RevisionConflict { .. })),
        "{answer:?}"
    );
    assert_eq!(late.calls(), ["drop"]);

    let email = Report::holding("initialize");
    let revision = opens(&core, Email::entry(&email)).await?;
    let other = Report::default();
    let request = core.add_reaction("invoice", Email::entry(&other));
    let answer = request.all_or_nothing(HOUR).await;
    assert!(
        matches!(answer, Err(DrasiError::ChangeInProgress { open }) if open == revision),
        "{answer:?}"
    );
    assert_eq!(other.calls(), ["drop"]);
    email.release();
    assert_eq!(end_of(&core, revision).await?, ChangeEnd::Applied);
    ended(core).await?;
    let all = ["initialize", "start", "stop", "dispose", "drop"];
    assert_eq!(email.calls(), all);
    Ok(())
}

/// Rule 34, `removalsAreLast`.
#[tokio::test]
async fn u6_a_removal_of_an_object_is_last() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let email = Report::default();
    has_email(&core, &email).await?;
    let gate = scripts.script("big-orders").hold(Hook::Initialize);
    let change = core.apply(yaml(&big_orders_with("setting: 2"))?);
    let revision = change.all_or_nothing(HOUR).await?.revision;
    entered(&gate).await?;
    push(&scripts.script("orders"), 1).await?;
    email.has("row").await;
    assert_eq!(state(&core, "email").await?, LifecycleState::Running);
    assert_eq!(email.calls(), ["initialize", "start", "row"]);
    gate.release();
    assert_eq!(end_of(&core, revision).await?, ChangeEnd::Applied);
    is_gone(&core, "email").await?;
    let calls = email.calls();
    assert_eq!(
        calls[calls.len() - 3..],
        ["stop", "dispose and erase", "drop"]
    );
    assert_eq!(
        calls.iter().filter(|call| **call == "initialize").count(),
        1
    );
    ended(core).await?;
    assert_eq!(email.calls(), calls);

    // The removal alone.
    let core = shop(&Scripts::new()).await?;
    let email = Report::default();
    has_email(&core, &email).await?;
    let removal = core.remove_component("email").all_or_nothing(HOUR).await?;
    assert_eq!(end_of(&core, removal.revision).await?, ChangeEnd::Applied);
    is_gone(&core, "email").await?;
    ended(core).await?;
    assert_eq!(
        email.calls(),
        ["initialize", "start", "stop", "dispose and erase", "drop"]
    );
    Ok(())
}

/// Rules 34 and 45, `putBackRestoresTheConfiguration`.
#[tokio::test]
async fn u6_a_removal_that_is_put_back_keeps_the_object() -> anyhow::Result<()> {
    for hook in [Hook::Initialize, Hook::Start] {
        let scripts = Scripts::new();
        let core = shop(&scripts).await?;
        let email = Report::default();
        has_email(&core, &email).await?;
        let no_room = Error::permanent("no room");
        scripts.script("audit").fail_next(hook, no_room);
        let (_, audit) = AUDIT.split_once("version: 1\n").expect("the version");
        let change = core.apply(yaml(&format!("{SHOP}{audit}"))?);
        let revision = change.all_or_nothing(HOUR).await?.revision;
        failed(&core, revision, "audit", "no room").await?;
        is_gone(&core, "audit").await?;
        assert_eq!(state(&core, "email").await?, LifecycleState::Running);
        push(&scripts.script("orders"), 1).await?;
        email.has("row").await;
        assert_eq!(email.calls(), ["initialize", "start", "row"]);
        ended(core).await?;
        let all = ["initialize", "start", "row", "stop", "dispose", "drop"];
        assert_eq!(email.calls(), all);
    }
    Ok(())
}

/// Rule 45, `aSuppliedObjectIsNotBuiltAgain`.
#[tokio::test]
async fn u6_an_object_goes_on_beside_a_change_of_others() -> anyhow::Result<()> {
    for is_applied in [true, false] {
        let scripts = Scripts::new();
        let core = shop(&scripts).await?;
        let email = Report::default();
        has_email(&core, &email).await?;
        let big_orders = scripts.script("big-orders");
        if !is_applied {
            big_orders.fail_next(Hook::Start, Error::permanent("no room"));
        }
        let entry = |entry: Entry| entry.setting("keptSetting", 2);
        let change = core.update_component("big-orders", entry);
        let revision = change.all_or_nothing(HOUR).await?.revision;
        match is_applied {
            true => assert_eq!(end_of(&core, revision).await?, ChangeEnd::Applied),
            false => failed(&core, revision, "big-orders", "no room").await?,
        }
        assert_eq!(big_orders.objects().len(), 2);
        assert_eq!(state(&core, "email").await?, LifecycleState::Running);
        assert!(core.component("email").await?.supplied);
        push(&scripts.script("orders"), 1).await?;
        email.has("row").await;
        assert_eq!(email.calls(), ["initialize", "start", "row"]);
        ended(core).await?;
        let all = ["initialize", "start", "row", "stop", "dispose", "drop"];
        assert_eq!(email.calls(), all);
    }
    Ok(())
}

/// `shutdownLeavesNothingStaged`.
#[tokio::test]
async fn u6_a_shutdown_lets_a_staged_object_go() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let waits = Report::default();
    opens(&core, Email::entry(&waits).state_store("disk")).await?;
    ended(core).await?;
    assert_eq!(waits.calls(), ["drop"]);

    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("initialize");
    opens(&core, Email::entry(&email)).await?;
    email.has("initialize").await;
    ended(core).await?;
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);

    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("start");
    opens(&core, Email::entry(&email)).await?;
    email.has("start").await;
    ended(core).await?;
    assert_eq!(
        email.calls(),
        ["initialize", "start", "stop", "dispose", "drop"]
    );
    Ok(())
}

/// A program that drops its last handle has no answer to wait for: the object goes with the
/// driver of the instance.
#[tokio::test]
async fn u6_an_object_of_an_open_change_goes_with_the_last_handle() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let waits = Report::default();
    opens(&core, Email::entry(&waits).state_store("disk")).await?;
    drop(core);
    waits.has("drop").await;
    assert_eq!(waits.calls(), ["drop"]);

    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("initialize");
    opens(&core, Email::entry(&email)).await?;
    email.has("initialize").await;
    drop(core);
    email.has("drop").await;
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);
    Ok(())
}

/// A snapshot and an export are both refused, and name `email`.
async fn holds_email(core: &DrasiLib) {
    let export = core.export_definition(ExportOptions::default()).await;
    let snapshot = in_time("the snapshot", core.save_snapshot("held")).await;
    for answer in [export.map(|_| ()), snapshot.map(|_| ())] {
        assert!(
            matches!(&answer, Err(DrasiError::HoldsSuppliedObject { components })
                if *components == ["email"]),
            "{answer:?}"
        );
    }
}

/// `noSnapshotWithASuppliedObject`: the accepted configuration has no `email` any more, and
/// the graph has its node and its object until the change is applied.
#[tokio::test]
async fn u8_no_snapshot_while_a_removed_object_is_there() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = shop(&scripts).await?;
    let email = Report::holding("dispose and erase");
    has_email(&core, &email).await?;
    let gate = scripts.script("big-orders").hold(Hook::Initialize);
    let change = core.apply(yaml(&big_orders_with("setting: 2"))?);
    let revision = change.all_or_nothing(HOUR).await?.revision;
    entered(&gate).await?;
    let entry = core.component_entry("email");
    assert!(matches!(entry, Err(DrasiError::NotFound { .. })));
    holds_email(&core).await;

    // The change is applied, and the object is not gone yet.
    gate.release();
    email.has("dispose and erase").await;
    let export = core.export_definition(ExportOptions::default()).await;
    assert!(
        matches!(export, Err(DrasiError::HoldsSuppliedObject { .. })),
        "{export:?}"
    );
    email.release();
    assert_eq!(end_of(&core, revision).await?, ChangeEnd::Applied);
    core.export_definition(ExportOptions::default()).await?;
    core.save_snapshot("after").await?;
    ended(core).await?;
    let calls = email.calls();
    assert_eq!(calls.iter().filter(|call| **call == "drop").count(), 1);
    Ok(())
}

/// The object of an open change that adds it counts too, and one that was put back does not.
#[tokio::test]
async fn u8_no_snapshot_while_an_added_object_is_there() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let email = Report::holding("initialize");
    let revision = opens(&core, Email::entry(&email)).await?;
    email.has("initialize").await;
    holds_email(&core).await;
    withdraws(&core, revision).await?;
    core.export_definition(ExportOptions::default()).await?;
    core.save_snapshot("after").await?;
    assert_eq!(email.calls(), ["initialize", "dispose", "drop"]);
    ended(core).await
}

/// Rule 47, in either mode: without the word nothing changes, and with it the object is taken.
#[tokio::test]
async fn u7_a_keeping_instance_takes_an_object_with_the_word_only() -> anyhow::Result<()> {
    for is_whole in [false, true] {
        let core = builder(&Scripts::new(), SHOP)
            .with_configuration_store(Arc::new(KeptStore::default()))
            .build()
            .await?;
        core.start().await?;
        settle(&core).await?;
        let before = core.configuration()?.revision;
        for ends_the_keeping in [false, true] {
            let email = Report::default();
            let mut request = core.add_reaction("email", Email::entry(&email));
            if is_whole {
                request = request.all_or_nothing(HOUR);
            }
            if ends_the_keeping {
                assert_eq!(request.ending_persistence().await?.revision, before + 1);
                settle(&core).await?;
                assert_eq!(state(&core, "email").await?, LifecycleState::Running);
                assert_eq!(email.calls(), ["initialize", "start"]);
            } else {
                let answer = request.await;
                assert!(
                    matches!(&answer, Err(DrasiError::WouldEndPersistence { component })
                        if component == "email"),
                    "{answer:?}"
                );
                assert_eq!(core.configuration()?.revision, before);
                assert_eq!(core.status().await?.change, ChangeStatus::Settled);
                assert_eq!(email.calls(), ["drop"]);
            }
        }
        ended(core).await?;
    }
    Ok(())
}

/// Rule 18: values that become permanent change no object, so the change is carried out as it
/// is.
#[tokio::test]
async fn u6_permanent_values_take_the_word() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let text = format!(
        "{}parameters: {{ LIMIT: {{ default: 7 }} }}\n",
        big_orders_with("setting: '${param:LIMIT}'")
    );
    let core = builder(&scripts, &text).build().await?;
    core.start().await?;
    settle(&core).await?;
    let revision = core.configuration()?.revision;
    let permanent = || Request::make_permanent(PermanentValues::All);
    let preview = core.preview(permanent()).all_or_nothing(HOUR).await?;
    assert_eq!(preview.change.mode, ChangeMode::AllOrNothing);
    assert_eq!(preview.loses, []);
    assert_eq!(core.configuration()?.revision, revision);

    let change = core.apply(permanent()).all_or_nothing(HOUR).await?;
    assert_eq!(change.revision, revision + 1);
    assert_eq!(change.change.mode, ChangeMode::AllOrNothing);
    assert_eq!(end_of(&core, change.revision).await?, ChangeEnd::Applied);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    let desired = core.configuration()?.desired;
    assert!(desired.configuration.references.is_empty());
    assert!(desired.parameters.is_empty());
    for name in ["orders", "big-orders"] {
        assert_eq!(state(&core, name).await?, LifecycleState::Running, "{name}");
        let script = scripts.script(name);
        assert_eq!((script.objects().len(), script.count(Hook::Stop)), (1, 0));
    }
    ended(core).await
}

/// Rule 16: when there is no such value the request changes nothing, and opens nothing.
#[tokio::test]
async fn u6_no_permanent_values_open_no_change() -> anyhow::Result<()> {
    let core = shop(&Scripts::new()).await?;
    let revision = core.configuration()?.revision;
    let request = core.apply(Request::make_permanent(PermanentValues::All));
    let answer = request.all_or_nothing(HOUR).await?;
    assert_eq!(
        (answer.revision, answer.change.operations),
        (revision, vec![])
    );
    assert_eq!(core.configuration()?.revision, revision);
    assert_eq!(core.status().await?.change, ChangeStatus::Settled);
    ended(core).await
}
