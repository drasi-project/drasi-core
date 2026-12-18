// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! References in `config`, positions that name components or namespaces,
//! and the stores and providers.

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
      inputs: []
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "sources.orders.config.password").contains("this setting is secret"));
    assert!(refused_at(&error, "sources.orders.config.host").contains("inside a longer string"));
    assert!(refused_at(&error, "continuousModels.late.config.token")
        .contains("cannot take a reference with a default"));
    assert!(refused_at(&error, "continuousModels.late.config.query").contains("is ambiguous"));
    assert_eq!(
        refused_at(&error, "continuousModels.late.config.inputs"),
        "`inputs` is a derived setting (`inputs`): DrasiLib fills it in from the graph, and an author never writes it"
    );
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
        error.issues.len() >= 7,
        "every problem is reported: {error}"
    );

    let error = compile_yaml(
        "version: 1\nsources:\n  orders: {kind: test.source/source, config: {host: \"${secret:HOST}\"}}\n",
    )
    .unwrap_err();
    assert!(refused_at(&error, "sources.orders.config.host").contains("declares no secret store"));
}

#[test]
fn positions_that_name_components_and_namespaces_are_filled() {
    let text = r#"
version: 1
sources:
  orders: {kind: test.source/source}
  feed: {kind: test.source/feed}
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [orders]
    config:
      target: orders
      readers: [{component: feed}]
      namespace: orders
"#;
    let desired = compile_yaml(text).unwrap();
    let late = configuration(&desired, "late");
    let orders = id(&desired, "orders");
    assert_eq!(late["target"], literal(json!(orders.to_string())));
    assert_eq!(
        late["readers"],
        literal(json!([{"component": id(&desired, "feed").to_string()}]))
    );
    assert_eq!(late["namespace"], literal(json!(orders.to_string())));

    let error = compile_yaml(&text.replace("target: orders", "target: missing")).unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.late.config.target"),
        "this setting requires component `missing` [R3]; this definition declares no \
         component `missing`: declare it, or name a component this definition declares"
    );
    // A namespace is filled once the producer is described, so its refusal
    // comes from a definition without other problems.
    assert_eq!(
        refusal(
            &text.replace("namespace: orders", "namespace: feed"),
            "continuousModels.late.config.namespace"
        ),
        "kind `test.source/feed` declares no record namespace for its port `out`, so `feed` cannot be named here"
    );
}

#[test]
fn a_setting_the_ports_derive_from_takes_no_reference() {
    let message = refusal(
        "version: 1\nsources:\n  orders: {kind: test.source/source, config: {late: \"${env:LATE}\"}}\n",
        "sources.orders.config.late",
    );
    assert!(
        message.contains("determines the component's ports"),
        "{message}"
    );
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
    // The program supplies the application store `shared`, which provides
    // `persistence`.
    let host = crate::definition::HostFacts::new()
        .with_application_store("shared", vec![Claim::component(Capability::Persistence)]);
    let compile_yaml = |text: &str| {
        let definition = GraphDefinition::from_yaml(text).unwrap();
        let (factories, providers) = (factories(), providers());
        compile(
            &definition,
            &CompileContext::new(&factories, INSTANCE)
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
continuousModels:
  late: {kind: test.continuous-model/stateful, stateStore: scratch, identity: login}
  kept: {kind: test.continuous-model/stateful, stateStore: shared}
  past: {kind: test.continuous-model/stateful, stateStore: history}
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
        configuration(&desired, "late")["volatile"],
        literal(json!(true))
    );
    assert_eq!(
        configuration(&desired, "kept")["volatile"],
        literal(json!(false))
    );
    assert_eq!(
        record(&desired, "late").bindings.identity,
        Some(IdentityBinding::Provider("login".into()))
    );
    let late = id(&desired, "late");
    let ComponentConstruction::Factory(specification) = &component(&desired, "late").construction
    else {
        panic!("late has a factory");
    };
    assert_eq!(
        specification.dependencies["identity"],
        vec![ResourceId::try_new("identity-provider/login").unwrap()]
    );
    assert_eq!(
        specification.dependencies["processing"],
        vec![ResourceId::try_new(format!("processing/{late}")).unwrap()]
    );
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
