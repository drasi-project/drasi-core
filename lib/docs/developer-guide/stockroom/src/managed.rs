// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_lib::management::{ConfigurationStore, SeedOutcome};

struct FileFactory(FactoryDescriptor);
struct AlertFactory(FactoryDescriptor);

fn file_factory() -> anyhow::Result<Arc<FileFactory>> {
    Ok(Arc::new(FileFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("stockroom.source/file", "1")?,
        role: ComponentRole::Source,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: [
                (
                    "path".into(),
                    ConfigurationField {
                        constraint: None,
                        value_type: ConfigurationType::String,
                        required: true,
                        secret: false,
                    },
                ),
                // DrasiLib fills in the stream of the `out` port.
                (
                    "stream".into(),
                    ConfigurationField::described(
                        ConfigurationType::String,
                        true,
                        "The stream of the `out` port.",
                        serde_json::json!({"x-drasi-derived": "stream"}),
                    )?,
                ),
            ]
            .into(),
            allow_additional: false,
        },
        dependencies: Default::default(),
    })))
}

fn alert_factory() -> anyhow::Result<Arc<AlertFactory>> {
    Ok(Arc::new(AlertFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("stockroom.reaction/alerts", "1")?,
        role: ComponentRole::Reaction,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: [(
                "label".into(),
                ConfigurationField {
                    constraint: None,
                    value_type: ConfigurationType::String,
                    required: false,
                    secret: false,
                },
            )]
            .into(),
            allow_additional: false,
        },
        dependencies: Default::default(),
    })))
}

fn source_descriptor(id: ComponentId) -> GraphResult<ComponentDescriptor> {
    descriptor(
        id,
        &[(
            "out",
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
        )],
    )
}

fn alert_descriptor(id: ComponentId) -> GraphResult<ComponentDescriptor> {
    descriptor(
        id,
        &[(
            "in",
            PortDirection::Input,
            QueryChangeCodec::schema().descriptor().clone(),
        )],
    )
}

/// The settings a definition gives one of these factories: plain values,
/// because neither factory takes a reference.
fn literal_settings(
    configuration: ConfigurationValue,
) -> anyhow::Result<BTreeMap<Arc<str>, ConfigurationValue>> {
    match configuration {
        ConfigurationValue::Literal(serde_json::Value::Object(values)) => Ok(values
            .into_iter()
            .map(|(name, value)| (name.into(), ConfigurationValue::Literal(value)))
            .collect()),
        ConfigurationValue::Object(values) => Ok(values),
        _ => anyhow::bail!("settings must be an object"),
    }
}

#[async_trait]
impl ComponentFactory for FileFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    // ANCHOR: file-specification
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: source_descriptor(id)?,
            role: ComponentRole::Source,
            completion: None,
            implementation: self.0.implementation.clone(),
            configuration_version: self.0.configuration_version,
            configuration: literal_settings(configuration)?,
            dependencies: Default::default(),
        })
    }
    // ANCHOR_END: file-specification
    // ANCHOR: describe-file-factory
    fn declare(&self, _context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        Ok(file_source_declaration())
    }
    // ANCHOR_END: describe-file-factory
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        ensure!(
            spec.descriptor == source_descriptor(spec.descriptor.id().clone())?,
            "file factory requires the inventory descriptor"
        );
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let build = || -> anyhow::Result<_> {
            let setting = |name: &str| {
                context
                    .configuration()
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .with_context(|| format!("missing inventory {name}"))
            };
            Ok(ConstructedComponent::source(Box::new(Inventory::with_id(
                context.component_id.clone(),
                StreamId::try_new(setting("stream")?)?,
                Path::new(setting("path")?),
            )?)))
        };
        build().map_err(ComponentCreationError::terminal)
    }
}

#[async_trait]
impl ComponentFactory for AlertFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        Ok(ComponentSpecification {
            descriptor: alert_descriptor(id)?,
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: self.0.implementation.clone(),
            configuration_version: self.0.configuration_version,
            configuration: literal_settings(configuration)?,
            dependencies: Default::default(),
        })
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        ensure!(
            spec.descriptor == alert_descriptor(spec.descriptor.id().clone())?
                && spec.completion == Some(ReactionCompletion::Handled),
            "invalid alert descriptor"
        );
        Ok(())
    }
    // ANCHOR: plan-alert-update
    fn declare(&self, context: &DeclareContext<'_>) -> anyhow::Result<InstanceDeclaration> {
        // `label` is a live setting, so it is in neither fingerprint. The
        // reaction keeps no state, so every other setting is a runtime one.
        let mut runtime = serde_json::to_value(context.configuration)?;
        if let Some(settings) = runtime.as_object_mut() {
            settings.remove("label");
        }
        Ok(alert_declaration().with_fingerprints(Fingerprints::of(
            1,
            &serde_json::Value::Null,
            &runtime,
        )))
    }
    fn live_update_modes(
        &self,
        _specification: &ComponentSpecification,
    ) -> Vec<ComponentUpdateMode> {
        vec![ComponentUpdateMode::InPlace]
    }
    // ANCHOR_END: plan-alert-update
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let (view, reader) = watch::channel(ResultView::default());
        #[cfg(test)]
        tests::VIEWS.lock().expect("alert views").push(reader);
        #[cfg(not(test))]
        drop(reader);
        Ok(ConstructedComponent::reaction(Box::new(Alerts {
            descriptor: context.specification.descriptor.clone(),
            label: alert_label(context.configuration()),
            view,
            output: tokio::io::stdout(),
            audit: false,
            reorders: false,
            display: true,
        })))
    }
}

fn query_text(threshold: Option<i64>) -> String {
    threshold.map_or_else(
        || LOW_STOCK.split_whitespace().collect::<Vec<_>>().join(" "),
        |threshold| {
            format!(
                "MATCH (p:Product) WHERE p.quantity < {threshold} RETURN p.sku AS sku, p.quantity AS quantity"
            )
        },
    )
}

// ANCHOR: stockroom-definition
/// The managed Stockroom as a graph definition: each component by name,
/// the kind that builds it, its settings and what it reads.
fn definition(path: &Path, query: &str) -> anyhow::Result<String> {
    Ok(format!(
        r#"
version: 1
stateStores:
  query-state: {{kind: drasi.state-store/memory}}
sources:
  inventory:
    kind: stockroom.source/file
    config: {{path: {path}}}
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: query-state
    inputs: [inventory]
    config: {{query: {query}}}
reactions:
  alerts:
    kind: stockroom.reaction/alerts
    inputs: [low-stock]
    config: {{label: low-stock}}
"#,
        path = serde_json::to_string(path)?,
        query = serde_json::to_string(query)?,
    ))
}
// ANCHOR_END: stockroom-definition

async fn open(
    path: &Path,
    store: Arc<dyn ConfigurationStore>,
    threshold: Option<i64>,
) -> anyhow::Result<(DrasiLib, cli::Health)> {
    let mut factories = FactoryRegistry::standard();
    factories.register(file_factory()?)?;
    factories.register(alert_factory()?)?;
    crate::query_plugin()?.register_factories(&mut factories)?;
    let resources = drasi_host_sdk::management::HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    let query = query_text(threshold);
    // ANCHOR: managed-builder
    let core = DrasiLib::builder()
        .with_id("stockroom-managed")
        .with_component_logging(crate::component_logging()?)
        .with_component_factories(factories)
        .with_management_resources(Arc::new(resources))
        .with_configuration_store(store)
        .with_definition_yaml(definition(path, &query)?)
        .build()
        .await?;
    // ANCHOR_END: managed-builder
    let setup = async {
        let mut health = cli::Health::new(&core)?;
        // ANCHOR: seed-outcome
        if let SeedOutcome::Stored { .. } = core.seed_outcome() {
            // The stored configuration is used; this run's definition was ignored.
            if threshold.is_some() {
                let current = core.desired_configuration()?;
                let saved = current
                    .desired
                    .topology
                    .components
                    .iter()
                    .find(|component| {
                        component.descriptor.is_continuous_query()
                    })
                    .context("saved Stockroom definition has no query")?;
                let ComponentConstruction::Factory(spec) = &saved.construction else {
                    anyhow::bail!("saved Stockroom query requires a factory recipe");
                };
                ensure!(
                    spec.configuration.get("query")
                        == Some(&ConfigurationValue::Literal(serde_json::json!(query))),
                    "this lesson preserves the saved query; use its accepted threshold or a new configuration directory"
                );
            }
        }
        // ANCHOR_END: seed-outcome
        let status = core.reconcile_desired_state().await?;
        ensure!(
            status.error.is_none() && status.resource_errors.is_empty(),
            "managed definition could not be applied: {status:?}"
        );
        let mut components = Vec::new();
        for component in &core.desired_configuration()?.desired.topology.components {
            components.push((
                component.name.clone(),
                cli::declared_component(&core, component.descriptor.id(), &component.name).await?,
            ));
        }
        core.start().await?;
        for (name, component) in components {
            tokio::time::timeout(Duration::from_secs(10), component.wait_started())
                .await
                .with_context(|| format!("wait for component '{name}' readiness"))??;
        }
        health.check()?;
        Ok(health)
    }
    .await;
    let health = match setup {
        Ok(health) => health,
        Err(error) => return finish(&core, Err(error)).await,
    };
    Ok((core, health))
}

pub(super) async fn run(
    directory: &Path,
    key_file: &Path,
    threshold: Option<i64>,
    shutdown: &mut cli::Shutdown,
) -> anyhow::Result<()> {
    let key: [u8; 32] = tokio::fs::read(key_file)
        .await?
        .try_into()
        .map_err(|_| anyhow::anyhow!("configuration key must contain exactly 32 bytes"))?;
    tokio::fs::create_dir_all(directory).await?;
    let path = tokio::fs::canonicalize("inventory.json").await?;
    let store = Arc::new(RedbConfigurationStore::new(
        directory.join("configuration.redb"),
        key,
    )?);
    println!("Starting managed Stockroom.");
    let (core, mut health) = open(&path, store, threshold).await?;
    let work = async {
        println!(
            "Ready at saved configuration revision {}. Edit inventory.json; Ctrl-C stops.",
            core.desired_configuration()?.revision
        );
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
    use drasi_contracts::configuration_change::ConfigurationOperation;
    use drasi_lib::definition::ExportOptions;
    use drasi_lib::management::ApplyOptions;

    /// The views of the alert reactions the factory built: the results
    /// reach the application only through its reactions.
    pub(super) static VIEWS: std::sync::Mutex<Vec<watch::Receiver<ResultView>>> =
        std::sync::Mutex::new(Vec::new());

    async fn expect_product(_core: &DrasiLib, quantity: i64) -> anyhow::Result<()> {
        let expected = vec![serde_json::json!({"sku":"bolts", "quantity":quantity})];
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let views = VIEWS.lock().expect("alert views").clone();
                if views.iter().any(|view| view.borrow().rows() == expected) {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await??;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn configuration_reopens_without_resubmitting_the_seed() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        tokio::fs::write(
            &path,
            r#"[{"sku":"bolts","quantity":8,"minimum":5,"warehouse":"west"}]"#,
        )
        .await?;
        let database = directory.path().join("configuration.redb");
        let key = [19; 32];
        let (core, _health) = open(
            &path,
            Arc::new(RedbConfigurationStore::new(&database, key)?),
            Some(10),
        )
        .await?;
        let inventory_id = core
            .component_by_name(&ComponentName::try_new("inventory")?)?
            .id()
            .clone();
        ensure!(
            inventory_id != component_id(758),
            "managed construction must use an assigned UUID"
        );
        core.rename_component_by_id(&inventory_id, ComponentName::try_new("warehouse-input")?)
            .await?;
        expect_product(&core, 8).await?;
        let saved = core.desired_configuration()?;
        core.shutdown().await?;
        drop(core);
        match open(
            &path,
            Arc::new(RedbConfigurationStore::new(&database, key)?),
            Some(6),
        )
        .await
        {
            Err(error) => ensure!(
                error.to_string().contains("preserves the saved query"),
                "{error:#}"
            ),
            Ok((unexpected, _)) => {
                unexpected.shutdown().await?;
                anyhow::bail!("an incompatible threshold must not replace the saved definition");
            }
        }
        let (same, _health) = open(
            &path,
            Arc::new(RedbConfigurationStore::new(&database, key)?),
            Some(10),
        )
        .await?;
        ensure!(same.desired_configuration()? == saved);
        same.shutdown().await?;
        drop(same);
        let (core, _health) = open(
            &path,
            Arc::new(RedbConfigurationStore::new(&database, key)?),
            None,
        )
        .await?;
        let work = async {
            expect_product(&core, 8).await?;
            tokio::fs::write(&path, r#"[{"sku":"bolts","quantity":6,"minimum":5,"warehouse":"west"}]"#).await?;
            expect_product(&core, 6).await?;
            let reopened = core.desired_configuration()?;
            ensure!(reopened.revision == saved.revision);
            ensure!(reopened.desired == saved.desired);
            ensure!(core.component_by_name(&ComponentName::try_new("inventory")?).is_err());
            ensure!(core.component_by_name(&ComponentName::try_new("warehouse-input")?)?.id() == &inventory_id);
            let control = core.graph_control()?;
            let preview = control.preview(
                    control.desired_snapshot().revision,
                    vec![DesiredMutation::Restart(GraphSelection::Exact(vec![
                        core.component_by_name(&ComponentName::try_new("alerts")?)?.id().clone(),
                    ]))],
                )
                .await?;
            let error = control.reconcile(preview, TopologyBindings::default()).await
                .expect_err("managed mutation must use desired-state ownership");
            ensure!(error.to_string().contains("managed configuration must be changed"));
            // The query plugin plans its own configuration updates.
            let mut next = core.export_definition(ExportOptions::default()).await?;
            next.continuous_models
                .get_mut("low-stock")
                .context("exported definition omitted the query")?
                .config
                .get_or_insert_default()
                .insert("query".into(), serde_json::json!(
                    "MATCH (p:Product) WHERE p.quantity < 6 RETURN p.sku AS sku, p.quantity AS quantity"
                ));
            let receipt = core
                .apply_definition(
                    &next,
                    ApplyOptions {
                        expected_revision: Some(reopened.revision),
                        ..Default::default()
                    },
                )
                .await?
                .receipt;
            ensure!(receipt.revision == reopened.revision + 1);
            ensure!(core.desired_configuration()?.revision == receipt.revision);
            // The text is part of the query's state, and the file source gives
            // no starting state to rebuild it from, so the query is recreated
            // and reset: it starts empty and follows only later changes.
            let query = core.component_by_name(&ComponentName::try_new("low-stock")?)?;
            for update in receipt.updates()? {
                let name = if &update.component_id == query.id() {
                    "low-stock"
                } else {
                    "another component"
                };
                println!(
                    "Query text change: {name} gets a {:?} update with {:?} data.",
                    update.plan.mode, update.plan.data
                );
            }
            ensure!(
                receipt.updates()?.iter().any(|update| &update.component_id == query.id()
                    && update.plan.mode == ComponentUpdateMode::Recreate
                    && update.plan.data == ComponentUpdateData::Reset),
                "a query text change without a starting state is a reset"
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    /// Seeds an instance on the memory configuration store with predictable
    /// component IDs, and returns the ID each component got.
    async fn predictable_ids(
        path: &Path,
        query: &str,
    ) -> anyhow::Result<BTreeMap<String, ComponentId>> {
        let mut factories = FactoryRegistry::standard();
        factories.register(file_factory()?)?;
        factories.register(alert_factory()?)?;
        crate::query_plugin()?.register_factories(&mut factories)?;
        let resources = drasi_host_sdk::management::HostManagementResources::new(
            &drasi_host_sdk::PluginRegistry::new(),
            Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
        )?;
        // ANCHOR: predictable-ids
        let core = DrasiLib::builder()
            .with_id("stockroom-managed")
            .with_component_logging(crate::component_logging()?)
            .with_component_factories(factories)
            .with_management_resources(Arc::new(resources))
            .with_predictable_component_ids(true)
            .with_definition_yaml(definition(path, query)?)
            .build()
            .await?;
        // ANCHOR_END: predictable-ids
        let ids = core
            .desired_configuration()?
            .desired
            .topology
            .components
            .iter()
            .map(|component| {
                (
                    component.name.to_string(),
                    component.descriptor.id().clone(),
                )
            })
            .collect();
        core.shutdown().await?;
        Ok(ids)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn predictable_ids_follow_each_components_state() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        tokio::fs::write(
            &path,
            r#"[{"sku":"bolts","quantity":8,"minimum":5,"warehouse":"west"}]"#,
        )
        .await?;
        let first = predictable_ids(&path, &query_text(None)).await?;
        let again = predictable_ids(&path, &query_text(None)).await?;
        ensure!(again == first, "the same definition gives the same IDs");
        println!("Same definition: every component keeps its ID.");
        let changed = predictable_ids(&path, &query_text(Some(10))).await?;
        for (name, id) in &changed {
            let kept = first.get(name) == Some(id);
            println!(
                "New query text: {name} {}.",
                if kept {
                    "keeps its ID"
                } else {
                    "gets a new ID"
                }
            );
        }
        ensure!(changed["inventory"] == first["inventory"]);
        ensure!(changed["low-stock"] != first["low-stock"]);
        ensure!(changed["alerts"] != first["alerts"]);
        Ok(())
    }

    /// The book's resource entries and definitions read as their Rust types.
    #[test]
    fn the_books_documents_deserialize() -> anyhow::Result<()> {
        use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
        for entry in [
            r#"{"kind": "secretStore", "provider": "secrets"}"#,
            r#"{"kind": "identityProvider", "provider": "warehouse-identity", "context": {"audience": "warehouse"}}"#,
        ] {
            serde_json::from_str::<drasi_lib::graph::ResourceEntry>(entry)?;
        }
        let generated = definition(
            Path::new("/home/you/stockroom/inventory.json"),
            &query_text(None),
        )?;
        let shown = GraphDefinition::from_yaml(
            r#"
version: 1
stateStores:
  query-state: {kind: drasi.state-store/memory}
sources:
  inventory:
    kind: stockroom.source/file
    config: {path: "/home/you/stockroom/inventory.json"}
continuousModels:
  low-stock:
    kind: drasi.continuous-model/query
    stateStore: query-state
    inputs: [inventory]
    config: {query: "MATCH (p:Product) WHERE p.quantity < p.minimum RETURN p.sku AS sku, p.quantity AS quantity"}
reactions:
  alerts:
    kind: stockroom.reaction/alerts
    inputs: [low-stock]
    config: {label: low-stock}
"#,
        )?;
        ensure!(GraphDefinition::from_yaml(&generated)? == shown);
        GraphDefinition::from_yaml(
            r#"
version: 1
sources:
  configuration:
    kind: drasi.source/configuration-changes
reactions:
  configuration-log:
    kind: drasi.reaction/log
    inputs: [configuration]
"#,
        )?;
        GraphDefinition::from_yaml(
            r#"
version: 1
isolation:
  gpu: {description: Heavy calculation in its own process}
sources:
  input:
    kind: drasi.source/counter
    config: {count: 100000, intervalMs: 20}
continuousModels:
  arithmetic:
    kind: drasi.continuous-model/arithmetic
    isolation: gpu
    inputs: [input]
    config: {add: 10}
reactions:
  capture:
    kind: drasi.reaction/capture
    inputs: [arithmetic]
    config: {path: /absolute/results.jsonl}
"#,
        )?;
        Ok(())
    }

    #[test]
    fn alert_plan_takes_only_label_changes_in_place() -> anyhow::Result<()> {
        let factory = alert_factory()?;
        let current = ComponentSpecification {
            descriptor: alert_descriptor(component_id(759))?,
            role: ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: [(
                "label".into(),
                ConfigurationValue::Literal(serde_json::json!("low-stock")),
            )]
            .into(),
            dependencies: Default::default(),
        };
        let mut relabeled = current.clone();
        relabeled.configuration.insert(
            "label".into(),
            ConfigurationValue::Literal(serde_json::json!("reorder")),
        );
        let mut channelled = relabeled.clone();
        channelled.configuration.insert(
            "channel".into(),
            ConfigurationValue::Literal(serde_json::json!("ops")),
        );
        let plan = |proposed: &ComponentSpecification| {
            let before = specification_fingerprints(factory.as_ref(), &current, &[]);
            let after = specification_fingerprints(factory.as_ref(), proposed, &[]);
            let change = change_class(
                factory.as_ref(),
                UpdateSide {
                    specification: &current,
                    fingerprints: &before,
                    inputs: &[],
                },
                UpdateSide {
                    specification: proposed,
                    fingerprints: &after,
                    inputs: &[],
                },
            );
            let live = LiveAnswer::Assessed(alert_assessment(&current, proposed));
            (
                change,
                plan_for_change(change, ComponentUpdateData::Reset, &live, &[]),
            )
        };
        let (change, relabel) = plan(&relabeled);
        ensure!(
            change == FingerprintChange::None,
            "a label change changes no fingerprint"
        );
        ensure!(
            relabel.mode == ComponentUpdateMode::InPlace
                && relabel.data == ComponentUpdateData::Preserve
        );
        let (change, other) = plan(&channelled);
        ensure!(
            change == FingerprintChange::Runtime,
            "other settings are runtime settings"
        );
        ensure!(
            other.mode == ComponentUpdateMode::Recreate,
            "a change other than the label rebuilds the reaction"
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn alert_label_updates_in_place() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("inventory.json");
        tokio::fs::write(
            &path,
            r#"[{"sku":"bolts","quantity":3,"minimum":5,"warehouse":"west"}]"#,
        )
        .await?;
        let store =
            RedbConfigurationStore::new(directory.path().join("configuration.redb"), [23; 32])?;
        let (core, _health) = open(&path, Arc::new(store), None).await?;
        let work = async {
            let alerts = core.component_by_name(&ComponentName::try_new("alerts")?)?;
            let generation = alerts.generation();
            // ANCHOR: relabel-alerts
            let saved = core.desired_configuration()?;
            let mut definition = core.export_definition(ExportOptions::default()).await?;
            definition
                .reactions
                .get_mut("alerts")
                .context("the exported definition omitted the alert reaction")?
                .config
                .get_or_insert_default()
                .insert("label".into(), serde_json::json!("reorder"));
            // ANCHOR_END: relabel-alerts
            // ANCHOR: preview-relabel
            let preview = core
                .preview_definition(&definition, &ApplyOptions::default())
                .await?;
            for operation in &preview.operations {
                if let ConfigurationOperation::Updated {
                    plan: Some(plan), ..
                } = operation
                {
                    println!("Preview: {:?} update with {:?} data.", plan.mode, plan.data);
                }
            }
            // ANCHOR_END: preview-relabel
            // ANCHOR: apply-relabel
            let receipt = core
                .apply_definition(
                    &definition,
                    ApplyOptions {
                        request_id: Some("relabel-alerts".into()),
                        expected_revision: Some(saved.revision),
                        ..Default::default()
                    },
                )
                .await?
                .receipt;
            // ANCHOR_END: apply-relabel
            let updates = receipt.updates()?;
            let [update] = updates.as_slice() else {
                anyhow::bail!("expected one accepted update: {updates:?}");
            };
            println!(
                "Accepted revision {}: {:?} update with {:?} data.",
                receipt.revision, update.plan.mode, update.plan.data
            );
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    core.reconcile_desired_state().await?;
                    if core.desired_configuration()?.pending_updates.is_empty() {
                        return Ok::<_, anyhow::Error>(());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .context("wait for the accepted update to finish")??;
            ensure!(
                core.component_by_id(alerts.id())?.generation() == generation,
                "an in-place update keeps the same object"
            );
            let snapshot = core.snapshot_graph_configuration().await?;
            let captured = snapshot
                .graph_components
                .context("the instance has no components")?;
            ensure!(
                matches!(
                    captured.configurations.get(alerts.id()),
                    Some(CapturedComponentConfiguration::Available { values })
                        if values == &serde_json::json!({"label": "reorder"})
                ),
                "the running reaction did not report its new label"
            );
            println!(
                "The running reaction now reports label \"reorder\"; its generation is unchanged."
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }
}
