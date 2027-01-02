// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Long random runs on the graphs of the tutorials, through the public API of DrasiLib, as a
//! host uses it: data, failures, slow readers, requests of the user and changes of the graph,
//! in any order. After each line of a script, and at each rest, the rules that a host can see
//! are checked (`checks.rs`).
//!
//! A seed makes the whole script, and says whether the graph runs on one thread or on two.
//! It does not fix the order of the tasks inside the graph, so a failure that depends on that
//! order may need more than one run of its seed.
//!
//! | Variable | What it says |
//! |---|---|
//! | `DRASI_RANDOM_SEED` | the first seed |
//! | `DRASI_RANDOM_SCRIPTS` | how many scripts, one for each seed |
//! | `DRASI_RANDOM_LINES` | how many lines of each script, to find the shortest start that fails |
//!
//! A long run by hand is the same test under `cargo test`, which has no limit of time:
//!
//! ```text
//! DRASI_RANDOM_SEED=1000 DRASI_RANDOM_SCRIPTS=2000 cargo test --locked -p drasi-test-graph \
//!     --test random_runs observability -- --nocapture
//! ```

mod checks;
mod findings;
mod graphs;
mod objects;
mod old_seeds;
mod other_kind;
mod run;
mod script;

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    panic::{catch_unwind, AssertUnwindSafe},
    time::{Duration, Instant},
};

use checks::{
    Reached, ALL_OR_NOTHING_TO_REACH, ALL_OR_NOTHING_WITH_QUERIES_TO_REACH, CRASHES_TO_REACH,
    TO_REACH, WITH_SNAPSHOTS_TO_REACH,
};
use graphs::Graph;
use run::{Finding, Run};
use script::{script, Edit, Line, Text, Words, Write};

/// What the scripts of a test have, how many there are, and what they must have shown.
struct Part {
    words: Words,
    scripts: u64,
    to_reach: &'static [&'static str],
}

const OLD: Part = Part {
    words: Words::Old,
    scripts: 20,
    to_reach: &TO_REACH,
};
const SNAPSHOTS: Part = Part {
    words: Words::Snapshots,
    scripts: 10,
    to_reach: &WITH_SNAPSHOTS_TO_REACH,
};

/// Fewer scripts do not show a `dispose` that fails, because a query follows no script.
const SNAPSHOTS_WITH_QUERIES: Part = Part {
    scripts: 20,
    ..SNAPSHOTS
};
/// Fewer scripts do not show a change that is put back after a failure: it comes in one of five.
const ALL_OR_NOTHING: Part = Part {
    words: Words::AllOrNothing,
    scripts: 20,
    to_reach: &ALL_OR_NOTHING_TO_REACH,
};
const ALL_OR_NOTHING_WITH_QUERIES: Part = Part {
    to_reach: &ALL_OR_NOTHING_WITH_QUERIES_TO_REACH,
    ..ALL_OR_NOTHING
};
/// Each graph of these is logged.
const CRASHES: Part = Part {
    words: Words::Crashes,
    scripts: 10,
    to_reach: &CRASHES_TO_REACH,
};

const LINES: usize = 60;
/// A campaign stops after so many seeds that fail.
const ENOUGH: usize = 5;
/// How long the search for a shorter script that fails goes on.
const SHORTEN: Duration = Duration::from_secs(10);

fn variable(name: &str) -> Option<u64> {
    let value = std::env::var(name).ok()?;
    Some(value.parse().expect("a number"))
}

/// What a script did that ended well.
struct Ended {
    reached: Reached,
    /// The known finding that it came to, and not to its end.
    known: Option<&'static str>,
    longest: Duration,
    notes: Vec<String>,
}

/// A rule that a script broke, how far the script came, and the graph then.
struct Failed {
    finding: Finding,
    lines: usize,
    text: String,
}

/// Runs the lines on a graph of their own. The seed says on how many threads.
fn one_script(graph: &Graph, seed: u64, lines: &[Line]) -> Result<Ended, Failed> {
    let mut runtime = match threads(seed) {
        1 => tokio::runtime::Builder::new_current_thread(),
        _ => tokio::runtime::Builder::new_multi_thread(),
    };
    if threads(seed) > 1 {
        runtime.worker_threads(threads(seed));
    }
    let runtime = runtime.enable_all().build().expect("a runtime");
    let ended = AssertUnwindSafe(|| runtime.block_on(the_lines(graph, lines)));
    catch_unwind(ended).unwrap_or_else(|_| {
        Err(Failed {
            finding: Finding {
                rule: "the test program does not panic",
                read: "see the output".into(),
            },
            lines: lines.len(),
            text: String::new(),
        })
    })
}

fn threads(seed: u64) -> usize {
    if seed.is_multiple_of(2) {
        1
    } else {
        2
    }
}

async fn the_lines(graph: &Graph, lines: &[Line]) -> Result<Ended, Failed> {
    let mut run = match Run::begin(graph).await {
        Ok(run) => run,
        Err(finding) => {
            return Err(Failed {
                finding,
                lines: 0,
                text: "the graph did not start\n".into(),
            })
        }
    };
    let mut failed = None;
    for (at, line) in lines.iter().enumerate() {
        if let Err(finding) = run.line(line).await {
            failed = Some((finding, at + 1, format!("after line {}", at + 1)));
            break;
        }
    }
    if failed.is_none() {
        let ended = run.end().await.err();
        failed = ended.map(|finding| (finding, lines.len(), "at the end, after every line".into()));
    }
    let failed = failed.map(|(finding, done, place)| (run.counts(finding), done, place));
    let known = failed.as_ref().and_then(|(finding, ..)| finding.known());
    let (None, Some((finding, done, place))) = (known, failed) else {
        return Ok(Ended {
            reached: run.reached,
            known,
            longest: run.longest,
            notes: run.waits.slow,
        });
    };
    let processes = run.processes.text(&run.calls());
    let text = format!("{place}:\n{processes}{}", the_graph_now(&run).await);
    Err(Failed {
        finding,
        lines: done,
        text,
    })
}

/// The lines without each part that the same rule fails without. The order of the tasks can
/// differ from run to run, so a part that is still here may be one that a run needed by
/// chance.
fn shortest(graph: &Graph, seed: u64, lines: &[Line], failed: Failed) -> (Vec<Line>, Failed) {
    let began = Instant::now();
    let mut lines = lines[..failed.lines].to_vec();
    let mut failed = failed;
    let mut part = lines.len();
    while part > 0 {
        let (mut at, mut is_shorter) = (0, false);
        while at < lines.len() {
            if began.elapsed() > SHORTEN {
                return (lines, failed);
            }
            let mut less = lines.clone();
            less.drain(at..(at + part).min(lines.len()));
            match one_script(graph, seed, &less) {
                Err(other) if other.finding.rule == failed.finding.rule => {
                    less.truncate(other.lines);
                    (lines, failed, is_shorter) = (less, other, true);
                }
                _ => at += part,
            }
        }
        if !is_shorter || part > 1 {
            part /= 2;
        }
    }
    (lines, failed)
}

fn numbered(graph: &Graph, lines: &[Line]) -> String {
    let mut text = String::new();
    for (at, line) in lines.iter().enumerate() {
        let _ = writeln!(text, "{:>4}  {}", at + 1, Text(graph, line));
    }
    text
}

async fn the_graph_now(run: &Run<'_>) -> String {
    let mut text = String::new();
    let seen = match run.look().await {
        Ok(seen) => seen,
        Err(finding) => return format!("{finding:?}"),
    };
    for component in run.graph.all() {
        let name = run.graph.name_of(component);
        let Some(info) = &seen.infos[component] else {
            let _ = writeln!(text, "  `{name}` is not in the graph");
            continue;
        };
        let inputs = seen.metrics[component].iter().flat_map(|it| &it.inputs);
        let inputs: Vec<_> = inputs.map(|it| (&*it.from, it.position)).collect();
        let (state, flow, sent) = (info.state, info.flow, seen.sent(component));
        let _ = writeln!(
            text,
            "  `{name}` is {state}, {flow:?}, sent {sent:?}, is at {inputs:?}"
        );
    }
    let _ = writeln!(text, "what needs fixing:");
    for cause in &seen.causes {
        let _ = writeln!(text, "  {cause:?}");
    }
    text
}

/// Runs the scripts of a test. Returns what they did, for the output of the test.
/// `known`: how many of the scripts can end at each known finding. No other script does, so a graph
/// in which each one ends that way does not pass.
#[track_caller]
fn campaign(
    test: &str,
    graph: &Graph,
    first: u64,
    part: &Part,
    known: &[(&'static str, u64)],
) -> String {
    let is_by_hand = std::env::vars_os().any(|(name, _)| {
        let name = name.to_string_lossy();
        name.starts_with("DRASI_RANDOM_")
    });
    let logged = graph.logged();
    let graph = match part.words {
        Words::Crashes => &logged,
        _ => graph,
    };
    let first = variable("DRASI_RANDOM_SEED").unwrap_or(first);
    let scripts = variable("DRASI_RANDOM_SCRIPTS").unwrap_or(part.scripts);
    let length = variable("DRASI_RANDOM_LINES").map_or(LINES, |it| it as usize);
    let began = Instant::now();
    let mut reached = Reached::default();
    let (mut longest, mut notes) = (Duration::ZERO, Vec::new());
    let mut failures: Vec<String> = Vec::new();
    let mut ends: BTreeMap<&str, u64> = BTreeMap::new();
    for seed in first..first + scripts {
        let lines = script(graph, seed, length, part.words);
        let failed = match one_script(graph, seed, &lines) {
            Ok(ended) => {
                reached.join(&ended.reached);
                longest = longest.max(ended.longest);
                if let Some(finding) = ended.known {
                    *ends.entry(finding).or_default() += 1;
                }
                notes.extend(ended.notes);
                continue;
            }
            Err(failed) => failed,
        };
        let (name, threads) = (graph.name, threads(seed));
        let Finding { rule, read } = &failed.finding;
        let mut text = format!(
            "graph {name}, seed {seed}, {threads} threads: {rule} does not hold: {read}\n{}{}run it \
             again (the seed does not fix the order of the tasks inside the graph):\n  \
             DRASI_RANDOM_SEED={seed} DRASI_RANDOM_SCRIPTS=1 DRASI_RANDOM_LINES={length} cargo \
             test --locked -p drasi-test-graph --test random_runs {test} -- --exact --nocapture\n",
            failed.text,
            numbered(graph, &lines[..failed.lines]),
        );
        let (short, failed) = shortest(graph, seed, &lines, failed);
        let read = &failed.finding.read;
        let short = numbered(graph, &short);
        let _ = write!(text, "the shortest script: {read}\n{}{short}", failed.text);
        failures.push(text);
        if failures.len() == ENOUGH {
            break;
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    if !is_by_hand {
        let missing: Vec<_> = { part.to_reach.iter() }
            .filter(|what| !reached.0.contains_key(*what))
            .collect();
        assert!(missing.is_empty(), "no script reached {missing:?}");
        let most: BTreeMap<_, _> = known.iter().copied().collect();
        let is_over = |(it, times): &(&&str, &u64)| *times > most.get(*it).unwrap_or(&0);
        let over: Vec<_> = ends.iter().filter(is_over).collect();
        assert!(
            over.is_empty(),
            "more scripts than before end at {over:?}: the limits are {most:?}"
        );
    }
    let mut said = format!(
        "{}: {scripts} scripts of {length} lines from seed {first} in {:?}; the longest wait for a \
         rest: {longest:?}\n",
        graph.name,
        began.elapsed()
    );
    for (what, times) in &reached.0 {
        let _ = writeln!(said, "  {times:>5}  {what}");
    }
    for note in notes {
        let _ = writeln!(said, "  slow: {note}");
    }
    // `stress.py` adds up these lines of its runs.
    let ends = ends.iter().map(|(it, times)| format!("{it}: {times}"));
    let ends = ends.reduce(|all, it| format!("{all}, {it}"));
    let ends = ends.unwrap_or_else(|| "none".into());
    let _ = writeln!(said, "known ends: {ends}, of {scripts} scripts");
    said
}

macro_rules! random_runs {
    ($part:ident: $(
        $(#[$doc:meta])*
        $name:ident: $graph:ident from $seed:literal $(known { $($finding:literal: $most:literal),* })?;
    )*) => {$(
        $(#[$doc])*
        #[test]
        fn $name() {
            let known = &[$($(($finding, $most)),*)?];
            println!("{}", campaign(stringify!($name), &graphs::$graph, $seed, &$part, known));
        }
    )*};
}

// `known`: how many of the scripts may end at each known finding. Whoever repairs one takes its limits
// away.
random_runs! { OLD:
    g7_s3_c2_random_runs_of_high_risk_containers: HIGH_RISK_CONTAINERS from 1;
    g7_s3_c2_random_runs_of_getting_started: GETTING_STARTED from 1;
    g7_s3_c2_random_runs_of_building_comfort: BUILDING_COMFORT from 1;
    g7_s3_c2_random_runs_of_curbside_pickup: CURBSIDE_PICKUP from 1;
    g7_s3_c2_random_runs_of_observability: OBSERVABILITY from 1;
    /// The models are Continuous Queries, so what needs the script of a model is not checked.
    g7_c2_random_runs_with_real_queries: WITH_QUERIES from 1;
    /// C5: at each rest the Graph Time goes over the window, and then nothing is held back.
    c5_random_runs_with_a_window: WITH_A_WINDOW from 1;
    /// Every run above checks it too. These are other seeds.
    b2_b4_a_reaction_has_the_rows_of_its_sources: CURBSIDE_PICKUP from 1000;
}

// Also snapshots, full definitions, another kind under a name, and a `dispose` that fails.
random_runs! { SNAPSHOTS:
    u8_p5_random_runs_with_snapshots_of_high_risk_containers: HIGH_RISK_CONTAINERS from 1
        known { "32": 1, "52": 1 };
    u8_p5_random_runs_with_snapshots_of_getting_started: GETTING_STARTED from 1
        known { "52": 1 };
    u8_p5_random_runs_with_snapshots_of_building_comfort: BUILDING_COMFORT from 1
        known { "32": 1, "52": 1 };
    u8_p5_random_runs_with_snapshots_of_curbside_pickup: CURBSIDE_PICKUP from 1
        known { "32": 1, "34": 1, "52": 1 };
    u8_p5_random_runs_with_snapshots_of_observability: OBSERVABILITY from 1
        known { "52": 1 };
    u8_p5_random_runs_with_snapshots_of_high_risk_containers_with_a_window: WITH_A_WINDOW from 1
        known { "32": 1, "52": 1 };
}
random_runs! { SNAPSHOTS_WITH_QUERIES:
    u8_p5_random_runs_with_snapshots_of_getting_started_with_queries: WITH_QUERIES from 1
        known { "52": 1 };
}

// The scripts of the same seeds with snapshots, and around their lines also changes that are all or
// nothing, with a withdrawal, a time limit and a second change.
random_runs! { ALL_OR_NOTHING:
    u5_random_runs_with_all_or_nothing_of_high_risk_containers: HIGH_RISK_CONTAINERS from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    u5_random_runs_with_all_or_nothing_of_getting_started: GETTING_STARTED from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    u5_random_runs_with_all_or_nothing_of_building_comfort: BUILDING_COMFORT from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    u5_random_runs_with_all_or_nothing_of_curbside_pickup: CURBSIDE_PICKUP from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    u5_random_runs_with_all_or_nothing_of_observability: OBSERVABILITY from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    u5_random_runs_with_all_or_nothing_of_high_risk_containers_with_a_window: WITH_A_WINDOW from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
}
random_runs! { ALL_OR_NOTHING_WITH_QUERIES:
    u5_random_runs_with_all_or_nothing_of_getting_started_with_queries: WITH_QUERIES from 1
        known { "32": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
}

// The same lines again on a logged graph, whose process ends at any moment: in order, or in a crash
// at a write of its store. The next process goes on with the rest of the script.
random_runs! { CRASHES:
    l3_l4_lg5_random_runs_with_crashes_of_high_risk_containers: HIGH_RISK_CONTAINERS from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_getting_started: GETTING_STARTED from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_building_comfort: BUILDING_COMFORT from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_curbside_pickup: CURBSIDE_PICKUP from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_observability: OBSERVABILITY from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_getting_started_with_queries: WITH_QUERIES from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
    l3_l4_lg5_random_runs_with_crashes_of_high_risk_containers_with_a_window: WITH_A_WINDOW from 1
        known { "32": 1, "42": 2, "46": 1, "47": 1, "50": 1, "52": 1, "53": 1, "54": 1, "57": 1 };
}

/// `inactive-senders` loses its place while a stop drains it, and then gets another object. No
/// state shows the loss then, so the script goes on to the next start, which must say it.
#[test]
fn uf5_g9_a_start_that_owes_an_error_is_checked() {
    let (source, reader) = (0, 3);
    let push = |rows: std::ops::Range<usize>, apart| Line::Push {
        source,
        writes: rows.map(Write::Put).collect(),
        apart,
    };
    let lines = [
        Line::Hold(reader),
        push(1..2, true),
        push(2..5, false),
        Line::Release,
        Line::Stop(reader),
        Line::Rest,
        Line::Change(vec![(reader, Edit::Live)]),
        Line::Rest,
        Line::Start(reader),
        Line::Rest,
        Line::Start(reader),
        Line::Rest,
    ];
    let reached = match one_script(&graphs::GETTING_STARTED, 0, &lines) {
        Ok(ended) => ended.reached.0,
        Err(failed) => {
            let Finding { rule, read } = failed.finding;
            panic!("line {}: {rule}: {read}\n{}", failed.lines, failed.text)
        }
    };
    let owed = reached.get("an earlier error that is told");
    assert_eq!(owed, Some(&1), "{reached:?}");
}
