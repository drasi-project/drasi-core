// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{fmt, ops::Deref};

use drasi_contracts::contract::{Change, Changes};

/// The changes that came out of a component, in order: [`crate::TestGraph::sent`].
///
/// It is a slice of changes, and a test compares it with the changes that it expects. An
/// expected change that says no time is equal to one with the time that the graph gave it.
/// One that says a time is equal only to a change with that time.
#[derive(Clone)]
pub struct Sent(Changes);

impl Sent {
    pub(crate) fn new(changes: Changes) -> Self {
        Self(changes)
    }

    fn is(&self, expected: &[Change]) -> bool {
        let mut both = self.0.iter().zip(expected);
        self.0.len() == expected.len()
            && both.all(
                |(change, expected)| match (change.time(), expected.time()) {
                    (Some(stamped), None) => *change == expected.clone().at(stamped),
                    _ => change == expected,
                },
            )
    }
}

impl fmt::Debug for Sent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Deref for Sent {
    type Target = [Change];

    fn deref(&self) -> &[Change] {
        &self.0
    }
}

impl IntoIterator for Sent {
    type Item = Change;
    type IntoIter = <Changes as IntoIterator>::IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl PartialEq<[Change]> for Sent {
    fn eq(&self, expected: &[Change]) -> bool {
        self.is(expected)
    }
}

impl PartialEq<&[Change]> for Sent {
    fn eq(&self, expected: &&[Change]) -> bool {
        self.is(expected)
    }
}

impl<const N: usize> PartialEq<[Change; N]> for Sent {
    fn eq(&self, expected: &[Change; N]) -> bool {
        self.is(expected)
    }
}

impl PartialEq<Vec<Change>> for Sent {
    fn eq(&self, expected: &Vec<Change>) -> bool {
        self.is(expected)
    }
}
