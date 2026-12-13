// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The plans of 7.3, over every class of change and every answer of the
//! live object.

use super::*;
use crate::graph::{
    ComponentCreationError, ComponentDescriptor, ComponentRole, ConfigurationSchema,
    ConstructedComponent, ConstructionContext, FactoryDescriptor, ImplementationIdentity,
    ResourceId, UpdateBoundary,
};
use async_trait::async_trait;
use drasi_contracts::InstanceDeclaration;
use serde_json::json;

/// A factory that rebuilds its state (`reconstructs`) and binds its inputs
/// (`binds`) as told.
struct Probe {
    descriptor: FactoryDescriptor,
    reconstructs: bool,
    binds: bool,
}

impl Probe {
    fn new(reconstructs: bool, binds: bool) -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test/probe", "1")
                    .expect("identity"),
                role: ComponentRole::Transformer,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::new(),
            },
            reconstructs,
            binds,
        }
    }
}

#[async_trait]
impl ComponentFactory for Probe {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn declare(&self, _: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::undeclared())
    }
    fn supports_state_reconstruction(&self) -> bool {
        self.reconstructs
    }
    fn binds_inputs(&self) -> bool {
        self.binds
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        _: ConstructionContext,
    ) -> Result<ConstructedComponent, ComponentCreationError> {
        Err(ComponentCreationError::terminal(anyhow::anyhow!(
            "not built"
        )))
    }
}

fn specification(store: &str) -> ComponentSpecification {
    ComponentSpecification {
        descriptor: ComponentDescriptor::try_new(crate::test_fixtures::component_id(7), vec![])
            .expect("descriptor"),
        role: ComponentRole::Transformer,
        completion: None,
        implementation: ImplementationIdentity::try_new("test/probe", "1").expect("identity"),
        configuration_version: 1,
        configuration: BTreeMap::new(),
        dependencies: BTreeMap::from([(
            Arc::from("indexes"),
            vec![ResourceId::try_new(store).expect("resource")],
        )]),
    }
}

fn plan(mode: ComponentUpdateMode, data: ComponentUpdateData) -> ComponentUpdatePlan {
    ComponentUpdatePlan { mode, data }
}

#[test]
fn each_class_of_change_takes_its_plan_and_the_live_object_only_lowers_its_boundary() {
    use ComponentUpdateData::{Preserve, Rebootstrap, Reset};
    use ComponentUpdateMode::{InPlace, Recreate, Restart};
    let supported =
        |boundary, data| LiveAnswer::Assessed(Some(Assessment::supported(boundary, data)));
    let answers = [
        (
            "unavailable, nothing declared",
            LiveAnswer::Unavailable,
            vec![],
        ),
        (
            "unavailable, in place declared",
            LiveAnswer::Unavailable,
            vec![InPlace],
        ),
        (
            "unavailable, restart declared",
            LiveAnswer::Unavailable,
            vec![Restart],
        ),
        ("no opinion", LiveAnswer::Assessed(None), vec![InPlace]),
        (
            "unsupported",
            LiveAnswer::Assessed(Some(Assessment::Unsupported {
                reason: "no".into(),
            })),
            vec![InPlace],
        ),
        (
            "at a pause",
            supported(UpdateBoundary::Pause, Preserve),
            vec![],
        ),
        (
            "at a stop",
            supported(UpdateBoundary::Stop, Preserve),
            vec![],
        ),
        (
            "by replacement",
            supported(UpdateBoundary::Replace, Preserve),
            vec![],
        ),
        (
            "with a reset",
            supported(UpdateBoundary::Pause, Reset),
            vec![InPlace],
        ),
    ];
    // The plan of each class, by answer, in the order of `answers`.
    let table = [
        (
            FingerprintChange::None,
            [
                Recreate, InPlace, Restart, Recreate, Recreate, InPlace, Restart, Recreate,
                Recreate,
            ],
        ),
        (
            FingerprintChange::Runtime,
            [
                Recreate, Restart, Restart, Recreate, Recreate, Restart, Restart, Recreate,
                Recreate,
            ],
        ),
    ];
    for (change, modes) in table {
        for ((name, live, declared), mode) in answers.iter().zip(modes) {
            for rebuild in [Rebootstrap, Reset] {
                assert_eq!(
                    plan_for_change(change, rebuild, live, declared),
                    plan(mode, Preserve),
                    "{change:?}, {name}"
                );
            }
        }
    }
    // A state change rebuilds or resets whatever the live object says.
    for (name, live, declared) in &answers {
        for rebuild in [Rebootstrap, Reset] {
            assert_eq!(
                plan_for_change(FingerprintChange::State, rebuild, live, declared),
                plan(Recreate, rebuild),
                "state, {name}"
            );
        }
    }
}

#[test]
fn the_class_follows_the_fingerprints_and_the_graph_facts() {
    let base = Fingerprints::of(1, &json!({"q": 1}), &json!({"q": 1, "pool": 1}));
    let runtime = Fingerprints::of(1, &json!({"q": 1}), &json!({"q": 1, "pool": 2}));
    let state = Fingerprints::of(1, &json!({"q": 2}), &json!({"q": 2, "pool": 1}));
    let version = Fingerprints::of(2, &json!({"q": 1}), &json!({"q": 1, "pool": 1}));
    let main = specification("storage/main");
    let scratch = specification("storage/scratch");
    let input = InputBinding {
        input_port: crate::graph::PortId::try_new("in").expect("port"),
        output: crate::graph::OutputEndpoint {
            component: crate::test_fixtures::component_id(3),
            port: crate::graph::PortId::try_new("out").expect("port"),
        },
        stream: crate::graph::StreamId::try_new("s/out").expect("stream"),
    };
    let side = |specification, fingerprints, inputs| UpdateSide {
        specification,
        fingerprints,
        inputs,
    };
    let plain = Probe::new(false, false);
    for (name, proposed, expected) in [
        ("nothing", &base, FingerprintChange::None),
        ("a runtime setting", &runtime, FingerprintChange::Runtime),
        ("a state setting", &state, FingerprintChange::State),
        // A changed version cannot be compared.
        (
            "the fingerprint version",
            &version,
            FingerprintChange::State,
        ),
    ] {
        assert_eq!(
            change_class(&plain, side(&main, &base, &[]), side(&main, proposed, &[])),
            expected,
            "{name}"
        );
    }
    // A bound store is part of the state.
    assert_eq!(
        change_class(
            &plain,
            side(&main, &base, &[]),
            side(&scratch, &runtime, &[])
        ),
        FingerprintChange::State
    );
    // A changed input is a state change of a component that rebuilds its
    // state from its inputs, a runtime one of a component that binds them,
    // and none of any other.
    let inputs = std::slice::from_ref(&input);
    for (factory, expected) in [
        (Probe::new(true, false), FingerprintChange::State),
        (Probe::new(false, true), FingerprintChange::Runtime),
        (plain, FingerprintChange::None),
    ] {
        assert_eq!(
            change_class(
                &factory,
                side(&main, &base, &[]),
                side(&main, &base, inputs)
            ),
            expected
        );
    }
}

#[test]
fn a_state_change_rebootstraps_only_a_reconstructing_factory_with_a_starting_state() {
    let proposed = specification("storage/main");
    for (reconstructs, starting, expected) in [
        (true, true, ComponentUpdateData::Rebootstrap),
        (true, false, ComponentUpdateData::Reset),
        (false, true, ComponentUpdateData::Reset),
        (false, false, ComponentUpdateData::Reset),
    ] {
        assert_eq!(
            state_rebuild(&Probe::new(reconstructs, false), &proposed, starting),
            expected,
            "{reconstructs} {starting}"
        );
    }
}
