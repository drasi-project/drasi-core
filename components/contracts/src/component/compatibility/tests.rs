// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::{Claim, IdentityGrade, PipeCapabilities, PipeCapability};

fn port(name: &str) -> PortId {
    PortId::try_new(name).unwrap()
}

const VOLATILE: Capability = Capability::OutputIdentity(IdentityGrade::Volatile);
const DURABLE: Capability = Capability::OutputIdentity(IdentityGrade::Durable);

fn producer(claims: &[Capability]) -> InstanceClaims {
    claims
        .iter()
        .fold(InstanceClaims::new(), |producer, capability| {
            producer.providing(Claim::output(*capability, port("out")))
        })
}

fn consumer(required: Capability) -> InstanceClaims {
    InstanceClaims::new().requiring(Claim::input(required, port("in")))
}

fn connection(capabilities: &[Capability]) -> BTreeSet<Capability> {
    capabilities.iter().copied().collect()
}

/// Every M1 site of the connection dimension, with a producer and
/// connection that meet it and one that does not.
#[test]
fn each_input_requirement_is_matched_with_the_producer_or_the_connection() {
    use Capability::*;
    let cases: [(Capability, Vec<Capability>, Vec<Capability>, bool, Rule); 14] = [
        // M1.a: a restartable output, or a persistent lossless connection.
        (
            RestartableOutput,
            vec![RestartableOutput],
            vec![],
            true,
            Rule::M1A,
        ),
        (RestartableOutput, vec![DURABLE], vec![], true, Rule::M1A),
        (
            RestartableOutput,
            vec![],
            vec![Persistence],
            true,
            Rule::M1A,
        ),
        (RestartableOutput, vec![VOLATILE], vec![], false, Rule::M1A),
        // M1.b: a producer identity of the grade.
        (VOLATILE, vec![VOLATILE], vec![], true, Rule::M1B),
        (VOLATILE, vec![], vec![], false, Rule::M1B),
        // M1.c: a durable identity and a connection that replays.
        (
            ExactlyOnceDelivery,
            vec![DURABLE],
            vec![ExactlyOnceDelivery],
            true,
            Rule::M1C,
        ),
        (ExactlyOnceDelivery, vec![DURABLE], vec![], false, Rule::M1C),
        // M1.d: starting state.
        (StartingState, vec![StartingState], vec![], true, Rule::M1D),
        (StartingState, vec![DURABLE], vec![], false, Rule::M1D),
        // M1.e: an output published in its producer's commit.
        (AtomicCommit, vec![AtomicCommit], vec![], true, Rule::M1E),
        (AtomicCommit, vec![DURABLE], vec![], false, Rule::M1E),
        // R4: a transport term of the connection.
        (Backpressure, vec![], vec![Backpressure], true, Rule::R4),
        (Backpressure, vec![Backpressure], vec![], false, Rule::R4),
    ];
    for (required, provided, through, matched, rule) in cases {
        let result = match_input(
            &producer(&provided),
            &port("out"),
            &connection(&through),
            &consumer(required),
            &port("in"),
            MatchPoint::Configuration,
        );
        assert_eq!(
            result.is_ok(),
            matched,
            "{required} of {provided:?} through {through:?}: {result:?}"
        );
        assert_eq!(Rule::of_input(required), rule);
        if let Err(refusal) = result {
            assert_eq!(refusal.rule(), Some(rule), "{refusal}");
            assert!(
                refusal.to_string().ends_with(&format!("[{rule}]")),
                "{refusal}"
            );
        }
    }
}

#[test]
fn an_exactly_once_input_of_a_volatile_producer_names_the_durable_identity() {
    let refusal = match_input(
        &producer(&[VOLATILE]),
        &port("out"),
        &connection(&[Capability::ExactlyOnceDelivery]),
        &consumer(Capability::ExactlyOnceDelivery),
        &port("in"),
        MatchPoint::Configuration,
    )
    .unwrap_err();
    assert_eq!(
        refusal.to_string(),
        "the input requires `outputIdentity(durable)` of the producer's output, which provides \
         `outputIdentity(volatile)` [M1.b]"
    );
}

#[test]
fn binding_leaves_starting_state_and_restart_to_the_earlier_check_points() {
    for required in [Capability::StartingState, Capability::RestartableOutput] {
        assert!(match_input(
            &producer(&[]),
            &port("out"),
            &connection(&[]),
            &consumer(required),
            &port("in"),
            MatchPoint::Binding,
        )
        .is_ok());
        assert!(match_input(
            &producer(&[]),
            &port("out"),
            &connection(&[]),
            &consumer(required),
            &port("in"),
            MatchPoint::Configuration,
        )
        .is_err());
    }
}

#[test]
fn a_requirement_at_another_input_is_not_asked_of_this_connection() {
    let other = InstanceClaims::new().requiring(Claim::input(DURABLE, port("other")));
    assert!(match_input(
        &producer(&[]),
        &port("out"),
        &connection(&[]),
        &other,
        &port("in"),
        MatchPoint::Configuration
    )
    .is_ok());
    let every = InstanceClaims::new().requiring(Claim::any_input(DURABLE));
    assert!(match_input(
        &producer(&[]),
        &port("out"),
        &connection(&[]),
        &every,
        &port("in"),
        MatchPoint::Configuration
    )
    .is_err());
}

#[test]
fn the_connection_law_restarts_a_persistent_reader_only_through_a_lossless_channel() {
    use PipeCapability::*;
    let lossless = PipeCapabilities::try_new(
        [
            DurableAcceptance,
            Replay,
            Backpressure,
            ExplicitAcknowledgement,
        ],
        None,
    )
    .unwrap();
    let lossy = PipeCapabilities::try_new([DurableAcceptance, Replay], None).unwrap();
    let persistent_reader = consumer(Capability::RestartableOutput);
    // A counter-like producer numbers its changes again in each process: a
    // persistent reader can restart only through a persistent lossless
    // channel.
    let counter = InstanceClaims::new();
    let through = |pipe: &PipeCapabilities| {
        match_input(
            &counter,
            &port("out"),
            &crate::connection_provides(&counter, &port("out"), pipe),
            &persistent_reader,
            &port("in"),
            MatchPoint::Configuration,
        )
    };
    assert!(through(&lossless).is_ok());
    assert_eq!(through(&lossy).unwrap_err().rule(), Some(Rule::M1A));
    // At binding the graph's own recovery decides.
    assert!(crate::check_edge(
        &counter,
        &port("out"),
        &lossy,
        &persistent_reader,
        &port("in")
    )
    .is_ok());
}

#[test]
fn scope_requirements_are_matched_with_the_environment() {
    use Capability::*;
    let needs = |capability| InstanceClaims::new().requiring(Claim::component(capability));
    let cases = [
        (Secrets, vec![Secrets], false, true),
        (Secrets, vec![Identity], false, false),
        (Identity, vec![Identity], false, true),
        (TemporaryStorage, vec![], false, false),
        (
            ChildInstanceIsolation,
            vec![ChildInstanceIsolation],
            false,
            true,
        ),
        (ConfigurationPersistence, vec![], false, false),
        // Stable IDs come from the scope or from the component's own `id`.
        (StableComponentIds, vec![StableComponentIds], false, true),
        (StableComponentIds, vec![], true, true),
        (StableComponentIds, vec![], false, false),
    ];
    for (required, environment, authored, matched) in cases {
        let unmet = match_scope(
            &needs(required),
            &environment.iter().copied().collect(),
            authored,
            true,
        );
        assert_eq!(unmet.is_empty(), matched, "{required} in {environment:?}");
        if !matched {
            assert_eq!(unmet, vec![required]);
        }
    }
    // Persistent data needs stable IDs by the laws, without a claim.
    let persistent = InstanceClaims::new().providing(Claim::component(Persistence));
    assert_eq!(
        match_scope(&persistent, &BTreeSet::new(), false, true),
        vec![StableComponentIds]
    );
    assert_eq!(Rule::of_scope(StableComponentIds), Rule::M1I);
    assert_eq!(Rule::of_scope(Reconstructible), Rule::M1J);
    assert_eq!(Rule::of_scope(Secrets), Rule::M1K);
    assert_eq!(Rule::of_scope(Identity), Rule::M1L);
    assert_eq!(Rule::of_scope(TemporaryStorage), Rule::M1M);
    assert_eq!(Rule::of_scope(ChildInstanceIsolation), Rule::M1N);
}

#[test]
fn a_persistent_configuration_store_gives_stable_ids_and_requires_reconstruction() {
    let redb =
        InstanceClaims::new().providing(Claim::component(Capability::ConfigurationPersistence));
    let memory = InstanceClaims::new();
    let provided = environment([&redb]);
    assert!(provided.contains(&Capability::StableComponentIds));
    assert!(requires_reconstructible([&redb]));
    assert!(!requires_reconstructible([&memory]));
    assert!(environment([&memory]).is_empty());
    // A component the configuration cannot build again is refused by a
    // persistent configuration store.
    let any = InstanceClaims::new().requiring(Claim::component(Capability::Reconstructible));
    assert_eq!(
        match_scope(&any, &provided, false, false),
        vec![Capability::Reconstructible]
    );
    assert!(match_scope(&any, &provided, false, true).is_empty());
}

fn wait(waiter: &str, awaited: &str, wait: Wait, explicit: bool) -> WaitEdge<String> {
    WaitEdge {
        waiter: waiter.to_owned(),
        awaited: awaited.to_owned(),
        wait,
        explicit,
    }
}

#[test]
fn the_activation_wait_graph_refuses_a_cycle_at_the_setting_that_closes_it() {
    // A reader that waits for its producer to run, of a producer that
    // starts only after its readers: neither ever starts (finding 6).
    let edges = vec![
        wait("reader", "source", Wait::RequiresRunning, true),
        wait("source", "reader", Wait::StartsAfterReaders, false),
    ];
    let cycle = wait_cycle(&edges).expect("a cycle");
    assert_eq!(cycle.len(), 2);
    assert_eq!(cycle_culprit(&edges, &cycle), Some(0));
    // Without the explicit setting, `waitForReaders` is blamed.
    let edges = vec![
        wait("reader", "source", Wait::RequiresRunning, false),
        wait("source", "reader", Wait::WaitForReaders, false),
    ];
    let cycle = wait_cycle(&edges).expect("a cycle");
    assert_eq!(cycle_culprit(&edges, &cycle), Some(1));
    // A chain without a cycle waits, and then starts.
    let edges = vec![
        wait("reaction", "query", Wait::RequiresRunning, false),
        wait("query", "source", Wait::RequiresRunning, false),
        wait("source", "other", Wait::StartsAfterReaders, false),
    ];
    assert_eq!(wait_cycle(&edges), None);
    // A longer cycle is found whole.
    let edges = vec![
        wait("a", "b", Wait::RequiresRunning, false),
        wait("b", "c", Wait::RequiresRunning, false),
        wait("x", "a", Wait::RequiresRunning, false),
        wait("c", "a", Wait::WaitForReaders, true),
    ];
    let cycle = wait_cycle(&edges).expect("a cycle");
    let mut members: Vec<usize> = cycle.clone();
    members.sort();
    assert_eq!(members, vec![0, 1, 3]);
    assert_eq!(cycle_culprit(&edges, &cycle), Some(3));
}

#[test]
fn rules_are_named_as_the_design_names_them() {
    assert_eq!(Rule::M1A.to_string(), "M1.a");
    assert_eq!(Rule::M1N.to_string(), "M1.n");
    assert_eq!(Rule::R7.to_string(), "R7");
    assert_eq!(
        Incompatibility::Resource {
            slot: "delivery".into(),
            required: Capability::Persistence
        }
        .rule(),
        Some(Rule::M1H)
    );
    assert_eq!(Incompatibility::BootstrapNamespace.rule(), Some(Rule::R2));
    assert_eq!(Incompatibility::InstanceDescription.rule(), None);
}
