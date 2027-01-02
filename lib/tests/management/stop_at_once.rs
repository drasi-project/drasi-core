// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How a change stops components when its request says `.stop_at_once()`: each of them ends its
//! work at once, and what waits for it is lost (P5 and G4 of
//! `lib/spec/rules/computation-graph.md`, decision 109). `how_a_change_stops.rs` has the same
//! changes without the word.
//!
//! `orders` is a source, `big-orders` reads it and `email` reads `big-orders`. The clock is
//! paused in every test, so it goes on only when no task can.

use std::{
    future::{Future, IntoFuture as _},
    sync::{Arc, Mutex},
    time::Duration,
};

use drasi_contracts::contract::{prelude::*, Data, StopMode};
use drasi_lib::{
    definition::{GraphDefinition, ResourceRole},
    graph::LifecycleState,
    management::{ApplyOptions, ChangeStop, HostChange, Request},
    status::Problem,
};
use drasi_scripted_components::{Gate, Hook, Scripts};
use tokio::time::Instant;

use super::{
    component_log::only_at,
    how_a_change_stops::{
        a_moment, accepted, both_work, has_left, is_applied, waits_after, Corp, Host,
    },
    stores,
    unit_change::HOUR,
};
use crate::support::{
    definition::id,
    flowing::{self, orders, sent, Flowing, FIRST, SECOND, TIME},
    query::Plugins,
    scripted_instance::{
        builder, disposed_with, entered, in_time, settle, state, stopped_with, yaml, DEFINITION,
    },
};

/// The two words, and what `stop` is told with each.
const WORDS: [(ChangeStop, StopMode); 2] = [
    (ChangeStop::DrainThenStop, StopMode::Drain),
    (ChangeStop::StopAtOnce, StopMode::Abort),
];

/// The word as a value.
fn says(change_stop: impl Into<Option<ChangeStop>>) -> ApplyOptions {
    ApplyOptions {
        change_stop: change_stop.into(),
        ..ApplyOptions::default()
    }
}

/// The running example and `audit`, which reads `orders` and takes another setting while it
/// runs.
fn with_audit(setting: u64) -> anyhow::Result<GraphDefinition> {
    yaml(&format!(
        "{DEFINITION}  audit: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [orders], \
         config: {{ liveSetting: {setting} }} }}\n"
    ))
}

/// The change is applied before the clock goes on by as much as a second: it waits for no step,
/// and for no limit.
async fn at_once(
    graph: &Flowing,
    change: impl Future<Output = anyhow::Result<u64>>,
) -> anyhow::Result<()> {
    let began = Instant::now();
    let revision = change.await?;
    is_applied(graph, revision).await?;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(1), "it took {took:?}");
    Ok(())
}

/// The last word counts, and [`ApplyOptions`] says one as a word does.
#[tokio::test(start_paused = true)]
async fn u5_a_request_says_how_its_change_stops() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let email = graph.script("email");
    let removal = || graph.core.remove_component("email");
    let [(drains, drain), (at_once, abort)] = WORDS;
    let cases = [
        (removal(), drain),
        (removal().drain_then_stop(), drain),
        (removal().stop_at_once(), abort),
        (removal().stop_at_once().drain_then_stop(), drain),
        (removal().drain_then_stop().stop_at_once(), abort),
        (removal().options(says(None)), drain),
        (removal().options(says(drains)), drain),
        (removal().options(says(at_once)), abort),
        (removal().stop_at_once().options(says(None)), abort),
        (removal().stop_at_once().options(says(drains)), drain),
        (removal().options(says(at_once)).drain_then_stop(), drain),
    ];
    for (number, (removal, told)) in (1..).zip(cases) {
        let removed = accepted(removal).await?;
        is_applied(&graph, removed).await?;
        let stops = stopped_with(&email);
        assert_eq!(
            (stops.len(), stops.last()),
            (number, Some(&told)),
            "case {number}"
        );
        let is_back = accepted(graph.core.apply(yaml(DEFINITION)?)).await?;
        is_applied(&graph, is_back).await?;
    }
    graph.shut_down().await
}

/// Each kind of request that can remove a component.
#[tokio::test(start_paused = true)]
async fn u5_every_kind_of_request_says_how_its_change_stops() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let core = builder(&scripts, DEFINITION).with_host_owner("desk");
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let graph = Flowing { scripts, core };
    let core = &graph.core;
    let mut without = yaml(DEFINITION)?;
    let email = std::mem::take(&mut without.reactions);
    let removed = accepted(core.apply(without.clone())).await?;
    is_applied(&graph, removed).await?;
    core.save_snapshot("without-email").await?;

    let mut audit = with_audit(1)?;
    audit.sources.clear();
    audit.continuous_models.clear();
    audit.reactions.remove("email");
    // The host has a reaction of its own.
    let host = |put, remove| {
        core.apply(Request::host(HostChange {
            owner: "desk".to_owned(),
            put,
            remove,
        }))
    };
    let mut view = GraphDefinition::new();
    let entries = email.into_values().map(|it| ("desk.view".to_owned(), it));
    view.reactions.extend(entries);
    let of_the_host = vec!["desk.view".to_owned()];

    for (what, name, removal) in [
        ("a full definition", "email", core.apply(without)),
        (
            "a partial one",
            "email",
            core.apply(Request::merge(audit).remove("email")),
        ),
        ("a removal", "email", core.remove_component("email")),
        ("a snapshot", "email", core.apply_snapshot("without-email")),
        (
            "a host's own change",
            "desk.view",
            host(GraphDefinition::new(), of_the_host),
        ),
    ] {
        let is_there = match name {
            "email" => core.apply(yaml(DEFINITION)?),
            _ => host(view.clone(), Vec::new()),
        };
        let is_there = accepted(is_there).await?;
        is_applied(&graph, is_there).await?;
        let reader = graph.script(name);
        let before = stopped_with(&reader).len();
        let removed = accepted(removal.stop_at_once()).await?;
        is_applied(&graph, removed).await?;
        let told = stopped_with(&reader).split_off(before);
        assert_eq!(told, [StopMode::Abort], "{what}");
    }
    graph.shut_down().await
}

/// `big-orders` works on order 3 with two behind it, and `email` on what came of order 1 with
/// one behind it. Neither step ever ends.
#[tokio::test(start_paused = true)]
async fn p5_g5_a_removal_with_stop_waits_for_no_step() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let _never_end = both_work(&graph).await?;
    let removal = graph.core.remove_component("big-orders").stop_at_once();
    at_once(&graph, accepted(removal)).await?;
    assert_eq!(graph.got("big-orders", "in"), sent(FIRST, 1, orders(1..=2)));
    assert_eq!(graph.got("email", "in"), []);
    has_left(&graph, "big-orders", &[StopMode::Abort]).await;
    waits_after(&graph, "email", StopMode::Abort, &["big-orders"]).await?;
    graph.all_run(&["orders"]).await?;
    graph.got_no_hook(&["orders"]);
    let line = "ends its work at once, as the change says";
    only_at(&graph.core, "email", line, 1).await?;
    graph.shut_down().await
}

/// A person has stopped `big-orders`, and `email` still has two of its results.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_of_a_removed_component_at_rest_stops_in_the_way_of_the_change(
) -> anyhow::Result<()> {
    for ((word, told), finished) in WORDS.into_iter().zip([2, 0]) {
        let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
        let on_one = graph.script("email").hold_step();
        graph.come_to(&["big-orders"], "orders", 1..=2).await?;
        entered(&on_one).await?;
        in_time("the stop", graph.core.stop_component("big-orders")).await?;
        let removal = graph.core.remove_component("big-orders");
        let revision = accepted(removal.options(says(word))).await?;
        on_one.release();
        is_applied(&graph, revision).await?;
        let results = sent(FIRST, 1, orders(1..=finished));
        assert_eq!(graph.got("email", "in"), results, "{word:?}");
        has_left(&graph, "big-orders", &[StopMode::Drain]).await;
        waits_after(&graph, "email", told, &["big-orders"]).await?;
        graph.shut_down().await?;
    }
    Ok(())
}

/// The `run` of `orders` goes on, or it has ended by itself. `email` is not stopped: its sender
/// stays.
#[tokio::test(start_paused = true)]
async fn p5_a_source_stops_in_the_way_of_the_change() -> anyhow::Result<()> {
    for (word, told) in WORDS {
        for ends in [false, true] {
            let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
            graph.flow(1..=1).await?;
            if ends {
                graph.script("orders").end_run();
                a_moment().await;
            }
            let removal = graph.core.remove_component("orders").options(says(word));
            let revision = accepted(removal).await?;
            is_applied(&graph, revision).await?;
            has_left(&graph, "orders", &[told]).await;
            waits_after(&graph, "big-orders", told, &["orders"]).await?;
            graph.got_no_hook(&["email"]);
            graph.shut_down().await?;
        }
    }
    Ok(())
}

/// The same change gives `email` another input, so its old object works on until the new one is
/// ready, on what `big-orders` had sent.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_that_gets_another_input_works_on() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let [_never_ends, on_one] = both_work(&graph).await?;
    let build = graph.script("email").hold(Hook::Initialize);
    let moved = DEFINITION.replace("inputs: [big-orders]", "inputs: [orders]");
    let mut change = yaml(&moved)?;
    change.continuous_models.clear();
    let revision = accepted(graph.core.apply(change).stop_at_once()).await?;
    entered(&build).await?;
    on_one.release();
    a_moment().await;
    assert_eq!(graph.got("email", "in"), sent(FIRST, 1, orders(1..=2)));
    build.release();
    is_applied(&graph, revision).await?;
    has_left(&graph, "big-orders", &[StopMode::Abort]).await;
    graph.all_run(&["orders", "email"]).await?;
    graph.shut_down().await
}

/// Two records of each model wait for `all-orders`, and `big-orders` leaves. The place at
/// `rush-orders` ends when `all-orders` begins again, which is when `big-orders` is back (B7).
#[tokio::test(start_paused = true)]
async fn p5_a11_a_reader_keeps_its_place_at_its_other_sender() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), flowing::DEFINITION).await?;
    let step = graph.script("all-orders").hold_step();
    let all = ["big-orders", "rush-orders", "audit"];
    graph.come_to(&all, "orders", 1..=2).await?;
    entered(&step).await?;
    let behind = || async {
        let readers = graph.core.component("rush-orders").await?.readers;
        let mut readers = readers.into_iter();
        let reader = readers.find(|reader| reader.name == "all-orders");
        anyhow::Ok(reader.map(|reader| reader.behind))
    };
    assert_eq!(behind().await?, Some(2));
    let removal = graph.core.remove_component("big-orders").stop_at_once();
    at_once(&graph, accepted(removal)).await?;
    assert_eq!(behind().await?, Some(2));
    for port in ["big", "rush"] {
        assert_eq!(graph.got("all-orders", port), [], "{port}");
    }
    waits_after(&graph, "all-orders", StopMode::Abort, &["big-orders"]).await?;
    graph.got_no_hook(&["orders", "rush-orders", "email", "audit"]);

    let is_back = accepted(graph.core.apply(yaml(flowing::DEFINITION)?)).await?;
    is_applied(&graph, is_back).await?;
    assert_eq!(behind().await?, Some(0));
    graph.flow(3..=3).await?;
    graph.all_run(&flowing::ALL).await?;
    let last = graph.got("email", "in").pop();
    assert!(
        matches!(&last, Some((_, SECOND, _))),
        "`all-orders` began again: {last:?}"
    );
    // The same object stops again, and no change says how.
    in_time("the stop", graph.core.stop_component("all-orders")).await?;
    let told = stopped_with(&graph.script("all-orders"));
    assert_eq!(told, [StopMode::Abort, StopMode::Drain]);
    graph.shut_down().await
}

/// A person stops `big-orders`, and it is removed while it still works.
#[tokio::test(start_paused = true)]
async fn p5_a_stop_that_runs_keeps_its_way() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let [model, email] = both_work(&graph).await?;
    let asks = graph.core.clone();
    let stop = tokio::spawn(async move { asks.stop_component("big-orders").await });
    a_moment().await;
    assert_eq!(
        state(&graph.core, "big-orders").await?,
        LifecycleState::Stopping
    );
    let removal = graph.core.remove_component("big-orders").stop_at_once();
    let revision = accepted(removal).await?;
    // Its step is cut already, so its gate holds nobody.
    email.release();
    a_moment().await;
    model.release();
    is_applied(&graph, revision).await?;
    in_time("the stop", stop).await??;
    assert_eq!(graph.got("big-orders", "in"), sent(FIRST, 1, orders(1..=5)));
    assert_eq!(graph.got("email", "in"), []);
    has_left(&graph, "big-orders", &[StopMode::Drain]).await;
    waits_after(&graph, "email", StopMode::Abort, &["big-orders"]).await?;
    graph.shut_down().await
}

/// The first `stop` of `big-orders` fails, and the graph calls it again.
#[tokio::test(start_paused = true)]
async fn p5_p8_the_retry_of_a_stop_keeps_its_way() -> anyhow::Result<()> {
    for (word, told) in WORDS {
        let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
        graph.flow(1..=1).await?;
        let not_yet = Error::retryable("it is in use");
        graph.script("big-orders").fail_next(Hook::Stop, not_yet);
        let removal = graph.core.remove_component("big-orders");
        let revision = accepted(removal.options(says(word))).await?;
        is_applied(&graph, revision).await?;
        has_left(&graph, "big-orders", &[told; 2]).await;
        waits_after(&graph, "email", told, &["big-orders"]).await?;
        graph.shut_down().await?;
    }
    Ok(())
}

/// The identity provider of `big-orders` leaves. `email` is not stopped: its sender stays in the
/// graph. When the provider is there again, order 3 comes again, whose step was cut.
#[tokio::test(start_paused = true)]
async fn p6_p5_a_user_of_a_resource_stops_at_once() -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let corp = Arc::new(Corp {
        user: scripts.script("big-orders"),
        closed_after: Mutex::default(),
    });
    let kind = "test.identity-provider/corp";
    let kinds = stores::provider_kind(ResourceRole::IdentityProvider, kind)?;
    let host = Plugins::new(Arc::new(Host(corp.clone()))).providers(kinds);
    let uses = "big-orders: { identity: corp, config: { needs: [identity] }, kind";
    let without = DEFINITION.replacen("big-orders: { kind", uses, 1);
    let with = format!("{without}identityProviders: {{ corp: {{ kind: {kind} }} }}\n");
    let core = builder(&scripts, &with)
        .with_plugins(&host)
        .with_graph_clock(Arc::new(|| GraphTime::from_millis(TIME)));
    let core = core.build().await?;
    in_time("the start", core.start()).await?;
    settle(&core).await?;
    let graph = Flowing { scripts, core };

    let [_never_ends, email] = both_work(&graph).await?;
    let began = Instant::now();
    let leaves = graph.core.apply(yaml(&without)?).stop_at_once();
    accepted(leaves).await?;
    let model = graph.script("big-orders");
    assert_eq!(stopped_with(&model), [StopMode::Abort]);
    assert_eq!(disposed_with(&model), [Data::Keep]);
    assert_eq!(
        corp.closed_after.lock().expect("the hooks").last(),
        Some(&Hook::Dispose)
    );
    assert!(began.elapsed() < Duration::from_secs(1));
    graph.got_no_hook(&["orders", "email"]);

    let is_back = accepted(graph.core.apply(yaml(&with)?)).await?;
    email.release();
    is_applied(&graph, is_back).await?;
    for name in ["big-orders", "email"] {
        let got = graph.got(name, "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=5)), "{name}");
    }
    graph.shut_down().await
}

/// `email` reads the OUT port `more` of `big-orders`, and a change of `big-orders` takes the port
/// away.
#[tokio::test(start_paused = true)]
async fn p7_p5_a_reader_of_a_port_that_goes_stops_at_once() -> anyhow::Result<()> {
    let without = DEFINITION.replace(
        "inputs: [big-orders]",
        "inputs: [{ from: big-orders, port: more }]",
    );
    let inputs = "bootstrap: none, inputs: [orders]";
    let ports = format!("{inputs}, config: {{ outputs: [out, more] }}");
    let with = without.replacen(inputs, &ports, 1);
    let graph = Flowing::open(Scripts::new(), &with).await?;
    let _never_ends = graph.script("email").hold_step();
    graph.come_to(&["big-orders"], "orders", 1..=2).await?;
    entered(&_never_ends).await?;
    let change = graph.core.apply(yaml(&without)?).stop_at_once();
    at_once(&graph, accepted(change)).await?;
    assert_eq!(graph.got("email", "in"), []);
    assert_eq!(stopped_with(&graph.script("email")), [StopMode::Abort]);
    assert_eq!(state(&graph.core, "email").await?, LifecycleState::Blocked);
    let causes = graph.core.needs_fixing().await?;
    assert!(
        matches!(&causes[..], [it] if it.holds_back == ["email"]
            && matches!(&it.problem, Problem::DoesNotFit { port: Some(port), .. } if port == "more")),
        "{causes:?}"
    );
    graph.all_run(&["orders", "big-orders"]).await?;
    graph.shut_down().await
}

/// The change removes `big-orders` and gives `audit` another setting, and the `start` of `audit`
/// goes on. With the word nobody waits for it.
#[tokio::test(start_paused = true)]
async fn p5_a_removal_with_stop_waits_for_no_hook() -> anyhow::Result<()> {
    for ((word, told), finished) in WORDS.into_iter().zip([5, 2]) {
        let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
        let audit = accepted(graph.core.apply(with_audit(1)?)).await?;
        is_applied(&graph, audit).await?;
        in_time("the stop", graph.core.stop_component("audit")).await?;
        let start = graph.script("audit").hold(Hook::Start);
        let asks = graph.core.clone();
        let starts = tokio::spawn(async move { asks.start_component("audit").await });
        entered(&start).await?;

        let gates = both_work(&graph).await?;
        let mut change = with_audit(2)?;
        change.continuous_models.clear();
        let revision = accepted(graph.core.apply(change).options(says(word))).await?;
        // A step that was cut already is at no gate.
        gates.iter().for_each(Gate::release);
        a_moment().await;
        let got = graph.got("big-orders", "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=finished)), "{word:?}");

        start.release();
        in_time("the start", starts).await??;
        is_applied(&graph, revision).await?;
        let got = graph.got("big-orders", "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=finished)), "{word:?}");
        has_left(&graph, "big-orders", &[told]).await;
        waits_after(&graph, "email", told, &["big-orders"]).await?;
        graph.all_run(&["orders", "audit"]).await?;
        graph.shut_down().await?;
    }
    Ok(())
}

/// The ID of a request stands for the first one, and so for its word.
#[tokio::test(start_paused = true)]
async fn u2_a_repeated_request_with_the_other_word_gets_its_first_answer() -> anyhow::Result<()> {
    let [drains, at_once] = WORDS;
    for ((first, told), (other, _), finished) in [(drains, at_once, 5), (at_once, drains, 2)] {
        let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
        let gates = both_work(&graph).await?;
        let removal = |word| {
            let removal = graph.core.remove_component("big-orders");
            removal.request_id("big-orders-leaves").options(says(word))
        };
        let answer = in_time("the request", removal(first).into_future()).await?;
        a_moment().await;
        let goes_on = async {
            a_moment().await;
            gates.iter().for_each(Gate::release);
        };
        let (again, ()) = tokio::join!(removal(other).into_future(), goes_on);
        assert_eq!(again?.receipt, answer.receipt);
        is_applied(&graph, answer.revision).await?;
        let got = graph.got("big-orders", "in");
        assert_eq!(got, sent(FIRST, 1, orders(1..=finished)), "{first:?}");
        has_left(&graph, "big-orders", &[told]).await;
        waits_after(&graph, "email", told, &["big-orders"]).await?;
        graph.shut_down().await?;
    }
    Ok(())
}

/// A removal deletes both connections of `big-orders`. With the word the records on them are
/// lost, also while the readers run.
#[tokio::test(start_paused = true)]
async fn v1_a_preview_lists_what_a_stop_at_once_loses() -> anyhow::Result<()> {
    let graph = Flowing::open(Scripts::new(), DEFINITION).await?;
    let gates = both_work(&graph).await?;
    let preview = || graph.core.preview(Request::removal("big-orders"));
    let lost = |preview: drasi_lib::management::Preview| {
        let lost = preview.change.erased_unread.into_iter();
        let lost = lost.map(|it| (it.producer, it.subscriber));
        lost.collect::<Vec<_>>()
    };
    let first = in_time("the preview", preview().into_future()).await?;
    for (says_it, expected) in [
        (preview(), vec![]),
        (preview().drain_then_stop(), vec![]),
        // What an all-or-nothing change removes finishes its work.
        (preview().stop_at_once().all_or_nothing(HOUR), vec![]),
        (
            preview().stop_at_once(),
            vec![("orders", "big-orders"), ("big-orders", "email")],
        ),
    ] {
        let preview = in_time("the preview", says_it.into_future()).await?;
        // The data of the components is another matter.
        assert_eq!(preview.loses, first.loses);
        let ids = |(from, to)| (id(&graph.core, from), id(&graph.core, to));
        let mut expected: Vec<_> = expected.into_iter().map(ids).collect();
        let mut lost = lost(preview);
        expected.sort();
        lost.sort();
        assert_eq!(lost, expected);
    }
    a_moment().await;
    graph.got_no_hook(&["orders", "big-orders", "email"]);
    graph.all_run(&["orders", "big-orders", "email"]).await?;
    gates.iter().for_each(Gate::release);
    graph.at_rest().await?;
    graph.shut_down().await
}
