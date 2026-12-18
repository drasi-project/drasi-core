// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{PipeRequirements, PortDescriptor};
use serde_json::json;

fn port(name: &str) -> PortId {
    PortId::try_new(name).unwrap()
}

fn descriptor() -> ComponentDescriptor {
    let schema = crate::GraphChangeCodec::schema().descriptor().clone();
    ComponentDescriptor::try_new(
        crate::ComponentId::try_new("00000000-0000-4000-8000-000000000001").unwrap(),
        vec![
            PortDescriptor::new(
                port("in"),
                PortDirection::Input,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::new(
                port("out"),
                PortDirection::Output,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::new(
                port("side"),
                PortDirection::Output,
                schema,
                PipeRequirements::default(),
            ),
        ],
    )
    .unwrap()
}

fn sites() -> KindSites {
    KindSites::of(&descriptor()).with_slots(["delivery", "state"])
}

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

#[test]
fn the_default_set_is_closed_and_each_capability_has_one_dimension() {
    use Capability::*;
    let expected = [
        (
            RestartableOutput,
            Dimension::Connection,
            "restartableOutput",
        ),
        (VOLATILE, Dimension::Connection, "outputIdentity(volatile)"),
        (DURABLE, Dimension::Connection, "outputIdentity(durable)"),
        (Replay, Dimension::Connection, "replay"),
        (StartingState, Dimension::Connection, "startingState"),
        (AtomicCommit, Dimension::Connection, "atomicCommit"),
        (
            ExactlyOnceDelivery,
            Dimension::Connection,
            "exactlyOnceDelivery",
        ),
        (FifoPerStream, Dimension::Connection, "fifoPerStream"),
        (RankedEventOrder, Dimension::Connection, "rankedEventOrder"),
        (Backpressure, Dimension::Connection, "backpressure"),
        (
            ExplicitAcknowledgement,
            Dimension::Connection,
            "explicitAcknowledgement",
        ),
        (Transactions, Dimension::Connection, "transactions"),
        (RetainedHistory, Dimension::Connection, "retainedHistory"),
        (Persistence, Dimension::Binding, "persistence"),
        (IndexedState, Dimension::Binding, "indexedState"),
        (KeyValueState, Dimension::Binding, "keyValueState"),
        (StableComponentIds, Dimension::Scope, "stableComponentIds"),
        (
            ConfigurationPersistence,
            Dimension::Scope,
            "configurationPersistence",
        ),
        (Reconstructible, Dimension::Scope, "reconstructible"),
        (Secrets, Dimension::Scope, "secrets"),
        (Identity, Dimension::Scope, "identity"),
        (TemporaryStorage, Dimension::Scope, "temporaryStorage"),
        (
            ChildInstanceIsolation,
            Dimension::Scope,
            "childInstanceIsolation",
        ),
    ];
    assert_eq!(Capability::ALL.len(), expected.len());
    for ((capability, dimension, name), listed) in expected.into_iter().zip(Capability::ALL) {
        assert_eq!(capability, listed);
        assert_eq!(capability.dimension(), dimension, "{capability}");
        assert_eq!(capability.to_string(), name);
    }
    // Asked of the resource bound to a slot: one persistence, with no
    // failure-mode grades, and the two storage services of a state store.
    assert_eq!(
        Capability::ALL
            .into_iter()
            .filter(|capability| capability.dimension() == Dimension::Binding)
            .collect::<Vec<_>>(),
        [Persistence, IndexedState, KeyValueState]
    );
}

#[test]
fn capabilities_and_claims_round_trip_in_camel_case() {
    let cases = [
        (Capability::Persistence, json!("persistence")),
        (DURABLE, json!({"outputIdentity": "durable"})),
        (VOLATILE, json!({"outputIdentity": "volatile"})),
        (Capability::StableComponentIds, json!("stableComponentIds")),
        (Capability::IndexedState, json!("indexedState")),
        (Capability::KeyValueState, json!("keyValueState")),
    ];
    for (capability, value) in cases {
        assert_eq!(serde_json::to_value(capability).unwrap(), value);
        assert_eq!(
            serde_json::from_value::<Capability>(value).unwrap(),
            capability
        );
    }
    for capability in Capability::ALL {
        let value = serde_json::to_value(capability).unwrap();
        assert_eq!(
            serde_json::from_value::<Capability>(value).unwrap(),
            capability
        );
    }
    let claims = [
        (
            Claim::component(Capability::Secrets),
            json!({"capability": "secrets", "site": "component"}),
        ),
        (
            Claim::output(DURABLE, port("out")),
            json!({"capability": {"outputIdentity": "durable"}, "site": {"output": "out"}}),
        ),
        (
            Claim::input(Capability::ExactlyOnceDelivery, port("in")),
            json!({"capability": "exactlyOnceDelivery", "site": {"input": "in"}}),
        ),
        (
            Claim::any_output(Capability::Replay),
            json!({"capability": "replay", "site": "anyOutput"}),
        ),
        (
            Claim::any_input(VOLATILE),
            json!({"capability": {"outputIdentity": "volatile"}, "site": "anyInput"}),
        ),
        (
            Claim::slot(Capability::Persistence, "delivery"),
            json!({"capability": "persistence", "site": {"slot": "delivery"}}),
        ),
    ];
    for (claim, value) in claims {
        assert_eq!(serde_json::to_value(&claim).unwrap(), value);
        assert_eq!(serde_json::from_value::<Claim>(value).unwrap(), claim);
    }
    assert!(serde_json::from_value::<Capability>(json!("powerLoss")).is_err());
    assert!(serde_json::from_value::<Claim>(
        json!({"capability": "secrets", "site": "component", "extra": 1})
    )
    .is_err());
    let lists = KindCapabilities::new()
        .with_provides(Claim::any_output(VOLATILE))
        .with_may_provide(Claim::any_output(DURABLE))
        .with_may_require(Claim::component(Capability::Secrets));
    let value = serde_json::to_value(&lists).unwrap();
    assert_eq!(
        value,
        json!({
            "provides": [{"capability": {"outputIdentity": "volatile"}, "site": "anyOutput"}],
            "mayProvide": [{"capability": {"outputIdentity": "durable"}, "site": "anyOutput"}],
            "mayRequire": [{"capability": "secrets", "site": "component"}]
        })
    );
    assert_eq!(
        serde_json::from_value::<KindCapabilities>(value).unwrap(),
        lists
    );
    assert_eq!(
        serde_json::to_value(KindCapabilities::new()).unwrap(),
        json!({})
    );
}

#[test]
fn grades_are_ordered_and_a_higher_grade_satisfies_a_lower_one() {
    assert!(IdentityGrade::Durable > IdentityGrade::Volatile);
    let cases = [
        (DURABLE, VOLATILE, true),
        (DURABLE, DURABLE, true),
        (VOLATILE, VOLATILE, true),
        (VOLATILE, DURABLE, false),
        (Capability::Replay, Capability::Replay, true),
        (Capability::Replay, Capability::Persistence, false),
        (DURABLE, Capability::RestartableOutput, false),
    ];
    for (provided, required, satisfies) in cases {
        assert_eq!(
            provided.satisfies(required),
            satisfies,
            "{provided} satisfies {required}"
        );
    }
    assert!(VOLATILE.same_kind(DURABLE));
    assert!(!VOLATILE.same_kind(Capability::Replay));
}

#[test]
fn sites_cover_themselves_and_every_port_of_their_direction() {
    let out = Site::Output(port("out"));
    let input = Site::Input(port("in"));
    let cases = [
        (Site::AnyOutput, out.clone(), true),
        (Site::AnyInput, input.clone(), true),
        (Site::AnyOutput, input.clone(), false),
        (out.clone(), Site::AnyOutput, false),
        (out.clone(), out.clone(), true),
        (out.clone(), Site::Output(port("side")), false),
        (Site::Component, Site::Slot("state".into()), false),
    ];
    for (site, other, covers) in cases {
        assert_eq!(site.covers(&other), covers, "{site} covers {other}");
    }
}

#[test]
fn the_laws_add_what_a_claim_implies() {
    let out = Site::Output(port("out"));
    let closed = provided_closure(&[Claim::new(DURABLE, out.clone())]);
    assert_eq!(
        closed,
        vec![
            Claim::new(Capability::RestartableOutput, out.clone()),
            Claim::new(VOLATILE, out.clone()),
            Claim::new(DURABLE, out.clone()),
        ]
    );
    // A volatile identity implies nothing.
    assert_eq!(
        provided_closure(&[Claim::new(VOLATILE, out.clone())]),
        vec![Claim::new(VOLATILE, out)]
    );
    let store = InstanceClaims::new()
        .providing(Claim::component(Capability::ConfigurationPersistence))
        .with_laws();
    assert!(store.provides(Capability::StableComponentIds, &Site::Component));
    assert!(store.requires(Capability::Reconstructible, &Site::Component));
    let memory = InstanceClaims::new().with_laws();
    assert!(!memory.provides(Capability::StableComponentIds, &Site::Component));
    assert!(memory.requires.is_empty());
    // Applying the laws twice changes nothing.
    assert_eq!(store.with_laws(), store);
}

#[test]
fn persistent_data_needs_stable_component_ids() {
    let persistent = InstanceClaims::new()
        .providing(Claim::component(Capability::Persistence))
        .with_laws();
    assert!(persistent.requires(Capability::StableComponentIds, &Site::Component));
    // Data kept on a volatile store is lost at a restart: no stable ID is
    // needed to find it again.
    let volatile = InstanceClaims::new()
        .providing(Claim::output(VOLATILE, port("out")))
        .with_laws();
    assert!(!volatile.requires(Capability::StableComponentIds, &Site::Component));
    // The kind lists follow: a kind that may provide `persistence` may
    // require stable IDs, and one that always does always requires them.
    let may = KindCapabilities::new()
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_laws();
    assert!(may
        .may_require
        .contains(&Claim::component(Capability::StableComponentIds)));
    let always = KindCapabilities::new()
        .with_provides(Claim::component(Capability::Persistence))
        .with_laws();
    assert!(always
        .requires
        .contains(&Claim::component(Capability::StableComponentIds)));
}

#[test]
fn claims_answer_what_an_instance_provides_and_requires() {
    let claims = InstanceClaims::new()
        .providing(Claim::output(DURABLE, port("out")))
        .providing(Claim::any_output(Capability::Replay))
        .requiring(Claim::input(Capability::ExactlyOnceDelivery, port("in")))
        .requiring(Claim::slot(Capability::Persistence, "state"));
    let out = Site::Output(port("out"));
    assert!(claims.provides(DURABLE, &out));
    assert!(claims.provides(VOLATILE, &out));
    assert!(claims.provides(Capability::RestartableOutput, &out));
    assert!(claims.provides(Capability::Replay, &Site::Output(port("side"))));
    assert!(!claims.provides(DURABLE, &Site::Output(port("side"))));
    assert_eq!(
        claims.output_identity(&port("out")),
        Some(IdentityGrade::Durable)
    );
    assert_eq!(claims.output_identity(&port("side")), None);
    assert_eq!(
        claims.input_guarantee(&port("in")),
        Some(DeliveryGuarantee::ExactlyOnce)
    );
    assert!(claims.has_keyed_inputs());
    assert!(claims.requires(Capability::Persistence, &Site::Slot("state".into())));
    let at_least_once = InstanceClaims::new().requiring(Claim::any_input(VOLATILE));
    assert_eq!(
        at_least_once.input_guarantee(&port("in")),
        Some(DeliveryGuarantee::AtLeastOnce)
    );
    let unkeyed = InstanceClaims::new().requiring(Claim::slot(Capability::Persistence, "state"));
    assert_eq!(unkeyed.input_guarantee(&port("in")), None);
    assert!(!unkeyed.has_keyed_inputs());
    assert!(InstanceClaims::new().is_empty());
}

#[test]
fn a_connection_provides_by_the_connection_law() {
    use PipeCapability::*;
    let plain = PipeCapabilities::try_new([FifoPerStream, Backpressure], None).unwrap();
    let replaying = PipeCapabilities::try_new(
        [
            DurableAcceptance,
            ExplicitAcknowledgement,
            Replay,
            Backpressure,
        ],
        None,
    )
    .unwrap();
    // A durable channel that drops its oldest entries is lossy: it provides
    // neither `persistence` nor `replay`.
    let lossy =
        PipeCapabilities::try_new([DurableAcceptance, ExplicitAcknowledgement, Replay], None)
            .unwrap();
    let durable = InstanceClaims::new().providing(Claim::output(DURABLE, port("out")));
    let durable_replay = durable
        .clone()
        .providing(Claim::output(Capability::Replay, port("out")));
    let volatile = InstanceClaims::new().providing(Claim::output(VOLATILE, port("out")));
    let cases = [
        (&durable, &plain, false, false),
        (&durable, &replaying, true, true),
        (&durable, &lossy, false, false),
        // The producer replays, but the pipe may drop an entry it accepted.
        (&durable_replay, &lossy, false, false),
        (&durable_replay, &plain, true, false),
        (&volatile, &replaying, false, true),
    ];
    for (producer, pipe, exactly_once, persistence) in cases {
        let provided = connection_provides(producer, &port("out"), pipe);
        assert_eq!(
            provided.contains(&Capability::ExactlyOnceDelivery),
            exactly_once
        );
        assert_eq!(provided.contains(&Capability::Persistence), persistence);
        assert_eq!(provided.contains(&Capability::Replay), persistence);
    }
    assert!(
        connection_provides(&durable, &port("out"), &plain).contains(&Capability::FifoPerStream)
    );
    // The transport vocabulary maps onto the set.
    assert_eq!(
        Capability::of_pipe(DurableAcceptance),
        Capability::Persistence
    );
    assert_eq!(
        Capability::of_pipe(ExactlyOnce),
        Capability::ExactlyOnceDelivery
    );
    assert_eq!(Capability::of_pipe(Replay), Capability::Replay);
}

#[test]
fn a_store_provides_persistence_only_when_it_guarantees_a_restart() {
    use drasi_core_types::interface::{FailureSurvival, StorageDurability};
    let persistence = vec![Claim::component(Capability::Persistence)];
    for (durability, expected) in [
        (StorageDurability::LOCAL_PROCESS_RESTART, persistence),
        (StorageDurability::VOLATILE, Vec::new()),
        (StorageDurability::UNKNOWN, Vec::new()),
        (
            StorageDurability {
                process_restart: FailureSurvival::NotGuaranteed,
            },
            Vec::new(),
        ),
    ] {
        assert_eq!(storage_claims(durability), expected, "{durability:?}");
        // A state store provides its two storage services whatever its
        // durability.
        let mut store = expected.clone();
        store.extend(state_services());
        assert_eq!(state_store_claims(durability), store, "{durability:?}");
    }
}

#[test]
fn kind_lists_are_checked_for_sites_placement_and_disjointness() {
    let valid = KindCapabilities::new()
        .with_provides(Claim::any_output(VOLATILE))
        .with_may_provide(Claim::any_output(DURABLE))
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_provide(Claim::component(Capability::ExactlyOnceDelivery))
        .with_may_require(Claim::input(Capability::ExactlyOnceDelivery, port("in")))
        .with_may_require(Claim::slot(Capability::Persistence, "delivery"))
        .with_may_require(Claim::output(
            Capability::ExplicitAcknowledgement,
            port("out"),
        ))
        .with_may_require(Claim::component(Capability::AtomicCommit))
        .with_requires(Claim::component(Capability::Secrets));
    assert_eq!(valid.validate(&sites()), Ok(()));
    let unknown = [
        Claim::output(VOLATILE, port("missing")),
        Claim::input(VOLATILE, port("out")),
        Claim::slot(Capability::Persistence, "admission"),
    ];
    for claim in unknown {
        let lists = if claim.site.is_output() {
            KindCapabilities::new().with_may_provide(claim.clone())
        } else {
            KindCapabilities::new().with_may_require(claim.clone())
        };
        assert!(
            matches!(
                lists.validate(&sites()),
                Err(CapabilityDefect::UnknownSite { .. })
            ),
            "{claim}"
        );
    }
    // A kind without inputs has no input to claim at.
    let source = KindSites {
        inputs: BTreeSet::new(),
        ..sites()
    };
    assert!(matches!(
        KindCapabilities::new()
            .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
            .validate(&source),
        Err(CapabilityDefect::UnknownSite { .. })
    ));
    // Slot names are not checked when the kind's slots are unknown.
    assert_eq!(
        KindCapabilities::new()
            .with_may_require(Claim::slot(Capability::Persistence, "admission"))
            .validate(&KindSites::of(&descriptor())),
        Ok(())
    );
    let misplaced = [
        (ClaimList::Provides, Claim::input(VOLATILE, port("in"))),
        (ClaimList::Provides, Claim::component(Capability::Replay)),
        (
            ClaimList::MayProvide,
            Claim::slot(Capability::Persistence, "state"),
        ),
        (
            ClaimList::Requires,
            Claim::output(Capability::Replay, port("out")),
        ),
        (
            ClaimList::MayRequire,
            Claim::slot(Capability::Secrets, "state"),
        ),
        (
            ClaimList::MayProvide,
            Claim::any_output(Capability::Secrets),
        ),
        (ClaimList::Requires, Claim::component(VOLATILE)),
    ];
    for (list, claim) in misplaced {
        let mut lists = KindCapabilities::new();
        match list {
            ClaimList::Provides => lists.provides.push(claim.clone()),
            ClaimList::MayProvide => lists.may_provide.push(claim.clone()),
            ClaimList::Requires => lists.requires.push(claim.clone()),
            ClaimList::MayRequire => lists.may_require.push(claim.clone()),
        }
        assert!(
            matches!(
                lists.validate(&sites()),
                Err(CapabilityDefect::Misplaced { list: found, .. }) if found == list
            ),
            "{list} {claim}"
        );
    }
    let overlap = KindCapabilities::new()
        .with_provides(Claim::any_output(VOLATILE))
        .with_may_provide(Claim::any_output(VOLATILE));
    assert_eq!(
        overlap.validate(&sites()),
        Err(CapabilityDefect::Overlap {
            claim: Claim::any_output(VOLATILE),
            first: ClaimList::Provides,
            second: ClaimList::MayProvide,
        })
    );
    let overlap = KindCapabilities::new()
        .with_requires(Claim::component(Capability::Persistence))
        .with_may_require(Claim::component(Capability::Persistence));
    assert!(matches!(
        overlap.validate(&sites()),
        Err(CapabilityDefect::Overlap {
            first: ClaimList::Requires,
            second: ClaimList::MayRequire,
            ..
        })
    ));
    // A provided claim may not also be required at the same site.
    assert!(matches!(
        KindCapabilities::new()
            .with_may_provide(Claim::component(Capability::Persistence))
            .with_may_require(Claim::component(Capability::Persistence))
            .validate(&sites()),
        Err(CapabilityDefect::Overlap {
            first: ClaimList::MayProvide,
            second: ClaimList::MayRequire,
            ..
        })
    ));
    // The same capability at another site, or another grade, is no overlap.
    assert_eq!(
        KindCapabilities::new()
            .with_provides(Claim::output(VOLATILE, port("out")))
            .with_may_provide(Claim::output(VOLATILE, port("side")))
            .with_may_provide(Claim::output(DURABLE, port("out")))
            .validate(&sites()),
        Ok(())
    );
}

#[test]
fn the_invariant_bounds_an_instance_by_its_kind() {
    let kind = KindCapabilities::new()
        .with_provides(Claim::any_output(VOLATILE))
        .with_may_provide(Claim::any_output(DURABLE))
        .with_may_provide(Claim::any_output(Capability::Replay))
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_requires(Claim::component(Capability::Identity))
        .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
        .with_may_require(Claim::component(Capability::Secrets));
    let base = || {
        InstanceClaims::new()
            .providing(Claim::output(VOLATILE, port("out")))
            .providing(Claim::output(VOLATILE, port("side")))
            .requiring(Claim::component(Capability::Identity))
    };
    let admitted = [
        base(),
        // A durable identity, within the highest listed grade, also gives
        // the volatile one every instance provides.
        InstanceClaims::new()
            .providing(Claim::any_output(DURABLE))
            .providing(Claim::any_output(Capability::Replay))
            .providing(Claim::component(Capability::Persistence))
            .requiring(Claim::component(Capability::Identity)),
        base().requiring(Claim::input(Capability::ExactlyOnceDelivery, port("in"))),
        base().requiring(Claim::component(Capability::Secrets)),
        // The law's restartableOutput is within the closure of the lists.
        base().providing(Claim::output(Capability::RestartableOutput, port("out"))),
    ];
    for instance in admitted {
        assert_eq!(kind.admits(&instance, &sites()), Ok(()), "{instance:?}");
    }
    let refused = [
        (
            base().providing(Claim::component(Capability::Secrets)),
            CapabilityDefect::Outside {
                list: ClaimList::Provides,
                claim: Claim::component(Capability::Secrets),
            },
        ),
        (
            base().requiring(Claim::slot(Capability::Persistence, "state")),
            CapabilityDefect::Outside {
                list: ClaimList::Requires,
                claim: Claim::slot(Capability::Persistence, "state"),
            },
        ),
        (
            InstanceClaims::new()
                .providing(Claim::output(VOLATILE, port("out")))
                .requiring(Claim::component(Capability::Identity)),
            CapabilityDefect::Missing {
                list: ClaimList::Provides,
                claim: Claim::output(VOLATILE, port("side")),
            },
        ),
        (
            InstanceClaims::new().providing(Claim::any_output(VOLATILE)),
            CapabilityDefect::Missing {
                list: ClaimList::Requires,
                claim: Claim::component(Capability::Identity),
            },
        ),
    ];
    for (instance, defect) in refused {
        assert_eq!(kind.admits(&instance, &sites()), Err(defect));
    }
    // A required grade must be listed: volatile is not durable.
    let keyed = KindCapabilities::new().with_may_require(Claim::any_input(VOLATILE));
    assert!(keyed
        .admits(
            &InstanceClaims::new().requiring(Claim::input(VOLATILE, port("in"))),
            &sites()
        )
        .is_ok());
    assert!(matches!(
        keyed.admits(
            &InstanceClaims::new().requiring(Claim::input(DURABLE, port("in"))),
            &sites()
        ),
        Err(CapabilityDefect::Outside {
            list: ClaimList::Requires,
            ..
        })
    ));
    // A provided grade above the highest listed one is outside the lists.
    let volatile_only = KindCapabilities::new().with_may_provide(Claim::any_output(VOLATILE));
    assert!(matches!(
        volatile_only.admits(
            &InstanceClaims::new().providing(Claim::output(DURABLE, port("out"))),
            &sites()
        ),
        Err(CapabilityDefect::Outside {
            list: ClaimList::Provides,
            ..
        })
    ));
    // Empty lists admit only an instance that claims nothing.
    assert_eq!(
        KindCapabilities::new().admits(&InstanceClaims::new(), &sites()),
        Ok(())
    );
    // An instance claim at a site the kind does not have is refused as such.
    assert!(matches!(
        kind.admits(
            &base().providing(Claim::output(VOLATILE, port("missing"))),
            &sites()
        ),
        Err(CapabilityDefect::UnknownSite { .. })
    ));
}

#[test]
fn kind_lists_with_laws_and_tool_views() {
    let lists = KindCapabilities::new()
        .with_provides(Claim::component(Capability::ConfigurationPersistence))
        .with_may_provide(Claim::any_output(DURABLE))
        .with_may_require(Claim::component(Capability::Secrets));
    let closed = lists.with_laws();
    assert!(closed
        .provides
        .contains(&Claim::component(Capability::StableComponentIds)));
    assert!(closed
        .requires
        .contains(&Claim::component(Capability::Reconstructible)));
    assert!(closed
        .may_provide
        .contains(&Claim::any_output(Capability::RestartableOutput)));
    assert!(closed.may_provide.contains(&Claim::any_output(VOLATILE)));
    assert_eq!(closed.validate(&sites()), Ok(()));
    assert_eq!(lists.may_need(), BTreeSet::from([Capability::Secrets]));
    assert!(KindCapabilities::new().is_empty());
    assert!(!lists.is_empty());
}

#[test]
fn defects_name_the_site_and_the_capability() {
    let defect = CapabilityDefect::Outside {
        list: ClaimList::Provides,
        claim: Claim::output(DURABLE, port("out")),
    };
    assert_eq!(
        defect.to_string(),
        "the instance provides `outputIdentity(durable)` at output 'out', which the kind's lists do not allow"
    );
    let defect = CapabilityDefect::Missing {
        list: ClaimList::Requires,
        claim: Claim::slot(Capability::Persistence, "delivery"),
    };
    assert_eq!(
        defect.to_string(),
        "the kind always requires `persistence` at slot 'delivery', but the instance does not"
    );
    // A misplaced storage claim is refused for the storage capability it
    // names, whichever of the three it is.
    let mut provided = KindCapabilities::new();
    provided
        .provides
        .push(Claim::slot(Capability::IndexedState, "state"));
    assert_eq!(
        provided.validate(&sites()).map_err(|defect| defect.to_string()),
        Err("provides `indexedState` at slot 'state': a storage capability is provided by the component".to_string())
    );
    let mut required = KindCapabilities::new();
    required
        .requires
        .push(Claim::any_output(Capability::KeyValueState));
    assert_eq!(
        required.validate(&sites()).map_err(|defect| defect.to_string()),
        Err("requires `keyValueState` at every output: a storage capability is required of a slot or of the component's own state".to_string())
    );
}
