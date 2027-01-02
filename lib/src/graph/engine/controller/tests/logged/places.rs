// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A change gives a component of a logged graph another place (K2, G6, LG3): other ports, other
//! inputs, another window, another size of a buffer or another way to start. All is as in a memory
//! graph. An object that works does so until the new one is there, the data of the component begins
//! again, and its readers keep their objects.
//!
//! `big-orders` counts the orders, so each order says whether its data is still there.

use super::{
    losses::{has_an_open_change, rows_of, Crash, ENDS, STATE, VAULT},
    room::{is_changing, Failures, RETURNS},
    *,
};
use drasi_scripted_components::ScriptedModel;

/// `returns` comes.
const RETURNS_COMES: &str = "version: 1\nsources: { returns: { kind: test.source/scripted } }";
const BIG_ORDERS: &str = "inputs: [orders]";
const EMAIL: &str = "inputs: [big-orders]";
const ORDERS: &str = "orders: { kind: test.source/scripted }";
/// A reader of `orders`, for a change that takes it away.
const AUDIT: &str =
    "reactions: { audit: { kind: test.reaction/scripted, inputs: [orders], bootstrap: none },";

/// The three components and `returns`, with this entry of `big-orders`.
fn beside_returns(big_orders: &str) -> String {
    components(&format!("{KIND}{big_orders}")).replacen("sources: {", RETURNS, 1)
}

/// `big-orders` has one OUT port more.
fn with_a_port() -> String {
    let text = beside_returns(", config: { outputs: [out, more] }");
    text.replacen(EMAIL, "inputs: [{ from: big-orders, port: out }]", 1)
}

/// `big-orders` reads `returns` too. `more` are other settings of it.
fn with_an_input_and(more: &str) -> String {
    let text = beside_returns(&format!(", config: {{ inputs: [in, more]{more} }}"));
    let both = "inputs: [{ from: orders, toPort: in }, { from: returns, toPort: more }]";
    text.replacen(BIG_ORDERS, both, 1)
}

fn with_an_input() -> String {
    with_an_input_and("")
}

/// `big-orders` in each other place, with what is other in it.
fn other_places() -> [(&'static str, String); 6] {
    let row = |columns: &str| {
        let row = format!("{{ label: BigOrder, properties: [{columns}] }}");
        beside_returns(&format!(
            ", config: {{ schemas: {{ out: {{ rows: [{row}] }} }} }}"
        ))
    };
    [
        ("a port", with_a_port()),
        ("a column", row("{ name: count, dataType: integer }")),
        ("an input", with_an_input()),
        ("a window", beside_returns(", reorderWindowMs: 50")),
        ("a size", beside_returns(", ports: { out: { buffer: 50 } }")),
        (
            "the way to start",
            beside_returns("").replacen("inputs: [orders], bootstrap: none", BIG_ORDERS, 1),
        ),
    ]
}

/// The names of the OUT ports of `big-orders` in the flow, and how many senders it has there.
fn place_of_big_orders(core: &DrasiLib) -> (Vec<String>, usize) {
    let id = handle(core, "big-orders").id().clone();
    let flow = core
        .graph_control()
        .unwrap()
        .registry_snapshot()
        .flow
        .clone();
    let ports = flow.ports_of(&id).unwrap();
    let outputs = ports.outputs.into_iter().map(|port| port.name);
    (outputs.collect(), ports.inputs.len())
}

impl Shop {
    /// `big-orders` counts, `returns` is there, and the store may be so many steps behind.
    fn beside_returns(big_orders: &str, steps_behind: usize) -> Self {
        let mut shop = Self::that_counts();
        shop.text = beside_returns(big_orders) + DISK + &logged(steps_behind);
        shop
    }

    /// How many objects each of `orders`, `big-orders` and `email` has had.
    fn objects(&self) -> [usize; 3] {
        NAMES.map(|name| self.scripts.script(name).objects().len())
    }

    /// `big-orders` has counted an order. Then `vault` goes, and these components, which need it,
    /// have no object any more, or none from the start on in a new process.
    async fn have_no_object(
        &mut self,
        names: &[&str],
        entry: &str,
        in_a_new_process: bool,
    ) -> DrasiLib {
        let text = entry.to_owned() + DISK + &logged(0);
        self.text = text.clone() + VAULT;
        let core = self.starts_with_the_host().await;
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(self.counts_another("first").await, 1);
        let replaced = core.apply(Request::replace(yaml(&text))).await.unwrap();
        in_time(core.settled(replaced.revision)).await.unwrap();
        let have_none = async |core: &DrasiLib| {
            for name in names {
                wait_state(core, name, LifecycleState::Pending).await;
            }
            for name in NAMES.iter().filter(|name| !names.contains(name)) {
                wait_state(core, name, LifecycleState::Running).await;
            }
        };
        have_none(&core).await;
        in_time(core.idle()).await.unwrap();
        if !in_a_new_process {
            return core;
        }
        shut_down(core).await;
        let core = self.starts_with_the_host().await;
        have_none(&core).await;
        core
    }

    /// A process that has started nothing.
    async fn starts_later(&self) -> DrasiLib {
        let builder = builder(&self.scripts, self.store.clone(), &self.text);
        let core = self.builds(builder).await;
        all_are(&core, LifecycleState::Stopped).await;
        core
    }

    async fn starts_with_the_host(&self) -> DrasiLib {
        let builder = builder(&self.scripts, self.store.clone(), &self.text);
        self.starts_as(builder.with_plugins(&Host)).await
    }
}

/// The components that lose their data with this change, as its preview says.
async fn told(core: &DrasiLib, change: Request) -> Vec<String> {
    let preview = in_time(core.preview(change).into_future()).await.unwrap();
    let loses = preview.loses.into_iter();
    let loses = loses.filter(|it| it.loss == Loss::Data);
    loses.map(|it| it.component).collect()
}

fn without_orders() -> Request {
    Request::merge(yaml("version: 1")).remove("orders")
}

/// The settings of `big-orders` that name `vault`.
const SECRET: &str = "password: '${secret:vault/key}'";

async fn vault_comes(core: &DrasiLib) {
    applied(core, &format!("version: 1\n{VAULT}")).await;
    all_are(core, LifecycleState::Running).await;
}

/// The old object works until the new one is there. Then the count begins again, and no order is
/// counted or sent twice.
#[tokio::test(start_paused = true)]
async fn lg3_another_place_is_built_beside() {
    for (what, text) in other_places() {
        let shop = Shop::beside_returns("", 0);
        let core = shop.has_counted_two().await;
        let big_orders = shop.scripts.script("big-orders");
        let builds = big_orders.hold(Hook::Initialize);
        let change = core.apply(Request::merge(yaml(&text)));
        let change = in_time(change.into_future()).await.unwrap();
        in_time(builds.entered()).await.unwrap();
        assert_eq!(shop.counts_another("third").await, 3, "{what}");
        assert_eq!(big_orders.count(Hook::Stop), 0, "{what}");
        builds.release();
        in_time(core.settled(change.revision)).await.unwrap();
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(shop.counts_another("fourth").await, 1, "{what}");
        assert_eq!(shop.counts_another("fifth").await, 2, "{what}");
        assert_eq!(shop.objects(), [1, 2, 1], "{what}");
        in_time(core.idle()).await.unwrap();
        let [_, id, _] = ids(&core);
        shut_down(core).await;

        // Each reader has processed all records.
        let log = shop.log().await;
        assert_eq!(of_the_flow(&*log, RECORD, &id).await, [], "{what}");
        assert_eq!(rows_of(&*log, STATE, &id).await.len(), 1, "{what}");
        drop(log);
        let core = shop.starts_again().await;
        assert_eq!(shop.counts_another("sixth").await, 3, "{what}");
        shut_down(core).await;
    }
}

/// `big-orders` keeps its count in an index too. The new object has the index only when it has the
/// place, also when it was built before the place was there.
#[tokio::test(start_paused = true)]
async fn lg3_an_index_begins_again_with_another_place() {
    for is_whole in [false, true] {
        let shop = Shop::new(COUNTED);
        let core = shop.starts().await;
        all_are(&core, LifecycleState::Running).await;
        let [_, id, _] = ids(&core);
        for (records, name) in [(1, "first"), (2, "second")] {
            shop.sends(name, records).await;
        }
        in_time(core.idle()).await.unwrap();
        let text = components(&format!("{COUNTED}, ports: {{ out: {{ buffer: 50 }} }}"));
        let change = core.apply(Request::merge(yaml(&text)));
        let change = match is_whole {
            false => change,
            true => change.all_or_nothing(Duration::from_secs(60)),
        };
        let change = in_time(change.into_future()).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{is_whole}");
        shop.sends("third", 3).await;
        in_time(core.idle()).await.unwrap();
        shut_down(core).await;
        assert_eq!(shop.kept(&id).await.2, 1, "{is_whole}");
    }
}

/// The cause names the build, and the next one has the place.
#[tokio::test(start_paused = true)]
async fn u50_a_new_object_that_cannot_be_built_leaves_the_old_one_working() {
    let shop = Shop::beside_returns("", 0);
    let core = shop.has_counted_two().await;
    let big_orders = shop.scripts.script("big-orders");
    big_orders.fail_next(Hook::Initialize, Error::permanent("no room"));
    applied(&core, &with_an_input()).await;
    all_are(&core, LifecycleState::Running).await;
    let causes = core.needs_fixing().await.unwrap();
    let [cause] = &causes[..] else {
        panic!("{causes:?}");
    };
    assert_eq!(cause.component, "big-orders");
    let is_not_built = matches!(&cause.problem, Problem::UpdateNotBuilt { failure } if failure.contains("no room"));
    assert!(is_not_built, "{cause:?}");
    assert_eq!(shop.counts_another("third").await, 3);
    assert_eq!(place_of_big_orders(&core).1, 1);

    core.retry_component("big-orders").await.unwrap();
    big_orders.wait_count(Hook::Start, 2).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    assert_eq!(place_of_big_orders(&core).1, 2);
    assert_eq!(shop.counts_another("fourth").await, 1);
    shut_down(core).await;
}

/// The process ends at each write of the change, and after each. The next one has the other place,
/// and counts from 1.
#[tokio::test(start_paused = true)]
async fn lg3_another_place_holds_over_a_crash_at_each_write() {
    let places = [
        (
            with_a_port(),
            (vec!["out".to_owned(), "more".to_owned()], 1),
        ),
        (with_an_input(), (vec!["out".to_owned()], 2)),
    ];
    for (steps_behind, ends) in ENDS {
        for (text, place) in &places {
            let mut ended = 0;
            for crash in (1..50).map(ends) {
                let what = format!("{place:?}, {steps_behind} behind, {crash:?}");
                let shop = Shop::beside_returns("", steps_behind);
                let core = shop.has_counted_two().await;
                let change = core.apply(Request::merge(yaml(text)));
                let has_ended = shop.ends_in(&core, change, crash).await;
                shop.crashes(core).await;
                if !has_ended {
                    break;
                }
                ended += 1;

                let core = shop.starts_again().await;
                assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
                assert_eq!(place_of_big_orders(&core), *place, "{what}");
                assert_eq!(shop.counts_another("third").await, 1, "{what}");
                in_time(core.idle()).await.unwrap();
                shop.crashes(core).await;
                let core = shop.starts_again().await;
                assert_eq!(shop.counts_another("fourth").await, 2, "{what}");
                shut_down(core).await;
            }
            assert!(ended > 2, "{place:?}: {ended}");
        }
    }
}

/// `vault` is away, and `big-orders` has no object. It gets the place at once, and its data goes with
/// that, as a preview says. `email` reads it all the time with the object that it has.
#[tokio::test(start_paused = true)]
async fn lg3_a_component_without_an_object_gets_another_place() {
    let secret = format!(", config: {{ {SECRET} }}");
    let with_secret = format!("config: {{ {SECRET}, ");
    let places = [
        (
            with_a_port(),
            (vec!["out".to_owned(), "more".to_owned()], 1),
        ),
        (with_an_input(), (vec!["out".to_owned()], 2)),
    ];
    for in_a_new_process in [false, true] {
        for (text, place) in &places {
            let what = format!("{place:?}, {in_a_new_process}");
            let text = text.replacen("config: { ", &with_secret, 1);
            let mut shop = Shop::that_counts();
            let core = shop
                .have_no_object(&["big-orders"], &beside_returns(&secret), in_a_new_process)
                .await;
            let failures = Failures::of(&core);
            let before = shop.objects();
            let loses = told(&core, Request::merge(yaml(&text))).await;
            assert_eq!(loses, ["big-orders", "email"], "{what}");
            applied(&core, &text).await;
            failures.are_none();
            wait_state(&core, "big-orders", LifecycleState::Pending).await;
            assert_eq!(place_of_big_orders(&core), *place, "{what}");
            in_time(core.idle()).await.unwrap();
            assert_eq!(told(&core, without_orders()).await, ["orders"], "{what}");

            vault_comes(&core).await;
            failures.are_none();
            assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
            assert_eq!(shop.counts_another("second").await, 1, "{what}");
            let [orders, big_orders, email] = before;
            assert_eq!(shop.objects(), [orders, big_orders + 1, email], "{what}");
            shut_down(core).await;
        }
    }
}

/// The process ends at each write of such a change. The log alone does not say that the size of a
/// buffer is another one, but the record of the data does.
#[tokio::test(start_paused = true)]
async fn lg3_a_place_without_an_object_holds_over_a_crash() {
    let secret = format!(", config: {{ {SECRET} }}");
    let with_secret = format!("config: {{ {SECRET}, ");
    for text in [
        beside_returns(&format!("{secret}, ports: {{ out: {{ buffer: 50 }} }}")),
        with_an_input().replacen("config: { ", &with_secret, 1),
    ] {
        let mut ended = 0;
        for write in 1..20 {
            let mut shop = Shop::that_counts();
            let core = shop
                .have_no_object(&["big-orders"], &beside_returns(&secret), false)
                .await;
            let change = core.apply(Request::merge(yaml(&text)));
            let has_ended = shop.ends_in(&core, change, Crash::At(write)).await;
            shop.crashes(core).await;
            if !has_ended {
                break;
            }
            ended += 1;

            let core = shop.starts_with_the_host().await;
            vault_comes(&core).await;
            assert_eq!(core.needs_fixing().await.unwrap(), [], "{text}: {write}");
            assert_eq!(shop.counts_another("second").await, 1, "{text}: {write}");
            shut_down(core).await;
        }
        assert!(ended > 0, "{text}");
    }
}

/// The same for more than one component, and with a sender that leaves. `rush-orders` comes before or
/// after `big-orders`, so the connections turn round (K6).
#[tokio::test(start_paused = true)]
async fn lg3_components_without_an_object_get_their_places_together() {
    let named = |needs_it: bool| if needs_it { SECRET } else { "" };
    let models = |big_orders: (&str, bool), rush_orders: (&str, bool)| {
        let entry = components(&format!("{KIND}, config: {{ {} }}", named(big_orders.1)));
        let entry = entry.replacen(BIG_ORDERS, &format!("inputs: [{}]", big_orders.0), 1);
        let more = format!(
            "continuousModels: {{ rush-orders: {{ {KIND}, config: {{ {} }}, inputs: [{}], \
             bootstrap: none }},",
            named(rush_orders.1),
            rush_orders.0
        );
        entry.replacen("continuousModels: {", &more, 1)
    };
    let turns = |big_orders, rush_orders| {
        [
            models(("orders", big_orders), ("big-orders", rush_orders)),
            models(("rush-orders", big_orders), ("orders", rush_orders)),
        ]
    };
    let secret = format!(", config: {{ {SECRET} }}");
    let reads_returns = beside_returns(&secret).replacen(BIG_ORDERS, "inputs: [returns]", 1);
    let reads_returns = reads_returns.replacen(", orders: { kind: test.source/scripted }", "", 1);
    let email = "email: { kind: test.reaction/scripted";
    let both = |text: &str| {
        let email_needs_it = format!("{email}, config: {{ {SECRET} }}");
        let text = text.replacen("config: { ", &format!("config: {{ {SECRET}, "), 1);
        text.replacen(email, &email_needs_it, 1)
    };
    let one_port = beside_returns(", config: { outputs: [out] }");
    let reads_more = with_a_port().replacen("port: out", "port: more", 1);
    let big_orders = &["big-orders"][..];
    for (names, [before, after], leaves) in [
        (&["big-orders", "rush-orders"][..], turns(true, true), None),
        (big_orders, turns(true, false), None),
        (&["rush-orders"][..], turns(false, true), None),
        (
            big_orders,
            [beside_returns(&secret), reads_returns],
            Some("orders"),
        ),
        (
            &["big-orders", "email"][..],
            [both(&one_port), both(&reads_more)],
            None,
        ),
    ] {
        let mut shop = Shop::that_counts();
        let core = shop.have_no_object(names, &before, false).await;
        let failures = Failures::of(&core);
        let change = Request::merge(yaml(&after));
        let change = leaves
            .iter()
            .fold(change, |change, name| change.remove(*name));
        let change = core.apply(change).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        applied(&core, &format!("version: 1\n{VAULT}")).await;
        for name in NAMES.iter().filter(|name| Some(**name) != leaves) {
            wait_state(&core, name, LifecycleState::Running).await;
        }
        in_time(core.idle()).await.unwrap();
        failures.are_none();
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{after}");
        let sender = shop.scripts.script(if leaves.is_some() {
            "returns"
        } else {
            "orders"
        });
        let out = sender.outputs().await.unwrap();
        out.push("out", order("second")).await.unwrap();
        let email = shop.scripts.script("email");
        email.wait_records(2).await.unwrap();
        assert_eq!(shop.counts(), [1, 1], "{after}");
        shut_down(core).await;
    }
}

/// `orders` leaves and comes back while `big-orders` has no object. That is no other place, and
/// `big-orders` begins again all the same (P5, B6).
#[tokio::test(start_paused = true)]
async fn p5_a_sender_is_back_while_its_reader_has_no_object() {
    for in_a_new_process in [false, true] {
        let entry = beside_returns(&format!(", config: {{ {SECRET} }}"));
        let mut shop = Shop::that_counts();
        let names = ["big-orders"];
        let core = shop.have_no_object(&names, &entry, in_a_new_process).await;
        let failures = Failures::of(&core);
        let [_, big_orders, email] = shop.objects();
        let change = core.apply(without_orders()).await.unwrap();
        in_time(core.settled(change.revision)).await.unwrap();
        applied(
            &core,
            "version: 1\nsources: { orders: { kind: test.source/scripted } }",
        )
        .await;
        vault_comes(&core).await;
        failures.are_none();
        assert_eq!(core.needs_fixing().await.unwrap(), []);
        assert_eq!(shop.counts_another("second").await, 1, "{in_a_new_process}");
        let [_, big_orders_now, email_now] = shop.objects();
        assert_eq!([big_orders_now, email_now], [big_orders + 1, email]);
        shut_down(core).await;
    }
}

/// `big-orders` was too slow. `orders` leaves and comes back, twice, and `big-orders` begins again
/// with the first of them. Its error stays until a person starts it, and that helps (G9, P13). With
/// other inputs it gets another object, and that ends the error too (K2, UF5). All is as in a memory
/// graph.
#[tokio::test(start_paused = true)]
async fn p13_g9_a_reader_in_error_starts_when_its_sender_came_back_twice() {
    let orders = "orders: { kind: test.source/scripted, ports: { out: { buffer: 1 } } }";
    let comes = format!("version: 1\nsources: {{ {orders} }}");
    let reads_returns = beside_returns("").replacen(BIG_ORDERS, "inputs: [returns]", 1);
    for graph in [logged(0), String::new()] {
        for has_other_inputs in [false, true] {
            let what = format!("{graph}{has_other_inputs}");
            let mut shop = Shop::new(KIND);
            shop.text = beside_returns("").replacen(ORDERS, orders, 1) + DISK + &graph;
            let core = shop.starts().await;
            all_are(&core, LifecycleState::Running).await;
            let big_orders = shop.scripts.script("big-orders");
            let step = big_orders.hold_step();
            for name in ["first", "second", "third"] {
                push(&shop.scripts, name).await;
            }
            wait_state(&core, "big-orders", LifecycleState::Failed).await;
            step.release();
            for _ in 0..2 {
                let change = core.apply(without_orders()).await.unwrap();
                in_time(core.settled(change.revision)).await.unwrap();
                applied(&core, &comes).await;
                in_time(core.idle()).await.unwrap();
                assert_eq!(states(&core)[1], LifecycleState::Failed, "{what}");
            }
            assert_eq!(big_orders.objects().len(), 1, "{what}");
            if has_other_inputs {
                applied(&core, &reads_returns).await;
            } else {
                in_time(core.start_component("big-orders")).await.unwrap();
            }
            all_are(&core, LifecycleState::Running).await;
            assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
            let objects = 1 + usize::from(has_other_inputs);
            assert_eq!(big_orders.objects().len(), objects, "{what}");
            shut_down(core).await;
        }
    }
}

/// The plugin of `orders` is missing in a process in which `big-orders` has no object and gets another
/// place. That is no failure of `big-orders` (P4), and it reads `orders` there still.
#[tokio::test(start_paused = true)]
async fn p4_another_place_beside_a_sender_without_a_plan() {
    let secret = format!(", config: {{ {SECRET} }}");
    let mut shop = Shop::that_counts();
    let entry = components(&format!("{KIND}{secret}"));
    let core = shop.have_no_object(&["big-orders"], &entry, false).await;
    shut_down(core).await;

    let builder = shop.without_types();
    let builder = builder
        .with_component::<ScriptedModel>()
        .with_component::<ScriptedReaction>()
        .with_plugins(&Host);
    let core = shop.starts_as(builder).await;
    wait_state(&core, "email", LifecycleState::Running).await;
    let failures = Failures::of(&core);
    let entry = components(&format!(
        "{KIND}{secret}, ports: {{ out: {{ buffer: 50 }} }}"
    ));
    let lines = entry.lines();
    let models: Vec<_> = lines
        .filter(|line| !line.starts_with("sources:") && !line.starts_with("reactions:"))
        .collect();
    applied(&core, &models.join("\n")).await;
    failures.are_none();
    assert_eq!(place_of_big_orders(&core).1, 1);
    shut_down(core).await;

    let core = shop.starts_with_the_host().await;
    vault_comes(&core).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    assert_eq!(place_of_big_orders(&core).1, 1);
    assert_eq!(shop.counts_another("second").await, 1);
    shut_down(core).await;
}

/// `email` has data of an earlier process, and nobody has started it in this one. With another
/// input that is lost, so it gets another object.
#[tokio::test(start_paused = true)]
async fn k2_data_of_an_earlier_process_counts() {
    let reads = |sender: &str| {
        let email = format!("inputs: [{sender}], autoStart: false");
        components(KIND).replacen(EMAIL, &email, 1)
    };
    let mut shop = Shop::that_counts();
    shop.text = reads("big-orders") + DISK + &logged(0);
    let core = shop.starts().await;
    in_time(core.start_component("email")).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    assert_eq!(shop.counts_another("first").await, 1);
    in_time(core.idle()).await.unwrap();
    shut_down(core).await;

    let core = shop.starts().await;
    wait_state(&core, "email", LifecycleState::Stopped).await;
    applied(&core, &reads("orders")).await;
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    assert_eq!(shop.objects(), [2, 2, 3]);
    in_time(core.start_component("email")).await.unwrap();
    order_reaches_email(&shop.scripts, "second").await;
    shut_down(core).await;
}

/// `big-orders` waits for `returns`, and keeps its object when that comes: it has never run, or
/// `returns` was away for a time and it begins again (P5). So it is in the next process too.
#[tokio::test(start_paused = true)]
async fn k2_a_component_that_has_nothing_keeps_its_object() {
    let without_returns = with_an_input().replacen(RETURNS, "sources: {", 1);
    for has_run in [false, true] {
        for in_a_new_process in [false, true] {
            let what = format!("{has_run}, {in_a_new_process}");
            let mut shop = Shop::that_counts();
            let text = if has_run {
                with_an_input()
            } else {
                without_returns.clone()
            };
            shop.text = text + DISK + &logged(0);
            let core = shop.starts().await;
            if has_run {
                all_are(&core, LifecycleState::Running).await;
                assert_eq!(shop.counts_another("first").await, 1);
                let leaves = Request::merge(yaml("version: 1")).remove("returns");
                let change = core.apply(leaves).await.unwrap();
                in_time(core.settled(change.revision)).await.unwrap();
            }
            wait_state(&core, "big-orders", LifecycleState::Blocked).await;
            in_time(core.idle()).await.unwrap();
            let core = match in_a_new_process {
                false => core,
                true => {
                    shut_down(core).await;
                    let core = shop.starts().await;
                    wait_state(&core, "big-orders", LifecycleState::Blocked).await;
                    core
                }
            };
            let before = shop.objects();
            applied(&core, RETURNS_COMES).await;
            all_are(&core, LifecycleState::Running).await;
            assert_eq!(shop.objects(), before, "{what}");
            assert_eq!(shop.counts_another("second").await, 1, "{what}");
            shut_down(core).await;
        }
    }
}

/// `big-orders` cannot be built, so `email` runs and has got nothing (P4). That counts as a run, as in
/// a memory graph: `email` goes on with its object when `big-orders` comes back (P5), and gets
/// another one for another input (K2).
#[tokio::test(start_paused = true)]
async fn k2_a_reader_that_waits_for_its_first_record_has_run() {
    let big_orders = format!("{KIND}, inputs: [orders], bootstrap: none");
    let big_orders = format!("continuousModels: {{ big-orders: {{ {big_orders} }} }}");
    let reads_orders = "email: { kind: test.reaction/scripted, inputs: [orders], bootstrap: none }";
    let reads_orders = format!("reactions: {{ {reads_orders} }}");
    for graph in [logged(0), String::new()] {
        for (change, is_stopped, objects) in
            [(&big_orders, false, 1), (&reads_orders, false, 2), (&reads_orders, true, 2)]
        {
            let what = format!("{graph}{change}, {is_stopped}");
            let mut shop = Shop::new(KIND);
            shop.text = components(KIND) + DISK + &graph;
            let [fails, email] = ["big-orders", "email"].map(|name| shop.scripts.script(name));
            fails.fail_next(Hook::Initialize, Error::permanent("no room"));
            let builder = builder(&shop.scripts, shop.store.clone(), &shop.text);
            let core = shop.starts_in_part(builder).await;
            wait_state(&core, "email", LifecycleState::Running).await;
            let leaves = Request::merge(yaml("version: 1")).remove("big-orders");
            let leaves = core.apply(leaves).await.unwrap();
            in_time(core.settled(leaves.revision)).await.unwrap();
            wait_state(&core, "email", LifecycleState::Blocked).await;
            let failures = Failures::of(&core);
            if is_stopped {
                in_time(core.stop_component("email")).await.unwrap();
            }
            applied(&core, &format!("version: 1\n{change}")).await;
            if is_stopped {
                in_time(core.start_component("email")).await.unwrap();
            }
            wait_state(&core, "email", LifecycleState::Running).await;
            failures.are_none();
            assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
            order_reaches_email(&shop.scripts, "first").await;
            assert_eq!(email.objects().len(), objects, "{what}");
            shut_down(core).await;
        }
    }
}

/// The flow of `email` was switched off before its first start, so `email` runs and has nothing. It
/// is stopped all the same when `big-orders` loses the port that it reads, and the change ends (P7).
#[tokio::test(start_paused = true)]
async fn p7_a_reader_that_is_switched_off_lets_its_port_go() {
    let entry = |outputs: &str| {
        let entry = beside_returns(&format!(", config: {{ outputs: [{outputs}] }}"));
        entry.replacen(EMAIL, "inputs: [{ from: big-orders, port: more }]", 1)
    };
    for graph in [logged(0), String::new()] {
        let mut shop = Shop::that_counts();
        shop.text = entry("out, more") + DISK + &graph;
        let core = shop.starts_later().await;
        in_time(core.set_flow("email", Flow::Off)).await.unwrap();
        in_time(core.start()).await.unwrap();
        all_are(&core, LifecycleState::Running).await;
        applied(&core, &entry("out")).await;
        wait_state(&core, "email", LifecycleState::Blocked).await;
        applied(&core, &entry("out, more")).await;
        all_are(&core, LifecycleState::Running).await;
        in_time(core.set_flow("email", Flow::On)).await.unwrap();
        in_time(core.idle()).await.unwrap();
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{graph}");
        assert_eq!(shop.counts_another("first").await, 1, "{graph}");
        assert_eq!(shop.objects(), [1, 3, 1], "{graph}");
        shut_down(core).await;
    }
}

/// The line is full when `big-orders` gets its other place. Nobody fails, and the graph is Changing
/// until the store has gone on. `email` is to read the new port in one of the changes.
#[tokio::test(start_paused = true)]
async fn lg1_another_place_waits_for_room() {
    let reads_more = with_a_port().replacen("port: out", "port: more", 1);
    for (has_object, text) in
        [(true, with_an_input()), (true, reads_more), (false, with_an_input())]
    {
        let with_audit = |text: String| text.replacen("reactions: {", AUDIT, 1);
        let mut shop = Shop::beside_returns("", 0);
        let (core, text) = match has_object {
            true => {
                shop.text = with_audit(shop.text.clone());
                (shop.has_counted_two().await, text)
            }
            false => {
                let secret = format!(", config: {{ {SECRET} }}");
                let entry = with_audit(beside_returns(&secret));
                let with_secret = format!("config: {{ {SECRET}, ");
                let text = text.replacen("config: { ", &with_secret, 1);
                let names = ["big-orders"];
                (shop.have_no_object(&names, &entry, false).await, text)
            }
        };
        wait_state(&core, "audit", LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        let failures = Failures::of(&core);
        let change = Request::merge(yaml(&text)).remove("audit");
        let (change, answer) = shop.changes_at_a_full_line(&core, "audit", change).await;
        assert!(is_changing(&core).await, "{text}");
        failures.are_none();
        answer.release();
        in_time(core.settled(change.revision)).await.unwrap();
        if !has_object {
            vault_comes(&core).await;
        }
        all_are(&core, LifecycleState::Running).await;
        failures.are_none();
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{text}");
        assert_eq!(shop.counts_another("last").await, 1, "{text}");
        shut_down(core).await;
    }
}

/// The same in an all-or-nothing change, and nothing puts it back. An order of `returns` has the one
/// place on the line.
#[tokio::test(start_paused = true)]
async fn lg1_another_place_in_a_whole_change_waits_for_room() {
    let shop = Shop::beside_returns("", 0);
    let core = shop.has_counted_two().await;
    let failures = Failures::of(&core);
    let answer = shop.an_order_is_written(&core, "returns").await;
    let reads_more = with_a_port().replacen("port: out", "port: more", 1);
    let change = core.apply(Request::merge(yaml(&reads_more)));
    let change = change.all_or_nothing(Duration::from_secs(60));
    let change = in_time(change.into_future()).await.unwrap();
    shop.has_no_room(&core).await;
    assert!(has_an_open_change(&core).await);
    answer.release();
    in_time(core.settled(change.revision)).await.unwrap();
    all_are(&core, LifecycleState::Running).await;
    failures.are_none();
    assert_eq!(core.needs_fixing().await.unwrap(), []);
    assert_eq!(place_of_big_orders(&core).0, ["out", "more"]);
    assert_eq!(shop.objects(), [1, 2, 2]);
    assert_eq!(shop.counts_another("last").await, 1);
    shut_down(core).await;
}

/// `email` reads a port that `big-orders` loses, and gets it back. It is Blocked until then (P7), and
/// reads on with the object that it has.
#[tokio::test(start_paused = true)]
async fn p7_a_reader_of_a_port_that_goes_waits_for_it() {
    for has_object in [true, false] {
        let entry = |outputs: &str| {
            let secret = if has_object { "" } else { SECRET };
            let comma = if has_object { "" } else { ", " };
            let entry = format!(", config: {{ {secret}{comma}outputs: [{outputs}] }}");
            beside_returns(&entry).replacen(EMAIL, "inputs: [{ from: big-orders, port: more }]", 1)
        };
        let mut shop = Shop::that_counts();
        let core = match has_object {
            true => {
                shop.text = entry("out, more") + DISK + &logged(0);
                let core = shop.starts().await;
                all_are(&core, LifecycleState::Running).await;
                assert_eq!(shop.counts_another("first").await, 1);
                core
            }
            false => {
                let names = ["big-orders"];
                shop.have_no_object(&names, &entry("out, more"), false)
                    .await
            }
        };
        applied(&core, &entry("out")).await;
        wait_state(&core, "email", LifecycleState::Blocked).await;
        applied(&core, &entry("out, more")).await;
        wait_state(&core, "email", LifecycleState::Running).await;
        if !has_object {
            vault_comes(&core).await;
        }
        all_are(&core, LifecycleState::Running).await;
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{has_object}");
        assert_eq!(shop.counts_another("second").await, 1, "{has_object}");
        assert_eq!(shop.objects()[2], 1, "{has_object}");
        shut_down(core).await;
    }
}

/// A preview tells the loss of `big-orders` and of its reader, and the change loses exactly that. What
/// has never run has nothing to lose when its sender leaves.
#[tokio::test(start_paused = true)]
async fn u12_a_preview_says_what_another_place_loses() {
    let shop = Shop::beside_returns("", 0);
    let core = shop.starts_later().await;
    assert_eq!(told(&core, without_orders()).await, ["orders"]);
    shut_down(core).await;

    let core = shop.has_counted_two().await;
    for (what, text) in other_places() {
        let loses = told(&core, Request::merge(yaml(&text))).await;
        assert_eq!(loses, ["big-orders", "email"], "{what}");
    }
    let all = ["big-orders", "email", "orders"];
    assert_eq!(told(&core, without_orders()).await, all);
    shut_down(core).await;
    // The same before anything has started in the next process.
    let core = shop.starts_later().await;
    assert_eq!(told(&core, without_orders()).await, all);
    shut_down(core).await;
}

/// `big-orders` has its other place when the new object of `email` does not start. The change goes
/// back, and with it the same object, which begins again. One without an object gets its place back
/// too.
#[tokio::test(start_paused = true)]
async fn u54_another_place_in_a_whole_change_goes_back() {
    for has_object in [true, false] {
        let secret = format!(", config: {{ {SECRET} }}");
        let mut shop = Shop::beside_returns("", 0);
        let (core, settings) = match has_object {
            true => (shop.has_counted_two().await, String::new()),
            false => {
                let entry = beside_returns(&secret);
                let core = shop.have_no_object(&["big-orders"], &entry, false).await;
                (core, format!(", {SECRET}"))
            }
        };
        let before = shop.counts().len();
        let [big_orders, email] = ["big-orders", "email"].map(|name| shop.scripts.script(name));
        email.fail_next(Hook::Start, Error::permanent("no server"));
        let kind = "email: { kind: test.reaction/scripted";
        let with_a_setting = format!("{kind}, config: {{ setting: 2 }}");
        let change = with_an_input_and(&settings).replacen(kind, &with_a_setting, 1);
        let change = core.apply(Request::merge(yaml(&change)));
        let change = change.all_or_nothing(Duration::from_secs(60));
        let change = in_time(change.into_future()).await.unwrap();
        let _ = in_time(core.settled(change.revision)).await;
        wait_state(&core, "email", LifecycleState::Running).await;
        assert!(!has_an_open_change(&core).await);
        assert_eq!(place_of_big_orders(&core).1, 1, "{has_object}");
        if !has_object {
            vault_comes(&core).await;
        }
        all_are(&core, LifecycleState::Running).await;
        in_time(core.idle()).await.unwrap();
        assert_eq!(core.needs_fixing().await.unwrap(), [], "{has_object}");
        assert_eq!(shop.counts_another("last").await, 1, "{has_object}");
        let steps = big_orders.calls().into_iter();
        let steps = steps.filter(|call| call.hook == Hook::Step);
        let steps: Vec<_> = steps.map(|call| call.object).collect();
        assert_eq!(steps.len(), before + 1, "{has_object}");
        assert_eq!(steps[before] == steps[0], has_object);
        assert_eq!(big_orders.objects().len(), 2, "{has_object}");
        shut_down(core).await;
    }
}

/// The next process puts the change back when it had not ended, and has the place from before then.
/// It counts on only when the store has nothing of the loss. The first end is one after the change.
#[tokio::test(start_paused = true)]
async fn u56_another_place_in_a_whole_change_holds_over_a_crash() {
    for (steps_behind, ends) in ENDS {
        let mut seen = std::collections::BTreeSet::new();
        let crashes = (1..50).map(|write| Some(ends(write)));
        for crash in std::iter::once(None).chain(crashes) {
            let what = format!("{steps_behind} behind, {crash:?}");
            let shop = Shop::beside_returns("", steps_behind);
            let core = shop.has_counted_two().await;
            let [_, id, _] = ids(&core);
            let change = core.apply(Request::merge(yaml(&with_an_input())));
            let change = change.all_or_nothing(Duration::from_secs(60));
            let has_ended = shop.ends_in(&core, change, crash).await;
            shop.crashes(core).await;
            if !has_ended {
                break;
            }
            let log = shop.log().await;
            let has_the_data = !rows_of(&*log, STATE, &id).await.is_empty();
            drop(log);

            let core = shop.starts_again().await;
            assert_eq!(core.needs_fixing().await.unwrap(), [], "{what}");
            let desired = core.configuration().unwrap().desired;
            let specification = serde_json::to_string(&desired.topology).unwrap();
            let is_put_back = !specification.contains("more");
            let inputs = if is_put_back { 1 } else { 2 };
            assert_eq!(place_of_big_orders(&core).1, inputs, "{what}");
            let next = if is_put_back && has_the_data { 3 } else { 1 };
            assert_eq!(shop.counts_another("third").await, next, "{what}");
            shut_down(core).await;
            seen.insert((is_put_back, has_the_data));
        }
        for it in [(true, true), (true, false), (false, false)] {
            assert!(seen.contains(&it), "{steps_behind}: {seen:?}");
        }
    }
}
