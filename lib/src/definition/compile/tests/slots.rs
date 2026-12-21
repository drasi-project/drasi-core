// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Dependency slots bound to generated entries (5.3), admission journals
//! (3.5), `retained` pipes, `waitForSubscribers`, and the fields that do not
//! apply to a component (3.3).

use drasi_contracts::resources::{
    DeliveryReaction, OutputSnapshotSelector, OutputSnapshots, QosRecovery, QosRetention,
};
use serde_json::json;

use super::*;

fn resource(name: impl Into<String>) -> ResourceId {
    ResourceId::try_new(name.into()).unwrap()
}

fn dependencies<'d>(
    desired: &'d DesiredInstance,
    name: &str,
) -> &'d BTreeMap<Arc<str>, Vec<ResourceId>> {
    match &component(desired, name).construction {
        ComponentConstruction::Factory(specification) => &specification.dependencies,
        ComponentConstruction::External { .. } => panic!("`{name}` has no factory"),
    }
}

fn on_store(store: &str) -> BTreeMap<ResourceId, ResourcePurpose> {
    BTreeMap::from([(
        resource(format!("state-store/{store}")),
        ResourcePurpose::StateStore,
    )])
}

const SLOTS: &str = r#"
version: 1
defaults:
  identity: login
  snapshots: {maxReaders: 4}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
  unused: {kind: test.state-store/indexes, config: {path: /other}}
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed}
  tracked: {kind: test.source/progress, stateStore: main}
continuousModels:
  totals:
    kind: test.continuous-model/stateful
    stateStore: main
    publication: nonAtomic
    inputs: [orders]
    snapshots: {timeoutMs: 1000}
reactions:
  alerts:
    kind: test.reaction/delivering
    stateStore: main
    inputs: [totals]
    delivery: {maxStreams: 8, receiptsPerStream: 32}
"#;

#[test]
fn plugin_slots_are_bound_to_entries_on_the_component_s_store() {
    let desired = compile_yaml(SLOTS).unwrap();
    let topology = &desired.topology;
    let (totals, alerts, orders) = (
        id(&desired, "totals"),
        id(&desired, "alerts"),
        id(&desired, "orders"),
    );
    let main = resource("state-store/main");
    let processing = resource(format!("processing/{totals}"));
    let progress = resource(format!("source-progress/{totals}"));
    let snapshots = resource(format!("output-snapshots/{totals}"));
    let delivery = resource(format!("delivery/{alerts}"));
    assert_eq!(
        dependencies(&desired, "totals"),
        &BTreeMap::from([
            (
                Arc::from("identity"),
                vec![resource("identity-provider/login")]
            ),
            (Arc::from("input_progress"), vec![progress.clone()]),
            (Arc::from("output_snapshots"), vec![snapshots.clone()]),
            (Arc::from("processing"), vec![processing.clone()]),
        ])
    );
    assert_eq!(
        dependencies(&desired, "alerts"),
        &BTreeMap::from([
            (Arc::from("delivery"), vec![delivery.clone()]),
            (Arc::from("state"), vec![main.clone()]),
        ])
    );
    assert_eq!(
        dependencies(&desired, "tracked"),
        &BTreeMap::from([(Arc::from("source_progress"), vec![main.clone()])])
    );

    // `publication` goes to the plugin and to the processing entry alike.
    assert_eq!(
        topology.resource_configurations[&processing],
        ResourceEntry::Processing {
            publication: QueryPublicationMode::NonAtomic
        }
    );
    assert_eq!(
        configuration(&desired, "totals")["publication"],
        literal(json!("nonAtomic"))
    );
    assert_eq!(
        topology.resource_configurations[&progress],
        ResourceEntry::SourceProgress {
            component: totals.clone(),
            state_store: main.clone()
        }
    );
    assert_eq!(
        topology.resource_configurations[&snapshots],
        ResourceEntry::OutputSnapshots(OutputSnapshots {
            outputs: vec![OutputSnapshotSelector {
                component: orders,
                port: Some(PortId::try_new("out").unwrap()),
            }],
            timeout_ms: 1000,
            max_readers: 4,
        })
    );
    assert_eq!(
        topology.resource_configurations[&delivery],
        ResourceEntry::DeliveryReaction(DeliveryReaction {
            max_streams: 8.try_into().unwrap(),
            receipts_per_stream: 32.try_into().unwrap(),
        })
    );
    for (entry, role) in [
        (&processing, ResourcePurpose::State),
        (&progress, ResourcePurpose::Checkpoint),
        (&delivery, ResourcePurpose::StateStore),
    ] {
        assert_eq!(topology.resource_dependencies[entry], on_store("main"));
        assert_eq!(
            topology
                .resources
                .iter()
                .find(|declared| &declared.id == entry)
                .unwrap()
                .purpose,
            role
        );
    }
    assert!(!topology.resource_dependencies.contains_key(&snapshots));
    assert_eq!(
        desired.configuration.resource_origins[&processing],
        ResourceOrigin::Slot {
            component: totals.clone(),
            slot: "processing".into()
        }
    );
    assert_eq!(
        desired.configuration.resource_origins[&delivery],
        ResourceOrigin::Slot {
            component: alerts,
            slot: "delivery".into()
        }
    );
    // Only stores in use have entries.
    assert!(topology.resource_configurations.contains_key(&main));
    assert!(!topology
        .resource_configurations
        .contains_key(&resource("state-store/unused")));
    assert!(!topology
        .resource_configurations
        .contains_key(&resource("state-store/memory")));
}

#[test]
fn optional_slots_follow_the_store_and_the_identity() {
    let desired = compile_yaml(
        r#"
version: 1
defaults: {identity: login}
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed}
  tracked: {kind: test.source/progress}
continuousModels:
  totals: {kind: test.continuous-model/stateful, identity: none, inputs: [orders]}
"#,
    )
    .unwrap();
    let totals = id(&desired, "totals");
    // A volatile store keeps no source progress across a crash, so the slot
    // is left unbound; input progress is kept for the life of the process.
    assert!(dependencies(&desired, "tracked").is_empty());
    let slots = dependencies(&desired, "totals");
    assert!(!slots.contains_key("identity"));
    assert_eq!(
        slots["input_progress"],
        vec![resource(format!("source-progress/{totals}"))]
    );
    assert_eq!(
        desired.topology.resource_configurations[&resource("state-store/memory")],
        ResourceEntry::MemoryStateStore {
            enable_archive: false
        }
    );
    assert_eq!(
        desired.topology.resource_dependencies[&resource(format!("processing/{totals}"))],
        on_store("memory")
    );
}

#[test]
fn slots_and_fields_a_component_cannot_use_are_refused() {
    let error = compile_yaml(
        r#"
version: 1
identityProviders:
  login: {kind: test.identity-provider/identity}
sources:
  orders: {kind: test.source/feed, stateStore: memory, waitForSubscribers: true}
continuousModels:
  odd: {kind: test.continuous-model/odd, inputs: [orders]}
  plain:
    kind: test.continuous-model/model
    identity: login
    snapshots: {maxReaders: 2}
    inputs: [orders]
reactions:
  missing: {kind: test.reaction/delivering, inputs: [orders]}
  zero:
    kind: test.reaction/delivering
    inputs: [orders]
    delivery: {maxStreams: 0, receiptsPerStream: 1}
  last: {kind: test.reaction/plain, waitForSubscribers: true, inputs: [orders]}
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.odd.kind"),
        "kind `test.continuous-model/odd` has the dependency slot `gizmo` (Component), which a definition cannot bind; such a factory is used through the low-level API"
    );
    assert_eq!(
        refused_at(&error, "reactions.missing"),
        "kind `test.reaction/delivering` needs `delivery`"
    );
    assert_eq!(
        refused_at(&error, "reactions.zero.delivery.maxStreams"),
        "maxStreams is at least 1"
    );
    assert_eq!(
        refused_at(&error, "continuousModels.plain.identity"),
        "kind `test.continuous-model/model` takes no credentials"
    );
    assert_eq!(
        refused_at(&error, "continuousModels.plain.snapshots"),
        "kind `test.continuous-model/model` reads no current output"
    );
    assert_eq!(
        refused_at(&error, "sources.orders.stateStore"),
        "kind `test.source/feed` keeps no state"
    );
    assert_eq!(
        refused_at(&error, "reactions.last.waitForSubscribers"),
        "`waitForSubscribers` applies to a component with output ports; kind `test.reaction/plain` has none"
    );
    assert_eq!(error.issues.len(), 7, "{error}");
}

#[test]
fn wait_for_subscribers_is_stored_as_readiness() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/feed, waitForSubscribers: true}
  quiet: {kind: test.source/feed, waitForSubscribers: false}
reactions:
  log: {kind: test.reaction/plain, inputs: [orders, quiet]}
"#,
    )
    .unwrap();
    assert_eq!(
        desired.topology.readiness_required,
        [id(&desired, "orders")].into()
    );
}

const ADMISSION: &str = r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  api:
    kind: test.source/admitting
    admission: {stateStore: main, capacity: 50, maxProducers: 2}
  idle:
    kind: test.source/admitting
    stateStore: main
    admission: {stateStore: main}
continuousModels:
  a: {kind: test.continuous-model/stateful, inputs: [api]}
  b: {kind: test.continuous-model/stateful, inputs: [{from: api, pipe: {subscriber: b-reader, start: latest}}]}
"#;

#[test]
fn a_source_with_admission_gets_one_journal_that_every_reader_reads() {
    let desired = compile_yaml(ADMISSION).unwrap();
    let topology = &desired.topology;
    let (api, idle) = (id(&desired, "api"), id(&desired, "idle"));
    let journal = resource(format!("qos/{api}/out/main"));
    assert_eq!(
        topology.resource_configurations[&journal],
        ResourceEntry::Qos {
            channel: drasi_contracts::resources::QosChannelSettings {
                stream: StreamId::try_new(format!("{api}/out")).unwrap(),
                capacity: 50.try_into().unwrap(),
                durable: true,
                retention: QosRetention::Backpressure,
                max_entry_bytes: None,
            },
            provider: None,
            recovery: Some(QosRecovery::Admission {
                component: api.clone(),
                max_producers: 2.try_into().unwrap(),
                receipts_per_producer: 128.try_into().unwrap(),
            }),
        }
    );
    assert_eq!(topology.resource_dependencies[&journal], on_store("main"));
    assert_eq!(
        desired.configuration.resource_origins[&journal],
        ResourceOrigin::Channel {
            component: api.clone(),
            port: PortId::try_new("out").unwrap(),
            state_store: "main".into(),
        }
    );
    // The source's own state lives in the journal's store: `state` is left
    // unbound when the source names no `storage`.
    assert_eq!(
        dependencies(&desired, "api"),
        &BTreeMap::from([(Arc::from("admission"), vec![journal.clone()])])
    );
    // A source that names a `storage` keeps its own state there.
    let idle_journal = resource(format!("qos/{idle}/out/main"));
    assert_eq!(
        dependencies(&desired, "idle"),
        &BTreeMap::from([
            (Arc::from("admission"), vec![idle_journal.clone()]),
            (Arc::from("state"), vec![resource("state-store/main")]),
        ])
    );
    for (reader, subscriber, start) in [
        (
            "a",
            id(&desired, "a").to_string(),
            SubscriptionStart::Earliest,
        ),
        ("b", "b-reader".to_owned(), SubscriptionStart::Latest),
    ] {
        let DesiredPipe::Qos(pipe) = &relationship(&desired, "api", reader).pipe else {
            panic!("{reader} reads the journal");
        };
        assert_eq!(pipe.resource, journal);
        assert_eq!(pipe.subscriber, subscriber);
        assert_eq!(pipe.start, start);
        assert_eq!(pipe.gap_policy, ReplayGapPolicy::Strict);
        assert!(pipe.definition.durable);
    }
    // A source with admission that nothing reads is valid.
    assert!(!topology
        .relationships
        .iter()
        .any(|edge| edge.definition.from.component == idle));
}

#[test]
fn admission_refusals_name_their_field() {
    let error = compile_yaml(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  api: {kind: test.source/admitting, admission: {stateStore: main}}
  feed: {kind: test.source/feed, admission: {stateStore: main}}
  wide: {kind: test.source/wide, admission: {stateStore: main}}
  lost: {kind: test.source/admitting, admission: {stateStore: nowhere, capacity: 0}}
  scratch: {kind: test.source/admitting, admission: {stateStore: memory}}
continuousModels:
  a: {kind: test.continuous-model/stateful, inputs: [{from: api, pipe: {kind: qos, capacity: 4, subscriber: x}}]}
"#,
    )
    .unwrap_err();
    for key in ["kind", "capacity"] {
        assert_eq!(
            refused_at(&error, &format!("continuousModels.a.inputs[0].pipe.{key}")),
            format!(
                "this input sets `{key}` on its pipe from `api` [R5]; `api` has `admission` and \
                 offers only its journal, whose subscribers set only `subscriber` and `start`: \
                 remove `{key}`, or remove `admission` from `api`"
            )
        );
    }
    assert_eq!(
        refused_at(&error, "sources.feed.admission"),
        "kind `test.source/feed` does not admit writes from outside the graph"
    );
    assert_eq!(
        refused_at(&error, "sources.wide.admission"),
        "a source with `admission` has exactly one output port; kind `test.source/wide` has 2"
    );
    // An absent store is no fault: the journal, and so the source, waits
    // for it (`graph_topology.qnt`, T2). The journal's own settings are
    // still checked.
    assert!(
        error.at("sources.lost.admission.stateStore").is_none(),
        "{error}"
    );
    assert_eq!(
        refused_at(&error, "sources.lost.admission.capacity"),
        "capacity is at least 1"
    );
    // A journal on a store without `persistence` is refused when the whole
    // state is matched (M1.h).
    assert_eq!(error.issues.len(), 5, "{error}");
}

/// Persistence is one capability (5.5): `admission`, `delivery` and a `qos`
/// pipe's `recovery` have no `failureScope`, and a component's
/// `recovery.failureScope` takes only `processRestart`.
#[test]
fn failure_scope_is_refused_where_persistence_has_no_grades() {
    const STORE: &str = "version: 1\nstateStores:\n  main: {kind: test.state-store/indexes, config: {path: /data}}\nsources:\n  orders: {kind: test.source/feed}\n";
    for (document, location, fragment) in [
        (
            "version: 1\nstateStores:\n  main: {kind: test.state-store/indexes, config: {path: /data}}\nsources:\n  api: {kind: test.source/admitting, admission: {stateStore: main, failureScope: processRestart}}\n".to_owned(),
            "sources.api.admission.failureScope",
            "unknown key",
        ),
        (
            format!("{STORE}reactions:\n  alerts: {{kind: test.reaction/delivering, stateStore: main, inputs: [orders], delivery: {{failureScope: processRestart, maxStreams: 8, receiptsPerStream: 32}}}}\n"),
            "reactions.alerts.delivery.failureScope",
            "unknown key",
        ),
        (
            format!("{STORE}reactions:\n  log: {{kind: test.reaction/plain, inputs: [{{from: orders, pipe: {{kind: qos, stateStore: main, recovery: {{kind: replay, failureScope: processRestart, receiptCapacity: 4}}}}}}]}}\n"),
            "reactions.log.inputs[0].pipe.recovery.failureScope",
            "unknown key",
        ),
        (
            format!("{STORE}reactions:\n  log: {{kind: test.reaction/plain, inputs: [orders], recovery: {{failureScope: powerLoss, guarantees: [replay]}}}}\n"),
            "reactions.log.recovery.failureScope",
            "powerLoss",
        ),
        (
            format!("{STORE}reactions:\n  log: {{kind: test.reaction/plain, inputs: [orders], recovery: {{failureScope: storageLoss, guarantees: [replay]}}}}\n"),
            "reactions.log.recovery.failureScope",
            "storageLoss",
        ),
    ] {
        let error = GraphDefinition::from_yaml(&document).unwrap_err();
        assert!(
            refused_at(&error, location).contains(fragment),
            "{location}: {error}"
        );
        assert_eq!(error.issues.len(), 1, "{error}");
    }
    let desired = compile_yaml(&format!(
        "{STORE}reactions:\n  log: {{kind: test.reaction/plain, inputs: [orders], recovery: {{failureScope: processRestart, guarantees: [replay]}}}}\n"
    ))
    .unwrap();
    assert_eq!(
        desired.topology.recovery_requirements[0].scope,
        crate::graph::RecoveryScope::Failure(
            drasi_core_types::interface::FailureMode::ProcessRestart
        )
    );
}

/// An admission journal never drops an accepted write (3.5): it has no
/// `retention`, so neither value is accepted, and the journal it generates
/// applies backpressure.
#[test]
fn admission_has_no_retention_and_its_journal_never_drops_a_write() {
    for retention in ["pruneOldest", "backpressure"] {
        let error = GraphDefinition::from_yaml(&format!(
            "version: 1\nstateStores:\n  main: {{kind: test.state-store/indexes, config: {{path: /data}}}}\nsources:\n  api: {{kind: test.source/admitting, admission: {{stateStore: main, retention: {retention}}}}}\n"
        ))
        .unwrap_err();
        assert!(
            refused_at(&error, "sources.api.admission.retention").contains("unknown key"),
            "{error}"
        );
        assert_eq!(error.issues.len(), 1, "{error}");
    }
    let desired = compile_yaml(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  api: {kind: test.source/admitting, admission: {stateStore: main}}
"#,
    )
    .unwrap();
    let journal = resource(format!("qos/{}/out/main", id(&desired, "api")));
    let ResourceEntry::Qos { channel, .. } = &desired.topology.resource_configurations[&journal]
    else {
        panic!("the admission journal is a QoS channel");
    };
    assert_eq!(channel.retention, QosRetention::Backpressure);
}

#[test]
fn an_application_source_takes_admission() {
    let desired = compile_against(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  app: {kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  log: {kind: test.continuous-model/model, inputs: [app]}
"#,
        None,
        &["app"],
    )
    .unwrap();
    let app = id(&desired, "app");
    let DesiredPipe::Qos(pipe) = &relationship(&desired, "app", "log").pipe else {
        panic!("the reaction reads the journal");
    };
    assert_eq!(pipe.resource, resource(format!("qos/{app}/out/main")));
}

#[test]
fn a_retained_pipe_keeps_its_history_in_its_store() {
    let desired = compile_yaml(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  orders: {kind: test.source/feed}
continuousModels:
  kept:
    kind: test.continuous-model/model
    inputs:
      - {from: orders, pipe: {kind: retained, stateStore: main, capacity: 10, retention: pruneOldest, gapPolicy: skipWithNotification}}
  brief:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {kind: retained, stateStore: memory, capacity: 5}}]
"#,
    )
    .unwrap();
    let (orders, kept, brief) = (
        id(&desired, "orders"),
        id(&desired, "kept"),
        id(&desired, "brief"),
    );
    let history = resource(format!("retained/{kept}/in/{orders}/out"));
    assert_eq!(
        relationship(&desired, "orders", "kept").pipe,
        DesiredPipe::Retained(RetainedPipeConfig {
            resource: history.clone(),
            capacity: 10.try_into().unwrap(),
            durable: true,
            retention: RetentionPolicy::PruneOldest,
            gap_policy: ReplayGapPolicy::SkipWithNotification,
        })
    );
    let topology = &desired.topology;
    assert_eq!(
        topology.resource_configurations[&history],
        ResourceEntry::RetainedHistory {
            capacity: 10.try_into().unwrap(),
            retention: QosRetention::PruneOldest,
            durable: true,
        }
    );
    assert_eq!(topology.resource_dependencies[&history], on_store("main"));
    assert_eq!(
        desired.configuration.resource_origins[&history],
        ResourceOrigin::Pipe {
            edge: relationship(&desired, "orders", "kept").definition.clone(),
            state_store: "main".into(),
        }
    );
    let volatile = resource(format!("retained/{brief}/in/{orders}/out"));
    assert_eq!(
        topology.resource_configurations[&volatile],
        ResourceEntry::RetainedHistory {
            capacity: 5.try_into().unwrap(),
            retention: QosRetention::Backpressure,
            durable: false,
        }
    );
    assert!(!topology.resource_dependencies.contains_key(&volatile));
    assert!(!topology
        .resource_configurations
        .contains_key(&resource("state-store/memory")));

    let error = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/feed}\ncontinuousModels:\n  r: {kind: test.continuous-model/model, inputs: [{from: orders, pipe: {kind: retained, stateStore: memory}}]}\n",
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.r.inputs[0].pipe.capacity"),
        "a retained pipe names its `capacity`"
    );
}
