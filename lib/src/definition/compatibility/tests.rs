// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Check point 1: every rule and every M1 site, with a definition that
//! passes and one that is refused, each refusal asserted at its place in
//! the document and naming its rule. The `finding_*` tests are the
//! combinations of the 9 December scan that map to a rule (design §4).

use std::path::Path;

use drasi_contracts::{Capability, Claim, InstanceClaims};

use super::{check_configuration, CheckContext, HostFacts};
use crate::definition::fixtures::{factories, providers, INSTANCE};
use crate::definition::{
    compile, CompileContext, DefinitionError, GraphDefinition, GraphDefinitionExt,
};
use crate::graph as g;
use crate::management::DesiredInstance;

/// A persistent configuration store's claims.
fn persistent() -> InstanceClaims {
    InstanceClaims::new().providing(Claim::component(Capability::ConfigurationPersistence))
}

/// A host with a persistent configuration store, a temporary directory
/// and child instances: every scope requirement that is not the subject of
/// a test is met.
fn host() -> HostFacts {
    HostFacts::new()
        .with_configuration_store(persistent())
        .with_temporary_directory(Path::new("/drasi/tmp"))
        .with_child_instances(true)
}

fn compiled(text: &str, host: &HostFacts) -> Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap_or_else(|error| panic!("{error}"));
    let (factories, providers) = (factories(), providers());
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(host);
    compile(&definition, &context)
}

/// Compiles `text` and matches the whole state it describes.
fn matched(text: &str, host: &HostFacts) -> Result<DesiredInstance, DefinitionError> {
    let desired = compiled(text, host)?;
    let (factories, providers) = (factories(), providers());
    check_configuration(&desired, &CheckContext::new(&factories, &providers, host))?;
    Ok(desired)
}

/// The message refusing `text` at `location`, which names `rule`; fails
/// listing every problem otherwise.
#[track_caller]
fn refused(text: &str, host: &HostFacts, location: &str, rule: &str) -> String {
    let error = matched(text, host).expect_err("the definition is refused");
    let issue = error
        .at(location)
        .unwrap_or_else(|| panic!("no problem at `{location}`; the problems are:\n{error}"));
    assert!(
        issue.message.contains(&format!("[{rule}]")),
        "`{location}` does not name [{rule}]: {}",
        issue.message
    );
    issue.message.clone()
}

#[track_caller]
fn accepted(text: &str, host: &HostFacts) -> DesiredInstance {
    matched(text, host).unwrap_or_else(|error| panic!("{error}"))
}

const STORES: &str =
    "stateStores:\n  main: {kind: test.state-store/indexes, config: {path: /data}}\n";

// --- (a) Connection ------------------------------------------------------

/// M1.a; finding 1: a subscriber that keeps its state in a persistent store
/// cannot restart from a producer that numbers its changes again in each
/// process.
#[test]
fn finding_01_persistent_reader_of_a_process_local_source() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  counter: {{kind: test.source/feed}}\ncontinuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, stateStore: main, inputs: [counter]}}\n"
    );
    let message = refused(&text, &host(), "continuousModels.q.inputs[0].from", "M1.a");
    assert!(
        message.contains("`q` requires `restartableOutput` of `counter`"),
        "{message}"
    );
    assert!(
        message.contains("keep `q` on a volatile store"),
        "{message}"
    );
    // A restartable producer, or the subscriber on a volatile store, is accepted.
    accepted(
        &text.replace("test.source/feed", "test.source/restartable"),
        &host(),
    );
    accepted(&text.replace(", stateStore: main", ""), &host());
}

/// M1.a through a persistent lossless channel: a `qos` pipe on a store that
/// provides `persistence` restarts a subscriber of any producer.
#[test]
fn a_persistent_lossless_channel_restarts_a_persistent_reader() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  counter: {{kind: test.source/feed}}\ncontinuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, stateStore: main, inputs: [{{from: counter, pipe: {{kind: qos, stateStore: main, capacity: 8}}}}]}}\n"
    );
    accepted(&text, &host());
    // A channel that drops its oldest entries is lossy.
    refused(
        &text.replace("capacity: 8}", "capacity: 8, retention: pruneOldest}"),
        &host(),
        "continuousModels.q.inputs[0].from",
        "M1.a",
    );
}

/// M1.b: an at-least-once keyed input needs a producer identity.
#[test]
fn a_keyed_input_requires_an_output_identity() {
    let text = "version: 1\nsources:\n  counter: {kind: test.source/feed}\nreactions:\n  r: {kind: test.reaction/keyed, inputs: [counter]}\n";
    let message = refused(text, &host(), "reactions.r.inputs[0].from", "M1.b");
    assert!(message.contains("no output identity"), "{message}");
    accepted(
        "version: 1\ncontinuousModels:\n  q: {kind: test.continuous-model/durable-subscriber}\nreactions:\n  r: {kind: test.reaction/keyed, inputs: [q]}\n",
        &host(),
    );
}

/// M1.c; finding 13: exactly-once behind a volatile producer.
#[test]
fn finding_13_exactly_once_behind_a_volatile_producer() {
    let text = format!(
        "version: 1\n{STORES}continuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber}}\nreactions:\n  r: {{kind: test.reaction/keyed, config: {{exactlyOnce: true}}, inputs: [q]}}\n"
    );
    let message = refused(&text, &host(), "reactions.r.inputs[0].from", "M1.c");
    assert!(message.contains("`outputIdentity(durable)`"), "{message}");
    assert!(
        message.contains("deliveryGuarantee: atLeastOnce"),
        "{message}"
    );
    // On a persistent store the producer's output has a durable identity
    // and replays.
    accepted(
        &text.replace(
            "test.continuous-model/durable-subscriber}",
            "test.continuous-model/durable-subscriber, stateStore: main}",
        ),
        &host(),
    );
}

/// M1.c: a producer's replay sends again only what it has not confirmed, so
/// it cannot restore an entry a lossy pipe dropped after accepting it. An
/// exactly-once input behind such a pipe is refused at the pipe.
#[test]
fn exactly_once_is_refused_behind_a_pipe_that_can_drop_entries() {
    let text = format!(
        "version: 1\n{STORES}continuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, stateStore: main}}\nreactions:\n  r: {{kind: test.reaction/keyed, config: {{exactlyOnce: true}}, inputs: [{{from: q, pipe: {{kind: bounded, capacity: 8}}}}]}}\n"
    );
    accepted(&text, &host());
    let message = refused(
        &text.replace(
            "{kind: bounded, capacity: 8}",
            "{kind: broadcast, capacity: 8}",
        ),
        &host(),
        "reactions.r.inputs[0].pipe",
        "M1.c",
    );
    assert!(
        message.contains("can drop entries") && message.contains("lossless pipe"),
        "{message}"
    );
}

/// M1.d; finding 20: `initialState: true` of a producer with no state lane
/// is refused rather than silently dropped.
#[test]
fn finding_20_initial_state_with_no_lane() {
    let text = "version: 1\nsources:\n  feed: {kind: test.source/feed}\ncontinuousModels:\n  t: {kind: test.continuous-model/model, inputs: [{from: feed, initialState: true}]}\n";
    let message = refused(
        text,
        &host(),
        "continuousModels.t.inputs[0].initialState",
        "M1.d",
    );
    assert!(message.contains("`startingState`"), "{message}");
    // A producer with a state lane gives starting state.
    let desired = accepted(
        &text.replace("test.source/feed", "test.source/source"),
        &host(),
    );
    assert_eq!(
        crate::definition::fixtures::relationship(&desired, "feed", "t")
            .policy
            .initial_state,
        Some(true)
    );
}

/// M1.d through a relay: a stateless continuous model that relays its input's
/// starting state gives it only when its input's producer does, over any
/// number of relays; whether or not the subscriber's input is a state lane
/// (matched when the state is matched, or when its inputs are compiled).
#[test]
fn a_relay_gives_starting_state_only_when_its_input_does() {
    let reader =
        "  t: {kind: test.continuous-model/model, inputs: [{from: last, initialState: true}]}\n";
    let relays = |producer: &str, relay: &str, hops: usize| {
        let mut text =
            format!("version: 1\nsources:\n  feed: {{kind: {producer}}}\ncontinuousModels:\n");
        let mut from = "feed".to_owned();
        for hop in 1..=hops {
            let name = if hop == hops {
                "last".to_owned()
            } else {
                format!("r{hop}")
            };
            text.push_str(&format!("  {name}: {{kind: {relay}, inputs: [{from}]}}\n"));
            from = name;
        }
        text + reader
    };
    for (relay, hops) in [
        ("test.continuous-model/relay", 1),
        ("test.continuous-model/relay", 2),
        ("test.continuous-model/lane-relay", 1),
        ("test.continuous-model/lane-relay", 2),
    ] {
        let relays = |producer: &str, hops: usize| relays(producer, relay, hops);
        // A source with a state lane gives starting state through each relay.
        let desired = accepted(&relays("test.source/source", hops), &host());
        // A relay with a state lane hands it to its subscriber on the lane.
        assert_eq!(
            crate::definition::fixtures::relationship(&desired, "last", "t")
                .policy
                .initial_state,
            (relay == "test.continuous-model/lane-relay").then_some(true)
        );
        // A source without one breaks the relay, however far.
        let message = refused(
            &relays("test.source/feed", hops),
            &host(),
            "continuousModels.t.inputs[0].initialState",
            "M1.d",
        );
        // The producer the last relay reads gives none.
        let read = if hops == 1 { "feed" } else { "r1" };
        assert!(
            message.contains("relays its input's starting state")
                && message.contains(&format!("reads `{read}`, which gives none")),
            "{message}"
        );
    }
    // The relay itself is not refused: only the subscriber that asks for
    // starting state is.
    let error = matched(
        &relays("test.source/feed", "test.continuous-model/relay", 2),
        &host(),
    )
    .expect_err("refused");
    assert_eq!(error.issues.len(), 1, "{error}");
}

/// The state of `relay` relays `last` and `r1` with a subscriber `t` that asks
/// `last` for starting state, `r1` reading `feed`, which gives it; `other`
/// gives none.
fn relayed_state(relay: &str) -> DesiredInstance {
    accepted(
        &format!(
            "version: 1\nsources:\n  feed: {{kind: test.source/source}}\n  other: {{kind: test.source/feed}}\ncontinuousModels:\n  r1: {{kind: {relay}, inputs: [feed]}}\n  last: {{kind: {relay}, inputs: [r1]}}\n  t: {{kind: test.continuous-model/model, inputs: [{{from: last, initialState: true}}]}}\n"
        ),
        &host(),
    )
}

/// Merges `text` into `current` and matches the whole resulting state.
fn merged(current: &DesiredInstance, text: &str) -> Result<DesiredInstance, DefinitionError> {
    let host = host();
    let (factories, providers) = (factories(), providers());
    let definition = GraphDefinition::from_yaml(text).unwrap_or_else(|error| panic!("{error}"));
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(&host)
        .with_current(current);
    let mut ids = g::ComponentIds::for_request(false, None);
    let compiled = crate::definition::compile_merge(&definition, &context, &mut ids)?;
    let desired = crate::management::apply::overlay(current, compiled)
        .normalized()
        .unwrap();
    check_configuration(
        &desired,
        &CheckContext::new(&factories, &providers, &host).with_current(current),
    )?;
    Ok(desired)
}

/// M1.d through a relay a merge keeps: the merge rewrites the subscriber and
/// the relay's own producer `r1`, which now reads a producer that gives no
/// starting state; `last`, which the merge keeps, is followed to it.
#[test]
fn a_relay_a_merge_keeps_is_followed_to_its_changed_producer() {
    let current = relayed_state("test.continuous-model/relay");
    let reader =
        "  t: {kind: test.continuous-model/model, inputs: [{from: last, initialState: true}]}\n";
    merged(
        &current,
        &format!(
            "version: 1\ncontinuousModels:\n  r1: {{kind: test.continuous-model/relay, inputs: [feed]}}\n{reader}"
        ),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let error = merged(
        &current,
        &format!(
            "version: 1\ncontinuousModels:\n  r1: {{kind: test.continuous-model/relay, inputs: [other]}}\n{reader}"
        ),
    )
    .expect_err("the kept relay gives no starting state");
    assert_eq!(error.issues.len(), 1, "{error}");
    let issue = error
        .at("continuousModels.t.inputs[0].initialState")
        .unwrap_or_else(|| panic!("{error}"));
    assert!(
        issue
            .message
            .contains("relays its input's starting state, but its input `in` reads `r1`"),
        "{}",
        issue.message
    );
}

/// M1.d through a relay and a subscriber a merge both keeps, with or without a
/// state lane: the merge changes only the relay's producer, and the whole
/// resulting state is matched, so the kept subscriber is refused. Without a
/// lane the connection does not say that the subscriber asks for starting
/// state; its configuration record does.
#[test]
fn a_merge_that_breaks_a_kept_relay_refuses_its_kept_reader() {
    for relay in ["test.continuous-model/lane-relay", "test.continuous-model/relay"] {
        let current = relayed_state(relay);
        merged(
            &current,
            &format!("version: 1\ncontinuousModels:\n  r1: {{kind: {relay}, inputs: [feed]}}\n"),
        )
        .unwrap_or_else(|error| panic!("{relay}: {error}"));
        let error = merged(
            &current,
            &format!("version: 1\ncontinuousModels:\n  r1: {{kind: {relay}, inputs: [other]}}\n"),
        )
        .expect_err("the kept subscriber is refused");
        let issue = error
            .at("continuousModels.t.inputs[0].initialState")
            .unwrap_or_else(|| panic!("{relay}: {error}"));
        assert!(
            issue.message.contains("[M1.d]") && issue.message.contains("reads `r1`"),
            "{relay}: {}",
            issue.message
        );
    }
}

/// M1.d of a subscriber a merge keeps whose input the author wrote with
/// `initialState: true` on a connection without a state lane: a merge that
/// rewrites its producer as one that gives no starting state is refused at
/// the subscriber's `initialState`; one that gives it is accepted, and a subscriber
/// that did not write it is not asked.
#[test]
fn a_merge_that_rewrites_the_producer_of_a_kept_reader_matches_its_authored_initial_state() {
    let state = |input: &str| {
        accepted(
            &format!(
                "version: 1\nsources:\n  feed: {{kind: test.source/feed}}\ncontinuousModels:\n  last: {{kind: test.continuous-model/starting, config: {{starting: true}}, inputs: [feed]}}\n  t: {{kind: test.continuous-model/model, inputs: [{input}]}}\n"
            ),
            &host(),
        )
    };
    // The merge rewrites `last` to read a new source.
    let producer = |starting: bool| {
        format!(
            "version: 1\nsources:\n  fresh: {{kind: test.source/feed}}\ncontinuousModels:\n  last: {{kind: test.continuous-model/starting, config: {{starting: {starting}}}, inputs: [fresh]}}\n"
        )
    };
    let authored = state("{from: last, initialState: true}");
    let edge = crate::definition::fixtures::relationship(&authored, "last", "t");
    assert_eq!(edge.policy.initial_state, None, "no state lane");
    let t = &edge.definition.to.component;
    assert_eq!(
        authored.configuration.components[t].authored_initial_state,
        [edge.definition.clone()].into()
    );
    let error = merged(&authored, &producer(false)).expect_err("the kept subscriber is refused");
    assert_eq!(error.issues.len(), 1, "{error}");
    let issue = error
        .at("continuousModels.t.inputs[0].initialState")
        .unwrap_or_else(|| panic!("{error}"));
    assert!(
        issue.message.contains("[M1.d]")
            && issue
                .message
                .contains("`t` requires `startingState` of `last`"),
        "{}",
        issue.message
    );
    // The record survives the merge it is not part of.
    let kept = merged(&authored, &producer(true)).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        kept.configuration.components[t].authored_initial_state,
        [edge.definition.clone()].into()
    );
    merged(&state("last"), &producer(false)).unwrap_or_else(|error| panic!("{error}"));
}

/// M1.e: under `committedProcessing`, a stateful producer on the recovery
/// path publishes in its commit.
#[test]
fn committed_processing_requires_atomic_commit_along_the_path() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  feed: {{kind: test.source/restartable}}\ncontinuousModels:\n  m: {{kind: test.continuous-model/durable-subscriber, stateStore: main, publication: nonAtomic, inputs: [feed]}}\n  t: {{kind: test.continuous-model/durable-subscriber, stateStore: main, inputs: [m], recovery: {{guarantees: [committedProcessing]}}}}\n"
    );
    let message = refused(&text, &host(), "continuousModels.t.inputs[0].from", "M1.e");
    assert!(message.contains("`m`"), "{message}");
    accepted(&text.replace(", publication: nonAtomic", ""), &host());
}

/// R4 and the connection law: a producer that keeps its output until each
/// subscriber acknowledges it is read through a persistent connection.
#[test]
fn an_acknowledged_persistent_output_needs_a_persistent_connection() {
    // Applies only through declarations: `test.continuous-model/durable-subscriber`'s output
    // asks for no acknowledgement, so any pipe reads it.
    let text = format!(
        "version: 1\n{STORES}sources:\n  feed: {{kind: test.source/restartable}}\ncontinuousModels:\n  m: {{kind: test.continuous-model/durable-subscriber, stateStore: main, inputs: [feed]}}\nreactions:\n  r: {{kind: test.reaction/plain, inputs: [m]}}\n"
    );
    accepted(&text, &host());
}

// --- (b) Binding ---------------------------------------------------------

/// M1.h; finding 11: `delivery` and `admission` on a store without
/// `persistence`.
#[test]
fn finding_11_persistence_requested_of_a_volatile_store() {
    let delivery = "version: 1\nsources:\n  feed: {kind: test.source/restartable}\nreactions:\n  r: {kind: test.reaction/delivering, delivery: {maxStreams: 4, receiptsPerStream: 4}, inputs: [feed]}\n";
    let message = refused(delivery, &host(), "reactions.r.delivery", "M1.h");
    assert!(message.contains("its delivery tracking"), "{message}");
    accepted(
        &format!(
            "version: 1\n{STORES}sources:\n  feed: {{kind: test.source/restartable}}\nreactions:\n  r: {{kind: test.reaction/delivering, stateStore: main, delivery: {{maxStreams: 4, receiptsPerStream: 4}}, inputs: [feed]}}\n"
        ),
        &host(),
    );
    let admission =
        "version: 1\nsources:\n  orders: {kind: test.source/admitting, admission: {stateStore: memory}}\n";
    refused(
        admission,
        &host(),
        "sources.orders.admission.stateStore",
        "M1.h",
    );
    accepted(
        &format!("version: 1\n{STORES}sources:\n  orders: {{kind: test.source/admitting, admission: {{stateStore: main}}}}\n"),
        &host(),
    );
}

/// M1.h: the refusal of an admission journal names the store `admission`
/// names, not the component's own store.
#[test]
fn an_admission_refusal_names_the_journals_store() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  orders: {{kind: test.source/admitting, stateStore: main, admission: {{stateStore: memory}}}}\n"
    );
    let message = refused(
        &text,
        &host(),
        "sources.orders.admission.stateStore",
        "M1.h",
    );
    assert!(
        message.contains("store `memory` provides none"),
        "{message}"
    );
}

/// M1.h: a component requires a storage service of the store bound to its
/// slot. Every store kind provides both services, so only a store object
/// the program supplies can lack one.
#[test]
fn a_slot_requires_a_storage_service_of_its_store() {
    let model = "continuousModels:\n  q: {kind: test.continuous-model/indexed";
    // The memory store, a declared store and a temporary store provide
    // `indexedState`.
    accepted(&format!("version: 1\n{model}}}\n"), &host());
    accepted(
        &format!("version: 1\n{STORES}{model}, stateStore: main}}\n"),
        &host(),
    );
    accepted(
        &format!(
            "version: 1\nstateStores:\n  scratch: {{kind: test.state-store/temporary-indexes, temporary: true}}\n{model}, stateStore: scratch}}\n"
        ),
        &host(),
    );
    // An application store provides what its object declares.
    let text = format!(
        "version: 1\nstateStores:\n  shared: {{kind: drasi.state-store/application}}\n{model}, stateStore: shared}}\n"
    );
    let durability = drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART;
    accepted(
        &text,
        &host().with_application_store("shared", drasi_contracts::state_store_claims(durability)),
    );
    let key_value = vec![
        Claim::component(Capability::Persistence),
        Claim::component(Capability::KeyValueState),
    ];
    let message = refused(
        &text,
        &host().with_application_store("shared", key_value),
        "continuousModels.q.stateStore",
        "M1.h",
    );
    assert!(
        message.contains("`q` requires `indexedState` of its `processing`"),
        "{message}"
    );
    assert!(
        message.contains("name a store that provides `indexedState`"),
        "{message}"
    );
}

/// M1.h: delivery tracking keeps its ledger by key, and a durable journal is
/// kept in its store's indexes. Only a store object the program supplies can
/// lack a storage service.
#[test]
fn delivery_tracking_and_journals_require_a_storage_service_of_their_store() {
    const SHARED: &str = "stateStores:\n  shared: {kind: drasi.state-store/application}\n";
    let persistence = Claim::component(Capability::Persistence);
    let key_value = vec![persistence.clone(), Claim::component(Capability::KeyValueState)];
    let indexed = vec![persistence, Claim::component(Capability::IndexedState)];
    let store = |claims: &[Claim]| host().with_application_store("shared", claims.to_vec());

    let delivery = format!(
        "version: 1\n{SHARED}sources:\n  feed: {{kind: test.source/restartable}}\nreactions:\n  r: {{kind: test.reaction/delivering, stateStore: shared, delivery: {{maxStreams: 4, receiptsPerStream: 4}}, inputs: [feed]}}\n"
    );
    accepted(&delivery, &store(&key_value));
    let message = refused(&delivery, &store(&indexed), "reactions.r.delivery", "M1.h");
    assert!(
        message.contains("requires `keyValueState` of its delivery tracking"),
        "{message}"
    );
    // A slot that requires two capabilities reports only the one its store
    // does not provide.
    let volatile = store(&drasi_contracts::state_services());
    let error = matched(&delivery, &volatile).expect_err("the definition is refused");
    assert_eq!(error.issues.len(), 1, "{error}");
    assert!(
        error.issues[0]
            .message
            .contains("requires `persistence` of its delivery tracking"),
        "{error}"
    );

    let admission = format!(
        "version: 1\n{SHARED}sources:\n  orders: {{kind: test.source/admitting, admission: {{stateStore: shared}}}}\n"
    );
    accepted(&admission, &store(&indexed));
    let message = refused(
        &admission,
        &store(&key_value),
        "sources.orders.admission.stateStore",
        "M1.h",
    );
    assert!(
        message.contains("requires `indexedState` of its store"),
        "{message}"
    );

    let pipe = format!(
        "version: 1\n{SHARED}sources:\n  feed: {{kind: test.source/claiming}}\ncontinuousModels:\n  r: {{kind: test.continuous-model/passthrough, inputs: [{{from: feed, pipe: {{kind: qos, stateStore: shared, capacity: 8}}}}]}}\n"
    );
    accepted(&pipe, &store(&indexed));
    let message = refused(
        &pipe,
        &store(&key_value),
        "continuousModels.r.inputs[0].pipe.stateStore",
        "M1.h",
    );
    assert!(
        message.contains("requires `indexedState` of its store"),
        "{message}"
    );
}

#[test]
fn a_declared_query_checks_its_process_local_and_custom_store_claims() {
    let host = HostFacts::new();
    let mut desired = compiled("version: 1\n", &host).unwrap();
    let factory = g::test_query_factory();
    let id = g::ComponentId::generate();
    let resource = g::ResourceId::try_new("query-store").unwrap();
    let mut specification = factory
        .specification_from_config(
            id,
            g::ConfigurationValue::Literal(serde_json::json!({
                "query": "MATCH (n) RETURN n",
                "stream": "out"
            })),
        )
        .unwrap();
    specification
        .dependencies
        .insert("indexes".into(), vec![resource.clone()]);
    desired.topology.components.push(g::DesiredComponent {
        name: crate::ComponentName::try_new("declared").unwrap(),
        descriptor: specification.descriptor.clone(),
        role: g::ComponentRole::ContinuousModel,
        completion: None,
        streams: Default::default(),
        lifecycle: Default::default(),
        input_merge: Default::default(),
        construction: g::ComponentConstruction::Factory(specification),
    });
    let mut factories = factories();
    factories.register(factory).unwrap();
    let providers = providers();
    let valid = [(resource.clone(), drasi_contracts::state_services().to_vec())]
        .into_iter()
        .collect();
    let invalid = [(
        resource.clone(),
        vec![Claim::component(Capability::KeyValueState)],
    )]
    .into_iter()
    .collect();
    for entry in [
        None,
        Some(g::ResourceEntry::custom("test.integration/store", serde_json::json!({})).unwrap()),
    ] {
        desired.topology.resource_configurations = entry
            .into_iter()
            .map(|entry| (resource.clone(), entry))
            .collect();
        check_configuration(&desired, &CheckContext::new(&factories, &providers, &host)).unwrap();
        let context = CheckContext::new(&factories, &providers, &host).with_resources(&valid);
        check_configuration(&desired, &context).unwrap();

        let context = CheckContext::new(&factories, &providers, &host).with_resources(&invalid);
        let error = check_configuration(&desired, &context).unwrap_err();
        let issue = error
            .at("continuousModels.declared.stateStore")
            .unwrap_or_else(|| panic!("{error}"));
        assert!(
            issue
                .message
                .contains("requires `indexedState` of its `indexes`"),
            "{error}"
        );
        assert!(issue.message.contains("[M1.h]"), "{error}");

        if desired
            .topology
            .resource_configurations
            .contains_key(&resource)
        {
            let mut changed = desired.clone();
            changed.topology.resource_configurations.insert(
                resource.clone(),
                g::ResourceEntry::custom(
                    "test.integration/store",
                    serde_json::json!({"revision": 2}),
                )
                .unwrap(),
            );
            // The old handle cannot describe a replacement recipe.
            let context = CheckContext::new(&factories, &providers, &host)
                .with_current(&desired)
                .with_resources(&invalid);
            check_configuration(&changed, &context).unwrap();
        }
    }
}

#[test]
fn a_shared_storage_group_checks_its_registered_store_claims() {
    let resource = g::ResourceId::try_new("shared-group").unwrap();
    let mut desired = compiled("version: 1\n", &HostFacts::new()).unwrap();
    desired.topology.resource_configurations.insert(
        resource,
        g::ResourceEntry::SharedStorage {
            provider: "shared".into(),
            component: g::ComponentId::generate(),
        },
    );
    let factories = factories();
    let providers = providers();
    let host = HostFacts::new()
        .with_application_store("shared", vec![Claim::component(Capability::KeyValueState)]);
    let error = check_configuration(&desired, &CheckContext::new(&factories, &providers, &host))
        .unwrap_err();
    let issue = error
        .at("resources.shared-group")
        .unwrap_or_else(|| panic!("{error}"));
    assert!(
        issue
            .message
            .contains("shared storage requires `indexedState`"),
        "{error}"
    );
    assert!(issue.message.contains("[M1.h]"), "{error}");

    let host = HostFacts::new()
        .with_application_store("shared", drasi_contracts::state_services().to_vec());
    check_configuration(&desired, &CheckContext::new(&factories, &providers, &host)).unwrap();
}

/// M1.h: a `qos` pipe's replay `recovery` keeps receipts in its channel.
#[test]
fn qos_replay_recovery_requires_a_persistent_channel() {
    let text = "version: 1\nstateStores:\n  scratch: {kind: test.state-store/volatile-indexes}\nsources:\n  feed: {kind: test.source/claiming}\ncontinuousModels:\n  r: {kind: test.continuous-model/passthrough, inputs: [{from: feed, pipe: {kind: qos, stateStore: scratch, capacity: 8, recovery: {kind: replay, receiptCapacity: 4}}}]}\n";
    refused(
        text,
        &host(),
        "continuousModels.r.inputs[0].pipe.stateStore",
        "M1.h",
    );
    accepted(
        &text.replace(
            "scratch: {kind: test.state-store/volatile-indexes}",
            "scratch: {kind: test.state-store/indexes, config: {path: /data}}",
        ),
        &host(),
    );
}

/// M1.o: a `qos` pipe's replay `recovery` receives its producer's outputs
/// again by their identity, so the producer's output identity must be
/// durable. A restartable producer without one, a producer with none and a
/// volatile one are refused at `pipe.recovery`, naming what they provide.
#[test]
fn qos_replay_recovery_requires_a_durable_producer_identity() {
    const RECOVERY: &str = ", recovery: {kind: replay, receiptCapacity: 4}";
    let read = |producer: &str| {
        format!(
            "  r: {{kind: test.continuous-model/passthrough, inputs: [{{from: {producer}, pipe: {{kind: qos, stateStore: main, capacity: 8{RECOVERY}}}}}]}}\n"
        )
    };
    let source = |kind: &str| {
        format!(
            "version: 1\n{STORES}sources:\n  feed: {{kind: {kind}}}\ncontinuousModels:\n{}",
            read("feed")
        )
    };
    // A volatile producer: a subscriber without its store gives a volatile identity.
    let volatile = format!(
        "version: 1\n{STORES}sources:\n  counter: {{kind: test.source/feed}}\ncontinuousModels:\n  feed: {{kind: test.continuous-model/durable-subscriber, inputs: [counter]}}\n{}",
        read("feed")
    );
    for (text, provided) in [
        (
            source("test.source/restartable"),
            "provides no output identity",
        ),
        (source("test.source/feed"), "provides no output identity"),
        (volatile, "provides only `outputIdentity(volatile)`"),
    ] {
        let message = refused(
            &text,
            &host(),
            "continuousModels.r.inputs[0].pipe.recovery",
            "M1.o",
        );
        assert!(
            message.contains("requires `outputIdentity(durable)` of `feed`")
                && message.contains(provided),
            "{message}"
        );
    }
    accepted(&source("test.source/claiming"), &host());
    // Without `recovery` nothing is asked of the producer's identity.
    accepted(&source("test.source/feed").replace(RECOVERY, ""), &host());
}

// --- (c) Scope -----------------------------------------------------------

/// M1.i; the 9 December decision: persistent data with a memory
/// configuration store and no authored `id`.
#[test]
fn persistent_data_needs_stable_component_ids() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  feed: {{kind: test.source/restartable}}\ncontinuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, stateStore: main, inputs: [feed]}}\n"
    );
    let memory = HostFacts::new();
    let message = refused(&text, &memory, "continuousModels.q.stateStore", "M1.i");
    assert!(
        message.contains("predictable component IDs are off"),
        "{message}"
    );
    assert!(message.contains("give `q` an `id`"), "{message}");
    // A persistent configuration store, or an authored `id`, gives stable
    // IDs.
    accepted(&text, &host());
    accepted(
        &format!("instance:\n  allowExternalComponentIds: true\n{text}").replace(
            "q: {kind",
            "q: {id: 00000000-0000-4000-8000-0000000000aa, kind",
        ),
        &memory,
    );
}

/// M1.i asks the effective store: a store a component takes from
/// `defaults.stateStore` (for every section, or for its role) keeps its data as
/// one it names does, and the refusal is at the default it took.
#[test]
fn persistent_data_through_defaults_needs_stable_component_ids() {
    let memory = HostFacts::new();
    for (defaults, location) in [
        ("defaults:\n  stateStore: main\n", "defaults.stateStore"),
        (
            "defaults:\n  stateStore:\n    continuousModels: main\n",
            "defaults.stateStore.continuousModels",
        ),
    ] {
        let text = format!(
            "version: 1\n{defaults}{STORES}sources:\n  feed: {{kind: test.source/restartable}}\ncontinuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, inputs: [feed]}}\n"
        );
        let message = refused(&text, &memory, location, "M1.i");
        assert!(message.contains("`q` keeps data in `main`"), "{message}");
        accepted(&text, &host());
        let mut predictable = memory.clone();
        predictable.predictable_component_ids = true;
        accepted(&text, &predictable);
    }
}

/// M1.i: a kind that always requires `configurationPersistence` is refused
/// at its `kind` before its configuration is matched.
#[test]
fn a_kind_that_always_requires_configuration_persistence_is_refused_at_its_kind() {
    let text = "version: 1\nsources:\n  c: {kind: test.source/config-bound}\n";
    let message = refused(text, &HostFacts::new(), "sources.c.kind", "M1.i");
    assert!(
        message.contains("always requires `configurationPersistence`"),
        "{message}"
    );
    accepted(text, &host());
}

/// M1.k, `graph_topology.qnt` T2: the state without its only secret store
/// is not refused for the references that used it; they wait for the
/// store they name.
#[test]
fn removing_the_only_secret_store_leaves_the_references_that_used_it_waiting() {
    let text = "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s, key: '${secret:k}'}}\nsources:\n  db: {kind: test.source/source, config: {password: '${secret:db}'}}\n";
    let mut desired = compiled(&text.replace(", key: '${secret:k}'", ""), &host())
        .unwrap_or_else(|error| panic!("{error}"));
    let (factories, providers) = (factories(), providers());
    let host = host();
    let context = CheckContext::new(&factories, &providers, &host);
    check_configuration(&desired, &context).unwrap();
    // The whole state without the secret store and its entry.
    desired
        .providers
        .retain(|provider| provider.name != "vault");
    desired
        .topology
        .resources
        .retain(|resource| resource.purpose != g::ResourcePurpose::SecretStore);
    check_configuration(&desired, &context).unwrap_or_else(|error| panic!("{error}"));
}

/// M1.l, `graph_topology.qnt` T2 (`ScopeNotProvided`): a kind that requires
/// `identity` of its scope is not refused when the scope has no identity
/// provider. It waits for one, or for the one its entry names.
#[test]
fn identity_is_asked_of_the_scope() {
    let scope = |desired: &DesiredInstance| {
        let id = desired
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == "s")
            .map(|component| component.descriptor.id().clone())
            .expect("s");
        desired
            .configuration
            .components
            .get(&id)
            .map(|record| record.awaiting.scope.clone())
            .unwrap_or_default()
    };
    let waiting = accepted(
        "version: 1\nsources:\n  s: {kind: test.source/needs-identity}\n",
        &host(),
    );
    assert_eq!(
        scope(&waiting),
        [crate::definition::ResourceRole::IdentityProvider].into()
    );
    // The entry names `azure`, which is absent: it waits for that one only.
    let named = accepted(
        "version: 1\nsources:\n  s: {kind: test.source/needs-identity, identity: azure}\n",
        &host(),
    );
    assert!(scope(&named).is_empty());
    let declared = accepted(
        "version: 1\nidentityProviders:\n  azure: {kind: test.identity-provider/identity}\nsources:\n  s: {kind: test.source/needs-identity, identity: azure}\n",
        &host(),
    );
    assert!(scope(&declared).is_empty());
}

/// `graph_topology.qnt` T2 (`environment`): the one answer to "does this
/// scope have `secrets` / `identity`". A declared store or provider counts
/// in the scopes that see it (an isolation group sees no application object
/// and no host's own provider), a resource that no declaration gives counts
/// in every scope, and the `${env:...}` resource is no secret store.
#[test]
fn a_scope_has_secrets_and_identity_from_the_stores_and_providers_it_sees() {
    use super::{scope_resources, Scope};
    use crate::definition::CONFIGURATION_RESOURCE;
    let has = |scope: &Scope, desired: &DesiredInstance| {
        scope_resources(scope, &desired.providers, &desired.topology.resources)
    };
    let group = Scope::Group("gpu".into());
    let both: std::collections::BTreeSet<Capability> =
        [Capability::Secrets, Capability::Identity].into();

    let mut desired = compiled(
        "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s}}\nidentityProviders:\n  corp: {kind: drasi.identity-provider/application}\nsources:\n  s: {kind: test.source/source, config: {password: '${env:PASSWORD}'}}\n",
        &host(),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert!(desired
        .topology
        .resources
        .iter()
        .any(|resource| resource.id.as_str() == CONFIGURATION_RESOURCE
            && resource.purpose == g::ResourcePurpose::SecretStore));
    assert_eq!(has(&Scope::Author, &desired), both);
    assert_eq!(has(&Scope::Owner("host".into()), &desired), both);
    // The group does not see the application provider `corp`.
    assert_eq!(has(&group, &desired), [Capability::Secrets].into());

    // A host's own store is in its owner's scope only.
    for provider in &mut desired.providers {
        provider.owner = Some("host".into());
    }
    assert!(has(&Scope::Author, &desired).is_empty());
    assert!(has(&group, &desired).is_empty());
    assert_eq!(has(&Scope::Owner("host".into()), &desired), both);
    assert!(has(&Scope::Owner("other".into()), &desired).is_empty());

    // With no declaration, the resources the program gave count everywhere;
    // the `${env:...}` resource never does.
    desired.providers.clear();
    assert_eq!(has(&group, &desired), both);
    desired
        .topology
        .resources
        .retain(|resource| resource.id.as_str() == CONFIGURATION_RESOURCE);
    assert_eq!(desired.topology.resources.len(), 1);
    for scope in [Scope::Author, Scope::Owner("host".into()), group] {
        assert!(has(&scope, &desired).is_empty(), "{scope:?}");
    }
}

/// `graph_topology.qnt` T2: the compiler's wait for the scope's secret store
/// or identity provider and the check at a build give the same answer, in
/// the instance's own scope and in an isolation group's: a component waits
/// exactly when its build would be refused.
#[test]
fn the_wait_for_the_scopes_secret_store_or_identity_provider_is_the_checks_answer() {
    use crate::definition::ResourceRole;
    let roles = [
        (
            ResourceRole::SecretStore,
            "test.source/needs-secrets",
            "secretStores:\n  vault: {kind: drasi.secret-store/application}\n",
            "secretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /s}}\n",
        ),
        (
            ResourceRole::IdentityProvider,
            "test.source/needs-identity",
            "identityProviders:\n  corp: {kind: drasi.identity-provider/application}\n",
            "identityProviders:\n  corp: {kind: test.identity-provider/identity}\n",
        ),
    ];
    // An `${env:...}` value is read through the `configuration` resource,
    // which is no secret store.
    let env = "  db: {kind: test.source/source, config: {password: '${env:PASSWORD}'}}\n";
    let (factories, providers) = (factories(), providers());
    let host = host();
    let context = CheckContext::new(&factories, &providers, &host);
    for (role, kind, application, factory) in roles {
        let cases = [
            ("", "", "", true),
            ("", ", isolation: gpu", "", true),
            ("", "", env, true),
            ("", ", isolation: gpu", env, true),
            (application, "", "", false),
            // A child instance has no application objects: the group's
            // scope has none.
            (application, ", isolation: gpu", "", true),
            (factory, "", "", false),
            (factory, ", isolation: gpu", "", false),
        ];
        for (declared, placed, more, waits) in cases {
            let text = format!(
                "version: 1\nisolation:\n  gpu: {{}}\n{declared}sources:\n  s: {{kind: {kind}{placed}}}\n{more}"
            );
            let desired = accepted(&text, &host);
            let id = desired
                .topology
                .components
                .iter()
                .find(|component| component.name.as_str() == "s")
                .map(|component| component.descriptor.id().clone())
                .expect("s");
            let waiting = desired
                .configuration
                .components
                .get(&id)
                .is_some_and(|record| record.awaiting.scope.contains(&role));
            let declaration = super::stored_declaration(&desired, &context, &id).expect("declared");
            let built = super::check_build(&desired, &context, &id, &declaration);
            assert_eq!(waiting, waits, "{text}");
            assert_eq!(built.is_err(), waits, "{text}: {built:?}");
        }
    }
}

/// M1.m; finding 16: a temporary store provides no `persistence` and
/// requires the instance's temporary directory.
#[test]
fn finding_16_temporary_store_requires_temporary_storage_and_provides_no_persistence() {
    let text = "version: 1\nstateStores:\n  scratch: {kind: test.state-store/temporary-indexes, temporary: true}\nsources:\n  feed: {kind: test.source/feed}\ncontinuousModels:\n  q: {kind: test.continuous-model/durable-subscriber, stateStore: scratch, inputs: [feed]}\n";
    refused(
        text,
        &HostFacts::new()
            .with_configuration_store(persistent())
            .with_child_instances(true),
        "stateStores.scratch.temporary",
        "M1.m",
    );
    // With the directory it is accepted, and a persistent subscriber of a
    // process-local source on it is not refused: it keeps no persistent
    // state.
    accepted(text, &host());
}

// --- Relational rules -------------------------------------------------------

/// R1; finding 6: an explicit `requiresRunning` subscriber of a producer that
/// starts after its subscribers never starts.
#[test]
fn finding_06_activation_deadlocks() {
    let text = "version: 1\nsources:\n  s: {kind: test.source/after-subscribers}\ncontinuousModels:\n  t: {kind: test.continuous-model/model, inputs: [{from: s, policy: {activation: requiresRunning}}]}\n";
    let message = refused(
        text,
        &host(),
        "continuousModels.t.inputs[0].policy.activation",
        "R1",
    );
    assert!(
        message.contains("`t`") && message.contains("`s`"),
        "{message}"
    );
    // The default activation follows the declaration: the subscriber does not
    // wait for the producer.
    let desired = accepted(
        &text.replace(", policy: {activation: requiresRunning}", ""),
        &host(),
    );
    assert_eq!(
        crate::definition::fixtures::relationship(&desired, "s", "t")
            .policy
            .activation,
        g::ActivationCoupling::Independent
    );
}

/// R1: a source with an attached paired provider starts after its subscribers
/// (a graph fact DrasiLib derives), so its subscribers do not wait for it.
#[test]
fn a_paired_provider_makes_its_source_start_after_its_readers() {
    let text = "version: 1\nsources:\n  s: {kind: test.source/coordinated, bootstrap: {provider: p}}\nbootstrapProviders:\n  p: {kind: test.bootstrap-provider/paired-provider}\ncontinuousModels:\n  t: {kind: test.continuous-model/model, inputs: [s]}\n";
    let desired = accepted(text, &host());
    assert_eq!(
        crate::definition::fixtures::relationship(&desired, "s", "t")
            .policy
            .activation,
        g::ActivationCoupling::Independent
    );
}

/// R7: the plugin's own rule lands at the setting it names; a claim
/// outside the kind's lists is a defect reported at `kind`.
#[test]
fn a_plugins_own_rule_and_a_defective_declaration() {
    let message = refused(
        "version: 1\nsources:\n  c: {kind: test.source/claiming, config: {refuse: true}}\n",
        &host(),
        "sources.c.config.refuse",
        "R7",
    );
    assert!(message.starts_with("is refused"), "{message}");
    let error = matched(
        "version: 1\nsources:\n  d: {kind: test.source/defective}\n",
        &host(),
    )
    .unwrap_err();
    let message = &error.at("sources.d.kind").expect("a defect").message;
    assert!(message.contains("`secrets` at the component"), "{message}");
}

/// R7 for a store and a secret store: its kind's own rules and declaration
/// land at the setting they name, instead of leaving what the store provides
/// unknown or the refusal to the Host.
#[test]
fn a_store_kinds_own_rule_lands_at_its_setting() {
    let message = refused(
        "version: 1\nstateStores:\n  main: {kind: test.state-store/indexes, config: {path: /refused}}\n",
        &host(),
        "stateStores.main.config.path",
        "R7",
    );
    assert!(message.contains("cannot use"), "{message}");
    accepted(&format!("version: 1\n{STORES}"), &host());
    let message = refused(
        "version: 1\nsecretStores:\n  vault: {kind: test.secret-store/secrets, config: {path: /refused, key: \"${env:VAULT_KEY}\"}}\n",
        &host(),
        "secretStores.vault.config.path",
        "R7",
    );
    assert!(message.contains("cannot read"), "{message}");
}

/// R7 is asked only of what a change adds or updates.
#[test]
fn an_unchanged_component_is_not_declared_again() {
    let text = "version: 1\nsources:\n  d: {kind: test.source/defective}\n";
    let current = compiled(text, &host()).unwrap();
    let (factories, providers) = (factories(), providers());
    let host = host();
    let context = CheckContext::new(&factories, &providers, &host).with_current(&current);
    assert!(check_configuration(&current, &context).is_ok());
}

/// M1.j: a persistent configuration store requires every component to be
/// reconstructible; an object the program built is not, and is refused at
/// its entry (a definition cannot write one, so the state is given whole).
#[test]
fn persistent_configuration_requires_reconstructible_components() {
    let mut desired = accepted(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\n",
        &host(),
    );
    let mut object = desired.topology.components[0].clone();
    object.name = g::ComponentName::try_new("object").unwrap();
    object.descriptor = g::ComponentDescriptor::try_new(
        g::ComponentId::generate(),
        object.descriptor.ports().to_vec(),
    )
    .unwrap();
    object.construction = g::ComponentConstruction::External {
        binding: g::BindingToken::generate(),
    };
    desired.topology.components.push(object);
    let (factories, providers) = (factories(), providers());
    let error = check_configuration(
        &desired,
        &CheckContext::new(&factories, &providers, &host()),
    )
    .unwrap_err();
    let message = &error
        .at("sources.object")
        .expect("refused at its entry")
        .message;
    assert!(message.contains("[M1.j]"), "{message}");
    // A memory configuration store asks for no reconstruction.
    let memory = HostFacts::new()
        .with_temporary_directory(Path::new("/drasi/tmp"))
        .with_child_instances(true);
    assert!(check_configuration(
        &desired,
        &CheckContext::new(&factories, &providers, &memory)
    )
    .is_ok());
}

/// A kept declaration is reused only for the same values: the same check
/// asks no factory again, and a changed setting is asked again and refused.
#[test]
fn kept_declarations_are_reused_only_for_the_same_values() {
    let (factories, providers) = (factories(), providers());
    let host = host();
    let declarations = super::Declarations::default();
    let context = CheckContext::new(&factories, &providers, &host).with_declarations(&declarations);
    let kept = || declarations.0.lock().unwrap().clone();
    let accepted = compiled(
        "version: 1\nsources:\n  c: {kind: test.source/claiming, config: {refuse: false}}\n",
        &host,
    )
    .unwrap();
    check_configuration(&accepted, &context).unwrap();
    let first = kept();
    assert_eq!(first.len(), 1);
    check_configuration(&accepted, &context).unwrap();
    assert_eq!(kept(), first);
    let changed = compiled(
        "version: 1\nsources:\n  c: {kind: test.source/claiming, config: {refuse: true}}\n",
        &host,
    )
    .unwrap();
    let error = check_configuration(&changed, &context).unwrap_err();
    assert!(error.at("sources.c.config.refuse").is_some(), "{error}");
}

/// R6; finding 15: two inputs that read one channel under one subscriber.
#[test]
fn finding_15_duplicate_qos_subscriber() {
    let text = format!(
        "version: 1\n{STORES}sources:\n  feed: {{kind: test.source/restartable}}\ncontinuousModels:\n  a: {{kind: test.continuous-model/passthrough, inputs: [{{from: feed, pipe: {{kind: qos, stateStore: main, capacity: 8, subscriber: shared}}}}]}}\n  b: {{kind: test.continuous-model/passthrough, inputs: [{{from: feed, pipe: {{kind: qos, stateStore: main, capacity: 8, subscriber: shared}}}}]}}\n"
    );
    refused(
        &text,
        &host(),
        "continuousModels.b.inputs[0].pipe.subscriber",
        "R6",
    );
    accepted(
        &text.replacen("subscriber: shared", "subscriber: first", 1),
        &host(),
    );
}

/// Generated components are matched too: an isolated persistent subscriber of
/// a source reads it through a volatile bridge (M1.a; finding 12).
#[test]
fn finding_12_persistent_reader_across_isolation() {
    let text = format!(
        "version: 1\n{STORES}isolation:\n  gpu: {{}}\nsources:\n  feed: {{kind: test.source/source}}\ncontinuousModels:\n  q: {{kind: test.continuous-model/durable-subscriber, stateStore: main, isolation: gpu, inputs: [feed]}}\n"
    );
    let error = matched(&text, &host()).expect_err("refused");
    assert!(
        error
            .issues
            .iter()
            .any(|issue| issue.message.contains("[M1.a]")),
        "{error}"
    );
}
