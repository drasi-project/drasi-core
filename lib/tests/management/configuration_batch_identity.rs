// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::new_data_path::settle;
use crate::support::query::Plugins;
use crate::support::ExternalIds as _;
use crate::support::{definition::host_resources, SOURCE};
use async_trait::async_trait;
use drasi_lib::{
    contract::Component as _,
    definition::{
        GraphDefinition, GraphDefinitionExt, ProviderDescriptor, ProviderRegistry, ResourceRole,
        RoleSection,
    },
    graph::*,
    management::*,
    status::ComponentFilter,
    DrasiLib, DrasiLibBuilder,
};
use drasi_scripted_components::{ScriptedModel, ScriptedSource, Scripts};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};

/// The program that builds the scripted sources itself, and counts them. When it
/// builds one, the accepted configuration has its entry already.
#[derive(Default)]
struct Program {
    core: Mutex<Weak<DrasiLib>>,
    created: AtomicUsize,
}

impl Program {
    fn builder(self: &Arc<Self>) -> DrasiLibBuilder {
        self.builds(DrasiLib::builder().with_id(Scripts::new().instance().as_str()))
    }

    /// Gives `builder` the function that builds the scripted sources.
    fn builds(self: &Arc<Self>, builder: DrasiLibBuilder) -> DrasiLibBuilder {
        let program = self.clone();
        builder.with_component_fn::<ScriptedSource>(move |settings, build| {
            if let Some(core) = program.core() {
                let saved = core
                    .configuration()
                    .expect("configuration batch identity fixture");
                assert!(saved
                    .desired
                    .topology
                    .components
                    .iter()
                    .any(|node| node.descriptor.id() == &build.component_id));
            }
            program.created.fetch_add(1, Ordering::SeqCst);
            ScriptedSource::build(settings, build)
        })
    }

    fn core(&self) -> Option<Arc<DrasiLib>> {
        self.core
            .lock()
            .expect("configuration batch identity fixture")
            .upgrade()
    }

    async fn build(&self, builder: DrasiLibBuilder) -> anyhow::Result<Arc<DrasiLib>> {
        let core = Arc::new(builder.build().await?);
        *self
            .core
            .lock()
            .expect("configuration batch identity fixture") = Arc::downgrade(&core);
        Ok(core)
    }
}

/// The source `name`, which is not started. One of its settings looks like an id.
fn definition(name: &str) -> GraphDefinition {
    let config = "{ setting: 00000000-0000-4000-8000-000000000001 }";
    let text = format!(
        "version: 1\nsources:\n  {name}: {{ kind: {SOURCE}, autoStart: false, config: {config} }}"
    );
    GraphDefinition::from_yaml(&text).expect("configuration batch identity fixture")
}

/// Waits for the accepted configuration, and finds nothing that failed.
async fn settle_without_failure(core: &DrasiLib) -> anyhow::Result<()> {
    settle(core).await?;
    let status = core.status().await?;
    anyhow::ensure!(
        status.error.is_none() && status.needs_fixing.is_empty(),
        "{status:?}"
    );
    for component in core.components(ComponentFilter::all()).await? {
        anyhow::ensure!(component.failure.is_none(), "{:?}", component.failure);
    }
    Ok(())
}

/// The host's resources. When it makes one, the whole group is accepted already.
struct Resources(Arc<Program>, AtomicUsize);

#[async_trait]
impl ManagementResourceResolver for Resources {
    async fn resolve(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        configuration: &ResourceEntry,
    ) -> anyhow::Result<ResourceHandle> {
        let core = self.0.core().expect("configuration batch identity fixture");
        let committed = core.configuration()?;
        assert_eq!(committed.desired.topology.components.len(), 3);
        assert_eq!(committed.desired.topology.resources.len(), 2);
        self.1.fetch_add(1, Ordering::SeqCst);
        host_resources()
            .resolve(instance, graph, specification, configuration)
            .await
    }

    async fn resolve_with_dependencies(
        &self,
        instance: &str,
        graph: &str,
        specification: &ResourceSpecification,
        configuration: &ResourceEntry,
        dependencies: &BTreeMap<ResourceId, ResourceHandle>,
    ) -> anyhow::Result<ResourceHandle> {
        if matches!(configuration, ResourceEntry::IdentityProvider { .. }) {
            assert!(dependencies.contains_key(&ResourceId::try_new("configuration")?));
        }
        self.resolve(instance, graph, specification, configuration)
            .await
    }
}

/// The kind `drasi.identity-provider/test`.
pub(super) fn identity_kind() -> anyhow::Result<ProviderRegistry> {
    ProviderRegistry::with([ProviderDescriptor {
        role: ResourceRole::IdentityProvider,
        implementation: ImplementationIdentity::try_new("drasi.identity-provider/test", "1")?,
        configuration_version: 1,
        configuration: ConfigurationSchema {
            fields: Default::default(),
            allow_additional: true,
        },
        json_schema: None,
        kind_capabilities: KindCapabilities::new(),
        declare: None,
        validate: None,
    }])
}

/// Three components with ids that the caller chose, a connection of the second to the
/// first, and an identity provider that is made from a value of the environment. So
/// there are two resources, and the second needs the first.
#[tokio::test]
async fn resources_and_connections_are_accepted_with_the_complete_group() -> anyhow::Result<()> {
    let program = Arc::new(Program::default());
    let resources = Arc::new(Resources(program.clone(), AtomicUsize::new(0)));
    let builder = program
        .builder()
        .with_component::<ScriptedModel>()
        .with_plugins(&Plugins::new(resources.clone()).providers(identity_kind()?))
        .with_external_component_ids();
    let core = program.build(builder).await?;
    let [root, other, helper] = [(); 3].map(|()| ComponentId::generate());
    let group = GraphDefinition::from_yaml(&format!(
        "
version: 1
identityProviders:
  corp: {{ kind: drasi.identity-provider/test, config: {{ name: '${{env:CARGO_PKG_NAME}}' }} }}
sources:
  root: {{ id: {root}, kind: {SOURCE}, autoStart: false }}
  helper:
    id: {helper}
    kind: {SOURCE}
    autoStart: false
    identity: corp
    config: {{ needs: [identity] }}
continuousModels:
  other:
    id: {other}
    kind: test.continuous-model/scripted
    autoStart: false
    bootstrap: none
    inputs: [root]
"
    ))?;
    core.apply(Request::merge(group))
        .expected_revision(0)
        .request_id("complete-group")
        .await?;
    settle_without_failure(&core).await?;
    assert_eq!(resources.1.load(Ordering::SeqCst), 2);
    assert_eq!(program.created.load(Ordering::SeqCst), 2);
    let connections = core.configuration()?.desired.topology.relationships;
    assert_eq!(connections.len(), 1);
    assert_eq!(connections[0].definition.from.component, root);
    assert_eq!(connections[0].definition.to.component, other);
    assert_eq!(core.component("other").await?.dependencies, [root]);
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn single_creation_is_replayable_by_request_id() -> anyhow::Result<()> {
    let program = Arc::new(Program::default());
    let core = program.build(program.builder()).await?;
    let receipt = core
        .apply(Request::merge(definition("one")))
        .expected_revision(0)
        .request_id("single")
        .await?
        .receipt;
    settle_without_failure(&core).await?;
    let retry = core
        .apply(Request::merge(definition("one")))
        .expected_revision(0)
        .request_id("single")
        .await?
        .receipt;
    assert_eq!(retry, receipt);
    assert_eq!(
        core.component("one").await?.id,
        crate::support::declared_id(&core, "one")?
    );
    let spec = &core.configuration()?.desired.topology.components[0].construction;
    let ComponentConstruction::Factory(spec) = spec else {
        unreachable!()
    };
    assert_eq!(
        spec.configuration["setting"],
        ConfigurationValue::Literal("00000000-0000-4000-8000-000000000001".into())
    );
    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn explicit_ids_reject_by_default_and_are_preserved_exactly_when_opted_in(
) -> anyhow::Result<()> {
    for external in [false, true] {
        let program = Arc::new(Program::default());
        let mut builder = program.builder();
        if external {
            builder = builder.with_external_component_ids();
        }
        let core = program.build(builder).await?;
        let chosen = ComponentId::generate();
        let mut definition = definition("chosen");
        definition
            .section_mut(RoleSection::Sources)
            .get_mut("chosen")
            .expect("configuration batch identity fixture")
            .id = Some(chosen.clone());
        let result = core
            .apply(Request::merge(definition))
            .expected_revision(0)
            .request_id("explicit")
            .await;
        if external {
            result?;
            assert_eq!(crate::support::declared_id(&core, "chosen")?, chosen);
            settle_without_failure(&core).await?;
            assert_eq!(core.component("chosen").await?.id, chosen);
        } else {
            let error = result.unwrap_err();
            let drasi_lib::DrasiError::Refused(refused) = &error else {
                panic!("a refused definition: {error:#}");
            };
            assert!(refused
                .issues
                .iter()
                .any(|issue| issue.location == "sources.chosen.id"
                    && issue.message.contains(&chosen.to_string())
                    && issue.message.contains("allowExternalComponentIds")));
            assert_eq!(program.created.load(Ordering::SeqCst), 0);
        }
        core.shutdown().await.result?;
    }
    Ok(())
}

/// Two functions that both build the sources of one kind.
#[tokio::test]
async fn conflicting_batch_bindings_are_rejected_before_construction() -> anyhow::Result<()> {
    let left = Arc::new(Program::default());
    let right = Arc::new(Program::default());
    let result = right
        .builds(left.builder())
        .with_definition(definition("first"))
        .build()
        .await;
    assert!(result.is_err());
    assert_eq!(left.created.load(Ordering::SeqCst), 0);
    assert_eq!(right.created.load(Ordering::SeqCst), 0);
    Ok(())
}
