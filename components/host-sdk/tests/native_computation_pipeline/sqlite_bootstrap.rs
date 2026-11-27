// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_computation_plugin_abi as abi;
use drasi_computation_plugin_sdk::Scope;
use drasi_host_sdk::computation::NativeBootstrapProxy;
use futures_util::{StreamExt, TryStreamExt};
use std::{collections::BTreeMap, net::TcpListener};

const KIND: &str = "drasi.sqlite/file-bootstrap";
const INSTANCE: &str = "native-file-bootstrap";
const REST_TOKEN: &str = "sqlite-bootstrap-rest-token";

fn plugin() -> Result<Arc<NativePlugin>> {
    let path = plugin_path(KIND);
    anyhow::ensure!(
        path.is_file(),
        "missing {}; run make build-native-sqlite-plugins",
        path.display()
    );
    computation::load(path)
}

fn configuration(path: &Path) -> Value {
    json!({
        "path": path,
        "tables": ["items"],
        "tableKeys": [{"table":"items","keyColumns":["code"]}],
        "maxTables": 16,
        "maxBytes": 65536,
        "maxDurationMs": 5000,
        "outputCapacity": 1,
        "shutdownTimeoutMs": 5000
    })
}

/// What connecting the snapshot to the source's bootstrap input supplies.
fn session() -> drasi_computation_plugin_sdk::BootstrapSession {
    drasi_computation_plugin_sdk::BootstrapSession::new(
        Some(drasi_computation_plugin_sdk::ServedSource {
            source: id("source"),
            stream: StreamId::try_new("source/out").expect("stream"),
        }),
        None,
    )
}

fn provider(plugin: &NativePlugin, path: &Path) -> Result<Arc<NativeBootstrapProxy>> {
    file_factory(plugin)?.create_provider(
        id("query"),
        configuration(path),
        Some(Scope {
            instance_id: "sqlite-bootstrap".into(),
            graph_id: "graph".into(),
            generation: 1,
        }),
        None,
        session(),
    )
}

fn file_factory(plugin: &NativePlugin) -> Result<&Arc<computation::NativeBootstrapFactory>> {
    plugin
        .bootstrap_factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == KIND)
        .context("missing SQLite file bootstrap factory")
}

#[test]
fn sqlite_bootstrap_only_catalogue_is_discovered_and_empty_base_without_extension_rejects(
) -> Result<()> {
    let native = plugin()?;
    assert!(
        native.factories().is_empty(),
        "bootstrap must not register a dummy component"
    );
    let expected = BTreeMap::from([
        (KIND.to_owned(), (false, false)),
        (
            "drasi.sqlite/coordinated-bootstrap".to_owned(),
            (true, true),
        ),
        ("drasi.sqlite/shared-bootstrap".to_owned(), (true, true)),
    ]);
    let inventory = |factory: &Arc<computation::NativeBootstrapFactory>| {
        let metadata = factory.metadata();
        assert_eq!(metadata.implementation.version.as_ref(), "1");
        assert_eq!(metadata.configuration_version, 1);
        (
            metadata.implementation.name.to_string(),
            (
                metadata.source_progress,
                factory.requires_source_bootstrap(),
            ),
        )
    };
    assert_eq!(native.bootstrap_factories().len(), expected.len());
    assert_eq!(
        native
            .bootstrap_factories()
            .iter()
            .map(inventory)
            .collect::<BTreeMap<_, _>>(),
        expected
    );
    let metadata =
        scan_plugin_metadata(&plugin_path(KIND)).context("bootstrap-only metadata discovery")?;
    assert_eq!(metadata.abi_family.as_deref(), Some("computation"));
    let mut registry = PluginRegistry::new();
    let kinds = registry.register_computation_plugin(native.clone())?;
    assert!(kinds
        .iter()
        .all(|kind| kind.category == drasi_host_sdk::plugin_types::PluginCategory::Bootstrap));
    assert_eq!(
        kinds
            .iter()
            .map(|kind| kind.kind.clone())
            .collect::<std::collections::BTreeSet<_>>(),
        expected.keys().cloned().collect()
    );
    let metadata = registry.computation_bootstrap_metadata();
    assert_eq!(metadata.len(), expected.len());
    assert_eq!(
        metadata
            .iter()
            .map(|metadata| (
                metadata.implementation.name.to_string(),
                metadata.source_progress
            ))
            .collect::<BTreeMap<_, _>>(),
        expected
            .iter()
            .map(|(name, (progress, _))| (name.clone(), *progress))
            .collect::<BTreeMap<_, _>>()
    );
    let factories = registry.computation_bootstrap_factories()?;
    assert_eq!(factories.len(), expected.len());
    assert_eq!(
        factories
            .values()
            .map(inventory)
            .collect::<BTreeMap<_, _>>(),
        expected
    );

    // The successful load above pins these function pointers for process lifetime.
    let library = unsafe { libloading::Library::new(plugin_path(KIND))? };
    let metadata = unsafe { *library.get::<abi::MetadataFn>(abi::METADATA_SYMBOL)? };
    let entry = unsafe { *library.get::<abi::EntryFn>(abi::ENTRY_SYMBOL)? };
    let rejected = unsafe { NativePlugin::from_entry_points(metadata, entry) };
    assert!(
        rejected.is_err(),
        "an empty base alone is not an operational plugin"
    );
    let failure = rejected.err().context("missing bootstrap rejection")?;
    assert!(format!("{failure:#}").contains("no component or bootstrap factories"));
    assert!(
        file_factory(&native)?
            .create_provider(
                id("query"),
                configuration(Path::new("not-opened.db")),
                None,
                None,
                session()
            )
            .is_err(),
        "factory construction requires explicit query scope"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn sqlite_bootstrap_binary_preserves_errors_cancellation_and_stream_generations() -> Result<()>
{
    let native = plugin()?;
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("snapshot.db");
    let snapshot = provider(&native, &path)?;
    assert!(
        !path.exists(),
        "configuration-only construction must not open the file"
    );
    snapshot.prepare().await?;
    let mut failed = snapshot.snapshot().await?.changes;
    assert!(failed
        .next()
        .await
        .context("missing file failure")?
        .is_err());
    snapshot.stop().await?;
    assert!(
        !path.exists(),
        "read-only failure must not create an empty database"
    );
    rusqlite::Connection::open(&path)?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,code TEXT,value TEXT);
         INSERT INTO items VALUES(1,'one','before'),(2,'two','before'),(3,'three','before');",
    )?;
    snapshot.prepare().await?;
    let mut old = snapshot.snapshot().await?.changes;
    old.next().await.context("first old row")??;
    snapshot.stop().await?;
    snapshot.prepare().await?;
    let replacement = snapshot.snapshot().await?;
    assert!(replacement.watermarks.is_empty());
    assert!(old.next().await.context("stale stream failure")?.is_err());
    drop(old);
    let rows = tokio::time::timeout(TIMEOUT, replacement.changes.try_collect::<Vec<_>>()).await??;
    assert_eq!(rows.len(), 3);
    assert!(snapshot.complete_snapshot().await?.is_empty());
    assert!(snapshot.completion_state()?.is_none());
    snapshot.stop().await?;
    snapshot.prepare().await?;
    drop(snapshot.snapshot().await?);
    assert!(
        snapshot.prepare().await.is_err(),
        "dropped streams require awaited cleanup"
    );
    snapshot.stop().await?;
    Ok(())
}

/// The statically linked SQLite source plugin's changes factory, registered
/// with the instance.
fn source_factories() -> Result<(FactoryRegistry, Arc<dyn ComponentFactory>)> {
    let mut factories = FactoryRegistry::standard();
    NativePlugin::from_definition(drasi_computation_source_sqlite::plugin()?)?
        .register_factories(&mut factories)?;
    let factory = factories
        .get_by_name(drasi_computation_source_sqlite::SQLITE_CHANGES, Some("1"))?
        .clone();
    Ok((factories, factory))
}

/// Run statements in one transaction through the source's authenticated REST API.
async fn execute(port: u16, statements: &[&str]) -> Result<()> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()?
        .post(format!("http://127.0.0.1:{port}/api/sql"))
        .bearer_auth(REST_TOKEN)
        .json(&json!({
            "execute": statements.iter().map(|sql| json!({"sql": sql})).collect::<Vec<_>>()
        }))
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

/// Supply the REST token as a secret reference, resolved from an in-memory
/// secret store bound to the batch.
fn bind_rest_token(
    builder: ComponentBatchBuilder,
    source: &mut ComponentSpecification,
) -> Result<ComponentBatchBuilder> {
    let resource = ResourceId::try_new("rest-token")?;
    source.configuration.insert(
        "authToken".into(),
        ConfigurationValue::Reference {
            resource: resource.clone(),
            key: "secret:rest-token".into(),
            secret: true,
        },
    );
    struct Token;
    #[async_trait::async_trait]
    impl ConfigurationResolver for Token {
        fn validate_reference(&self, key: &str) -> anyhow::Result<()> {
            anyhow::ensure!(key == "secret:rest-token", "unknown test secret");
            Ok(())
        }
        async fn resolve(&self, key: &str) -> anyhow::Result<serde_json::Value> {
            self.validate_reference(key)?;
            Ok(REST_TOKEN.into())
        }
    }
    Ok(builder
        .declare_resource(ResourceSpecification {
            id: resource.clone(),
            role: ResourceRole::SecretStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "rest-token".into(),
        })?
        .provide_resource(
            resource,
            ResourceHandle::new(
                ResourceRole::SecretStore,
                Arc::new(ConfigurationResolverResource(Arc::new(Token))),
            ),
        )?)
}

async fn hosted_file_snapshot() -> Result<()> {
    let native = plugin()?;
    let (factories, source_factory) = source_factories()?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source.db");
    rusqlite::Connection::open(&path)?.execute_batch(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,code,value TEXT);
         INSERT INTO items VALUES(1,X'61','before'),(2,'YQ==','other');",
    )?;
    let core = drasi_lib::DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(
            drasi_lib::computation::v1::FactoryRegistry::standard()
                .get(
                    &drasi_lib::computation::v1::ImplementationIdentity::try_new(
                        "drasi/continuous-query",
                        "1",
                    )
                    .expect("reference query identity"),
                )
                .expect("reference query factory")
                .clone(),
        )
        .with_component_factories(factories)
        .with_id(INSTANCE)
        .build()
        .await?;
    let result = async {
        let mut source = source_factory.specification_from_config(
            id("source"),
            json!({
                "stream": "source/out", "path": path, "tables": ["items"],
                "tableKeys": [{"table": "items", "keyColumns": ["code"]}],
                "maxTransactionChanges": 32, "maxTransactionBytes": 1 << 20,
                "maxTransactionDurationMs": 5000, "maxSqlBytes": 65536, "commandCapacity": 4,
                "outputCapacity": 2, "shutdownTimeoutMs": 5000,
                "pageSize": 32, "restApi": true, "restPort": port, "sqlApi": true,
            }),
        )?;
        let output = Endpoint::new(id("source"), PortId::try_new("out")?);
        // One local provider node serves both queries over separate bootstrap edges.
        let node = Arc::new(computation::NativeBootstrapNodeFactory::new(
            file_factory(&native)?.clone(),
        ));
        let provider = id("provider");
        let specification =
            node.specification_from_config(provider.clone(), configuration(&path))?;
        core.add_components(
            bind_rest_token(ComponentBatch::builder(), &mut source)?
                .component(name("source"), source, source_factory)
                .bind_stream(output.clone(), stream("source/out"))
                .component(name("provider"), specification, node)
                .build()?,
        )
        .await?;
        let mut pipeline = core.computation_pipeline()?.native_source(output.clone())?;
        for query in ["query", "observer"] {
            let query_name =
                drasi_core_types::ComponentName::try_new(query).expect("fixture component name");
            pipeline = pipeline.query(
                drasi_lib::Query::cypher(query_name)
                    .query("MATCH (n:items) RETURN n.id AS id,n.value AS value")
                    .from_input_port_by_id(output.component.clone(), output.port.clone())
                    .enable_bootstrap(true)
                    .with_bootstrap_provider(drasi_lib::config::ComponentReference::by_id(
                        provider.clone(),
                    ))
                    .build()?
                    .with_assigned_id(id(query)),
            );
        }
        core.add_components(pipeline.build()?).await?;
        core.start().await?;
        // The local provider is exclusive: no query bootstraps from its input.
        let observed = core.computation_control()?.observed();
        let bootstrap_edges: Vec<_> = observed
            .relationships
            .keys()
            .filter(|edge| edge.to.port.as_str() == "bootstrap")
            .map(|edge| (edge.from.component.clone(), edge.to.component.clone()))
            .collect();
        let mut expected = vec![
            (provider.clone(), id("observer")),
            (provider.clone(), id("query")),
        ];
        expected.sort();
        let mut actual = bootstrap_edges;
        actual.sort();
        assert_eq!(actual, expected);
        let mut subscriptions = Vec::new();
        for query in ["query", "observer"] {
            let query =
                drasi_core_types::ComponentName::try_new(query).expect("fixture component name");
            tokio::time::timeout(TIMEOUT, core.component_by_name(&query)?.wait_started()).await??;
            let subscription = core.subscribe_query_results_by_name(&query).await?;
            let mut initial = subscription.snapshot.to_vec();
            initial.sort_by_key(Value::to_string);
            assert_eq!(
                initial,
                vec![
                    json!({"id":1,"value":"before"}),
                    json!({"id":2,"value":"other"})
                ]
            );
            subscriptions.push((query, subscription));
        }
        for (statements, value, remove_primary) in [
            (
                &[
                    "UPDATE items SET code='new:key',value='after' WHERE id=1",
                    "DELETE FROM items WHERE id=2",
                ][..],
                "after",
                false,
            ),
            (
                &["UPDATE items SET value='after-removal' WHERE id=1"][..],
                "after-removal",
                true,
            ),
        ] {
            if remove_primary {
                core.remove_query_by_name(
                    &drasi_core_types::ComponentName::try_new("query")
                        .expect("fixture component name"),
                )
                .await?;
                let removed = drasi_core_types::ComponentName::try_new("query")
                    .expect("fixture component name");
                subscriptions.retain(|(query, _)| query != &removed);
            }
            execute(port, statements).await?;
            for (query, subscription) in &mut subscriptions {
                tokio::time::timeout(TIMEOUT, async {
                    loop {
                        if core.get_query_results_by_name(query).await?
                            == vec![json!({"id":1,"value":value})]
                        {
                            return Ok::<_, anyhow::Error>(());
                        }
                        subscription
                            .stream
                            .next()
                            .await
                            .context("query stream closed")??;
                    }
                })
                .await??;
            }
        }
        assert_eq!(
            core.component_by_name(
                &drasi_core_types::ComponentName::try_new("source")
                    .expect("fixture component name")
            )?
            .observed()?
            .lifecycle,
            ComponentLifecycle::Running
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let cleanup = core.shutdown().await;
    result?;
    cleanup?;
    Ok(())
}

#[test]
fn sqlite_bootstrap_binary_initializes_ordinary_queries_and_matches_native_live_rekeys(
) -> Result<()> {
    for threaded in [false, true] {
        let mut runtime = if threaded {
            tokio::runtime::Builder::new_multi_thread()
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        runtime
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(hosted_file_snapshot())?;
    }
    Ok(())
}
