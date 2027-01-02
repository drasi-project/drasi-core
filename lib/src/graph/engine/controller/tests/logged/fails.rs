// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store of a logged graph fails, and the process lives on (L4, LG4, T2). No component has
//! failed: each waits for `disk`, and the graph goes on with what `disk` has.

use drasi_contracts::contract::StopMode;
use drasi_scripted_components::With;

use super::{
    losses::counting,
    room::{Failures, RETURNS},
    *,
};
use crate::status::{ChangeEnd, Fix, PutBackReason};

const HAS_FAILED: &str = "the store of the graph has failed";

impl Shop {
    /// Everything runs, and the graph has nothing to do. It rests too while it waits for the store,
    /// which can fail only now.
    async fn runs(&self, core: &DrasiLib) {
        let runs = async {
            loop {
                all_are(core, LifecycleState::Running).await;
                core.idle().await.unwrap();
                if core.needs_fixing().await.unwrap().is_empty() {
                    return;
                }
            }
        };
        in_time(runs).await;
    }

    /// `orders` sends an order, and this is whether the graph has accepted it.
    async fn accepts(&self, name: &str) -> bool {
        let out = self.scripts.script("orders").outputs().await.unwrap();
        let sent = in_time(async { out.push("out", order(name)).await }).await;
        sent.is_ok()
    }

    /// The store fails at the order that comes now.
    async fn fails_at_an_order(&self) {
        self.disk.fail_write(1);
        assert!(!self.accepts("lost").await);
    }

    /// How often this component was built, and how often it was told `stop` with `Abort`, `stop`,
    /// and `dispose`.
    fn objects_of(&self, name: &str) -> [usize; 4] {
        let script = self.scripts.script(name);
        let calls = script.calls();
        let aborts = calls
            .iter()
            .filter(|it| it.with == With::Stop(StopMode::Abort));
        let count = |hook| script.count(hook);
        [count(Hook::Build), aborts.count(), count(Hook::Stop), count(Hook::Dispose)]
    }
}

/// One write fails: the disk is full for a moment. Each old object is told once that it goes, and
/// `big-orders` counts on. The index of a query is in the log that is gone, so its `dispose` can
/// fail: that holds nothing back (LG4).
#[tokio::test(start_paused = true)]
async fn l4_a_store_that_fails_fails_no_component() {
    for dispose_fails in [false, true] {
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        shop.runs(&core).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        if dispose_fails {
            let error = Error::permanent("its index is gone");
            let big_orders = shop.scripts.script("big-orders");
            big_orders.fail_next(Hook::Dispose, error);
        }
        let failures = Failures::of(&core);
        shop.fails_at_an_order().await;
        all_wait(&core, HAS_FAILED).await;

        shop.runs(&core).await;
        for name in NAMES {
            assert_eq!(shop.objects_of(name), [2, 1, 1, 1], "{name}");
        }
        shop.sends("second", 2).await;
        assert_eq!(shop.counts(), [1, 2]);
        failures.are_none();
        shut_down(core).await;
    }
}

/// The program keeps the `Outputs` of `orders`, and with them the runner that has ended. That does not
/// hold the log open, so the graph comes back. The old `Outputs` send nothing more.
#[tokio::test(start_paused = true)]
async fn l4_an_old_handle_does_not_hold_the_log_open() {
    let shop = Shop::that_counts();
    let core = shop.starts().await;
    shop.runs(&core).await;
    let old = shop.scripts.script("orders").outputs().await.unwrap();
    shop.fails_at_an_order().await;
    shop.runs(&core).await;
    shop.sends("first", 1).await;
    let late = in_time(async { old.push("out", order("late")).await }).await;
    assert!(late.is_err());
    in_time(core.idle()).await.unwrap();
    assert_eq!(shop.counts(), [1]);
    shut_down(core).await;
}

/// Two orders, and between them a stop, a start and new settings. Each write of that fails once.
/// No accepted order is lost, and no count comes for two orders.
#[tokio::test(start_paused = true)]
async fn l4_the_graph_goes_on_from_each_write_that_fails() {
    for steps_behind in [0, 2] {
        for write in 1.. {
            let what = format!("write {write}, {steps_behind} behind");
            let mut shop = Shop::that_counts();
            shop.text = components(KIND) + DISK + &logged(steps_behind);
            let core = shop.starts().await;
            shop.runs(&core).await;
            let failures = Failures::of(&core);
            let before = shop.disk.writes();
            shop.disk.fail_write(write);

            let mut accepted = usize::from(shop.accepts("first").await);
            shop.runs(&core).await;
            in_time(core.stop_component("big-orders")).await.unwrap();
            in_time(core.start_component("big-orders")).await.unwrap();
            shop.runs(&core).await;
            applied(&core, &counting("keptSetting: 2")).await;
            shop.runs(&core).await;
            accepted += usize::from(shop.accepts("second").await);
            shop.runs(&core).await;

            let mut counts = shop.counts();
            // A reaction gets a record again when the store does not have its step.
            counts.dedup();
            let in_order: Vec<_> = (1..).take(counts.len()).collect();
            assert_eq!(counts, in_order, "{what}");
            assert!((accepted..=2).contains(&counts.len()), "{what}: {counts:?}");
            assert!(accepted >= 1, "{what}");
            failures.are_none();
            let writes = shop.disk.writes() - before;
            shut_down(core).await;
            if writes < write {
                assert!(write > 4, "{what}");
                break;
            }
        }
    }
}

/// `email` has failed, and nobody has repaired it. It has another object when `disk` is back, and
/// nothing of the failure is left.
#[tokio::test(start_paused = true)]
async fn lg4_no_failure_outlives_a_store_that_failed() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    shop.runs(&core).await;
    let email = shop.scripts.script("email");
    email.fail_step(1, Error::permanent("no such address"));
    push(&shop.scripts, "first").await;
    wait_state(&core, "email", LifecycleState::Failed).await;
    shop.fails_at_an_order().await;
    all_wait(&core, HAS_FAILED).await;

    shop.runs(&core).await;
    // It gets the record that it has not processed.
    email.wait_records(1).await.unwrap();
    assert_eq!(email.received().last().unwrap().id(), "first");
    shut_down(core).await;
}

/// The disk stays full: no write succeeds, and each new graph has one to make. Each component has
/// another generation with each try.
#[tokio::test(start_paused = true)]
async fn t2_a_store_that_stays_full_is_tried_less_often() {
    let shop = Shop::new(KIND);
    for write in 1..=1000 {
        shop.disk.fail_write(write);
    }
    let core = shop.starts().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    all_wait(&core, HAS_FAILED).await;
    let generation = handle(&core, "big-orders").observed().unwrap().generation;
    let tries = generation.0 as usize / NAMES.len();
    assert!((5..=15).contains(&tries), "{tries} tries in a minute");
    shut_down(core).await;
}

/// The store fails while a component gets another object, while one stops or starts, and while one
/// gets a live setting. It is at the hook then.
#[tokio::test(start_paused = true)]
async fn p5_a_store_that_fails_during_a_start_fails_nobody() {
    for (hook, config) in [
        (Hook::Initialize, "keptSetting: 2"),
        (Hook::Start, "keptSetting: 2"),
        (Hook::Stop, ""),
        (Hook::Start, ""),
        (Hook::SettingsChanged, "liveSetting: 2"),
    ] {
        let what = format!("{hook:?}, {config}");
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        shop.runs(&core).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        let failures = Failures::of(&core);
        let changes = async {
            if config.is_empty() {
                core.stop_component("big-orders").await.unwrap();
                let _ = core.start_component("big-orders").await.unwrap();
            } else {
                applied(&core, &counting(config)).await;
            }
        };
        let fails = async {
            let gate = shop.scripts.script("big-orders").hold(hook);
            gate.entered().await.unwrap();
            shop.fails_at_an_order().await;
            gate.release();
        };
        in_time(async { tokio::join!(fails, changes) }).await;
        shop.runs(&core).await;
        shop.sends("second", 2).await;
        assert_eq!(shop.counts(), [1, 2], "{what}");
        failures.are_none();
        shut_down(core).await;
    }
}

/// `disk` does not answer while a change adds `audit`, so there is no room for its connection, and
/// then `disk` has failed. The connection comes with all others when `disk` is back.
#[tokio::test(start_paused = true)]
async fn lg4_a_connection_that_had_no_room_comes_with_the_store() {
    let shop = Shop::that_counts();
    let core = shop.starts().await;
    shop.runs(&core).await;
    let failures = Failures::of(&core);
    let write = shop.disk.hold_write();
    shop.disk.fail_write(1);
    let out = shop.scripts.script("orders").outputs().await.unwrap();
    let lost = tokio::spawn(async move { out.push("out", order("lost")).await });
    in_time(write.entered()).await.unwrap();
    shop.has_no_room(&core).await;
    let audit = "version: 1
reactions: { audit: { kind: test.reaction/scripted, inputs: [orders], bootstrap: none } }";
    let change = core.apply(Request::merge(yaml(audit))).await.unwrap();
    // The graph has nothing more to do.
    tokio::time::sleep(Duration::from_secs(1)).await;
    write.release();
    assert!(in_time(lost).await.unwrap().is_err());

    in_time(core.settled(change.revision)).await.unwrap();
    shop.runs(&core).await;
    wait_state(&core, "audit", LifecycleState::Running).await;
    shop.sends("first", 1).await;
    shop.scripts.script("audit").wait_records(1).await.unwrap();
    failures.are_none();
    shut_down(core).await;
}

/// `email` gets `returns` as one more input, and its new object is in `initialize` when the store
/// fails. So the connection waited for that object, and it comes with all others.
#[tokio::test(start_paused = true)]
async fn lg4_a_connection_of_a_new_object_comes_with_the_store() {
    let mut shop = Shop::that_counts();
    shop.text = shop.text.replacen("sources: {", RETURNS, 1);
    let core = shop.starts().await;
    shop.runs(&core).await;
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    let failures = Failures::of(&core);
    let email = shop.scripts.script("email");
    let initialize = email.hold(Hook::Initialize);
    let change = "version: 1
reactions:
  email:
    kind: test.reaction/scripted
    config: { inputs: [in, more] }
    inputs: [{ from: big-orders, toPort: in }, { from: returns, toPort: more }]
    bootstrap: none
";
    let change = core.apply(Request::merge(yaml(change))).await.unwrap();
    initialize.entered().await.unwrap();
    shop.fails_at_an_order().await;
    initialize.release();

    in_time(core.settled(change.revision)).await.unwrap();
    shop.runs(&core).await;
    for (records, source) in [(2, "orders"), (3, "returns")] {
        let out = shop.scripts.script(source).outputs().await.unwrap();
        out.push("out", order(source)).await.unwrap();
        email.wait_records(records).await.unwrap();
    }
    failures.are_none();
    shut_down(core).await;
}

/// Somebody waits with `idle` while `email` works, and the store fails. The instance lives on, so the
/// answer is that the graph has nothing to do, and not that it has ended.
#[tokio::test(start_paused = true)]
async fn l4_idle_goes_on_when_the_store_fails() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    shop.runs(&core).await;
    let step = shop.scripts.script("email").hold_step();
    push(&shop.scripts, "first").await;
    step.entered().await.unwrap();
    let waits = {
        let core = core.clone();
        tokio::spawn(async move { core.idle().await })
    };
    // It waits, and the graph has nothing more to do.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!waits.is_finished());
    shop.fails_at_an_order().await;
    step.release();
    in_time(waits).await.unwrap().unwrap();
    shop.runs(&core).await;
    shut_down(core).await;
}

/// What a host reads of `disk`: how many steps it does not have, or why it is not there.
#[tokio::test(start_paused = true)]
async fn l2_status_says_how_far_the_store_is_behind() {
    let behind = async |core: &DrasiLib| core.status().await.unwrap().steps_behind;
    let mut shop = Shop::new(KIND);
    shop.text = components(KIND) + DISK + &logged(2);
    let core = shop.starts().await;
    shop.runs(&core).await;
    assert_eq!(behind(&core).await, Some(0));
    let gate = shop.disk.hold_stored();
    let out = shop.scripts.script("orders").outputs().await.unwrap();
    let sends = tokio::spawn(async move {
        for name in ["first", "second", "third"] {
            out.push("out", order(name)).await.unwrap();
        }
    });
    gate.entered().await.unwrap();
    // The clock goes on only when the graph has nothing to do.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(behind(&core).await, Some(2));
    gate.release();
    sends.await.unwrap();
    shop.runs(&core).await;
    assert_eq!(behind(&core).await, Some(0));

    shop.fails_at_an_order().await;
    all_wait(&core, HAS_FAILED).await;
    let status = core.status().await.unwrap();
    assert_eq!(status.steps_behind, None);
    assert_eq!(status.needs_fixing[0].fix, Fix::ProvideResource);
    shop.runs(&core).await;
    assert_eq!(behind(&core).await, Some(0));
    shut_down(core).await;

    let (_, store) = scripted_disk();
    let core = started(&Scripts::new(), store, &components(KIND)).await;
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(behind(&core).await, None);
    shut_down(core).await;
}

/// An all-or-nothing change gives `big-orders` another setting, and adds `returns`, whose
/// `initialize` or `start` goes on when the store fails: the change is prepared then, or applied. It
/// goes back, and the reason is the store. No component has failed. What `big-orders` has counted
/// stays, unless the change has thrown it away.
#[tokio::test(start_paused = true)]
async fn u56_an_open_change_ends_when_the_store_fails() {
    for (hook, config, next) in [
        (Hook::Initialize, "keptSetting: 2", 2),
        (Hook::Initialize, "setting: 2", 2),
        (Hook::Start, "keptSetting: 2", 2),
        (Hook::Start, "setting: 2", 1),
        (Hook::Start, "liveSetting: 2", 2),
    ] {
        let what = format!("{hook:?}, {config}");
        let shop = Shop::that_counts();
        let core = shop.starts().await;
        shop.runs(&core).await;
        shop.sends("first", 1).await;
        in_time(core.idle()).await.unwrap();
        let failures = Failures::of(&core);
        let gate = shop.scripts.script("returns").hold(hook);
        let change = counting(config).replacen("sources: {", RETURNS, 1);
        let change = core.apply(Request::merge(yaml(&change)));
        let change = change.all_or_nothing(Duration::from_secs(600));
        let change = in_time(change.into_future()).await.unwrap();
        gate.entered().await.unwrap();
        // The graph has nothing more to do.
        tokio::time::sleep(Duration::from_secs(1)).await;
        shop.fails_at_an_order().await;
        gate.release();

        let ended = in_time(core.settled(change.revision)).await.unwrap().ended;
        let is_for_the_store = match &ended {
            ChangeEnd::PutBack { reason, .. } => {
                matches!(reason, PutBackReason::StoreFailed { .. })
            }
            _ => false,
        };
        assert!(is_for_the_store, "{what}: {ended:?}");
        shop.runs(&core).await;
        assert!(core.component("returns").await.is_err(), "{what}");
        let specification = core.configuration().unwrap().desired;
        let specification = serde_json::to_string(&specification.topology).unwrap();
        assert!(!specification.contains("etting"), "{what}");
        shop.sends("second", 2).await;
        assert_eq!(shop.counts(), [1, next], "{what}");
        failures.are_none();
        shut_down(core).await;
    }
}

/// `email` was stopped or has failed, and then it lost its place. The store does not answer, so the
/// runner has no room for a start of it. A start and a retry of `email`, and a start of the
/// instance, are answered at the limit of a start: the graph has taken them. When the store goes on
/// before that, the answer says what the start has come to (G9).
#[tokio::test(start_paused = true)]
async fn p9_a_start_is_answered_while_the_store_is_behind() {
    for (asked, goes_on) in ["start", "retry", "instance"]
        .into_iter()
        .flat_map(|asked| [(asked, false), (asked, true)])
    {
        let what = format!("{asked}, {goes_on}");
        let mut shop = Shop::new(&format!("{KIND}, ports: {{ out: {{ buffer: 2 }} }}"));
        shop.text = shop.text.replacen("sources: {", RETURNS, 1);
        shop.text += "instance: { activationTimeoutMs: 5000 }
";
        let core = shop.starts().await;
        shop.runs(&core).await;
        if asked == "retry" {
            let email = shop.scripts.script("email");
            email.fail_step(1, Error::permanent("no such address"));
            push(&shop.scripts, "0").await;
            wait_state(&core, "email", LifecycleState::Failed).await;
        } else {
            in_time(core.stop_component("email")).await.unwrap();
        }
        for name in ["1", "2", "3", "4"] {
            push(&shop.scripts, name).await;
        }
        if asked == "instance" {
            in_time(core.stop()).await.unwrap();
            // It is to run with the instance.
            in_time(core.start_component("email")).await.unwrap();
        }
        in_time(core.idle()).await.unwrap();
        let leaves = Request::merge(yaml("version: 1")).remove("returns");
        let (_, answer) = shop.changes_at_a_full_line(&core, "returns", leaves).await;

        let began = tokio::time::Instant::now();
        let asks = async {
            let answer = match asked {
                "start" => core.start_component("email").await.map(drop),
                "retry" => core.retry_component("email").await.map(drop),
                _ => core.start().await,
            };
            (answer, began.elapsed().as_secs())
        };
        let store = async {
            if goes_on {
                tokio::time::sleep(Duration::from_secs(2)).await;
                answer.release();
            }
        };
        let ((said, after), ()) = in_time(async { tokio::join!(asks, store) }).await;
        if goes_on {
            let error = format!("{:?}", said.expect_err(&what));
            assert!(error.contains("too slow"), "{what}: {error}");
            assert_eq!(after, 2, "{what}");
        } else {
            said.expect(&what);
            assert_eq!(after, 5, "{what}");
            assert_eq!(core.status().await.unwrap().steps_behind, Some(1), "{what}");
            answer.release();
        }
        // The state says it too.
        wait_state(&core, "email", LifecycleState::Failed).await;
        shut_down(core).await;
    }
}

/// `email` is removed, and its `dispose` has failed: a person is to ask for it again. That failure
/// does not outlive the store either (LG4): `email` leaves, and nobody waits for it.
#[tokio::test(start_paused = true)]
async fn lg4_a_removal_goes_on_when_the_store_is_back() {
    let shop = Shop::that_counts();
    let core = shop.starts().await;
    shop.runs(&core).await;
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    let email = shop.scripts.script("email");
    email.fail_next(Hook::Dispose, Error::permanent("no answer"));
    let leaves = Request::merge(yaml("version: 1")).remove("email");
    let change = core.apply(leaves).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "email", LifecycleState::Disposing).await;
    shop.fails_at_an_order().await;

    for name in ["orders", "big-orders"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    in_time(core.settled(change.revision)).await.unwrap();
    assert!(core.component("email").await.is_err());
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    shut_down(core).await;
}
