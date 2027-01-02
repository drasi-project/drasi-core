// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! How many records a second the runner passes on, and what each costs.
//!
//! `cargo bench -p drasi-graph-runner` runs every case; `-- chain join` only those
//! with one of these words in their names; `-- --runs 3 --scale 0.1` measures each
//! three times with a tenth of the records. Each case has one round that is not
//! measured, the measured ones, and one that is only counted: a count costs time.
//!
//! One line for each case: the middle of the runs, the slowest and the fastest, and the
//! allocations for each record. `-- --locks` adds how often the lock of the graph was
//! taken for each record: it gives the runner another clock, so do not compare its times.
//! `-- --watch` gives each graph a watcher that only counts. `-- --follow` gives it one that is
//! also asked about each push, and that samples none.

#![allow(clippy::expect_used, clippy::panic, clippy::print_stdout)]

mod cases;
mod count;
mod graph;
mod parts;

use std::time::{Duration, Instant};

use count::Counted;
use graph::Graph;
use tokio::runtime::{Builder, Runtime};

pub struct Options {
    names: Vec<String>,
    pub runs: usize,
    scale: f64,
    /// Counts the takes of the lock. The times are not those of the runner's own clock
    /// then.
    locks: bool,
    /// Each graph has a watcher.
    watch: bool,
    /// The watcher follows the pushes, and samples none.
    follow: bool,
}

impl Options {
    fn read() -> Self {
        let mut options = Self {
            names: Vec::new(),
            runs: 5,
            scale: 1.0,
            locks: false,
            watch: false,
            follow: false,
        };
        let mut words = std::env::args().skip(1);
        while let Some(word) = words.next() {
            let mut value = || words.next().expect("a value after the option");
            match word.as_str() {
                // Cargo gives this one.
                "--bench" => {}
                "--runs" => options.runs = value().parse().expect("a number of runs"),
                "--scale" => options.scale = value().parse().expect("a part of the records"),
                "--locks" => options.locks = true,
                "--watch" => options.watch = true,
                "--follow" => options.follow = true,
                _ => options.names.push(word),
            }
        }
        options
    }

    pub fn wants(&self, name: &str) -> bool {
        self.names.is_empty() || self.names.iter().any(|part| name.contains(part))
    }

    pub fn records(&self, all: u64) -> u64 {
        (all as f64 * self.scale) as u64
    }
}

/// The two runtimes of each case.
pub fn runtimes() -> [(&'static str, Runtime); 2] {
    let one = Builder::new_current_thread().enable_all().build();
    let four = Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build();
    [
        ("1 thread", one.expect("a runtime")),
        ("4 threads", four.expect("a runtime")),
    ]
}

/// One line. `steps` is how many steps are done for one record.
pub fn line(
    name: &str,
    records: u64,
    times: &mut [Duration],
    steps: f64,
    counted: Option<Counted>,
) {
    times.sort();
    let rate = |time: Duration| records as f64 / time.as_secs_f64();
    let middle = times[times.len() / 2];
    print!(
        "{name:<44} {records:>8} records {:>8.3} s {:>10.0}/s ({:.0} to {:.0})",
        middle.as_secs_f64(),
        rate(middle),
        rate(times[times.len() - 1]),
        rate(times[0]),
    );
    if let Some(counted) = counted {
        let each = |count: u64| count as f64 / records as f64;
        let (allocations, bytes) = (each(counted.allocations), each(counted.bytes));
        print!("  allocations {allocations:.1} ({bytes:.0} bytes)");
        if counted.clock > 0 {
            print!("  locks {:.2}", each(counted.clock) - steps);
        }
    }
    println!();
}

/// The rounds of a case whose graph stands: each source sends `records` more, and each
/// reader does `each`.
pub async fn rounds(
    options: &Options,
    name: &str,
    graph: &mut Graph,
    (sources, records, each): (u64, u64, u64),
    steps: f64,
) {
    let case = graph.case.clone();
    let mut times = Vec::new();
    for run in 0..=options.runs {
        let begin = Instant::now();
        case.go(records, each);
        case.finished().await;
        if run > 0 {
            times.push(begin.elapsed());
        }
        settles(sources, records, each).await;
        graph.is_well();
    }
    count::begin();
    case.go(records, each);
    case.finished().await;
    let counted = count::end();
    settles(sources, records, each).await;
    graph.is_well();
    line(name, each, &mut times, steps, Some(counted));
}

/// Records that no reader had to wait for are still on the way.
async fn settles(sources: u64, records: u64, each: u64) {
    if sources * records > each {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn main() {
    let options = Options::read();
    count::counts_locks(options.locks);
    count::watches(options.watch, options.follow);
    cases::floor(&options);
    cases::flow(&options);
    cases::rest(&options);
    cases::state(&options);
    cases::query(&options);
    cases::starting_data(&options);
    cases::build(&options);
}
