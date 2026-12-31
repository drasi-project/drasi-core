// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

fn out() -> PortId {
    PortId::try_new("out").unwrap()
}

fn input_port() -> PortId {
    PortId::try_new("in").unwrap()
}

#[test]
fn dependencies_compare_required_and_provided_persistence() {
    let subscriber =
        InstanceClaims::new().requiring(Claim::slot(Capability::Persistence, "indexes"));
    let persistent = [Claim::component(Capability::Persistence)];
    assert_eq!(
        check_dependency(&subscriber, "indexes", &persistent),
        Ok(())
    );
    assert_eq!(
        check_dependency(&subscriber, "indexes", &[]),
        Err(Incompatibility::Resource {
            slot: "indexes".into(),
            required: Capability::Persistence,
        })
    );
    assert!(check_dependency(
        &subscriber,
        "indexes",
        &[Claim::component(Capability::Secrets)]
    )
    .is_err());
    assert_eq!(check_dependency(&subscriber, "other", &[]), Ok(()));
    assert_eq!(
        check_dependency(&InstanceClaims::new(), "indexes", &[]),
        Ok(())
    );
    assert_eq!(
        Incompatibility::Resource {
            slot: "delivery".into(),
            required: Capability::Persistence,
        }
        .to_string(),
        "slot 'delivery' requires `persistence` of its bound resource, which does not provide it [M1.h]"
    );
}

/// A component requires a storage service of the store bound to a slot,
/// and a store that provides only the other is refused.
#[test]
fn dependencies_compare_required_and_provided_storage_services() {
    use drasi_core_types::interface::StorageDurability;
    let query = InstanceClaims::new().requiring(Claim::slot(Capability::IndexedState, "store"));
    let source = InstanceClaims::new().requiring(Claim::slot(Capability::KeyValueState, "store"));
    // Every state store provides both, persistent or not.
    for durability in [
        StorageDurability::VOLATILE,
        StorageDurability::LOCAL_PROCESS_RESTART,
    ] {
        let store = crate::state_store_claims(durability);
        assert_eq!(check_dependency(&query, "store", &store), Ok(()));
        assert_eq!(check_dependency(&source, "store", &store), Ok(()));
    }
    // A store of key-value state alone serves the source, not the query.
    let key_value = [
        Claim::component(Capability::Persistence),
        Claim::component(Capability::KeyValueState),
    ];
    assert_eq!(check_dependency(&source, "store", &key_value), Ok(()));
    let refused = check_dependency(&query, "store", &key_value).unwrap_err();
    assert_eq!(
        refused,
        Incompatibility::Resource {
            slot: "store".into(),
            required: Capability::IndexedState,
        }
    );
    assert_eq!(
        refused.to_string(),
        "slot 'store' requires `indexedState` of its bound resource, which does not provide it [M1.h]"
    );
    // Persistence is not a storage service.
    assert!(check_dependency(
        &source,
        "store",
        &[Claim::component(Capability::Persistence)]
    )
    .is_err());
}

fn descriptor() -> ComponentDescriptor {
    use crate::{PipeRequirements, PortDescriptor};
    let schema = crate::GraphChangeCodec::schema().descriptor().clone();
    ComponentDescriptor::try_new(
        crate::ComponentId::try_new("00000000-0000-4000-8000-000000000001").unwrap(),
        vec![
            PortDescriptor::new(
                input_port(),
                PortDirection::Input,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::new(
                out(),
                PortDirection::Output,
                schema,
                PipeRequirements::default(),
            ),
        ],
    )
    .unwrap()
}

#[test]
fn declarations_round_trip_and_validate_against_ports() {
    let descriptor = descriptor();
    let declaration = InstanceDeclaration::new(ComponentDescription::undeclared())
        .providing(Claim::component(Capability::Persistence))
        .providing_on_outputs(&descriptor, DURABLE)
        .providing_on_outputs(&descriptor, Capability::Replay)
        .requiring_on_inputs(&descriptor, VOLATILE)
        .with_fingerprints(crate::Fingerprints::fallback(
            1,
            &serde_json::json!({"a": 1}),
        ));
    declaration.validate(&descriptor).unwrap();
    let decoded: InstanceDeclaration =
        serde_json::from_value(serde_json::to_value(&declaration).unwrap()).unwrap();
    assert_eq!(decoded, declaration);
    assert_eq!(
        serde_json::to_value(InstanceDeclaration::undeclared()).unwrap(),
        serde_json::json!({"relations": {"onPermanentFailure": "stall"}})
    );
    let inconsistent = [
        (
            InstanceDeclaration::undeclared().providing_on_outputs(&descriptor, DURABLE),
            DescriptionError::DurableIdentityWithoutPersistence { port: out() },
        ),
        (
            InstanceDeclaration::undeclared()
                .providing_on_outputs(&descriptor, VOLATILE)
                .providing_on_outputs(&descriptor, Capability::Replay),
            DescriptionError::ReplayWithoutDurableIdentity { port: out() },
        ),
        (
            InstanceDeclaration::new(
                ComponentDescription::undeclared().with_outputs(&descriptor, OutputRelation::RELAY),
            )
            .providing_on_outputs(&descriptor, VOLATILE),
            DescriptionError::RelayWithIdentity { port: out() },
        ),
    ];
    for (declaration, error) in inconsistent {
        assert_eq!(declaration.validate(&descriptor), Err(error));
    }
    assert!(matches!(
        InstanceDeclaration::undeclared()
            .providing(Claim::output(VOLATILE, PortId::try_new("missing").unwrap()))
            .validate(&descriptor),
        Err(DescriptionError::Claim(defect))
            if matches!(*defect, crate::CapabilityDefect::UnknownSite { .. })
    ));
    assert!(matches!(
        InstanceDeclaration::undeclared()
            .providing(Claim::input(VOLATILE, input_port()))
            .validate(&descriptor),
        Err(DescriptionError::Claim(defect))
            if matches!(*defect, crate::CapabilityDefect::Misplaced { .. })
    ));
    assert_eq!(
        ComponentDescription::undeclared().output(&out()),
        OutputRelation::ORIGIN
    );
    assert!(matches!(
        ComponentDescription::undeclared()
            .with_port(
                input_port(),
                PortDescription::Output(OutputRelation::ORIGIN)
            )
            .validate(&descriptor),
        Err(DescriptionError::WrongDirectionOrKind { .. })
    ));
}

/// A relayed starting state names a data output and a data input of the
/// descriptor, and round-trips.
#[test]
fn a_relayed_starting_state_names_an_output_and_an_input() {
    let descriptor = descriptor();
    let relayed =
        ComponentDescription::undeclared().with_relayed_starting_state(out(), input_port());
    relayed.validate(&descriptor).unwrap();
    assert_eq!(relayed.starting_state_relay(&out()), Some(&input_port()));
    assert_eq!(relayed.starting_state_relay(&input_port()), None);
    let decoded: ComponentDescription =
        serde_json::from_value(serde_json::to_value(&relayed).unwrap()).unwrap();
    assert_eq!(decoded, relayed);
    for (output, input, error) in [
        (
            input_port(),
            out(),
            DescriptionError::WrongDirectionOrKind { port: input_port() },
        ),
        (
            out(),
            PortId::try_new("missing").unwrap(),
            DescriptionError::UnknownPort {
                port: PortId::try_new("missing").unwrap(),
            },
        ),
    ] {
        assert_eq!(
            ComponentDescription::undeclared()
                .with_relayed_starting_state(output, input)
                .validate(&descriptor),
            Err(error)
        );
    }
}

#[test]
fn origin_outputs_stay_within_their_lists() {
    let descriptor = descriptor();
    let sites = crate::KindSites::of(&descriptor);
    let lists = crate::KindCapabilities::origin_outputs();
    lists.validate(&sites).unwrap();
    for persistent in [true, false] {
        let declaration = InstanceDeclaration::origin_outputs(&descriptor, persistent);
        declaration.validate(&descriptor).unwrap();
        lists.admits(&declaration.claims(), &sites).unwrap();
        let claims = declaration.claims();
        assert_eq!(
            claims.output_identity(&out()),
            Some(if persistent {
                IdentityGrade::Durable
            } else {
                IdentityGrade::Volatile
            })
        );
        assert_eq!(
            claims.provides(Capability::Persistence, &Site::Component),
            persistent
        );
    }
}
