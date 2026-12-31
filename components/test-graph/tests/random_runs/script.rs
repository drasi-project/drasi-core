// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A script: what the data, the components and the user do, as a list of lines.
//!
//! A script is made whole before its graph starts, from the seed and the table of the graph
//! only. So a line can be impossible at its turn. It is sent all the same.

use std::fmt;

use drasi_lib::status::Flow;
use drasi_test_graph::Hook;

use crate::graphs::{Graph, Role, BUFFER, GETTING_STARTED, OBSERVABILITY};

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
    /// One best-effort change with these entries.
    // Later: `<STAGE-6: the words of an open change>` (all or nothing, withdraw, put back).
    Change(Vec<(usize, Edit)>),
    /// A definition with a setting that the kind does not have.
    WrongSetting(usize),
    /// A definition with an input into a port that the kind does not have.
    WrongPort(usize),
    /// The Graph Time goes on by this many milliseconds.
    Advance(u64),
    Rest,
    /// A rest, and then the request that `fix` of each cause names.
    Fix,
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
}

/// How often a script does what. Each seed draws its own, so that one script has a slow
/// reader, another many failures, and another a user who changes the graph all the time.
struct Mood(Vec<(What, usize)>);

impl Mood {
    fn drawn(random: &mut Random) -> Self {
        let mut one = |what: What, weights: &[usize]| (what, random.one_of(weights));
        Self(vec![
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
        ])
    }

    fn next(&self, random: &mut Random) -> What {
        let weights: Vec<_> = self.0.iter().map(|(_, weight)| *weight).collect();
        self.0[random.weighted(&weights)].0
    }
}

/// The script of this seed. The same seed gives the same first lines at every length.
pub fn script(graph: &Graph, seed: u64, length: usize) -> Vec<Line> {
    let mut random = Random::new(seed);
    let random = &mut random;
    let mood = Mood::drawn(random);
    let all: Vec<usize> = graph.all().collect();
    let scripted: Vec<usize> = graph.all().filter(|it| graph.is_scripted(*it)).collect();
    let sources = graph.of_role(Role::Source);
    // Who is in the graph when every change is accepted.
    let mut there = vec![true; all.len()];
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
                let how = match random.below(20) {
                    0..=9 => Fails::ForGood,
                    // Seldom: the graph waits in real time before it tries again.
                    10 => Fails::CanPass,
                    _ => Fails::Panics,
                };
                Line::Fail(component, hook, how)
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
            What::Change => change(random, &mut there),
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
        };
        lines.push(line);
    }
    lines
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
fn change(random: &mut Random, there: &mut [bool]) -> Line {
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
            random.one_of(&[
                Edit::Remove,
                Edit::Remove,
                Edit::Setting,
                Edit::Setting,
                Edit::Kept,
                Edit::Kept,
                Edit::Live,
                Edit::Add,
            ])
        };
        edits.push((component, edit));
    }
    // A change is refused whole for a removal of what is not there.
    let refused = { edits.iter() }.any(|(it, edit)| *edit == Edit::Remove && !there[*it]);
    if !refused {
        for (component, edit) in &edits {
            there[*component] = *edit != Edit::Remove;
        }
    }
    Line::Change(edits)
}

/// The line as a person reads it.
pub struct Text<'a>(pub &'a Graph, pub &'a Line);

impl fmt::Display for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(graph, line) = self;
        let name = |component: &usize| graph.name_of(*component);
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
            Line::Change(edits) => {
                f.write_str("change:")?;
                for (it, edit) in edits {
                    write!(f, " {edit:?} `{}`", name(it))?;
                }
                Ok(())
            }
            Line::WrongSetting(it) => write!(f, "change: a wrong setting of `{}`", name(it)),
            Line::WrongPort(it) => write!(f, "change: a wrong port of `{}`", name(it)),
            Line::Advance(ms) => write!(f, "the Graph Time goes on by {ms} ms"),
            Line::Rest => f.write_str("rest"),
            Line::Fix => f.write_str("rest, and do what each `fix` says"),
        }
    }
}

#[test]
fn one_seed_gives_one_script() {
    for seed in 1..=50 {
        let whole = script(&OBSERVABILITY, seed, 60);
        assert_eq!(whole, script(&OBSERVABILITY, seed, 60));
        // `DRASI_RANDOM_LINES` cuts a script and changes no line of it.
        assert_eq!(whole[..25], script(&OBSERVABILITY, seed, 25));
        assert_ne!(whole, script(&OBSERVABILITY, seed + 1, 60));
    }
    // The same on every machine and in every build.
    let first = script(&GETTING_STARTED, 1, 4);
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
