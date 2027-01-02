// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

mod flow_run;
mod rows;

use std::fmt;

use drasi_contracts::contract::{Change, ComponentId, GraphTime};
use drasi_graph_flow as flow;

use super::*;
use crate::world::epochs::Epochs;

/// Without [`Stored::accepted`], which no stored form has.
impl PartialEq for Stored {
    fn eq(&self, other: &Self) -> bool {
        (&self.id, &self.changes, self.log_position)
            == (&other.id, &other.changes, other.log_position)
    }
}

impl fmt::Debug for Stored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} {:?} {:?}",
            self.id, self.changes, self.log_position
        )
    }
}

/// 2026-12-30.
const MADE_AT: GraphTime = GraphTime::from_millis(1_798_588_800_000);

fn id(name: &str) -> ComponentId {
    ComponentId::predictable([("name", name)])
}

fn member(name: &str) -> Member {
    Member {
        component: id(name),
        is_for_notices: false,
    }
}

/// The same numbers for the same seed (SplitMix64).
struct Random(u64);

impl Random {
    fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.number() % u64::try_from(end).expect("a count")).expect("a place")
    }

    fn one_of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }

    /// Small numbers and the ends of the range too.
    fn any(&mut self) -> u64 {
        let number = self.number();
        *self.one_of(&[0, 1, number % 300, number, u64::MAX])
    }

    fn maybe(&mut self) -> Option<u64> {
        (self.below(2) == 0).then(|| self.any())
    }

    fn text(&mut self) -> String {
        let texts = [
            "",
            "out",
            "out1",
            "o\0ut",
            "Größe",
            "日本",
            "a \"b\" \\ \n",
            "1",
        ];
        (*self.one_of(&texts)).to_owned()
    }
}
