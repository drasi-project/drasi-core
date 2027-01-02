// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What telemetry costs a graph: how many records a second go through an instance of DrasiLib
//! with telemetry off, with metrics at the basic profile, and with traces beside them.
//!
//! `cargo bench -p drasi-lib --bench flow_speed` runs every case; `-- hop query` only those with
//! one of these words in their names; `-- --runs 3 --scale 0.1` measures each three times with a
//! tenth of the records; `-- --with off --with metrics` leaves out the other settings.
//!
//! The settings of a case take turns, each in an instance of its own, so that what slows the
//! machine slows each of them. One round of each is not measured, and one is only counted: a count
//! costs time. One line for each setting: the middle of its runs, the slowest and the fastest, and
//! the allocations for each record. The line below says how much more time each needs.

#![allow(clippy::expect_used, clippy::panic, clippy::print_stdout)]

#[allow(dead_code)]
#[path = "../../../graph-runner/benches/speed/count.rs"]
mod count;
mod host;
#[allow(dead_code)]
#[path = "../../../graph-runner/benches/speed/parts.rs"]
mod parts;

use std::{
    sync::{atomic::Ordering::Relaxed, Arc},
    time::{Duration, Instant},
};

use count::Counted;
use drasi_continuous_model_query::continuous_query::ContinuousQuery;
use drasi_lib::{observability::ComponentLogRuntime, DrasiLib};
use host::{Collects, Numbers};
use parts::{Case, Email, Orders, Pass};
use tokio::{runtime::Builder, time::timeout};

/// One record goes from `orders` to `email`.
const HOP: &str = "
version: 1
sources:
  orders: { kind: bench.source/orders }
reactions:
  email:
    kind: bench.reaction/email
    config: { inputs: [orders] }
    bootstrap: none
    inputs: [{ from: orders, toPort: orders }]
";

/// Two models that send on what they get are between the two.
const CHAIN: &str = "
version: 1
sources:
  orders: { kind: bench.source/orders }
continuousModels:
  big-orders:
    kind: bench.continuous-model/pass
    config: { inputs: [orders] }
    bootstrap: none
    inputs: [{ from: orders, toPort: orders }]
  rush-orders:
    kind: bench.continuous-model/pass
    config: { inputs: [big-orders] }
    bootstrap: none
    inputs: [{ from: big-orders, toPort: big-orders }]
reactions:
  email:
    kind: bench.reaction/email
    config: { inputs: [rush-orders] }
    bootstrap: none
    inputs: [{ from: rush-orders, toPort: rush-orders }]
";

/// Each order is new and has a total of 100, so the query sends one record for each.
const QUERY: &str = "
version: 1
sources:
  orders: { kind: bench.source/orders }
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    config: { query: 'MATCH (o:Order) WHERE o.total > 50 RETURN o.total AS total' }
    bootstrap: none
    inputs: [orders]
reactions:
  email:
    kind: bench.reaction/email
    config: { inputs: [big-orders] }
    bootstrap: none
    inputs: [{ from: big-orders, toPort: big-orders }]
";

struct Options {
    names: Vec<String>,
    settings: Vec<Collects>,
    runs: usize,
    scale: f64,
}

impl Options {
    fn read() -> Self {
        let mut options = Self {
            names: Vec::new(),
            settings: Vec::new(),
            runs: 5,
            scale: 1.0,
        };
        let mut words = std::env::args().skip(1);
        while let Some(word) = words.next() {
            let mut value = || words.next().expect("a value after the option");
            match word.as_str() {
                // Cargo gives this one.
                "--bench" => {}
                "--runs" => options.runs = value().parse().expect("a number of runs"),
                "--scale" => options.scale = value().parse().expect("a part of the records"),
                "--with" => options.settings.push(Collects::named(&value())),
                _ => options.names.push(word),
            }
        }
        if options.settings.is_empty() {
            options.settings = Collects::ALL.to_vec();
        }
        options
    }

    fn wants(&self, name: &str) -> bool {
        self.names.is_empty() || self.names.iter().any(|part| name.contains(part))
    }
}

/// An instance that runs, with its times.
struct Graph {
    collects: Collects,
    core: DrasiLib,
    logs: ComponentLogRuntime,
    case: Arc<Case>,
    numbers: Numbers,
    times: Vec<Duration>,
}

impl Graph {
    async fn of(definition: &str, collects: Collects) -> Self {
        // Its components look for the case when they are built.
        let case = Case::new();
        let (numbers, logs) = (Numbers::default(), host::no_logs());
        let core = DrasiLib::builder()
            .with_id(format!("bench-{}", collects.word()))
            .with_component_logging(logs.clone())
            .with_telemetry(collects.telemetry(&numbers))
            .with_component::<Orders>()
            .with_component::<Pass>()
            .with_component::<Email>()
            .with_component::<ContinuousQuery>()
            .with_definition_yaml(definition);
        let core = core.build().await.expect("an instance");
        core.start().await.expect("it starts");
        let revision = core.configuration().expect("a definition").revision;
        core.settled(revision).await.expect("each component runs");
        Self {
            collects,
            core,
            logs,
            case,
            numbers,
            times: Vec::new(),
        }
    }

    /// `orders` sends so many records, and each reader does as many.
    async fn round(&self, records: u64) -> Duration {
        let begin = Instant::now();
        self.case.go(records, records);
        let finished = timeout(Duration::from_secs(600), self.case.finished()).await;
        finished.expect("each record comes to `email`");
        let took = begin.elapsed();
        // The next one begins when nothing of this one is left.
        let idle = self.core.idle().await;
        idle.expect("nothing is left");
        took
    }

    fn middle(&self) -> f64 {
        self.times[self.times.len() / 2].as_secs_f64()
    }

    fn line(&self, name: &str, records: u64, counted: Counted) {
        let rate = |time: f64| records as f64 / time;
        let (fastest, slowest) = (self.times[0], self.times[self.times.len() - 1]);
        let each = |count: u64| count as f64 / records as f64;
        println!(
            "{:<52} {records:>8} records {:>8.3} s {:>10.0}/s ({:.0} to {:.0})  allocations {:.1} ({:.0} bytes)",
            format!("{name}, {}", self.collects.name()),
            self.middle(),
            rate(self.middle()),
            rate(slowest.as_secs_f64()),
            rate(fastest.as_secs_f64()),
            each(counted.allocations),
            each(counted.bytes),
        );
    }
}

/// The settings of one case, in turns.
async fn measures(options: &Options, name: &str, definition: &str, records: u64) {
    let mut graphs = Vec::new();
    for collects in &options.settings {
        graphs.push(Graph::of(definition, *collects).await);
    }
    for run in 0..=options.runs {
        for graph in &mut graphs {
            let took = graph.round(records).await;
            if run > 0 {
                graph.times.push(took);
            }
        }
    }
    for graph in &mut graphs {
        graph.times.sort();
        let spans = host::SPANS.load(Relaxed);
        count::begin();
        graph.round(records).await;
        let counted = count::end();
        graph.line(name, records, counted);
        let spans = host::SPANS.load(Relaxed) - spans;
        let collects = graph.collects;
        collects.is_what_it_says(&graph.numbers, records, spans);
    }
    says_the_price(&graphs);
    for graph in graphs {
        let ended = graph.core.shutdown().await;
        ended.result.expect("a clean end");
        let logs = graph.logs.shutdown(Duration::from_secs(10)).await;
        logs.expect("no log is left");
    }
}

/// How much more time each setting needs than those before it that it is compared with.
fn says_the_price(graphs: &[Graph]) {
    for than in [Collects::Nothing, Collects::Metrics] {
        let Some(base) = graphs.iter().position(|graph| graph.collects == than) else {
            continue;
        };
        let middle = graphs[base].middle();
        let more = graphs[base + 1..].iter().map(|graph| {
            let more = (graph.middle() / middle - 1.0) * 100.0;
            format!("{} {more:+.1}", graph.collects.name())
        });
        let more: Vec<_> = more.collect();
        if !more.is_empty() {
            let more = more.join(", ");
            println!("{:<8}in 100 more time than {}: {more}", "", than.name());
        }
    }
}

fn main() {
    let options = Options::read();
    host::takes_the_spans();
    for threads in [1, 4] {
        let mut runtime = match threads {
            1 => Builder::new_current_thread(),
            _ => Builder::new_multi_thread(),
        };
        if threads > 1 {
            runtime.worker_threads(threads);
        }
        let runtime = runtime.enable_all().build().expect("a runtime");
        for (name, definition, records) in [
            ("hop", HOP, 1_000_000),
            ("chain of three hops", CHAIN, 300_000),
            ("the real query", QUERY, 20_000),
        ] {
            let name = match threads {
                1 => format!("{name}, 1 thread"),
                _ => format!("{name}, {threads} threads"),
            };
            if options.wants(&name) {
                let records = (f64::from(records) * options.scale) as u64;
                runtime.block_on(measures(&options, &name, definition, records));
            }
        }
    }
}
