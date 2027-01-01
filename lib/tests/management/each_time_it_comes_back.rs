// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! P5 and K2 of `lib/spec/rules/computation-graph.md` for a sender that leaves the graph and
//! comes back, time after time. Its reader names it still, so the inputs of the reader are the
//! same, and it keeps its object. Through the public API of DrasiLib only.
//!
//! `orders` leaves and comes back, `big-orders` reads it, and `email` reads `big-orders`.
//! `returns` is another source.

use std::future::IntoFuture as _;

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    management::Request,
    status::{ChangeEnd, Flow, Problem, PutBackReason},
    DrasiLib,
};
use drasi_scripted_components::{
    Hook, Keep, Script, ScriptedBootstrapProvider, ScriptedSettings, ScriptedSource, Scripts,
};

use super::{
    new_data_path::ids,
    unit_change::{put_back, settled, withdraw, HOUR},
};
use crate::support::{
    scripted_instance::{
        builder, called, disposed_with, entered, in_time, push, settle, state, yaml,
    },
    wait_status,
};

const ORDERS: &str = "orders: { kind: test.source/scripted, ports: { out: { buffer: 2 } } }";
const READS: &str = "inputs: [orders]";

/// The graph with this text for `orders`, and with these settings and inputs of `big-orders`.
pub(super) fn line(orders: &str, big_orders: &str) -> String {
    format!(
        "
version: 1
sources:
  returns: {{ kind: test.source/scripted }}
  {orders}
continuousModels:
  big-orders: {{ kind: test.continuous-model/scripted, bootstrap: none, {big_orders} }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
"
    )
}

/// The graph without `orders`, which `big-orders` still reads.
fn away() -> String {
    line("", READS)
}

fn whole() -> String {
    line(ORDERS, READS)
}

pub(super) struct Shop {
    scripts: Scripts,
    pub(super) core: DrasiLib,
}

impl Shop {
    pub(super) async fn opens(definition: &str) -> anyhow::Result<Self> {
        let scripts = Scripts::new();
        let core = builder(&scripts, definition)
            .with_component::<OtherSource>()
            .with_component::<ScriptedBootstrapProvider>();
        let core = core.build().await?;
        in_time("the start", core.start()).await?;
        settle(&core).await?;
        Ok(Self { scripts, core })
    }

    pub(super) fn script(&self, name: &str) -> Script {
        self.scripts.script(name)
    }

    async fn asks(&self, request: impl Into<Request>) -> anyhow::Result<u64> {
        let accepted = self.core.apply(request).into_future();
        Ok(in_time("the request", accepted).await?.revision)
    }

    /// The graph gets this definition, and comes to a rest.
    pub(super) async fn gets(&self, definition: &str) -> anyhow::Result<()> {
        let revision = self.asks(yaml(definition)?).await?;
        in_time("the change", self.core.settled(revision)).await?;
        in_time("the data", self.core.idle()).await?;
        Ok(())
    }

    /// This order comes, and `email` has it after `big-orders`.
    async fn sells(&self, from: &str, number: usize) -> anyhow::Result<()> {
        push(&self.script(from), number).await?;
        in_time("the order", self.core.idle()).await?;
        let last = ids(&self.script("email")).pop();
        assert_eq!(last, Some(number.to_string()));
        Ok(())
    }

    /// Everything runs, and `big-orders` has had this many objects.
    async fn is_whole(&self, objects: usize) -> anyhow::Result<()> {
        assert_eq!(self.core.needs_fixing().await?, []);
        for name in ["orders", "big-orders", "email"] {
            let now = state(&self.core, name).await?;
            assert_eq!(now, LifecycleState::Running, "{name}");
        }
        assert_eq!(self.script("big-orders").objects().len(), objects);
        Ok(())
    }

    pub(super) async fn shuts_down(self) -> anyhow::Result<()> {
        in_time("the shutdown", self.core.shutdown()).await.result?;
        Ok(())
    }
}

/// Why `big-orders` has no place at `orders`, also when `orders` is there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Why {
    /// The user has stopped it.
    Stopped,
    /// It was too slow (G9), and nobody has started it since.
    TooSlow,
    /// It runs, and the user has its switch off.
    SwitchOff,
}

impl Why {
    const EACH: [Self; 3] = [Self::Stopped, Self::TooSlow, Self::SwitchOff];

    pub(super) async fn opens(self, definition: &str) -> anyhow::Result<Shop> {
        let shop = Shop::opens(definition).await?;
        match self {
            Self::Stopped => shop.core.stop_component("big-orders").await?,
            Self::SwitchOff => shop.core.set_flow("big-orders", Flow::Off).await?,
            Self::TooSlow => {
                let step = shop.script("big-orders").hold_step();
                for number in 1..=4 {
                    push(&shop.script("orders"), number).await?;
                }
                step.release();
                wait_status(&shop.core, "big-orders", LifecycleState::Failed).await;
                settle(&shop.core).await?;
            }
        }
        self.is_as_it_was(&shop, 1).await?;
        Ok(shop)
    }

    /// `big-orders` has had this many objects, and is as this says.
    async fn is_as_it_was(self, shop: &Shop, objects: usize) -> anyhow::Result<()> {
        let now = shop.core.component("big-orders").await?;
        let (state, flow) = match self {
            Self::Stopped => (LifecycleState::Stopped, Flow::On),
            Self::TooSlow => (LifecycleState::Failed, Flow::On),
            Self::SwitchOff => (LifecycleState::Running, Flow::Off),
        };
        assert_eq!(
            shop.script("big-orders").objects().len(),
            objects,
            "{self:?}"
        );
        assert_eq!((now.state, now.flow), (state, flow), "{self:?}");
        if self == Self::TooSlow {
            self.tells_its_failure(shop).await?;
        }
        Ok(())
    }

    async fn tells_its_failure(self, shop: &Shop) -> anyhow::Result<()> {
        let causes = shop.core.needs_fixing().await?;
        let tells = causes.iter().any(|cause| {
            cause.component == "big-orders"
                && matches!(&cause.problem, Problem::TooSlow { inputs } if inputs[0].from == "orders")
        });
        assert!(tells, "{causes:?}");
        Ok(())
    }

    /// `orders` is away (P13): `big-orders` waits for it, and has an input without a place.
    async fn waits(self, shop: &Shop) -> anyhow::Result<()> {
        let now = state(&shop.core, "big-orders").await?;
        if self == Self::TooSlow {
            assert_eq!(now, LifecycleState::Failed);
            self.tells_its_failure(shop).await?;
        } else {
            assert_eq!(now, LifecycleState::Blocked, "{self:?}");
        }
        let causes = shop.core.needs_fixing().await?;
        let names_it = causes
            .iter()
            .any(|cause| cause.component == "orders" && cause.problem == Problem::NotInGraph);
        assert!(names_it, "{causes:?}");
        let inputs = shop.core.component_metrics("big-orders").await?.inputs;
        let inputs: Vec<_> = inputs.iter().map(|it| (&*it.from, it.position)).collect();
        assert_eq!(inputs, [("orders", None)], "{self:?}");
        Ok(())
    }

    /// `orders` leaves and comes back.
    async fn is_back(self, shop: &Shop) -> anyhow::Result<()> {
        shop.gets(&away()).await?;
        self.waits(shop).await?;
        shop.gets(&whole()).await
    }

    /// The user lets `big-orders` go on, and it reads what comes from `sender` now.
    async fn goes_on(self, shop: Shop, sender: &str) -> anyhow::Result<()> {
        let objects = shop.script("big-orders").objects().len();
        if self == Self::SwitchOff {
            shop.core.set_flow("big-orders", Flow::On).await?;
        } else if state(&shop.core, "big-orders").await? != LifecycleState::Running {
            in_time("the start", shop.core.start_component("big-orders")).await?;
        }
        settle(&shop.core).await?;
        shop.sells(sender, 9).await?;
        shop.is_whole(objects).await?;
        shop.shuts_down().await
    }

    /// `big-orders` has its first object after each return of `orders`, and nothing else has
    /// changed for the user. Then it reads `orders`.
    async fn keeps_its_object_each_time(self) -> anyhow::Result<()> {
        let shop = self.opens(&whole()).await?;
        for _ in 1..=3 {
            self.is_back(&shop).await?;
            self.is_as_it_was(&shop, 1).await?;
        }
        self.goes_on(shop, "orders").await
    }
}

// ---------------------------------------------------------------------
// The sender leaves and comes back.
// ---------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn p5_k2_a_stopped_reader_keeps_its_object_each_time() -> anyhow::Result<()> {
    Why::Stopped.keeps_its_object_each_time().await
}

/// The object for its next setting could not be built. That `orders` comes back is no reason to
/// try again, and a retry is no start.
#[tokio::test(start_paused = true)]
async fn p8_p9_a_stopped_reader_is_built_again_only_by_a_retry() -> anyhow::Result<()> {
    let kept = "config: { keptSetting: 1 }, inputs: [orders]";
    let shop = Why::Stopped.opens(&whole()).await?;
    let model = shop.script("big-orders");
    model.fail_next(Hook::Initialize, Error::retryable("not yet"));
    shop.gets(&line(ORDERS, kept)).await?;
    for _ in 1..=2 {
        shop.gets(&line("", kept)).await?;
        Why::Stopped.waits(&shop).await?;
        shop.gets(&line(ORDERS, kept)).await?;
    }
    Why::Stopped.is_as_it_was(&shop, 2).await?;
    in_time("the retry", shop.core.retry_component("big-orders")).await?;
    settle(&shop.core).await?;
    Why::Stopped.is_as_it_was(&shop, 3).await?;
    assert_eq!(model.count(Hook::Start), 1);
    Why::Stopped.goes_on(shop, "orders").await
}

/// Only a start of a person ends its error.
#[tokio::test(start_paused = true)]
async fn p5_g9_a_failed_reader_keeps_its_failure_each_time() -> anyhow::Result<()> {
    Why::TooSlow.keeps_its_object_each_time().await
}

#[tokio::test(start_paused = true)]
async fn p5_g7_a_reader_whose_switch_is_off_keeps_its_object_each_time() -> anyhow::Result<()> {
    Why::SwitchOff.keeps_its_object_each_time().await
}

/// `big-orders` names `returns` after `orders` has left for the second time. It reads only that
/// then, with a new object, also when `orders` is there again.
#[tokio::test(start_paused = true)]
async fn p5_k2_a_reader_that_names_its_sender_no_more_forgets_it() -> anyhow::Result<()> {
    for why in Why::EACH {
        let shop = why.opens(&whole()).await?;
        why.is_back(&shop).await?;
        shop.gets(&away()).await?;
        shop.gets(&line("", "inputs: [returns]")).await?;
        let model = shop.script("big-orders");
        assert_eq!(model.objects().len(), 2, "{why:?}");
        let calls = model.calls().len();
        shop.gets(&line(ORDERS, "inputs: [returns]")).await?;
        push(&shop.script("orders"), 5).await?;
        in_time("the data", shop.core.idle()).await?;
        assert_eq!(model.calls().len(), calls, "{why:?}");
        why.goes_on(shop, "returns").await?;
    }
    Ok(())
}

/// `big-orders` reads `orders` and `returns`, and `orders` is away. A change takes it out of the
/// inputs of `big-orders`, and that is another set of inputs like any other one.
#[tokio::test(start_paused = true)]
async fn k2_a_reader_that_drops_an_absent_sender_begins_again() -> anyhow::Result<()> {
    let reads =
        |inputs: &str| format!("config: {{ inputs: [orders, returns] }}, inputs: [{inputs}]");
    let returns = "{ from: returns, toPort: returns }";
    let both = reads(&format!("{{ from: orders, toPort: orders }}, {returns}"));
    for times in 1..=2 {
        let shop = Shop::opens(&line(ORDERS, &both)).await?;
        for _ in 1..times {
            shop.gets(&line("", &both)).await?;
            shop.gets(&line(ORDERS, &both)).await?;
        }
        let [model, email] = ["big-orders", "email"].map(|name| shop.script(name));
        model.keep(Keep::Count);
        for number in 1..=2 {
            push(&shop.script("returns"), number).await?;
        }
        in_time("the orders", shop.core.idle()).await?;
        shop.gets(&line("", &both)).await?;
        assert_eq!(model.objects().len(), 1, "{times}");
        shop.gets(&line("", &reads(returns))).await?;
        assert_eq!(model.objects().len(), 2, "{times}");
        push(&shop.script("returns"), 3).await?;
        in_time("the order", shop.core.idle()).await?;
        shop.gets(&line(ORDERS, &reads(returns))).await?;
        shop.is_whole(2).await?;
        push(&shop.script("returns"), 4).await?;
        in_time("the order", shop.core.idle()).await?;
        let received = email.received();
        let counts = received.iter().filter_map(|it| it.whole_number("count"));
        assert_eq!(counts.collect::<Vec<_>>(), [1, 2, 1, 2], "{times}");
        shop.shuts_down().await?;
    }
    Ok(())
}

/// The `stop` of `orders` fails at first, so its removal waits. `orders` is there again in the
/// definition before the graph has carried that out, and both come in one pass.
#[tokio::test(start_paused = true)]
async fn p5_a_sender_that_leaves_and_is_back_in_one_pass_restarts_its_reader_once(
) -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    let [orders, model] = ["orders", "big-orders"].map(|name| shop.script(name));
    orders.fail_next(Hook::Stop, Error::retryable("busy"));
    shop.asks(yaml(&away())?).await?;
    wait_status(&shop.core, "orders", LifecycleState::Stopping).await;
    wait_status(&shop.core, "big-orders", LifecycleState::Blocked).await;
    assert_eq!(orders.objects().len(), 1);
    let last = shop.asks(yaml(&whole())?).await?;
    in_time("the changes", shop.core.settled(last)).await?;
    assert_eq!(orders.objects().len(), 2);
    shop.is_whole(1).await?;
    assert_eq!(model.count(Hook::Start), 2);
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

// ---------------------------------------------------------------------
// It leaves and comes back in an all-or-nothing change.
// ---------------------------------------------------------------------

/// What such a change takes away stays in the graph until its end, and comes back with the
/// put-back.
#[tokio::test(start_paused = true)]
async fn u5_p5_a_whole_change_takes_the_sender_away_and_is_put_back() -> anyhow::Result<()> {
    for why in Why::EACH {
        let shop = why.opens(&whole()).await?;
        why.is_back(&shop).await?;
        let email = shop.script("email");
        let start = email.hold(Hook::Start);
        let after = away().replace("bootstrap: none, inputs: [big", "inputs: [big");
        whole_change_is_put_back(&shop, &after, start).await?;
        why.is_as_it_was(&shop, 1).await?;
        why.goes_on(shop, "orders").await?;
    }
    Ok(())
}

/// `orders` is away, and an all-or-nothing change that brings it is put back. So it leaves once
/// more, and then it comes back for good.
#[tokio::test(start_paused = true)]
async fn u5_p5_a_whole_change_brings_the_sender_back_and_is_put_back() -> anyhow::Result<()> {
    for why in Why::EACH {
        let shop = why.opens(&whole()).await?;
        shop.gets(&away()).await?;
        let start = shop.script("orders").hold(Hook::Start);
        whole_change_is_put_back(&shop, &whole(), start).await?;
        why.waits(&shop).await?;
        shop.gets(&whole()).await?;
        why.is_as_it_was(&shop, 1).await?;
        why.goes_on(shop, "orders").await?;
    }
    Ok(())
}

/// The same with a reader that is to run: it starts with the `orders` of the change, and waits again
/// after the put-back.
#[tokio::test(start_paused = true)]
async fn u5_p5_a_whole_change_brings_the_sender_of_a_running_reader_and_is_put_back(
) -> anyhow::Result<()> {
    for why in [None, Some(Why::SwitchOff)] {
        let shop = match why {
            Some(why) => why.opens(&whole()).await?,
            None => Shop::opens(&whole()).await?,
        };
        shop.gets(&away()).await?;
        let start = shop.script("email").hold(Hook::Start);
        let after = whole().replace("bootstrap: none, inputs: [big", "inputs: [big");
        whole_change_is_put_back(&shop, &after, start).await?;
        Why::SwitchOff.waits(&shop).await?;
        shop.gets(&whole()).await?;
        if why.is_some() {
            shop.core.set_flow("big-orders", Flow::On).await?;
            settle(&shop.core).await?;
        }
        shop.is_whole(1).await?;
        shop.sells("orders", 7).await?;
        shop.shuts_down().await?;
    }
    Ok(())
}

/// The host sends `after` as one all-or-nothing change, and withdraws it when it is applied and
/// one of its objects starts.
async fn whole_change_is_put_back(
    shop: &Shop,
    after: &str,
    start: drasi_scripted_components::Gate,
) -> anyhow::Result<()> {
    let change = shop.core.apply(yaml(after)?).all_or_nothing(HOUR);
    let revision = in_time("the request", change.into_future()).await?.revision;
    entered(&start).await?;
    withdraw(&shop.core, revision).await?;
    start.release();
    let end: ChangeEnd = settled(&shop.core, revision).await?.ended;
    assert_eq!(end, put_back(revision + 1, PutBackReason::Withdrawn));
    Ok(())
}

// ---------------------------------------------------------------------
// The reader gets a setting in the same change.
// ---------------------------------------------------------------------

const LIVE: &str = "config: { liveSetting: 1 }, inputs: [orders]";

/// `big-orders` runs, and gets its setting on the object that it has.
async fn has_the_setting(shop: Shop) -> anyhow::Result<()> {
    let model = shop.script("big-orders");
    assert_eq!(model.count(Hook::Build), 1);
    assert_eq!(model.count(Hook::SettingsChanged), 1);
    shop.is_whole(1).await?;
    shop.sells("orders", 7).await?;
    shop.is_whole(1).await?;
    assert_eq!(model.count(Hook::SettingsChanged), 1);
    shop.shuts_down().await
}

#[tokio::test(start_paused = true)]
async fn uf4_k2_a_reader_gets_a_live_setting_as_its_sender_leaves() -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    shop.gets(&line("", LIVE)).await?;
    Why::SwitchOff.waits(&shop).await?;
    assert_eq!(shop.script("big-orders").count(Hook::SettingsChanged), 1);
    shop.gets(&line(ORDERS, LIVE)).await?;
    has_the_setting(shop).await
}

/// `orders` leaves when `big-orders` has just got another setting with a new object, and before the
/// driver has marked that as done: the plan of the second change waits for `audit`, which is being
/// built. Nothing is new for `big-orders` in it, so its object is told of no setting.
#[tokio::test(start_paused = true)]
async fn uf4_k2_a_sender_leaves_right_after_its_reader_got_another_setting() -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    let [model, audit] = ["big-orders", "audit"].map(|name| shop.script(name));
    let with_audit = |orders: &str, setting: u32| {
        let line = line(orders, "config: { setting: 1 }, inputs: [orders]");
        let audit = "audit: { kind: test.reaction/scripted, bootstrap: none, inputs: [returns]";
        format!("{line}  {audit}, config: {{ setting: {setting} }} }}\n")
    };
    let [next, built] = [&model, &audit].map(|script| script.hold(Hook::Initialize));
    shop.asks(yaml(&with_audit(ORDERS, 1))?).await?;
    entered(&next).await?;
    entered(&built).await?;
    let second = shop.asks(yaml(&with_audit("", 2))?);
    let first_ends = async {
        a_moment().await;
        next.release();
        called(&model, Hook::Start, 2).await?;
        a_moment().await;
        built.release();
        anyhow::Ok(())
    };
    let (second, first) = tokio::join!(second, first_ends);
    first?;
    in_time("the change", shop.core.settled(second?)).await?;
    Why::SwitchOff.waits(&shop).await?;
    shop.gets(&with_audit(ORDERS, 2)).await?;
    shop.is_whole(2).await?;
    assert_eq!(model.count(Hook::SettingsChanged), 0);
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// The `stop` of `big-orders` fails as `orders` leaves, and the same change has a live setting for
/// it. The failure is for the user (P8), and it holds the change no more than it does without the
/// setting. An object that panicked is replaced, and any other has the setting.
#[tokio::test(start_paused = true)]
async fn p8_p12_a_stop_that_fails_holds_no_live_setting_back() -> anyhow::Result<()> {
    let with = |orders: &str| line(orders, &format!("{READS}, config: {{ liveSetting: 1 }}"));
    for panics in [true, false] {
        let shop = Shop::opens(&whole()).await?;
        let big_orders = shop.script("big-orders");
        match panics {
            true => big_orders.panic_next(Hook::Stop),
            false => big_orders.fail_next(Hook::Stop, Error::permanent("no such table")),
        }
        shop.gets(&with("")).await?;
        let now = state(&shop.core, "big-orders").await?;
        assert_eq!(now, LifecycleState::Stopping);
        in_time("the retry", shop.core.retry_component("big-orders")).await?;
        shop.gets(&with(ORDERS)).await?;
        shop.is_whole(1 + usize::from(panics)).await?;
        shop.sells("orders", 1).await?;
        shop.shuts_down().await?;
    }
    Ok(())
}

/// While `orders` is away `big-orders` begins again with one new setting, and then it gets one
/// that keeps the data. No object of it has run since, so there is nothing to begin again for.
#[tokio::test(start_paused = true)]
async fn p5_a_reader_that_got_two_settings_keeps_its_object() -> anyhow::Result<()> {
    let with =
        |orders: &str, settings: &str| line(orders, &format!("{READS}, config: {{ {settings} }}"));
    let (one, both) = ("setting: 1", "setting: 1, keptSetting: 1");
    let shop = Shop::opens(&whole()).await?;
    for (orders, settings) in [("", one), ("", both), (ORDERS, both)] {
        shop.gets(&with(orders, settings)).await?;
    }
    shop.is_whole(3).await?;
    shop.sells("orders", 1).await?;
    shop.shuts_down().await
}

#[tokio::test(start_paused = true)]
async fn uf4_k2_a_reader_gets_a_live_setting_as_its_sender_comes_back() -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    shop.gets(&away()).await?;
    shop.gets(&line(ORDERS, LIVE)).await?;
    has_the_setting(shop).await
}

/// `orders` gets another kind, so one component leaves and another one comes under its name. It
/// has the same ports.
#[tokio::test(start_paused = true)]
async fn uf4_k2_a_reader_gets_a_live_setting_as_its_sender_is_another_one() -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    shop.gets(&line(&another_kind(""), LIVE)).await?;
    has_the_setting(shop).await
}

/// The same, and the OUT port of the new `orders` is another one: it gives no present state.
#[tokio::test(start_paused = true)]
async fn k2_a_sender_with_other_ports_gives_its_reader_a_new_object() -> anyhow::Result<()> {
    let shop = Shop::opens(&whole()).await?;
    let other = another_kind("config: { withoutPresentState: [out] },");
    shop.gets(&line(&other, LIVE)).await?;
    shop.is_whole(2).await?;
    assert_eq!(shop.script("big-orders").count(Hook::SettingsChanged), 0);
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

fn another_kind(settings: &str) -> String {
    let kind = "kind: test.source/scripted,";
    assert!(ORDERS.contains(kind));
    ORDERS.replace(kind, &format!("kind: test.source/other, {settings}"))
}

/// A scripted source of another kind.
struct OtherSource(ScriptedSource);

#[component("test/other")]
impl Source for OtherSource {
    type Settings = ScriptedSettings;

    fn ports(settings: &ScriptedSettings, ports: &mut Ports) -> Result<()> {
        ScriptedSource::ports(settings, ports)
    }

    fn build(settings: ScriptedSettings, build: &Build) -> Result<Self> {
        ScriptedSource::build(settings, build).map(Self)
    }

    async fn settings_changed(&self, new: ScriptedSettings) -> Result<()> {
        self.0.settings_changed(new).await
    }

    async fn run(&self, out: &Outputs) -> Result<()> {
        self.0.run(out).await
    }

    async fn present_state(&self, port: &str, state: &StateView) -> Result<Present> {
        self.0.present_state(port, state).await
    }
}

// ---------------------------------------------------------------------
// The reader came first.
// ---------------------------------------------------------------------

/// `big-orders` came while `orders` was away, and the object for its next settings cannot be
/// built. Its first object has never run, so it reads `orders` when that comes.
#[tokio::test(start_paused = true)]
async fn g7_k2_a_reader_with_its_first_object_reads_a_sender_that_comes_later() -> anyhow::Result<()>
{
    let shop = Shop::opens(&away()).await?;
    let model = shop.script("big-orders");
    model.fail_next(Hook::Initialize, Error::permanent("no"));
    let kept = "config: { keptSetting: 1 }, inputs: [orders]";
    shop.gets(&line("", kept)).await?;
    shop.gets(&line(ORDERS, kept)).await?;
    shop.sells("orders", 7).await?;
    let causes = shop.core.needs_fixing().await?;
    let [cause] = &causes[..] else {
        panic!("one cause: {causes:?}");
    };
    assert!(matches!(cause.problem, Problem::UpdateNotBuilt { .. }));

    // The next object reads it too, and goes on with the data.
    in_time("the retry", shop.core.retry_component("big-orders")).await?;
    settle(&shop.core).await?;
    shop.sells("orders", 8).await?;
    assert_eq!(disposed_with(&model).last(), Some(&Data::Keep));
    shop.is_whole(3).await?;
    shop.shuts_down().await
}

/// `orders` leaves while the next object of `big-orders` is built, for a setting that loses the
/// data. That object is for the same inputs (K2), so it is the one that reads the next `orders`.
#[tokio::test(start_paused = true)]
async fn k2_p5_a_sender_leaves_while_the_next_object_is_built() -> anyhow::Result<()> {
    let begins_again = "config: { setting: 1 }, inputs: [orders]";
    let shop = Shop::opens(&whole()).await?;
    let model = shop.script("big-orders");
    let initialize = model.hold(Hook::Initialize);
    shop.asks(yaml(&line(ORDERS, begins_again))?).await?;
    entered(&initialize).await?;
    let revision = shop.asks(yaml(&line("", begins_again))?).await?;
    called(&shop.script("orders"), Hook::Dispose, 1).await?;
    initialize.release();
    in_time("the change", shop.core.settled(revision)).await?;
    Why::SwitchOff.waits(&shop).await?;
    shop.gets(&line(ORDERS, begins_again)).await?;
    shop.is_whole(2).await?;
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

// ---------------------------------------------------------------------
// The sender has the name, and not the port.
// ---------------------------------------------------------------------

const READS_OUT: &str = "inputs: [{ from: orders, port: out }]";

/// `orders` with the OUT port `other` only.
fn without_out(kind: &str) -> String {
    let kind = format!("kind: {kind}, config: {{ outputs: [other] }},");
    let orders = ORDERS.replace("kind: test.source/scripted,", &kind);
    orders.replace("ports: { out:", "ports: { other:")
}

/// A component without the port is as good as none for `big-orders`, which has no place at the
/// `orders` that was there before it.
#[tokio::test(start_paused = true)]
async fn p5_p7_k2_a_reader_keeps_its_object_while_another_sender_lacks_the_port(
) -> anyhow::Result<()> {
    for why in Why::EACH {
        let whole = line(ORDERS, READS_OUT);
        let shop = why.opens(&whole).await?;
        shop.gets(&line("", READS_OUT)).await?;
        shop.gets(&whole).await?;
        shop.gets(&line(&without_out("test.source/other"), READS_OUT))
            .await?;
        shop.gets(&whole).await?;
        why.is_as_it_was(&shop, 1).await?;
        why.goes_on(shop, "orders").await?;
    }
    Ok(())
}

/// `orders` comes back without the port, and gets it with its next setting.
#[tokio::test(start_paused = true)]
async fn p7_t4_a_sender_that_is_back_gets_its_port_later() -> anyhow::Result<()> {
    let shop = Shop::opens(&line(ORDERS, READS_OUT)).await?;
    shop.gets(&line("", READS_OUT)).await?;
    shop.gets(&line(&without_out("test.source/scripted"), READS_OUT))
        .await?;
    let now = state(&shop.core, "big-orders").await?;
    assert_eq!(now, LifecycleState::Blocked);
    shop.gets(&line(ORDERS, READS_OUT)).await?;
    shop.is_whole(1).await?;
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

/// `big-orders` reads two ports of `orders`, and `out` goes, also from the next component of that
/// name. It waits for that port and for nothing else, and has its object when all is there again.
#[tokio::test(start_paused = true)]
async fn t2_p7_a_reader_of_two_ports_waits_for_the_one_that_is_gone() -> anyhow::Result<()> {
    let reads = "config: { inputs: [a, b] }, inputs: [{ from: orders, port: out, toPort: a }, \
                 { from: orders, port: other, toPort: b }]";
    let both = "config: { outputs: [out, other] }, ports: { out:";
    let whole = line(&ORDERS.replace("ports: { out:", both), reads);
    let shop = Shop::opens(&whole).await?;
    for kind in ["test.source/scripted", "test.source/other"] {
        shop.gets(&line(&without_out(kind), reads)).await?;
        let causes = shop.core.needs_fixing().await?;
        let [Problem::DoesNotFit { producer, port, .. }] =
            &causes.iter().map(|it| &it.problem).collect::<Vec<_>>()[..]
        else {
            panic!("{causes:?}");
        };
        assert_eq!((&**producer, port.as_deref()), ("orders", Some("out")));
    }
    shop.gets(&whole).await?;
    shop.is_whole(1).await?;
    shop.sells("orders", 7).await?;
    shop.shuts_down().await
}

// ---------------------------------------------------------------------
// The bootstrap provider leaves and comes back.
// ---------------------------------------------------------------------

/// A setting loses the data of `big-orders`, and its new object has not run when `history` leaves or
/// when it comes back. It starts from that one.
#[tokio::test(start_paused = true)]
async fn p5_b3_an_object_that_has_not_run_starts_from_a_provider_that_is_back() -> anyhow::Result<()>
{
    let history = "bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }\n";
    let with = |setting: u8, history: &str| {
        let line = line(
            ORDERS,
            &format!("config: {{ setting: {setting} }}, {READS}"),
        );
        line.replacen("bootstrap: none", "bootstrap: { provider: history }", 1) + history
    };
    for is_stopped in [true, false] {
        let shop = Shop::opens(&with(0, history)).await?;
        // A provider is no sender (K2), so nobody begins again without it.
        let loses = lose_their_data(&shop, &with(0, "")).await?;
        assert_eq!(loses, ["history"]);
        let order = Change::insert(Node::new("Order", "5"));
        shop.script("history").provide([order]);
        if is_stopped {
            shop.core.stop_component("big-orders").await?;
            shop.gets(&with(1, history)).await?;
            shop.gets(&with(1, "")).await?;
        } else {
            shop.gets(&with(0, "")).await?;
            shop.gets(&with(1, "")).await?;
        }
        shop.gets(&with(1, history)).await?;
        if is_stopped {
            in_time("the start", shop.core.start_component("big-orders")).await?;
            settle(&shop.core).await?;
        }
        shop.is_whole(2).await?;
        shop.sells("orders", 7).await?;
        assert_eq!(ids(&shop.script("big-orders")), ["5", "7"]);
        shop.shuts_down().await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------
// What a preview says.
// ---------------------------------------------------------------------

/// Whose data goes with the change to this definition (rules 12 and 14 of
/// `lib/spec/rules/drasilib-as-a-unit.md`).
async fn lose_their_data(shop: &Shop, definition: &str) -> anyhow::Result<Vec<String>> {
    let preview = shop.core.preview(yaml(definition)?).into_future();
    let preview = in_time("the preview", preview).await?;
    let loses = preview.loses.into_iter();
    let loses = loses.filter(|it| it.loss == Loss::Data);
    Ok(loses.map(|it| it.component).collect())
}

/// What `big-orders` has counted goes when `orders` leaves, is back or is another one, also when
/// nothing of its own changes or its setting keeps the data. Then `email` begins again too (B7).
#[tokio::test(start_paused = true)]
async fn u2_b6_a_preview_tells_the_data_that_goes_with_a_sender() -> anyhow::Result<()> {
    let kept = "config: { keptSetting: 1 }, inputs: [orders]";
    let shop = Shop::opens(&away()).await?;
    // It has never run, so it has no data.
    assert_eq!(lose_their_data(&shop, &whole()).await?, [""; 0]);
    shop.gets(&whole()).await?;
    assert_eq!(lose_their_data(&shop, &line(ORDERS, kept)).await?, [""; 0]);
    for orders in [String::new(), another_kind("")] {
        for big_orders in [READS, LIVE, kept] {
            let loses = lose_their_data(&shop, &line(&orders, big_orders)).await?;
            assert_eq!(loses, ["big-orders", "email", "orders"], "{big_orders}");
        }
    }
    shop.script("big-orders").keep(Keep::Count);
    push(&shop.script("orders"), 1).await?;
    in_time("the order", shop.core.idle()).await?;
    shop.gets(&away()).await?;
    for big_orders in [READS, LIVE, kept] {
        let loses = lose_their_data(&shop, &line(ORDERS, big_orders)).await?;
        assert_eq!(loses, ["big-orders", "email"], "{big_orders}");
    }
    shop.gets(&line(ORDERS, kept)).await?;
    push(&shop.script("orders"), 2).await?;
    in_time("the order", shop.core.idle()).await?;
    let received = shop.script("email").received();
    let counts = received.iter().filter_map(|it| it.whole_number("count"));
    assert_eq!(counts.collect::<Vec<_>>(), [1, 1]);
    shop.shuts_down().await
}
