// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The built-in kinds (4.5) from a definition: each kind's example compiles
//! from the settings listed for it, with its derived settings and its slots
//! bound as its kind says; each refusal is at its place in the document.

use super::*;

const STORE: &str = "
storage:
  main: {kind: test/indexes, config: {path: data}}
  scratch: {kind: test/volatile-indexes}
";

/// The fixture factories, DrasiLib's built-in kinds and more fixtures: a
/// transformer whose output has query reads, and transaction steps, one of
/// which gives records of another schema.
fn registry() -> FactoryRegistry {
    use PortDirection::{Input, Output};
    let mut registry = factories();
    for (_, factory) in FactoryRegistry::standard().implementations() {
        registry.register(factory.clone()).unwrap();
    }
    let query_port = |name: &str, direction| {
        PortDescriptor::new(
            PortId::try_new(name).unwrap(),
            direction,
            QueryChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )
    };
    let mut querying = Fixture::new(
        "test/querying",
        "1",
        ComponentRole::Transformer,
        vec![data("in", Input), query_port("out", Output)],
    )
    .primaries(Some("in"), Some("out"));
    querying.query_reads = true;
    let mut step = Fixture::new(
        "test/step",
        "1",
        ComponentRole::Transformer,
        vec![data("in", Input), data("out", Output)],
    )
    .field("stream", derived("stream"))
    .field("componentId", derived("componentId"))
    .field("volatile", derived("volatile"))
    .field("add", field(ConfigurationType::Integer, None));
    step.transactional = true;
    let mut rows = Fixture::new(
        "test/rows-step",
        "1",
        ComponentRole::Transformer,
        vec![
            data("in", Input),
            PortDescriptor::new(
                PortId::try_new("out").unwrap(),
                Output,
                SchemaDescriptor::try_new(
                    SchemaId::try_new("test.rows").unwrap(),
                    SchemaVersion::try_new(1).unwrap(),
                    "test",
                    bytes::Bytes::from_static(b"rows"),
                )
                .unwrap(),
                PipeRequirements::default(),
            ),
        ],
    );
    rows.transactional = true;
    for fixture in [querying, step, rows] {
        registry.register(Arc::new(fixture)).unwrap();
    }
    registry
}

/// Compiles `text`; the program supplies every application component it
/// declares.
fn compile_built_ins(
    text: &str,
    current: Option<&DesiredInstance>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let factories = registry();
    let providers = providers();
    let applications: BTreeSet<String> = definition
        .components()
        .filter(|(_, _, entry)| entry.kind == crate::definition::APPLICATION_KIND)
        .map(|(_, name, _)| name.clone())
        .collect();
    let mut context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_application_components(&applications);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context)
}

#[track_caller]
fn refused(text: &str, location: &str) -> String {
    let error = compile_built_ins(text, None).expect_err("the definition is refused");
    refused_at(&error, location)
}

fn specification<'d>(desired: &'d DesiredInstance, name: &str) -> &'d ComponentSpecification {
    match &component(desired, name).construction {
        ComponentConstruction::Factory(specification) => specification,
        ComponentConstruction::External { .. } => panic!("`{name}` has no factory"),
    }
}

/// The entry bound to `slot` of `name`.
fn bound<'d>(desired: &'d DesiredInstance, name: &str, slot: &str) -> &'d ResourceEntry {
    let resource = &specification(desired, name).dependencies[slot][0];
    &desired.topology.resource_configurations[resource]
}

fn setting(desired: &DesiredInstance, name: &str, key: &str) -> Value {
    configuration(desired, name)[key].literal().unwrap()
}

/// Every built-in kind publishes a JSON Schema with lowerCamelCase settings,
/// a description for each and the markers.
#[test]
fn every_built_in_kind_publishes_a_described_schema() {
    let standard = FactoryRegistry::standard();
    for kind in [
        "drasi.lib/configuration-changes",
        "drasi.lib/topology",
        "drasi.lib/source-time-merge",
        "drasi.lib/middleware-transformer",
        "drasi.lib/transaction-transformer",
        "drasi.lib/query-replay",
    ] {
        let (_, factory) = standard
            .implementations()
            .find(|(identity, _)| identity.name.as_ref() == kind)
            .unwrap();
        let schema = factory.descriptor().configuration.json_schema();
        let properties = schema["properties"].as_object().unwrap();
        assert!(!properties.is_empty(), "{kind}");
        for (name, property) in properties {
            assert!(
                name.chars().next().is_some_and(char::is_lowercase) && !name.contains(['_', '-']),
                "{kind}: `{name}` is lowerCamelCase"
            );
            assert!(
                property["description"]
                    .as_str()
                    .is_some_and(|text| !text.is_empty()),
                "{kind}: `{name}` has a description"
            );
        }
    }
    let derived = |kind: &str, name: &str| {
        let (_, factory) = standard
            .implementations()
            .find(|(identity, _)| identity.name.as_ref() == kind)
            .unwrap();
        factory.descriptor().configuration.json_schema()["properties"][name]["x-drasi-derived"]
            .clone()
    };
    assert_eq!(derived("drasi.lib/topology", "stream"), json!("stream"));
    assert_eq!(
        derived("drasi.lib/configuration-changes", "stream"),
        json!("stream")
    );
    assert_eq!(
        derived("drasi.lib/source-time-merge", "inputStreams"),
        json!("inputStreams")
    );
    assert_eq!(derived("drasi.lib/query-replay", "inputs"), json!("inputs"));
    assert_eq!(
        derived("drasi.lib/transaction-transformer", "componentId"),
        json!("componentId")
    );
}

#[test]
fn configuration_changes_read_drasi_libs_own_journal() {
    let desired = compile_built_ins(
        "
version: 1
sources:
  configuration:
    kind: drasi.lib/configuration-changes
reactions:
  audit: {kind: test/plain-reaction, inputs: [configuration]}
",
        None,
    )
    .unwrap();
    let source = id(&desired, "configuration");
    assert_eq!(
        setting(&desired, "configuration", "stream"),
        json!(format!("{source}/out"))
    );
    assert_eq!(
        bound(&desired, "configuration", "journal"),
        &ResourceEntry::ConfigurationJournal {}
    );
    assert!(bound(&desired, "configuration", "journal").resolved_by_drasi_lib());
}

#[test]
fn topology_publishes_the_graph_through_drasi_libs_own_inspector() {
    let desired = compile_built_ins(
        "
version: 1
sources:
  graph:
    kind: drasi.lib/topology
reactions:
  watch: {kind: test/plain-reaction, inputs: [graph]}
",
        None,
    )
    .unwrap();
    let graph = id(&desired, "graph");
    assert_eq!(
        setting(&desired, "graph", "stream"),
        json!(format!("{graph}/out"))
    );
    assert_eq!(
        bound(&desired, "graph", "inspection"),
        &ResourceEntry::Inspection {}
    );
    assert!(bound(&desired, "graph", "inspection").resolved_by_drasi_lib());
}

const TIME_MERGE: &str = "
sources:
  orders: {kind: test/feed}
  shipments: {kind: test/feed}
transformers:
  ordered:
    kind: drasi.lib/source-time-merge
    inputs: [orders, shipments]
    storage: main
    config:
      reorderWindowMs: 5000
      maxWaitMs: 30000
      idleTimeoutMs: 60000
      maxBufferedEvents: 100000
      maxBufferedBytes: 268435456
      latePolicy: route
reactions:
  sorted: {kind: application, completion: handled, inputs: [{from: ordered, pipe: {kind: qos, storage: main, capacity: 64}}]}
  stragglers: {kind: application, completion: handled, inputs: [{from: ordered, port: late, pipe: {kind: qos, storage: main, capacity: 64}}]}
";

#[test]
fn a_durable_time_merge_keeps_its_buffer_on_its_store() {
    let text = format!("version: 1\n{STORE}{TIME_MERGE}");
    let desired = compile_built_ins(&text, None).unwrap();
    let ordered = id(&desired, "ordered");
    let (orders, shipments) = (id(&desired, "orders"), id(&desired, "shipments"));
    assert_eq!(
        setting(&desired, "ordered", "componentId"),
        json!(ordered.to_string())
    );
    assert_eq!(setting(&desired, "ordered", "volatile"), json!(false));
    assert_eq!(
        setting(&desired, "ordered", "inputStreams"),
        json!([format!("{orders}/out"), format!("{shipments}/out")])
    );
    assert_eq!(setting(&desired, "ordered", "latePolicy"), json!("route"));
    let ports: Vec<_> = component(&desired, "ordered")
        .descriptor
        .ports()
        .iter()
        .map(|port| port.id().to_string())
        .collect();
    assert_eq!(ports, ["in", "out", "late"]);
    let ResourceEntry::SourceTimeMergeStorage(storage) = bound(&desired, "ordered", "storage")
    else {
        panic!("the buffer is a sourceTimeMergeStorage entry");
    };
    assert_eq!(storage.component, ordered);
    assert_eq!(
        storage.implementation.name.as_ref(),
        drasi_contracts::resources::SOURCE_TIME_MERGE_STORAGE
    );
    assert_eq!(
        desired.topology.resource_configurations[&storage.indexes].kind_name(),
        "indexes"
    );

    // A volatile store keeps no buffer, and its readers need no qos pipes.
    let volatile = TIME_MERGE
        .replace("storage: main\n", "storage: scratch\n")
        .replace(", pipe: {kind: qos, storage: main, capacity: 64}", "");
    let desired = compile_built_ins(&format!("version: 1\n{STORE}{volatile}"), None).unwrap();
    assert_eq!(setting(&desired, "ordered", "volatile"), json!(true));
    assert!(!specification(&desired, "ordered")
        .dependencies
        .contains_key("storage"));
}

#[test]
fn time_merge_refusals_are_located() {
    // The late port depends on the policy, so it takes no reference.
    let text = format!(
        "version: 1\n{STORE}{}",
        TIME_MERGE.replace("latePolicy: route", "latePolicy: ${env:LATE_POLICY:-route}")
    );
    let message = refused(&text, "transformers.ordered.config.latePolicy");
    assert!(message.contains("cannot take a reference"), "{message}");
    // A durable merger's readers use qos pipes.
    let text = format!(
        "version: 1\n{STORE}{}",
        TIME_MERGE.replace(
            "inputs: [{from: ordered, pipe: {kind: qos, storage: main, capacity: 64}}]",
            "inputs: [ordered]"
        )
    );
    let message = refused(&text, "reactions.sorted.inputs[0]");
    assert!(message.contains("`qos` pipe"), "{message}");
    // Its own ID is derived.
    let text = format!(
        "version: 1\n{STORE}{}",
        TIME_MERGE.replace(
            "latePolicy: route",
            "latePolicy: route\n      componentId: x"
        )
    );
    let message = refused(&text, "transformers.ordered.config.componentId");
    assert!(message.contains("derived setting"), "{message}");
}

const MIDDLEWARE: &str = "
sources:
  orders: {kind: test/feed}
transformers:
  cleaned:
    kind: drasi.lib/middleware-transformer
    inputs: [orders]
    storage: main
    config:
      middleware:
        - {kind: map, name: rename-order, config: {}}
      pipeline: [rename-order]
      outboxCapacity: 1024
reactions:
  audit: {kind: application, completion: handled, inputs: [{from: cleaned, pipe: {kind: qos, storage: main, capacity: 64}}]}
";

#[test]
fn a_middleware_transformer_is_durable_exactly_with_a_durable_store() {
    let desired = compile_built_ins(&format!("version: 1\n{STORE}{MIDDLEWARE}"), None).unwrap();
    let cleaned = id(&desired, "cleaned");
    assert_eq!(setting(&desired, "cleaned", "volatile"), json!(false));
    assert_eq!(
        setting(&desired, "cleaned", "stream"),
        json!(format!("{cleaned}/out"))
    );
    assert_eq!(
        setting(&desired, "cleaned", "graphId"),
        json!(desired.topology.graph_id)
    );
    assert_eq!(
        bound(&desired, "cleaned", "middleware"),
        &ResourceEntry::Middleware {}
    );
    assert_eq!(bound(&desired, "cleaned", "indexes").kind_name(), "indexes");
    assert!(matches!(
        bound(&desired, "cleaned", "source_progress"),
        ResourceEntry::SourceProgress { component, .. } if component == &cleaned
    ));

    let volatile = MIDDLEWARE
        .replace("    storage: main\n", "")
        .replace("      outboxCapacity: 1024\n", "")
        .replace(", pipe: {kind: qos, storage: main, capacity: 64}", "");
    let desired = compile_built_ins(&format!("version: 1\n{volatile}"), None).unwrap();
    assert_eq!(setting(&desired, "cleaned", "volatile"), json!(true));
    let dependencies = &specification(&desired, "cleaned").dependencies;
    assert!(dependencies.contains_key("middleware") && !dependencies.contains_key("indexes"));

    // `outboxCapacity` is required with a durable store and refused with a
    // volatile one.
    let without = MIDDLEWARE.replace("      outboxCapacity: 1024\n", "");
    let message = refused(
        &format!("version: 1\n{STORE}{without}"),
        "transformers.cleaned.config.outboxCapacity",
    );
    assert!(message.contains("durable store"), "{message}");
    let on_volatile = MIDDLEWARE
        .replace("storage: main\n", "storage: scratch\n")
        .replace(", pipe: {kind: qos, storage: main, capacity: 64}", "");
    let message = refused(
        &format!("version: 1\n{STORE}{on_volatile}"),
        "transformers.cleaned.config.outboxCapacity",
    );
    assert!(message.contains("durable store"), "{message}");
}

const TRANSACTION: &str = "
sources:
  orders: {kind: test/feed}
transformers:
  normalize:
    kind: drasi.lib/transaction-transformer
    inputs: [orders]
    storage: main
    config:
      outboxCapacity: 1024
      steps:
        - name: clean
          kind: drasi.lib/middleware-transformer
          config: {middleware: [], pipeline: []}
        - name: totals
          kind: test/step
          config: {add: 2}
reactions:
  audit: {kind: application, completion: handled, inputs: [{from: normalize, pipe: {kind: qos, storage: main, capacity: 64}}]}
";

/// The stored steps of `name`.
fn steps(desired: &DesiredInstance, name: &str) -> Vec<Value> {
    setting(desired, name, "steps").as_array().unwrap().clone()
}

#[test]
fn a_transaction_resolves_each_step_among_the_registered_factories() {
    let text = format!("version: 1\n{STORE}{TRANSACTION}");
    let desired = compile_built_ins(&text, None).unwrap();
    let normalize = id(&desired, "normalize");
    let stored = steps(&desired, "normalize");
    assert_eq!(stored.len(), 2);
    let (clean, totals) = (&stored[0], &stored[1]);
    assert_eq!(clean["name"], json!("clean"));
    assert_eq!(
        clean["implementation"]["name"],
        json!("drasi.lib/middleware-transformer")
    );
    assert_eq!(totals["name"], json!("totals"));
    // A step's derived settings: its own ID and stream, nothing of a store.
    let step = totals["id"].as_str().unwrap();
    assert_eq!(totals["configuration"]["componentId"], json!(step));
    assert_eq!(
        totals["configuration"]["stream"],
        json!(format!("transaction-step/{step}/out"))
    );
    assert_eq!(totals["configuration"]["add"], json!(2));
    assert!(totals["configuration"].get("volatile").is_none());
    assert_eq!(totals["input"], serde_json::to_value(schema()).unwrap());
    assert_eq!(
        setting(&desired, "normalize", "componentId"),
        json!(normalize.to_string())
    );
    assert_eq!(
        bound(&desired, "normalize", "transformers"),
        &ResourceEntry::TransactionalTransformers {}
    );
    assert_eq!(
        bound(&desired, "normalize", "indexes").kind_name(),
        "indexes"
    );

    // A step keeps its ID while its name stays in the list, wherever it is.
    let reordered = TRANSACTION.replace(
        "        - name: clean
          kind: drasi.lib/middleware-transformer
          config: {middleware: [], pipeline: []}
        - name: totals
          kind: test/step
          config: {add: 2}",
        "        - name: totals
          kind: test/step
          config: {add: 3}
        - name: renamed
          kind: drasi.lib/middleware-transformer
          config: {middleware: [], pipeline: []}",
    );
    let next =
        compile_built_ins(&format!("version: 1\n{STORE}{reordered}"), Some(&desired)).unwrap();
    let after = steps(&next, "normalize");
    assert_eq!(after[0]["id"], totals["id"]);
    assert_ne!(after[1]["id"], clean["id"]);
    // Renaming in place takes `id`.
    let kept = reordered.replace(
        "        - name: renamed\n",
        &format!(
            "        - name: renamed\n          id: {}\n",
            clean["id"].as_str().unwrap()
        ),
    );
    let next = compile_built_ins(&format!("version: 1\n{STORE}{kept}"), Some(&desired)).unwrap();
    assert_eq!(steps(&next, "normalize")[1]["id"], clean["id"]);
    // A removed step added again under its name is a new step, with a fresh
    // ID, so it does not get its old data back.
    let removed = TRANSACTION.replace(
        "        - name: totals
          kind: test/step
          config: {add: 2}\n",
        "",
    );
    let without =
        compile_built_ins(&format!("version: 1\n{STORE}{removed}"), Some(&desired)).unwrap();
    assert_eq!(steps(&without, "normalize").len(), 1);
    let again = compile_built_ins(&text, Some(&without)).unwrap();
    let added = &steps(&again, "normalize")[1];
    assert_eq!(added["name"], json!("totals"));
    assert_ne!(added["id"], totals["id"]);
    // The step's ID is the one its derived settings name.
    assert_eq!(added["configuration"]["componentId"], added["id"]);
}

#[test]
fn transaction_refusals_are_located() {
    let text = |transaction: String| format!("version: 1\n{STORE}{transaction}");
    // Two steps with one name.
    let message = refused(
        &text(TRANSACTION.replace("name: totals", "name: clean")),
        "transformers.normalize.config.steps[1].name",
    );
    assert!(message.contains("unique"), "{message}");
    // A step whose kind cannot take part in a transaction.
    let message = refused(
        &text(TRANSACTION.replace("kind: test/step", "kind: test/transformer")),
        "transformers.normalize.config.steps[1].kind",
    );
    assert!(
        message.contains("cannot take part in a transaction"),
        "{message}"
    );
    // A step that does not take what the step before gives.
    let mismatched = TRANSACTION.replace(
        "        - name: clean
          kind: drasi.lib/middleware-transformer",
        "        - name: rows
          kind: test/rows-step
          config: {}
        - name: clean
          kind: drasi.lib/middleware-transformer",
    );
    let message = refused(&text(mismatched), "transformers.normalize.config.steps[1]");
    assert!(
        message.contains("does not take what step `rows` gives"),
        "{message}"
    );
    // A step's own settings are checked by its kind.
    let message = refused(
        &text(TRANSACTION.replace(
            "config: {middleware: [], pipeline: []}",
            "config: {middleware: []}",
        )),
        "transformers.normalize.config.steps[0].config.pipeline",
    );
    assert!(message.contains("pipeline"), "{message}");
    // A step's derived settings are DrasiLib's.
    let message = refused(
        &text(TRANSACTION.replace("config: {add: 2}", "config: {add: 2, stream: x}")),
        "transformers.normalize.config.steps[1].config.stream",
    );
    assert!(message.contains("derived setting"), "{message}");
    // A transaction needs a durable store.
    let message = refused(
        &text(
            TRANSACTION
                .replace("storage: main\n", "storage: scratch\n")
                .replace(", pipe: {kind: qos, storage: main, capacity: 64}", ""),
        ),
        "transformers.normalize.storage",
    );
    assert!(message.contains("durable store"), "{message}");
}

const REPLAY: &str = "
sources:
  orders: {kind: test/feed}
transformers:
  alerts: {kind: test/querying, inputs: [orders]}
  alerts-replay:
    kind: drasi.lib/query-replay
    inputs: [alerts]
    config: {recovery: strict}
reactions:
  saved-view:
    kind: application
    completion: handled
    inputs: [alerts-replay]
    storage: main
";

#[test]
fn a_replay_reads_its_producers_results_and_its_readers_progress() {
    let desired = compile_built_ins(&format!("version: 1\n{STORE}{REPLAY}"), None).unwrap();
    let (alerts, replay, view) = (
        id(&desired, "alerts"),
        id(&desired, "alerts-replay"),
        id(&desired, "saved-view"),
    );
    assert_eq!(
        setting(&desired, "alerts-replay", "inputs"),
        json!([{"component": alerts.to_string(), "port": "out"}])
    );
    assert_eq!(
        setting(&desired, "alerts-replay", "stream"),
        json!(format!("{replay}/out"))
    );
    let results = bound(&desired, "alerts-replay", "results");
    assert_eq!(
        results,
        &ResourceEntry::QueryRecovery {
            component: alerts,
            port: PortId::try_new("out").unwrap(),
        }
    );
    assert!(results.resolved_by_drasi_lib());
    assert_eq!(
        bound(&desired, "alerts-replay", "progress"),
        &ResourceEntry::DeliveryProgress { component: view }
    );
    // The reaction records its position in the same place.
    assert_eq!(
        specification(&desired, "saved-view").dependencies["storage"],
        specification(&desired, "alerts-replay").dependencies["progress"]
    );
}

#[test]
fn replay_refusals_are_located() {
    let text = |replay: String| format!("version: 1\n{STORE}{replay}");
    let message = refused(
        &text(REPLAY.replace("inputs: [alerts]", "inputs: [alerts, orders]")),
        "transformers.alerts-replay.inputs",
    );
    assert!(message.contains("exactly one input"), "{message}");
    let message = refused(
        &text(REPLAY.replace("kind: test/querying", "kind: test/transformer")),
        "transformers.alerts-replay.inputs",
    );
    assert!(message.contains("no query reads"), "{message}");
    let two = format!(
        "{REPLAY}  other: {{kind: application, completion: handled, inputs: [alerts-replay]}}\n"
    );
    let message = refused(&text(two), "reactions.saved-view.inputs");
    assert!(message.contains("exactly one reader"), "{message}");
    let plugin = REPLAY.replace(
        "    kind: application
    completion: handled
    inputs: [alerts-replay]
    storage: main",
        "    kind: test/plain-reaction
    inputs: [alerts-replay]",
    );
    let message = refused(&text(plugin), "reactions.saved-view.inputs");
    assert!(
        message.contains("only an application reaction"),
        "{message}"
    );
}
