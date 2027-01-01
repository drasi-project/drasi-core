// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every way in which what `big-orders` reads goes and comes in a few changes: P5, P7, B3, B6, K2
//! and T2 of `lib/spec/rules/computation-graph.md`. Nothing of `big-orders` itself changes, so it
//! keeps its object in each of them, and then it reads what is there. Through the public API of
//! DrasiLib only.
//!
//! `big-orders` reads the port `out` of `orders` and starts from `history`, and `email` reads
//! `big-orders`.

use drasi_contracts::contract::prelude::*;
use drasi_lib::{
    graph::LifecycleState,
    status::{Flow, Problem},
};
use drasi_scripted_components::Keep;

use super::each_time_it_comes_back::{line, Shop, Why};
use crate::support::scripted_instance::{in_time, push, settle};

/// How many changes a way has. Each more takes nine times as long, and up to four nothing else came
/// up.
const CHANGES: usize = 2;

/// What has the name `orders`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Orders {
    There,
    Away,
    AnotherKind,
    WithoutThePort,
    AnotherKindWithoutThePort,
}

impl Orders {
    const EACH: [Self; 5] = [
        Self::There,
        Self::Away,
        Self::AnotherKind,
        Self::WithoutThePort,
        Self::AnotherKindWithoutThePort,
    ];

    fn has_the_port(self) -> bool {
        matches!(self, Self::There | Self::AnotherKind)
    }

    fn entry(self) -> String {
        let kind = match self {
            Self::Away => return String::new(),
            Self::There | Self::WithoutThePort => "scripted",
            Self::AnotherKind | Self::AnotherKindWithoutThePort => "other",
        };
        let port = if self.has_the_port() { "out" } else { "other" };
        format!(
            "orders: {{ kind: test.source/{kind}, config: {{ outputs: [{port}] }}, \
             ports: {{ {port}: {{ buffer: 2 }} }} }}"
        )
    }
}

/// What `big-orders` names, after a change.
#[derive(Debug, Clone, Copy, PartialEq)]
struct There {
    orders: Orders,
    history: bool,
}

const WHOLE: There = There {
    orders: Orders::There,
    history: true,
};

impl There {
    fn each() -> impl Iterator<Item = Self> {
        let each = Orders::EACH.into_iter();
        each.flat_map(|orders| [true, false].map(|history| Self { orders, history }))
    }

    /// What is missing, as the causes name it (P13).
    fn missing(self) -> Vec<String> {
        let mut missing = Vec::new();
        if self.orders != Orders::Away && !self.orders.has_the_port() {
            missing.push("big-orders does not fit".to_owned());
        }
        if !self.history {
            missing.push("history is not there".to_owned());
        }
        if self.orders == Orders::Away {
            missing.push("orders is not there".to_owned());
        }
        missing
    }
}

/// Every way from [`WHOLE`] in which each of the changes changes something.
fn ways() -> Vec<Vec<There>> {
    let mut ways = vec![Vec::new()];
    for _ in 0..CHANGES {
        let longer = ways.iter().flat_map(|way: &Vec<There>| {
            let last = way.last().copied().unwrap_or(WHOLE);
            let next = There::each().filter(move |it| *it != last);
            next.map(|it| way.iter().copied().chain([it]).collect())
        });
        ways = longer.collect();
    }
    ways
}

/// What `big-orders` does when the changes begin.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reader {
    Runs,
    DoesNotRead(Why),
    /// The user has stopped it, and then a setting has lost its data: its new object has not run.
    HasNotRun,
}

impl Reader {
    /// The graph in which this is there, with the settings that `big-orders` has in every way.
    fn graph(self, there: There) -> String {
        let setting = u8::from(self == Self::HasNotRun);
        let reads = "inputs: [{ from: orders, port: out }]";
        let model = format!("config: {{ setting: {setting} }}, {reads}");
        let line = line(&there.orders.entry(), &model);
        let line = line.replacen("bootstrap: none", "bootstrap: { provider: history }", 1);
        let history = "bootstrapProviders: { history: { kind: test.bootstrap-provider/scripted } }";
        line + if there.history { history } else { "" }
    }

    /// `orders` has left and come back once, so one that does not read has no place there. From
    /// then on `big-orders` counts, and `history` has one order for it.
    async fn begins(self) -> anyhow::Result<Shop> {
        let shop = match self {
            Self::Runs => Shop::opens(&self.graph(WHOLE)).await?,
            Self::DoesNotRead(why) => why.opens(&self.graph(WHOLE)).await?,
            Self::HasNotRun => Why::Stopped.opens(&Self::Runs.graph(WHOLE)).await?,
        };
        shop.script("big-orders").keep(Keep::Count);
        let order = Change::insert(Node::new("Order", "0"));
        shop.script("history").provide([order]);
        let away = There {
            orders: Orders::Away,
            ..WHOLE
        };
        for there in [away, WHOLE] {
            shop.gets(&self.graph(there)).await?;
        }
        if self == Self::Runs {
            push(&shop.script("orders"), 1).await?;
            in_time("the order", shop.core.idle()).await?;
        }
        Ok(shop)
    }

    /// Goes one way, and then everything is there again and `big-orders` reads. An error says what
    /// is wrong.
    async fn goes(self, way: &[There]) -> anyhow::Result<()> {
        let shop = self.begins().await?;
        let [model, email] = ["big-orders", "email"].map(|name| shop.script(name));
        let objects = model.objects().len();
        for there in way {
            shop.gets(&self.graph(*there)).await?;
            self.is_as_it_was(&shop, *there).await?;
        }
        shop.gets(&self.graph(WHOLE)).await?;
        match self {
            Self::Runs => {}
            Self::DoesNotRead(Why::SwitchOff) => shop.core.set_flow("big-orders", Flow::On).await?,
            Self::DoesNotRead(_) | Self::HasNotRun => {
                let start = shop.core.start_component("big-orders");
                in_time("the start", start).await?;
            }
        }
        settle(&shop.core).await?;
        in_time("the data", shop.core.idle()).await?;
        Self::Runs.is_as_it_was(&shop, WHOLE).await?;

        let before = email.received().len();
        for number in 2..=4 {
            push(&shop.script("orders"), number).await?;
            in_time("the order", shop.core.idle()).await?;
        }
        let received = email.received();
        let counts = received[before..].iter();
        let counts: Vec<_> = counts.filter_map(|it| it.whole_number("count")).collect();
        // It begins again with `orders` and never with `history`, which is no sender (K2).
        let goes_on = self == Self::Runs && way.iter().all(|it| it.orders == Orders::There);
        let first = if goes_on { 3 } else { 2 };
        anyhow::ensure!(
            counts == [first, first + 1, first + 2],
            "it counts {counts:?}"
        );
        let now = (model.objects().len(), email.objects().len());
        anyhow::ensure!(now == (objects, 1), "{now:?} objects, and not {objects}");
        shop.shuts_down().await
    }

    async fn is_as_it_was(self, shop: &Shop, there: There) -> anyhow::Result<()> {
        let mut missing = there.missing();
        let state = match self {
            Self::DoesNotRead(Why::TooSlow) => {
                // Its failure comes first.
                missing.retain(|it| !it.starts_with("big-orders"));
                missing.insert(0, "big-orders was too slow".to_owned());
                LifecycleState::Failed
            }
            _ if !missing.is_empty() => LifecycleState::Blocked,
            Self::Runs | Self::DoesNotRead(Why::SwitchOff) => LifecycleState::Running,
            Self::DoesNotRead(Why::Stopped) | Self::HasNotRun => LifecycleState::Stopped,
        };
        let causes = shop.core.needs_fixing().await?;
        let named: Vec<_> = causes
            .iter()
            .map(|cause| match &cause.problem {
                Problem::NotInGraph => format!("{} is not there", cause.component),
                Problem::DoesNotFit { .. } => format!("{} does not fit", cause.component),
                Problem::TooSlow { .. } => format!("{} was too slow", cause.component),
                other => format!("{}: {other:?}", cause.component),
            })
            .collect();
        let now = shop.core.component("big-orders").await?.state;
        anyhow::ensure!(
            (now, &named) == (state, &missing),
            "{there:?}: {now:?} with {causes:?}"
        );
        Ok(())
    }

    async fn goes_every_way(self) {
        let ways = ways();
        let mut wrong = Vec::new();
        for way in &ways {
            if let Err(error) = self.goes(way).await {
                wrong.push(format!("{way:?}: {error:#}"));
            }
        }
        let (number, of) = (wrong.len(), ways.len());
        wrong.truncate(3);
        assert_eq!(number, 0, "{number} of {of} ways are wrong: {wrong:#?}");
    }
}

#[tokio::test(start_paused = true)]
async fn p5_p7_k2_a_reader_that_runs_keeps_its_object() {
    Reader::Runs.goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn p5_p7_k2_a_stopped_reader_keeps_its_object() {
    Reader::DoesNotRead(Why::Stopped).goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn p5_p7_g9_a_reader_that_was_too_slow_keeps_its_object_and_its_failure() {
    Reader::DoesNotRead(Why::TooSlow).goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn p5_p7_k2_a_reader_whose_switch_is_off_keeps_its_object() {
    Reader::DoesNotRead(Why::SwitchOff).goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn p5_b3_k2_a_reader_keeps_an_object_that_has_not_run() {
    Reader::HasNotRun.goes_every_way().await;
}
