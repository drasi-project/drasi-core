// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Environment and parameter references outside a component's secret
//! settings: compiled with the values of this run, recorded where they land,
//! refused where the graph's shape is written, and resolved again for a later
//! run (3.10, 3.11).

use serde_json::json;

use super::*;
use crate::definition::DefinitionIssue;
use crate::management::references::resolve;
use crate::management::ReferenceAddress;

const SETTINGS: &str = r#"
version: 1
parameters:
  PORT: {default: 5432}
  LIMIT: {default: 25}
  HOST: {default: db}
  DIR: {default: /data}
  EXTRA: {env: DRASI_RUN_VALUES_EXTRA, default: 7}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: "${param:DIR}/indexes"}}
sources:
  orders:
    kind: test.source/source
    config: {port: "${param:PORT}", host: "${param:HOST}"}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config:
      query: "MATCH (o) WHERE o.total > ${param:LIMIT} RETURN o"
reactions:
  email:
    kind: test.reaction/forms
    inputs: [orders]
    config: {count: 1, size: 1, share: 1.5, on: true, counts: ["${param:PORT}", "${param:EXTRA}"]}
"#;

fn compile_with(
    text: &str,
    parameters: &BTreeMap<String, Value>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text)?;
    let component_types = component_types();
    let providers = providers();
    compile(
        &definition,
        &CompileContext::new(&component_types, INSTANCE)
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

#[test]
fn references_compile_to_their_values_and_record_where_they_land() {
    let desired = compile_with(SETTINGS, &BTreeMap::new()).unwrap();
    let late_config = configuration(&desired, "late");
    assert_eq!(
        late_config["query"],
        literal(json!("MATCH (o) WHERE o.total > 25 RETURN o"))
    );
    assert_eq!(
        configuration(&desired, "orders")["port"],
        literal(json!(5432))
    );
    assert_eq!(
        configuration(&desired, "email")["counts"],
        literal(json!([5432, 7]))
    );
    let configuration =
        |name: &str, pointer: &str, json_type: Option<&str>| ReferenceAddress::Configuration {
            component: id(&desired, name),
            pointer: pointer.into(),
            json_type: json_type.map(str::to_owned),
        };
    let expected: BTreeMap<String, Vec<ReferenceAddress>> = BTreeMap::from([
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
            "sources.orders.config.host".into(),
            vec![configuration("orders", "/host", Some("string"))],
        ),
        (
            "reactions.email.config.counts[0]".into(),
            vec![configuration("email", "/counts/0", Some("integer"))],
        ),
        (
            "reactions.email.config.counts[1]".into(),
            vec![configuration("email", "/counts/1", Some("integer"))],
        ),
        (
            "continuousModels.late.config.query".into(),
            vec![configuration("late", "/query", None)],
        ),
    ]);
    assert_eq!(sites(&desired), expected);
    // The parameter declarations are stored.
    assert_eq!(desired.parameters.len(), 5);
    assert_eq!(
        serde_json::from_value::<DesiredInstance>(serde_json::to_value(&desired).unwrap()).unwrap(),
        desired
    );
}

#[test]
fn a_later_run_resolves_every_site_with_its_own_values() {
    let stored = compile_with(SETTINGS, &BTreeMap::new()).unwrap();
    std::env::set_var("DRASI_RUN_VALUES_EXTRA", "9");
    let parameters =
        BTreeMap::from([("HOST".to_owned(), json!("replica")), ("LIMIT".into(), json!("30"))]);
    let resolution = resolve(&stored, &parameters).unwrap();
    std::env::remove_var("DRASI_RUN_VALUES_EXTRA");
    let desired = &resolution.desired;
    assert_eq!(
        configuration(desired, "email")["counts"],
        literal(json!([5432, 9]))
    );
    assert_eq!(
        configuration(desired, "orders")["host"],
        literal(json!("replica"))
    );
    assert_eq!(
        configuration(desired, "late")["query"],
        literal(json!("MATCH (o) WHERE o.total > 30 RETURN o"))
    );
    // The references themselves are unchanged.
    assert_eq!(desired.configuration, stored.configuration);
    let changed: BTreeSet<_> = resolution
        .changed
        .iter()
        .map(|site| site.location(&desired.topology))
        .collect();
    assert!(changed.contains("reactions.email.config.counts[1]"));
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
    let text = r#"
version: 1
parameters:
  CAP: {default: 4}
instance: {shutdownTimeoutMs: "x-${param:CAP}", activationTimeoutMs: "${env:DRASI_RUN_VALUES_UNSET}"}
sources:
  orders:
    kind: test.source/source
    config: {host: "${param:MISSING}"}
"#;
    let error = compile_with(text, &BTreeMap::from([("EXTRA".into(), json!(1))])).unwrap_err();
    let at = |location| refused_at(&error, location);
    assert!(at("instance.activationTimeoutMs")
        .contains("the environment variable DRASI_RUN_VALUES_UNSET is unset"));
    assert!(at("sources.orders.config.host").contains("parameter MISSING is not declared"));
    assert!(at("instance.shutdownTimeoutMs")
        .contains("only a string setting takes a reference inside a longer string"));
    assert!(at("parameters.EXTRA").contains("does not declare"));

    let text = r#"
version: 1
parameters:
  ARCHIVE: {default: true}
  LIMIT: {default: 25}
stateStores:
  scratch: {kind: drasi.state-store/memory, config: {enableArchive: "${param:ARCHIVE}"}}
sources:
  orders: {kind: test.source/stored, stateStore: scratch}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config: {query: "MATCH (o) WHERE o.total > ${param:LIMIT} RETURN o"}
"#;
    let stored = compile_with(text, &BTreeMap::new()).unwrap();
    let error = match resolve(
        &stored,
        &BTreeMap::from([("ARCHIVE".to_owned(), json!("lots")), ("LIMIT".into(), json!({"a": 1}))]),
    ) {
        Err(error) => error,
        Ok(_) => panic!("the values do not resolve"),
    };
    assert!(
        refused_at(&error, "stateStores.scratch.config.enableArchive")
            .starts_with("`${param:ARCHIVE}`: resolves to \"lots\"")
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
  feed: {kind: test.source/feed, description: "${env:TEXT}"}
bootstrapProviders:
  history: {kind: test.bootstrap-provider/provider}
continuousModels:
  late:
    kind: test.continuous-model/model
    stateStore: "${env:STORE}"
    identity: "${env:IDENTITY}"
    bootstrap: {provider: "${env:PROVIDER}"}
    inputs:
      - "${env:INPUT}"
      - {from: "${param:FROM}", port: "${env:PORT}", toPort: "${env:TO_PORT}"}
"#;
    let error = compile_yaml(text).unwrap_err();
    for (location, field) in [
        ("stateStores.main.kind", "kind"),
        ("identityProviders.login.context.tenant", "tenant"),
        ("sources.${env:NAME}", "name"),
        ("sources.orders.kind", "kind"),
        ("sources.orders.version", "version"),
        ("sources.feed.description", "description"),
        ("continuousModels.late.stateStore", "stateStore"),
        ("continuousModels.late.identity", "identity"),
        ("continuousModels.late.bootstrap.provider", "provider"),
        ("continuousModels.late.inputs[0]", "inputs"),
        ("continuousModels.late.inputs[1].from", "from"),
        ("continuousModels.late.inputs[1].port", "port"),
        ("continuousModels.late.inputs[1].toPort", "toPort"),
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
        "version: 1\nsources:\n  s: {kind: k, id: \"${env:ID}\", autoStart: \"${env:A}\"}\n",
    )
    .unwrap_err();
    for field in ["id", "autoStart"] {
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
                sources:\n  past: {kind: test.source/stored, stateStore: history}\n\
                continuousModels:\n  \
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
