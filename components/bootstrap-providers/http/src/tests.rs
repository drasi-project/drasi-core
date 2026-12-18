// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_plugin_sdk::contracts::{BootstrapLabels, ComponentId, StreamId};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_plugin_sdk::{__host::ExportedPlugin, wire::Scope, ServedSource};
use serde_json::{json, Value};

const SOURCE_ID: &str = "4a4b64d8-9d8b-5ddd-867d-2f925822946c";

fn session() -> Result<BootstrapSession> {
    Ok(BootstrapSession::new(
        Some(ServedSource {
            source: ComponentId::try_new(SOURCE_ID)?,
            stream: StreamId::try_new("events/out")?,
        }),
        None,
    ))
}

fn create(request: &CreateRequest) -> Result<PluginBootstrapProvider> {
    HttpBootstrapProviderFactory.create(request, &session()?, None)
}

fn configuration() -> Value {
    json!({
        "settings":{"endpoints":[{
            "url":"https://example.invalid/snapshot",
            "response":{"mappings":[{"elementType":"node","template":{"id":"{{item.id}}","labels":["Item"]}}]}
        }]}
    })
}
fn request() -> Result<CreateRequest> {
    Ok(CreateRequest {
        inputs: Vec::new(),
        activation_credentials_bound: false,
        update_directive: None,
        id: ComponentId::try_new("00edb855-e19a-5466-8575-631427e5d10d")?,
        implementation: HttpBootstrapProviderFactory.metadata().implementation,
        configuration_version: 1,
        configuration: configuration(),
        scope: Some(Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
    })
}

#[test]
fn construction_is_query_scoped_and_does_not_resolve_or_fetch_credentials() -> Result<()> {
    ExportedPlugin::new(plugin()?)?;
    let mut request = request()?;
    request.configuration["settings"]["endpoints"][0]["auth"] = json!({
        "type":"oauth2ClientCredentials","tokenUrl":"https://example.invalid/token",
        "clientId":"client","clientSecret":"not fetched at construction"
    });
    let provider = create(&request)?;
    assert_eq!(
        provider.completion(),
        BootstrapCompletionKind::Quiescent,
        "the provider has its declared completion"
    );
    request.scope = None;
    assert!(create(&request).is_err());
    Ok(())
}

#[test]
fn namespace_comes_from_the_graph_relation_not_configuration() -> Result<()> {
    let description = HttpBootstrapProviderFactory.describe(&configuration())?;
    assert_eq!(description.namespace, ElementNamespace::ServedSource);
    assert_eq!(description.pairing, None);
    HttpBootstrapProviderFactory
        .metadata()
        .validate_description(&description)?;
    let mut retired = configuration();
    retired["source"] = json!(SOURCE_ID);
    retired["stream"] = json!("events/out");
    assert!(
        HttpBootstrapProviderFactory.describe(&retired).is_err(),
        "a configured source namespace is refused"
    );
    let request = request()?;
    let unserved =
        HttpBootstrapProviderFactory.create(&request, &BootstrapSession::default(), None);
    assert!(
        unserved.is_err(),
        "a provider without a served source from its relation is refused"
    );
    Ok(())
}

fn node(label: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE_ID, "1"),
                labels: std::sync::Arc::from([std::sync::Arc::from(label)]),
                effective_from: 0,
            },
            properties: ElementPropertyMap::new(),
        },
    }
}

fn relation(label: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Relation {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE_ID, "r"),
                labels: std::sync::Arc::from([std::sync::Arc::from(label)]),
                effective_from: 0,
            },
            in_node: ElementReference::new(SOURCE_ID, "1"),
            out_node: ElementReference::new(SOURCE_ID, "2"),
            properties: ElementPropertyMap::new(),
        },
    }
}

#[test]
fn query_labels_select_mapped_elements() -> Result<()> {
    let labels = BootstrapLabels::new(["Order"], ["PLACED"])?;
    assert!(snapshot::requested(Some(&labels), &node("Order")));
    assert!(!snapshot::requested(Some(&labels), &node("Item")));
    assert!(snapshot::requested(Some(&labels), &relation("PLACED")));
    assert!(
        !snapshot::requested(Some(&labels), &relation("Order")),
        "a node label does not select a relation"
    );
    assert!(
        snapshot::requested(None, &node("Item")),
        "no request selects everything"
    );
    Ok(())
}

#[test]
fn nested_typos_and_invalid_limits_are_rejected_before_io() -> Result<()> {
    for field in [
        "settings",
        "endpoint",
        "response",
        "mapping",
        "template",
        "auth",
        "bounds",
        "header",
        "snake-auth",
        "snake-pagination",
    ] {
        let mut request = request()?;
        match field {
            "settings" => request.configuration["settings"]["max_pages"] = json!(1),
            "endpoint" => request.configuration["settings"]["endpoints"][0]["extra"] = json!(true),
            "response" => {
                request.configuration["settings"]["endpoints"][0]["response"]["items_path"] =
                    json!("$")
            }
            "mapping" => {
                request.configuration["settings"]["endpoints"][0]["response"]["mappings"][0]
                    ["element_type"] = json!("node")
            }
            "template" => {
                request.configuration["settings"]["endpoints"][0]["response"]["mappings"][0]
                    ["template"]["extra"] = json!(true)
            }
            "auth" => {
                request.configuration["settings"]["endpoints"][0]["auth"] =
                    json!({"type":"bearer","token":"token","username":"user"})
            }
            "bounds" => request.configuration["outputCapacity"] = json!(0),
            "header" => {
                request.configuration["settings"]["endpoints"][0]["headers"] =
                    json!({"x-test":"bad\nvalue"})
            }
            "snake-auth" => {
                request.configuration["settings"]["endpoints"][0]["auth"] =
                    json!({"type":"bearer","token_env":"TOKEN"})
            }
            "snake-pagination" => {
                request.configuration["settings"]["endpoints"][0]["pagination"] =
                    json!({"type":"offsetLimit","page_size":10})
            }
            _ => unreachable!(),
        }
        assert!(create(&request).is_err(), "{field}");
        assert!(
            HttpBootstrapProviderFactory
                .describe(&request.configuration)
                .is_err(),
            "{field} is refused when the graph asks for the description"
        );
    }
    Ok(())
}

#[test]
fn camel_case_authentication_and_pagination_shapes_are_accepted() -> Result<()> {
    for (auth, pagination) in [
        (
            json!({"type":"bearer","token":"token"}),
            json!({"type":"offsetLimit","pageSize":10}),
        ),
        (
            json!({"type":"basic","username":"user","password":"password"}),
            json!({"type":"pageNumber","pageSize":10,"pageSizeParam":"per_page"}),
        ),
        (
            json!({"type":"apiKey","location":"query","name":"key","value":"key"}),
            json!({"type":"cursor","cursorParam":"cursor","cursorPath":"$.cursor"}),
        ),
        (
            json!({"type":"apiKey","location":"header","name":"x-key","value":"key"}),
            json!({"type":"linkHeader"}),
        ),
        (
            json!({"type":"oauth2ClientCredentials","tokenUrl":"https://example.invalid/token","clientId":"client","clientSecret":"secret"}),
            json!({"type":"nextUrl","nextUrlPath":"$.next"}),
        ),
    ] {
        let mut request = request()?;
        request.configuration["settings"]["endpoints"][0]["auth"] = auth;
        request.configuration["settings"]["endpoints"][0]["pagination"] = pagination;
        create(&request)?;
    }
    Ok(())
}

#[test]
fn published_defaults_are_the_parsed_defaults() -> Result<()> {
    let definition = definition();
    definition.validate()?;
    let schema = definition.published();
    assert!(HttpBootstrapProviderFactory
        .metadata()
        .configuration
        .fields
        .keys()
        .eq(schema.fields.keys()));
    drasi_plugin_sdk::config::ensure_camel_case(&schema)?;
    let parsed = serde_json::to_value(HttpBootstrapConfig::from_value(&configuration())?)?;
    for (name, details) in &definition.details().fields {
        if details.default.is_some() {
            assert_eq!(details.default.as_ref(), Some(&parsed[name]), "{name}");
        }
    }
    Ok(())
}

#[test]
fn client_settings_are_validated_and_environment_secret_names_are_refused() -> Result<()> {
    let schema = HttpBootstrapProviderFactory.metadata().configuration;
    let mut valid = configuration();
    valid["maxRedirects"] = json!(3);
    valid["httpVersion"] = json!("auto");
    schema.validate(&valid)?;
    HttpBootstrapConfig::from_value(&valid)?;
    for (field, value) in [
        ("maxRedirects", json!(11)),
        ("httpVersion", json!("http3")),
        ("tlsCaPem", json!("not a certificate")),
        ("tlsClientCertificatePem", json!("not a certificate")),
    ] {
        let mut invalid = configuration();
        invalid[field] = value;
        assert!(
            schema.validate(&invalid).is_err()
                || HttpBootstrapConfig::from_value(&invalid).is_err(),
            "{field}"
        );
    }
    let mut named = configuration();
    named["settings"]["endpoints"][0]["auth"] = json!({"type":"bearer","tokenEnv":"TOKEN"});
    assert!(
        HttpBootstrapConfig::from_value(&named).is_err(),
        "removed key"
    );
    Ok(())
}

#[test]
fn what_is_read_is_state_and_how_it_is_read_is_runtime() {
    use drasi_plugin_sdk::contracts::FingerprintChange::{None, Runtime, State};
    use drasi_plugin_sdk::testing::{bootstrap_fingerprints, BootstrapConformance};
    let endpoint = "/settings/endpoints/0";
    BootstrapConformance::new(&HttpBootstrapProviderFactory)
        .expect("an unpaired factory")
        .changes(
            &configuration(),
            &[
                (
                    &format!("{endpoint}/url"),
                    json!("https://example.invalid/other"),
                    State,
                ),
                (&format!("{endpoint}/method"), json!("POST"), State),
                (
                    &format!("{endpoint}/auth"),
                    json!({"type": "basic", "username": "reader"}),
                    Runtime,
                ),
                ("/nodeLabels", json!(["Item"]), State),
                ("/settings/timeoutMs", json!(5), Runtime),
                ("/settings/maxRetries", json!(0), Runtime),
                ("/settings/maxPages", json!(5), Runtime),
                ("/relationLabels", json!(["PLACED"]), State),
                ("/tlsCaPem", json!("pem"), Runtime),
                ("/maxDurationMs", json!(5), Runtime),
                ("/httpVersion", json!("http1"), Runtime),
                ("/outputCapacity", json!(5), Runtime),
            ],
        );
    // A secret never moves a fingerprint.
    let with_token = |token: &str| {
        let mut configuration = configuration();
        configuration["settings"]["endpoints"][0]["auth"] =
            json!({"type": "bearer", "token": token});
        bootstrap_fingerprints(&HttpBootstrapProviderFactory, &configuration, &[])
    };
    assert_eq!(
        with_token("${secret:a}").change_from(&with_token("${secret:b}")),
        None
    );
}

#[test]
fn describe_names_the_refused_setting() -> Result<()> {
    for (parent, key, value, field) in [
        ("/settings", "maxPages", json!(0), "settings.maxPages"),
        (
            "/settings/endpoints/0",
            "url",
            json!("https://example.invalid/items#fragment"),
            "settings.endpoints[0].url",
        ),
        ("", "outputCapacity", json!(0), "outputCapacity"),
        ("", "maxRedirects", json!(11), "maxRedirects"),
    ] {
        let mut configuration = configuration();
        configuration
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("an object")
            .insert(key.into(), value);
        let error = HttpBootstrapProviderFactory
            .describe(&configuration)
            .expect_err("refused");
        let refusal = drasi_plugin_sdk::contracts::ConfigurationRefusal::of(&error);
        assert_eq!(
            refusal.and_then(|refusal| refusal.field.as_deref()),
            Some(field),
            "{error:#}"
        );
    }
    Ok(())
}

/// Serves `items` as one JSON array on a loopback port for the life of the
/// test runtime, and returns a configuration that reads it.
async fn served(items: Value) -> Result<Value> {
    let app = axum::Router::new().route(
        "/items",
        axum::routing::get(move || {
            let items = items.clone();
            async move { axum::Json(items) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?; // DevSkim: ignore DS137138
    let port = listener.local_addr()?.port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    let mut configuration = configuration();
    configuration["settings"]["endpoints"][0]["url"] =
        json!(format!("http://127.0.0.1:{port}/items")); // DevSkim: ignore DS137138
    configuration["settings"]["maxRetries"] = json!(0);
    Ok(configuration)
}

async fn conformance() -> Result<()> {
    use drasi_plugin_sdk::testing::{BootstrapConformance, SnapshotExpectation};
    let configuration = served(json!([{"id": 1}, {"id": 2}, {"id": 3}])).await?;
    let suite = BootstrapConformance::new(&HttpBootstrapProviderFactory)?;
    let mut bounded = configuration.clone();
    bounded["nodeLabels"] = json!(["Item"]);
    suite.declaration(&[configuration.clone(), bounded])?;
    let mut pages = configuration.clone();
    pages["settings"]["maxPages"] = json!(0);
    let mut capacity = configuration.clone();
    capacity["outputCapacity"] = json!(0);
    suite.refusals(&[
        (pages, Some("settings.maxPages")),
        (capacity, Some("outputCapacity")),
    ])?;
    suite.relation_keys(&configuration)?;
    suite.session_requirements(&configuration)?;
    suite
        .snapshot(
            configuration.clone(),
            &[
                SnapshotExpectation {
                    labels: None,
                    records: 3,
                },
                SnapshotExpectation {
                    labels: Some(BootstrapLabels::new(["Item"], [""; 0])?),
                    records: 3,
                },
                SnapshotExpectation {
                    labels: Some(BootstrapLabels::new(["Absent"], [""; 0])?),
                    records: 0,
                },
            ],
        )
        .await?;
    suite.dropped_stream(configuration, 3).await
}

#[tokio::test(flavor = "current_thread")]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}
