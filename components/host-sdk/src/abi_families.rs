// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plugin ABI families this host loads, with their versions and
//! compatibility rules. Registry resolution, OCI validation and lockfiles
//! compare families from [`host_families`] instead of importing a family's
//! SDK, so a family is supported exactly when its loader contributes an entry.

/// Declared ABI family of native ComputationGraph plugins.
pub const COMPUTATION_ABI_FAMILY: &str = "computation";

/// One plugin ABI family: its name, the host's ABI version and the rule that
/// accepts a plugin's declared version.
#[derive(Clone, Copy)]
pub struct AbiFamily {
    pub name: &'static str,
    pub abi_version: &'static str,
    pub accepts: fn(&str) -> bool,
}

impl std::fmt::Debug for AbiFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AbiFamily")
            .field("name", &self.name)
            .field("abi_version", &self.abi_version)
            .finish()
    }
}

impl AbiFamily {
    /// The native ComputationGraph family, always supported.
    pub fn computation() -> Self {
        Self {
            name: COMPUTATION_ABI_FAMILY,
            abi_version: drasi_computation_plugin_abi::ABI_VERSION,
            accepts: drasi_computation_plugin_abi::accepts_abi_version,
        }
    }
}

/// Every family this host loads: the computation family and the descriptor
/// loader's family.
pub fn host_families() -> Vec<AbiFamily> {
    vec![
        AbiFamily::computation(),
        crate::loader::ordinary_abi_family(),
    ]
}

/// The family named `name` among `families`.
pub fn find<'a>(families: &'a [AbiFamily], name: &str) -> Option<&'a AbiFamily> {
    families.iter().find(|family| family.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_computation_family_is_always_present() {
        let families = host_families();
        let computation = find(&families, COMPUTATION_ABI_FAMILY).expect("computation family");
        assert_eq!(computation.abi_version, "0.1.0");
        assert!((computation.accepts)("0.1.3"));
        assert!(!(computation.accepts)("0.2.0"));
        assert!(find(&families, "unknown").is_none());
    }
}
