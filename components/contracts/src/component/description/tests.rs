// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;

fn pipe(replay: bool) -> PipeCapabilities {
    use PipeCapability::*;
    if replay {
        PipeCapabilities::try_new([DurableAcceptance, ExplicitAcknowledgement, Replay], None)
            .unwrap()
    } else {
        PipeCapabilities::try_new([], None).unwrap()
    }
}

fn input(delivery: InputDelivery) -> InputDescription {
    InputDescription { delivery }
}

#[test]
fn edges_compare_identity_replay_and_pipe() {
    use InputDelivery::*;
    let outputs = [
        OutputDescription::DURABLE,
        OutputDescription::VOLATILE,
        OutputDescription::UNTRACKED,
        OutputDescription::RELAY,
        OutputDescription::UNDECLARED,
    ];
    for output in outputs {
        assert_eq!(check_edge(output, &pipe(false), input(Unkeyed)), Ok(()));
    }
    assert_eq!(
        check_edge(OutputDescription::DURABLE, &pipe(false), input(ExactlyOnce)),
        Ok(())
    );
    assert_eq!(
        check_edge(OutputDescription::DURABLE, &pipe(false), input(AtLeastOnce)),
        Ok(())
    );
    assert_eq!(
        check_edge(
            OutputDescription::VOLATILE,
            &pipe(false),
            input(AtLeastOnce)
        ),
        Ok(())
    );
    for output in [
        OutputDescription::VOLATILE,
        OutputDescription::UNTRACKED,
        OutputDescription::UNDECLARED,
    ] {
        assert!(matches!(
            check_edge(output, &pipe(true), input(ExactlyOnce)),
            Err(Incompatibility::ProducerIdentity { .. })
        ));
    }
    for output in [
        OutputDescription::UNTRACKED,
        OutputDescription::RELAY,
        OutputDescription::UNDECLARED,
    ] {
        assert!(check_edge(output, &pipe(true), input(AtLeastOnce)).is_err());
    }
    // A durable identity without producer replay needs a replaying pipe.
    let unreplayable = OutputDescription {
        replay: ReplayAbility::None,
        ..OutputDescription::DURABLE
    };
    assert_eq!(
        check_edge(unreplayable, &pipe(false), input(ExactlyOnce)),
        Err(Incompatibility::Replay {
            replay: ReplayAbility::None
        })
    );
    assert_eq!(
        check_edge(unreplayable, &pipe(true), input(ExactlyOnce)),
        Ok(())
    );
}

/// The edge check as the graph applies it: a relay serves its own
/// namespace; another consumer here reads no single source.
fn check(
    output: &BootstrapOutputDescription,
    consumer: &ComponentDescription,
    input: Option<BootstrapInputDescription>,
) -> std::result::Result<(), Incompatibility> {
    let served = if input.is_some_and(|input| input.source_relay) {
        ServedNamespace::Source(consumer)
    } else {
        ServedNamespace::Unavailable
    };
    check_bootstrap_edge(output, consumer, input, served)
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
    let query = ComponentDescription::new(ProgressPersistence::Durable);
    let input = Some(BootstrapInputDescription::DURABLE);
    let read = ComponentDescription::new(ProgressPersistence::Durable).with_element_identity(
        ElementIdentity {
            scheme: "drasi.protocol.test.elements".into(),
            binding: "items".into(),
        },
    );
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
    let other = ComponentDescription::new(ProgressPersistence::Durable);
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
        ..ComponentDescription::new(ProgressPersistence::Durable)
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
fn dependencies_compare_declared_resource_durability() {
    let description = ComponentDescription::new(ProgressPersistence::Durable).with_dependency(
        "indexes",
        DependencyRequirement {
            durability: DurabilityRequirement::Durable,
        },
    );
    assert_eq!(
        check_dependency(&description, "indexes", ResourceCapabilities::DURABLE),
        Ok(())
    );
    for resource in [
        ResourceCapabilities::VOLATILE,
        ResourceCapabilities::UNDECLARED,
    ] {
        assert!(check_dependency(&description, "indexes", resource).is_err());
    }
    assert_eq!(
        check_dependency(&description, "other", ResourceCapabilities::UNDECLARED),
        Ok(())
    );
}

#[test]
fn descriptions_round_trip_and_validate_against_ports() {
    use crate::{PipeRequirements, PortDescriptor};
    let schema = crate::GraphChangeCodec::schema().descriptor().clone();
    let descriptor = ComponentDescriptor::try_new(
        crate::ComponentId::try_new("00000000-0000-4000-8000-000000000001").unwrap(),
        vec![
            PortDescriptor::new(
                PortId::try_new("in").unwrap(),
                PortDirection::Input,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::new(
                PortId::try_new("out").unwrap(),
                PortDirection::Output,
                schema,
                PipeRequirements::default(),
            ),
        ],
    )
    .unwrap();
    let description = ComponentDescription::new(ProgressPersistence::Durable)
        .with_inputs(&descriptor, InputDelivery::AtLeastOnce)
        .with_outputs(&descriptor, OutputDescription::DURABLE);
    description.validate(&descriptor).unwrap();
    let decoded: ComponentDescription =
        serde_json::from_value(serde_json::to_value(&description).unwrap()).unwrap();
    assert_eq!(decoded, description);
    let volatile = ComponentDescription::new(ProgressPersistence::Volatile)
        .with_outputs(&descriptor, OutputDescription::DURABLE);
    assert!(matches!(
        volatile.validate(&descriptor),
        Err(DescriptionError::DurableIdentityWithoutDurableProgress {
            progress: ProgressPersistence::Volatile,
            ..
        })
    ));
    let relay = ComponentDescription::new(ProgressPersistence::Stateless).with_outputs(
        &descriptor,
        OutputDescription {
            identity: OutputIdentity::Volatile,
            ..OutputDescription::RELAY
        },
    );
    assert!(matches!(
        relay.validate(&descriptor),
        Err(DescriptionError::Output {
            source: OutputDescriptionError::RelayWithIdentity,
            ..
        })
    ));
    assert_eq!(
        ComponentDescription::undeclared().output(&PortId::try_new("out").unwrap()),
        OutputDescription::UNDECLARED
    );
}
