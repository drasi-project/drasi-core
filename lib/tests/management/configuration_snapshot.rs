// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use super::configuration_batch_identity::identity_kind;
use super::new_data_path::{builder, settle};
use super::real_query;
use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use crate::support::{definition::host_resources, SOURCE};

use drasi_contracts::contract::{Change, Error};
use drasi_lib::internals::{GraphControl, GraphSelection};
use drasi_lib::{
    definition::{ExportOptions, GraphDefinitionExt},
    graph::*,
};
use drasi_scripted_components::{Hook, Scripts};
use std::{collections::BTreeMap, sync::Arc};

/// The source `configured` with this config.
fn configured(config: &str) -> String {
    format!("version: 1\nsources:\n  configured: {{ kind: {SOURCE}, config: {config} }}")
}

/// The desired graph as it is now.
fn desired(control: &GraphControl) -> DesiredTopology {
    let snapshot = control.desired_snapshot();
    snapshot
        .select(GraphSelection::All)
        .expect("the whole graph")
}

/// The settings of `configured` in a desired graph. An object of the contract does not show
/// its settings: they are read in the recipe that it is built from.
fn settings(desired: &DesiredTopology) -> BTreeMap<Arc<str>, ConfigurationValue> {
    match &desired.components[0].construction {
        ComponentConstruction::Factory(recipe) => recipe.configuration.clone(),
        external => panic!("the graph builds `configured`: {external:?}"),
    }
}

/// The entry of a component that cannot be built is in the graph and in the export: there
/// is no object to ask.
#[tokio::test]
async fn definition_survives_creation_failure_and_exports_without_an_instance() {
    let scripts = Scripts::new();
    let failed = scripts.script("configured");
    failed.fail_next(Hook::Build, Error::permanent("construction rejected"));
    let text = configured("{ setting: retain-me }");
    let core = builder(&scripts, &text).build().await.unwrap();
    core.start().await.unwrap_err();
    settle(&core).await.unwrap();
    let info = core.component("configured").await.unwrap();
    assert_eq!(info.state, LifecycleState::CreationFailed);
    let control = core.graph_control().unwrap();
    let handle = control.component_handle_by_id(&info.id).unwrap();
    assert!(handle.wait_created().await.is_err());
    assert_eq!(
        handle.observed().unwrap().realization,
        RealizationState::CreationFailed
    );
    let retained = settings(&desired(&control));
    assert_eq!(
        retained["setting"],
        ConfigurationValue::Literal("retain-me".into())
    );
    let exported = core.export_definition(ExportOptions::default()).await;
    let exported = exported.unwrap().to_yaml();
    assert!(exported.contains("setting: retain-me"), "{exported}");
    assert_eq!(failed.count(Hook::Initialize), 0);
    core.shutdown().await.result.unwrap();
}

#[tokio::test]
async fn in_place_configuration_changes_publish_with_the_new_revision_not_old_snapshots() {
    let scripts = Scripts::new();
    let text = configured("{ liveSetting: before }");
    let core = builder(&scripts, &text).build().await.unwrap();
    core.start().await.unwrap();
    settle(&core).await.unwrap();
    let id = core.component("configured").await.unwrap().id;
    let control = core.graph_control().unwrap();
    let live = |graph: &DesiredTopology| settings(graph)["liveSetting"].clone();
    let before = desired(&control);
    assert_eq!(live(&before), ConfigurationValue::Literal("before".into()));
    let generation = control.observed().components[&id].generation;
    let changed = core
        .update_component("configured", |entry| entry.setting("liveSetting", "after"))
        .await
        .unwrap();
    core.settled(changed.revision).await.unwrap();
    let after = desired(&control);
    assert!(after.revision > before.revision);
    assert_eq!(live(&after), ConfigurationValue::Literal("after".into()));
    assert_eq!(live(&before), ConfigurationValue::Literal("before".into()));
    assert_eq!(control.observed().components[&id].generation, generation);
    let configured = scripts.script("configured");
    assert_eq!(configured.count(Hook::SettingsChanged), 1);
    assert_eq!(configured.objects().len(), 1);
    core.shutdown().await.result.unwrap();
}

/// The configuration of the built-in query is what its definition says, before its start,
/// after it and after it handled changes: nothing of its working state is in it.
#[tokio::test]
async fn builtin_config_getters_preserve_definitions_and_do_not_include_processing_state() {
    let scripts = Scripts::new();
    let text = real_query::definition(real_query::BIG_ORDERS);
    let core = real_query::builder(&scripts, &text).build().await.unwrap();
    let control = core.graph_control().unwrap();
    let configuration = || {
        let components = desired(&control).components;
        let query = components
            .iter()
            .find(|component| component.name.as_str() == "big-orders");
        match &query.expect("the query").construction {
            ComponentConstruction::Factory(recipe) => recipe.configuration.clone(),
            external => panic!("the graph builds `big-orders`: {external:?}"),
        }
    };
    let before = configuration();
    let query = ConfigurationValue::Literal(real_query::BIG_ORDERS.into());
    assert_eq!(before, BTreeMap::from([("query".into(), query)]));

    core.start().await.unwrap();
    real_query::settled(&core).await.unwrap();
    assert_eq!(before, configuration());

    let orders = scripts.script("orders");
    let order = real_query::order("7", 150);
    real_query::push(&orders, Change::insert(order))
        .await
        .unwrap();
    real_query::waits(&scripts.script("email"), 1)
        .await
        .unwrap();
    assert_eq!(before, configuration());
    core.shutdown().await.result.unwrap();
}

/// The identity provider that the definition declares is a resource with a recipe, which
/// the desired topology carries. A recipe of a resource that nobody declares is refused.
#[tokio::test]
async fn resource_recipes_roundtrip_with_desired_topology_and_require_declared_resources() {
    let text = format!(
        "version: 1
identityProviders:
  corp: {{ kind: drasi.identity-provider/test, config: {{ path: data/plugin }} }}
sources:
  orders: {{ kind: {SOURCE}, identity: corp, config: {{ accepts: [identity] }} }}"
    );
    let core = builder(&Scripts::new(), &text)
        .with_plugins(&Plugins::new(Arc::new(host_resources())).providers(identity_kind().unwrap()))
        .build()
        .await
        .unwrap();
    settle(&core).await.unwrap();
    let control = core.graph_control().unwrap();
    let exported = desired(&control);
    let recipes = &exported.resource_configurations;
    let recipe = recipes
        .iter()
        .find(|(_, entry)| matches!(entry, ResourceEntry::IdentityProvider { .. }));
    let (resource, recipe) = recipe.expect("the recipe of the provider");
    assert!(serde_json::to_string(recipe)
        .unwrap()
        .contains("data/plugin"));
    assert!(exported
        .resources
        .iter()
        .any(|declared| &declared.id == resource));
    let encoded = exported.to_json().unwrap();
    let decoded = DesiredTopology::from_json(&encoded).unwrap();
    assert_eq!(&decoded.resource_configurations[resource], recipe);

    let current = core.configuration().unwrap();
    let mut undeclared = current.desired;
    undeclared
        .topology
        .resource_configurations
        .insert(ResourceId::try_new("undeclared").unwrap(), recipe.clone());
    let refused = crate::support::apply_desired(&core, current.revision, "recipe", undeclared);
    let refused = format!("{:#}", refused.await.expect_err("a refusal"));
    assert!(refused.contains("undeclared"), "{refused}");
    assert_eq!(core.configuration().unwrap().revision, current.revision);
    core.shutdown().await.result.unwrap();
}
