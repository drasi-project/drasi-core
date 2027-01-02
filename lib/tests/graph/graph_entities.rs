// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

#![cfg(test)]

use crate::support as fixture_support;
use crate::support::query::Plugins;
use crate::support::HostAccess as _;
use drasi_lib::internals::{
    ComponentEntity, ComponentEntityConstruction, GraphEntity, GraphEntityKind, GraphEntityLink,
    GraphEntityLinkKind, GraphInspector, GraphSelection, GraphTopology, PluginEntity,
    PluginFamilyEntity, ResourceEntity, ResourceRealization,
};
use drasi_lib::test_support::topology_items;

use crate::support::graph_fixtures as graph_support;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use drasi_contracts::contract::Error;
use drasi_core::models::{Element, ElementMetadata, ElementReference, ElementValue, SourceChange};
use drasi_lib::contract::Item;
use drasi_lib::definition::GraphDefinition;
use drasi_lib::graph::*;
use drasi_lib::management::Request;
use drasi_lib::DrasiLib;
use drasi_scripted_components::{Hook, Scripts, With};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use fixture_support::definition::host_resources;
use fixture_support::scripted_instance::{self, in_time, settle};
use fixture_support::{declared_id, MODEL, REACTION, SOURCE};
use graph_support::*;

fn plugin(id: &str, version: &str) -> PluginIdentity {
    PluginIdentity {
        id: Arc::from(id),
        version: Arc::from(version),
    }
}

fn resource(id: &str) -> ResourceId {
    ResourceId::try_new(id).expect("resource ID")
}

fn named_component(name: &str) -> ComponentId {
    let value = match name {
        "public-source" => 735,
        "public-query" => 736,
        "public-reaction" => 737,
        "external-source" => 2_005,
        "external-query" => 2_006,
        "external-reaction" => 2_007,
        "typed-source" => 2_008,
        "typed-query" => 2_009,
        "typed-reaction" => 2_010,
        "same" => 2_011,
        "a:b" => 2_012,
        "a" => 2_013,
        "b:c" => 2_014,
        "雪" => 2_015,
        "source" => 77,
        "query" => 46,
        "reaction" => 2_018,
        "dynamic-source" => 1019,
        "dynamic-reaction" => 1020,
        "model" => 431,
        "output" => 101,
        "service" => 432,
        "first" => 451,
        "second" => 768,
        "missing" => 738,
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    fixture_support::component_id(value)
}

/// An instance of the scripted components that is built and started, with every change
/// settled.
async fn instance(definition: &str) -> anyhow::Result<DrasiLib> {
    scripted_instance::started(&Scripts::new(), definition).await
}

/// An instance of a program that has the secret store `vault`, which is built and not
/// started.
async fn built_with_secret(scripts: &Scripts, definition: &str) -> anyhow::Result<DrasiLib> {
    let vault =
        host_resources().with_secret("vault", "secret-reference-marker", "resolved-secret-marker");
    let builder = scripted_instance::builder(scripts, definition);
    let core = builder.with_plugins(&Plugins::new(Arc::new(vault)));
    Ok(core.build().await?)
}

async fn instance_with_secret(definition: &str) -> anyhow::Result<DrasiLib> {
    let core = built_with_secret(&Scripts::new(), definition).await?;
    core.start().await?;
    settle(&core).await?;
    Ok(core)
}

/// Sources with these names.
fn sources(names: &[&str]) -> String {
    let entry = |name: &&str| format!("  {name}: {{ kind: {SOURCE} }}\n");
    let entries: String = names.iter().map(entry).collect();
    format!("version: 1\nsources:\n{entries}")
}

fn ids(core: &DrasiLib, names: &[&str]) -> anyhow::Result<BTreeSet<ComponentId>> {
    names.iter().map(|name| declared_id(core, name)).collect()
}

/// The host tells the graph the plugin that it built a component from.
async fn comes_from(core: &DrasiLib, name: &str, plugin: &PluginIdentity) -> anyhow::Result<()> {
    let id = declared_id(core, name)?;
    let control = core.graph_control()?;
    let generation = control.observed().components[&id].generation;
    control.observe_plugin(&id, generation, plugin.clone())?;
    let mut inspected = core.graph_control()?.inspector().subscribe();
    let known =
        inspected.wait_for(|graph| graph.desired.component_plugins.get(&id) == Some(plugin));
    in_time("the observation", known).await?;
    Ok(())
}

fn inspected_component<'a>(topology: &'a GraphTopology, id: &ComponentId) -> &'a ComponentEntity {
    let GraphEntity::Component(node) = &topology.nodes[&GraphEntityId::Component(id.clone())]
    else {
        panic!("component");
    };
    node
}

fn inspected_resource<'a>(topology: &'a GraphTopology, id: &ResourceId) -> &'a ResourceEntity {
    let GraphEntity::Resource(node) = &topology.nodes[&GraphEntityId::Resource(id.clone())] else {
        panic!("resource");
    };
    node
}

fn inspected_plugin<'a>(
    topology: &'a GraphTopology,
    identity: &PluginIdentity,
) -> &'a PluginEntity {
    let GraphEntity::Plugin(plugin) = &topology.nodes[&GraphEntityId::Plugin(identity.clone())]
    else {
        panic!("expected plugin entity");
    };
    plugin
}

fn inspected_family<'a>(topology: &'a GraphTopology, id: &str) -> &'a PluginFamilyEntity {
    let GraphEntity::PluginFamily(family) =
        &topology.nodes[&GraphEntityId::PluginFamily(Arc::from(id))]
    else {
        panic!("expected plugin family");
    };
    family
}

/// The components that come from a version of the plugin `id`, one link from the family.
fn family_dependents(topology: &GraphTopology, id: &str) -> BTreeSet<ComponentId> {
    let family = GraphEntityId::PluginFamily(Arc::from(id));
    topology
        .dependents(&family)
        .filter_map(|link| match &link.from {
            GraphEntityId::Plugin(version) => Some(inspected_plugin(topology, version)),
            _ => None,
        })
        .flat_map(|version| version.dependent_components.iter().cloned())
        .collect()
}

fn kind_count(topology: &GraphTopology, kind: GraphEntityKind) -> usize {
    topology
        .nodes
        .values()
        .filter(|entity| entity.kind() == kind)
        .count()
}

/// The graph as the items that `drasi.source/topology` sends, as elements.
struct Topology {
    inspector: GraphInspector,
    sent: BTreeMap<String, Element>,
}

impl Topology {
    fn new(inspector: GraphInspector) -> Self {
        Self {
            inspector,
            sent: BTreeMap::new(),
        }
    }

    /// What changed since the last call.
    fn changes(&mut self) -> Vec<SourceChange> {
        let items = topology_items(&self.inspector.snapshot());
        let now: BTreeMap<_, _> = { items.into_iter() }
            .map(|(id, item)| (id, element(&item)))
            .collect();
        let mut changes = Vec::new();
        for (id, element) in &now {
            match self.sent.get(id) {
                Some(before) if before == element => {}
                Some(_) => changes.push(SourceChange::update(element.clone())),
                None => changes.push(SourceChange::Insert {
                    element: element.clone(),
                }),
            }
        }
        let gone = self.sent.iter().filter(|(id, _)| !now.contains_key(*id));
        changes.extend(gone.map(|(_, element)| SourceChange::Delete {
            metadata: element.metadata().clone(),
        }));
        self.sent = now;
        changes
    }
}

fn element(item: &Item) -> Element {
    let reference = |id: &str| ElementReference::new("topology", id);
    let metadata = ElementMetadata {
        reference: reference(item.id()),
        labels: Arc::from([Arc::from(item.label().expect("a label"))]),
        effective_from: 0,
    };
    let properties = item.properties().as_ref().clone();
    match item {
        Item::Relation(relation) => Element::Relation {
            metadata,
            in_node: reference(relation.from_id()),
            out_node: reference(relation.to_id()),
            properties,
        },
        _ => Element::Node {
            metadata,
            properties,
        },
    }
}

fn apply(elements: &mut BTreeMap<String, Element>, changes: &[SourceChange]) {
    for change in changes {
        let id = change.reference().element_id.to_string();
        match change {
            SourceChange::Insert { element } | SourceChange::Update { element, .. } => {
                elements.insert(id, element.clone());
            }
            SourceChange::Delete { .. } => {
                elements.remove(&id);
            }
            _ => panic!("unexpected topology change"),
        }
    }
}

fn has_label(element: &Element, label: &str) -> bool {
    element
        .metadata()
        .labels
        .iter()
        .any(|value| value.as_ref() == label)
}

fn label_count(elements: &BTreeMap<String, Element>, label: &str) -> usize {
    elements
        .values()
        .filter(|element| has_label(element, label))
        .count()
}

#[test]
fn descriptor_provenance_round_trips_without_weakening_validation() {
    let plain = descriptor(
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001bc")
            .expect("fixture UUID"),
        &["in"],
        &["out"],
    );
    let identity = plugin("plugin:/雪", "1.2.3");
    let descriptor = plain
        .clone()
        .with_continuous_query()
        .with_plugin_identity(identity.clone())
        .expect("provenance");
    assert_eq!(descriptor.plugin_identity(), Some(&identity));
    let json = serde_json::to_value(&descriptor).expect("serialize descriptor");
    assert_eq!(json["plugin_identity"]["version"], "1.2.3");
    assert_eq!(
        serde_json::from_value::<ComponentDescriptor>(json.clone()).expect("deserialize"),
        descriptor
    );
    let mut old_json = json.clone();
    old_json
        .as_object_mut()
        .expect("object")
        .remove("plugin_identity");
    old_json
        .as_object_mut()
        .expect("object")
        .remove("continuous_query");
    let old: ComponentDescriptor = serde_json::from_value(old_json).expect("old JSON");
    assert_eq!(old, plain);
    assert!(old.plugin_identity().is_none());
    assert!(serde_json::to_value(old)
        .expect("serialize old descriptor")
        .get("plugin_identity")
        .is_none());

    for invalid in ["", "two words", "control\ncharacter"] {
        for field in ["id", "version"] {
            let mut invalid_json = json.clone();
            invalid_json["plugin_identity"][field] = serde_json::json!(invalid);
            assert!(serde_json::from_value::<ComponentDescriptor>(invalid_json).is_err());
        }
        assert!(plain
            .clone()
            .with_plugin_identity(plugin(invalid, "1"))
            .is_err());
        assert!(plain
            .clone()
            .with_plugin_identity(plugin("plugin", invalid))
            .is_err());
    }
    let mut invalid_id = json.clone();
    invalid_id["id"] = serde_json::json!("");
    assert!(serde_json::from_value::<ComponentDescriptor>(invalid_id).is_err());
    let mut invalid_port = json.clone();
    invalid_port["ports"][0]["id"] = serde_json::json!("invalid port");
    assert!(serde_json::from_value::<ComponentDescriptor>(invalid_port).is_err());
    let mut duplicate_port = json.clone();
    duplicate_port["ports"]
        .as_array_mut()
        .expect("ports")
        .push(json["ports"][0].clone());
    assert!(serde_json::from_value::<ComponentDescriptor>(duplicate_port).is_err());
}

#[test]
fn descriptor_continuous_query_flag_is_optional_and_part_of_descriptor_equality() {
    let plain_json = serde_json::json!({"id": component(445), "ports": []});
    let plain: ComponentDescriptor =
        serde_json::from_value(plain_json.clone()).expect("plain descriptor");
    assert_eq!(
        plain,
        descriptor(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001bd")
                .expect("fixture UUID"),
            &[],
            &[]
        )
    );
    assert!(!plain.is_continuous_query());
    assert_eq!(
        serde_json::to_value(&plain).expect("serialize plain descriptor"),
        plain_json
    );
    let identity = plugin("explicit-plugin", "1");
    for original in [
        plain.clone(),
        plain
            .clone()
            .with_plugin_identity(identity)
            .expect("provenance"),
    ] {
        let json = serde_json::to_value(&original).expect("serialize descriptor");
        assert!(json.get("continuous_query").is_none());
        assert_eq!(
            serde_json::from_value::<ComponentDescriptor>(json.clone()).expect("old descriptor"),
            original
        );
        let mut explicit_false = json.clone();
        explicit_false["continuous_query"] = serde_json::json!(false);
        assert_eq!(
            serde_json::from_value::<ComponentDescriptor>(explicit_false)
                .expect("explicitly unset flag"),
            original
        );
        let annotated = original.clone().with_continuous_query();
        assert!(annotated.is_continuous_query());
        assert_eq!(annotated.plugin_identity(), original.plugin_identity());
        assert!(!original.is_continuous_query());
        assert_ne!(annotated, original);
        let annotated_json = serde_json::to_value(&annotated).expect("serialize annotation");
        assert_eq!(annotated_json["continuous_query"], true);
        assert!(annotated_json.get("semantic_kind").is_none());
        assert_eq!(
            serde_json::from_value::<ComponentDescriptor>(annotated_json)
                .expect("deserialize annotation"),
            annotated
        );
        for invalid in [
            serde_json::json!("unknown"),
            serde_json::json!(1),
            serde_json::json!({"kind": "Source"}),
        ] {
            let mut invalid_json = json.clone();
            invalid_json["continuous_query"] = invalid;
            assert!(serde_json::from_value::<ComponentDescriptor>(invalid_json).is_err());
        }
    }
    assert_ne!(plain.clone().with_continuous_query(), plain);
}

#[tokio::test]
async fn continuous_query_declaration_is_independent_of_construction_and_survives_import(
) -> anyhow::Result<()> {
    // The settings of the source name a kind of their own, which nobody reads.
    let core = instance(
        "version: 1
sources: { source: { kind: test.source/scripted, config: { setting: { kind: service } } } }
continuousModels: { query: { kind: drasi.continuous-model/query, bootstrap: none, inputs: [source], config: { query: 'MATCH (n:Item) RETURN n.name AS name' } } }
reactions: { reaction: { kind: test.reaction/scripted, bootstrap: none, inputs: [query] } }
",
    )
    .await?;
    let topology = core.graph_control()?.inspector().topology();
    let desired = core.graph_control()?.desired_snapshot();
    let desired = desired.select(GraphSelection::All)?;
    let imported = DesiredTopology::from_json(&desired.to_json()?)?;
    for (name, role, kind, continuous_query) in [
        ("source", ComponentRole::Source, SOURCE, false),
        (
            "query",
            ComponentRole::ContinuousModel,
            "drasi.continuous-model/query",
            true,
        ),
        ("reaction", ComponentRole::Reaction, REACTION, false),
    ] {
        let id = declared_id(&core, name)?;
        let node = inspected_component(&topology, &id);
        assert_eq!(node.desired.role, role);
        assert_eq!(
            node.desired.descriptor.is_continuous_query(),
            continuous_query,
            "{name}"
        );
        assert_eq!(node.kind.as_deref(), Some(kind));
        let mut components = imported.components.iter();
        let imported = components
            .find(|component| component.descriptor.id() == &id)
            .expect("imported component");
        assert_eq!(imported.descriptor, node.desired.descriptor);
        assert_eq!(imported.role, role);
        let serialized = serde_json::to_value(imported)?;
        let flag = serialized["descriptor"].get("continuous_query");
        assert_eq!(flag, continuous_query.then_some(&serde_json::json!(true)));
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[test]
fn entity_keys_are_namespaced_and_encode_complete_identity_tuples() {
    let names = ["same", "a:b", "a", "b:c", "雪"];
    let mut ids = Vec::new();
    for first in names {
        ids.push(GraphEntityId::Component(named_component(first)));
        ids.push(GraphEntityId::Resource(resource(first)));
        ids.push(GraphEntityId::PluginFamily(Arc::from(first)));
        for second in names {
            ids.push(GraphEntityId::Plugin(plugin(first, second)));
        }
    }
    let keys: BTreeSet<_> = ids.iter().map(GraphEntityId::key).collect();
    assert_eq!(keys.len(), ids.len());
    assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
    assert_eq!(
        GraphEntityId::Plugin(plugin("postgres", "1.2.0")).key(),
        "v1:plugin:706f737467726573:312e322e30",
        "existing version-node keys remain stable",
    );
}

#[tokio::test]
async fn runtime_kinds_and_descriptor_provenance_are_projected() -> anyhow::Result<()> {
    let identity = plugin("plain-plugin", "1.2.3");
    let core = instance(
        "version: 1
sources: { source: { kind: test.source/scripted, config: { setting: { secret: runtime-definition-marker, pluginId: not-descriptor-provenance, record_token: 918273 } } } }
continuousModels: { model: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [source] } }
reactions: { reaction: { kind: test.reaction/scripted, bootstrap: none, inputs: [model] } }
",
    )
    .await?;
    // The kind that each reports is its own, and never a value of its settings.
    let cases = [
        ("source", "source", SOURCE, true),
        ("model", "continuousModel", MODEL, false),
        ("reaction", "reaction", REACTION, true),
    ];
    for (name, _, _, known_plugin) in cases {
        if known_plugin {
            comes_from(&core, name, &identity).await?;
        }
    }
    let topology = core.graph_control()?.inspector().topology();
    for (name, _, kind, known_plugin) in cases {
        let id = declared_id(&core, name)?;
        let node = inspected_component(&topology, &id);
        assert_eq!(node.desired.descriptor.id(), &id);
        assert_eq!(node.kind.as_deref(), Some(kind));
        assert!(!node.desired.descriptor.is_continuous_query());
        assert_eq!(node.plugin_identity(), known_plugin.then_some(&identity));
        let ComponentEntityConstruction::Factory { implementation, .. } = &node.construction else {
            panic!("a component type");
        };
        assert_eq!(implementation.name.as_ref(), kind);
        assert!(
            implementation.plugin.is_none(),
            "provenance is what the host saw"
        );
    }
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 1);
    assert_eq!(
        inspected_plugin(&topology, &identity).dependent_components,
        ids(&core, &["source", "reaction"])?
    );

    let mut source = Topology::new(core.graph_control()?.inspector());
    let mut elements = BTreeMap::new();
    apply(&mut elements, &source.changes());
    for (name, role, kind, known_plugin) in cases {
        let id = declared_id(&core, name)?;
        let node = &elements[&GraphEntityId::Component(id.clone()).key()];
        let text = |value: &str| ElementValue::String(Arc::from(value));
        assert_eq!(node.get_property("id"), &text(id.as_str()));
        assert_eq!(node.get_property("role"), &text(role));
        assert_eq!(node.get_property("kind"), &text(kind));
        assert_eq!(
            node.get_property("pluginId"),
            &if known_plugin {
                ElementValue::String(identity.id.clone())
            } else {
                ElementValue::Null
            }
        );
    }
    let plugin_id = GraphEntityId::Plugin(identity.clone());
    assert_eq!(topology.dependents(&plugin_id).count(), 2);
    assert_eq!(
        elements[&plugin_id.key()].get_property("dependentComponentCount"),
        &ElementValue::Integer(2)
    );
    assert_eq!(label_count(&elements, "USES_PLUGIN"), 2);
    for marker in [
        "runtime-definition-marker",
        "not-descriptor-provenance",
        "record_token",
        "918273",
    ] {
        assert!(!format!("{elements:?}").contains(marker), "leaked {marker}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn host_origins_are_authoritative_and_count_each_dependent_once() -> anyhow::Result<()> {
    let declared = plugin("shared-library", "1");
    let actual = plugin("shared-library", "2");
    let core = instance(&sources(&["first", "second", "third"])).await?;
    comes_from(&core, "first", &declared).await?;
    comes_from(&core, "second", &declared).await?;
    let first = declared_id(&core, "first")?;
    let second = declared_id(&core, "second")?;
    let mut inspection = core
        .graph_control()?
        .inspector()
        .snapshot()
        .as_ref()
        .clone();
    Arc::make_mut(&mut inspection.desired)
        .component_plugins
        .insert(component(741), plugin("unused-origin", "1"));
    let topology = inspection.topology();
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 1);
    assert_eq!(kind_count(&topology, GraphEntityKind::PluginFamily), 1);
    assert_eq!(
        inspected_family(&topology, "shared-library").dependent_component_count(),
        2,
    );
    assert_eq!(
        inspected_plugin(&topology, &declared).dependent_components,
        BTreeSet::from([first.clone(), second.clone()])
    );
    assert_eq!(
        topology
            .dependents(&GraphEntityId::Plugin(declared.clone()))
            .count(),
        2
    );

    let recipe = inspection.desired.specifications[&first].clone();
    Arc::make_mut(&mut inspection.desired)
        .component_plugins
        .insert(first.clone(), actual.clone());
    let topology = inspection.topology();
    let node = inspected_component(&topology, &first);
    assert_eq!(node.host_plugin_identity.as_ref(), Some(&actual));
    assert_eq!(node.plugin_identity(), Some(&actual));
    assert_eq!(node.desired.descriptor, recipe.descriptor);
    assert_eq!(
        inspection.desired.specifications[&first].implementation, recipe.implementation,
        "inspection does not rewrite construction metadata"
    );
    assert_eq!(
        inspected_plugin(&topology, &actual).dependent_component_count(),
        1
    );
    assert_eq!(
        inspected_plugin(&topology, &declared).dependent_component_count(),
        1
    );
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 2);
    let family = inspected_family(&topology, "shared-library");
    assert_eq!(
        family.versions,
        BTreeSet::from([declared.clone(), actual.clone()])
    );
    assert_eq!(
        family.dependent_components,
        BTreeSet::from([first.clone(), second.clone()])
    );

    Arc::make_mut(&mut inspection.desired)
        .component_plugins
        .remove(&first);
    let topology = inspection.topology();
    assert!(!topology.nodes.contains_key(&GraphEntityId::Plugin(actual)));
    assert_eq!(
        inspected_plugin(&topology, &declared).dependent_component_count(),
        1
    );
    Arc::make_mut(&mut inspection.desired)
        .component_plugins
        .remove(&second);
    let topology = inspection.topology();
    let node = inspected_component(&topology, &second);
    assert!(node.host_plugin_identity.is_none());
    assert!(node.plugin_identity().is_none());
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 0);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn kinds_do_not_interpret_arbitrary_or_unresolved_configuration() -> anyhow::Result<()> {
    let core = instance_with_secret(
        "version: 1
sources:
  plain: { kind: test.source/scripted }
  named: { kind: test.source/scripted, config: { setting: private-kind-marker } }
  nested: { kind: test.source/scripted, config: { setting: { kind: { source: private-kind-marker }, pluginId: not-descriptor-provenance, pluginVersion: '99' } } }
  reference: { kind: test.source/scripted, config: { password: '${secret:secret-reference-marker}' } }
continuousModels: { model: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [plain], config: { setting: { kind: query } } } }
reactions: { reaction: { kind: test.reaction/scripted, bootstrap: none, inputs: [model], config: { setting: runtime-definition-marker } } }
secretStores: { vault: { kind: drasi.secret-store/application } }
",
    )
    .await?;
    let topology = core.graph_control()?.inspector().topology();
    let mut kinds = BTreeSet::new();
    for entity in topology.nodes.values() {
        if let GraphEntity::Component(node) = entity {
            assert!(!node.desired.descriptor.is_continuous_query());
            // The kind is the one of the definition, whatever the settings say.
            let ComponentEntityConstruction::Factory { implementation, .. } = &node.construction
            else {
                panic!("a component type");
            };
            assert_eq!(node.kind.as_deref(), Some(implementation.name.as_ref()));
            kinds.insert(implementation.name.to_string());
            assert!(node.plugin_identity().is_none());
        }
    }
    assert_eq!(
        kinds,
        BTreeSet::from([SOURCE, MODEL, REACTION].map(str::to_owned))
    );
    assert_eq!(kind_count(&topology, GraphEntityKind::Component), 6);
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 0);
    let mut source = Topology::new(core.graph_control()?.inspector());
    let mut elements = BTreeMap::new();
    apply(&mut elements, &source.changes());
    assert_eq!(label_count(&elements, "Component"), 6);
    for node in elements
        .values()
        .filter(|element| has_label(element, "Component"))
    {
        assert_eq!(
            node.get_property("kind"),
            node.get_property("implementation")
        );
    }
    for marker in [
        "private-kind-marker",
        "secret-reference-marker",
        "resolved-secret-marker",
        "runtime-definition-marker",
        "not-descriptor-provenance",
    ] {
        assert!(!format!("{elements:?}").contains(marker), "leaked {marker}");
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn roles_and_continuous_query_declarations_are_reported_as_declared() -> anyhow::Result<()> {
    let core = instance(
        "version: 1
sources: { source: { kind: test.source/scripted } }
continuousModels:
  model: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [source] }
  query: { kind: drasi.continuous-model/query, bootstrap: none, inputs: [model], autoStart: false, config: { query: 'MATCH (n:Item) RETURN n.name AS name' } }
reactions: { output: { kind: test.reaction/scripted, bootstrap: none, inputs: [query] } }
",
    )
    .await?;
    let topology = core.graph_control()?.inspector().topology();
    // The query itself is in `continuous_query_declaration_is_independent_of_…`.
    for (name, role, kind) in [
        ("source", ComponentRole::Source, SOURCE),
        ("model", ComponentRole::ContinuousModel, MODEL),
        (
            "query",
            ComponentRole::ContinuousModel,
            "drasi.continuous-model/query",
        ),
        ("output", ComponentRole::Reaction, REACTION),
    ] {
        let node = inspected_component(&topology, &declared_id(&core, name)?);
        assert_eq!(node.desired.role, role);
        assert_eq!(node.kind.as_deref(), Some(kind));
        if name != "query" {
            assert!(!node.desired.descriptor.is_continuous_query(), "{name}");
        }
        assert!(node.plugin_identity().is_none());
    }

    let desired = core.graph_control()?.desired_snapshot();
    let query = GraphSelection::Exact(vec![declared_id(&core, "query")?]);
    let desired = desired.select(query)?.components.remove(0);
    let serialized = serde_json::to_value(&desired)?;
    assert_eq!(serialized["role"], "continuousModel");
    assert!(serialized["descriptor"].get("semantic_kind").is_none());
    assert_eq!(
        serialized["construction"]["Factory"]["role"],
        "continuousModel"
    );
    let restored: DesiredComponent = serde_json::from_value(serialized)?;
    assert_eq!(restored, desired);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn provider_nodes_keep_real_ownership_realization_and_dependencies() -> anyhow::Result<()> {
    let definition = "version: 1
sources: { source: { kind: test.source/scripted, config: { password: '${secret:secret-reference-marker}' } } }
continuousModels: { query: { kind: drasi.continuous-model/query, bootstrap: none, inputs: [source], stateStore: store, config: { query: 'MATCH (n:Item) RETURN n.name AS name' } } }
secretStores: { vault: { kind: drasi.secret-store/application } }
stateStores: { store: { kind: drasi.state-store/application } }
";
    let resources = host_resources().with_secret("vault", "secret-reference-marker", "a-password");
    let folder = tempfile::tempdir()?;
    let budget = RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?;
    let options = RocksIndexOptions::new(false, false, budget);
    let core = scripted_instance::builder(&Scripts::new(), definition)
        .with_plugins(&Plugins::new(Arc::new(resources)))
        .with_state_store(
            "store",
            Arc::new(RocksDbGraphStateStore::new(folder.path(), options)),
        )
        .build()
        .await?;
    core.start().await?;
    settle(&core).await?;
    comes_from(&core, "query", &plugin("service-plugin", "1")).await?;
    let inspector = core.graph_control()?.inspector();
    let topology = inspector.topology();
    assert_eq!(kind_count(&topology, GraphEntityKind::Component), 2);
    assert_eq!(kind_count(&topology, GraphEntityKind::Resource), 3);
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 1);
    let store = resource("state-store/store");
    let vault = resource("secret-store/vault");
    // The store that the program made, which the graph does not clean up.
    let given = resource("instance.index/73746f7265");
    for (id, purpose, ownership) in [
        (
            &store,
            ResourcePurpose::StateStore,
            ResourceOwnership::Graph,
        ),
        (
            &vault,
            ResourcePurpose::SecretStore,
            ResourceOwnership::Graph,
        ),
        (
            &given,
            ResourcePurpose::StateStore,
            ResourceOwnership::Borrowed,
        ),
    ] {
        let provider = inspected_resource(&topology, id);
        assert_eq!(provider.desired.purpose, purpose);
        assert_eq!(provider.desired.ownership, ownership);
        assert_eq!(
            provider.observed.as_ref().expect("observation").realization,
            ResourceRealization::Created
        );
    }
    let query = declared_id(&core, "query")?;
    let component_id = GraphEntityId::Component(query.clone());
    assert!(matches!(
        &inspected_component(&topology, &query).construction,
        ComponentEntityConstruction::Factory { implementation, configuration_version: 1 }
            if implementation.name.as_ref() == "drasi.continuous-model/query" && implementation.version.as_ref() == "1"
    ));
    let depends_on = |topology: &GraphTopology| -> BTreeSet<GraphEntityId> {
        let links = topology.dependencies(&component_id);
        links.map(|link| link.to.clone()).collect()
    };
    let expected = topology.dependencies(&component_id).count();
    let needs = depends_on(&topology);
    assert_eq!(needs.len(), expected, "each is one dependency");
    assert!(needs.contains(&GraphEntityId::Resource(store.clone())));
    assert!(needs.contains(&GraphEntityId::Plugin(plugin("service-plugin", "1"))));
    let mut inspection = inspector.snapshot().as_ref().clone();
    Arc::make_mut(&mut inspection.desired)
        .component_resources
        .insert(query.clone(), BTreeSet::from([store.clone()]));
    assert_eq!(
        inspection.topology().dependencies(&component_id).count(),
        expected,
        "the same declared and observed provider is one dependency"
    );
    for (user, used) in [(&query, &store), (&declared_id(&core, "source")?, &vault)] {
        assert!(topology.links.contains(&GraphEntityLink {
            from: GraphEntityId::Component(user.clone()),
            to: GraphEntityId::Resource(used.clone()),
            kind: GraphEntityLinkKind::UsesResource,
        }));
    }
    in_time("the shutdown", core.shutdown()).await.result?;
    let topology = inspector.topology();
    let observed = &inspected_resource(&topology, &store).observed;
    assert_eq!(
        observed.as_ref().expect("observation").realization,
        ResourceRealization::Released
    );
    Ok(())
}

#[tokio::test]
async fn plugin_versions_group_dependents_and_remove_the_last_derived_node() -> anyhow::Result<()> {
    let first_version = plugin("shared-plugin", "1");
    let other_version = plugin("shared-plugin", "2");
    let core = instance(&sources(&["first", "second", "other", "plain"])).await?;
    for (name, version) in
        [("first", &first_version), ("second", &first_version), ("other", &other_version)]
    {
        comes_from(&core, name, version).await?;
    }
    let plain = declared_id(&core, "plain")?;
    let inspector = core.graph_control()?.inspector();
    let topology = inspector.topology();
    assert_eq!(
        inspected_plugin(&topology, &first_version).dependent_component_count(),
        2
    );
    assert_eq!(
        inspected_plugin(&topology, &other_version).dependent_component_count(),
        1
    );
    let plugin_id = GraphEntityId::Plugin(first_version.clone());
    let family_id = GraphEntityId::PluginFamily(first_version.id.clone());
    assert_eq!(topology.dependents(&plugin_id).count(), 2);
    let family = inspected_family(&topology, "shared-plugin");
    assert_eq!(family.id.as_ref(), "shared-plugin");
    assert_eq!(
        family.versions,
        BTreeSet::from([first_version.clone(), other_version.clone()])
    );
    assert_eq!(
        family.dependent_components,
        ids(&core, &["first", "second", "other"])?
    );
    assert_eq!(family.version_count(), 2);
    assert_eq!(family.dependent_component_count(), 3);
    assert_eq!(kind_count(&topology, GraphEntityKind::PluginFamily), 1);
    assert_eq!(topology.dependents(&family_id).count(), 2);
    for version in [&first_version, &other_version] {
        let version_id = GraphEntityId::Plugin(version.clone());
        assert!(topology.links.contains(&GraphEntityLink {
            from: version_id.clone(),
            to: family_id.clone(),
            kind: GraphEntityLinkKind::VersionOfPlugin,
        }));
        assert_eq!(topology.dependencies(&version_id).count(), 1);
    }
    assert_eq!(
        topology
            .dependencies(&GraphEntityId::Component(plain.clone()))
            .count(),
        0
    );
    let mut source = Topology::new(inspector.clone());
    let mut elements = BTreeMap::new();
    apply(&mut elements, &source.changes());
    assert_eq!(label_count(&elements, "Plugin"), 2);
    assert_eq!(label_count(&elements, "PluginFamily"), 1);
    assert_eq!(label_count(&elements, "VERSION_OF"), 2);
    assert_eq!(label_count(&elements, "USES_PLUGIN"), 3);
    assert_eq!(
        elements[&family_id.key()].get_property("id"),
        &ElementValue::String(Arc::from("shared-plugin"))
    );
    assert_eq!(
        elements[&family_id.key()].get_property("versionCount"),
        &ElementValue::Integer(2)
    );
    assert_eq!(
        elements[&family_id.key()].get_property("dependentComponentCount"),
        &ElementValue::Integer(3)
    );
    for version in [&first_version, &other_version] {
        assert!(elements.values().any(|element| matches!(
            element, Element::Relation { in_node, out_node, .. }
                if has_label(element, "VERSION_OF")
                    && in_node.element_id.as_ref() == GraphEntityId::Plugin(version.clone()).key()
                    && out_node.element_id.as_ref() == family_id.key()
        )));
    }
    for (id, remaining) in [("first", 1), ("second", 0)] {
        core.remove_component(id).await?;
        settle(&core).await?;
        let topology = inspector.topology();
        assert_eq!(
            inspected_plugin(&topology, &other_version).dependent_component_count(),
            1
        );
        let changes = source.changes();
        apply(&mut elements, &changes);
        let family = inspected_family(&topology, "shared-plugin");
        let versions = if remaining == 0 { 1 } else { 2 };
        assert_eq!(family.version_count(), versions);
        assert_eq!(family.dependent_component_count(), remaining + 1);
        assert_eq!(topology.dependents(&family_id).count(), versions);
        assert_eq!(label_count(&elements, "PluginFamily"), 1);
        assert_eq!(label_count(&elements, "VERSION_OF"), versions);
        assert_eq!(
            elements[&family_id.key()].get_property("versionCount"),
            &ElementValue::Integer(versions as i64)
        );
        assert_eq!(
            elements[&family_id.key()].get_property("dependentComponentCount"),
            &ElementValue::Integer((remaining + 1) as i64)
        );
        assert!(changes.iter().any(|change| matches!(
            change, SourceChange::Update { element, .. } if element.reference().element_id.as_ref() == family_id.key()
        )));
        if remaining == 0 {
            assert!(!topology.nodes.contains_key(&plugin_id));
            assert_eq!(topology.dependents(&plugin_id).count(), 0);
            assert!(!elements.contains_key(&plugin_id.key()));
            assert!(changes.iter().any(|change| matches!(
                change, SourceChange::Delete { metadata } if metadata.reference.element_id.as_ref() == plugin_id.key()
            )));
        } else {
            assert_eq!(
                inspected_plugin(&topology, &first_version).dependent_component_count(),
                remaining
            );
            assert_eq!(
                elements[&plugin_id.key()].get_property("dependentComponentCount"),
                &ElementValue::Integer(1)
            );
        }
    }
    core.remove_component("other").await?;
    settle(&core).await?;
    let topology = inspector.topology();
    assert_eq!(kind_count(&topology, GraphEntityKind::Plugin), 0);
    assert_eq!(kind_count(&topology, GraphEntityKind::PluginFamily), 0);
    assert_eq!(topology.dependents(&family_id).count(), 0);
    let changes = source.changes();
    apply(&mut elements, &changes);
    assert_eq!(label_count(&elements, "Plugin"), 0);
    assert_eq!(label_count(&elements, "PluginFamily"), 0);
    assert_eq!(label_count(&elements, "VERSION_OF"), 0);
    assert!(changes.iter().any(|change| matches!(
        change, SourceChange::Delete { metadata } if metadata.reference.element_id.as_ref() == family_id.key()
    )));
    assert!(topology
        .nodes
        .contains_key(&GraphEntityId::Component(plain.clone())));
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn plugin_family_inventory_traverses_all_versions_without_aliasing_component_ids(
) -> anyhow::Result<()> {
    let first_version = plugin("postgres", "1.2.0");
    let second_version = plugin("postgres", "1.3.0");
    let unrelated = plugin("postgres-extra", "1.2.0");
    let core = instance(&sources(&[
        "left-one",
        "left-two",
        "right-one",
        "right-two",
    ]))
    .await?;
    for (name, version) in [
        ("left-one", &first_version),
        ("left-two", &second_version),
        ("right-one", &second_version),
        ("right-two", &unrelated),
    ] {
        comes_from(&core, name, version).await?;
    }
    let inventory = core.graph_control()?.inspector().topology();
    let entity = |name| declared_id(&core, name);
    let right_component = entity("right-one")?;
    assert_eq!(
        family_dependents(&inventory, "postgres"),
        BTreeSet::from([entity("left-one")?, entity("left-two")?, right_component.clone()])
    );
    assert_eq!(
        inspected_plugin(&inventory, &first_version)
            .dependent_components
            .len(),
        1
    );
    assert_eq!(
        inspected_plugin(&inventory, &second_version)
            .dependent_components
            .len(),
        2
    );
    assert_eq!(family_dependents(&inventory, "postgres-extra").len(), 1);
    assert!(family_dependents(&inventory, "unknown").is_empty());
    assert_eq!(inspected_family(&inventory, "postgres").version_count(), 2);
    let family_id = GraphEntityId::PluginFamily(Arc::from("postgres"));
    assert_eq!(inventory.dependents(&family_id).count(), 2);
    let removal = Request::merge(GraphDefinition::new());
    core.apply(removal.remove("left-one").remove("left-two"))
        .await?;
    settle(&core).await?;
    let current = core.graph_control()?.inspector().topology();
    assert_eq!(
        family_dependents(&current, "postgres"),
        BTreeSet::from([right_component])
    );
    assert!(!current
        .nodes
        .contains_key(&GraphEntityId::Plugin(first_version)));
    assert_eq!(
        family_dependents(&inventory, "postgres").len(),
        3,
        "previous view is immutable"
    );
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}

#[tokio::test]
async fn graph_as_data_exposes_provenance_but_not_configuration_secrets_or_failures(
) -> anyhow::Result<()> {
    let scripts = Scripts::new();
    let failure = Error::permanent("private-failure-marker");
    scripts
        .script("failed")
        .fail_next(Hook::Initialize, failure);
    let core = built_with_secret(
        &scripts,
        "version: 1
sources:
  failed: { kind: test.source/scripted, config: { setting: { configuration-field-marker: configuration-value-marker }, password: '${secret:secret-reference-marker}' } }
  plain: { kind: test.source/scripted }
secretStores: { vault: { kind: drasi.secret-store/application } }
",
    )
    .await?;
    settle(&core).await?;
    comes_from(&core, "failed", &plugin("declared-plugin", "5")).await?;
    let password = scripts
        .script("failed")
        .calls()
        .into_iter()
        .find_map(|call| {
            let With::Build { settings, .. } = call.with else {
                return None;
            };
            settings.password
        });
    assert_eq!(
        password.expect("a password").reveal(),
        "resolved-secret-marker"
    );
    let inspector = core.graph_control()?.inspector();
    let topology = inspector.topology();
    let failed = declared_id(&core, "failed")?;
    let component_id = GraphEntityId::Component(failed.clone());
    let observed = &inspected_component(&topology, &failed).observed;
    let failure = &observed.as_ref().expect("observation").failure;
    let cause = &failure.as_ref().expect("failure").cause;
    assert!(format!("{cause} {cause:?}").contains("private-failure-marker"));
    assert!(topology.links.contains(&GraphEntityLink {
        from: component_id.clone(),
        to: GraphEntityId::Resource(resource("secret-store/vault")),
        kind: GraphEntityLinkKind::UsesResource,
    }));
    let mut source = Topology::new(inspector);
    let mut elements = BTreeMap::new();
    apply(&mut elements, &source.changes());
    for marker in [
        "configuration-field-marker",
        "configuration-value-marker",
        "password",
        "secret-reference-marker",
        "resolved-secret-marker",
        "private-failure-marker",
    ] {
        assert!(!format!("{elements:?}").contains(marker), "leaked {marker}");
    }
    let node = &elements[&component_id.key()];
    let text = |value: &str| ElementValue::String(Arc::from(value));
    assert_eq!(node.get_property("construction"), &text("Factory"));
    assert_eq!(node.get_property("implementationVersion"), &text("1"));
    assert_eq!(
        node.get_property("configurationVersion"),
        &ElementValue::Integer(1)
    );
    assert_eq!(node.get_property("pluginVersion"), &text("5"));
    assert_eq!(node.get_property("failurePhase"), &text("Creation"));
    assert_eq!(label_count(&elements, "Plugin"), 1);
    in_time("the shutdown", core.shutdown()).await.result?;
    Ok(())
}
