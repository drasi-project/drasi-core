// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A script: what the data, the components and the user do, as a list of lines.
//!
//! A script is made whole before its graph starts, from the seed and the table of the graph
//! only. So a line can be impossible at its turn. It is sent all the same.

mod around;

use std::fmt;

use drasi_lib::{management::ChangeStop, status::Flow};
use drasi_test_graph::Hook;

use crate::graphs::{Graph, Role, BUFFER, GETTING_STARTED, OBSERVABILITY};

/// Which words a script has. A word more needs a draw more, which changes every later line of
/// every seed. So the scripts with the old words stay what they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Words {
    Old,
    /// Also snapshots, full definitions, another kind under a name, and a `dispose` that fails.
    Snapshots,
    /// The script of the same seed with snapshots, and around its lines also changes that are all
    /// or nothing (`script/around.rs`).
    AllOrNothing,
    /// The same on a logged graph, whose process ends at any moment.
    Crashes,
}

/// What a line that sends a change says beside its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct How {
    /// It is all or nothing, with this time limit in milliseconds.
    pub all_or_nothing: Option<u64>,
    /// How it stops what it stops.
    pub stop: Option<ChangeStop>,
}

/// How a call fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fails {
    ForGood,
    /// The graph tries again by itself.
    CanPass,
    Panics,
}

/// A change of the outside system behind a source, for one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// An insert, or an update when the row is there.
    Put(usize),
    /// A delete, or an insert when the row is not there.
    Delete(usize),
}

/// One entry of a change of the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Remove,
    /// The entry as it was last. It changes nothing when the component is there.
    Add,
    /// A new value for a setting with which the component begins again.
    Setting,
    /// A new value for a setting that needs a new object, which keeps the data.
    Kept,
    /// A new value for a setting that the running object gets.
    Live,
    /// The component leaves, and one of another kind comes under its name.
    Another,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The source sends these, one record for each. `apart`: other tasks have their turn
    /// between two records.
    Push {
        source: usize,
        writes: Vec<Write>,
        apart: bool,
    },
    /// The next call of this hook fails.
    Fail(usize, Hook, Fails),
    /// The next step waits until [`Line::Release`].
    Hold(usize),
    Release,
    Start(usize),
    Stop(usize),
    Retry(usize),
    Switch(usize, Flow),
    /// One change with these entries. It is best effort without another word.
    Change(Vec<(usize, Edit)>),
    /// The same as a full definition: everything that is to be there.
    Define(Vec<(usize, Edit)>),
    /// The accepted configuration is saved as the snapshot with this number.
    Save(usize),
    /// The snapshot with this number is applied.
    Apply(usize),
    /// A definition with a setting that the kind does not have.
    WrongSetting(usize),
    /// A definition with an input into a port that the kind does not have.
    WrongPort(usize),
    /// The Graph Time goes on by this many milliseconds.
    Advance(u64),
    Rest,
    /// A rest, and then the request that `fix` of each cause names.
    Fix,
    /// A line that sends a change, with these words.
    With(How, Box<Line>),
    /// The last all-or-nothing change is withdrawn.
    Withdraw,
    /// The process ends in order, and the next one begins.
    NextProcess,
    /// The process crashes at this write from here. Its store has the write, or has it not.
    Crash {
        write: u64,
        is_stored: bool,
    },
}

/// Rows of a source, beside its marker row 0 that is never deleted.
pub const ROWS: usize = 5;

/// A small random function: the same seed gives the same numbers on every machine.
pub struct Random {
    seed: u64,
    count: u64,
}

impl Random {
    pub fn new(seed: u64) -> Self {
        Self { seed, count: 0 }
    }

    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        self.count += 1;
        let parts = [self.seed, self.count];
        let mixed = parts.iter().fold(0x9E37_79B9_7F4A_7C15, |done: u64, part| {
            let mut x = (done ^ part).wrapping_add(0x9E37_79B9_7F4A_7C15);
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            x ^ (x >> 31)
        });
        usize::try_from(mixed % n as u64).expect("a small number")
    }

    fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }

    fn one_of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }

    /// The place of one of the weights, each as often as its weight says.
    fn weighted(&mut self, weights: &[usize]) -> usize {
        let mut at = self.below(weights.iter().sum());
        let place = weights.iter().position(|weight| {
            let here = at < *weight;
            at = at.saturating_sub(*weight);
            here
        });
        place.expect("a weight that is not zero")
    }
}

/// What a line is, before its component is drawn.
#[derive(Clone, Copy)]
enum What {
    Push,
    Fail,
    Hold,
    Start,
    Stop,
    Retry,
    Switch,
    Change,
    Wrong,
    Advance,
    Rest,
    Fix,
    Save,
    Apply,
    /// A component leaves, and a snapshot brings it back with its ID.
    Return,
}

/// How often a script does what. Each seed draws its own, so that one script has a slow
/// reader, another many failures, and another a user who changes the graph all the time.
struct Mood(Vec<(What, usize)>);

impl Mood {
    fn drawn(random: &mut Random, words: Words) -> Self {
        let mut one = |what: What, weights: &[usize]| (what, random.one_of(weights));
        let mut mood = vec![
            one(What::Push, &[20, 40, 60]),
            one(What::Fail, &[0, 4, 12]),
            one(What::Hold, &[0, 4, 12]),
            one(What::Start, &[2, 8]),
            one(What::Stop, &[0, 4, 12]),
            one(What::Retry, &[1, 4]),
            one(What::Switch, &[0, 4, 12]),
            one(What::Change, &[0, 6, 16]),
            one(What::Wrong, &[1, 3]),
            one(What::Advance, &[1, 5]),
            one(What::Rest, &[10, 25, 40]),
            one(What::Fix, &[4, 10]),
        ];
        if words == Words::Snapshots {
            mood.extend([
                one(What::Save, &[4, 8]),
                one(What::Apply, &[4, 10]),
                one(What::Return, &[3, 6]),
            ]);
        }
        Self(mood)
    }

    fn next(&self, random: &mut Random) -> What {
        let weights: Vec<_> = self.0.iter().map(|(_, weight)| *weight).collect();
        self.0[random.weighted(&weights)].0
    }
}

/// The script of this seed. The same seed gives the same first lines at every length. What stands
/// around them does not count.
pub fn script(graph: &Graph, seed: u64, length: usize, words: Words) -> Vec<Line> {
    if matches!(words, Words::AllOrNothing | Words::Crashes) {
        return around::script(graph, seed, length, words == Words::Crashes);
    }
    let mut random = Random::new(seed);
    let random = &mut random;
    let mood = Mood::drawn(random, words);
    let all: Vec<usize> = graph.all().collect();
    let scripted: Vec<usize> = graph.all().filter(|it| graph.is_scripted(*it)).collect();
    let sources = graph.of_role(Role::Source);
    // Who is in the graph when every change is accepted.
    let mut there = vec![true; all.len()];
    // Who was in the graph at each save.
    let mut saved: Vec<Vec<bool>> = Vec::new();
    // While a step is held only data comes, and then the release.
    let mut held: Option<usize> = None;
    let mut lines = Vec::new();
    while lines.len() < length {
        if let Some(pushes) = held {
            if pushes == 0 {
                held = None;
                lines.push(Line::Release);
            } else {
                held = Some(pushes - 1);
                lines.push(push(random, &sources, 3));
            }
            continue;
        }
        let line = match mood.next(random) {
            What::Push => {
                let many = random.one_of(&[1, 1, 2, 2, BUFFER + 2]);
                push(random, &sources, many)
            }
            What::Fail => {
                let component = random.one_of(&scripted);
                let hook = loop {
                    let hook = random.one_of(&[
                        Hook::Step,
                        Hook::Step,
                        Hook::Step,
                        Hook::Build,
                        Hook::Initialize,
                        Hook::Start,
                        Hook::Stop,
                        Hook::Run,
                    ]);
                    if hook != Hook::Step || !sources.contains(&component) {
                        break hook;
                    }
                };
                Line::Fail(component, hook, fails(random))
            }
            What::Hold => {
                let readers: Vec<_> = { scripted.iter() }
                    .filter(|it| !sources.contains(it))
                    .copied()
                    .collect();
                held = Some(1 + random.below(4));
                Line::Hold(random.one_of(&readers))
            }
            What::Start => Line::Start(random.one_of(&all)),
            What::Stop => Line::Stop(random.one_of(&all)),
            What::Retry => Line::Retry(random.one_of(&all)),
            What::Switch => {
                let flow = random.one_of(&[Flow::On, Flow::On, Flow::Off, Flow::Drain]);
                Line::Switch(random.one_of(&all), flow)
            }
            What::Change => change(random, graph, &mut there, words),
            What::Wrong => {
                let component = random.one_of(&scripted);
                if random.percent(50) || sources.contains(&component) {
                    Line::WrongSetting(component)
                } else {
                    Line::WrongPort(component)
                }
            }
            What::Advance => Line::Advance(random.one_of(&[1, 400, 1500])),
            What::Rest => Line::Rest,
            What::Fix => Line::Fix,
            What::Apply if !saved.is_empty() => {
                let number = saved.len() - random.below(saved.len().min(3));
                there.clone_from(&saved[number - 1]);
                Line::Apply(number)
            }
            What::Save | What::Apply => {
                saved.push(there.clone());
                Line::Save(saved.len())
            }
            What::Return => {
                saved.push(there.clone());
                comes_back(random, graph, &there, saved.len(), &mut lines);
                continue;
            }
        };
        lines.push(line);
    }
    lines.truncate(length);
    lines
}

/// A component leaves, and the snapshot from before brings it back with its ID. No rest is
/// between, so its removal can have failed, and another one can have come under its name.
fn comes_back(
    random: &mut Random,
    graph: &Graph,
    there: &[bool],
    number: usize,
    lines: &mut Vec<Line>,
) {
    lines.push(Line::Save(number));
    let here: Vec<usize> = graph.all().filter(|it| there[*it]).collect();
    let read: Vec<usize> = { here.iter() }
        .filter(|it| !graph.readers(**it).is_empty())
        .copied()
        .collect();
    let from = match random.percent(50) && !read.is_empty() {
        true => &read,
        false => &here,
    };
    if from.is_empty() {
        return;
    }
    let component = random.one_of(from);
    if random.percent(50) && graph.is_scripted(component) {
        let hook = random.one_of(&[Hook::Stop, Hook::Dispose]);
        let how = random.one_of(&[
            Fails::ForGood,
            Fails::ForGood,
            Fails::CanPass,
            Fails::Panics,
        ]);
        lines.push(Line::Fail(component, hook, how));
    }
    lines.push(Line::Change(vec![(component, Edit::Remove)]));
    if random.below(3) == 0 {
        lines.push(Line::Change(vec![(component, Edit::Add)]));
    }
    if random.below(3) == 0 {
        lines.push(push(random, &graph.of_role(Role::Source), 2));
    }
    lines.push(Line::Apply(number));
}

fn fails(random: &mut Random) -> Fails {
    match random.below(20) {
        0..=9 => Fails::ForGood,
        // Seldom: the graph waits in real time before it tries again.
        10 => Fails::CanPass,
        _ => Fails::Panics,
    }
}

fn push(random: &mut Random, sources: &[usize], many: usize) -> Line {
    let write = |random: &mut Random| match random.percent(25) {
        true => Write::Delete(1 + random.below(ROWS)),
        // The marker row 0 can change too.
        false => Write::Put(random.below(ROWS + 1)),
    };
    Line::Push {
        source: random.one_of(sources),
        writes: (0..many).map(|_| write(random)).collect(),
        apart: random.percent(70),
    }
}

/// One entry, or several at once for different components.
fn change(random: &mut Random, graph: &Graph, there: &mut [bool], words: Words) -> Line {
    let many = random.one_of(&[1, 1, 1, 2, 3]);
    let mut edits: Vec<(usize, Edit)> = Vec::new();
    for _ in 0..many {
        let gone: Vec<usize> = (0..there.len()).filter(|it| !there[*it]).collect();
        // Most of what was removed comes back soon.
        let back = !gone.is_empty() && random.percent(60);
        let component = match back {
            true => random.one_of(&gone),
            false => random.below(there.len()),
        };
        if edits.iter().any(|(other, _)| *other == component) {
            continue;
        }
        let edit = if back {
            Edit::Add
        } else if !there[component] {
            // A change of a component that is not there adds it, and its removal is refused.
            random.one_of(&[Edit::Setting, Edit::Remove])
        } else {
            let mut edits = vec![
                Edit::Remove,
                Edit::Remove,
                Edit::Setting,
                Edit::Setting,
                Edit::Kept,
                Edit::Kept,
                Edit::Live,
                Edit::Add,
            ];
            if words == Words::Snapshots && graph.is_scripted(component) {
                edits.extend([Edit::Another; 2]);
            }
            random.one_of(&edits)
        };
        edits.push((component, edit));
    }
    // Only a full definition can put another kind under a name.
    let is_full = words == Words::Snapshots
        && (edits.iter().any(|(_, edit)| *edit == Edit::Another) || random.percent(25));
    // A change is refused whole for a removal of what is not there. A full definition only
    // leaves it out.
    let refused =
        !is_full && { edits.iter() }.any(|(it, edit)| *edit == Edit::Remove && !there[*it]);
    if !refused {
        for (component, edit) in &edits {
            there[*component] = *edit != Edit::Remove;
        }
    }
    match is_full {
        true => Line::Define(edits),
        false => Line::Change(edits),
    }
}

/// The line as a person reads it.
pub struct Text<'a>(pub &'a Graph, pub &'a Line);

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(graph, line) = self;
        let name = |component: &usize| graph.name_of(*component);
        let mut change = |what: &str, edits: &[(usize, Edit)]| {
            f.write_str(what)?;
            for (it, edit) in edits {
                write!(f, " {edit:?} `{}`", name(it))?;
            }
            Ok(())
        };
        match line {
            Line::Push {
                source,
                writes,
                apart,
            } => {
                let apart = if *apart { "" } else { " at once" };
                write!(f, "push at `{}`{apart}: {writes:?}", name(source))
            }
            Line::Fail(it, hook, how) => write!(f, "next {hook:?} of `{}`: {how:?}", name(it)),
            Line::Hold(it) => write!(f, "hold the next step of `{}`", name(it)),
            Line::Release => f.write_str("release the step"),
            Line::Start(it) => write!(f, "start `{}`", name(it)),
            Line::Stop(it) => write!(f, "stop `{}`", name(it)),
            Line::Retry(it) => write!(f, "retry `{}`", name(it)),
            Line::Switch(it, flow) => write!(f, "switch of `{}`: {flow:?}", name(it)),
            Line::Change(edits) => change("change:", edits),
            Line::Define(edits) => change("full definition:", edits),
            Line::Save(number) => write!(f, "save the snapshot s{number}"),
            Line::Apply(number) => write!(f, "apply the snapshot s{number}"),
            Line::WrongSetting(it) => write!(f, "change: a wrong setting of `{}`", name(it)),
            Line::WrongPort(it) => write!(f, "change: a wrong port of `{}`", name(it)),
            Line::Advance(ms) => write!(f, "the Graph Time goes on by {ms} ms"),
            Line::Rest => f.write_str("rest"),
            Line::Fix => f.write_str("rest, and do what each `fix` says"),
            Line::With(how, line) => {
                write!(f, "{}", Text(graph, line))?;
                if let Some(limit) = how.all_or_nothing {
                    write!(f, " (all or nothing within {limit} ms)")?;
                }
                match how.stop {
                    None => Ok(()),
                    Some(ChangeStop::StopAtOnce) => f.write_str(" (stop at once)"),
                    Some(ChangeStop::DrainThenStop) => f.write_str(" (drain, then stop)"),
                }
            }
            Line::Withdraw => f.write_str("withdraw the last all-or-nothing change"),
            Line::NextProcess => f.write_str("the process ends in order, and the next one begins"),
            Line::Crash { write, is_stored } => {
                let when = if *is_stored { "after" } else { "at" };
                write!(f, "the process crashes {when} write {write} from here")
            }
        }
    }
}

#[test]
fn one_seed_gives_one_script() {
    let all = [
        Words::Old,
        Words::Snapshots,
        Words::AllOrNothing,
        Words::Crashes,
    ];
    for (seed, words) in (1..=50).flat_map(|it| all.map(|words| (it, words))) {
        let whole = script(&OBSERVABILITY, seed, 60, words);
        assert_eq!(whole, script(&OBSERVABILITY, seed, 60, words));
        // `DRASI_RANDOM_LINES` cuts a script and changes no line of it.
        for length in [25, 26, 27, 28] {
            let short = script(&OBSERVABILITY, seed, length, words);
            assert_eq!(whole[..short.len()], short);
        }
        assert_ne!(whole, script(&OBSERVABILITY, seed + 1, 60, words));
    }
    // The same on every machine and in every build.
    let first = script(&GETTING_STARTED, 1, 4, Words::Old);
    let first: Vec<_> = { first.iter() }
        .map(|line| Text(&GETTING_STARTED, line).to_string())
        .collect();
    let expected = [
        "switch of `message-counts`: Drain",
        "rest",
        "push at `my-postgres`: [Put(0)]",
        "rest",
    ];
    assert_eq!(first, expected);
}
