// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The fallback fingerprints of a component whose kind computes none
//! (DrasiLib's built-in and application kinds, and any factory whose
//! declaration carries no fingerprints).

use drasi_contracts::Fingerprints;

use super::ComponentEntry;

/// The version of the fallback fingerprints. A change of the normal form
/// they are computed from is a change of this version, which is a state
/// change of every component that uses them.
pub const FALLBACK_FINGERPRINT_VERSION: u32 = 1;

/// The fallback fingerprints of a component entry in normal form: the state
/// fingerprint of the entry without `description` and `autoStart` (which do
/// not change the component), and without `id`, `inputs`, `controlInputs`
/// and `bootstrap` (the graph's wiring, which DrasiLib adds itself: a
/// predictable ID from its producers' IDs, a plan from its input bindings),
/// and the runtime fingerprint equal to it, so every other change to the
/// entry counts as a state change. This is conservative.
pub fn fallback_fingerprints(entry: &ComponentEntry) -> Fingerprints {
    let mut value = serde_json::to_value(entry).unwrap_or(serde_json::Value::Null);
    if let Some(members) = value.as_object_mut() {
        for omitted in ["description", "autoStart", "id", "inputs", "controlInputs", "bootstrap"] {
            members.remove(omitted);
        }
    }
    Fingerprints::fallback(FALLBACK_FINGERPRINT_VERSION, &value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_contracts::FingerprintChange;

    fn entry(yaml: &str) -> ComponentEntry {
        yaml_serde::from_str(yaml).unwrap()
    }

    #[test]
    fn description_auto_start_id_and_wiring_do_not_change_the_fallback() {
        let base = fallback_fingerprints(&entry(
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\n",
        ));
        assert_eq!(base.state, base.runtime);
        assert_eq!(base.version, FALLBACK_FINGERPRINT_VERSION);
        for same in [
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\ndescription: other\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\nautoStart: false\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\nid: 92178c18-6de1-4403-8db3-9c9940289011\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\ninputs: [s]\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\ncontrolInputs: [c]\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\nbootstrap: {provider: p}\n",
        ] {
            assert_eq!(fallback_fingerprints(&entry(same)), base, "{same}");
        }
    }

    #[test]
    fn every_other_change_is_a_state_change() {
        let base = fallback_fingerprints(&entry(
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\n",
        ));
        for changed in [
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 2}\n",
            "kind: drasi.continuous-model/other\nconfig: {a: 1}\n",
            "kind: drasi.continuous-model/time-merge\nconfig: {a: 1}\nstateStore: main\n",
        ] {
            assert_eq!(
                fallback_fingerprints(&entry(changed)).change_from(&base),
                FingerprintChange::State,
                "{changed}"
            );
        }
    }

    #[test]
    fn the_fallback_ignores_the_key_order_of_settings() {
        assert_eq!(
            fallback_fingerprints(&entry("kind: k\nconfig: {a: 1, b: {c: 2, d: 3}}\n")),
            fallback_fingerprints(&entry("kind: k\nconfig: {b: {d: 3, c: 2}, a: 1}\n"))
        );
    }
}
