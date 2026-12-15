// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use std::net::TcpListener;

fn source_library() -> PathBuf {
    library().with_file_name(format!(
        "{}drasi_source_sqlite{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}

fn source(path: &Path, rest_port: u16) -> Result<ComponentAddition> {
    let plugin = plugins::load(source_library())?;
    let factory = plugin
        .factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref() == drasi_source_sqlite::SQLITE_CHANGES
        })
        .context("existing SQLite changes factory missing")?
        .clone();
    let specification = factory.specification(
        ComponentId::try_new("a112a85e-ae22-5dd7-a624-6080d73fbb5e")?,
        json!({
            "stream": "sqlite/out",
            "path": path,
            "tables": ["items"],
            "outputCapacity": 4,
            "shutdownTimeoutMs": 5000,
            "restApi": true,
            "restHost": "127.0.0.1",
            "restPort": rest_port
        }),
    )?;
    Ok(ComponentAddition::from_specification(
        ComponentName::try_new("sqlite")?,
        specification,
        factory,
    ))
}

async fn transformed_bootstrap(
    (crate_name, implementation, settings): (&str, &str, serde_json::Value),
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("source.sqlite");
    create_database(&database)?;
    let core = DrasiLib::builder()
        .with_id(INSTANCE)
        .with_allow_external_component_ids(true)
        .build()
        .await?;
    core.start().await?;
    let catalogue = core.output_catalogue()?;
    let scope = Scope {
        instance_id: INSTANCE.into(),
        graph_id: catalogue.graph_id().to_string(),
        generation: 1,
    };
    let bootstrap_plugin = plugins::load(bootstrap_library())?;
    let bootstrap_configuration = provider_configuration(&database);
    let bootstrap = bootstrap_plugin
        .bootstrap_factories()
        .iter()
        .find(|factory| {
            factory.metadata().implementation.name.as_ref()
                == drasi_bootstrap_sqlite::SQLITE_SNAPSHOT
        })
        .context("missing file bootstrap")?
        .create_subscriber_provider(
            ComponentId::try_new("3a11845b-6b1d-5d8c-bb88-0d719e15667a")?,
            bootstrap_configuration,
            scope.clone(),
            None,
            provider_session("a112a85e-ae22-5dd7-a624-6080d73fbb5e", "sqlite/out")?,
        )?;
    let middleware_plugin = plugins::load(library().with_file_name(format!(
        "{}{crate_name}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    )))?;
    let middleware = middleware_plugin
        .factories()
        .iter()
        .find(|factory| factory.metadata().implementation.name.as_ref() == implementation)
        .with_context(|| format!("missing real {implementation} factory"))?;
    let mut configuration = settings;
    configuration["stream"] = json!("mapper/out");
    configuration["bootstrap"] = json!(true);
    configuration["volatile"] = json!(true);
    let mut mapper = middleware.create_component_with_processing(
        ComponentId::try_new("3a11845b-6b1d-5d8c-bb88-0d719e15667a")?,
        configuration,
        scope.clone(),
        Arc::new(drasi_core::graph::InMemoryIndexProvider),
    )?;
    mapper.bind_bootstrap_provider(Arc::new(PluginBootstrapResource(bootstrap.clone())))?;
    assert_ne!(
        mapper.descriptor().semantic_kind(),
        Some(ComponentSemanticKind::ContinuousQuery)
    );
    let mapper = core
        .add_component(
            ComponentAddition::new(
                drasi_lib::graph::ComponentName::try_new("mapper").expect("fixture component name"),
                ConstructedComponent::continuous_model(Box::new(mapper)),
            )
            .auto_start(false)
            .bind_stream(PortId::try_new("out")?, StreamId::try_new("mapper/out")?),
        )
        .await?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let source = core
        .add_component(
            source(&database, port)?
                .auto_start(false)
                .bind_stream(PortId::try_new("out")?, StreamId::try_new("sqlite/out")?),
        )
        .await?;
    let received = Arc::new(Mutex::new(Vec::new()));
    let changed = Arc::new(Notify::new());
    let reaction = core
        .add_component(
            ComponentAddition::new(
                drasi_lib::graph::ComponentName::try_new("results")
                    .expect("fixture component name"),
                ConstructedComponent::reaction(Box::new(TestReaction {
                    descriptor: ComponentDescriptor::try_new(
                        ComponentId::try_new("cd9658eb-e648-5819-9e9a-42744e0894f0")?,
                        vec![super::super::super::port("in", PortDirection::Input)?],
                    )?,
                    received: received.clone(),
                    notification: changed.clone(),
                })),
            )
            .auto_start(false),
        )
        .await?;
    // The mapper's SQLite snapshot resource is its seed. A normal data edge
    // must not also request the SQLite changes output's current state.
    let live = |from: &ComponentHandle, to: &ComponentHandle| -> Result<DesiredRelationship> {
        Ok(DesiredRelationship {
            definition: EdgeDefinition::new(
                Endpoint::new(from.id().clone(), PortId::try_new("out")?),
                Endpoint::new(to.id().clone(), PortId::try_new("in")?),
            ),
            policy: RelationshipPolicy::default(),
            pipe: DesiredPipe::Bounded { capacity: 1 },
        })
    };
    connect_relationships(&core, [live(&source, &mapper)?, live(&mapper, &reaction)?]).await?;
    let snapshot = || async {
        Ok::<_, anyhow::Error>(
            catalogue
                .resolve(&OutputEndpoint::new(
                    mapper.id().clone(),
                    PortId::try_new("out")?,
                ))?
                .snapshot()
                .await?,
        )
    };
    let output = |index: usize| {
        let received = &received;
        let changed = &changed;
        async move {
            loop {
                let notified = changed.notified();
                if let Some(output) = received
                    .lock()
                    .map_err(|_| anyhow::anyhow!("middleware result capture poisoned"))?
                    .get(index)
                    .cloned()
                {
                    return Ok::<_, anyhow::Error>(output);
                }
                notified.await;
            }
        }
    };
    let exercise = async {
        source.start().await?;
        reaction.start().await?;
        mapper.start().await?;
        bootstrap.freeze_for_retirement()?.resume();
        let initial = snapshot().await?;
        assert_eq!(initial.records().len(), 2);
        assert!(
            received.lock().expect("result capture poisoned").is_empty(),
            "initialization emitted intermediate results"
        );
        let client = drasi_http_common::client::builder()?
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let url = format!("http://127.0.0.1:{port}/api/tables/items");
        client
            .put(format!("{url}/1"))
            .json(&json!({"amount":12}))
            .send()
            .await?
            .error_for_status()?;
        output(0).await?;
        assert_eq!(snapshot().await?.records().len(), 2);
        client
            .delete(format!("{url}/2"))
            .send()
            .await?
            .error_for_status()?;
        output(1).await?;
        let mapped = snapshot().await?;
        assert_eq!(mapped.records().len(), 1);
        assert_eq!(mapped.cursor().sequence(), 2);
        mapper.stop().await?;
        mapper.start().await?;
        assert_eq!(snapshot().await?.records().len(), 1);
        assert_eq!(received.lock().expect("result capture poisoned").len(), 2);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = core.shutdown().await;
    exercise?;
    stopped?;
    Ok(())
}

/// Relabel each item.
fn relabel() -> serde_json::Value {
    json!({
        "middleware":[{"name":"rename","kind":"relabel","config":{"labelMappings":{"items":"ReadyItem"}}}],
        "pipeline":["rename"]
    })
}

fn middleware() -> (&'static str, &'static str, serde_json::Value) {
    (
        "drasi_continuous_middleware",
        "drasi.continuous-model/stateful-middleware",
        relabel(),
    )
}

fn view() -> (&'static str, &'static str, serde_json::Value) {
    (
        "drasi_continuous_view",
        "drasi.continuous-model/view",
        relabel(),
    )
}

/// Each item is a point in two sets that intersects only itself, so it has
/// one relation record, which carries its amount.
fn geometry() -> (&'static str, &'static str, serde_json::Value) {
    let point = json!({"type":"point","x":"amount","y":"id"});
    (
        "drasi_continuous_geometry",
        "drasi.continuous-model/geometry",
        json!({
            "sets":[{"name":"left","label":"items","geometry":point},
                    {"name":"right","label":"items","geometry":point}],
            "relations":[{"name":"same","left":"left","right":"right","predicate":"intersects",
                          "label":"ReadyItem","copyLeft":{"amount":"amount"}}]
        }),
    )
}

#[tokio::test(flavor = "current_thread")]
async fn real_non_query_middleware_bootstrap_reaches_downstream_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(middleware())).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_non_query_middleware_bootstrap_reaches_downstream_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(middleware())).await?
}

#[tokio::test(flavor = "current_thread")]
async fn real_view_bootstrap_reaches_downstream_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(view())).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_view_bootstrap_reaches_downstream_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(view())).await?
}

#[tokio::test(flavor = "current_thread")]
async fn real_geometry_bootstrap_reaches_downstream_current_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(geometry())).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_geometry_bootstrap_reaches_downstream_multi_thread() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(30), transformed_bootstrap(geometry())).await?
}
