// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The kit for one component does what the graph does, or refuses.

use drasi_contracts::{
    contract::{graph_side::ReadPorts, testing::LoneComponent, ComponentType, Loss},
    telemetry::Counter,
};
use drasi_plugin_sdk::prelude::*;

/// Sends each change on through each of its OUT ports.
#[derive(Settings)]
struct Passes {
    #[setting(default = Vec::from(["out".to_owned()]))]
    outputs: Vec<String>,
}

#[component("example/passes")]
impl ContinuousModel for Passes {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        for output in &settings.outputs {
            let output = ports.output(output);
            output.schema(Schema::node("Order").property("total", PropertyType::Float));
        }
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.port() == "in" {
            step.notify_at("due", "1", step.graph_time() + Duration::from_secs(60))
                .await?;
        } else {
            let time = record.changes()[0].time();
            step.state().put("time", time).await?;
            return Ok(());
        }
        for output in &self.outputs {
            step.push(output, record.changes().to_vec())?;
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::of([Change::insert(
            Node::new("Order", "7").set("total", "many"),
        )]))
    }
}

/// A change that a component passes on keeps the time that it came with, which is the
/// Graph Time of the test.
fn at_zero(change: Change) -> Change {
    change.at(SourceTime::default())
}

fn order(id: &str) -> Change {
    Change::insert(Node::new("Order", id).set("total", 10))
}

async fn passes() -> Result<LoneComponent> {
    LoneComponent::started::<Passes>(serde_json::json!({})).await
}

#[tokio::test]
async fn b2_a_load_sends_nothing() -> Result<()> {
    let graph = passes().await?;
    graph.load("in", order("1")).await?;
    assert_eq!(graph.side().sent("out"), []);
    graph.step("in", order("2")).await?;
    assert_eq!(graph.side().sent("out"), [at_zero(order("2"))]);
    Ok(())
}

#[tokio::test]
async fn c8_each_change_of_a_record_has_a_time_and_none_has_that_of_another() -> Result<()> {
    let graph = passes().await?;
    graph.side().set_graph_time(GraphTime::from_millis(9000));
    let timed = order("1").at(SourceTime::from_millis(5000));
    let times = |record: &Record| -> Vec<_> {
        let times = record.changes().iter().map(Change::time);
        times.map(|time| time.map(SourceTime::as_millis)).collect()
    };
    let changes = vec![order("2"), timed.clone(), order("3")];
    let live = graph.record("in", changes.clone());
    assert_eq!(times(&live), [Some(9000), Some(5000), Some(9000)]);
    assert_eq!(live.source_time().as_millis(), 9000);
    assert_eq!(graph.record("in", timed).source_time().as_millis(), 5000);
    Ok(())
}

#[tokio::test]
async fn c8_the_records_of_a_step_have_the_time_of_the_record_that_caused_it() -> Result<()> {
    let time = SourceTime::from_millis;
    let settings = serde_json::json!({ "outputs": ["out", "lines"] });
    let graph = LoneComponent::started::<Remakes>(settings).await?;
    graph.side().set_graph_time(GraphTime::from_millis(9000));
    let changes = vec![order("1").at(time(5000)), order("2").at(time(7000))];
    graph.step("in", changes).await?;
    // The first change names another time, and the second one names none.
    let sent = vec![order("1").at(time(1)), order("2").at(time(5000))];
    for port in ["out", "lines"] {
        assert_eq!(graph.side().timed(port), [(time(5000), sent.clone())]);
    }
    Ok(())
}

/// Makes each order again, on each OUT port. Order 1 says that it happened at 1.
#[derive(Settings)]
struct Remakes {
    outputs: Vec<String>,
}

#[component("example/remakes")]
impl ContinuousModel for Remakes {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        for output in &settings.outputs {
            ports.output(output);
        }
        Ok(())
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        for output in &self.outputs {
            let first = order("1").at(SourceTime::from_millis(1));
            step.push(output, vec![first, order("2")])?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn c8_a_push_of_a_source_has_the_time_of_its_first_change() -> Result<()> {
    let time = SourceTime::from_millis;
    let graph = LoneComponent::started::<TwoPorts>(serde_json::json!({})).await?;
    graph.side().set_graph_time(GraphTime::from_millis(9000));
    graph.run().await?;
    let orders = vec![order("1").at(time(5000)), order("2").at(time(9000))];
    let lines = vec![order("3").at(time(9000))];
    let side = graph.side();
    let after = (time(9000), lines.clone());
    assert_eq!(side.timed("orders"), [(time(5000), orders)]);
    assert_eq!(side.timed("lines"), [(time(5000), lines), after]);
    Ok(())
}

/// Pushes to two ports at once, and then to one.
#[derive(Settings)]
struct TwoPorts {}

#[component("example/two-ports")]
impl Source for TwoPorts {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        ports.output("lines");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let first = order("1").at(SourceTime::from_millis(5000));
        let both = out.push("orders", vec![first, order("2")]);
        both.and("lines", order("3")).await?;
        out.push("lines", order("3")).await?;
        Ok(())
    }
}

#[tokio::test]
async fn c8_a_notice_has_the_time_at_which_it_was_due() -> Result<()> {
    let graph = passes().await?;
    graph.step("in", order("1")).await?;
    graph.advance(Duration::from_secs(3600)).await?;
    let time = graph.state().get::<SourceTime>("time").await?;
    assert_eq!(time, Some(SourceTime::from_millis(60_000)));
    Ok(())
}

#[tokio::test]
async fn c1_a_port_that_the_component_does_not_have_is_refused() -> Result<()> {
    let graph = passes().await?;
    let refused = |error: Result<()>| error.err().map(|error| error.to_string());
    assert_eq!(
        refused(graph.step("ordrs", order("1")).await).as_deref(),
        Some("the component has no IN port `ordrs`")
    );
    assert_eq!(
        refused(graph.step("due", order("1")).await).as_deref(),
        Some("only notices come through `due`")
    );
    let refused = graph.present_state("typo").await.map(drop);
    assert_eq!(
        refused.unwrap_err().to_string(),
        "the component has no OUT port `typo`"
    );
    Ok(())
}

#[tokio::test]
async fn c3_a_present_state_that_does_not_fit_its_port_is_refused() -> Result<()> {
    let refused = passes().await?.present_state("out").await.unwrap_err();
    assert!(matches!(
        refused.as_push(),
        Some(PushError::DoesNotFit { place, .. }) if place == "7"
    ));
    Ok(())
}

#[tokio::test]
async fn g6_new_settings_bring_their_ports() -> Result<()> {
    let mut graph = passes().await?;
    let two = serde_json::json!({ "outputs": ["out", "lines"] });
    let refused = graph.rebuild(two.clone()).unwrap_err().to_string();
    assert!(refused.contains("begin_again"), "{refused}");
    assert_eq!(graph.change_settings(two).await?, Loss::Data);
    graph.step("in", order("1")).await?;
    assert_eq!(graph.side().sent("lines"), [at_zero(order("1"))]);
    graph
        .begin_again(serde_json::json!({ "outputs": ["rest"] }))
        .await?;
    graph.start().await?;
    graph.step("in", order("2")).await?;
    assert_eq!(graph.side().sent("rest"), [at_zero(order("2"))]);
    Ok(())
}

/// Runs what a test gives it as numbers: a push of each one, and then the end.
#[derive(Settings)]
struct Pushes {
    /// The position of each push, or null.
    positions: Vec<Option<u64>>,
    #[setting(default = false)]
    for_ever: bool,
}

#[component("example/pushes")]
impl Source for Pushes {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        ports.output("lines");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        for position in &self.positions {
            let push = out.push("orders", order("1")).with_state("last", *position);
            match position {
                Some(position) => push.as_of(*position).await?,
                None => push.await?,
            }
        }
        if !self.for_ever {
            return Ok(());
        }
        loop {
            out.push("orders", order("1")).await?;
        }
    }
}

#[tokio::test]
async fn b4_the_positions_of_a_port_are_there_on_all_pushes_and_never_go_down() -> Result<()> {
    let run = async |positions: &[Option<u64>]| -> Result<(Option<String>, Option<u64>)> {
        let settings = serde_json::json!({ "positions": positions });
        let graph = LoneComponent::started::<Pushes>(settings).await?;
        let refused = graph.run().await.err();
        assert!(refused.as_ref().is_none_or(|error| !error.is_retryable()));
        let last = graph.state().get::<Option<u64>>("last").await?;
        Ok((refused.map(|error| error.to_string()), last.flatten()))
    };
    // One commit in several pushes has one position.
    assert_eq!(run(&[Some(4), Some(5), Some(5)]).await?, (None, Some(5)));
    assert_eq!(run(&[None, None]).await?, (None, None));
    // Nothing of a refused push is stored.
    let (refused, last) = run(&[Some(5), Some(4)]).await?;
    let refused = refused.unwrap_or_default();
    assert!(refused.contains("`orders`") && refused.contains('4') && refused.contains('5'));
    assert_eq!(last, Some(5));
    let (refused, last) = run(&[Some(5), None]).await?;
    assert!(refused.is_some_and(|refused| refused.contains("`orders`") && refused.contains('5')));
    assert_eq!(last, Some(5));
    let (refused, last) = run(&[None, Some(5)]).await?;
    assert!(refused.is_some_and(|refused| refused.contains("`orders`") && refused.contains('5')));
    assert_eq!(last, None);
    Ok(())
}

#[tokio::test]
async fn run_until_fails_when_run_ends_too_early() -> Result<()> {
    let settings = serde_json::json!({ "positions": [1, 2] });
    let graph = LoneComponent::started::<Pushes>(settings).await?;
    graph.run_until("orders", 2).await?;
    let early = LoneComponent::started::<Pushes>(serde_json::json!({ "positions": [1] })).await?;
    let error = early.run_until("orders", 2).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "`run` ended when `orders` had 1 of 2 records"
    );
    Ok(())
}

#[test]
fn s3_a_loop_of_pushes_gives_up_its_turn() {
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let settings = serde_json::json!({ "positions": [], "forEver": true });
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let ends = runtime.map(|runtime| {
            runtime.block_on(async {
                let graph = LoneComponent::started::<Pushes>(settings).await?;
                graph.run_until("orders", 3).await
            })
        });
        done.send(ends.is_ok_and(|ends| ends.is_ok()))
    });
    assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(true));
}

/// Pushes nothing and then something to one port.
#[derive(Settings)]
struct EmptyFirst {}

#[component("example/empty-first")]
impl ContinuousModel for EmptyFirst {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        step.push("out", vec![])?;
        Ok(step.push("out", record.changes().to_vec())?)
    }
}

#[tokio::test]
async fn c6_a_push_of_nothing_is_the_one_push_of_its_port_too() -> Result<()> {
    let graph = LoneComponent::started::<EmptyFirst>(serde_json::json!({})).await?;
    let refused = graph.step("in", order("1")).await.unwrap_err();
    assert!(matches!(refused.as_push(), Some(PushError::SecondPush { port }) if port == "out"));
    Ok(())
}

#[derive(Settings)]
struct OneName {}

#[component("example/one-name")]
impl ContinuousModel for OneName {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("orders");
        ports.output("orders");
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn c1_an_in_port_and_an_out_port_have_two_names() -> Result<()> {
    let refused = ComponentType::of::<OneName>()?.ports(&serde_json::json!({}));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "`orders` is an IN port and an OUT port: each port has a name of its own"
    );
    Ok(())
}

#[tokio::test]
async fn p2_a_step_comes_after_the_start_and_before_the_stop() -> Result<()> {
    let mut graph = LoneComponent::of::<Passes>(serde_json::json!({}))?;
    let refused = graph.step("in", order("1")).await.unwrap_err();
    assert!(refused.to_string().contains("not started"), "{refused}");
    graph.start().await?;
    graph.step("in", order("1")).await?;
    graph.stop(StopMode::Drain).await?;
    assert!(graph.step("in", order("1")).await.is_err());
    graph.start().await?;
    graph.step("in", order("1")).await?;
    assert_eq!(graph.side().sent("out").len(), 2);
    Ok(())
}

/// Uses two maps in each step. The id of the change says what the step does.
#[derive(Settings)]
struct Maps {}

#[component("example/maps")]
impl ContinuousModel for Maps {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let (mut names, mut seen) = (step.state().map("names"), step.state().map("seen"));
        match record.changes()[0].id() {
            "first" => {
                for name in ["a", "b", "d"] {
                    names.put(name, name).await?;
                }
            }
            "wrong" => {
                names.get::<u64>("a").await?;
            }
            _ => {
                names.remove("a").await?;
                names.put("b", "new").await?;
                names.put("c", String::from("c")).await?;
            }
        }
        let all: Vec<(String, String)> = names.entries().try_collect().await?;
        seen.put("all", &all).await
    }
}

#[tokio::test]
async fn c6_a_map_shows_what_the_step_wrote() -> Result<()> {
    let mut graph = LoneComponent::started::<Maps>(serde_json::json!({})).await?;
    graph.step("in", order("first")).await?;
    let refused = graph.step("in", order("wrong")).await.unwrap_err();
    let why = refused.to_string();
    assert!(
        why.contains("`a` in the map `names`") && why.contains("u64"),
        "{why}"
    );
    graph.start().await?;

    graph.step("in", order("1")).await?;
    let all: Option<Vec<(String, String)>> = graph.state().map("seen").get("all").await?;
    let expected = [("b", "new"), ("c", "c"), ("d", "d")];
    let expected = expected.map(|(key, value)| (key.to_owned(), value.to_owned()));
    assert_eq!(all, Some(expected.into()));
    Ok(())
}

#[tokio::test]
async fn c6_a_map_that_outlives_its_step_stores_nothing_in_silence() -> Result<()> {
    let graph = LoneComponent::started::<Pushes>(serde_json::json!({ "positions": [] })).await?;
    let state = graph.outputs().state_to_write();
    let mut late = state.map("names");
    let push = graph.outputs().push("orders", order("1"));
    push.and_state(state).await?;
    assert!(late.put("a", 1).await.is_err());
    assert!(late.get::<u64>("a").await.is_err());
    assert!(late.entries::<u64>().try_collect::<Vec<_>>().await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_value_that_cannot_be_stored_has_an_error_of_its_own() -> Result<()> {
    struct Never;
    impl serde::Serialize for Never {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("never"))
        }
    }
    let graph = LoneComponent::started::<Pushes>(serde_json::json!({ "positions": [] })).await?;
    let push = graph.outputs().push("orders", order("1"));
    let refused = push.with_state("last", Never).await.unwrap_err();
    assert!(matches!(&refused, PushError::NotStorable { key, .. } if key == "last"));
    assert!(!Error::from(refused).is_retryable());
    Ok(())
}

/// Asks for a notice, and takes it back in a step that fails.
#[derive(Settings)]
struct TakesBack {}

#[component("example/takes-back")]
impl ContinuousModel for TakesBack {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.is_notice() {
            step.push("out", record.changes().to_vec())?;
        } else if record.changes()[0].is_delete() {
            step.withdraw_notice("due", "1").await?;
            return Err(Error::retryable("no answer"));
        } else {
            step.notify_at("due", "1", step.graph_time()).await?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn c6_a_notice_that_a_failed_step_took_back_still_comes() -> Result<()> {
    let mut graph = LoneComponent::started::<TakesBack>(serde_json::json!({})).await?;
    graph.step("in", order("1")).await?;
    assert!(graph.step("in", Change::delete("1")).await.is_err());
    graph.start().await?;
    graph.advance(Duration::ZERO).await?;
    assert_eq!(graph.side().sent("out").len(), 1);
    Ok(())
}

/// Sends an order to `orders`, and to `lines` what does not fit there, with its place.
#[derive(Settings)]
struct HalfFits {}

#[component("example/half-fits")]
impl Source for HalfFits {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders").schema(Schema::node("Order"));
        ports.output("lines").schema(Schema::node("Line"));
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let push = out.push("orders", order("1")).and("lines", order("2"));
        push.with_state("last", 1).await?;
        Ok(())
    }
}

#[tokio::test]
async fn c6_a_push_of_which_one_port_does_not_fit_leaves_nothing() -> Result<()> {
    let graph = LoneComponent::started::<HalfFits>(serde_json::json!({})).await?;
    let refused = graph.run().await.unwrap_err();
    assert!(matches!(
        refused.as_push(),
        Some(PushError::DoesNotFit { .. })
    ));
    assert_eq!(graph.side().sent("orders"), []);
    assert_eq!(graph.state().get::<u64>("last").await?, None);
    Ok(())
}

// What the kit does as the graph does it, or refuses.

/// A component that asks for a notice at once in each step for a notice.
#[derive(Settings)]
struct GoesRound {}

#[component("example/goes-round")]
impl ContinuousModel for GoesRound {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("due");
        Ok(())
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        step.notify_at("due", "again", step.graph_time()).await
    }
}

#[tokio::test]
async fn c10_a_component_that_asks_for_ever_at_one_time_is_told_so() -> Result<()> {
    let graph = LoneComponent::started::<GoesRound>(serde_json::json!({})).await?;
    graph.step("in", order("1")).await?;
    let error = graph.advance(Duration::ZERO).await.unwrap_err().to_string();
    assert!(
        error.contains("10000 new notices") && error.contains("`again` of `due`"),
        "{error}"
    );
    Ok(())
}

/// Passes each order on through `out`, and gives a present state at `at` in its log.
#[derive(Settings)]
struct Log {
    pushes: Vec<Option<u64>>,
    at: u64,
}

#[component("example/log")]
impl Source for Log {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        for position in &self.pushes {
            let push = out.push("orders", order("1"));
            match position {
                Some(position) => push.as_of(*position).await?,
                None => push.await?,
            }
        }
        Ok(())
    }

    async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
        Ok(Present::of([order("1")]).as_of(self.at))
    }
}

async fn log(pushes: &[Option<u64>], at: u64) -> Result<LoneComponent> {
    LoneComponent::started::<Log>(serde_json::json!({ "pushes": pushes, "at": at })).await
}

#[tokio::test]
async fn b4_the_first_push_or_the_first_starting_data_decides_about_positions() -> Result<()> {
    // The starting data has a position, so a push without one is refused.
    let graph = log(&[None], 7).await?;
    graph.present_state("orders").await?;
    let refused = graph.run().await.unwrap_err();
    assert!(
        matches!(
            refused.as_push(),
            Some(PushError::WrongPosition {
                last: Some(7),
                position: None,
                ..
            })
        ),
        "{refused}"
    );
    // The pushes have none, so starting data with one is refused.
    let graph = log(&[None], 7).await?;
    graph.run().await?;
    let refused = graph.present_state("orders").await.unwrap_err().to_string();
    assert!(refused.contains("its pushes have none"), "{refused}");
    Ok(())
}

#[tokio::test]
async fn b4_starting_data_from_before_the_end_of_the_log_loses_the_reader() -> Result<()> {
    for (at, is_lost) in [(6, true), (7, false), (8, false)] {
        let graph = log(&[Some(5), Some(7)], at).await?;
        graph.run().await?;
        let given = graph.present_state("orders").await;
        let why = given.err().map(|error| error.to_string());
        assert_eq!(why.is_some(), is_lost, "{at}: {why:?}");
        assert!(why.is_none_or(|why| why.contains("loses its place")));
    }
    Ok(())
}

/// Reads the inputs of the definition, and has a port `big` that it names.
#[derive(Settings)]
struct ReadsAll {
    big: Option<String>,
}

#[component("example/reads-all")]
impl Reaction for ReadsAll {
    fn ports(settings: &Self, ports: &mut Ports) -> Result<()> {
        ports.inputs();
        if let Some(big) = &settings.big {
            ports.input(big).labels(["BigOrder"]);
        }
        Ok(())
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn c1_the_test_gives_the_names_of_the_inputs_of_the_definition() -> Result<()> {
    let text = |error: Error| error.to_string();
    let graph = LoneComponent::started::<ReadsAll>(serde_json::json!({})).await?;
    let refused = graph.step("orders", order("1")).await.map_err(text);
    assert!(refused.is_err_and(|why| why.contains("LoneComponent::with_inputs")));

    let mut graph = graph.with_inputs(["orders", "lines"])?;
    graph.step("orders", order("1")).await?;
    let refused = graph.step("ordrs", order("1")).await.map_err(text);
    let expected = "the component has no IN port `ordrs`";
    assert_eq!(refused, Err(expected.to_owned()));
    // The new settings name an input that the definition does not give.
    let big = |name: &str| serde_json::json!({ "big": name });
    let refused = graph.begin_again(big("big-orders")).await.map_err(text);
    assert!(refused.is_err_and(|why| why.contains("big-orders")));
    graph.begin_again(big("lines")).await?;
    graph.start().await?;
    graph.step("lines", order("1")).await?;

    let graph = LoneComponent::of::<ReadsAll>(big("big-orders"))?;
    let refused = graph.with_inputs(["orders"]).err().map(text);
    assert!(refused.is_some_and(|why| why.contains("big-orders")));
    Ok(())
}

/// Cannot be built with a limit of 0.
struct Limited(u64);

#[derive(Settings)]
struct Limit {
    #[setting(keeps_data)]
    limit: u64,
}

#[component("example/limited")]
impl ContinuousModel for Limited {
    type Settings = Limit;

    fn ports(settings: &Limit, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        for number in 0..settings.limit.max(1) / 10 {
            ports.output(&format!("out{number}"));
        }
        Ok(())
    }

    fn build(settings: Limit, _: &Build) -> Result<Self> {
        match settings.limit {
            0 | 20 => Err(Error::permanent("no such limit")),
            limit => Ok(Self(limit)),
        }
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        step.state().put("limit", self.0).await
    }
}

#[tokio::test]
async fn g6_an_object_that_cannot_be_built_leaves_the_old_one_with_its_ports() -> Result<()> {
    let limit = |limit: u64| serde_json::json!({ "limit": limit });
    let mut graph = LoneComponent::started::<Limited>(limit(10)).await?;
    graph.step("in", order("1")).await?;
    assert!(graph.rebuild(limit(20)).is_err());
    assert!(graph.begin_again(limit(20)).await.is_err());
    assert!(graph.change_settings(limit(20)).await.is_err());
    assert_eq!(graph.side().ports().out_ports().len(), 1);
    // It runs, and it has its data.
    assert_eq!(graph.state().get::<u64>("limit").await?, Some(10));
    graph.step("in", order("1")).await?;
    assert_eq!(graph.change_settings(limit(15)).await?, Loss::Object);
    graph.step("in", order("1")).await?;
    assert_eq!(graph.state().get::<u64>("limit").await?, Some(15));
    Ok(())
}

#[tokio::test]
async fn b2_starting_data_comes_in_records_of_one_time_and_at_most_a_hundred() -> Result<()> {
    let mut graph = passes().await?;
    graph
        .side()
        .set_graph_time(GraphTime::from_millis(1_700_000_000_000));
    let unknown = SourceTime::default();
    let old = SourceTime::from_millis(5000);
    let mut changes: Changes = (0..150).map(|id| order(&id.to_string())).collect();
    changes.push(order("a").at(old));
    changes.push(order("b"));
    let load = graph.starting_records("in", changes.clone());
    let sizes = load.iter().map(|record| record.changes().len());
    assert_eq!(sizes.collect::<Vec<_>>(), [100, 50, 1, 1]);
    let times = load.iter().map(Record::source_time);
    assert_eq!(times.collect::<Vec<_>>(), [unknown, unknown, old, unknown]);
    // The real time where the sender gave one, and otherwise 0.
    let all = load.iter().flat_map(|record| record.changes());
    assert!(all
        .map(Change::time)
        .all(|time| time == Some(unknown) || time == Some(old)));

    // The ids name the reader, its IN port, the load and the record.
    let ids = |records: &[Record]| -> Vec<String> {
        records
            .iter()
            .map(|record| record.id().to_string())
            .collect()
    };
    let first = ids(&load);
    assert!(first[0].ends_with("/in/1/1") && first[3].ends_with("/in/1/4"));
    assert!(ids(&graph.starting_records("in", order("c")))[0].ends_with("/in/2/1"));

    // A live record of a sender that began again has a new epoch.
    assert!(ids(&[graph.record("in", order("1"))])[0].ends_with("/out/1/1"));
    let settings = serde_json::json!({});
    graph.begin_again(settings).await?;
    assert!(ids(&[graph.record("in", order("1"))])[0].ends_with("/out/2/1"));
    Ok(())
}

/// Sends what it gets, and turns nothing off by itself: the test does.
#[derive(Settings)]
struct Waits {}

#[component("example/waits")]
impl ContinuousModel for Waits {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        tokio::task::yield_now().await;
        Ok(step.push("out", record.changes().to_vec())?)
    }
}

#[tokio::test]
async fn f4_a_step_ends_when_the_switch_goes_off_and_no_new_one_begins() -> Result<()> {
    let graph = LoneComponent::started::<Waits>(serde_json::json!({})).await?;
    {
        let mut step = std::pin::pin!(graph.step("in", order("1")));
        assert!(futures::poll!(step.as_mut()).is_pending());
        graph.side().switch_off("maintenance");
        step.await?;
    }
    assert_eq!(graph.side().sent("out").len(), 1);
    let refused = graph.step("in", order("2")).await.unwrap_err();
    assert!(refused.to_string().contains("maintenance"), "{refused}");
    // The component did not fail.
    graph.side().switch_on();
    graph.step("in", order("2")).await
}

#[tokio::test]
async fn f3_a_source_that_does_not_run_can_push_nothing() -> Result<()> {
    let settings = serde_json::json!({ "positions": [1] });
    let mut graph = LoneComponent::of::<Pushes>(settings)?;
    let out = graph.outputs();
    let push = async || out.push("orders", order("1")).as_of(1).await;
    assert!(matches!(push().await, Err(PushError::NotRunning)));
    graph.start().await?;
    push().await?;
    graph.run().await?;
    assert!(matches!(push().await, Err(PushError::NotRunning)));
    graph.start().await?;
    graph.pause().await?;
    assert!(push().await.is_err());
    graph.resume().await?;
    push().await?;
    graph.stop(StopMode::Drain).await?;
    assert!(matches!(push().await, Err(PushError::NotRunning)));
    Ok(())
}

#[tokio::test]
async fn g2_a_component_that_failed_takes_no_step_until_it_is_started_again() -> Result<()> {
    let mut graph = LoneComponent::started::<TakesBack>(serde_json::json!({})).await?;
    assert!(graph.step("in", Change::delete("1")).await.is_err());
    let refused = graph.step("in", order("1")).await.unwrap_err();
    assert!(refused.to_string().contains("has failed"), "{refused}");
    graph.start().await?;
    graph.step("in", order("1")).await
}

/// Asks for two notices on each of two ports. Each notice takes back all the others.
#[derive(Settings)]
struct TwoClocks {}

#[component("example/two-clocks")]
impl ContinuousModel for TwoClocks {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        ports.notice("early");
        ports.notice("late");
        ports.output("out");
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        for (port, at) in [("early", 10), ("late", 20)] {
            for key in ["1", "2"] {
                if record.is_notice() {
                    step.withdraw_notice(port, key).await?;
                } else {
                    step.notify_at(port, key, GraphTime::from_millis(at))
                        .await?;
                }
            }
        }
        if record.is_notice() {
            let notice = Change::insert(Row::new(record.port()));
            step.push("out", notice)?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn c10_only_the_notice_that_is_on_its_way_comes_when_it_is_withdrawn() -> Result<()> {
    let graph = LoneComponent::started::<TwoClocks>(serde_json::json!({})).await?;
    graph.step("in", order("1")).await?;
    graph.advance(Duration::from_secs(1)).await?;
    // One for each port was on its way, and the other two were not.
    let sent = graph.side().sent("out");
    let ports: Vec<_> = sent.iter().map(Change::id).collect();
    assert_eq!(ports, ["early", "late"]);
    Ok(())
}

#[tokio::test]
async fn s8_a_buffer_holds_at_least_one_record_and_changes_only_while_data_flows() -> Result<()> {
    let settings = serde_json::json!({ "positions": [] });
    let graph = LoneComponent::started::<Pushes>(settings).await?;
    let out = graph.outputs();
    let orders = out.port("orders")?;
    assert!(orders.resize(0).await.is_err());
    orders.resize(5).await?;
    graph.side().switch_off("maintenance");
    let refused = orders.resize(6).await.unwrap_err();
    assert!(refused.to_string().contains("maintenance"), "{refused}");
    assert_eq!(orders.size(), 5);
    Ok(())
}

#[tokio::test]
async fn c6_a_map_gives_its_entries_in_the_order_of_the_keys() -> Result<()> {
    let graph = LoneComponent::started::<Pushes>(serde_json::json!({ "positions": [] })).await?;
    let out = graph.outputs();
    let state = out.state_to_write();
    for key in ["d", "a10", "b", "a2"] {
        state.map("names").put(key, key).await?;
    }
    out.push("orders", vec![]).and_state(state).await?;

    // What a step wrote and what is stored are one map.
    let state = out.state_to_write();
    let mut names = state.map("names");
    names.put("c", "c").await?;
    names.put("b", "new").await?;
    names.put("z", "z").await?;
    names.remove("a10").await?;
    names.remove("y").await?;
    let entries: Vec<(String, String)> = names.entries().try_collect().await?;
    let entries: Vec<_> = entries.iter().map(|(k, v)| (&**k, &**v)).collect();
    let expected = [
        ("a2", "a2"),
        ("b", "new"),
        ("c", "c"),
        ("d", "d"),
        ("z", "z"),
    ];
    assert_eq!(entries, expected);
    let stored = graph.state().map("names").entries::<String>();
    let stored: Vec<(String, String)> = stored.try_collect().await?;
    let keys: Vec<_> = stored.iter().map(|(key, _)| &**key).collect();
    assert_eq!(keys, ["a10", "a2", "b", "d"]);
    Ok(())
}

/// Counts the orders that come.
struct Counts {
    orders: Counter,
}

#[derive(Settings)]
struct CountsAs {
    name: String,
    /// It counts their changes with the same name.
    changes: Option<bool>,
}

#[component("example/counts")]
impl Reaction for Counts {
    type Settings = CountsAs;

    fn ports(_: &CountsAs, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    fn build(settings: CountsAs, build: &Build) -> Result<Self> {
        let metrics = build.metrics();
        let orders = metrics.counter(&settings.name, MetricUnit::Records, "Orders that came")?;
        if settings.changes == Some(true) {
            let metrics = build.metrics();
            let _ = metrics.counter(&settings.name, MetricUnit::Changes, "Their changes")?;
        }
        Ok(Self { orders })
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        self.orders.increment(1);
        Ok(())
    }
}

#[tokio::test]
async fn a_component_with_metrics_of_its_own_needs_no_telemetry() -> Result<()> {
    let graph = LoneComponent::started::<Counts>(serde_json::json!({ "name": "orders" })).await?;
    graph.step("in", order("1")).await
}

#[test]
fn a_wrong_name_of_a_metric_fails_in_the_kit_too() {
    for (settings, name) in [
        (serde_json::json!({ "name": "Orders Read" }), "Orders Read"),
        (
            serde_json::json!({ "name": "orders", "changes": true }),
            "orders",
        ),
    ] {
        let built = LoneComponent::of::<Counts>(settings);
        let error = built.err().expect("a wrong name");
        assert!(error.to_string().contains(&format!("'{name}'")), "{error}");
        assert!(!error.is_retryable());
    }
}
