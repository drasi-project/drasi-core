// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_lib::graph::ResourceEntry;
use drasi_lib::management::{ConfigurationStore, ManagementResourceResolver};

struct FileFactory(FactoryDescriptor);
struct AlertFactory(FactoryDescriptor);

fn file_factory() -> anyhow::Result<Arc<FileFactory>> {
    Ok(Arc::new(FileFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("stockroom/file", "1")?,
        role: ComponentRole::Source,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: [(
                "path".into(),
                ConfigurationField {
                    constraint: None,
                    value_type: ConfigurationType::String,
                    required: true,
                    secret: false,
                },
            )]
            .into(),
            allow_additional: false,
        },
        dependencies: Default::default(),
    })))
}

fn alert_factory() -> anyhow::Result<Arc<AlertFactory>> {
    Ok(Arc::new(AlertFactory(FactoryDescriptor {
        implementation: ImplementationIdentity::try_new("stockroom/alerts", "1")?,
        role: ComponentRole::Sink,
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

#[async_trait]
impl ComponentFactory for FileFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.0
    }
    // ANCHOR: describe-file-factory
    fn describe(&self, context: &ConstructionContext) -> anyhow::Result<ComponentDescription> {
        Ok(file_source_description(&context.specification.descriptor))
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
            let path = context
                .configuration()
                .get("path")
                .and_then(serde_json::Value::as_str)
                .context("missing inventory path")?;
            Ok(ConstructedComponent::source(Box::new(Inventory::with_id(
                context.component_id.clone(),
                Path::new(path),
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
    fn describe(&self, context: &ConstructionContext) -> anyhow::Result<ComponentDescription> {
        Ok(alert_description(&context.specification.descriptor))
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        ensure!(
            spec.descriptor == alert_descriptor(spec.descriptor.id().clone())?
                && spec.completion == Some(SinkCompletion::Handled),
            "invalid alert descriptor"
        );
        Ok(())
    }
    // ANCHOR: plan-alert-update
    fn plan_update(
        &self,
        current: &ComponentSpecification,
        proposed: &ComponentSpecification,
    ) -> anyhow::Result<ComponentUpdatePlan> {
        self.validate(proposed)?;
        let without_label = |specification: &ComponentSpecification| {
            let mut specification = specification.clone();
            specification.configuration.remove("label");
            specification
        };
        ensure!(
            without_label(current) == without_label(proposed),
            "an alert update can change only its label"
        );
        Ok(ComponentUpdatePlan {
            mode: ComponentUpdateMode::InPlace,
            data: ComponentUpdateData::Preserve,
        })
    }
    // ANCHOR_END: plan-alert-update
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let (view, reader) = watch::channel(ResultView::default());
        #[cfg(test)]
        tests::VIEWS
            .lock()
            .expect("alert views")
            .push(reader);
        #[cfg(not(test))]
        drop(reader);
        Ok(ConstructedComponent::sink(Box::new(Alerts {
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

struct MemoryResources;

#[async_trait]
impl ManagementResourceResolver for MemoryResources {
    async fn resolve(
        &self,
        _instance: &str,
        _graph: &str,
        specification: &ResourceSpecification,
        configuration: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        ensure!(
            specification.id.as_str() == "query-indexes"
                && specification.role == ResourceRole::IndexBackend
                && specification.binding.as_ref() == "query-indexes"
                && configuration
                    == &ResourceEntry::MemoryIndexes {
                        enable_archive: false,
                    },
            "unsupported managed resource"
        );
        Ok(
            drasi_lib::computation::v1::QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                Arc::new(InMemoryComputationProvider),
            ),
        )
    }
}

fn desired(
    ids: &mut ComponentIds,
    path: &Path,
    threshold: Option<i64>,
    factories: &FactoryRegistry,
) -> GraphResult<DesiredTopology> {
    // ANCHOR: allocated-identities
    let inventory_id = ids.allocate()?;
    let query_id = ids.allocate()?;
    let alerts_id = ids.allocate()?;
    // ANCHOR_END: allocated-identities
    let source = factories.get_by_name("stockroom/file", Some("1"))?.clone();
    let sink = factories
        .get_by_name("stockroom/alerts", Some("1"))?
        .clone();
    // Registered from the query plugin in `open`.
    let query = factories
        .get_by_name("drasi.query/continuous", None)?
        .clone();
    let source_spec = ComponentSpecification {
        descriptor: source_descriptor(inventory_id.clone())?,
        role: ComponentRole::Source,
        completion: None,
        implementation: source.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: [(
            "path".into(),
            ConfigurationValue::Literal(serde_json::json!(path)),
        )]
        .into(),
        dependencies: Default::default(),
    };
    let sink_spec = ComponentSpecification {
        descriptor: alert_descriptor(alerts_id.clone())?,
        role: ComponentRole::Sink,
        completion: Some(SinkCompletion::Handled),
        implementation: sink.descriptor().implementation.clone(),
        configuration_version: 1,
        configuration: [(
            "label".into(),
            ConfigurationValue::Literal(serde_json::json!("low-stock")),
        )]
        .into(),
        dependencies: Default::default(),
    };
    let text = threshold.map_or_else(
        || LOW_STOCK.to_owned(),
        |threshold| {
            format!(
        "MATCH (p:Product) WHERE p.quantity < {threshold} RETURN p.sku AS sku, p.quantity AS quantity"
    )
        },
    );
    let indexes = ResourceId::try_new("query-indexes")?;
    let mut query_spec = query
        .specification_from_config(
            query_id.clone(),
            serde_json::json!({"query":text, "stream":"low-stock/out"}).into(),
        )
        .map_err(|source| GraphError::Validation {
            component: query_id.clone(),
            source,
        })?;
    query_spec
        .dependencies
        .insert("indexes".into(), vec![indexes.clone()]);
    let mut batch = ComponentBatch::builder()
        .component(ComponentName::try_new("inventory")?, source_spec, source)
        .component(ComponentName::try_new("low-stock")?, query_spec, query)
        .component(ComponentName::try_new("alerts")?, sink_spec, sink)
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Graph,
            binding: "query-indexes".into(),
        })?
        .resource_configuration(
            indexes,
            ResourceEntry::MemoryIndexes {
                enable_archive: false,
            },
        )?;
    for (name, producer) in [("inventory", inventory_id.clone()), ("low-stock", query_id.clone())] {
        batch = batch.bind_stream(
            endpoint(producer, "out")?,
            StreamId::try_new(format!("{name}/out"))?,
        );
    }
    for (producer, consumer) in [(inventory_id, query_id.clone()), (query_id, alerts_id)] {
        batch = batch.connect(
            EdgeDefinition::new(endpoint(producer, "out")?, endpoint(consumer, "in")?),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        );
    }
    // ANCHOR: desired-from-batch
    let batch = batch.build()?;
    Ok(batch.definition)
    // ANCHOR_END: desired-from-batch
}

async fn open(
    path: &Path,
    store: Arc<dyn ConfigurationStore>,
    threshold: Option<i64>,
) -> anyhow::Result<(DrasiLib, cli::Health)> {
    let mut factories = FactoryRegistry::standard();
    factories.register(file_factory()?)?;
    factories.register(alert_factory()?)?;
    crate::query_plugin()?.register_factories(&mut factories)?;
    // ANCHOR: managed-builder
    let core = DrasiLib::builder()
        .with_id("stockroom-managed")
        .with_component_logging(crate::component_logging()?)
        .with_component_factories(factories.clone())
        .with_management_resources(Arc::new(MemoryResources))
        .with_configuration_store(store)
        .build()
        .await?;
    // ANCHOR_END: managed-builder
    let setup = async {
        let mut health = cli::Health::new(&core)?;
        let current = core.desired_configuration()?;
        if current.revision == 0 {
            let path = path.to_owned();
            let request = core.new_configuration_request_id().await?;
            // ANCHOR: accept-created-components
            core.create_managed_components(
                current.revision,
                request,
                move |ids| desired(ids, &path, threshold, &factories),
            )
            .await?;
            // ANCHOR_END: accept-created-components
        } else if let Some(threshold) = threshold {
            let expected = format!(
                "MATCH (p:Product) WHERE p.quantity < {threshold} RETURN p.sku AS sku, p.quantity AS quantity"
            );
            let query = current.desired.topology.components.iter()
                .find(|component| component.descriptor.semantic_kind() == Some(ComponentSemanticKind::Query))
                .context("saved Stockroom definition has no query")?;
            let ComponentConstruction::Factory(spec) = &query.construction else {
                anyhow::bail!("saved Stockroom query requires a factory recipe");
            };
            ensure!(
                spec.configuration.get("query") == Some(&ConfigurationValue::Literal(serde_json::json!(expected))),
                "this lesson preserves the saved query; use its accepted threshold or a new configuration directory"
            );
        }
        let status = core.reconcile_desired_state().await?;
        ensure!(status.error.is_none() && status.resource_errors.is_empty(),
            "managed definition could not be applied: {status:?}");
        let mut components = Vec::new();
        for component in &core.desired_configuration()?.desired.topology.components {
            components.push((
                component.name.clone(),
                cli::declared_component(&core, component.descriptor.id(), &component.name).await?,
            ));
        }
        core.start().await?;
        for (name, component) in components {
            tokio::time::timeout(
                Duration::from_secs(10),
                component.wait_started(),
            ).await.with_context(|| format!("wait for component '{name}' readiness"))??;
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
            let control = core.computation_control()?;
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
            let mut next = reopened.desired.clone();
            let query = next.topology.components.iter_mut()
                .find(|component| component.name.as_str() == "low-stock")
                .context("saved topology omitted query")?;
            let ComponentConstruction::Factory(spec) = &mut query.construction else {
                anyhow::bail!("query is not reconstructible");
            };
            spec.configuration.insert("query".into(), ConfigurationValue::Literal(
                serde_json::json!("MATCH (p:Product) WHERE p.quantity < 6 RETURN p.sku AS sku, p.quantity AS quantity"),
            ));
            // The query plugin plans its own configuration updates.
            let receipt = core
                .apply_desired_state(reopened.revision, "change-threshold", next)
                .await?;
            ensure!(receipt.revision == reopened.revision + 1);
            ensure!(core.desired_configuration()?.revision == receipt.revision);
            Ok(())
        }
        .await;
        finish(&core, work).await
    }

    #[test]
    fn alert_plan_accepts_only_label_changes() -> anyhow::Result<()> {
        let factory = alert_factory()?;
        let current = ComponentSpecification {
            descriptor: alert_descriptor(component_id(759))?,
            role: ComponentRole::Sink,
            completion: Some(SinkCompletion::Handled),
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
        ensure!(factory.plan_update(&current, &relabeled)?.mode == ComponentUpdateMode::InPlace);
        let mut versioned = relabeled;
        versioned.configuration_version = 2;
        ensure!(
            factory.plan_update(&current, &versioned).is_err(),
            "a change other than the label must be rejected"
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
            let mut desired = saved.desired.clone();
            let component = desired
                .topology
                .components
                .iter_mut()
                .find(|component| component.descriptor.id() == alerts.id())
                .context("saved topology omitted the alert sink")?;
            let ComponentConstruction::Factory(specification) = &mut component.construction else {
                anyhow::bail!("the alert sink is not reconstructible");
            };
            specification.configuration.insert(
                "label".into(),
                ConfigurationValue::Literal(serde_json::json!("reorder")),
            );
            let receipt = core
                .apply_desired_state(saved.revision, "relabel-alerts", desired)
                .await?;
            // ANCHOR_END: relabel-alerts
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
            let snapshot = core.snapshot_computation_configuration().await?;
            let captured = snapshot
                .graph_components
                .context("the instance has no components")?;
            ensure!(
                matches!(
                    captured.configurations.get(alerts.id()),
                    Some(CapturedComponentConfiguration::Available { values })
                        if values == &serde_json::json!({"label": "reorder"})
                ),
                "the running sink did not report its new label"
            );
            println!(
                "The running sink now reports label \"reorder\"; its generation is unchanged."
            );
            Ok(())
        }
        .await;
        finish(&core, work).await
    }
}
