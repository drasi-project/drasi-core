// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Every start uses the current values of a configuration's environment and
//! parameter references, whether the configuration was seeded from a
//! definition in this process or loaded from a durable store.

use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use async_trait::async_trait;
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::management::HostManagementResources;
use drasi_lib::application::{ApplicationSource, ApplicationSourceHandle};
use drasi_lib::definition::{compile, CompileContext, GraphDefinition, GraphDefinitionExt};
use drasi_lib::graph::*;
use drasi_lib::management::{DesiredInstance, ReferenceSite};
use drasi_lib::DrasiLib;
use serde_json::{json, Value};

const INSTANCE: &str = "run-values";

/// The definition both instances are seeded from. `prefix` names the
/// environment variables, so each test has its own.
fn definition(prefix: &str) -> String {
    format!(
        r#"
version: 1
instance: {{allowExternalComponentIds: true}}
parameters:
  THRESHOLD: {{default: 5, env: {prefix}_THRESHOLD}}
  LABEL: {{default: first, env: {prefix}_LABEL}}
sources:
  orders:
    kind: test.source/run-values
    config: {{label: "${{param:LABEL}}"}}
continuousModels:
  hot:
    kind: drasi.continuous-model/query
    inputs: [{{from: orders, pipe: {{capacity: "${{env:{prefix}_CAPACITY}}"}}}}]
    config: {{query: "MATCH (o:Order) WHERE o.total > ${{param:THRESHOLD}} RETURN o.total AS total"}}
"#
    )
}

/// A source whose `label` setting nothing reads, and whose factory plans no
/// update, so that any change to it is refused.
struct TestSourceFactory {
    descriptor: FactoryDescriptor,
    handles: Mutex<Vec<ApplicationSourceHandle>>,
}

impl TestSourceFactory {
    fn new() -> Arc<Self> {
        let field = |constraint: Option<Value>| ConfigurationField {
            value_type: ConfigurationType::String,
            required: false,
            secret: false,
            constraint: constraint.map(|schema| {
                drasi_contracts::ConfigurationConstraint::try_new(schema).expect("constraint")
            }),
        };
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test.source/run-values", "1")
                    .expect("implementation"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([
                        (
                            Arc::from("stream"),
                            field(Some(json!({"x-drasi-derived": "stream"}))),
                        ),
                        (Arc::from("label"), field(None)),
                    ]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::new(),
            },
            handles: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl ComponentFactory for TestSourceFactory {
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }

    fn kind_capabilities(&self) -> drasi_lib::graph::KindCapabilities {
        drasi_lib::graph::KindCapabilities::origin_outputs()
    }

    fn declare(
        &self,

        context: &drasi_lib::graph::DeclareContext<'_>,
    ) -> anyhow::Result<InstanceDeclaration> {
        Ok(InstanceDeclaration::origin_outputs(
            &context.specification.descriptor,
            false,
        ))
    }

    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration: BTreeMap<Arc<str>, ConfigurationValue> = configuration
            .literal()
            .and_then(|value| value.as_object().cloned())
            .context("a literal configuration object")?
            .into_iter()
            .map(|(key, value)| (Arc::from(key.as_str()), ConfigurationValue::Literal(value)))
            .collect();
        self.descriptor.configuration.validate_values(
            &configuration,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )?;
        Ok(ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )?
            .with_semantic_kind(ComponentSemanticKind::Source),
            role: ComponentRole::Source,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }

    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }

    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let construct = || -> anyhow::Result<_> {
            let stream = context
                .configuration()
                .get("stream")
                .and_then(Value::as_str)
                .context("the derived stream")?;
            let (source, handle) = ApplicationSource::channel(
                context.instance_id.to_string(),
                context.graph_id.to_string(),
                context.component_id.clone(),
                StreamId::try_new(stream)?,
                NonZeroUsize::new(8).context("capacity")?,
            )?;
            self.handles.lock().expect("source handles").push(handle);
            Ok(ConstructedComponent::source(Box::new(source)))
        };
        construct().map_err(ComponentCreationError::terminal)
    }
}

fn factories(source: Arc<TestSourceFactory>) -> anyhow::Result<FactoryRegistry> {
    let mut factories = FactoryRegistry::standard();
    drasi_host_sdk::plugins::PluginLibrary::from_definition(drasi_continuous_query::plugin()?)?
        .register_factories(&mut factories)?;
    factories.register(source)?;
    Ok(factories)
}

fn builder(
    factories: FactoryRegistry,
    parameters: &BTreeMap<String, Value>,
) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
    let resources = HostManagementResources::new(
        &drasi_host_sdk::PluginRegistry::new(),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    )?;
    Ok(DrasiLib::builder()
        .with_id(INSTANCE)
        .with_allow_external_component_ids(true)
        .with_component_factories(factories)
        .with_management_resources(Arc::new(resources))
        .with_parameters(parameters.clone()))
}

/// Compiles the definition with the values of this run and seeds `core`.
async fn seed(
    core: &DrasiLib,
    text: &str,
    factories: &FactoryRegistry,
    parameters: &BTreeMap<String, Value>,
) -> anyhow::Result<()> {
    let definition = GraphDefinition::from_yaml(text)?;
    let desired = compile(
        &definition,
        &CompileContext::new(factories, INSTANCE).with_parameters(parameters),
    )?;
    let revision = core.desired_configuration()?.revision;
    core.apply_desired_state(revision, "seed", desired).await?;
    let status = core.reconcile_desired_state().await?;
    anyhow::ensure!(status.applied && status.error.is_none(), "{status:?}");
    Ok(())
}

/// The stored capacity of the query's input pipe and its query text.
fn effective(desired: &DesiredInstance) -> anyhow::Result<(usize, String)> {
    let id = |name: &str| {
        desired
            .topology
            .components
            .iter()
            .find(|component| component.name.as_str() == name)
            .map(|component| component.descriptor.id().clone())
            .with_context(|| format!("no component {name}"))
    };
    let (orders, hot) = (id("orders")?, id("hot")?);
    let capacity = desired
        .topology
        .relationships
        .iter()
        .find(|edge| {
            edge.definition.from.component == orders && edge.definition.to.component == hot
        })
        .and_then(|edge| match edge.pipe {
            DesiredPipe::Bounded { capacity } => Some(capacity),
            _ => None,
        })
        .context("the query's bounded input pipe")?;
    let query = desired
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == &hot)
        .and_then(|component| match &component.construction {
            ComponentConstruction::Factory(specification) => specification
                .configuration
                .get("query")
                .and_then(ConfigurationValue::literal)
                .and_then(|query| query.as_str().map(str::to_owned)),
            ComponentConstruction::External { .. } => None,
        })
        .context("the query's text")?;
    Ok((capacity, query))
}

fn references(core: &DrasiLib) -> anyhow::Result<Vec<ReferenceSite>> {
    Ok(core
        .desired_configuration()?
        .desired
        .configuration
        .references)
}

async fn started(core: &DrasiLib) -> anyhow::Result<()> {
    for name in ["orders", "hot"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    Ok(())
}

/// The message of a refused start, which names the field and its
/// reference.
fn refused(error: drasi_lib::DrasiError) -> String {
    let message = format!("{error:#}");
    assert!(
        message.contains("sources.orders.config.label (`${param:LABEL}`)"),
        "{message}"
    );
    message
}

async fn memory_instance() -> anyhow::Result<()> {
    let prefix = "DRASI_RUN_VALUES_MEMORY";
    std::env::set_var(format!("{prefix}_CAPACITY"), "8");
    let text = definition(prefix);
    let factories = factories(TestSourceFactory::new())?;
    let parameters = BTreeMap::new();
    let core = builder(factories.clone(), &parameters)?.build().await?;
    core.start().await?;
    seed(&core, &text, &factories, &parameters).await?;
    started(&core).await?;
    let seeded = core.desired_configuration()?.desired;
    assert_eq!(
        effective(&seeded)?,
        (
            8,
            "MATCH (o:Order) WHERE o.total > 5 RETURN o.total AS total".into()
        )
    );
    let sites = seeded.configuration.references.clone();
    assert_eq!(sites.len(), 3, "{sites:#?}");

    // A restart reads the environment again; THRESHOLD comes from its
    // declared variable.
    core.stop().await?;
    std::env::set_var(format!("{prefix}_CAPACITY"), "16");
    std::env::set_var(format!("{prefix}_THRESHOLD"), "7");
    core.start().await?;
    started(&core).await?;
    let restarted = core.desired_configuration()?.desired;
    assert_eq!(
        effective(&restarted)?,
        (
            16,
            "MATCH (o:Order) WHERE o.total > 7 RETURN o.total AS total".into()
        )
    );
    assert_eq!(references(&core)?, sites);

    // The source's kind computes no fingerprints, so a new label is a state
    // change (DrasiLib's fallback, 7.3): the start rebuilds the source, its
    // state reset, and the query that reads it with it.
    core.stop().await?;
    std::env::set_var(format!("{prefix}_LABEL"), "second");
    core.start().await?;
    started(&core).await?;
    assert!(core.is_running().await);
    assert_ne!(core.desired_configuration()?.desired, restarted);
    assert_eq!(references(&core)?, sites);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_memory_instance_restarts_with_the_current_environment() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(120), memory_instance())
        .await
        .context("the memory instance did not restart in time")?
}

async fn open(
    path: &Path,
    factories: &FactoryRegistry,
    parameters: &BTreeMap<String, Value>,
) -> anyhow::Result<DrasiLib> {
    let store = Arc::new(RedbConfigurationStore::new(path, [7; 32])?);
    Ok(builder(factories.clone(), parameters)?
        .with_configuration_store(store)
        .build()
        .await?)
}

async fn durable_instance() -> anyhow::Result<()> {
    let prefix = "DRASI_RUN_VALUES_DURABLE";
    std::env::set_var(format!("{prefix}_CAPACITY"), "8");
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("configuration.redb");
    let text = definition(prefix);
    let factories = factories(TestSourceFactory::new())?;
    let none = BTreeMap::new();
    let sites = {
        let core = open(&path, &factories, &none).await?;
        core.start().await?;
        seed(&core, &text, &factories, &none).await?;
        started(&core).await?;
        assert_eq!(effective(&core.desired_configuration()?.desired)?.0, 8);
        let sites = references(&core)?;
        core.shutdown().await?;
        sites
    };

    // A new process loads the stored configuration and resolves it with
    // its own environment and parameter values.
    std::env::set_var(format!("{prefix}_CAPACITY"), "16");
    let parameters = BTreeMap::from([("THRESHOLD".to_owned(), json!(9))]);
    let factories = self::factories(TestSourceFactory::new())?;
    let core = open(&path, &factories, &parameters).await?;
    core.start().await?;
    started(&core).await?;
    assert_eq!(
        effective(&core.desired_configuration()?.desired)?,
        (
            16,
            "MATCH (o:Order) WHERE o.total > 9 RETURN o.total AS total".into()
        )
    );
    assert_eq!(references(&core)?, sites);
    let stored = core.desired_configuration()?.desired;
    core.shutdown().await?;

    let parameters = BTreeMap::from([
        ("THRESHOLD".to_owned(), json!(9)),
        ("LABEL".to_owned(), json!("second")),
    ]);
    let factories = self::factories(TestSourceFactory::new())?;
    let core = open(&path, &factories, &parameters).await?;
    refused(
        core.start()
            .await
            .expect_err("the source cannot take a new label"),
    );
    assert_eq!(core.desired_configuration()?.desired, stored);
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_durable_instance_loads_its_configuration_with_the_current_values() -> anyhow::Result<()>
{
    tokio::time::timeout(Duration::from_secs(120), durable_instance())
        .await
        .context("the durable instance did not restart in time")?
}
