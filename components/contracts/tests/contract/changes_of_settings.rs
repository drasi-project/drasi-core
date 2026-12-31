// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.10 What a change of the settings loses.

use drasi_contracts::contract::{
    graph_side::{ReadInPort, ReadPorts},
    testing::{loses, LoneComponent},
    ComponentType,
};
use drasi_plugin_sdk::prelude::*;

#[derive(Settings)]
struct WindowSettings {
    seconds: u64,
}

struct Window;

#[component("example/window")]
impl ContinuousModel for Window {
    type Settings = WindowSettings;

    fn build(_: WindowSettings, _: &Build) -> Result<Self> {
        Ok(Self)
    }

    fn loses(change: &Planned<'_, WindowSettings>) -> Result<Loss> {
        if change.new.seconds > change.old.seconds {
            return Err(Error::permanent("a window can only get shorter")); // the change is refused
        }
        Ok(if change.inputs_changed {
            Loss::Data
        } else {
            Loss::Object
        }) // Object: a new object, data kept
    }

    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn g6_a_component_judges_a_change_itself() -> Result<()> {
    let seconds = |seconds: u64| serde_json::json!({ "seconds": seconds });
    let loses = |new, inputs| loses::<Window>(&seconds(60), &seconds(new), inputs, vec![]);
    assert_eq!(loses(30, false)?, Loss::Object);
    assert_eq!(loses(30, true)?, Loss::Data);
    assert_eq!(
        loses(90, false).unwrap_err().to_string(),
        "a window can only get shorter"
    );
    Ok(())
}

#[test]
fn g6_the_marks_answer_for_the_other_components() -> Result<()> {
    let settings = |token: &str| serde_json::json!({ "url": "u", "token": token });
    let of = |new, inputs, transforms| {
        loses::<crate::webhook::Webhook>(&settings("a"), &settings(new), inputs, transforms)
    };
    assert_eq!(of("a", false, vec![])?, Loss::None);
    assert_eq!(of("b", false, vec![])?, Loss::Object);
    assert_eq!(of("a", true, vec![])?, Loss::Data);
    assert_eq!(of("a", false, vec!["in".to_owned()])?, Loss::Data);

    let settings = |min: f64| serde_json::json!({ "property": "total", "min": min });
    let loss = loses::<crate::model::AtLeast>(&settings(100.0), &settings(200.0), false, vec![])?;
    assert_eq!(loss, Loss::Data);
    Ok(())
}

#[derive(Settings)]
struct OneByOne {
    size: u64,
}

#[component("example/one-by-one")]
impl Service for OneByOne {
    fn loses(change: &Planned<'_, Self>) -> Result<Loss> {
        Err(Error::permanent(format!(
            "`{}` of {} stays at {}",
            change.name, change.instance_id, change.old.size
        )))
    }

    async fn run(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn g6_a_component_knows_which_one_is_asked() -> Result<()> {
    let (old, new) = (
        serde_json::json!({ "size": 1 }),
        serde_json::json!({ "size": 2 }),
    );
    let refused = ComponentType::of::<OneByOne>()?.loss_of(&Planned {
        instance_id: &InstanceId::new("shop"),
        name: "orders",
        old: &old,
        new: &new,
        inputs_changed: false,
        transforms_changed: vec![],
    });
    assert_eq!(
        refused.unwrap_err().to_string(),
        "`orders` of shop stays at 1"
    );
    Ok(())
}

#[derive(Settings)]
pub struct CounterSettings {
    /// The time between two orders, in milliseconds.
    #[setting(default = 1000, live)]
    every_ms: u64,
}

/// Sends one new order at each interval, which can change while it runs.
pub struct LiveCounter {
    every_ms: Live<u64>,
}

#[component("example/live-counter")]
impl Source for LiveCounter {
    type Settings = CounterSettings;

    fn build(settings: CounterSettings, _: &Build) -> Result<Self> {
        let every_ms = Live::new(settings.every_ms);
        Ok(Self { every_ms })
    }

    fn ports(_: &CounterSettings, ports: &mut Ports) -> Result<()> {
        ports.output("orders");
        Ok(())
    }

    async fn settings_changed(&self, new: CounterSettings) -> Result<()> {
        self.every_ms.set(new.every_ms);
        Ok(())
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        let mut last: u64 = out.state().get("last").await?.unwrap_or(0);
        loop {
            sleep(Duration::from_millis(self.every_ms.get())).await;
            last += 1;
            out.push(
                "orders",
                Change::insert(Node::new("Order", last.to_string())),
            )
            .with_state("last", last)
            .await?;
        }
    }
}

/// `settings_changed` runs beside `run`, which goes on with the new value.
#[tokio::test(start_paused = true)]
async fn uf4_a_live_setting_reaches_a_source_that_runs() -> Result<()> {
    let of = |every_ms: u64| serde_json::json!({ "everyMs": every_ms });
    assert_eq!(
        loses::<LiveCounter>(&of(1000), &of(10), false, vec![])?,
        Loss::None
    );
    let graph = LoneComponent::started::<LiveCounter>(of(1000)).await?;
    let start = tokio::time::Instant::now();
    let change = async {
        graph.side().wait_for("orders", 1).await;
        graph.object().any().settings_changed(of(10)).await
    };
    let (ran, changed) = tokio::join!(graph.run_until("orders", 11), change);
    ran.and(changed)?;
    // One order at the old interval, at most one more, and the others at the new one.
    assert!(start.elapsed() < Duration::from_millis(2500));
    assert_eq!(graph.state().get::<u64>("last").await?, Some(11));
    Ok(())
}

/// Says in its state which settings it has, and if its object was told them. It fails at an
/// order while its limit is 0.
struct Marks {
    settings: MarkSettings,
    from: std::sync::Mutex<Option<u64>>,
}

#[derive(Clone, Settings)]
struct MarkSettings {
    #[setting(default = 1, live)]
    limit: u64,
    #[setting(default = 1, keeps_data)]
    every: u64,
    #[setting(default = 1)]
    window: u64,
    /// How many OUT ports there are.
    #[setting(default = 1, keeps_data)]
    outputs: u64,
    /// The name of the IN port.
    #[setting(default = "in", live)]
    input: String,
}

#[component("example/marks")]
impl ContinuousModel for Marks {
    type Settings = MarkSettings;

    fn build(settings: MarkSettings, _: &Build) -> Result<Self> {
        let from = std::sync::Mutex::new(None);
        Ok(Self { settings, from })
    }

    fn ports(settings: &MarkSettings, ports: &mut Ports) -> Result<()> {
        ports.input(&settings.input);
        for number in 0..settings.outputs {
            ports.output(&format!("out{number}"));
        }
        Ok(())
    }

    async fn settings_changed(&self, new: MarkSettings) -> Result<()> {
        use drasi_contracts::sync::MutexExt;
        *self.from.lock_recover() = Some(new.limit);
        Ok(())
    }

    async fn step(&self, _: Record, step: &mut Step<'_>) -> Result<()> {
        use drasi_contracts::sync::MutexExt;
        let steps = step.state().get::<u64>("steps").await?.unwrap_or(0) + 1;
        step.state().put("steps", steps).await?;
        let told = *self.from.lock_recover();
        step.state().put("told", u64::from(told.is_some())).await?;
        let limit = told.unwrap_or(self.settings.limit);
        if limit == 0 {
            return Err(Error::permanent("the limit is 0"));
        }
        step.state().put("limit", limit).await
    }
}

#[tokio::test]
async fn g6_new_settings_do_what_their_marks_say() -> Result<()> {
    let settings = |limit, every, window| serde_json::json!({ "limit": limit, "every": every, "window": window });
    let mut graph = LoneComponent::started::<Marks>(settings(1, 1, 1)).await?;
    let seen = async |graph: &LoneComponent| -> Result<(Option<u64>, Option<u64>)> {
        graph.step("in", Change::delete("1")).await?;
        let state = graph.state();
        Ok((state.get("steps").await?, state.get("limit").await?))
    };
    assert_eq!(seen(&graph).await?, (Some(1), Some(1)));
    assert_eq!(graph.change_settings(settings(2, 1, 1)).await?, Loss::None);
    assert_eq!(seen(&graph).await?, (Some(2), Some(2)));
    let loss = graph.change_settings(settings(3, 2, 1)).await?;
    assert_eq!(loss, Loss::Object);
    assert_eq!(seen(&graph).await?, (Some(3), Some(3)));
    assert_eq!(graph.change_settings(settings(3, 2, 2)).await?, Loss::Data);
    assert_eq!(seen(&graph).await?, (Some(1), Some(3)));
    Ok(())
}

/// The object that a component has gets the settings, whether or not it is started. After a
/// failure a new object goes on with the data.
#[tokio::test]
async fn g6_a_component_that_is_not_started_gets_live_settings_on_its_object() -> Result<()> {
    let settings = |limit| serde_json::json!({ "limit": limit });
    let seen = async |graph: &LoneComponent| -> Result<[Option<u64>; 3]> {
        graph.step("in", Change::delete("1")).await?;
        let state = graph.state();
        Ok([
            state.get("steps").await?,
            state.get("limit").await?,
            state.get("told").await?,
        ])
    };
    let mut graph = LoneComponent::of::<Marks>(settings(1))?;
    assert_eq!(graph.change_settings(settings(2)).await?, Loss::None);
    graph.start().await?;
    assert_eq!(seen(&graph).await?, [1, 2, 1].map(Some));
    graph.stop(StopMode::Drain).await?;
    assert_eq!(graph.change_settings(settings(0)).await?, Loss::None);
    graph.start().await?;
    assert!(seen(&graph).await.is_err());
    assert_eq!(graph.change_settings(settings(4)).await?, Loss::None);
    assert_eq!(seen(&graph).await?, [2, 4, 0].map(Some));
    Ok(())
}

/// For the graph they are a removal and an addition.
#[tokio::test]
async fn g6_new_settings_that_change_the_ports_lose_the_data_whatever_their_marks_say() -> Result<()>
{
    let old = serde_json::json!({ "limit": 1 });
    // One mark says that the data stays, and one that the object stays too.
    for new in [
        serde_json::json!({ "limit": 1, "outputs": 2 }),
        serde_json::json!({ "limit": 1, "input": "orders" }),
    ] {
        let mut graph = LoneComponent::started::<Marks>(old.clone()).await?;
        graph.step("in", Change::delete("1")).await?;
        assert_eq!(loses::<Marks>(&old, &new, false, vec![])?, Loss::Data);
        assert_eq!(graph.change_settings(new).await?, Loss::Data);
        assert_eq!(graph.state().get::<u64>("steps").await?, None);
        let ports = graph.side().ports();
        assert_eq!(
            ports.out_ports().len() + usize::from(ports.in_ports()[0].name() == "orders"),
            2
        );
    }
    Ok(())
}

#[test]
fn g6_the_greater_loss_wins() -> Result<()> {
    let all = |limit, every, window| MarkSettings {
        limit,
        every,
        window,
        outputs: 1,
        input: "in".to_owned(),
    };
    let old = all(1, 1, 1);
    assert_eq!(old.marked_loss(&all(2, 2, 1)), Loss::Object);
    assert_eq!(old.marked_loss(&all(1, 2, 2)), Loss::Data);
    assert_eq!(old.marked_loss(&all(2, 2, 2)), Loss::Data);
    // The order of the fields does not count.
    let all = |window, every, limit| GreatestFirst {
        window,
        every,
        limit,
    };
    let old = all(1, 1, 1);
    assert_eq!(old.marked_loss(&all(1, 2, 2)), Loss::Object);
    assert_eq!(old.marked_loss(&all(2, 1, 2)), Loss::Data);
    assert_eq!(old.marked_loss(&all(2, 2, 1)), Loss::Data);
    Ok(())
}

#[derive(Settings)]
struct GreatestFirst {
    window: u64,
    #[setting(keeps_data)]
    every: u64,
    #[setting(live)]
    limit: u64,
}

#[derive(Settings)]
struct Deaf {
    #[setting(live)]
    limit: u64,
}

#[component("example/deaf")]
impl Service for Deaf {
    async fn run(&self) -> Result<()> {
        Err(Error::permanent(self.limit))
    }
}

#[test]
fn a_live_setting_needs_settings_changed() {
    let refused = ComponentType::of::<Deaf>()
        .err()
        .map(|error| error.to_string());
    assert_eq!(
        refused.as_deref(),
        Some("`example.service/deaf` has a setting with the mark `live`, and no `settings_changed` to take it")
    );
}
