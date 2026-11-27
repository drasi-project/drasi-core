// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_lib::{
    computation::v1::*,
    config::{AssignedQueryConfig, ComponentReference, QueryConfig},
    management::{
        OrdinaryComponent, OrdinaryComponentDefinition, OrdinaryComponentRecord,
        OrdinaryComponentResolver,
    },
    ComponentStatus, DrasiLib, Query,
};
use drasi_reaction_application::{ApplicationReaction, ApplicationReactionHandle};
use drasi_source_application::{
    ApplicationSource, ApplicationSourceConfig, ApplicationSourceHandle, PropertyMapBuilder,
};
use serde_json::json;

const DEADLINE: Duration = Duration::from_secs(10);

fn source_config() -> ApplicationSourceConfig {
    ApplicationSourceConfig {
        properties: Default::default(),
        durability: None,
    }
}

type SourceHandleSlot = Arc<Mutex<Option<ApplicationSourceHandle>>>;

fn source_factory(
    slot: SourceHandleSlot,
    config: ApplicationSourceConfig,
) -> impl FnOnce(ComponentId) -> Result<ApplicationSource> + Send {
    move |id| {
        let (source, handle) = ApplicationSource::new(id.clone(), config)?;
        *slot.lock().expect("source handle slot lock") = Some(handle);
        Ok(source)
    }
}

fn take_source_handle(slot: &SourceHandleSlot) -> Result<ApplicationSourceHandle> {
    slot.lock()
        .expect("source handle slot lock")
        .take()
        .context("application source handle was not constructed")
}

fn named_id(core: &DrasiLib, name: &drasi_core::ComponentName) -> Result<ComponentId> {
    Ok(core.component_by_name(name)?.id().clone())
}

fn named_component(core: &DrasiLib, name: &drasi_core::ComponentName) -> Result<ComponentHandle> {
    let id = named_id(core, name)?;
    Ok(core.component_by_id(&id)?)
}

async fn named_query(
    core: &DrasiLib,
    name: &drasi_core::ComponentName,
) -> Result<Arc<dyn drasi_lib::queries::Query>> {
    let id = named_id(core, name)?;
    core.query_manager()
        .get_query_instance_by_id(&id)
        .await
        .map_err(anyhow::Error::msg)
}

async fn add_application_reaction(
    core: &DrasiLib,
    name: drasi_core::ComponentName,
    query_names: &[&str],
) -> Result<ApplicationReactionHandle> {
    let output = Arc::new(Mutex::new(None));
    let capture = output.clone();
    let inputs = query_names
        .iter()
        .map(|name| {
            drasi_core::ComponentName::try_new(*name)
                .map(ComponentReference::by_name)
                .map_err(anyhow::Error::from)
        })
        .collect::<Result<Vec<_>>>()?;
    let handle = core
        .create_reaction(name, inputs, true, move |id, inputs| {
            let (reaction, output) = ApplicationReaction::new(
                id.clone(),
                inputs
                    .iter()
                    .cloned()
                    .map(ComponentReference::by_id)
                    .collect(),
            );
            *capture.lock().expect("reaction handle slot lock") = Some(output);
            Ok(reaction)
        })
        .await?;
    handle.wait_created().await?;
    let output = output
        .lock()
        .expect("reaction handle slot lock")
        .take()
        .context("application reaction handle was not constructed")?;
    Ok(output)
}

fn assigned(
    mut config: QueryConfig,
    query_id: ComponentId,
    source_id: &ComponentId,
) -> AssignedQueryConfig {
    for input in &mut config.inputs {
        input.component = ComponentReference::by_id(source_id.clone());
    }
    config.with_assigned_id(query_id)
}

#[derive(Default)]
struct ManagedApplicationSources {
    handles: Mutex<HashMap<String, ApplicationSourceHandle>>,
}

impl ManagedApplicationSources {
    fn take(&self, key: &str) -> Result<ApplicationSourceHandle> {
        self.handles
            .lock()
            .expect("managed source handle registry lock")
            .remove(key)
            .with_context(|| format!("managed source handle {key} was not constructed"))
    }

    fn key(definition: &OrdinaryComponentRecord) -> Result<&str> {
        let OrdinaryComponent::Source { configuration, .. } = &definition.component else {
            anyhow::bail!("managed application fixture requires a source definition");
        };
        configuration
            .get("handle")
            .and_then(serde_json::Value::as_str)
            .context("managed application fixture requires a handle key")
    }
}

#[async_trait::async_trait]
impl OrdinaryComponentResolver for ManagedApplicationSources {
    fn plan_update(
        &self,
        _instance_id: &str,
        current: &OrdinaryComponentRecord,
        proposed: &OrdinaryComponentRecord,
    ) -> Result<ComponentUpdatePlan> {
        anyhow::ensure!(current.id == proposed.id, "component UUID changed");
        anyhow::ensure!(current.name == proposed.name, "component name changed");
        Ok(ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Preserve,
        })
    }

    async fn create_source(
        &self,
        _instance_id: &str,
        definition: &OrdinaryComponentRecord,
        _update: Option<&ComponentUpdateDirective>,
    ) -> Result<(Box<dyn drasi_lib::Source>, HashMap<String, String>)> {
        let key = Self::key(definition)?.to_string();
        let (source, handle) = ApplicationSource::new(definition.id.clone(), source_config())?;
        self.handles
            .lock()
            .expect("managed source handle registry lock")
            .insert(key, handle);
        Ok((Box::new(source), HashMap::new()))
    }

    async fn create_reaction(
        &self,
        _instance_id: &str,
        _definition: &OrdinaryComponentRecord,
        _inputs: &[ComponentId],
        _update: Option<&ComponentUpdateDirective>,
    ) -> Result<(Box<dyn drasi_lib::Reaction>, HashMap<String, String>)> {
        anyhow::bail!("managed application fixture does not construct reactions")
    }
}

fn managed_source_definition(id: ComponentId, name: &str, handle: &str) -> OrdinaryComponentRecord {
    OrdinaryComponentRecord {
        id,
        name: ComponentName::try_new(name).expect("component name"),
        auto_start: true,
        component: OrdinaryComponent::Source {
            kind: "application".into(),
            configuration: json!({"handle": handle}),
        },
    }
}

async fn settle_managed(core: &DrasiLib) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        loop {
            let status = core.reconcile_desired_state().await?;
            if let Some(error) = status.error {
                anyhow::bail!("managed reconciliation failed: {error}");
            }
            if core.desired_configuration()?.pending_updates.is_empty() {
                return Ok(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .context("managed reconciliation timed out")?
}

async fn create_managed_application_source(
    core: &DrasiLib,
    resolver: &ManagedApplicationSources,
    name: &str,
    handle: &str,
) -> Result<(ComponentId, ApplicationSourceHandle)> {
    let template = managed_source_definition(ComponentId::generate(), name, handle);
    let receipt = core
        .create_managed_ordinary_component(
            core.desired_configuration()?.revision,
            format!("create-{name}"),
            OrdinaryComponentDefinition {
                id: None,
                name: template.name,
                auto_start: template.auto_start,
                component: template.component,
            },
        )
        .await?;
    let id = receipt
        .creation
        .context("managed source creation receipt")?
        .components[0]
        .id
        .clone();
    settle_managed(core).await?;
    core.component_by_id(&id)?.wait_created().await?;
    Ok((id, resolver.take(handle)?))
}

async fn accept_native_removal(core: &DrasiLib, components: &BTreeSet<ComponentId>) -> Result<()> {
    let saved = core.desired_configuration()?;
    let mut desired = saved.desired;
    let topology = &mut desired.topology;
    topology
        .components
        .retain(|component| !components.contains(component.descriptor.id()));
    topology.relationships.retain(|relationship| {
        !components.contains(&relationship.definition.from.component)
            && !components.contains(&relationship.definition.to.component)
    });
    topology.boundary_relationships.retain(|relationship| {
        !components.contains(&relationship.definition.from.component)
            && !components.contains(&relationship.definition.to.component)
    });
    topology
        .control_connections
        .retain(|(from, to)| !components.contains(from) && !components.contains(to));
    topology
        .subscriptions
        .retain(|(from, to)| !components.contains(from) && !components.contains(to));
    topology
        .recovery_requirements
        .retain(|requirement| !components.contains(&requirement.consumer));
    topology
        .readiness_required
        .retain(|component| !components.contains(component));
    topology
        .component_resources
        .retain(|component, _| !components.contains(component));
    topology
        .component_plugins
        .retain(|component, _| !components.contains(component));
    core.apply_desired_state(
        saved.revision,
        core.new_configuration_request_id().await?,
        desired,
    )
    .await?;
    Ok(())
}

async fn remove_native_components(
    core: &DrasiLib,
    components: &BTreeSet<ComponentId>,
) -> Result<()> {
    accept_native_removal(core, components).await?;
    settle_managed(core).await
}

async fn query_mutations(native: bool) -> Result<()> {
    let left_input = Arc::new(Mutex::new(None));
    let right_input = Arc::new(Mutex::new(None));
    let core = lib_integration_tests::query_builder()
        .with_allow_external_component_ids(true)
        .with_id(format!("mutation-{native}"))
        .with_source_factory(
            drasi_core::ComponentName::try_new("left").expect("fixture component name"),
            true,
            source_factory(left_input.clone(), source_config()),
        )
        .with_source_factory(
            drasi_core::ComponentName::try_new("right").expect("fixture component name"),
            true,
            source_factory(right_input.clone(), source_config()),
        )
        .build()
        .await?;
    let left_input = take_source_handle(&left_input)?;
    let right_input = take_source_handle(&right_input)?;
    for id in ["left", "right"] {
        named_component(&core, &drasi_core::ComponentName::try_new(id)?)?
            .wait_created()
            .await?;
    }
    let config =
        Query::cypher(drasi_core::ComponentName::try_new("items").expect("fixture component name"))
            .query("MATCH (n:Item) RETURN n.value AS value")
            .from_input_by_name(
                drasi_core::ComponentName::try_new("left").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build()?;
    let sibling = Query::cypher(
        drasi_core::ComponentName::try_new("sibling").expect("fixture component name"),
    )
    .query("MATCH (n:Item) RETURN n.value AS value")
    .from_input_by_name(drasi_core::ComponentName::try_new("left").expect("fixture component name"))
    .enable_bootstrap(false)
    .build()?;
    core.add_query(config).await?;
    core.add_query(sibling).await?;
    let native_items: Option<BTreeSet<ComponentId>> = None;
    let output = add_application_reaction(
        &core,
        drasi_core::ComponentName::try_new("capture").expect("fixture component name"),
        &["items"],
    )
    .await?;
    let mut received = output.take_receiver().await.context("capture receiver")?;
    let output = add_application_reaction(
        &core,
        drasi_core::ComponentName::try_new("sibling-capture").expect("fixture component name"),
        &["sibling"],
    )
    .await?;
    let mut sibling_received = output.take_receiver().await.context("sibling receiver")?;
    core.start().await?;
    for id in ["capture", "sibling-capture"] {
        tokio::time::timeout(
            DEADLINE,
            named_component(&core, &drasi_core::ComponentName::try_new(id)?)?.wait_started(),
        )
        .await??;
    }
    let root = core.computation_info().await?.id;
    let old = named_query(
        &core,
        &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
    )
    .await?;
    left_input
        .send_node_insert(
            "before",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 7).build(),
        )
        .await?;
    tokio::time::timeout(DEADLINE, received.recv())
        .await
        .context("waiting for initial query result")?
        .context("initial result")?;
    tokio::time::timeout(DEADLINE, sibling_received.recv())
        .await
        .context("waiting for initial sibling result")?
        .context("initial sibling result")?;
    assert_eq!(
        core.get_query_results_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await?,
        vec![json!({"value":7})]
    );

    let replacement =
        Query::cypher(drasi_core::ComponentName::try_new("items").expect("fixture component name"))
            .query("MATCH (n:Item) RETURN n.value * 2 AS value")
            .from_input_by_name(
                drasi_core::ComponentName::try_new("right").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build()?;
    let error = core
        .update_query_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
            replacement,
        )
        .await
        .expect_err("query bindings cannot be changed through QueryConfig");
    assert!(
        error.to_string().contains("validation failed")
            || error
                .to_string()
                .contains("query configuration updates cannot change")
            || error.to_string().contains("cannot change live inputs")
            || error.to_string().contains("stable bindings"),
        "unexpected replacement failure: {error:#}"
    );
    let current = core
        .get_query_config_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
        )
        .await?;
    assert_eq!(
        current.name,
        drasi_core::ComponentName::try_new("items").expect("fixture component name")
    );
    assert_eq!(current.query, "MATCH (n:Item) RETURN n.value AS value");
    assert_eq!(
        current.inputs[0].component.as_id(),
        Some(&named_id(
            &core,
            &drasi_core::ComponentName::try_new("left").expect("fixture component name")
        )?)
    );
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core::ComponentName::try_new("sibling").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core::ComponentName::try_new("left").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core::ComponentName::try_new("right").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    assert_eq!(
        old.fetch_snapshot().await?.to_vec(),
        vec![json!({"value":7})]
    );
    right_input
        .send_node_insert(
            "after",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 11).build(),
        )
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), received.recv())
            .await
            .is_err(),
        "the rejected update must not rewire the query to the right source"
    );
    left_input
        .send_node_insert(
            "after-left",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 13).build(),
        )
        .await?;
    let event = tokio::time::timeout(DEADLINE, received.recv())
        .await?
        .context("result after rejected update")?;
    assert!(matches!(
        &event.results[..],
        [drasi_lib::channels::ResultDiff::Add { data, .. }] if data == &json!({"value":13})
    ));
    let rows = core
        .get_query_results_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
        )
        .await?;
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&json!({"value":7})));
    assert!(rows.contains(&json!({"value":13})));

    if native {
        assert!(
            remove_native_components(
                &core,
                native_items.as_ref().expect("native query component set"),
            )
            .await
            .is_err(),
            "live dependents must protect their query"
        );
    } else {
        assert!(
            core.remove_query_by_name(
                &drasi_core::ComponentName::try_new("items").expect("fixture component name")
            )
            .await
            .is_err(),
            "live dependents must protect their query"
        );
    }
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    core.remove_reaction_by_name(
        &drasi_core::ComponentName::try_new("capture").expect("fixture component name"),
        false,
    )
    .await?;
    let items_id = named_id(
        &core,
        &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
    )?;
    if native {
        remove_native_components(
            &core,
            native_items.as_ref().expect("native query component set"),
        )
        .await?;
    } else {
        core.remove_query_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name"),
        )
        .await?;
    }
    assert!(core
        .get_query_config_by_name(
            &drasi_core::ComponentName::try_new("items").expect("fixture component name")
        )
        .await
        .is_err());
    assert!(core.component_by_id(&items_id).is_err());
    assert!(old.fetch_snapshot().await.is_err());
    assert_eq!(core.computation_info().await?.id, root);
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core::ComponentName::try_new("sibling").expect("fixture component name")
        )
        .await?,
        ComponentStatus::Running
    );
    left_input
        .send_node_insert(
            "sibling-after-removal",
            vec!["Item"],
            PropertyMapBuilder::new().with_integer("value", 13).build(),
        )
        .await?;
    let event = tokio::time::timeout(DEADLINE, sibling_received.recv())
        .await?
        .context("sibling after removal")?;
    assert!(matches!(
        &event.results[..],
        [drasi_lib::channels::ResultDiff::Add { data, .. }] if data == &json!({"value":13})
    ));
    core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn ordinary_query_updates_reject_binding_changes_without_disturbing_dependents() -> Result<()>
{
    tokio::time::timeout(Duration::from_secs(30), query_mutations(false)).await?
}

struct RemovalProbe {
    descriptor: ComponentDescriptor,
    allow_cleanup: std::sync::Arc<std::sync::atomic::AtomicBool>,
    attempts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl ComputationComponent for RemovalProbe {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &drasi_lib::computation::v1::StartContext) -> Result<()> {
        Ok(())
    }
    async fn stop(&mut self, _context: &drasi_lib::computation::v1::StopContext) -> Result<()> {
        Ok(())
    }
    async fn dispose(
        &mut self,
        context: &drasi_lib::computation::v1::DisposeContext,
    ) -> Result<()> {
        if context.erases_owned_state() {
            anyhow::bail!("this component does not support permanent state removal");
        }
        self.attempts
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        anyhow::ensure!(
            self.allow_cleanup
                .load(std::sync::atomic::Ordering::Acquire),
            "injected state cleanup failure"
        );
        Ok(())
    }
    drasi_lib::passive_component_lifecycle!(@hook initialize, InitializeContext);
    drasi_lib::passive_component_lifecycle!(@hook pause, PauseContext);
    drasi_lib::passive_component_lifecycle!(@hook resume, ResumeContext);
}

#[async_trait::async_trait]
impl Transformer for RemovalProbe {
    async fn transform(&mut self, _: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        anyhow::bail!("removal probe must not receive data")
    }
}
