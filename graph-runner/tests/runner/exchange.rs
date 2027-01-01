// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! G6, UF2: an object is exchanged together with its plan and its inputs. Each run is also
//! taken again on a new flow core.

use std::sync::{atomic::Ordering::SeqCst, Arc};

use drasi_contracts::{
    contract::{
        graph_side::{ReadPorts, StepWrites},
        prelude::*,
        ComponentObject,
    },
    definition::TransformEntry,
    Role,
};
use drasi_graph_runner::{
    Command, ComponentFlow, ComponentPlan, ComponentPorts, Doing, Failure, Input, LaterIndex,
    Observed, Prepared, RunnerError, Start, StartedBy,
};
use drasi_scripted_components::{
    Hook, Keep, ScriptedBootstrapProvider, ScriptedModel, ScriptedReaction, ScriptedSource,
};
use ordered_float::OrderedFloat;
use serde_json::{json, Value};

use crate::{
    host::{id, orders, quiet, Before, Host},
    index::{index_store, Store},
    logged::Logged,
    observed::replays,
    store::Fragile,
};

fn input(reader: &str, in_port: &str, sender: &str, out_port: &str) -> Input {
    Input {
        reader: id(reader),
        in_port: in_port.to_owned(),
        sender: id(sender),
        out_port: out_port.to_owned(),
    }
}

fn no_change(_: &mut ComponentPlan) {}

/// The controller asks for the object, and calls its `pause`.
async fn pauses(host: &mut Host, name: &str) {
    host.runner.pauses(&id(name)).expect("a pause");
    host.gets_back(name).await;
    let hooks = host.object(name).hooks();
    hooks.pause().await.expect("`pause`");
}

/// The whole change of a component that runs, as the controller makes it: the new object is
/// built while the old one works.
async fn changes<C: Component>(
    host: &mut Host,
    name: &str,
    settings: &Value,
    inputs: &[Input],
    change: impl FnOnce(&mut ComponentPlan),
) -> Before {
    let prepared = host.prepares::<C>(name, settings, inputs, change);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<C>(&prepared, settings);
    let object = object.expect("an object");
    pauses(host, name).await;
    let before = host.exchanges(name, &prepared, object);
    before.expect("exchanged")
}

/// The id of each order that a component got, and whether it was starting data.
fn got(host: &Host, name: &str) -> Vec<(String, bool)> {
    let records = host.script(name).records();
    let of = |record: &Record| {
        let starts = record.is_starting_data();
        let ids = record.changes().iter().map(|change| change.id().to_owned());
        ids.map(|id| (id, starts)).collect::<Vec<_>>()
    };
    records.iter().flat_map(of).collect()
}

fn expected<const N: usize>(got: [(&str, bool); N]) -> Vec<(String, bool)> {
    got.map(|(id, starts)| (id.to_owned(), starts)).to_vec()
}

fn epochs(host: &Host, name: &str) -> Vec<u64> {
    let records = host.script(name).records();
    let records = records.iter().filter(|record| !record.is_starting_data());
    let epochs = records.map(|record| record.id().position().epoch());
    epochs.collect()
}

/// Everything that the graph says of these components.
fn seen(host: &Host, names: &[&str]) -> Vec<(ComponentFlow, ComponentPorts)> {
    let of = |name: &&str| {
        let ports = host.runner.ports_of(&id(name)).expect("a component");
        (host.flow_of(name), ports)
    };
    names.iter().map(of).collect()
}

fn readers(host: &Host, sender: &str, port: &str) -> usize {
    let readers = host.runner.readers(&id(sender), port);
    readers.expect("a sender").len()
}

/// How many actions the flow has taken. They stay for [`replays`].
fn actions(host: &Host) -> usize {
    host.observed.len()
}

fn were_observed(host: &mut Host) -> Vec<Observed> {
    std::iter::from_fn(|| host.observed.try_recv().ok()).collect()
}

/// `orders`, which feeds `big-orders`, which feeds `email`: each keeps what it got last and
/// starts from its inputs, and `email` has got one order. `returns` has no reader.
async fn line() -> Host {
    let mut host = Host::new();
    for name in ["orders", "returns", "big-orders"] {
        host.script(name).keep(Keep::Last);
    }
    host.source("orders", 100).await;
    host.source("returns", 100).await;
    host.starts::<ScriptedModel>("big-orders", "orders", Start::FromInputs)
        .await;
    host.starts::<ScriptedReaction>("email", "big-orders", Start::FromInputs)
        .await;
    host.push_at("orders", "1", 1).await;
    host.push_at("returns", "r1", 1).await;
    quiet().await;
    assert_eq!(got(&host, "email"), expected([("1", false)]));
    host
}

const NAMES: [&str; 4] = ["orders", "returns", "big-orders", "email"];

// ---- What is true after it

#[tokio::test(start_paused = true)]
async fn uf2_g6_a_new_object_comes_with_another_plan_and_other_inputs() {
    let mut host = line().await;
    let settings = json!({"inputs": ["back"], "outputs": ["out", "other"]});
    let inputs = [input("big-orders", "back", "returns", "out")];
    let from_inputs = |plan: &mut ComponentPlan| plan.start = Start::FromInputs;
    let model = &settings;
    changes::<ScriptedModel>(&mut host, "big-orders", model, &inputs, from_inputs).await;
    // B1, UF1: it has a place at its new sender only when it starts.
    let ports = host.runner.ports_of(&id("big-orders")).expect("its ports");
    assert_eq!(ports.inputs.len(), 1);
    assert_eq!(ports.inputs[0].input, inputs[0]);
    assert_eq!(ports.inputs[0].position, None);
    assert_eq!(ports.outputs.len(), 2);
    assert_eq!(
        (
            readers(&host, "orders", "out"),
            readers(&host, "returns", "out")
        ),
        (0, 1)
    );

    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    host.push_at("returns", "r2", 2).await;
    quiet().await;
    // It loads from the new sender only.
    let all = expected([("1", false), ("r1", true), ("r2", false)]);
    assert_eq!(got(&host, "big-orders"), all);
    assert_eq!(
        got(&host, "email"),
        all,
        "its state is the one of the new object"
    );
    assert_eq!(host.script("big-orders").objects().len(), 2);
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// The number of `out` is another one in the new plan, and the size of its buffer.
#[tokio::test(start_paused = true)]
async fn b7_g6_a_running_reader_restarts_when_its_sender_gets_another_plan() {
    let mut host = line().await;
    let settings = json!({"outputs": ["early", "out"]});
    let inputs = [input("big-orders", "in", "orders", "out")];
    changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, |plan| {
        plan.start = Start::FromInputs;
        plan.buffers.insert(
            "out".to_owned(),
            const { std::num::NonZeroUsize::new(5).unwrap() },
        );
    })
    .await;
    // P4: it goes on running, and waits.
    assert_ne!(host.flow_of("email").doing, Doing::Processes);
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    let all = expected([("1", false), ("1", true), ("2", false)]);
    assert_eq!(got(&host, "email"), all);
    let email = host.script("email");
    assert_eq!(email.objects().len(), 1);
    assert_eq!((email.count(Hook::Start), email.count(Hook::Stop)), (1, 0));
    let ports = host.runner.ports_of(&id("big-orders")).expect("its ports");
    let sizes = ports
        .outputs
        .iter()
        .map(|port| (port.name.as_str(), port.size, port.readers.len()));
    assert_eq!(
        sizes.collect::<Vec<_>>(),
        [("early", 100, 0), ("out", 5, 1)]
    );
    let kinds = replays(&mut host, &NAMES);
    assert!(kinds.contains("ChangedInPlace"), "{kinds:?}");
    host.no_event().await;
}

/// A step of a reader that goes on during the exchange counts for nothing after it.
#[tokio::test(start_paused = true)]
async fn b7_a_step_of_a_reader_that_spans_the_exchange_does_not_count() {
    let mut host = line().await;
    let gate = host.script("email").hold_step();
    host.push_at("orders", "2", 2).await;
    gate.entered().await.expect("the step has begun");
    let settings = json!({"outputs": ["early", "out"]});
    let inputs = [input("big-orders", "in", "orders", "out")];
    changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
    gate.release();
    quiet().await;
    host.start("big-orders").await;
    host.push_at("orders", "3", 3).await;
    quiet().await;
    assert_eq!(got(&host, "email").last(), Some(&("3".to_owned(), false)));
    let position = host
        .runner
        .ports_of(&id("email"))
        .expect("its ports")
        .inputs[0]
        .position;
    assert_eq!(position, Some(1), "of the new output");
    replays(&mut host, &NAMES);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g3_c9_the_switch_stays_and_the_epoch_grows() {
    let mut host = line().await;
    host.command("big-orders", Command::Stop);
    quiet().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let settings = json!({"notices": ["due"]});
    let before = changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, |plan| {
        plan.switched_on = true;
    })
    .await;
    assert!(!before.plan.switched_on, "as the user has it");
    host.start("big-orders").await;
    assert!(!host.flow_of("big-orders").switched_on);
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(got(&host, "email").len(), 1);
    host.command("big-orders", Command::Start);
    quiet().await;
    host.push_at("orders", "3", 3).await;
    quiet().await;
    let epochs = epochs(&host, "email");
    assert_eq!(epochs.len(), 2);
    assert!(epochs[1] > epochs[0], "{epochs:?}");
    replays(&mut host, &NAMES);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn g10_a_new_input_without_an_object_is_waited_for() {
    let mut host = line().await;
    host.add::<ScriptedSource>("refunds", 100);
    let settings = json!({"inputs": ["in", "more"]});
    let inputs = [
        input("big-orders", "in", "orders", "out"),
        input("big-orders", "more", "refunds", "out"),
    ];
    changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    let flow = host.flow_of("big-orders");
    assert_eq!(flow.senders_without_an_object, [id("refunds")]);
    assert_ne!(flow.doing, Doing::Processes);
    host.begins("refunds").await;
    host.push_at("refunds", "f3", 3).await;
    host.push_at("orders", "4", 4).await;
    quiet().await;
    assert_eq!(host.flow_of("big-orders").doing, Doing::Processes);
    assert_eq!(host.received("big-orders"), ["1", "f3", "4"]);
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// G10: `audit` waits for `returns`, and looks at its other sender again and again. At no look
/// has `big-orders` no object.
#[tokio::test(start_paused = true)]
async fn g10_no_reader_sees_its_sender_without_an_object_in_the_exchange() {
    let mut host = line().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    host.stop("email").await;
    while host.observed.try_recv().is_ok() {}
    let settings = json!({"notices": ["due"]});
    changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
    let actions = were_observed(&mut host);
    let place = |action: &Observed| match action {
        Observed::ChangedInPlace { component, .. } => Some(*component),
        _ => None,
    };
    let its = actions.iter().find_map(place).expect("the exchange");
    let of_its_object = |action: &Observed| match action {
        Observed::Changed {
            component, report, ..
        } if *component == its => Some(report.object.is_some()),
        _ => None,
    };
    let at = actions
        .iter()
        .position(|action| of_its_object(action) == Some(false));
    let at = at.expect("its object is gone");
    let back = actions[at..]
        .iter()
        .position(|action| of_its_object(action) == Some(true));
    let between = &actions[at + 1..at + back.expect("the new object")];
    for action in between {
        let is_of_the_change = matches!(action, Observed::ChangedInPlace { .. });
        assert!(is_of_the_change, "{action:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn b3_a_component_names_its_bootstrap_provider_still() {
    let mut host = line().await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.script("history").provide(orders(["old"]));
    host.begins("history").await;
    let start = Start::FromProvider(id("history"));
    host.starts::<ScriptedReaction>("log", "returns", start)
        .await;
    host.stop("log").await;
    let settings = json!({"setting": "new"});
    changes::<ScriptedBootstrapProvider>(&mut host, "history", &settings, &[], no_change).await;
    let refused = host.runner.leaves(&id("history"));
    refused.expect("it leaves");
    let refused = host.runner.remove(&id("history"));
    assert!(matches!(
        refused,
        Err(RunnerError::GivesStartingData { .. })
    ));
    host.build("history", false);
    host.start("history").await;
    host.build("log", false);
    host.start("log").await;
    assert_eq!(got(&host, "log"), expected([("old", true), ("old", true)]));
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// A8, B7: `audit` asked the old object for its state, and gets the one of the new object. The
/// port that it reads has another number then.
#[tokio::test(start_paused = true)]
async fn a8_b7_a_reader_that_loads_during_the_exchange_loads_from_the_new_object() {
    let mut host = line().await;
    let gate = host.script("big-orders").hold(Hook::PresentState);
    host.starts::<ScriptedReaction>("audit", "big-orders", Start::FromInputs)
        .await;
    gate.entered().await.expect("the state is asked for");
    assert_eq!(host.flow_of("audit").doing, Doing::Loads);
    let settings = json!({"outputs": ["early", "out"]});
    let inputs = [input("big-orders", "in", "orders", "out")];
    changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
    drop(gate);
    host.push_at("orders", "2", 2).await;
    host.start("big-orders").await;
    host.push_at("orders", "3", 3).await;
    quiet().await;
    assert_eq!(host.flow_of("audit").doing, Doing::Processes);
    assert_eq!(got(&host, "audit"), expected([("3", false)]));
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// A10: what a reader has asked of a provider is asked of its new object.
#[tokio::test(start_paused = true)]
async fn a10_a_new_object_of_a_provider_answers_what_the_old_one_did_not() {
    let mut host = line().await;
    host.add::<ScriptedBootstrapProvider>("history", 1);
    host.script("history").provide(orders(["old"]));
    host.begins("history").await;
    pauses(&mut host, "history").await;
    let start = Start::FromProvider(id("history"));
    host.starts::<ScriptedReaction>("log", "returns", start)
        .await;
    assert_eq!(host.flow_of("log").doing, Doing::Loads);
    let settings = json!({"setting": "new"});
    let prepared = host.prepares::<ScriptedBootstrapProvider>("history", &settings, &[], no_change);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedBootstrapProvider>(&prepared, &settings);
    host.exchanges("history", &prepared, object.expect("an object"))
        .expect("exchanged");
    host.start("history").await;
    assert_eq!(got(&host, "log"), expected([("old", true)]));
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// The old port of notices goes with what was asked for there, and the new one works.
#[tokio::test(start_paused = true)]
async fn c10_the_notices_follow_the_new_ports() {
    let minute = Duration::from_secs(60);
    let mut host = line().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let model = host.script("big-orders");
    let mut sent = 1;
    for ports in [vec!["due"], vec!["first", "late"], vec![], vec!["late"]] {
        let settings = json!({ "notices": ports });
        changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
        host.start("big-orders").await;
        let steps = model.count(Hook::Step);
        sleep(3 * minute).await;
        assert_eq!(
            model.count(Hook::Step),
            steps,
            "no notice of the old object"
        );
        sent += 1;
        if let Some(port) = ports.last() {
            model.notify(port, "look", minute);
        }
        host.push_at("orders", &sent.to_string(), sent).await;
        sleep(2 * minute).await;
        let notices = usize::from(!ports.is_empty());
        assert_eq!(model.count(Hook::Step), steps + 1 + notices, "{ports:?}");
        if let Some(port) = ports.last() {
            let records = model.records();
            let last = records.last().expect("a record");
            assert!(last.is_notice());
            assert_eq!(last.port(), *port);
            // One more is asked for, and goes with the object.
            model.notify(port, "again", 4 * minute);
            sent += 1;
            host.push_at("orders", &sent.to_string(), sent).await;
            quiet().await;
        }
    }
    replays(&mut host, &NAMES);
    host.no_event().await;
}

// ---- The prepared plan

#[tokio::test(start_paused = true)]
async fn uf1_a_prepared_plan_takes_no_part() {
    let mut host = line().await;
    let so_far = actions(&host);
    let before = seen(&host, &NAMES);
    let settings = json!({"inputs": ["in", "back"], "outputs": ["new"], "notices": ["due"]});
    let inputs = [
        input("big-orders", "in", "orders", "out"),
        input("big-orders", "back", "returns", "out"),
    ];
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, no_change);
    let prepared = prepared.expect("prepared, although `email` reads a port that goes");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    let side = prepared.graph_side();
    let writes = StepWrites {
        records: vec![("new".to_owned(), orders(["9"]))],
        ..StepWrites::default()
    };
    assert!(matches!(
        side.push(writes).await,
        Err(PushError::NotRunning)
    ));
    assert!(side.resize("out", 7).await.is_err());
    assert!(side.read("", "last").await.is_err());
    assert!(side.readers("out").is_empty());
    assert_eq!(side.size("out"), 0);
    drop((prepared, object));
    assert!(side.index().is_err());
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(got(&host, "email"), expected([("1", false), ("2", false)]));
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn uf3_a_side_from_before_the_exchange_is_good_after_it() {
    let mut host = line().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let settings = json!({"notices": ["due"]});
    let old = host.runner.graph_side(&id("big-orders")).expect("a side");
    let staged = host.staged("big-orders");
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, no_change);
    let prepared = prepared.expect("prepared");
    let new = prepared.graph_side();
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    pauses(&mut host, "big-orders").await;
    let before = host.exchanges("big-orders", &prepared, object.expect("an object"));
    before.expect("exchanged");
    drop(prepared);
    for side in [&old, &new] {
        assert_eq!(side.readers("out").len(), 1);
        assert!(side.has_notice_port("due"));
        assert_eq!(side.size("out"), 100);
    }
    // An object that was built with the old side can have the new plan.
    host.switches_to("big-orders", staged, false);
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    replays(&mut host, &NAMES);
    // When the component is gone, no side of it is good.
    host.stop("big-orders").await;
    host.stop("email").await;
    host.leaves("email").await;
    host.runner.remove(&id("email")).expect("removed");
    host.leaves("big-orders").await;
    host.runner.remove(&id("big-orders")).expect("removed");
    assert!(new.index().is_err() && new.read("", "last").await.is_err());
}

// ---- Refusals

fn refusal(prepared: Result<Prepared, RunnerError>) -> RunnerError {
    prepared.map(|_| ()).expect_err("a refusal")
}

#[tokio::test(start_paused = true)]
async fn uf2_a_plan_that_cannot_be_is_refused_and_changes_nothing() {
    let mut host = line().await;
    let so_far = actions(&host);
    let before = seen(&host, &NAMES);
    let two = json!({"inputs": ["in", "more"]});
    let of = |in_port: &str, sender: &str, out_port: &str| {
        input("big-orders", in_port, sender, out_port)
    };
    let one = || vec![of("in", "orders", "out")];
    let tries = |settings: &Value, inputs: &[Input], change: fn(&mut ComponentPlan)| {
        refusal(host.prepares::<ScriptedModel>("big-orders", settings, inputs, change))
    };
    let none = json!({});

    let error = tries(&none, &one(), |plan| {
        let size = plan.buffers["out"];
        plan.buffers.insert("away".to_owned(), size);
    });
    assert!(matches!(&error, RunnerError::NoSuchPort { port, .. } if port == "away"));
    let error = tries(&none, &one(), |plan| {
        let transform: TransformEntry =
            serde_json::from_value(json!({"kind": "no-such-kind"})).expect("an entry");
        plan.transforms.insert("in".to_owned(), vec![transform]);
    });
    assert!(
        matches!(error, RunnerError::RefusedTransform { .. }),
        "{error:?}"
    );
    let error = tries(&none, &one(), |plan| {
        plan.start = Start::FromProvider(id("away"))
    });
    assert!(
        matches!(error, RunnerError::UnknownComponent(_)),
        "{error:?}"
    );
    let error = tries(&none, &one(), |plan| {
        plan.start = Start::FromProvider(id("big-orders"))
    });
    assert!(
        matches!(error, RunnerError::UnknownComponent(_)),
        "{error:?}"
    );
    let error = tries(&none, &one(), |plan| plan.role = Role::Reaction);
    assert!(matches!(error, RunnerError::OtherRole { .. }), "{error:?}");
    let error = tries(&json!({"needs": ["indexStore"]}), &one(), no_change);
    assert!(matches!(error, RunnerError::Lacks { .. }), "{error:?}");
    // It names the port `in` beside the inputs of its definition, and gets none for it.
    let error = tries(&none, &[of("back", "orders", "out")], |plan| {
        plan.ports = Ports::default();
        plan.ports.inputs();
        plan.ports.input("in");
        plan.ports.output("out");
    });
    assert!(matches!(error, RunnerError::Inputs { .. }), "{error:?}");
    let error = tries(&none, &[of("back", "orders", "out")], no_change);
    assert!(matches!(&error, RunnerError::NoSuchPort { port, .. } if port == "back"));
    let error = tries(&none, &[of("in", "orders", "back")], no_change);
    assert!(matches!(&error, RunnerError::NoSuchPort { port, .. } if port == "back"));
    let error = tries(&none, &[of("in", "away", "out")], no_change);
    assert!(
        matches!(error, RunnerError::UnknownComponent(_)),
        "{error:?}"
    );
    let both = [of("in", "orders", "out"), of("in", "returns", "out")];
    let error = tries(&none, &both, no_change);
    assert!(matches!(error, RunnerError::HasASender { .. }), "{error:?}");
    let both = [of("in", "orders", "out"), of("more", "orders", "out")];
    let error = tries(&two, &both, no_change);
    assert!(matches!(&error, RunnerError::ConnectedTwice(input) if *input == both[1]));
    let error = tries(&none, &[input("email", "in", "orders", "out")], no_change);
    assert!(matches!(error, RunnerError::NotItsInput(_)), "{error:?}");
    let error = tries(&none, &[of("in", "big-orders", "out")], no_change);
    assert!(matches!(error, RunnerError::Cycle(_)), "{error:?}");
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);

    // K6: a longer cycle, which only the flow sees.
    host.starts::<ScriptedModel>("small-orders", "big-orders", Start::Empty)
        .await;
    let round = [of("in", "small-orders", "out")];
    let error = refusal(host.prepares::<ScriptedModel>("big-orders", &none, &round, no_change));
    assert!(matches!(&error, RunnerError::Cycle(input) if *input == round[0]));
    // Without an object there is nothing to exchange.
    host.add::<ScriptedModel>("new", 1);
    let error = refusal(host.prepares::<ScriptedModel>("new", &none, &[], no_change));
    assert!(matches!(error, RunnerError::NotBuilt(_)), "{error:?}");
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(got(&host, "email"), expected([("1", false), ("2", false)]));
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// The graph can have changed since the plan was prepared, so the exchange checks it again.
#[tokio::test(start_paused = true)]
async fn uf2_a_refused_exchange_changes_nothing() {
    let mut host = line().await;
    host.source("refunds", 100).await;
    let settings = json!({"inputs": ["in", "more"]});
    let inputs = [
        input("big-orders", "in", "orders", "out"),
        input("big-orders", "more", "refunds", "out"),
    ];
    let state = Arc::new(Fragile::default());
    let with_state = |plan: &mut ComponentPlan| plan.state = Some(state.clone());
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, with_state);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    let mut object = object.expect("an object");
    let so_far = actions(&host);
    let before = seen(&host, &NAMES);

    // It works.
    let refused = host
        .runner
        .built_with(&prepared, object)
        .err()
        .expect("a refusal");
    assert!(
        matches!(refused.error, RunnerError::Works(_)),
        "{refused:?}"
    );
    object = refused.object;
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);

    pauses(&mut host, "big-orders").await;
    let before = seen(&host, &NAMES);
    let so_far = actions(&host);
    // An object of another role.
    let other = host.staged_for::<ScriptedReaction>(&prepared, &json!({}));
    let refused = host.runner.built_with(&prepared, other.expect("an object"));
    let refused = refused.err().expect("a refusal");
    assert!(
        matches!(refused.error, RunnerError::OtherRole { .. }),
        "{refused:?}"
    );
    // The state store of the new plan panics when it is emptied: 3 is a clear.
    state.panics_at(3);
    let refused = host
        .runner
        .built_with(&prepared, object)
        .err()
        .expect("a refusal");
    assert!(
        matches!(refused.error, RunnerError::State { .. }),
        "{refused:?}"
    );
    object = refused.object;
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);

    // One of the new senders is gone meanwhile.
    host.stop("refunds").await;
    host.leaves("refunds").await;
    host.runner.remove(&id("refunds")).expect("removed");
    let so_far = actions(&host);
    let refused = host
        .runner
        .built_with(&prepared, object)
        .err()
        .expect("a refusal");
    assert!(
        matches!(refused.error, RunnerError::UnknownComponent(_)),
        "{refused:?}"
    );
    object = refused.object;
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);

    // The old object goes on with its data.
    host.start_as("big-orders", StartedBy::Graph).await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(got(&host, "email"), expected([("1", false), ("2", false)]));
    // The same plan and the same object are good when the sender is there again.
    host.source("refunds", 100).await;
    pauses(&mut host, "big-orders").await;
    host.exchanges("big-orders", &prepared, object)
        .expect("exchanged");
    host.start("big-orders").await;
    host.push_at("refunds", "f3", 3).await;
    host.push_at("orders", "4", 4).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2", "f3", "4"]);
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// The component of now has another place in the graph than the one that the side of the
/// prepared plan knows.
#[tokio::test(start_paused = true)]
async fn uf2_a_plan_that_was_prepared_for_a_removed_component_is_refused() {
    let mut host = line().await;
    let prepared = host.prepares::<ScriptedReaction>(
        "email",
        &json!({}),
        &[input("email", "in", "returns", "out")],
        no_change,
    );
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedReaction>(&prepared, &json!({}));
    host.stop("email").await;
    host.leaves("email").await;
    host.runner.remove(&id("email")).expect("removed");
    host.add::<ScriptedReaction>("email", 1);
    host.connect("email", "big-orders");
    host.build("email", false);
    let refused = host.exchanges("email", &prepared, object.expect("an object"));
    let refused = refused.err().expect("a refusal");
    assert!(
        matches!(refused, RunnerError::PreparedForAnother(_)),
        "{refused:?}"
    );
    host.start("email").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(host.received("email"), ["1", "2"]);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn uf2_a_logged_graph_exchanges_no_object_with_its_plan() {
    let mut graph = Logged::line(2).await;
    graph.is_stored().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let host = &mut graph.host;
    let so_far = actions(host);
    let prepared = host.prepares::<ScriptedModel>("big-orders", &json!({}), &inputs, no_change);
    let refused = refusal(prepared);
    assert!(
        matches!(refused, RunnerError::NotInALoggedGraph(_)),
        "{refused:?}"
    );
    assert_eq!(actions(host), so_far);
}

// ---- The index, and the way back

#[tokio::test(start_paused = true)]
async fn u6_an_object_that_needs_an_index_for_the_first_time_can_be_built() {
    let mut host = line().await;
    let store = Arc::new(Store::default());
    let inputs = [input("big-orders", "in", "orders", "out")];
    let old = host.runner.graph_side(&id("big-orders")).expect("a side");
    assert!(old.index().is_err());
    let with_index = |plan: &mut ComponentPlan| plan.index = Some(index_store(&store));
    let prepared = host.prepares::<Careless>("big-orders", &json!({}), &inputs, with_index);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<Careless>(&prepared, &json!({}));
    let object = object.expect("`index()` answers for the new plan");
    assert!(old.index().is_err(), "the component has the old plan");
    assert!(store.seen().0.is_empty());
    pauses(&mut host, "big-orders").await;
    host.exchanges("big-orders", &prepared, object)
        .expect("exchanged");
    assert!(old.index().is_ok());
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    let (calls, count) = store.seen();
    assert_eq!(count, 1);
    // It is emptied first, as for every object that begins again (G6).
    assert_eq!(calls[1], "clear elements");
    assert_eq!(calls[calls.len() - 3..], ["begin", "add", "commit"]);
    assert_eq!(host.received("email"), ["1", "2"]);
    replays(&mut host, &NAMES);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn u6_the_exchange_gives_back_the_old_object_with_its_plan_and_inputs() {
    let mut host = line().await;
    host.runner
        .renamed(&id("big-orders"), "Big Orders")
        .expect("another name");
    let ports = |host: &Host| host.runner.ports_of(&id("big-orders")).expect("its ports");
    let first = ports(&host);
    let settings = json!({"inputs": ["back"], "outputs": ["early", "out"]});
    let inputs = [input("big-orders", "back", "returns", "out")];
    let before =
        changes::<ScriptedModel>(&mut host, "big-orders", &settings, &inputs, no_change).await;
    assert_eq!(before.inputs, [input("big-orders", "in", "orders", "out")]);
    assert_eq!(before.plan.name, "Big Orders");
    assert_eq!(before.plan.start, Start::FromInputs);
    assert_eq!(before.plan.buffers["out"].get(), 100);
    assert!(before.plan.switched_on);

    let prepared = host.runner.prepares(before.plan, before.inputs);
    let prepared = prepared.expect("prepared");
    let object = before.object.into_object();
    let new = host.exchanges("big-orders", &prepared, object);
    let new = new.expect("exchanged");
    assert_eq!(new.inputs, inputs);
    assert_eq!(new.plan.ports.out_ports().len(), 2);
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    host.push_at("returns", "r2", 2).await;
    quiet().await;
    let all = expected([("1", false), ("1", true), ("2", false)]);
    assert_eq!(got(&host, "email"), all);
    let now = ports(&host);
    assert_eq!(now.outputs[0].size, first.outputs[0].size);
    assert_eq!(now.inputs[0].input, first.inputs[0].input);
    assert_eq!(
        host.script("big-orders").objects().len(),
        2,
        "no third object"
    );
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// A call that is answered with `Ok` is carried out: the name came after the plan. The plan of the
/// second exchange was prepared after the last name, so it brings its own.
#[tokio::test(start_paused = true)]
async fn g6_a_name_that_comes_between_the_plan_and_the_exchange_stays() {
    let mut host = line().await;
    let name = |host: &Host| {
        let readers = host.runner.readers(&id("orders"), "out");
        readers.expect("a port")[0].name.to_string()
    };
    let settings = json!({});
    let inputs = [input("big-orders", "in", "orders", "out")];
    let prepares = |host: &Host, name: &str| {
        let named = |plan: &mut ComponentPlan| plan.name = name.to_owned();
        let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, named);
        let prepared = prepared.expect("prepared");
        let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
        (prepared, object.expect("an object"))
    };
    let first = prepares(&host, "big-orders");
    for new in ["large", "huge"] {
        let renamed = host.runner.renamed(&id("big-orders"), new);
        renamed.expect("a name");
        assert_eq!(name(&host), new);
    }
    let second = prepares(&host, "Big Orders");
    for ((prepared, object), expected) in [(first, "huge"), (second, "Big Orders")] {
        pauses(&mut host, "big-orders").await;
        let exchanged = host.exchanges("big-orders", &prepared, object);
        exchanged.expect("exchanged");
        assert_eq!(name(&host), expected);
        host.start("big-orders").await;
    }
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(host.received("email").last().map(String::as_str), Some("2"));
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// Counts in its index, and does not say when that fails.
struct Careless {
    index: IndexHandle,
}

#[derive(Settings)]
struct NoSettings {}

#[component("example/careless")]
impl ContinuousModel for Careless {
    type Settings = NoSettings;

    fn build(_: NoSettings, build: &Build) -> Result<Self> {
        let index = build.index()?;
        Ok(Self { index })
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        ports.needs(Need::IndexStore);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let results = &self.index.results;
        let _ = results.increment_value_count(0, OrderedFloat(1.0), 1).await;
        step.push("out", record.changes().to_vec())?;
        Ok(())
    }
}

/// C6: the graph sees a change of the index that failed, also of an object that was put back,
/// and of one whose plan has the same store as the plan before it.
#[tokio::test(start_paused = true)]
async fn u6_c6_an_object_that_is_put_back_has_its_index_again() {
    let mut host = line().await;
    let inputs = [input("big-orders", "in", "orders", "out")];
    let stores = [Arc::new(Store::default()), Arc::new(Store::default())];
    let of = |store: &Arc<Store>| {
        let store = index_store(store);
        move |plan: &mut ComponentPlan| plan.index = Some(store)
    };
    let none = json!({});
    let first = of(&stores[0]);
    changes::<Careless>(&mut host, "big-orders", &none, &inputs, first).await;
    // The first object has never pushed, and its sessions are of the first store.
    host.start("big-orders").await;
    let second = of(&stores[1]);
    let old = changes::<Careless>(&mut host, "big-orders", &none, &inputs, second).await;
    let prepared = host
        .runner
        .prepares(old.plan, old.inputs)
        .expect("prepared");
    let object = old.object.into_object();
    host.exchanges("big-orders", &prepared, object)
        .expect("exchanged");
    for same_store in [false, true] {
        if same_store {
            let first = of(&stores[0]);
            host.start("big-orders").await;
            changes::<Careless>(&mut host, "big-orders", &none, &inputs, first).await;
        }
        host.start("big-orders").await;
        quiet().await;
        stores[0].seen();
        stores[0].fails_add.store(true, SeqCst);
        host.push_at("orders", "2", 2).await;
        let failure = host.failure("big-orders").await;
        assert!(matches!(failure, Failure::Step { .. }), "{failure:?}");
        let text = failure.to_string();
        assert!(text.contains("a change of the index failed"), "{text}");
        assert_eq!(stores[0].seen(), (vec!["begin", "rollback"], 0));
        host.fail("big-orders").await;
    }
    replays(&mut host, &NAMES);
    host.no_event().await;
}

/// UF3: an object is built before the runner has the plan for it. No call of its index reaches
/// the store before the object is the one of the component. Then each does, and the graph sees
/// one that fails (C6).
#[tokio::test(start_paused = true)]
async fn uf3_c6_a_later_index_is_the_one_of_the_component_when_it_has_the_object() {
    let mut host = line().await;
    let (store, one) = (Arc::new(Store::default()), OrderedFloat(1.0));
    let mut ports = Ports::default();
    ports.needs(Need::IndexStore);
    let later = LaterIndex::new(&ports, true);
    let index = later.handle().expect("an index store");
    let object = Careless {
        index: index.clone(),
    };
    let object = object.into_object();

    let inputs = [input("big-orders", "in", "orders", "out")];
    let with_index = |plan: &mut ComponentPlan| plan.index = Some(index_store(&store));
    let prepared = host.prepares::<Careless>("big-orders", &json!({}), &inputs, with_index);
    let prepared = prepared.expect("prepared");
    pauses(&mut host, "big-orders").await;
    let refused = index.results.increment_value_count(0, one, 1).await;
    let text = refused.expect_err("a refusal").to_string();
    assert!(text.contains("the object is not in use yet"), "{text}");
    host.exchanges("big-orders", &prepared, object)
        .expect("exchanged");
    assert!(index.elements.clear().await.is_err());
    assert_eq!(store.seen(), (vec![], 0));

    let given = host.runner.gives_index(&id("big-orders"), &later);
    given.expect("the component is there");
    host.start("big-orders").await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    let (calls, count) = store.seen();
    assert_eq!(count, 1);
    assert_eq!(calls[calls.len() - 3..], ["begin", "add", "commit"]);
    store.fails_add.store(true, SeqCst);
    host.push_at("orders", "3", 3).await;
    let failure = host.failure("big-orders").await.to_string();
    assert!(
        failure.contains("a change of the index failed"),
        "{failure}"
    );
    assert_eq!(store.seen(), (vec!["begin", "rollback"], 1));
    host.fail("big-orders").await;
    replays(&mut host, &NAMES);
}

// ---- P7: a port that goes under a reader

/// `email` reads the port `out` of `big-orders`, which gives only `other` with this plan.
async fn without_out(host: &mut Host) -> (Prepared, ComponentObject) {
    let settings = json!({"outputs": ["other"]});
    let inputs = [input("big-orders", "in", "orders", "out")];
    let prepared = host.prepares::<ScriptedModel>("big-orders", &settings, &inputs, no_change);
    let prepared = prepared.expect("prepared");
    let object = host.staged_for::<ScriptedModel>(&prepared, &settings);
    pauses(host, "big-orders").await;
    (prepared, object.expect("an object"))
}

#[tokio::test(start_paused = true)]
async fn p7_a_reader_at_rest_of_a_port_that_goes_does_not_hold_its_sender_back() {
    let mut host = line().await;
    host.stop("email").await;
    let (prepared, object) = without_out(&mut host).await;
    host.exchanges("big-orders", &prepared, object)
        .expect("exchanged");
    host.start("big-orders").await;
    let ports = host.runner.ports_of(&id("email")).expect("its ports");
    assert!(ports.inputs.is_empty(), "{ports:?}");

    // The port is there again, and `email` with the same object restarts completely.
    let inputs = [input("big-orders", "in", "orders", "out")];
    changes::<ScriptedModel>(&mut host, "big-orders", &json!({}), &inputs, |plan| {
        plan.start = Start::FromInputs;
    })
    .await;
    host.connect("email", "big-orders");
    host.start("big-orders").await;
    host.start_as("email", StartedBy::Graph).await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    let all = expected([("1", false), ("1", true), ("2", false)]);
    assert_eq!(got(&host, "email"), all);
    assert_eq!(host.script("email").objects().len(), 1);
    replays(&mut host, &NAMES);
    host.no_event().await;
}

#[tokio::test(start_paused = true)]
async fn p7_a_running_reader_of_a_port_that_goes_refuses_the_exchange() {
    let mut host = line().await;
    let (prepared, object) = without_out(&mut host).await;
    let before = seen(&host, &NAMES);
    let so_far = actions(&host);
    let refused = host
        .runner
        .built_with(&prepared, object)
        .err()
        .expect("a refusal");
    let read = input("email", "in", "big-orders", "out");
    assert!(
        matches!(&refused.error, RunnerError::ReaderHasRun(input) if *input == read),
        "{refused:?}"
    );
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);
    // A stop that has not returned is no rest.
    host.runner
        .stops(&id("email"), StopMode::Drain)
        .expect("a stop");
    host.gets_back("email").await;
    let before = seen(&host, &NAMES);
    let so_far = actions(&host);
    let refused = host
        .runner
        .built_with(&prepared, refused.object)
        .err()
        .expect("a refusal");
    assert!(
        matches!(refused.error, RunnerError::ReaderHasRun(_)),
        "{refused:?}"
    );
    assert_eq!(actions(&host), so_far);
    assert_eq!(seen(&host, &NAMES), before);
    let hooks = host.object("email").hooks();
    hooks.stop(StopMode::Drain).await.expect("`stop`");
    host.runner.rests(&id("email")).expect("at rest");
    host.start("email").await;

    // The old object works on with its data.
    host.start_as("big-orders", StartedBy::Graph).await;
    host.push_at("orders", "2", 2).await;
    quiet().await;
    assert_eq!(got(&host, "email"), expected([("1", false), ("2", false)]));
    host.no_event().await;
}

/// G9: a reader that lost its place is in error until a person starts it, also when its sender
/// gets another plan meanwhile, and when it loses another input with that.
#[tokio::test(start_paused = true)]
async fn g9_the_error_of_a_reader_outlives_the_exchange_of_its_sender() {
    for loses_an_input in [false, true] {
        let mut host = Host::new();
        host.source("orders", 1).await;
        host.add_with::<ScriptedModel>(
            "big-orders",
            1,
            json!({"outputs": ["out", "more"]}),
            |plan| {
                plan.start = Start::Empty;
            },
        );
        host.connect("big-orders", "orders");
        host.begins("big-orders").await;
        let two = json!({"inputs": ["in", "more"]});
        host.add_with::<ScriptedReaction>("email", 1, two, |plan| plan.start = Start::Empty);
        host.connect_ports("email", "in", "big-orders", "out");
        host.connect_ports("email", "more", "big-orders", "more");
        host.begins("email").await;
        host.script("big-orders").sends("more", |_| Changes::new());
        host.stop("email").await;
        for number in 1..=3 {
            host.push_at("orders", &number.to_string(), number).await;
            quiet().await;
        }
        let told = host.told_behind().await;
        assert!(told.iter().any(|told| told.contains(" lost")), "{told:?}");
        let outs = match loses_an_input {
            true => json!({"outputs": ["early", "out"]}),
            false => json!({"outputs": ["early", "out", "more"]}),
        };
        let inputs = [input("big-orders", "in", "orders", "out")];
        changes::<ScriptedModel>(&mut host, "big-orders", &outs, &inputs, no_change).await;
        host.start("big-orders").await;
        if loses_an_input {
            let outs = json!({"outputs": ["out", "more"]});
            changes::<ScriptedModel>(&mut host, "big-orders", &outs, &inputs, no_change).await;
            host.connect_ports("email", "more", "big-orders", "more");
            host.start("big-orders").await;
        }
        host.start_as("email", StartedBy::Graph).await;
        let failure = host.failure("email").await;
        assert!(
            matches!(&failure, Failure::LostItsPlace(lost)
            if lost.len() == 1 && lost[0].port == "in"),
            "{failure:?}"
        );
        host.fail("email").await;
        host.start("email").await;
        host.push_at("orders", "4", 4).await;
        quiet().await;
        assert_eq!(host.received("email"), ["4"], "{loses_an_input}");
        replays(&mut host, &["orders", "big-orders"]);
        host.no_event().await;
    }
}
