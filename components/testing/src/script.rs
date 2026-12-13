// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The deterministic script of a sequence source: step `n` is a pure
//! function of the script settings, `n` and the rows the earlier steps left.
//! Tests compute their expectations from the same function.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The settings that decide the steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptSettings {
    /// Selects the sequence.
    pub seed: u64,
    /// How many distinct rows the script touches (`k0` ... `k<keys-1>`).
    pub keys: u32,
    /// How many groups the rows fall into (`g0` ... `g<groups-1>`).
    pub groups: u32,
}

/// One row of the scripted dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// The row's group, `g<key mod groups>`.
    pub group: String,
    /// The row's value, 1 to 100.
    pub value: i64,
}

/// One scripted change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// A row that did not exist.
    Insert {
        /// The row's key.
        key: u32,
        /// The new row.
        row: Row,
    },
    /// A new value for an existing row.
    Update {
        /// The row's key.
        key: u32,
        /// The row after the step.
        row: Row,
    },
    /// An existing row removed.
    Delete {
        /// The row's key.
        key: u32,
    },
}

impl Step {
    /// The key of the row the step changes.
    pub fn key(&self) -> u32 {
        match self {
            Self::Insert { key, .. } | Self::Update { key, .. } | Self::Delete { key } => *key,
        }
    }
}

/// The rows of the dataset, by key.
pub type Rows = BTreeMap<u32, Row>;

/// The element ID of the row `key`.
pub fn element_id(key: u32) -> String {
    format!("k{key}")
}

/// The key of the element ID `id`, if it names a row.
pub fn key_of(id: &str) -> Option<u32> {
    id.strip_prefix('k')?.parse().ok()
}

fn mix(seed: u64, position: u64) -> u64 {
    let mut value = seed ^ position.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// The step at `position` (1-based), given the rows before it.
pub fn step(settings: &ScriptSettings, position: u64, rows: &Rows) -> Step {
    let random = mix(settings.seed, position);
    let key = u32::try_from(random % u64::from(settings.keys.max(1))).unwrap_or(0);
    let row = Row {
        group: format!("g{}", key % settings.groups.max(1)),
        value: i64::try_from((random >> 16) % 100).unwrap_or(0) + 1,
    };
    match rows.get(&key) {
        None => Step::Insert { key, row },
        Some(_) if (random >> 40).is_multiple_of(5) => Step::Delete { key },
        Some(_) => Step::Update { key, row },
    }
}

/// Applies `step` to `rows`.
pub fn apply(rows: &mut Rows, step: &Step) {
    match step {
        Step::Insert { key, row } | Step::Update { key, row } => {
            rows.insert(*key, row.clone());
        }
        Step::Delete { key } => {
            rows.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_the_rows_they_are_given() {
        let settings = ScriptSettings {
            seed: 7,
            keys: 4,
            groups: 2,
        };
        let mut rows = Rows::new();
        let mut kinds = [0usize; 3];
        for position in 1..=200 {
            let step = step(&settings, position, &rows);
            match (&step, rows.contains_key(&step.key())) {
                (Step::Insert { .. }, false) => kinds[0] += 1,
                (Step::Update { .. }, true) => kinds[1] += 1,
                (Step::Delete { .. }, true) => kinds[2] += 1,
                other => panic!("step {position} does not fit the rows: {other:?}"),
            }
            apply(&mut rows, &step);
        }
        assert!(kinds.iter().all(|count| *count > 0), "{kinds:?}");
    }
}
