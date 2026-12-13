// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Table-driven checks of a factory's kind lists, declarations and
//! fingerprints, as the SDK checks them when the plugin loads and declares.

use drasi_contracts::{
    Capability, Claim, ComponentId, ConfigurationRefusal, FingerprintChange, Fingerprints,
    InstanceDeclaration,
};
use serde_json::Value;

use crate::{
    wire::{DeclareRequest, DeclareResponse},
    Factory, FactoryMetadata,
};

/// Declares instances of one factory through [`crate::checked_declaration`]:
/// each declaration is checked against the descriptor and the kind's four
/// lists, and carries the fingerprints of the kind's version.
pub struct KindDeclarations<'a> {
    factory: &'a dyn Factory,
    metadata: FactoryMetadata,
    id: ComponentId,
}

impl<'a> KindDeclarations<'a> {
    /// Checks the kind's lists as the plugin's load does: every claim at a
    /// site of the kind, the lists disjoint.
    pub fn new(factory: &'a dyn Factory) -> Self {
        let metadata = factory.metadata();
        metadata
            .kind_capabilities
            .validate(&metadata.kind_sites())
            .unwrap_or_else(|defect| {
                panic!(
                    "kind {} publishes invalid lists: {defect}",
                    metadata.implementation.name
                )
            });
        Self {
            factory,
            metadata,
            id: ComponentId::try_new("6e1d2a0c-3b1f-4d6e-9a51-0f4b8c2d7e10").expect("component id"),
        }
    }

    /// The kind's metadata.
    pub fn metadata(&self) -> &FactoryMetadata {
        &self.metadata
    }

    /// A declaration request for `configuration`, with each slot in `bound`
    /// bound to resources that provide `persistence` (`true`) or nothing
    /// (`false`), and the values at the JSON pointers `unresolved` taken as
    /// secret placeholders.
    pub fn request(
        &self,
        configuration: Value,
        bound: &[(&str, bool)],
        unresolved: &[&str],
    ) -> DeclareRequest {
        DeclareRequest {
            request: super::create_request(self.factory, &self.id, configuration),
            descriptor: self
                .metadata
                .descriptor(self.id.clone())
                .expect("descriptor"),
            bound: bound
                .iter()
                .map(|(slot, persistent)| {
                    (
                        (*slot).to_owned(),
                        persistent
                            .then(|| Claim::component(Capability::Persistence))
                            .into_iter()
                            .collect(),
                    )
                })
                .collect(),
            unresolved: unresolved.iter().map(|place| (*place).to_owned()).collect(),
        }
    }

    /// The answer to `request`, checked as the SDK checks every declaration.
    ///
    /// # Errors
    ///
    /// Returns the plugin's defect: a declaration inconsistent with the
    /// descriptor, outside the kind's lists, or of another fingerprint
    /// version.
    pub fn answer(&self, request: &DeclareRequest) -> anyhow::Result<DeclareResponse> {
        crate::checked_declaration(self.factory, &self.metadata, request)
    }

    /// The declaration of `request`; panics on a refusal or a defect.
    pub fn declared(&self, request: &DeclareRequest) -> InstanceDeclaration {
        match self.answer(request) {
            Ok(DeclareResponse::Declared(declaration)) => declaration,
            Ok(DeclareResponse::Refused(refusal)) => {
                panic!("{:?} is refused: {refusal}", request.request.configuration)
            }
            Err(defect) => panic!("{defect:#}"),
        }
    }

    /// The declaration of `configuration` with `bound` slots.
    pub fn declare(&self, configuration: Value, bound: &[(&str, bool)]) -> InstanceDeclaration {
        self.declared(&self.request(configuration, bound, &[]))
    }

    /// The refusal of `configuration` with `bound` slots; panics when it is
    /// declared or the plugin is defective.
    pub fn refusal(&self, configuration: Value, bound: &[(&str, bool)]) -> ConfigurationRefusal {
        match self.answer(&self.request(configuration.clone(), bound, &[])) {
            Ok(DeclareResponse::Refused(refusal)) => refusal,
            Ok(DeclareResponse::Declared(_)) => panic!("{configuration:?} is declared"),
            Err(defect) => panic!("{defect:#}"),
        }
    }

    /// The fingerprints of `configuration` with `bound` slots and the values
    /// at `unresolved` taken as secret placeholders.
    pub fn fingerprints(
        &self,
        configuration: Value,
        bound: &[(&str, bool)],
        unresolved: &[&str],
    ) -> Fingerprints {
        self.declared(&self.request(configuration, bound, unresolved))
            .fingerprints
            .expect("a checked declaration carries fingerprints")
    }

    /// What changing `base` to `changed` changes, by the fingerprints.
    pub fn change(&self, base: Value, changed: Value, bound: &[(&str, bool)]) -> FingerprintChange {
        self.fingerprints(changed, bound, &[])
            .change_from(&self.fingerprints(base, bound, &[]))
    }
}

/// An instance's provided and required claims, each as a set.
pub fn claim_sets(
    declaration: &InstanceDeclaration,
) -> (
    std::collections::BTreeSet<Claim>,
    std::collections::BTreeSet<Claim>,
) {
    let claims = declaration.claims();
    (
        claims.provides.into_iter().collect(),
        claims.requires.into_iter().collect(),
    )
}

/// Checks that a stateful continuous model ([`crate::continuous_model::declare`]),
/// configured as `base` plus the shared options of each case, declares
/// exactly the claims of its storage profile: in memory (`volatile`) a
/// volatile output identity; otherwise `persistence`, a durable identity
/// with `replay`, `atomicCommit` under atomic publication, and requirements
/// of `persistence` of `processing`, `restartableOutput` of its input and
/// `stableComponentIds`; always `startingState` on `out`. Every declaration
/// is within the kind's lists.
pub fn assert_stateful_continuous_model_claims(declarations: &KindDeclarations<'_>, base: &Value) {
    use drasi_contracts::{IdentityGrade, PortId};
    let out = PortId::output;
    let starting = Claim::output(Capability::StartingState, out());
    let with = |options: Value| {
        let mut configuration = base.clone();
        if let (Some(target), Some(options)) = (configuration.as_object_mut(), options.as_object())
        {
            target.extend(options.clone());
        }
        configuration
    };
    let persistent = |atomic: bool| {
        let mut provides = vec![
            starting.clone(),
            Claim::component(Capability::Persistence),
            Claim::output(Capability::OutputIdentity(IdentityGrade::Durable), out()),
            Claim::output(Capability::Replay, out()),
        ];
        if atomic {
            provides.push(Claim::output(Capability::AtomicCommit, out()));
        }
        (
            provides,
            vec![
                Claim::slot(Capability::Persistence, "processing"),
                Claim::input(Capability::RestartableOutput, PortId::input()),
                Claim::component(Capability::StableComponentIds),
            ],
        )
    };
    let cases: Vec<(Value, &[(&str, bool)], (Vec<Claim>, Vec<Claim>))> = vec![
        (
            serde_json::json!({"volatile": false, "publication": "atomic"}),
            &[("processing", true)],
            persistent(true),
        ),
        (
            serde_json::json!({"volatile": false, "publication": "nonAtomic"}),
            &[("processing", true)],
            persistent(false),
        ),
        // At configuration time the bound resources' claims are not known
        // yet; the derived `volatile` setting decides.
        (
            serde_json::json!({"volatile": false}),
            &[("processing", false)],
            persistent(true),
        ),
        (
            serde_json::json!({"volatile": true}),
            &[("processing", false)],
            (
                vec![
                    starting.clone(),
                    Claim::output(Capability::OutputIdentity(IdentityGrade::Volatile), out()),
                ],
                Vec::new(),
            ),
        ),
        // A volatile profile publishes non-atomically never.
        (
            serde_json::json!({"volatile": true, "publication": "nonAtomic"}),
            &[("processing", false)],
            (
                vec![
                    starting.clone(),
                    Claim::output(Capability::OutputIdentity(IdentityGrade::Volatile), out()),
                ],
                Vec::new(),
            ),
        ),
        (
            serde_json::json!({}),
            &[],
            (vec![starting.clone()], Vec::new()),
        ),
    ];
    for (options, bound, (provides, requires)) in cases {
        let configuration = with(options);
        let declared = declarations.declare(configuration.clone(), bound);
        assert_eq!(
            claim_sets(&declared),
            (
                provides.into_iter().collect(),
                requires.into_iter().collect()
            ),
            "{configuration} bound {bound:?}"
        );
    }
}

/// Checks the change classes of a stateful continuous model's shared options,
/// configured as `base`: `recovery` and `resetConfiguration` are `runtime`;
/// `outboxCapacity` is `live` when the continuous model applies it in place,
/// otherwise `runtime`; the settings DrasiLib derives (`bootstrap`,
/// `volatile`, `publication`) enter neither fingerprint. Equal
/// configurations have equal fingerprints.
pub fn assert_stateful_continuous_model_marks(
    declarations: &KindDeclarations<'_>,
    base: &Value,
    live_retention: bool,
) {
    let with = |options: Value| {
        let mut configuration = base.clone();
        if let (Some(target), Some(options)) = (configuration.as_object_mut(), options.as_object())
        {
            target.extend(options.clone());
        }
        configuration
    };
    let bound: &[(&str, bool)] = &[("processing", true)];
    let start = serde_json::json!({"bootstrap": true, "volatile": false});
    let start = with(start);
    assert_eq!(
        declarations.fingerprints(start.clone(), bound, &[]),
        declarations.fingerprints(start.clone(), bound, &[]),
        "equal configurations"
    );
    let changed = |options: Value| {
        let mut configuration = start.clone();
        if let (Some(target), Some(options)) = (configuration.as_object_mut(), options.as_object())
        {
            target.extend(options.clone());
        }
        declarations.change(start.clone(), configuration, bound)
    };
    for (options, expected) in [
        (
            serde_json::json!({"recovery": "autoReset"}),
            FingerprintChange::Runtime,
        ),
        (
            serde_json::json!({"resetConfiguration": true}),
            FingerprintChange::Runtime,
        ),
        (
            serde_json::json!({"outboxCapacity": 7}),
            if live_retention {
                FingerprintChange::None
            } else {
                FingerprintChange::Runtime
            },
        ),
        (
            serde_json::json!({"publication": "nonAtomic"}),
            FingerprintChange::None,
        ),
        (
            serde_json::json!({"bootstrap": false}),
            FingerprintChange::None,
        ),
    ] {
        assert_eq!(changed(options.clone()), expected, "{options}");
    }
}

/// The fingerprints a Host computes for a bootstrap provider of `factory`
/// configured as `configuration`, from its schema's change marks, with the
/// values at the JSON pointers `unresolved` taken as secret placeholders.
pub fn bootstrap_fingerprints(
    factory: &dyn crate::BootstrapFactory,
    configuration: &Value,
    unresolved: &[&str],
) -> Fingerprints {
    let metadata = factory.metadata();
    crate::config::fingerprints(
        &metadata.configuration,
        metadata.fingerprint_version,
        configuration,
        &unresolved
            .iter()
            .map(|place| (*place).to_owned())
            .collect::<Vec<_>>(),
    )
}

/// Checks, for a bootstrap provider of `factory` configured as `base`, that
/// setting each JSON pointer of `cases` to its value changes the
/// fingerprints by the expected class, and that equal configurations have
/// equal fingerprints.
pub fn assert_bootstrap_changes(
    factory: &dyn crate::BootstrapFactory,
    base: &Value,
    cases: &[(&str, Value, FingerprintChange)],
) {
    let fingerprints = |configuration: &Value| bootstrap_fingerprints(factory, configuration, &[]);
    assert_eq!(
        fingerprints(base),
        fingerprints(base),
        "equal configurations"
    );
    for (pointer, value, expected) in cases {
        let mut changed = base.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("a JSON pointer");
        changed
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .unwrap_or_else(|| panic!("{parent} is not an object of {base}"))
            .insert(key.to_owned(), value.clone());
        assert_eq!(
            fingerprints(&changed).change_from(&fingerprints(base)),
            *expected,
            "{pointer}"
        );
    }
}
