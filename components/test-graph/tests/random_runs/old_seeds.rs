// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The scripts of the seeds that found something stay what they were, whatever words come
//! later.

use crate::{
    graphs::{
        Graph, BUILDING_COMFORT, CURBSIDE_PICKUP, GETTING_STARTED, HIGH_RISK_CONTAINERS,
        WITH_QUERIES,
    },
    script::{script, Text, Words},
};

/// A sum over the text of the lines (FNV-1a): the same on every machine.
fn sum(graph: &Graph, seed: u64) -> u64 {
    let lines = script(graph, seed, 60, Words::Old);
    let text: String = lines
        .iter()
        .map(|line| format!("{}\n", Text(graph, line)))
        .collect();
    text.bytes().fold(0xCBF2_9CE4_8422_2325, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
    })
}

#[test]
fn the_old_seeds_keep_their_scripts() {
    for (graph, seed, expected) in [
        (&CURBSIDE_PICKUP, 231, 0x3300_5DB8_C437_2934),
        (&HIGH_RISK_CONTAINERS, 252, 0x2A21_6E99_4A9E_90FA),
        (&HIGH_RISK_CONTAINERS, 1010, 0xAD10_5C82_5E6C_927E),
        (&BUILDING_COMFORT, 414, 0x54F2_BB84_5046_627D),
        (&GETTING_STARTED, 1249, 0x65E6_25BE_66D4_FDA4),
        (&WITH_QUERIES, 1079, 0x071F_4686_8F19_865D),
        (&WITH_QUERIES, 1256, 0xB47D_4A82_4648_DC5F),
    ] {
        let now = sum(graph, seed);
        assert_eq!(now, expected, "the script of seed {seed} on {}", graph.name);
    }
}
