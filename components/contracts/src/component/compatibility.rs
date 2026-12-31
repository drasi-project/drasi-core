// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The matching rule and the relational rules, as pure functions shared by
//! the three check points: configuration, creation and binding.
//!
//! [`Rule`] names each rule. M1 matches a required capability with the
//! provider it is asked of, in one of three dimensions: a connected
//! producer's output, the resource bound
//! to a slot ([`crate::check_dependency`]), or the scope. The
//! other relational rules are checked where their facts are.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Capability;

/// A rule of the compatibility check. Every refusal names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Rule {
    /// `restartableOutput` of each data input of a persistent component.
    M1A,
    /// `outputIdentity` of a keyed input.
    M1B,
    /// `exactlyOnceDelivery` of an exactly-once input.
    M1C,
    /// `startingState` of an input with `initialState: true`.
    M1D,
    /// `atomicCommit` under `recovery: committedProcessing`.
    M1E,
    /// `replay` of the output of each connection on a recovery path.
    M1F,
    /// `exactlyOnceDelivery` of a reaction under `recovery: externalEffects`.
    M1G,
    /// `persistence`, `indexedState` and `keyValueState` of the resource
    /// bound to a slot.
    M1H,
    /// `stableComponentIds` (and `configurationPersistence`) of the scope.
    M1I,
    /// `reconstructible` of every component in the scope.
    M1J,
    /// `secrets` of the scope.
    M1K,
    /// `identity` of the scope.
    M1L,
    /// `temporaryStorage` of the scope.
    M1M,
    /// `childInstanceIsolation` of the scope.
    M1N,
    /// The activation wait graph has no cycle.
    R1,
    /// Bootstrap pairing.
    R2,
    /// Every name resolves in scope.
    R3,
    /// The output offers the state transfer that the input asks for.
    R4,
    /// The plugin's own rules.
    R7,
}

impl Rule {
    /// The M1 site of a capability required at an input, asked of the
    /// connected producer's output.
    pub fn of_input(capability: Capability) -> Self {
        match capability {
            Capability::RestartableOutput => Self::M1A,
            Capability::OutputIdentity(_) => Self::M1B,
            Capability::ExactlyOnceDelivery => Self::M1C,
            Capability::StartingState => Self::M1D,
            Capability::AtomicCommit => Self::M1E,
            Capability::Replay => Self::M1F,
            Capability::Persistence | Capability::IndexedState | Capability::KeyValueState => {
                Self::M1H
            }
            capability => Self::of_scope(capability),
        }
    }

    /// The M1 site of a capability asked of the scope.
    pub fn of_scope(capability: Capability) -> Self {
        match capability {
            Capability::StableComponentIds | Capability::ConfigurationPersistence => Self::M1I,
            Capability::Reconstructible => Self::M1J,
            Capability::Secrets => Self::M1K,
            Capability::Identity => Self::M1L,
            Capability::TemporaryStorage => Self::M1M,
            Capability::ChildInstanceIsolation => Self::M1N,
            Capability::Persistence | Capability::IndexedState | Capability::KeyValueState => {
                Self::M1H
            }
            other => Self::of_input(other),
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::M1A => "M1.a",
            Self::M1B => "M1.b",
            Self::M1C => "M1.c",
            Self::M1D => "M1.d",
            Self::M1E => "M1.e",
            Self::M1F => "M1.f",
            Self::M1G => "M1.g",
            Self::M1H => "M1.h",
            Self::M1I => "M1.i",
            Self::M1J => "M1.j",
            Self::M1K => "M1.k",
            Self::M1L => "M1.l",
            Self::M1M => "M1.m",
            Self::M1N => "M1.n",
            Self::R1 => "R1",
            Self::R2 => "R2",
            Self::R3 => "R3",
            Self::R4 => "R4",
            Self::R7 => "R7",
        })
    }
}

#[cfg(test)]
mod tests;
