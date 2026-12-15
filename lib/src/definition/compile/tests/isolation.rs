// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Isolated components (4.6): the generated bridge pairs, the shares each
//! instance runs, the export and the laws, moves between instances (a new
//! component each time) and the refusals, each at its place in the
//! document.

use std::path::Path;

use super::*;
use crate::definition::{export, normalize, ExportOptions};
use crate::management::isolation::{place_bridges, share};

const TEMPORARY: &str = "/drasi/tmp";

const ISOLATED: &str = r#"
version: 1
isolation:
  gpu: {description: GPU-bound work}
sources:
  orders: {kind: test.source/source}
continuousModels:
  heavy: {kind: test.continuous-model/passthrough, isolation: gpu, inputs: [orders]}
reactions:
  alerts: {kind: test.reaction/reaction, inputs: [heavy]}
"#;

/// A host that runs child instances and gives a temporary directory.
static ISOLATING: std::sync::LazyLock<crate::definition::HostFacts> =
    std::sync::LazyLock::new(|| {
        crate::definition::HostFacts::new()
            .with_temporary_directory(Path::new(TEMPORARY))
            .with_child_instances(true)
    });

fn context<'a>(
    factories: &'a FactoryRegistry,
    providers: &'a ProviderRegistry,
) -> CompileContext<'a> {
    CompileContext::new(factories, INSTANCE)
        .with_provider_registry(providers)
        .with_host_facts(&ISOLATING)
}

/// The problems of `text` compiled and matched (check point 1) on `host`.
fn matched_on(text: &str, host: &crate::definition::HostFacts) -> DefinitionError {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let context = CompileContext::new(&factories, INSTANCE)
        .with_provider_registry(&providers)
        .with_host_facts(host);
    match compile(&definition, &context) {
        Err(error) => error,
        Ok(desired) => crate::definition::check_configuration(
            &desired,
            &crate::definition::CheckContext::new(&factories, &providers, host),
        )
        .expect_err("the definition is refused"),
    }
}

fn compile_isolated(
    text: &str,
    current: Option<&DesiredInstance>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let (factories, providers) = (factories(), providers());
    let mut context = context(&factories, &providers);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context).map(|desired| desired.normalized().unwrap())
}

/// The bridge components generated for the input of `subscriber`: its source
/// and its reaction.
fn bridges<'d>(
    desired: &'d DesiredInstance,
    reader: &str,
) -> (&'d DesiredComponent, &'d DesiredComponent) {
    let reader = id(desired, reader);
    let generated: Vec<_> = desired
        .topology
        .components
        .iter()
        .filter(|component| {
            desired
                .configuration
                .origin(component.descriptor.id())
                .is_some_and(|origin| origin.component == reader)
        })
        .collect();
    assert_eq!(generated.len(), 2, "one bridge pair for the one input");
    let source = generated
        .iter()
        .find(|component| component.role == ComponentRole::Source)
        .unwrap();
    let reaction = generated
        .iter()
        .find(|component| component.role == ComponentRole::Reaction)
        .unwrap();
    (source, reaction)
}

fn setting(component: &DesiredComponent, key: &str) -> Value {
    match &component.construction {
        ComponentConstruction::Factory(specification) => specification.configuration[key]
            .literal()
            .unwrap_or_else(|| panic!("`{key}` is literal")),
        ComponentConstruction::External { .. } => panic!("a bridge has a factory"),
    }
}

fn names(desired: &DesiredInstance) -> BTreeSet<String> {
    desired
        .topology
        .components
        .iter()
        .map(|component| component.name.to_string())
        .collect()
}

#[test]
fn a_connection_across_an_isolation_boundary_reads_through_a_generated_bridge_pair() {
    let desired = compile_isolated(ISOLATED, None).unwrap();
    let (orders, heavy, alerts) = (
        id(&desired, "orders"),
        id(&desired, "heavy"),
        id(&desired, "alerts"),
    );
    assert_eq!(record(&desired, "heavy").isolation.as_deref(), Some("gpu"));
    assert_eq!(
        desired.isolation["gpu"].description.as_deref(),
        Some("GPU-bound work")
    );

    // Into the group: orders -> reaction (parent), source (gpu) -> heavy.
    let (source, reaction) = bridges(&desired, "heavy");
    let (source_id, reaction_id) = (source.descriptor.id(), reaction.descriptor.id());
    assert_eq!(desired.configuration.isolation(source_id), Some("gpu"));
    assert_eq!(desired.configuration.isolation(reaction_id), None);
    let edges: Vec<_> = desired
        .topology
        .relationships
        .iter()
        .map(|relationship| &relationship.definition)
        .collect();
    assert!(edges.contains(&&EdgeDefinition::new(
        endpoint(&orders, "out"),
        endpoint(reaction_id, "in")
    )));
    assert!(edges.contains(&&EdgeDefinition::new(
        endpoint(source_id, "out"),
        endpoint(&heavy, "in")
    )));
    assert!(!edges
        .iter()
        .any(|edge| edge.from.component == orders && edge.to.component == heavy));
    // The bridge reaction asks for the producer's current contents as the
    // subscriber asks for them, so starting state crosses the boundary.
    let policy = |from: &ComponentId, to: &ComponentId| {
        desired
            .topology
            .relationships
            .iter()
            .find(|relationship| {
                &relationship.definition.from.component == from
                    && &relationship.definition.to.component == to
            })
            .map(|relationship| relationship.policy.clone())
            .unwrap()
    };
    let (carried, read) = (policy(&orders, reaction_id), policy(source_id, &heavy));
    assert_eq!(carried.initial_state, read.initial_state);
    assert_eq!(carried.activation, read.activation);
    assert_ne!(read.initial_state, Some(false));
    // The subscriber's derived settings name the bridge it reads.
    assert_eq!(
        configuration(&desired, "heavy")["inputs"],
        literal(json!([{"component": source_id.to_string(), "port": "out"}]))
    );
    assert_eq!(setting(source, "stream"), json!(format!("{source_id}/out")));
    assert_eq!(
        setting(source, "peerStream"),
        json!(format!("{orders}/out"))
    );
    assert_eq!(setting(reaction, "profile"), json!("volatile"));
    assert_eq!(setting(source, "receiverInstance"), json!(INSTANCE));
    assert_eq!(setting(reaction, "senderInstance"), json!(INSTANCE));
    assert_eq!(
        setting(source, "namespace"),
        json!({"version": 1, "sourcePrefixes": [orders.to_string()]})
    );

    // Out of the group: a passthrough carries the namespaces of its inputs.
    let (back, _) = bridges(&desired, "alerts");
    assert_eq!(
        setting(back, "namespace"),
        json!({"version": 1, "sourcePrefixes": [orders.to_string()]})
    );
    assert_eq!(desired.configuration.isolation(back.descriptor.id()), None);

    // Each instance runs its share; a group's components are its own.
    let gpu = share(&desired, Some("gpu"));
    assert!(names(&gpu).contains("heavy") && names(&gpu).len() == 3);
    assert!(gpu
        .configuration
        .components
        .values()
        .all(|record| record.isolation.is_none()));
    assert!(gpu.isolation.is_empty());
    let local = share(&desired, None);
    assert!(!names(&local).contains("heavy") && names(&local).len() == 4);
    assert!(local
        .topology
        .relationships
        .iter()
        .all(|relationship| relationship.definition.to.component != heavy
            && relationship.definition.from.component != heavy));
    assert!(names(&local).contains("alerts"));
    assert_eq!(local.isolation, desired.isolation);
    let _ = alerts;

    // A run puts the bridge sockets in its own directory.
    let mut placed = share(&desired, Some("gpu"));
    place_bridges(&mut placed, &desired, &mut || {
        Ok(Path::new("/run/db").to_path_buf())
    })
    .unwrap();
    let (source, _) = bridges(&desired, "heavy");
    let placed_source = component(&placed, source.name.as_str());
    let transport = setting(placed_source, "transport");
    assert!(transport["dataPath"]
        .as_str()
        .unwrap()
        .starts_with("/run/db/"));
}

/// A rebuild crosses a boundary through the bridge pair (7.3): the parent's
/// plans of the components a child runs that a rebuild in another instance
/// causes go to that child, attached to their components' operations.
#[test]
fn a_rebuild_crosses_into_a_child_through_its_bridge_pair() {
    use crate::management::isolation::{bridge_partner, crossing_rebuilds, share_operations};
    use crate::management::{AcceptedComponentUpdate, ComponentUpdateDefinition};
    use drasi_contracts::configuration_change::{ConfigurationOperation, RecordKey};
    let desired = compile_isolated(ISOLATED, None).unwrap();
    let (source, reaction) = bridges(&desired, "heavy");
    let (back_source, back_reaction) = bridges(&desired, "alerts");
    let (source, reaction) = (source.descriptor.id(), reaction.descriptor.id());
    let (back_source, back_reaction) = (back_source.descriptor.id(), back_reaction.descriptor.id());
    assert_eq!(bridge_partner(&desired, reaction), Some(source.clone()));
    assert_eq!(
        bridge_partner(&desired, back_reaction),
        Some(back_source.clone())
    );
    assert_eq!(bridge_partner(&desired, source), None);
    assert_eq!(bridge_partner(&desired, &id(&desired, "heavy")), None);

    let rebuilt = |name: &ComponentId, data| {
        let component = desired
            .topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == name)
            .unwrap();
        let ComponentConstruction::Factory(specification) = &component.construction else {
            panic!("a factory component");
        };
        AcceptedComponentUpdate {
            component_id: name.clone(),
            operation_id: format!("rebuild-{name}"),
            plan: ComponentUpdatePlan {
                mode: ComponentUpdateMode::Recreate,
                data,
            },
            current: ComponentUpdateDefinition::Component(specification.clone()),
            proposed: ComponentUpdateDefinition::Component(specification.clone()),
        }
    };
    let heavy = id(&desired, "heavy");
    let pending = [
        rebuilt(reaction, ComponentUpdateData::Preserve),
        rebuilt(source, ComponentUpdateData::Preserve),
        rebuilt(&heavy, ComponentUpdateData::Rebootstrap),
        rebuilt(back_reaction, ComponentUpdateData::Preserve),
        rebuilt(back_source, ComponentUpdateData::Preserve),
    ];
    let rebuilds = crossing_rebuilds(&desired, &pending, "gpu");
    assert_eq!(
        rebuilds.keys().collect::<BTreeSet<_>>(),
        BTreeSet::from([source, &heavy, back_reaction])
    );
    assert_eq!(rebuilds[&heavy].operation_id, format!("rebuild-{heavy}"));
    // Without a rebuilt bridge source, the child plans its rebuilds itself.
    assert!(crossing_rebuilds(&desired, &pending[2..], "gpu").is_empty());

    // A running child gets each plan on an update of its component; a new
    // one builds its components from the share.
    let mut gpu = share(&desired, Some("gpu"));
    place_bridges(&mut gpu, &desired, &mut || Ok(TEMPORARY.into())).unwrap();
    let share = crate::management::isolation::IsolatedShare {
        group: "gpu".into(),
        revision: 1,
        instance_id: INSTANCE.into(),
        desired: gpu.clone(),
        directives: Vec::new(),
        rebuilds,
        parameters: Default::default(),
        temporary_directory: TEMPORARY.into(),
    };
    let operations = share_operations(&gpu, &share).unwrap();
    assert_eq!(operations.len(), 3);
    for operation in &operations {
        let ConfigurationOperation::Updated {
            before,
            after,
            plan: Some(plan),
        } = operation
        else {
            panic!("an update with a plan: {operation:?}");
        };
        assert_eq!(before, after);
        let RecordKey::Component(component) = before.key() else {
            panic!("a component record");
        };
        assert_eq!(plan, &share.rebuilds[&component]);
    }
    let empty = DesiredInstance::default();
    assert!(share_operations(&empty, &share)
        .unwrap()
        .iter()
        .all(|operation| matches!(operation, ConfigurationOperation::Added { .. })));
}

#[test]
fn an_export_writes_isolation_never_the_bridges_and_the_laws_hold() {
    let (factories, providers) = (factories(), providers());
    let context = context(&factories, &providers);
    let definition = GraphDefinition::from_yaml(ISOLATED).unwrap();
    let stored = compile_isolated(ISOLATED, None).unwrap();
    let exported = export(&stored, &context, ExportOptions::default()).unwrap();
    // Law 1.
    assert_eq!(exported, normalize(&definition, &context).unwrap());
    assert_eq!(
        exported.continuous_models["heavy"].isolation.as_deref(),
        Some("gpu")
    );
    assert_eq!(
        serde_json::to_value(&exported.continuous_models["heavy"].inputs).unwrap(),
        json!(["orders"])
    );
    assert_eq!(
        exported
            .components()
            .map(|(_, name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["orders", "heavy", "alerts"]
    );
    // Law 2.
    let second = compile(&exported, &context).unwrap().normalized().unwrap();
    assert_eq!(
        export(&second, &context, ExportOptions::default()).unwrap(),
        exported
    );
    // Laws 3 and 4.
    let again = compile(&exported, &context.with_current(&stored))
        .unwrap()
        .normalized()
        .unwrap();
    assert_eq!(again, stored);
    assert!(crate::management::diff(&stored, &again).unwrap().is_empty());
}

/// Moving a component to another instance deletes it and creates a new
/// one: a removal and an addition with a new ID, as for a kind change
/// without `id` (4.6, 7.2).
#[test]
fn a_component_that_moves_into_out_of_or_between_groups_is_a_new_component() {
    use drasi_contracts::configuration_change::{ChangeRecord, ConfigurationOperation};
    let isolated = compile_isolated(ISOLATED, None).unwrap();
    let heavy = id(&isolated, "heavy");
    let replaced = |before: &DesiredInstance, after: &DesiredInstance| {
        let new = id(after, "heavy");
        let old = id(before, "heavy");
        assert_ne!(new, old);
        let operations = crate::management::diff(before, after).unwrap();
        assert!(operations.iter().any(|operation| matches!(
            operation,
            ConfigurationOperation::Deleted { before: ChangeRecord::Component(record) }
                if record.id == old
        )));
        assert!(operations.iter().any(|operation| matches!(
            operation,
            ConfigurationOperation::Added { record: ChangeRecord::Component(record) }
                if record.id == new
        )));
        new
    };

    // Out of the group: the bridges go with the old component.
    let local =
        compile_isolated(&ISOLATED.replace(", isolation: gpu", ""), Some(&isolated)).unwrap();
    let new = replaced(&isolated, &local);
    assert!(local.configuration.isolation(&new).is_none());
    assert_eq!(local.topology.components.len(), 3);

    // Into the group again, and between groups.
    let back = compile_isolated(ISOLATED, Some(&local)).unwrap();
    assert_eq!(
        back.configuration.isolation(&replaced(&local, &back)),
        Some("gpu")
    );
    let moved = compile_isolated(
        &ISOLATED.replace("isolation: gpu,", "isolation: cpu,"),
        Some(&isolated),
    )
    .unwrap();
    let new = replaced(&isolated, &moved);
    assert_eq!(moved.configuration.isolation(&new), Some("cpu"));
    assert!(share(&moved, Some("gpu")).topology.components.is_empty());

    // With `id`, the component cannot move.
    let error = compile_isolated(
        &ISOLATED.replace("isolation: gpu,", &format!("id: {heavy}, isolation: cpu,")),
        Some(&isolated),
    )
    .unwrap_err();
    assert!(
        refused_at(&error, "continuousModels.heavy.isolation").contains("remove `id` to move it")
    );
}

#[test]
fn what_cannot_cross_an_isolation_boundary_is_refused_at_its_field() {
    let refused = |text: &str, location: &str| {
        let error = compile_isolated(text, None).expect_err("the definition is refused");
        refused_at(&error, location)
    };
    // A host that cannot run child instances (M1.n).
    let error = matched_on(
        ISOLATED,
        &crate::definition::HostFacts::new().with_temporary_directory(Path::new(TEMPORARY)),
    );
    let message = refused_at(&error, "continuousModels.heavy.isolation");
    assert!(
        message.contains("does not run child instances"),
        "{message}"
    );
    assert!(message.contains("[M1.n]"), "{message}");
    // No temporary directory for the bridges (M1.m).
    let error = matched_on(
        ISOLATED,
        &crate::definition::HostFacts::new().with_child_instances(true),
    );
    let message = refused_at(&error, "continuousModels.heavy.isolation");
    assert!(message.contains("temporary directory"), "{message}");
    assert!(message.contains("[M1.m]"), "{message}");
    assert!(refused(
        &ISOLATED.replace("isolation: gpu,", "isolation: a/b,"),
        "continuousModels.heavy.isolation"
    )
    .contains("isolation group's name"));
    assert!(refused(
        &ISOLATED.replace("gpu: {description", "g/pu: {description"),
        "isolation.g/pu"
    )
    .contains("isolation group's name"));
    let qos = ISOLATED
        .replace(
            "inputs: [orders]}",
            "inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 8}}]}",
        )
        .replace(
            "sources:",
            "stateStores:\n  main: {kind: test.state-store/indexes, config: {path: /data}}\nsources:",
        );
    assert!(refused(&qos, "continuousModels.heavy.inputs[0].pipe.kind").contains("volatile bridge"));
    let control = ISOLATED.replace(
        "inputs: [orders]}",
        "inputs: [orders], controlInputs: [orders]}",
    );
    assert!(refused(&control, "continuousModels.heavy.controlInputs[0]")
        .contains("does not cross an isolation boundary"));
    let application = r#"
version: 1
reactions:
  saved: {kind: drasi.reaction/application, isolation: gpu}
"#;
    let definition = GraphDefinition::from_yaml(application).unwrap();
    let (factories, providers) = (factories(), providers());
    let host = ISOLATING.clone().with_application_components(["saved"]);
    let error = compile(
        &definition,
        &context(&factories, &providers).with_host_facts(&host),
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.saved.isolation").contains("application component"));
}

/// A host's own component that reads an isolated component runs in the
/// instance itself, through a generated bridge (4.7); neither it nor its
/// bridge is part of the author's export.
#[test]
fn a_hosts_component_reading_an_isolated_one_runs_in_the_instance_through_a_bridge() {
    let authored = compile_isolated(
        "version: 1\nsources:\n  orders: {kind: test.source/source, isolation: gpu}\n",
        None,
    )
    .unwrap();
    let view = GraphDefinition::from_yaml(
        "version: 1\nreactions:\n  drasi-server.view: {kind: test.reaction/reaction, inputs: [orders]}\n",
    )
    .unwrap();
    let (factories, providers) = (factories(), providers());
    let owners = BTreeSet::from(["drasi-server".to_owned()]);
    let context = context(&factories, &providers)
        .with_current(&authored)
        .with_host_owners(&owners)
        .with_owner("drasi-server");
    let mut ids = ComponentIds::for_request(false, None);
    let compiled = crate::definition::compile_merge(&view, &context, &mut ids).unwrap();
    let desired = crate::management::apply::overlay(&authored, compiled)
        .normalized()
        .unwrap();
    let view_id = id(&desired, "drasi-server.view");
    assert_eq!(desired.configuration.owner(&view_id), Some("drasi-server"));
    assert_eq!(desired.configuration.isolation(&view_id), None);
    let (source, reaction) = bridges(&desired, "drasi-server.view");
    assert_eq!(
        desired.configuration.isolation(source.descriptor.id()),
        None
    );
    assert_eq!(
        desired.configuration.isolation(reaction.descriptor.id()),
        Some("gpu")
    );

    let context =
        super::super::CompileContext::new(&factories, INSTANCE).with_provider_registry(&providers);
    let export = export(&desired, &context, ExportOptions::default()).unwrap();
    assert!(export
        .components()
        .all(|(_, name, _)| name != "drasi-server.view"));
    assert_eq!(
        export,
        crate::definition::export(&authored, &context, ExportOptions::default()).unwrap(),
        "the author's export is as it was"
    );
    let owned = crate::definition::export_owned(&desired, &context, "drasi-server");
    let entry = &owned.reactions["drasi-server.view"];
    assert_eq!(
        entry.inputs,
        [crate::definition::InputEntry::Name("orders".into())]
    );
    assert_eq!(entry.id.as_ref(), Some(&view_id));
}

#[test]
fn an_authored_name_with_a_reserved_prefix_is_refused_at_the_name() {
    let definition = GraphDefinition::from_yaml(
        "version: 1\nsources:\n  drasi-server.orders: {kind: test.source/source}\n",
    )
    .unwrap();
    let (factories, providers) = (factories(), providers());
    let owners = BTreeSet::from(["drasi-server".to_owned()]);
    let context = context(&factories, &providers).with_host_owners(&owners);
    let error = compile(&definition, &context).unwrap_err();
    assert!(refused_at(&error, "sources.drasi-server.orders").contains("reserved"));
}
