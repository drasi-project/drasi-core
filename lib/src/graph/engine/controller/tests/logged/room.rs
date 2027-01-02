// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change comes while `disk` is as far behind the graph as it may be (L2). What the runner has
//! no room for is done when the store has gone on (LG1), the graph is Changing until then (P12),
//! and nobody fails because of it.

use drasi_graph_runner::Switch;

use super::*;
use crate::{management::ApplyOutcome, status::Started};

const AUDIT: &str = "version: 1
reactions: { audit: { kind: test.reaction/scripted, inputs: [big-orders], bootstrap: none } }";

/// A source beside `orders`.
pub(super) const RETURNS: &str = "sources: { returns: { kind: test.source/scripted },";

/// Every failure of a component that the graph publishes, as (component, failure).
pub(super) struct Failures {
    seen: Arc<Mutex<Vec<String>>>,
    looks: tokio::task::JoinHandle<()>,
}

impl Failures {
    pub(super) fn of(core: &DrasiLib) -> Self {
        let seen = Arc::<Mutex<Vec<String>>>::default();
        let mut publications = core.graph_control().unwrap().subscribe_registry();
        let notes = seen.clone();
        let looks = tokio::spawn(async move {
            loop {
                let now = publications.borrow_and_update().observed.clone();
                let failed = now.components.iter().filter_map(|(id, component)| {
                    let cause = &component.failure.as_ref()?.cause;
                    Some(format!("{id}: {cause}"))
                });
                notes.lock_recover().extend(failed);
                if publications.changed().await.is_err() {
                    return;
                }
            }
        });
        Self { seen, looks }
    }

    pub(super) fn are_none(&self) {
        let seen = self.seen.lock_recover();
        assert!(seen.is_empty(), "{seen:?}");
    }
}

impl Drop for Failures {
    fn drop(&mut self) {
        self.looks.abort();
    }
}

impl Shop {
    /// Makes this change. What the `dispose` of `leaves` writes takes the one place of the line,
    /// and the store answers when the gate opens. So the graph commits the change while the line
    /// is full.
    pub(super) async fn changes_at_a_full_line(
        &self,
        core: &DrasiLib,
        leaves: &str,
        change: Request,
    ) -> (ApplyOutcome, Gate) {
        let dispose = self.scripts.script(leaves).hold(Hook::Dispose);
        let change = in_time(core.apply(change).into_future()).await.unwrap();
        in_time(dispose.entered()).await.unwrap();
        let answer = self.disk.hold_stored();
        dispose.release();
        in_time(answer.entered()).await.unwrap();
        self.has_no_room(core).await;
        (change, answer)
    }

    /// An order of this source takes the one place of the line, and the store answers when the gate
    /// opens.
    pub(super) async fn an_order_is_written(&self, core: &DrasiLib, source: &str) -> Gate {
        let answer = self.disk.hold_stored();
        let out = self.scripts.script(source).outputs().await.unwrap();
        tokio::spawn(async move { out.push("out", order("first")).await });
        in_time(answer.entered()).await.unwrap();
        self.has_no_room(core).await;
        answer
    }

    /// The clock goes on only when the graph has nothing to do.
    pub(super) async fn has_no_room(&self, core: &DrasiLib) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(line(core).unwrap().not_stored, 1);
    }
}

fn is_in_the_flow(core: &DrasiLib, id: &ComponentId) -> bool {
    let graph = core.graph_control().unwrap();
    graph.registry_snapshot().flow.flow_of(id).is_some()
}

pub(super) async fn is_changing(core: &DrasiLib) -> bool {
    core.status().await.unwrap().change == ChangeStatus::Changing
}

/// `email` leaves, alone or while `audit` comes.
#[tokio::test(start_paused = true)]
async fn lg1_p12_a_change_goes_on_when_the_store_does() {
    for adds in [false, true] {
        let shop = Shop::new(KIND);
        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let email = handle(&core, "email").id().clone();
        let failures = Failures::of(&core);
        let more = if adds { AUDIT } else { "version: 1" };
        let change = Request::merge(yaml(more)).remove("email");
        let (change, answer) = shop.changes_at_a_full_line(&core, "email", change).await;
        assert!(is_changing(&core).await, "{adds}");

        answer.release();
        in_time(core.settled(change.revision)).await.unwrap();
        assert!(!is_in_the_flow(&core, &email), "{adds}");
        failures.are_none();
        if adds {
            wait_state(&core, "audit", LifecycleState::Running).await;
            push(&shop.scripts, "first").await;
            let audit = shop.scripts.script("audit");
            audit.wait_records(1).await.unwrap();
        }
        // The clock goes on, so the graph has nothing to do any more.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!is_changing(&core).await, "{adds}");
        shut_down(core).await;
    }
}

/// `email` was too slow, and `big-orders` was stopped and has lost its place since. So it has no
/// state to give before its own next start, and `email` waits for that (B2). The start of `email` is
/// two writes, and the store is behind at the first. It has an answer, and the graph is at rest.
#[tokio::test(start_paused = true)]
async fn p12_a_start_has_an_answer_while_a_sender_has_no_state() {
    let mut shop = Shop::new(KIND);
    shop.text = format!(
        "version: 1
sources: {{ orders: {{ kind: test.source/scripted, ports: {{ out: {{ buffer: 2 }} }} }} }}
continuousModels: {{ big-orders: {{ {KIND}, inputs: [orders], ports: {{ out: {{ buffer: 1 }} }} }} }}
reactions: {{ email: {{ kind: test.reaction/scripted, inputs: [big-orders] }} }}
{DISK}{}",
        logged(0)
    );
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    let step = shop.scripts.script("email").hold_step();
    for name in ["first", "second"] {
        push(&shop.scripts, name).await;
    }
    wait_state(&core, "email", LifecycleState::Failed).await;
    step.release();
    in_time(core.stop_component("big-orders")).await.unwrap();
    for name in ["third", "fourth", "fifth"] {
        push(&shop.scripts, name).await;
    }
    in_time(core.idle()).await.unwrap();

    let answer = shop.disk.hold_stored();
    let start = core.start_component("email");
    let store = async {
        answer.entered().await.unwrap();
        // The graph has looked at the start before the store goes on.
        shop.has_no_room(&core).await;
        answer.release();
    };
    let (started, ()) = in_time(async { tokio::join!(start, store) }).await;
    assert!(matches!(started, Ok(Started::Running)), "{started:?}");
    in_time(core.idle()).await.unwrap();
    let email = core.component_metrics("email").await.unwrap();
    assert_eq!(email.inputs[0].position, None);
    shut_down(core).await;
}

/// `email` waits for `big-orders`, which comes now. It can get a new object with the same change.
#[tokio::test(start_paused = true)]
async fn lg1_a_connection_that_waits_for_room_fails_nobody() {
    for has_another_object in [false, true] {
        let mut shop = Shop::new(KIND);
        let big_orders = format!(
            "continuousModels: {{ big-orders: {{ {KIND}, inputs: [orders], bootstrap: none }} }}\n"
        );
        shop.text = shop.text.replacen(&big_orders, "", 1);
        let core = shop.starts().await;
        wait_state(&core, "orders", LifecycleState::Running).await;
        wait_state(&core, "email", LifecycleState::Blocked).await;
        in_time(core.idle()).await.unwrap();
        let failures = Failures::of(&core);
        let answer = shop.an_order_is_written(&core, "orders").await;
        let setting = "reactions: { email: { kind: test.reaction/scripted, \
                       config: { setting: 2 }, inputs: [big-orders], bootstrap: none } }";
        let setting = if has_another_object { setting } else { "" };
        let change = format!("version: 1\n{big_orders}{setting}");
        let change = core.apply(Request::merge(yaml(&change))).await.unwrap();
        shop.has_no_room(&core).await;
        assert!(is_changing(&core).await);
        wait_state(&core, "email", LifecycleState::Blocked).await;
        wait_state(&core, "big-orders", LifecycleState::Pending).await;

        answer.release();
        in_time(core.settled(change.revision)).await.unwrap();
        all_are(&core, LifecycleState::Running).await;
        failures.are_none();
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        let objects = 1 + usize::from(has_another_object);
        assert_eq!(shop.scripts.script("email").count(Hook::Build), objects);
        shop.sends("second", 1).await;
        shut_down(core).await;
    }
}

/// `orders` has left, and comes back with the change that removes `email`.
#[tokio::test(start_paused = true)]
async fn lg1_p5_a_sender_is_back_while_the_store_is_behind() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    let orders = handle(&core, "orders").id().clone();
    let leaves = Request::merge(yaml("version: 1")).remove("orders");
    let change = core.apply(leaves).await.unwrap();
    in_time(core.settled(change.revision)).await.unwrap();
    wait_state(&core, "big-orders", LifecycleState::Blocked).await;
    let failures = Failures::of(&core);

    let back = "version: 1\nsources: { orders: { kind: test.source/scripted } }";
    let change = Request::merge(yaml(back)).remove("email");
    let (change, answer) = shop.changes_at_a_full_line(&core, "email", change).await;
    let big_orders = shop.scripts.script("big-orders");
    assert_eq!(big_orders.count(Hook::Start), 1);
    answer.release();
    in_time(core.settled(change.revision)).await.unwrap();
    for name in ["orders", "big-orders"] {
        wait_state(&core, name, LifecycleState::Running).await;
    }
    assert!(!is_in_the_flow(&core, &orders));
    failures.are_none();
    push(&shop.scripts, "second").await;
    big_orders.wait_records(2).await.unwrap();
    assert_eq!(big_orders.count(Hook::Build), 1);
    shut_down(core).await;
}

/// `orders` could not be built. It gets another buffer, and with it another place in the flow.
#[tokio::test(start_paused = true)]
async fn lg1_a_component_with_other_sizes_waits_for_room() {
    // `big-orders` has never run, so the change stops nothing, and the graph commits it at once.
    let mut shop = Shop::new(&format!("{KIND}, autoStart: false"));
    shop.text = shop.text.replacen("sources: {", RETURNS, 1);
    let orders = shop.scripts.script("orders");
    let refuses = Error::permanent("this buffer is too small");
    orders.fail_next(Hook::Build, refuses);
    let core = builder(&shop.scripts, shop.store.clone(), &shop.text);
    let core = shop.starts_in_part(core).await;
    wait_state(&core, "orders", LifecycleState::CreationFailed).await;
    in_time(core.idle()).await.unwrap();
    let answer = shop.an_order_is_written(&core, "returns").await;
    let buffer = "version: 1
sources: { orders: { kind: test.source/scripted, ports: { out: { buffer: 50 } } } }";
    let change = core.apply(Request::merge(yaml(buffer))).await.unwrap();
    shop.has_no_room(&core).await;
    wait_state(&core, "orders", LifecycleState::Pending).await;
    assert!(is_changing(&core).await);
    let failures = Failures::of(&core);

    answer.release();
    in_time(core.settled(change.revision)).await.unwrap();
    in_time(core.start_component("big-orders")).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    failures.are_none();
    assert_eq!(orders.count(Hook::Build), 2);
    order_reaches_email(&shop.scripts, "second").await;
    shut_down(core).await;
}

/// `big-orders` has never run, because `stock` is absent. A change takes `stock` and `returns` out
/// of its inputs, so it starts, and it reads nothing of `returns`.
#[tokio::test(start_paused = true)]
async fn lg1_k2_an_input_that_goes_has_gone_before_its_reader_starts() {
    let reads = |names: &[&str]| {
        let inputs = names.iter();
        let inputs: Vec<_> = inputs
            .map(|it| format!("{{ from: {it}, toPort: {it} }}"))
            .collect();
        let ports = "config: { inputs: [orders, returns, stock] }";
        let entry = components(&format!("{KIND}, {ports}"));
        entry.replacen(
            "inputs: [orders], bootstrap",
            &format!("inputs: [{}], bootstrap", inputs.join(", ")),
            1,
        )
    };
    let mut shop = Shop::new(KIND);
    shop.text = reads(&["orders", "returns", "stock"]).replacen("sources: {", RETURNS, 1)
        + DISK
        + &logged(0);
    let core = shop.starts().await;
    wait_state(&core, "returns", LifecycleState::Running).await;
    wait_state(&core, "big-orders", LifecycleState::Blocked).await;
    in_time(core.idle()).await.unwrap();
    let answer = shop.an_order_is_written(&core, "orders").await;
    let change = Request::merge(yaml(&reads(&["orders"])));
    let change = core.apply(change).await.unwrap();
    shop.has_no_room(&core).await;
    answer.release();
    in_time(core.settled(change.revision)).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    let out = shop.scripts.script("returns").outputs().await.unwrap();
    in_time(async { out.push("out", order("back")).await })
        .await
        .unwrap();
    order_reaches_email(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    let got = shop.scripts.script("big-orders").received();
    let got: Vec<_> = got.iter().map(|change| change.id().to_owned()).collect();
    assert_eq!(got, ["second"]);
    shut_down(core).await;
}

/// The next write of the graph takes the last of `email` from the store. What stays is its epoch.
#[tokio::test(start_paused = true)]
async fn lg3_a_removal_leaves_nothing_on_disk() {
    let shop = Shop::that_counts();
    shop.scripts.script("email").keep(Keep::Count);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    shop.sends("first", 1).await;
    in_time(core.idle()).await.unwrap();
    let email = handle(&core, "email").id().clone();
    let leaves = Request::merge(yaml("version: 1")).remove("email");
    let (change, answer) = shop.changes_at_a_full_line(&core, "email", leaves).await;
    answer.release();
    in_time(core.settled(change.revision)).await.unwrap();
    push(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;

    let log = shop.log().await;
    assert_eq!(rows(&*log, &email).await, 0);
    for kind in [COMPONENT, BUFFER, RECORD, READING] {
        assert_eq!(of_the_flow(&*log, kind, &email).await, [], "{kind}");
    }
}

/// `big-orders` has no plan in this process. It is removed, and then `email`, which reads it.
#[tokio::test(start_paused = true)]
async fn lg3_a_removed_place_holder_leaves_with_its_reader() {
    let shop = Shop::new(COUNTED);
    let [_, big_orders, email] = shop.counts_the_first().await;
    let core = shop.starts_without_the_plugin().await;
    only_the_plugin_is_missing(&core).await;
    let leaves = async |name: &str| {
        let leaves = Request::merge(yaml("version: 1")).remove(name);
        let change = core.apply(leaves).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
    };
    leaves("big-orders").await;
    // What it had sent stays for `email` (G5).
    assert!(is_in_the_flow(&core, &big_orders));
    leaves("email").await;
    for id in [&big_orders, &email] {
        assert!(!is_in_the_flow(&core, id));
    }
    push(&shop.scripts, "second").await;
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;

    let log = shop.log().await;
    for id in [&big_orders, &email] {
        assert_eq!(rows(&*log, id).await, 0);
        for kind in [COMPONENT, BUFFER, RECORD, READING] {
            assert_eq!(of_the_flow(&*log, kind, id).await, [], "{kind}");
        }
    }
}

/// The store does not answer any more, and `email` leaves. The first shutdown ends and says what it
/// could not stop, and the next one leaves no object.
#[tokio::test(start_paused = true)]
async fn p14_a_shutdown_ends_a_call_that_waits_for_the_store() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    let leaves = Request::merge(yaml("version: 1")).remove("email");
    let (_, answer) = shop.changes_at_a_full_line(&core, "email", leaves).await;
    let ended = tokio::time::timeout(Duration::from_secs(120), core.shutdown()).await;
    assert!(ended.expect("the shutdown ends").result.is_err());

    answer.release();
    let _ = in_time(core.shutdown()).await;
    for name in NAMES {
        let script = shop.scripts.script(name);
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
    }
}

/// A change waits for the `stop` of `email`, and the line is full. The user sets the switch of
/// `big-orders` meanwhile: it waits for the store, and not for the change (F2, G3).
#[tokio::test(start_paused = true)]
async fn g3_a_switch_waits_for_room_and_not_for_a_change() {
    let shop = Shop::new(KIND);
    let core = shop.starts().await;
    all_are(&core, LifecycleState::Running).await;
    in_time(core.idle()).await.unwrap();
    let big_orders = handle(&core, "big-orders").id().clone();
    let stop = shop.scripts.script("email").hold(Hook::Stop);
    let removal = Request::merge(yaml("version: 1")).remove("email");
    let removal = in_time(core.apply(removal).into_future()).await.unwrap();
    in_time(stop.entered()).await.unwrap();

    let answer = shop.an_order_is_written(&core, "orders").await;
    let has_switch = || {
        let publication = core.graph_control().unwrap().registry_snapshot();
        publication.flow.flow_of(&big_orders).unwrap().switch
    };
    in_time(core.set_flow("big-orders", Flow::Off))
        .await
        .unwrap();
    assert_eq!(has_switch(), Switch::On);
    answer.release();
    // A clean-up has 5 s, and the order took one.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(has_switch(), Switch::Off);
    assert_eq!(flow_of(&core, "big-orders").await, Flow::Off);

    stop.release();
    in_time(core.settled(removal.revision)).await.unwrap();
    assert_eq!(has_switch(), Switch::Off);
    shut_down(core).await;
}
