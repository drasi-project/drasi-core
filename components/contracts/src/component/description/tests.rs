// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

fn pipe(replay: bool) -> PipeCapabilities {
    use crate::PipeCapability::*;
    if replay {
        PipeCapabilities::try_new(
            [
                DurableAcceptance,
                ExplicitAcknowledgement,
                Replay,
                Backpressure,
            ],
            None,
        )
        .unwrap()
    } else {
        PipeCapabilities::try_new([FifoPerStream, Backpressure], None).unwrap()
    }
}

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

fn out() -> PortId {
    PortId::try_new("out").unwrap()
}

fn input_port() -> PortId {
    PortId::try_new("in").unwrap()
}

/// A producer whose output provides `identity` (and `replay` when set).
fn producer(identity: Option<Capability>, replay: bool) -> InstanceClaims {
    let mut claims = InstanceClaims::new();
    if let Some(identity) = identity {
        claims = claims.providing(Claim::output(identity, out()));
    }
    if replay {
        claims = claims.providing(Claim::output(Capability::Replay, out()));
    }
    claims
}

/// A subscriber whose input requires `required`, if anything.
fn subscriber(required: Option<Capability>) -> InstanceClaims {
    match required {
        Some(required) => InstanceClaims::new().requiring(Claim::input(required, input_port())),
        None => InstanceClaims::new(),
    }
}

fn edge(
    producer: &InstanceClaims,
    pipe: &PipeCapabilities,
    subscriber: &InstanceClaims,
) -> std::result::Result<(), Incompatibility> {
    check_edge(producer, &out(), pipe, subscriber, &input_port())
}

#[test]
fn edges_compare_identity_replay_and_pipe() {
    let exactly_once = subscriber(Some(Capability::ExactlyOnceDelivery));
    let at_least_once = subscriber(Some(VOLATILE));
    let unkeyed = subscriber(None);
    let durable = producer(Some(DURABLE), true);
    let volatile = producer(Some(VOLATILE), false);
    let untracked = producer(None, false);
    for output in [&durable, &volatile, &untracked] {
        assert_eq!(edge(output, &pipe(false), &unkeyed), Ok(()));
    }
    assert_eq!(edge(&durable, &pipe(false), &exactly_once), Ok(()));
    assert_eq!(edge(&durable, &pipe(false), &at_least_once), Ok(()));
    assert_eq!(edge(&volatile, &pipe(false), &at_least_once), Ok(()));
    for output in [&volatile, &untracked] {
        assert!(matches!(
            edge(output, &pipe(true), &exactly_once),
            Err(Incompatibility::ProducerOutput {
                required: DURABLE,
                ..
            })
        ));
    }
    assert_eq!(
        edge(&untracked, &pipe(true), &at_least_once),
        Err(Incompatibility::ProducerOutput {
            required: VOLATILE,
            provided: "no output identity".into(),
        })
    );
    // A durable identity without producer replay needs a replaying pipe.
    let unreplayable = producer(Some(DURABLE), false);
    assert_eq!(
        edge(&unreplayable, &pipe(false), &exactly_once),
        Err(Incompatibility::ConnectionReplay)
    );
    assert_eq!(edge(&unreplayable, &pipe(true), &exactly_once), Ok(()));
    // A replaying producer behind a pipe that can drop entries it accepted
    // cannot give it either.
    let lossy = PipeCapabilities::try_new([crate::PipeCapability::FifoPerStream], None).unwrap();
    assert_eq!(
        edge(&durable, &lossy, &exactly_once),
        Err(Incompatibility::ConnectionReplay)
    );
    // A requirement at every input holds at this one.
    let every = InstanceClaims::new().requiring(Claim::any_input(Capability::ExactlyOnceDelivery));
    assert!(edge(&volatile, &pipe(true), &every).is_err());
    // A requirement of another input does not apply.
    let other = InstanceClaims::new().requiring(Claim::input(
        Capability::ExactlyOnceDelivery,
        PortId::try_new("other").unwrap(),
    ));
    assert_eq!(edge(&untracked, &pipe(false), &other), Ok(()));
    assert_eq!(
        Incompatibility::ProducerOutput {
            required: DURABLE,
            provided: "`outputIdentity(volatile)`".into(),
        }
        .to_string(),
        "the input requires `outputIdentity(durable)` of the producer's output, which provides `outputIdentity(volatile)` [M1.b]"
    );
}

/// The edge check as the graph applies it: a relay serves its own
/// namespace; another subscriber here reads no single source.
fn check(
    output: &BootstrapOutputDescription,
    subscriber: &ComponentDescription,
    input: Option<BootstrapInputDescription>,
) -> std::result::Result<(), Incompatibility> {
    let served = if input.is_some_and(|input| input.source_relay) {
        ServedNamespace::Source(subscriber)
    } else {
        ServedNamespace::Unavailable
    };
    check_bootstrap_edge(output, subscriber, input, served)
}

#[test]
fn a_query_local_provider_serves_the_single_source_the_query_reads() {
    let local = BootstrapOutputDescription {
        completion: BootstrapCompletionKind::Quiescent,
        pairing: None,
        namespace: ElementNamespace::ServedSource,
        identity: Some(ElementIdentity {
            scheme: "drasi.protocol.test.elements".into(),
            binding: "items".into(),
        }),
    };
    let query = ComponentDescription::undeclared();
    let input = Some(BootstrapInputDescription::DURABLE);
    let read = ComponentDescription::undeclared().with_element_identity(ElementIdentity {
        scheme: "drasi.protocol.test.elements".into(),
        binding: "items".into(),
    });
    assert_eq!(
        check_bootstrap_edge(&local, &query, input, ServedNamespace::Source(&read)),
        Ok(())
    );
    assert_eq!(
        check_bootstrap_edge(&local, &query, input, ServedNamespace::Pending),
        Ok(()),
        "a source that is not constructed yet is compared when it is"
    );
    assert_eq!(
        check_bootstrap_edge(&local, &query, input, ServedNamespace::Unavailable),
        Err(Incompatibility::BootstrapNamespace),
        "a query reading no single source gives the provider no namespace"
    );
    let other = ComponentDescription::undeclared();
    assert!(matches!(
        check_bootstrap_edge(&local, &query, input, ServedNamespace::Source(&other)),
        Err(Incompatibility::BootstrapIdentity { declared: None, .. })
    ));
}

fn protocol(name: &str) -> BootstrapProtocol {
    BootstrapProtocol::new(name, 1)
}

fn provider(
    pairing: Option<BootstrapProtocol>,
    completion: BootstrapCompletionKind,
) -> BootstrapOutputDescription {
    BootstrapOutputDescription {
        completion,
        pairing,
        namespace: ElementNamespace::ServedSource,
        identity: None,
    }
}

fn source(coordination: Option<BootstrapCoordination>) -> ComponentDescription {
    ComponentDescription {
        coordination,
        ..ComponentDescription::undeclared()
    }
}

#[test]
fn paired_provider_requires_the_same_coordination_protocol() {
    use BootstrapCompletionKind::Durable;
    let offer = |name: &str, required| BootstrapCoordination {
        protocol: protocol(name),
        required,
        catch_up: false,
    };
    let relay = Some(BootstrapInputDescription::SOURCE_RELAY);
    let paired = provider(Some(protocol("drasi.protocol.test.coordinated")), Durable);
    assert_eq!(
        check(
            &paired,
            &source(Some(offer("drasi.protocol.test.coordinated", true))),
            relay
        ),
        Ok(())
    );
    // Another protocol, or none at all, is refused when the edge binds.
    assert_eq!(
        check(
            &paired,
            &source(Some(offer("drasi.protocol.test.other", false))),
            relay
        ),
        Err(Incompatibility::BootstrapPairing {
            required: Box::new(protocol("drasi.protocol.test.coordinated")),
            offered: Some(Box::new(protocol("drasi.protocol.test.other"))),
        })
    );
    assert!(matches!(
        check(&paired, &source(None), relay),
        Err(Incompatibility::BootstrapPairing { offered: None, .. })
    ));
    // A coordination offer on a query (not a source relay) does not count.
    assert!(matches!(
        check(
            &paired,
            &source(Some(offer("drasi.protocol.test.coordinated", true))),
            Some(BootstrapInputDescription::DURABLE)
        ),
        Err(Incompatibility::BootstrapPairing { .. })
    ));
    // A source that requires coordination refuses an unpaired provider;
    // an optional offer accepts it.
    let unpaired = provider(None, BootstrapCompletionKind::Quiescent);
    assert_eq!(
        check(
            &unpaired,
            &source(Some(offer("drasi.protocol.test.coordinated", true))),
            relay
        ),
        Err(Incompatibility::BootstrapCoordinationRequired {
            required: Box::new(protocol("drasi.protocol.test.coordinated"))
        })
    );
    assert_eq!(
        check(
            &unpaired,
            &source(Some(offer("drasi.protocol.test.coordinated", false))),
            relay
        ),
        Ok(())
    );
}

#[test]
fn served_source_namespace_requires_a_source_relay() {
    let unpaired = provider(None, BootstrapCompletionKind::Quiescent);
    assert_eq!(
        check(
            &unpaired,
            &source(None),
            Some(BootstrapInputDescription::DURABLE)
        ),
        Err(Incompatibility::BootstrapNamespace)
    );
    let own = BootstrapOutputDescription {
        namespace: ElementNamespace::Own,
        ..unpaired.clone()
    };
    assert_eq!(
        check(
            &own,
            &source(None),
            Some(BootstrapInputDescription::DURABLE)
        ),
        Ok(())
    );
    assert_eq!(check(&own, &source(None), None), Ok(()));
    assert_eq!(
        check(&unpaired, &source(None), None),
        Err(Incompatibility::BootstrapNamespace),
        "an undeclared input is no source relay"
    );
}

#[test]
fn quiescent_inputs_refuse_durable_relayed_and_undeclared_providers() {
    use BootstrapCompletionKind::*;
    let own = |completion| BootstrapOutputDescription {
        completion,
        pairing: None,
        namespace: ElementNamespace::Own,
        identity: None,
    };
    let quiescent = Some(BootstrapInputDescription::QUIESCENT);
    assert_eq!(check(&own(Quiescent), &source(None), quiescent), Ok(()));
    for completion in [OutputCut, Durable, Undeclared, Relayed] {
        assert_eq!(
            check(&own(completion), &source(None), quiescent),
            Err(Incompatibility::BootstrapCompletion {
                accepts: BootstrapAcceptance::Quiescent,
                completion: if completion == Relayed {
                    Undeclared
                } else {
                    completion
                },
            })
        );
    }
    let bounded = Some(BootstrapInputDescription::BOUNDED);
    for completion in [Quiescent, OutputCut] {
        assert_eq!(check(&own(completion), &source(None), bounded), Ok(()));
    }
    for completion in [Durable, Undeclared, Relayed] {
        assert!(check(&own(completion), &source(None), bounded).is_err());
    }
    for completion in [Quiescent, OutputCut, Durable, Undeclared] {
        assert_eq!(
            check(
                &own(completion),
                &source(None),
                Some(BootstrapInputDescription::DURABLE)
            ),
            Ok(())
        );
    }
    assert_eq!(relayed_completion([]), Quiescent);
    assert_eq!(relayed_completion([Quiescent, Quiescent]), Quiescent);
    assert_eq!(relayed_completion([Quiescent, OutputCut]), OutputCut);
    assert_eq!(relayed_completion([OutputCut, Durable]), Durable);
    assert_eq!(relayed_completion([Quiescent, Durable]), Durable);
    assert_eq!(relayed_completion([Durable, Undeclared]), Undeclared);
    assert_eq!(relayed_completion([Relayed]), Undeclared);
}

#[test]
fn provider_identity_must_equal_the_served_sources() {
    let identity = |binding: &str| ElementIdentity {
        scheme: "drasi.protocol.test.elements".into(),
        binding: binding.into(),
    };
    let file = BootstrapOutputDescription {
        identity: Some(identity("[sensors:serial]")),
        ..provider(None, BootstrapCompletionKind::Quiescent)
    };
    let relay = Some(BootstrapInputDescription::SOURCE_RELAY);
    let matching = source(None).with_element_identity(identity("[sensors:serial]"));
    assert_eq!(check(&file, &matching, relay), Ok(()));
    let rowid = source(None).with_element_identity(identity("[sensors:rowid]"));
    assert!(matches!(
        check(&file, &rowid, relay),
        Err(Incompatibility::BootstrapIdentity { .. })
    ));
    assert!(matches!(
        check(&file, &source(None), relay),
        Err(Incompatibility::BootstrapIdentity { declared: None, .. })
    ));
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
fn a_constructed_instance_matches_its_declaration_by_claims_and_relations() {
    let descriptor = descriptor();
    let declared = InstanceDeclaration::undeclared()
        .providing(Claim::component(Capability::Persistence))
        .providing_on_outputs(&descriptor, DURABLE);
    // Fingerprints and the laws' implied claims do not matter.
    let constructed = declared
        .clone()
        .providing(Claim::output(VOLATILE, out()))
        .with_fingerprints(crate::Fingerprints::fallback(1, &serde_json::json!({})));
    assert!(constructed.same_claims_and_relations(&declared));
    assert!(!InstanceDeclaration::undeclared().same_claims_and_relations(&declared));
    let relayed = declared
        .clone()
        .with_relations(ComponentDescription::undeclared().with_starts_after_subscribers());
    assert!(!relayed.same_claims_and_relations(&declared));
    let decoded: ComponentDescription = serde_json::from_value(
        serde_json::to_value(ComponentDescription::undeclared().with_starts_after_subscribers())
            .unwrap(),
    )
    .unwrap();
    assert!(decoded.starts_after_subscribers);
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
