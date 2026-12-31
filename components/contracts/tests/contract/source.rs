// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.1 The smallest source.

use drasi_contracts::contract::testing::LoneComponent;

use drasi_plugin_sdk::prelude::*;

/// Sends one new order at each interval.
#[derive(Settings)]
pub struct Counter {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, keeps_data)]
    every_ms: u64,
}

#[component("example/counter")]
impl Source for Counter {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms)).await;
            last += 1;
            let order = Node::new("Order", last.to_string()).set("total", last * 10);
            out.push("orders", Change::insert(order))
                .with_state("last", last)
                .await?;
        }
    }
}

// How a web source tells its caller (1.1).
struct Response {
    status: u16,
    body: String,
    headers: Vec<(&'static str, &'static str)>,
}

impl Response {
    fn status(status: u16) -> Self {
        Self::json(status, "")
    }

    fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            headers: Vec::new(),
        }
    }

    fn header(mut self, name: &'static str, value: &'static str) -> Self {
        self.headers.push((name, value));
        self
    }
}

async fn answer(out: &Outputs, changes: Changes) -> Response {
    match out.push("events", changes).await {
        Ok(()) => Response::status(204),
        Err(PushError::SwitchedOff(why)) => Response::json(503, &why).header("Retry-After", "5"),
        Err(PushError::DoesNotFit { place, reason }) => {
            Response::json(422, &format!("{place}: {reason}"))
        }
        Err(_) => Response::status(503),
    }
}

struct Events;

#[derive(Settings)]
struct NoSettings {}

#[component("example/events")]
impl Source for Events {
    type Settings = NoSettings;

    fn build(_: NoSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn ports(_: &NoSettings, ports: &mut Ports) -> Result<()> {
        ports.output("events").schema(Schema::node("Event"));
        ports.output("lines");
        Ok(())
    }

    async fn run(&self, _: &Outputs) -> Result<()> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn the_source_pushes_and_goes_on_from_its_state() -> Result<()> {
    let mut graph = LoneComponent::started::<Counter>(serde_json::json!({ "everyMs": 1 })).await?;
    graph.run_until("orders", 3).await?;
    assert_eq!(
        graph.change_settings(serde_json::json!({})).await?,
        Loss::Object
    );
    graph.run_until("orders", 4).await?;

    let sent = graph.side().sent("orders");
    let ids: Vec<_> = sent.iter().map(Change::id).collect();
    assert_eq!(ids, ["1", "2", "3", "4"]);
    assert_eq!(sent[3].number("total"), Some(40.0));
    assert_eq!(graph.state().get::<u64>("last").await?, Some(4));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn f3_a_push_while_the_switch_is_off_is_refused_with_the_reason() -> Result<()> {
    let graph = LoneComponent::started::<Counter>(serde_json::json!({})).await?;
    graph.side().switch_off("the user turned `orders` off");

    let refused = graph.outputs().push("orders", vec![]).await.unwrap_err();
    assert!(matches!(&refused, PushError::SwitchedOff(why) if why.contains("the user")));
    assert!(Error::from(refused).is_retryable());

    // `run` gives the refusal on, and that is no failure: it is called again.
    graph.run().await?;
    assert!(graph.side().sent("orders").is_empty());
    assert_eq!(graph.state().get::<u64>("last").await?, None);
    graph.side().switch_on();
    graph.run_until("orders", 1).await
}

#[tokio::test]
async fn a_web_source_tells_its_caller() -> Result<()> {
    let graph = LoneComponent::started::<Events>(serde_json::Value::Null).await?;
    let out = graph.outputs();
    let event = || Changes::from(Change::insert(Node::new("Event", "1")));

    assert_eq!(answer(&out, event()).await.status, 204);
    let wrong = answer(&out, Change::insert(Node::new("Order", "1")).into()).await;
    assert_eq!(
        (wrong.status, wrong.body.as_str()),
        (422, "1: `events` has no node `Order`")
    );
    graph.side().switch_off("closed");
    let closed = answer(&out, event()).await;
    assert_eq!((closed.status, closed.body.as_str()), (503, "closed"));
    assert_eq!(closed.headers, [("Retry-After", "5")]);
    Ok(())
}

#[tokio::test]
async fn c6_a_push_to_two_ports_is_one_step() -> Result<()> {
    let graph = LoneComponent::started::<Events>(serde_json::Value::Null).await?;
    let out = graph.outputs();
    let event = || Change::insert(Node::new("Event", "1"));

    out.push("events", event()).and("lines", event()).await?;
    assert_eq!(graph.side().sent("events"), [event()]);
    assert_eq!(graph.side().sent("lines"), [event()]);

    let refused = out
        .push("events", event())
        .and("nowhere", event())
        .with_state("at", 1);
    assert!(matches!(refused.await, Err(PushError::NoSuchPort { port }) if port == "nowhere"));
    let twice = out.push("events", event()).and("events", event());
    assert!(matches!(twice.await, Err(PushError::SecondPush { port }) if port == "events"));
    assert_eq!(graph.side().sent("events").len(), 1);
    assert_eq!(out.state().get::<u64>("at").await?, None);

    out.push("events", vec![]).with_state("at", 2).await?;
    assert_eq!(graph.side().sent("events").len(), 1);
    assert_eq!(out.state().get::<u64>("at").await?, Some(2));
    Ok(())
}

/// The handle fails, once and with the name, and not each call of it.
#[tokio::test]
async fn c1_a_port_that_the_component_does_not_have_has_no_handle() -> Result<()> {
    let graph = LoneComponent::started::<Events>(serde_json::Value::Null).await?;
    let out = graph.outputs();
    assert_eq!(out.port("events")?.size(), 1000);
    let refused = Error::from(out.port("event").err().expect("no such port"));
    assert_eq!(refused.to_string(), "the component has no OUT port `event`");
    assert!(!refused.is_retryable());
    Ok(())
}

#[tokio::test]
async fn a_task_can_hold_the_outputs_and_the_object() -> Result<()> {
    let graph = LoneComponent::started::<Events>(serde_json::Value::Null).await?;
    let out = graph.outputs();
    let event = Change::insert(Node::new("Event", "1"));
    tokio::spawn(async move { out.push("events", event).await }).await??;
    assert_eq!(graph.side().sent("events").len(), 1);
    tokio::spawn(async move { graph.run_until("events", 1).await }).await?
}

#[tokio::test]
async fn c6_a_push_writes_the_state_as_a_step_does() -> Result<()> {
    let graph = LoneComponent::started::<Events>(serde_json::Value::Null).await?;
    let out = graph.outputs();
    let event = || Change::insert(Node::new("Event", "1"));
    out.push("events", vec![]).with_state("old", 1).await?;

    let mut state = out.state_to_write();
    state.map("places").put("eu", 7).await?;
    state.remove("old").await?;
    assert_eq!(state.map("places").get::<u64>("eu").await?, Some(7));
    assert_eq!(state.get::<u64>("old").await?, None);
    // Nothing is stored before the push, and nothing with a refused one.
    assert_eq!(out.state().get::<u64>("old").await?, Some(1));
    let refused = out.push("nowhere", event()).and_state(state).await;
    assert!(matches!(refused, Err(PushError::NoSuchPort { port }) if port == "nowhere"));
    assert_eq!(out.state().get::<u64>("old").await?, Some(1));

    let mut state = out.state_to_write();
    state.map("places").put("eu", 8).await?;
    state.put("last", 1).await?;
    state.remove("old").await?;
    let push = out.push("events", event()).and_state(state);
    push.with_state("last", 2).await?;
    assert_eq!(out.state().map("places").get::<u64>("eu").await?, Some(8));
    assert_eq!(out.state().get::<u64>("old").await?, None);
    assert_eq!(out.state().get::<u64>("last").await?, Some(2));
    assert_eq!(graph.side().sent("events"), [event()]);
    Ok(())
}
