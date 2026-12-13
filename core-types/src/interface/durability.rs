// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

/// The failure already committed data may be protected against. Persistence
/// is one capability: committed data survives a process restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureMode {
    /// The process restarts.
    ProcessRestart,
}

/// Unknown is not evidence of either durability or an explicitly volatile store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureSurvival {
    /// No declaration either way.
    #[default]
    Unknown,
    /// The data may be lost.
    NotGuaranteed,
    /// The data survives.
    Guaranteed,
}

impl FailureSurvival {
    const fn intersection(self, other: Self) -> Self {
        match (self, other) {
            (Self::NotGuaranteed, _) | (_, Self::NotGuaranteed) => Self::NotGuaranteed,
            (Self::Guaranteed, Self::Guaranteed) => Self::Guaranteed,
            _ => Self::Unknown,
        }
    }
}

/// A provider's commit boundary, independent of transaction participation,
/// retention policy, processing completion, and external side effects.
/// A backend name cannot supply this declaration; [`Self::is_volatile`]
/// derives the volatility callers select bootstrap and replay behavior by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageDurability {
    /// Whether committed data survives a process restart.
    pub process_restart: FailureSurvival,
}

impl StorageDurability {
    /// No declaration.
    pub const UNKNOWN: Self = Self {
        process_restart: FailureSurvival::Unknown,
    };

    /// Survives no failure.
    pub const VOLATILE: Self = Self {
        process_restart: FailureSurvival::NotGuaranteed,
    };

    /// Survives a process restart.
    pub const LOCAL_PROCESS_RESTART: Self = Self {
        process_restart: FailureSurvival::Guaranteed,
    };

    /// Whether committed data may be lost when the process restarts: its
    /// survival of a process restart is not
    /// [`Guaranteed`](FailureSurvival::Guaranteed), unknown included. This is
    /// the one derivation of "volatile" from a store's declared durability;
    /// a store that is not volatile provides `persistence`.
    pub const fn is_volatile(self) -> bool {
        !matches!(self.process_restart, FailureSurvival::Guaranteed)
    }

    /// Returns the common guarantee when both storage boundaries are required.
    pub const fn intersection(self, other: Self) -> Self {
        Self {
            process_restart: self.process_restart.intersection(other.process_restart),
        }
    }

    /// Checks that committed data is guaranteed to survive a process restart.
    ///
    /// # Errors
    ///
    /// Returns [`DurabilityRequirementError`] when survival is not
    /// [`Guaranteed`](FailureSurvival::Guaranteed), including when it is unknown.
    pub fn require(self) -> std::result::Result<(), DurabilityRequirementError> {
        match self.process_restart {
            FailureSurvival::Guaranteed => Ok(()),
            actual => Err(DurabilityRequirementError { actual }),
        }
    }
}

/// A store does not guarantee that committed data survives a process restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("storage survival of a process restart is {actual:?}, not guaranteed")]
pub struct DurabilityRequirementError {
    /// The store's declared survival of a process restart.
    pub actual: FailureSurvival,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistence_requires_affirmative_evidence() {
        use FailureSurvival::*;
        for process_restart in [Unknown, NotGuaranteed, Guaranteed] {
            let declaration = StorageDurability { process_restart };
            let expected = if process_restart == Guaranteed {
                Ok(())
            } else {
                Err(DurabilityRequirementError {
                    actual: process_restart,
                })
            };
            assert_eq!(declaration.require(), expected);
            assert_eq!(declaration.is_volatile(), process_restart != Guaranteed);
        }
    }

    #[test]
    fn combining_stores_never_upgrades_unknown_or_unsupported_survival() {
        use FailureSurvival::*;
        for left in [Unknown, NotGuaranteed, Guaranteed] {
            for right in [Unknown, NotGuaranteed, Guaranteed] {
                let expected = if left == NotGuaranteed || right == NotGuaranteed {
                    NotGuaranteed
                } else if left == Guaranteed && right == Guaranteed {
                    Guaranteed
                } else {
                    Unknown
                };
                let left = StorageDurability {
                    process_restart: left,
                };
                let right = StorageDurability {
                    process_restart: right,
                };
                let result = left.intersection(right);
                assert_eq!(result, right.intersection(left));
                assert_eq!(result.process_restart, expected);
            }
        }
    }

    #[test]
    fn serialized_declarations_preserve_unknown_and_reject_incomplete_or_extra_fields() {
        assert_eq!(StorageDurability::default(), StorageDurability::UNKNOWN);
        let value = serde_json::to_value(StorageDurability::UNKNOWN).expect("serialize");
        assert_eq!(value, serde_json::json!({"processRestart": "unknown"}));
        assert_eq!(
            serde_json::from_value::<StorageDurability>(value.clone()).expect("round trip"),
            StorageDurability::UNKNOWN
        );
        assert!(serde_json::from_value::<StorageDurability>(serde_json::json!({})).is_err());
        for removed in ["powerLoss", "storageLoss"] {
            let mut unsupported = value.clone();
            unsupported[removed] = serde_json::json!("guaranteed");
            assert!(serde_json::from_value::<StorageDurability>(unsupported).is_err());
        }
        for removed in ["powerLoss", "storageLoss"] {
            assert!(serde_json::from_value::<FailureMode>(serde_json::json!(removed)).is_err());
        }
    }
}
