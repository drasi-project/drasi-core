// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! More words, around the lines of the script that the same seed has with snapshots. Each word
//! draws for each line from a number of its own, which the seed and the place of the line make.
//! So no seed from before changes, and a word that comes later moves none of these.

use drasi_lib::management::ChangeStop;
use drasi_test_graph::Hook;

use super::{fails, Edit, How, Line, Random, Words};
use crate::graphs::{Graph, Role};

const ALL_OR_NOTHING: u64 = 1;
const CRASHES: u64 = 2;
const STOPS: u64 = 3;

fn of_a_line(seed: u64, word: u64, at: usize) -> Random {
    Random::new((seed << 24 | word << 16) + at as u64)
}

pub(super) fn script(graph: &Graph, seed: u64, length: usize, crashes: bool) -> Vec<Line> {
    // A word can look at the next line, so this makes one more.
    let lines = super::script(graph, seed, length + 1, Words::Snapshots);
    let mut all = Vec::new();
    // Each seed has its own chance that the process ends after a line.
    let chance = of_a_line(seed, CRASHES, usize::from(u16::MAX)).one_of(&[3, 6, 10]);
    for (at, pair) in lines.windows(2).enumerate() {
        let (line, next) = (&pair[0], &pair[1]);
        // Changes without a line between them stay one group: a component leaves and comes back.
        let can_be_whole = is_a_change(line) && !is_a_change(next);
        let stop = match of_a_line(seed, STOPS, at).below(6) {
            0 | 1 => Some(ChangeStop::StopAtOnce),
            2 => Some(ChangeStop::DrainThenStop),
            _ => None,
        };
        let mut random = of_a_line(seed, ALL_OR_NOTHING, at);
        match can_be_whole && random.percent(50) {
            true => all_or_nothing(&mut random, graph, line, stop, &mut all),
            false if is_a_change(line) && stop.is_some() => {
                let how = How {
                    stop,
                    ..How::default()
                };
                all.push(Line::With(how, Box::new(line.clone())));
            }
            false => all.push(line.clone()),
        }
        let mut random = of_a_line(seed, CRASHES, at);
        if crashes && random.percent(chance) {
            the_process_ends(&mut random, &mut all);
        }
    }
    all
}

fn the_process_ends(random: &mut Random, all: &mut Vec<Line>) {
    if random.percent(25) {
        all.push(Line::NextProcess);
        return;
    }
    let mut write = random.one_of(&[1, 1, 2, 3, 5, 8, 13, 21]);
    let mut is_stored = random.percent(50);
    all.push(Line::Crash { write, is_stored });
    if random.percent(25) {
        // It comes soon after the first one, so mostly in the start of the next process.
        write += 1 + random.below(12) as u64;
        is_stored = random.percent(50);
        all.push(Line::Crash { write, is_stored });
    }
}

fn is_a_change(line: &Line) -> bool {
    matches!(line, Line::Change(_) | Line::Define(_) | Line::Apply(_))
}

fn all_or_nothing(
    random: &mut Random,
    graph: &Graph,
    line: &Line,
    stop: Option<ChangeStop>,
    all: &mut Vec<Line>,
) {
    let limit = match random.below(10) {
        // Longer than a change needs, and shorter than the wait for a rest.
        0..=5 => 3000,
        _ => random.one_of(&[1, 3, 20]),
    };
    if random.percent(40) {
        let of: Vec<usize> = match line {
            Line::Change(edits) | Line::Define(edits) => edits.iter().map(|(it, _)| *it).collect(),
            _ => graph.all().collect(),
        };
        let of: Vec<usize> = of.into_iter().filter(|it| graph.is_scripted(*it)).collect();
        if !of.is_empty() {
            let component = random.one_of(&of);
            let mut hooks = vec![Hook::Build, Hook::Initialize, Hook::Start, Hook::Stop];
            if graph.role(component) != Role::Source {
                hooks.push(Hook::Step);
            }
            let hook = random.one_of(&hooks);
            all.push(Line::Fail(component, hook, fails(random)));
        }
    }
    let how = How {
        all_or_nothing: Some(limit),
        stop,
    };
    all.push(Line::With(how, Box::new(line.clone())));
    match random.below(10) {
        0..=2 => all.push(Line::Withdraw),
        3..=5 => {
            let edits = [
                Edit::Setting,
                Edit::Kept,
                Edit::Live,
                Edit::Add,
                Edit::Remove,
            ];
            let edit = random.one_of(&edits);
            let component = random.below(graph.components.len());
            all.push(Line::Change(vec![(component, edit)]));
        }
        _ => {}
    }
}
