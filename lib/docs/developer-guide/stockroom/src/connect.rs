// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs Stockroom from a graph definition file, with the plugins it links.

use super::*;
use drasi_host_sdk::{management::HostManagementResources, plugins::PluginLibrary, PluginRegistry};
use drasi_lib::application::{snapshot_input, ApplicationContext, ApplicationReaction};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};

// ANCHOR: connect-factories
/// Registers the integrations Stockroom links: the PostgreSQL source and
/// snapshot provider, and the HTTP reaction.
fn register_integrations(factories: &mut FactoryRegistry) -> anyhow::Result<()> {
    for plugin in [
        drasi_source_postgres::plugin()?,
        drasi_bootstrap_provider_postgres::plugin()?,
        drasi_reaction_http::plugin()?,
    ] {
        PluginLibrary::from_definition(plugin)?.register_factories(factories)?;
    }
    Ok(())
}
// ANCHOR_END: connect-factories

// ANCHOR: load-stockroom-plugin
/// Stockroom's own plugin: linked into the program, or, given the directory
/// `library`, the library built from `plugin/` and loaded from there.
fn stockroom_plugin(library: Option<&Path>) -> anyhow::Result<Arc<PluginLibrary>> {
    let Some(directory) = library else {
        return Ok(PluginLibrary::from_definition(crate::extensions::plugin()?)?);
    };
    let path = directory.join(format!(
        "{}stockroom_plugins{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX,
    ));
    let plugin = drasi_host_sdk::plugins::load(&path)
        .with_context(|| format!("load trusted library {}", path.display()))?;
    println!("Loaded Stockroom's plugin from {}.", path.display());
    Ok(plugin)
}
// ANCHOR_END: load-stockroom-plugin

// ANCHOR: register-stockroom-plugin
/// Every factory a Stockroom definition can name.
fn factories(stockroom: &PluginLibrary) -> anyhow::Result<FactoryRegistry> {
    let mut factories = FactoryRegistry::standard();
    crate::query_plugin()?.register_factories(&mut factories)?;
    register_integrations(&mut factories)?;
    stockroom.register_factories(&mut factories)?;
    Ok(factories)
}
// ANCHOR_END: register-stockroom-plugin

// ANCHOR: provider-plugins
/// The plugins whose resources a definition can name: Stockroom's secret
/// store and identity provider and, with `persistence`, the RocksDB store and
/// Stockroom's own state store.
fn provider_plugins(stockroom: Arc<PluginLibrary>) -> anyhow::Result<PluginRegistry> {
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(stockroom)?;
    #[cfg(feature = "persistence")]
    for plugin in [
        drasi_state_store_rocksdb::provider::plugin()?,
        crate::ledger::ledger_plugin(drasi_state_store_rocksdb::RocksDbMemoryBudget::default())?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }
    Ok(plugins)
}
// ANCHOR_END: provider-plugins

/// The resources a definition can name: the standard stores, such as
/// `drasi.state-store/memory`, and the resources of `plugins`.
fn resources(plugins: &PluginRegistry) -> anyhow::Result<Arc<HostManagementResources>> {
    Ok(Arc::new(HostManagementResources::new(
        plugins,
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?))
}

// ANCHOR: application-views
/// Builds each application reaction `definition` declares as a view. Its
/// input is a snapshot input, so at every start the view receives the
/// current rows of what it reads, then the changes after them.
fn with_views(
    mut builder: drasi_lib::DrasiLibBuilder,
    definition: &GraphDefinition,
) -> drasi_lib::DrasiLibBuilder {
    for (name, entry) in &definition.reactions {
        if entry.kind == "drasi.reaction/application" {
            let label = name.clone();
            builder = builder.with_application_component(
                name,
                snapshot_input(move |context: ApplicationContext| view(&label, &context)),
            );
        }
    }
    builder
}

/// A callback reaction that prints the rows it holds after each envelope.
fn view(label: &str, context: &ApplicationContext) -> anyhow::Result<ConstructedComponent> {
    let label = label.to_owned();
    let mut rows = ResultView::default();
    let reaction = ApplicationReaction::callback_for(context, move |input: InputEnvelope| {
        // The starting state arrives on the bootstrap port and replaces the
        // view; every later envelope is a change on `in`.
        let restored = input.port.as_str() == "bootstrap";
        let applied = if restored {
            rows.replace(&input.envelope)
        } else {
            rows.apply(&input.envelope)
        };
        let printed = applied.and_then(|()| {
            let current = serde_json::to_string(&rows.rows())?;
            if restored {
                println!("{label} restored: {current}");
            } else {
                println!("{label}: {current}");
            }
            Ok(())
        });
        std::future::ready(printed)
    })?;
    Ok(ConstructedComponent::reaction(Box::new(reaction)))
}
// ANCHOR_END: application-views

// ANCHOR: connect-builder
fn builder(stockroom: Arc<PluginLibrary>) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let factories = factories(&stockroom)?;
    let plugins = provider_plugins(stockroom)?;
    Ok(DrasiLib::builder()
        .with_id("stockroom")
        .with_component_logging(crate::component_logging()?)
        .with_component_factories(factories)
        .with_provider_registry(plugins.provider_registry()?.definition_registry()?)
        .with_management_resources(resources(&plugins)?)
        // The same name and settings give a component the same ID in
        // every run, so the source finds its replication slot again.
        .with_predictable_component_ids(true))
}

async fn build(
    definition: GraphDefinition,
    stockroom: Arc<PluginLibrary>,
) -> anyhow::Result<DrasiLib> {
    let builder = with_views(builder(stockroom)?, &definition);
    Ok(builder.with_definition(definition).build().await?)
}
// ANCHOR_END: connect-builder

/// Builds the instance from `definition` and starts it.
async fn open(
    definition: GraphDefinition,
    stockroom: Arc<PluginLibrary>,
) -> anyhow::Result<(DrasiLib, cli::Health)> {
    start(build(definition, stockroom).await?).await
}

/// Starts `core` once every component it declares has been constructed.
async fn start(core: DrasiLib) -> anyhow::Result<(DrasiLib, cli::Health)> {
    let setup = async {
        let health = cli::Health::new(&core)?;
        let status = core.reconcile_desired_state().await?;
        ensure!(
            status.error.is_none() && status.resource_errors.is_empty(),
            "the definition could not be applied: {status:?}"
        );
        core.start().await?;
        for component in &core.desired_configuration()?.desired.topology.components {
            let name = component.name.to_string();
            cli::wait_started(&core, &name, Duration::from_secs(30)).await?;
        }
        Ok(health)
    }
    .await;
    match setup {
        Ok(health) => Ok((core, health)),
        Err(error) => finish(&core, Err(error)).await,
    }
}

// ANCHOR: service-logs
/// Prints what each of `services` logs, as `<name>: <message>`. A service
/// has no output port, so its reports are log messages, and DrasiLib keeps
/// each component's messages for the application to read.
async fn print_service_logs(
    core: &DrasiLib,
    services: &[String],
) -> anyhow::Result<tokio::task::JoinSet<()>> {
    let mut printers = tokio::task::JoinSet::new();
    for name in services {
        let service = ComponentName::try_new(name.as_str())?;
        let (history, mut live) = core
            .subscribe_component_logs_by_name(ComponentRole::Service, &service)
            .await?;
        let name = name.clone();
        printers.spawn(async move {
            for message in history {
                println!("{name}: {}", message.message);
            }
            loop {
                match live.recv().await {
                    Ok(message) => println!("{name}: {}", message.message),
                    // Behind by more than the channel holds: go on from the oldest kept.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
    Ok(printers)
}
// ANCHOR_END: service-logs

pub(super) async fn run(
    path: &Path,
    library: Option<&Path>,
    shutdown: &mut cli::Shutdown,
) -> anyhow::Result<()> {
    let definition = GraphDefinition::from_path(path)
        .with_context(|| format!("read the definition {}", path.display()))?;
    let services: Vec<String> = definition.services.keys().cloned().collect();
    let (core, mut health) = open(definition, stockroom_plugin(library)?).await?;
    let work = async {
        println!("Ready: running {}. Ctrl-C stops.", path.display());
        // Dropping the set when the run ends stops the printers.
        let _printers = print_service_logs(&core, &services).await?;
        tokio::select! {
            biased;
            result = health.failed() => result?,
            result = shutdown.requested() => result?,
        }
        health.check()
    }
    .await;
    finish(&core, work).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_lib::application::ApplicationSource;
    use std::num::NonZeroUsize;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    /// Every definition the book runs compiles against the factories
    /// Stockroom registers, without connecting to anything.
    #[tokio::test(flavor = "current_thread")]
    async fn lesson_definitions_compile() -> anyhow::Result<()> {
        for file in [
            "connect.yaml",
            "feed.yaml",
            "notify.yaml",
            "priority.yaml",
            "snapshot.yaml",
            "snapshot-priority.yaml",
            "summary.yaml",
            "secrets.yaml",
            "identity.yaml",
            #[cfg(feature = "persistence")]
            "tracked.yaml",
            #[cfg(feature = "persistence")]
            "current.yaml",
            #[cfg(feature = "persistence")]
            "stored.yaml",
            #[cfg(feature = "persistence")]
            "view.yaml",
        ] {
            let definition = GraphDefinition::from_path(file)?;
            let core = build(definition, stockroom_plugin(None)?)
                .await
                .with_context(|| format!("compile {file}"))?;
            core.shutdown().await?;
        }
        Ok(())
    }

    /// The plugin's settings structs are current with its kinds' schemas;
    /// with `persistence` the plugin registers every kind it has.
    #[cfg(feature = "persistence")]
    // ANCHOR: settings-check
    #[test]
    fn the_settings_structs_are_current() -> anyhow::Result<()> {
        drasi_plugin_sdk::settings::check(
            &crate::extensions::plugin()?,
            concat!(env!("CARGO_MANIFEST_DIR"), "/src/extensions/settings.rs"),
        )
    }
    // ANCHOR_END: settings-check

    /// `notify.yaml` written in Rust with the plugin's settings structs: the
    /// same reorder reaches the supplier's file.
    #[tokio::test(flavor = "current_thread")]
    async fn settings_structs_write_the_notify_lesson() -> anyhow::Result<()> {
        use crate::extensions::settings::{ReorderNotifierReaction, WarehouseFeedSource};
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let reorders = directory.path().join("reorders.txt");
        let products = serde_json::json!([
            {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"}
        ]);
        std::fs::write(&inventory, serde_json::to_vec(&products)?)?;
        let stock_file = inventory.display().to_string();
        let order_file = reorders.display().to_string();
        // ANCHOR: settings-builder
        let core = builder(stockroom_plugin(None)?)?
            .with_source("inventory", WarehouseFeedSource::new(stock_file))
            .with_continuous_model(
                "low-stock",
                drasi_lib::Entry::kind("drasi.continuous-model/query")
                    .input("inventory")
                    .setting("query", LOW_STOCK),
            )
            .with_reaction(
                "supplier",
                ReorderNotifierReaction::new(order_file).input("low-stock"),
            )
            .build()
            .await?;
        // ANCHOR_END: settings-builder
        let (core, _health) = start(core).await?;
        let work = async {
            let text = tokio::time::timeout(Duration::from_secs(10), lines(&reorders, 1)).await?;
            ensure!(text == "reorder bolts: 3 on hand\n", "{text}");
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// Points the component `name` of `section` at `path` in a test directory.
    fn set_path(
        section: &mut BTreeMap<String, drasi_lib::definition::ComponentEntry>,
        name: &str,
        path: &Path,
    ) -> anyhow::Result<()> {
        section
            .get_mut(name)
            .and_then(|component| component.config.as_mut())
            .with_context(|| format!("{name} has a configuration"))?
            .insert("path".into(), serde_json::json!(path));
        Ok(())
    }

    /// Waits until `path` holds at least `count` lines and returns its text.
    async fn lines(path: &Path, count: usize) -> String {
        loop {
            let text = tokio::fs::read_to_string(path).await.unwrap_or_default();
            if text.lines().count() >= count {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Stockroom's own plugins end to end: the feed publishes the stock file,
    /// the reorder-priority model ranks each low product, and the notifier
    /// appends one line per change to the supplier's file.
    #[tokio::test(flavor = "current_thread")]
    async fn stockroom_plugins_prioritize_and_notify() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let reorders = directory.path().join("reorders.txt");
        let stock = |quantity: i64| -> anyhow::Result<()> {
            let products = serde_json::json!([
                {"sku": "bolts", "quantity": quantity, "minimum": 10, "warehouse": "west"}
            ]);
            Ok(std::fs::write(&inventory, serde_json::to_vec(&products)?)?)
        };
        stock(8)?;
        let mut definition = GraphDefinition::from_path("priority.yaml")?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(&mut definition.reactions, "supplier", &reorders)?;
        let (core, _health) = open(definition, stockroom_plugin(None)?).await?;
        let work = async {
            let wait = Duration::from_secs(10);
            tokio::time::timeout(wait, lines(&reorders, 1)).await?;
            stock(3)?;
            tokio::time::timeout(wait, lines(&reorders, 2)).await?;
            stock(12)?;
            let text = tokio::time::timeout(wait, lines(&reorders, 3)).await?;
            ensure!(
                text == "reorder bolts: 8 on hand (normal)\n\
                         reorder bolts: 3 on hand (urgent)\n\
                         cancel reorder bolts\n",
                "{text}"
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// A feed and a reorder-priority model built again inside the running
    /// host continue their outputs' numbering, so their next outputs are
    /// accepted and the supplier's file keeps growing.
    #[tokio::test(flavor = "current_thread")]
    async fn rebuilt_feed_and_model_continue_their_numbering() -> anyhow::Result<()> {
        use drasi_contracts::configuration_change::Directive;
        use drasi_lib::management::ApplyOptions;
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let reorders = directory.path().join("reorders.txt");
        let stock = |quantity: i64| -> anyhow::Result<()> {
            let products = serde_json::json!([
                {"sku": "bolts", "quantity": quantity, "minimum": 10, "warehouse": "west"}
            ]);
            Ok(std::fs::write(&inventory, serde_json::to_vec(&products)?)?)
        };
        stock(8)?;
        let mut definition = GraphDefinition::from_path("priority.yaml")?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(&mut definition.reactions, "supplier", &reorders)?;
        let (core, _health) = open(definition.clone(), stockroom_plugin(None)?).await?;
        let work = async {
            let wait = Duration::from_secs(10);
            tokio::time::timeout(wait, lines(&reorders, 1)).await?;
            core.apply_definition(
                &definition,
                ApplyOptions {
                    directives: vec![Directive::Replace(vec![
                        "inventory".into(),
                        "reorders".into(),
                    ])],
                    ..Default::default()
                },
            )
            .await?;
            tokio::time::timeout(wait, async {
                loop {
                    core.reconcile_desired_state().await?;
                    if core.desired_configuration()?.pending_updates.is_empty() {
                        return anyhow::Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await??;
            stock(3)?;
            let text = tokio::time::timeout(wait, async {
                loop {
                    let text = tokio::fs::read_to_string(&reorders)
                        .await
                        .unwrap_or_default();
                    if text.ends_with("reorder bolts: 3 on hand (urgent)\n") {
                        return text;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await?;
            ensure!(
                text.starts_with("reorder bolts: 8 on hand (normal)\n"),
                "{text}"
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// The reorder-priority model takes the warehouse snapshot as its
    /// starting state: low bolts at the start are already a reorder, so the
    /// first line the notifier writes is the restock's cancellation.
    #[tokio::test(flavor = "current_thread")]
    async fn reorder_priority_starts_from_the_snapshot() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let reorders = directory.path().join("reorders.txt");
        let stock = |quantity: i64| -> anyhow::Result<()> {
            let products = serde_json::json!([
                {"sku": "bolts", "quantity": quantity, "minimum": 5, "warehouse": "west"}
            ]);
            Ok(std::fs::write(&inventory, serde_json::to_vec(&products)?)?)
        };
        stock(3)?;
        let mut definition = GraphDefinition::from_path("snapshot-priority.yaml")?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(
            &mut definition.bootstrap_providers,
            "warehouse-snapshot",
            &inventory,
        )?;
        set_path(&mut definition.reactions, "supplier", &reorders)?;
        let (core, _health) = open(definition, stockroom_plugin(None)?).await?;
        let work = async {
            stock(8)?;
            let text = tokio::time::timeout(Duration::from_secs(10), lines(&reorders, 1)).await?;
            ensure!(text == "cancel reorder bolts\n", "{text}");
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// The feed publishes its data schema: DrasiLib returns it for the
    /// source, and the graph schema names the feed and the query that reads
    /// `Product`.
    #[tokio::test(flavor = "current_thread")]
    async fn the_feed_publishes_its_data_schema() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        std::fs::copy("inventory.json", &inventory)?;
        let mut definition = GraphDefinition::from_path("notify.yaml")?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(
            &mut definition.reactions,
            "supplier",
            &directory.path().join("reorders.txt"),
        )?;
        let (core, _health) = open(definition, stockroom_plugin(None)?).await?;
        let work = async {
            let inventory = ComponentName::try_new("inventory")?;
            let schema = core
                .get_source_schema_by_name(&inventory)
                .await?
                .context("the feed publishes a schema")?;
            let names: Vec<_> = schema.nodes[0]
                .properties
                .iter()
                .map(|property| property.name.as_str())
                .collect();
            ensure!(
                schema.nodes[0].label == "Product"
                    && names == ["sku", "quantity", "minimum", "warehouse"]
            );
            let graph = core.graph_schema().await?;
            let product = graph
                .nodes
                .get("Product")
                .context("Product is in the graph schema")?;
            let feed = core.component_by_name(&inventory)?.id().clone();
            let query = core
                .component_by_name(&ComponentName::try_new("low-stock")?)?
                .id()
                .clone();
            ensure!(product.sources.contains(&feed) && product.queried_by.contains(&query));
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// The rows of the query `late-stock`, added to a running Stockroom
    /// that already holds low bolts, with `definition`'s source.
    async fn late_rows(mut definition: GraphDefinition) -> anyhow::Result<Vec<serde_json::Value>> {
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let products = serde_json::json!([
            {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"}
        ]);
        std::fs::write(&inventory, serde_json::to_vec(&products)?)?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        if definition
            .bootstrap_providers
            .contains_key("warehouse-snapshot")
        {
            set_path(
                &mut definition.bootstrap_providers,
                "warehouse-snapshot",
                &inventory,
            )?;
        }
        set_path(
            &mut definition.reactions,
            "supplier",
            &directory.path().join("reorders.txt"),
        )?;
        let (core, _health) = open(definition.clone(), stockroom_plugin(None)?).await?;
        let work = async {
            let wait = Duration::from_secs(10);
            drasi_lib::test_support::results::wait_query_rows_by_name(
                &core,
                "low-stock",
                wait,
                |rows| rows.len() == 1,
            )
            .await?;
            let query = definition.continuous_models["low-stock"].clone();
            definition
                .continuous_models
                .insert("late-stock".into(), query);
            core.apply_definition(&definition, Default::default())
                .await?;
            cli::wait_started(&core, "late-stock", wait).await?;
            Ok(
                drasi_lib::test_support::results::query_results_by_name(&core, "late-stock", wait)
                    .await?
                    .to_vec(),
            )
        }
        .await;
        finish(&core, work).await
    }

    /// A query added while the feed runs starts from the warehouse snapshot;
    /// without one it never learns of the products the feed already
    /// published.
    #[tokio::test(flavor = "current_thread")]
    async fn warehouse_snapshot_serves_a_late_subscriber() -> anyhow::Result<()> {
        let rows = late_rows(GraphDefinition::from_path("snapshot.yaml")?).await?;
        ensure!(
            rows == vec![serde_json::json!({"sku": "bolts", "quantity": 3})],
            "{rows:?}"
        );
        let rows = late_rows(GraphDefinition::from_path("notify.yaml")?).await?;
        ensure!(rows.is_empty(), "{rows:?}");
        Ok(())
    }

    /// The reorder list rebuilds its file from the persistent query's
    /// results at a restart, with no change to the inventory.
    #[cfg(feature = "persistence")]
    #[tokio::test(flavor = "current_thread")]
    async fn reorder_list_restores_from_its_starting_state() -> anyhow::Result<()> {
        restores_reorder_list("current.yaml", "bolts: 3 on hand\n", None).await
    }

    /// The stored priority model keeps its reorders in its store, so the
    /// reorder list gets them back after a restart.
    #[cfg(feature = "persistence")]
    #[tokio::test(flavor = "current_thread")]
    async fn stored_priority_survives_a_restart() -> anyhow::Result<()> {
        restores_reorder_list("stored.yaml", "bolts: 3 on hand (normal)\n", None).await
    }

    #[cfg(feature = "persistence")]
    #[tokio::test(flavor = "current_thread")]
    async fn ledger_store_restores_reorder_list() -> anyhow::Result<()> {
        restores_reorder_list(
            "current.yaml",
            "bolts: 3 on hand\n",
            Some("stockroom.state-store/ledger"),
        )
        .await
    }

    /// Runs `file` twice on one store, with low bolts and the reorder list's
    /// file deleted before each run, and expects `expected` in it both times.
    #[cfg(feature = "persistence")]
    async fn restores_reorder_list(
        file: &str,
        expected: &str,
        store_kind: Option<&str>,
    ) -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let inventory = directory.path().join("inventory.json");
        let list = directory.path().join("reorder-list.txt");
        let products = serde_json::json!([
            {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"}
        ]);
        std::fs::write(&inventory, serde_json::to_vec(&products)?)?;
        let mut definition = GraphDefinition::from_path(file)?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(&mut definition.reactions, "reorder-list", &list)?;
        let store = definition
            .state_stores
            .get_mut("shelf")
            .context("the shelf is declared")?;
        if let Some(kind) = store_kind {
            store.kind = kind.into();
        }
        store
            .config
            .as_mut()
            .context("the shelf has a configuration")?
            .insert(
                "path".into(),
                serde_json::json!(directory.path().join("shelf")),
            );
        let wait = Duration::from_secs(10);
        for _ in 0..2 {
            let _ = std::fs::remove_file(&list);
            let (core, _health) = open(definition.clone(), stockroom_plugin(None)?).await?;
            let work = async {
                let text = tokio::time::timeout(wait, lines(&list, 1)).await?;
                ensure!(text == expected, "{text}");
                Ok(())
            }
            .await;
            finish(&core, work).await?;
        }
        Ok(())
    }

    /// The tracked lesson in `directory`: its definition, and a function
    /// that saves the bolts' quantity in its stock file.
    #[cfg(feature = "persistence")]
    fn tracked_lesson(
        directory: &Path,
    ) -> anyhow::Result<(GraphDefinition, impl Fn(i64) -> anyhow::Result<()>)> {
        let inventory = directory.join("inventory.json");
        let mut definition = GraphDefinition::from_path("tracked.yaml")?;
        set_path(&mut definition.sources, "inventory", &inventory)?;
        set_path(
            &mut definition.reactions,
            "supplier",
            &directory.join("reorders.txt"),
        )?;
        definition
            .state_stores
            .get_mut("ledger")
            .and_then(|store| store.config.as_mut())
            .context("the ledger has a configuration")?
            .insert("path".into(), serde_json::json!(directory.join("ledger")));
        let stock = move |quantity: i64| -> anyhow::Result<()> {
            let products = serde_json::json!([
                {"sku": "bolts", "quantity": quantity, "minimum": 5, "warehouse": "west"}
            ]);
            Ok(std::fs::write(&inventory, serde_json::to_vec(&products)?)?)
        };
        Ok((definition, stock))
    }

    /// The tracked lesson run twice on one ledger: the restarted feed's
    /// changes are newer than the ones the persistent query saved, so the
    /// query applies them and the notifier records each one.
    #[cfg(feature = "persistence")]
    #[tokio::test(flavor = "current_thread")]
    async fn tracked_notifier_resumes_on_its_ledger() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let reorders = directory.path().join("reorders.txt");
        let (definition, stock) = tracked_lesson(directory.path())?;
        let wait = Duration::from_secs(10);
        stock(8)?;
        for (run, quantities) in [[3, 4], [2, 8]].into_iter().enumerate() {
            let (core, _health) = open(definition.clone(), stockroom_plugin(None)?).await?;
            let work = async {
                for (step, quantity) in quantities.into_iter().enumerate() {
                    stock(quantity)?;
                    tokio::time::timeout(wait, lines(&reorders, run * 2 + step + 1)).await?;
                }
                Ok(())
            }
            .await;
            finish(&core, work).await?;
        }
        let text = tokio::fs::read_to_string(&reorders).await?;
        let actions: Vec<_> = text
            .lines()
            .map(|line| line.split_once(' ').map_or(line, |(_, action)| action))
            .collect();
        ensure!(
            actions
                == [
                    "reorder bolts: 3 on hand",
                    "reorder bolts: 4 on hand",
                    "reorder bolts: 2 on hand",
                    "cancel reorder bolts",
                ],
            "{text}"
        );
        Ok(())
    }

    /// Under `onPermanentFailure: skip` the tracked notifier settles a
    /// reorder it can never write as skipped: the graph counts the skip, the
    /// reaction keeps running, and the next reorder is delivered.
    #[cfg(feature = "persistence")]
    #[tokio::test(flavor = "current_thread")]
    async fn tracked_notifier_settles_a_skip() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let reorders = directory.path().join("reorders.txt");
        let (mut definition, stock) = tracked_lesson(directory.path())?;
        definition
            .reactions
            .get_mut("supplier")
            .and_then(|supplier| supplier.config.as_mut())
            .context("the supplier has a configuration")?
            .insert("onPermanentFailure".into(), serde_json::json!("skip"));
        let wait = Duration::from_secs(10);
        stock(8)?;
        let (core, mut health) = open(definition, stockroom_plugin(None)?).await?;
        let work = async {
            let supplier = core.component_by_name(&ComponentName::try_new("supplier")?)?;
            stock(-1)?;
            tokio::time::timeout(wait, async {
                while supplier.observed()?.skipped_inputs == 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                anyhow::Ok(())
            })
            .await??;
            stock(3)?;
            let text = tokio::time::timeout(wait, lines(&reorders, 1)).await?;
            ensure!(
                text.lines().count() == 1 && text.ends_with(" reorder bolts: 3 on hand\n"),
                "{text}"
            );
            health.check()
        }
        .await;
        finish(&core, work).await
    }

    /// Reads one HTTP request and answers 200; returns its body.
    async fn receive(listener: &tokio::net::TcpListener) -> anyhow::Result<serde_json::Value> {
        let (stream, _) = listener.accept().await?;
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await?;
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse()?;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await?;
        Ok(serde_json::from_slice(&body)?)
    }

    /// The Chapter 9 definition with the PostgreSQL source replaced by an
    /// application source: the HTTP reaction posts a low-stock product to a
    /// local receiver.
    #[tokio::test(flavor = "current_thread")]
    async fn http_reaction_delivers_to_a_local_receiver() -> anyhow::Result<()> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut definition = GraphDefinition::from_path("connect.yaml")?;
        definition.bootstrap_providers.clear();
        let inventory = definition
            .sources
            .get_mut("inventory")
            .context("connect.yaml has an inventory source")?;
        *inventory = drasi_lib::definition::ComponentEntry {
            kind: "drasi.source/application".into(),
            ..Default::default()
        };
        definition
            .reactions
            .get_mut("webhook")
            .and_then(|webhook| webhook.config.as_mut())
            .context("connect.yaml has a webhook")?
            .insert(
                "url".into(),
                serde_json::json!(format!("http://{}/reorders", listener.local_addr()?)),
            );
        let (handles, mut handle) = tokio::sync::mpsc::unbounded_channel();
        let core = DrasiLib::builder()
            .with_id("stockroom")
            .with_component_factories(factories(&*stockroom_plugin(None)?)?)
            .with_management_resources(resources(&PluginRegistry::new())?)
            .with_application_component(
                "inventory",
                move |context: drasi_lib::application::ApplicationContext| {
                    let (source, handle) = ApplicationSource::channel_for(
                        &context,
                        NonZeroUsize::new(8).context("capacity")?,
                    )?;
                    let _ = handles.send(handle);
                    Ok(ConstructedComponent::source(Box::new(source)))
                },
            )
            .with_definition(definition)
            .build()
            .await?;
        let work = async {
            ensure!(core.reconcile_desired_state().await?.error.is_none());
            core.start().await?;
            cli::wait_started(&core, "webhook", Duration::from_secs(10)).await?;
            let mut properties = ElementPropertyMap::new();
            properties.insert(
                "sku",
                drasi_core::models::ElementValue::String("bolts".into()),
            );
            properties.insert("quantity", drasi_core::models::ElementValue::Integer(3));
            properties.insert("minimum", drasi_core::models::ElementValue::Integer(5));
            handle
                .recv()
                .await
                .context("the source was constructed")?
                .send_node_insert("bolts", vec!["Product"], properties)
                .await?;
            let body = tokio::time::timeout(Duration::from_secs(10), receive(&listener)).await??;
            ensure!(body["operation"] == "ADD", "{body}");
            ensure!(
                body["after"] == serde_json::json!({"sku": "bolts", "quantity": 3}),
                "{body}"
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }
}
