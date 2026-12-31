// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! References in `config`, positions that name components, and the stores
//! and providers.

use serde_json::json;

use super::*;

fn reference(resource: &str, key: &str, secret: bool) -> ConfigurationValue {
    ConfigurationValue::Reference {
        resource: ResourceId::try_new(resource).unwrap(),
        key: key.into(),
        secret,
    }
}

#[test]
fn references_are_stored_unresolved_with_their_secret_flag() {
    let desired = compile_yaml(
        r#"
version: 1
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
sources:
  orders:
    kind: test.source/source
    config:
      host: ${env:PGHOST:-localhost}
      port: ${env:PGPORT}
      password: ${secret:PG_PASSWORD}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config:
      token: ${env:TOKEN}
      query: "MATCH (o) WHERE o.note = '$${env:NOT_A_REFERENCE}' RETURN o"
"#,
    )
    .unwrap();
    let orders = configuration(&desired, "orders");
    assert_eq!(
        orders["host"],
        ConfigurationValue::Fallback {
            resource: ResourceId::try_new("configuration").unwrap(),
            key: "env:PGHOST".into(),
            default: json!("localhost"),
        }
    );
    assert_eq!(
        orders["port"],
        reference("configuration", "env:PGPORT", false)
    );
    assert_eq!(
        orders["password"],
        reference("secret-store/vault", "secret:PG_PASSWORD", true)
    );
    let late = configuration(&desired, "late");
    assert_eq!(late["token"], reference("configuration", "env:TOKEN", true));
    assert_eq!(
        late["query"],
        literal(json!(
            "MATCH (o) WHERE o.note = '${env:NOT_A_REFERENCE}' RETURN o"
        ))
    );
    let configuration_id = ResourceId::try_new("configuration").unwrap();
    assert_eq!(
        desired.topology.resource_configurations[&configuration_id],
        ResourceEntry::Configuration {}
    );
    assert_eq!(
        desired.configuration.resource_origins[&configuration_id],
        ResourceOrigin::Graph
    );
    let vault = ResourceId::try_new("secret-store/vault").unwrap();
    let ResourceEntry::SecretStore {
        provider: drasi_contracts::resources::ProviderReference::Factory(selector),
    } = &desired.topology.resource_configurations[&vault]
    else {
        panic!("a secret store entry");
    };
    assert_eq!(
        selector.configuration[&std::sync::Arc::<str>::from("key")],
        reference("configuration", "env:VAULT_KEY", true)
    );
    let stored = serde_json::to_string(&desired).unwrap();
    assert!(!stored.contains("PG_PASSWORD\":\"") && stored.contains("secret:PG_PASSWORD"));
}

#[test]
fn secret_settings_take_only_references_without_defaults() {
    let error = compile_yaml(
        r#"
version: 1
secretStores:
  a: {kind: test.secret-store/secrets, config: {path: /a}}
  b: {kind: test.secret-store/secrets, config: {path: /b, key: "${secret:a/KEY}"}}
  c: {kind: test.secret-store/secrets, config: {path: /c, key: "${secret:c/KEY}"}}
sources:
  orders:
    kind: test.source/source
    config:
      password: hunter2
      host: "db-${env:HOST}"
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config:
      token: ${env:TOKEN:-open}
      query: ${secret:QUERY}
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "sources.orders.config.password").contains("this setting is secret"));
    assert!(refused_at(&error, "sources.orders.config.host").contains("inside a longer string"));
    assert!(refused_at(&error, "continuousModels.late.config.token")
        .contains("cannot take a reference with a default"));
    assert!(refused_at(&error, "continuousModels.late.config.query").contains("is ambiguous"));
    // A secret store's own settings reference only the environment, whichever
    // store a secret reference names: the Host refuses any other.
    for store in ["b", "c"] {
        assert_eq!(
            refused_at(&error, &format!("secretStores.{store}.config.key")),
            format!(
                "secret store `{store}` may reference only the environment in its own settings \
                 (`${{env:NAME}}` or `${{env-json:NAME}}`), not a secret"
            )
        );
    }
    assert!(
        error.issues.len() >= 6,
        "every problem is reported: {error}"
    );
}

/// A secret reference to a store no entry declares is no fault
/// (`graph_topology.qnt`, T2): it is bound by the store's ID, or, when it
/// names no store and none is declared, by the scope's reserved ID, and the
/// component waits for the store.
#[test]
fn a_reference_to_an_absent_secret_store_is_bound_by_id() {
    let desired = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/source, config: {host: \"${secret:HOST}\", password: \"${secret:vault/PW}\"}}\n",
    )
    .unwrap();
    let orders = configuration(&desired, "orders");
    let scope =
        crate::management::scope_resource(crate::definition::ResourceRole::SecretStore).unwrap();
    assert_eq!(
        orders["host"],
        reference(scope.as_str(), "secret:HOST", true)
    );
    assert_eq!(
        orders["password"],
        reference("secret-store/vault", "secret:PW", true)
    );
}

/// `port` can be left out, so the schema of its value has two types.
#[test]
fn an_environment_value_fills_a_number_that_can_be_left_out() {
    // This variable is this test's own; nextest runs it in its own process.
    std::env::set_var("DRASI_REFERENCE_TEST_PORT", "5432");
    let desired = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/source, config: {port: \"${env:DRASI_REFERENCE_TEST_PORT}\"}}\n",
    )
    .unwrap();
    assert_eq!(
        configuration(&desired, "orders")["port"],
        reference("configuration", "env:DRASI_REFERENCE_TEST_PORT", false)
    );
}

/// A setting of `test.reaction/forms` with a text that fits it, in each form that the
/// schema of a type can give a number and a boolean.
const FORMS: [(&str, &str, &str); 12] = [
    ("count", "@", "-5"),
    ("size", "@", "5"),
    ("share", "@", "0.5"),
    ("on", "@", "true"),
    ("countOr3", "@", "5"),
    ("onOrTrue", "@", "false"),
    ("maybeCount", "@", "5"),
    ("maybeShare", "@", "2"),
    ("maybeOn", "@", "true"),
    ("counts", "[1, \"@\"]", "5"),
    ("switches", "[\"@\", false]", "true"),
    ("limits", "{most: \"@\"}", "5"),
];

/// A definition with `reference` at one setting of `email`, and what it must have.
fn form(setting: &str, written: &str, reference: &str) -> String {
    let must = [("count", "1"), ("size", "1"), ("share", "1.5"), ("on", "true")];
    let must = must.into_iter().filter(|(name, _)| *name != setting);
    let mut config: Vec<_> = must
        .map(|(name, value)| format!("{name}: {value}"))
        .collect();
    let written = match written {
        "@" => format!("\"{reference}\""),
        _ => written.replace('@', reference),
    };
    config.push(format!("{setting}: {written}"));
    let config = config.join(", ");
    format!(
        "version: 1\nreactions:\n  email: {{kind: test.reaction/forms, config: {{{config}}}}}\n"
    )
}

#[test]
fn every_form_of_a_number_and_a_boolean_takes_a_value_from_the_environment() {
    for (setting, written, text) in FORMS {
        std::env::set_var("DRASI_REFERENCE_TEST_FORM", text);
        for reference in [
            "${env:DRASI_REFERENCE_TEST_FORM}".to_owned(),
            "${env-json:DRASI_REFERENCE_TEST_FORM}".to_owned(),
            format!("${{env:DRASI_REFERENCE_TEST_UNSET:-{text}}}"),
        ] {
            let compiled = compile_yaml(&form(setting, written, &reference));
            assert!(compiled.is_ok(), "{setting}: {reference}: {compiled:?}");
        }
    }
}

#[test]
fn every_form_of_a_number_and_a_boolean_waits_for_a_variable_that_is_not_set() {
    for (setting, written, _) in FORMS {
        let compiled = compile_yaml(&form(setting, written, "${env:DRASI_REFERENCE_TEST_UNSET}"));
        assert!(compiled.is_ok(), "{setting}: {compiled:?}");
    }
}

/// The reference that gave a value stands in the refusal of that value, and in no other.
#[test]
fn a_refused_value_names_the_reference_that_gave_it() {
    std::env::set_var("DRASI_REFERENCE_TEST_WORD", "five");
    let word = "${env:DRASI_REFERENCE_TEST_WORD}";
    for (setting, written, place) in [
        ("count", "@", "count"),
        ("maybeOn", "@", "maybeOn"),
        ("counts", "[1, \"@\"]", "counts[1]"),
    ] {
        let error = compile_yaml(&form(setting, written, word)).unwrap_err();
        assert_eq!(error.issues.len(), 1, "{error}");
        let message = refused_at(&error, &format!("reactions.email.config.{place}"));
        let named = format!("with {word} as resolved now: does not fit: invalid type");
        assert!(message.starts_with(&named), "{setting}: {message}");
    }
    let error = compile_yaml(
        &form("count", "@", word)
            .replace("on: true", "on: 7")
            .replace(
                "version: 1\n",
                "version: 1\nparameters: {SIZE: {default: -5}}\n",
            )
            .replace("size: 1", "size: \"${param:SIZE}\""),
    )
    .unwrap_err();
    let on = refused_at(&error, "reactions.email.config.on");
    assert!(!on.contains("as resolved now"), "{on}");
    let size = refused_at(&error, "reactions.email.config.size");
    assert!(
        size.starts_with("with ${param:SIZE} as resolved now: "),
        "{size}"
    );
}

/// A secret is not read for a check, so no refusal can show it.
#[test]
fn a_refusal_shows_no_secret() {
    std::env::set_var("DRASI_REFERENCE_TEST_SECRET", "hunter2");
    let error = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/source, config: {port: \"${env:DRASI_REFERENCE_TEST_WORD:-x}\", password: \"${env:DRASI_REFERENCE_TEST_SECRET}\"}}\n",
    )
    .unwrap_err();
    assert_eq!(error.issues.len(), 1, "{error}");
    assert_eq!(error.issues[0].location, "sources.orders.config.port");
    assert!(!error.to_string().contains("hunter2"), "{error}");
    assert!(!error.to_string().contains("_SECRET"), "{error}");
}

#[test]
fn a_provider_depends_on_the_resources_its_settings_read_from() {
    // A store or provider is built from its resolved settings, so the
    // resource each reference reads from is a declared dependency of its
    // entry: the graph builds that resource first and gives it to the
    // provider's constructor.
    let desired = compile_yaml(
        r#"
version: 1
secretStores:
  vault: {kind: test.secret-store/secrets, config: {path: /run/secrets, key: "${env:VAULT_KEY}"}}
stateStores:
  main: {kind: test.state-store/indexes, config: {path: "${env:DATA_DIR}"}}
  spare: {kind: test.state-store/indexes, config: {path: "${env:SPARE_DIR:-/var/lib/spare}"}}
  fixed: {kind: test.state-store/indexes, config: {path: /var/lib/fixed}}
continuousModels:
  kept: {kind: test.continuous-model/stateful, stateStore: main}
  also: {kind: test.continuous-model/stateful, stateStore: spare}
  plain: {kind: test.continuous-model/stateful, stateStore: fixed}
"#,
    )
    .unwrap();
    let resource = |name: &str| ResourceId::try_new(name).unwrap();
    let reads_environment =
        BTreeMap::from([(resource("configuration"), ResourcePurpose::SecretStore)]);
    let dependencies = &desired.topology.resource_dependencies;
    assert_eq!(
        dependencies[&resource("secret-store/vault")],
        reads_environment
    );
    assert_eq!(
        dependencies[&resource("state-store/main")],
        reads_environment
    );
    // A reference with a default reads from the same resource.
    assert_eq!(
        dependencies[&resource("state-store/spare")],
        reads_environment
    );
    assert!(!dependencies.contains_key(&resource("state-store/fixed")));
    assert!(desired
        .topology
        .resources
        .iter()
        .any(|declared| declared.id == resource("configuration")));
}

#[test]
fn stores_and_providers_are_declared_with_their_entries() {
    // The program supplies the application store `shared`.
    let host = crate::definition::HostFacts::new().with_application_store("shared");
    let compile_yaml = |text: &str| {
        let definition = GraphDefinition::from_yaml(text).unwrap();
        let (component_types, providers) = (component_types(), providers());
        compile(
            &definition,
            &CompileContext::new(&component_types, INSTANCE)
                .with_provider_registry(&providers)
                .with_host_facts(&host),
        )
    };
    let desired = compile_yaml(
        r#"
version: 1
stateStores:
  history: {kind: drasi.state-store/memory, config: {enableArchive: true}}
  scratch: {kind: test.state-store/volatile-indexes}
  shared: {kind: drasi.state-store/application}
identityProviders:
  login: {kind: test.identity-provider/identity, context: {tenant: shop}}
sources:
  feed: {kind: test.source/stored, stateStore: history}
continuousModels:
  late: {kind: test.continuous-model/stateful, stateStore: scratch, identity: login}
  kept: {kind: test.continuous-model/stateful, stateStore: shared}
"#,
    )
    .unwrap();
    let entry = |name: &str| {
        desired.topology.resource_configurations[&ResourceId::try_new(name).unwrap()].clone()
    };
    assert_eq!(
        entry("state-store/history"),
        ResourceEntry::MemoryStateStore {
            enable_archive: true
        }
    );
    assert_eq!(
        entry("state-store/shared"),
        ResourceEntry::StateStore {
            provider: drasi_contracts::resources::ProviderReference::Instance("shared".into()),
            implementation: None,
            configuration_version: None,
            temporary: false,
        }
    );
    assert!(matches!(
        entry("identity-provider/login"),
        ResourceEntry::IdentityProvider { context, .. } if context["tenant"] == "shop"
    ));
    assert_eq!(
        record(&desired, "late").bindings.identity,
        Some(IdentityBinding::Provider("login".into()))
    );
    let bound = |name: &str, slot: &str| match &component(&desired, name).construction {
        ComponentConstruction::Factory(specification) => specification.dependencies[slot].clone(),
        ComponentConstruction::External { .. } => panic!("`{name}` has a type"),
    };
    let resource = |name: &str| vec![ResourceId::try_new(name).unwrap()];
    assert_eq!(
        bound("late", "identity"),
        resource("identity-provider/login")
    );
    assert_eq!(bound("late", "state"), resource("state-store/scratch"));
    assert_eq!(bound("kept", "state"), resource("state-store/shared"));
    let names: Vec<_> = desired
        .providers
        .iter()
        .map(|provider| (provider.role, provider.name.as_str()))
        .collect();
    use super::super::super::ResourceRole::*;
    assert_eq!(
        names,
        [
            (StateStore, "history"),
            (StateStore, "scratch"),
            (StateStore, "shared"),
            (IdentityProvider, "login")
        ]
    );
}
