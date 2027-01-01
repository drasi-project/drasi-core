// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every way in which two senders go and come in a few changes, while `big-orders` names one of
//! them or both: P5, B6, K2 and T2 of `lib/spec/rules/computation-graph.md`. It gets another
//! object when it names other senders than those that its object has run with, and only then.
//! Through the public API of DrasiLib only.

use drasi_lib::{graph::LifecycleState, status::Problem};
use drasi_scripted_components::Hook;

use super::{
    each_time_it_comes_back::{Shop, Why},
    new_data_path::ids,
};
use crate::support::scripted_instance::{in_time, push, settle};

/// How many changes a way has. Each more takes eleven times as long, and with three nothing else
/// came up.
const CHANGES: usize = 2;

const SENDERS: [&str; 2] = ["orders", "returns"];

/// The two senders after a change: which are in the graph, and which `big-orders` names.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Senders {
    there: [bool; 2],
    named: [bool; 2],
}

const WHOLE: Senders = Senders {
    there: [true, true],
    named: [true, true],
};

impl Senders {
    fn each() -> impl Iterator<Item = Self> {
        let all = [[true, true], [true, false], [false, true], [false, false]];
        let named = all.into_iter().filter(|named| named.contains(&true));
        named.flat_map(move |named| all.map(|there| Self { there, named }))
    }

    fn missing(self) -> Vec<&'static str> {
        let missing = (0..2).filter(|it| self.named[*it] && !self.there[*it]);
        missing.map(|it| SENDERS[it]).collect()
    }

    fn graph(self) -> String {
        let those = |of: [bool; 2], text: &dyn Fn(&str) -> String| -> String {
            let those = (0..2).filter(|it| of[*it]);
            those.map(|it| text(SENDERS[it])).collect()
        };
        let source = |name: &str| format!("  {name}: {{ kind: test.source/scripted }}\n");
        let input = |name: &str| format!("{{ from: {name}, toPort: {name} }}, ");
        let (sources, inputs) = (those(self.there, &source), those(self.named, &input));
        format!(
            "
version: 1
sources:
  customers: {{ kind: test.source/scripted }}
{sources}continuousModels:
  big-orders: {{ kind: test.continuous-model/scripted, bootstrap: none,
    config: {{ inputs: [orders, returns] }}, inputs: [{inputs}] }}
reactions:
  email: {{ kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] }}
"
        )
    }
}

/// What `big-orders` does when the changes begin.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reader {
    Runs,
    /// The user has stopped it, after it had run.
    Stopped,
    /// `returns` has never been there.
    HasNotRun,
}

impl Reader {
    fn first(self) -> Senders {
        let there = [true, self != Self::HasNotRun];
        Senders { there, ..WHOLE }
    }

    /// Goes one way, and then everything is there and `big-orders` reads. An error says what is
    /// wrong.
    async fn goes(self, way: &[Senders]) -> anyhow::Result<()> {
        let first = self.first().graph();
        let shop = match self {
            Self::Stopped => Why::Stopped.opens(&first).await?,
            Self::Runs | Self::HasNotRun => Shop::opens(&first).await?,
        };
        let model = shop.script("big-orders");
        let mut objects = model.count(Hook::Build);
        // The senders that its object has run with.
        let mut ran_with = (self != Self::HasNotRun).then_some(WHOLE.named);
        let last = way.last().map_or(WHOLE.named, |last| last.named);
        let end = Senders {
            named: last,
            ..WHOLE
        };
        for senders in way.iter().chain([&end]) {
            shop.gets(&senders.graph()).await?;
            let Senders { there, named } = *senders;
            let is_another = ran_with.is_some_and(|ran_with| {
                (0..2).any(|it| ran_with[it] != named[it] && (ran_with[it] || there[it]))
            });
            if is_another {
                objects += 1;
                ran_with = None;
            }
            let missing = senders.missing();
            let state = match self {
                _ if !missing.is_empty() => LifecycleState::Blocked,
                Self::Stopped => LifecycleState::Stopped,
                Self::Runs | Self::HasNotRun => {
                    ran_with = Some(named);
                    LifecycleState::Running
                }
            };
            let causes = shop.core.needs_fixing().await?;
            let absent = causes.iter().filter(|it| it.problem == Problem::NotInGraph);
            let absent: Vec<_> = absent.map(|it| it.component.as_str()).collect();
            let now = shop.core.component("big-orders").await?.state;
            let of_now = (now, absent, causes.len(), model.count(Hook::Build));
            let must = (state, missing.clone(), missing.len(), objects);
            anyhow::ensure!(of_now == must, "{senders:?}: {of_now:?}, and not {must:?}");
        }
        if self == Self::Stopped {
            let start = shop.core.start_component("big-orders");
            in_time("the start", start).await?;
            settle(&shop.core).await?;
        }
        let email = shop.script("email");
        let before = email.records().len();
        for (number, name) in SENDERS.iter().enumerate() {
            push(&shop.script(name), number).await?;
            in_time("the order", shop.core.idle()).await?;
        }
        let got = &ids(&email)[before..];
        let must = (0..2).filter(|it| last[*it]).map(|it| it.to_string());
        anyhow::ensure!(got == must.collect::<Vec<_>>(), "it reads {got:?}");
        shop.shuts_down().await
    }

    async fn goes_every_way(self) {
        let mut ways = vec![Vec::new()];
        for _ in 0..CHANGES {
            let longer = ways.iter().flat_map(|way: &Vec<Senders>| {
                let last = way.last().copied().unwrap_or(self.first());
                let next = Senders::each().filter(move |it| *it != last);
                next.map(|it| way.iter().copied().chain([it]).collect())
            });
            ways = longer.collect();
        }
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
async fn p5_k2_a_reader_that_runs_reads_the_senders_that_it_names() {
    Reader::Runs.goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn p5_k2_a_stopped_reader_reads_the_senders_that_it_names() {
    Reader::Stopped.goes_every_way().await;
}

#[tokio::test(start_paused = true)]
async fn t2_k2_a_reader_that_has_not_run_reads_the_senders_that_it_names() {
    Reader::HasNotRun.goes_every_way().await;
}
