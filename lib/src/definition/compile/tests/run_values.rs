// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Environment and parameter references outside a component's secret
//! settings: compiled with the values of this run, recorded where they land,
//! refused where the graph's shape is written, and resolved again for a later
//! run (3.10, 3.11).

use serde_json::json;

use super::*;
use crate::definition::{DefinitionIssue, Setting};
use crate::management::references::resolve;
use crate::management::{ConnectionSetting, ReferenceAddress, ResourceSetting};

const SETTINGS: &str = r#"
version: 1
parameters:
  CAP: {default: 16}
  PORT: {default: 5432}
  LIMIT: {default: 25}
  NODE: {default: Order}
  DIR: {default: /data}
defaults:
  pipeCapacity: ${env:DRASI_RUN_VALUES_PIPES:-32}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: "${param:DIR}/indexes"}}
sources:
  orders:
    kind: test.source/source
    config: {port: "${param:PORT}"}
  feed:
    kind: test.source/admitting
    admission: {stateStore: main, capacity: "${param:CAP}"}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs:
      - from: orders
        pipe: {capacity: "${param:CAP}"}
        policy: {propagateFailure: "${env:DRASI_RUN_VALUES_PROPAGATE:-true}"}
        config: {nodes: ["${param:NODE}"]}
      - feed
    config:
      query: "MATCH (o) WHERE o.total > ${param:LIMIT} RETURN o"
  kept:
    kind: test.continuous-model/stateful
    inputs: [{from: late, pipe: {kind: qos, stateStore: main, capacity: "${param:CAP}"}}]
    snapshots: {maxReaders: "${param:CAP}"}
reactions:
  audit:
    kind: test.reaction/delivering
    stateStore: main
    inputs: [late]
    delivery: {maxStreams: "${param:CAP}", receiptsPerStream: 4}
"#;

fn compile_with(
    text: &str,
    parameters: &BTreeMap<String, Value>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text)?;
    let factories = factories();
    let providers = providers();
    compile(
        &definition,
        &CompileContext::new(&factories, INSTANCE)
            .with_provider_registry(&providers)
            .with_parameters(parameters),
    )
}

/// The addresses each field's reference lands at.
fn sites(desired: &DesiredInstance) -> BTreeMap<String, Vec<ReferenceAddress>> {
    let mut sites: BTreeMap<String, Vec<ReferenceAddress>> = BTreeMap::new();
    for site in &desired.configuration.references {
        sites
            .entry(site.location(&desired.topology))
            .or_default()
            .push(site.address.clone());
    }
    sites
}

fn edge(desired: &DesiredInstance, from: &str, to: &str) -> EdgeDefinition {
    relationship(desired, from, to).definition.clone()
}

/// The entry generated for a component's slot: `<kind>/<component id>`.
fn resource(desired: &DesiredInstance, kind: &str, component: &str) -> ResourceId {
    ResourceId::try_new(format!("{kind}/{}", id(desired, component))).unwrap()
}

#[test]
fn references_outside_config_compile_to_their_values_and_record_where_they_land() {
    let desired = compile_with(SETTINGS, &BTreeMap::new()).unwrap();
    let late = edge(&desired, "orders", "late");
    let journal_reader = edge(&desired, "feed", "late");
    let kept = edge(&desired, "late", "kept");
    let audit = edge(&desired, "late", "audit");
    assert_eq!(
        relationship(&desired, "orders", "late").pipe,
        DesiredPipe::Bounded { capacity: 16 }
    );
    assert!(
        relationship(&desired, "orders", "late")
            .policy
            .propagate_failure
    );
    assert_eq!(
        relationship(&desired, "late", "audit").pipe,
        DesiredPipe::Bounded { capacity: 32 }
    );
    let late_config = configuration(&desired, "late");
    assert_eq!(
        late_config["query"],
        literal(json!("MATCH (o) WHERE o.total > 25 RETURN o"))
    );
    assert_eq!(
        configuration(&desired, "orders")["port"],
        literal(json!(5432))
    );
    let channel = ResourceId::try_new(format!("qos/{}/out/main", id(&desired, "late"))).unwrap();
    let journal = ResourceId::try_new(format!("qos/{}/out/main", id(&desired, "feed"))).unwrap();
    let delivery = resource(&desired, "delivery", "audit");
    let snapshots = resource(&desired, "output-snapshots", "kept");
    let ResourceEntry::Qos {
        channel: settings, ..
    } = &desired.topology.resource_configurations[&channel]
    else {
        panic!("a qos channel");
    };
    assert_eq!(settings.capacity.get(), 16);

    let connection = |edge: &EdgeDefinition, setting| ReferenceAddress::Connection {
        edge: edge.clone(),
        setting,
    };
    let entry = |resource: &ResourceId, setting| ReferenceAddress::Resource {
        resource: resource.clone(),
        setting,
    };
    let configuration =
        |name: &str, pointer: &str, json_type: Option<&str>| ReferenceAddress::Configuration {
            component: id(&desired, name),
            pointer: pointer.into(),
            json_type: json_type.map(str::to_owned),
        };
    let expected: BTreeMap<String, Vec<ReferenceAddress>> = BTreeMap::from([
        (
            "defaults.pipeCapacity".into(),
            vec![connection(&audit, ConnectionSetting::Capacity)],
        ),
        (
            "stateStores.main.config.path".into(),
            vec![ReferenceAddress::Provider {
                role: super::super::super::ResourceRole::StateStore,
                name: "main".into(),
                pointer: "/path".into(),
                json_type: None,
            }],
        ),
        (
            "sources.orders.config.port".into(),
            vec![configuration("orders", "/port", Some("integer"))],
        ),
        (
            "sources.feed.admission.capacity".into(),
            vec![
                entry(&journal, ResourceSetting::Capacity),
                connection(&journal_reader, ConnectionSetting::Capacity),
            ],
        ),
        (
            "continuousModels.late.inputs[0].pipe.capacity".into(),
            vec![connection(&late, ConnectionSetting::Capacity)],
        ),
        (
            "continuousModels.late.inputs[0].policy.propagateFailure".into(),
            vec![connection(&late, ConnectionSetting::PropagateFailure)],
        ),
        (
            "continuousModels.late.inputs[0].config.nodes[0]".into(),
            vec![configuration("late", "/inputs/0/nodes/0", Some("string"))],
        ),
        (
            "continuousModels.late.config.query".into(),
            vec![configuration("late", "/query", None)],
        ),
        (
            "continuousModels.kept.snapshots.maxReaders".into(),
            vec![entry(&snapshots, ResourceSetting::MaxReaders)],
        ),
        (
            "continuousModels.kept.inputs[0].pipe.capacity".into(),
            vec![
                entry(&channel, ResourceSetting::Capacity),
                connection(&kept, ConnectionSetting::Capacity),
            ],
        ),
        (
            "reactions.audit.delivery.maxStreams".into(),
            vec![entry(&delivery, ResourceSetting::MaxStreams)],
        ),
    ]);
    assert_eq!(sites(&desired), expected);
    // The parameter declarations are stored; the authored defaults keep
    // their reference as written.
    assert_eq!(desired.parameters.len(), 5);
    assert_eq!(
        desired.defaults.as_ref().unwrap().pipe_capacity,
        Some(Setting::Reference(
            "${env:DRASI_RUN_VALUES_PIPES:-32}".into()
        ))
    );
    assert_eq!(
        serde_json::from_value::<DesiredInstance>(serde_json::to_value(&desired).unwrap()).unwrap(),
        desired
    );
}

#[test]
fn a_later_run_resolves_every_site_with_its_own_values() {
    let stored = compile_with(SETTINGS, &BTreeMap::new()).unwrap();
    std::env::set_var("DRASI_RUN_VALUES_PIPES", "48");
    let parameters = BTreeMap::from([("CAP".to_owned(), json!(64)), ("LIMIT".into(), json!("30"))]);
    let resolution = resolve(&stored, &parameters).unwrap();
    std::env::remove_var("DRASI_RUN_VALUES_PIPES");
    let desired = &resolution.desired;
    assert_eq!(
        relationship(desired, "orders", "late").pipe,
        DesiredPipe::Bounded { capacity: 64 }
    );
    assert_eq!(
        relationship(desired, "late", "audit").pipe,
        DesiredPipe::Bounded { capacity: 48 }
    );
    let DesiredPipe::Qos(pipe) = &relationship(desired, "late", "kept").pipe else {
        panic!("a qos pipe");
    };
    assert_eq!(pipe.definition.capacity.get(), 64);
    assert_eq!(
        configuration(desired, "late")["query"],
        literal(json!("MATCH (o) WHERE o.total > 30 RETURN o"))
    );
    let delivery = resource(desired, "delivery", "audit");
    let ResourceEntry::DeliveryReaction(ledger) =
        &desired.topology.resource_configurations[&delivery]
    else {
        panic!("a delivery ledger");
    };
    assert_eq!(ledger.max_streams.get(), 64);
    // The references themselves are unchanged.
    assert_eq!(desired.configuration, stored.configuration);
    let changed: BTreeSet<_> = resolution
        .changed
        .iter()
        .map(|site| site.location(&desired.topology))
        .collect();
    assert!(changed.contains("defaults.pipeCapacity"));
    assert!(changed.contains("continuousModels.late.config.query"));
    assert!(!changed.contains("sources.orders.config.port"));
    // A site written in a component's entry names the component by ID.
    let query = resolution
        .changed
        .iter()
        .find(|site| site.location(&desired.topology) == "continuousModels.late.config.query")
        .unwrap();
    assert_eq!(query.component, Some(id(desired, "late")));
    assert_eq!(query.field, "config.query");
    // A run with the same values changes nothing.
    assert!(resolve(&stored, &BTreeMap::new())
        .unwrap()
        .changed
        .is_empty());
}

#[test]
fn a_reference_that_does_not_resolve_is_refused_at_its_field() {
    let text = "version: 1\nparameters:\n  CAP: {default: 4}\nsources:\n  orders: {kind: test.source/source}\n\
                continuousModels:\n  late:\n    kind: test.continuous-model/model\n    inputs:\n      - from: orders\n        \
                pipe: {capacity: \"${env:DRASI_RUN_VALUES_UNSET}\", maxBytes: \"${param:CAP}\"}\n        \
                policy: {activation: \"${param:MISSING}\", requiredForBinding: \"x-${param:CAP}\"}\n";
    let error = compile_with(text, &BTreeMap::from([("EXTRA".into(), json!(1))])).unwrap_err();
    let at = |location| refused_at(&error, location);
    assert!(at("continuousModels.late.inputs[0].pipe.capacity")
        .contains("the environment variable DRASI_RUN_VALUES_UNSET is unset"));
    assert!(at("continuousModels.late.inputs[0].policy.activation")
        .contains("parameter MISSING is not declared"));
    assert!(
        at("continuousModels.late.inputs[0].policy.requiredForBinding")
            .contains("only a string setting takes a reference inside a longer string")
    );
    assert!(at("parameters.EXTRA").contains("does not declare"));

    let stored = compile_with(SETTINGS, &BTreeMap::new()).unwrap();
    let error = match resolve(
        &stored,
        &BTreeMap::from([("CAP".to_owned(), json!("lots")), ("LIMIT".into(), json!({"a": 1}))]),
    ) {
        Err(error) => error,
        Ok(_) => panic!("the values do not resolve"),
    };
    assert!(
        refused_at(&error, "continuousModels.late.inputs[0].pipe.capacity")
            .starts_with("`${param:CAP}`: resolves to \"lots\"")
    );
    assert!(refused_at(&error, "continuousModels.late.config.query")
        .contains("cannot be part of a longer string"));
}

#[test]
fn a_reference_where_the_graph_s_shape_is_written_is_refused_naming_the_field() {
    let text = r#"
version: 1
stateStores:
  main: {kind: "${env:STORE_KIND}"}
identityProviders:
  login: {kind: test.identity-provider/identity, context: {tenant: "${param:TENANT}"}}
sources:
  "${env:NAME}": {kind: test.source/source}
  orders: {kind: "${env:KIND}", version: "${env:VERSION}"}
  feed: {kind: test.source/feed, description: "${env:TEXT}", streams: {out: "${env:STREAM}"}}
bootstrapProviders:
  history: {kind: test.bootstrap-provider/provider}
continuousModels:
  late:
    kind: test.continuous-model/model
    stateStore: "${env:STORE}"
    identity: "${env:IDENTITY}"
    controlInputs: ["${env:CONTROL}"]
    bootstrap: {provider: "${env:PROVIDER}"}
    inputs:
      - "${env:INPUT}"
      - {from: "${param:FROM}", port: "${env:PORT}", toPort: "${env:TO_PORT}", as: "${env:LABEL}", pipe: {stateStore: "${env:PIPE_STORE}"}}
"#;
    let error = compile_yaml(text).unwrap_err();
    for (location, field) in [
        ("stateStores.main.kind", "kind"),
        ("identityProviders.login.context.tenant", "tenant"),
        ("sources.${env:NAME}", "name"),
        ("sources.orders.kind", "kind"),
        ("sources.orders.version", "version"),
        ("sources.feed.description", "description"),
        ("sources.feed.streams.out", "out"),
        ("continuousModels.late.stateStore", "stateStore"),
        ("continuousModels.late.identity", "identity"),
        ("continuousModels.late.controlInputs[0]", "controlInputs"),
        ("continuousModels.late.bootstrap.provider", "provider"),
        ("continuousModels.late.inputs[0]", "inputs"),
        ("continuousModels.late.inputs[1].from", "from"),
        ("continuousModels.late.inputs[1].port", "port"),
        ("continuousModels.late.inputs[1].toPort", "toPort"),
        ("continuousModels.late.inputs[1].as", "as"),
        (
            "continuousModels.late.inputs[1].pipe.stateStore",
            "stateStore",
        ),
    ] {
        assert!(
            error.issues.contains(&DefinitionIssue::new(
                location,
                format!("`{field}` takes no reference: it is part of the graph's shape, so a change at start would rename, rewire or remove components; write its value"),
            )),
            "no shape refusal at {location}: {error}"
        );
    }
    let error = GraphDefinition::from_yaml(
        "version: 1\nsources:\n  s: {kind: k, id: \"${env:ID}\", completion: \"${env:C}\", inputMerge: \"${env:M}\", autoStart: \"${env:A}\"}\n",
    )
    .unwrap_err();
    for field in ["id", "completion", "inputMerge", "autoStart"] {
        assert!(
            refused_at(&error, &format!("sources.s.{field}"))
                .starts_with(&format!("`{field}` takes no reference")),
            "{error}"
        );
    }
}

#[test]
fn a_parameter_cannot_fill_a_secret_setting() {
    assert_eq!(
        refusal(
            "version: 1\nparameters:\n  P: {default: x}\nsources:\n  orders: {kind: test.source/source, config: {password: \"${param:P}\"}}\n",
            "sources.orders.config.password"
        ),
        "a parameter cannot fill a secret setting; write `${secret:NAME}` or `${env:NAME}`"
    );
}

#[test]
fn a_store_s_config_takes_a_parameter_in_its_declaration_and_its_entry() {
    let text = "version: 1\nparameters:\n  ARCHIVE: {default: false}\n  DIR: {default: /data}\n\
                stateStores:\n  history: {kind: drasi.state-store/memory, config: {enableArchive: \"${param:ARCHIVE}\"}}\n  \
                main: {kind: test.state-store/indexes, config: {path: \"${param:DIR}/indexes\"}}\n\
                continuousModels:\n  past: {kind: test.continuous-model/stateful, stateStore: history}\n  \
                kept: {kind: test.continuous-model/stateful, stateStore: main}\n";
    let stored = compile_with(text, &BTreeMap::new()).unwrap();
    let entry = |desired: &DesiredInstance, name: &str| {
        desired.topology.resource_configurations[&ResourceId::try_new(name).unwrap()].clone()
    };
    assert_eq!(
        entry(&stored, "state-store/history"),
        ResourceEntry::MemoryStateStore {
            enable_archive: false
        }
    );
    let parameters = BTreeMap::from([
        ("ARCHIVE".to_owned(), json!("true")),
        ("DIR".to_owned(), json!("/var/drasi")),
    ]);
    let resolved = resolve(&stored, &parameters).unwrap().desired;
    assert_eq!(
        entry(&resolved, "state-store/history"),
        ResourceEntry::MemoryStateStore {
            enable_archive: true
        }
    );
    let ResourceEntry::StateStore {
        provider: drasi_contracts::resources::ProviderReference::Factory(selector),
        ..
    } = entry(&resolved, "state-store/main")
    else {
        panic!("a factory store");
    };
    assert_eq!(
        selector.configuration[&Arc::<str>::from("path")],
        literal(json!("/var/drasi/indexes"))
    );
    let config = |name: &str| {
        resolved
            .providers
            .iter()
            .find(|provider| provider.name == name)
            .and_then(|provider| provider.config.clone())
            .unwrap()
    };
    assert_eq!(config("history")["enableArchive"], literal(json!(true)));
    assert_eq!(config("main")["path"], literal(json!("/var/drasi/indexes")));
}

/// A temporary file's limit takes a reference, recorded where it lands and
/// resolved again for a later run; the state transfer selects a form, so a
/// reference in its place is refused naming the field (3.10).
#[test]
fn a_temporary_files_limit_takes_a_reference_and_the_state_transfer_does_not() {
    let text = |transfer: &str| {
        format!(
            "version: 1\nparameters:\n  BYTES: {{default: 1024}}\nsources:\n  orders: {{kind: test.source/source}}\n\
             continuousModels:\n  late:\n    kind: test.continuous-model/model\n    inputs:\n      - from: orders\n        \
             policy: {{stateTransfer: {transfer}}}\n"
        )
    };
    let stored = compile_with(
        &text("{temporaryFile: {maxFileBytes: \"${param:BYTES}\"}}"),
        &BTreeMap::new(),
    )
    .unwrap();
    let file = |bytes: u64| StateTransfer::TemporaryFile {
        max_file_bytes: std::num::NonZeroU64::new(bytes).unwrap(),
    };
    assert_eq!(
        relationship(&stored, "orders", "late")
            .policy
            .state_transfer,
        file(1024)
    );
    assert_eq!(
        sites(&stored)
            ["continuousModels.late.inputs[0].policy.stateTransfer.temporaryFile.maxFileBytes"],
        vec![ReferenceAddress::Connection {
            edge: edge(&stored, "orders", "late"),
            setting: ConnectionSetting::MaxFileBytes,
        }]
    );
    let resolution = resolve(
        &stored,
        &BTreeMap::from([("BYTES".to_owned(), json!(2048))]),
    )
    .unwrap();
    assert_eq!(
        relationship(&resolution.desired, "orders", "late")
            .policy
            .state_transfer,
        file(2048)
    );
    let error = compile_with(
        &text("{temporaryFile: {maxFileBytes: \"${param:BYTES}\"}}"),
        &BTreeMap::from([("BYTES".to_owned(), json!(0))]),
    )
    .unwrap_err();
    assert!(refused_at(
        &error,
        "continuousModels.late.inputs[0].policy.stateTransfer.temporaryFile.maxFileBytes"
    )
    .contains("at least 1"));
    let error = compile_with(&text("\"${env:TRANSFER}\""), &BTreeMap::new()).unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.late.inputs[0].policy.stateTransfer"),
        "`stateTransfer` takes no reference: it is part of the graph's shape, or a setting written literally"
    );
}
