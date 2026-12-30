// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use serde_json::json;

use super::*;

fn id(text: &str) -> ComponentId {
    ComponentId::try_new(text).unwrap()
}

fn port(name: &str) -> PortId {
    PortId::try_new(name).unwrap()
}

const ORDERS: &str = "00000000-0000-4000-8000-000000000001";
const LATE: &str = "00000000-0000-4000-8000-000000000002";

fn component(name: &str, auto_start: bool) -> ChangeRecord {
    ChangeRecord::Component(ComponentRecord {
        id: id(LATE),
        name: name.into(),
        role: ComponentRole::ContinuousModel,
        kind: Some("drasi.continuous-model/query".into()),
        version: Some("1".into()),
        plugin: None,
        configuration_version: Some(1),
        config: BTreeMap::from([(
            "query".to_owned(),
            ConfigurationValue::Literal(json!("MATCH (o) RETURN o")),
        )]),
        dependencies: BTreeMap::new(),
        binding: None,
        description: None,
        descriptor: ComponentDescriptor::try_new(id(LATE), Vec::new()).unwrap(),
        completion: None,
        streams: BTreeMap::new(),
        auto_start,
        input_merge: InputMerge::Arrival,
        recovery: Vec::new(),
        wait_for_subscribers: false,
        subscriptions: Vec::new(),
        resources: BTreeSet::new(),
        host_plugin: None,
        bindings: ComponentBindings {
            state_store: Some("main".into()),
            identity: Some(IdentityBinding::None),
            ..ComponentBindings::default()
        },
        origin: None,
        isolation: None,
        owner: None,
        input_order: Vec::new(),
        references: Vec::new(),
        authored_ids: BTreeSet::from([id(LATE)]),
        authored_initial_state: BTreeSet::from([ConnectionKey {
            subscriber: id(LATE),
            input_port: port("in"),
            producer: id(ORDERS),
            output_port: port("out"),
        }]),
        authored_fields: BTreeSet::from([
            AuthoredField::AutoStart,
            AuthoredField::Stream { port: port("out") },
        ]),
        fingerprints: Some(crate::Fingerprints::of(
            1,
            &serde_json::json!({"query": "late"}),
            &serde_json::json!({"query": "late", "pool": 2}),
        )),
        awaiting: Awaiting {
            inputs: vec![AwaitedInput {
                position: 1,
                entry: crate::definition::InputEntry::Name("returns".into()),
                producer: None,
            }],
            bootstrap: None,
            scope: BTreeSet::from([crate::definition::ResourceRole::SecretStore]),
        },
    })
}

fn connection() -> ChangeRecord {
    ChangeRecord::Connection(ConnectionRecord {
        subscriber: id(LATE),
        input_port: port("in"),
        producer: id(ORDERS),
        output_port: port("out"),
        pipe: json!({"Bounded": {"capacity": 64}}),
        policy: json!({}),
        unbound: false,
        references: vec![ReferenceSite {
            component: Some(id(LATE)),
            field: "inputs[0].pipe.capacity".into(),
            expression: "${param:CAPACITY}".into(),
            address: json!({"Connection": {}}),
        }],
        authored: BTreeSet::from([
            InputField::PipeKind,
            InputField::Setting(ConnectionSetting::Activation),
        ]),
    })
}

fn example() -> ConfigurationChange {
    ConfigurationChange {
        revision: 4,
        from_revision: 3,
        request_id: "request-1".into(),
        owner: None,
        operations: vec![
            ConfigurationOperation::Updated {
                before: ChangeRecord::Graph(GraphRecord {
                    graph_id: "instance".into(),
                    ..GraphRecord::default()
                }),
                after: ChangeRecord::Graph(GraphRecord {
                    graph_id: "instance".into(),
                    pipe_requirements: BTreeSet::from([PipeCapability::Backpressure]),
                    ..GraphRecord::default()
                }),
                plan: None,
            },
            ConfigurationOperation::Added {
                record: ChangeRecord::Resource(ResourceRecord {
                    id: ResourceId::try_new("state-store/main").unwrap(),
                    specification: Some(ResourceSpecificationRecord {
                        purpose: "StateStore".into(),
                        ownership: "Graph".into(),
                        binding: "main".into(),
                    }),
                    entry: None,
                    dependencies: BTreeMap::new(),
                    origin: Some(ResourceOrigin::Provider {
                        role: ResourceRole::StateStore,
                        name: "main".into(),
                    }),
                    declaration: None,
                    references: Vec::new(),
                }),
            },
            ConfigurationOperation::Updated {
                before: component("late", true),
                after: component("late", false),
                plan: Some(AcceptedPlan::new(
                    "update-1",
                    ComponentUpdatePlan {
                        mode: ComponentUpdateMode::Restart,
                        data: ComponentUpdateData::Preserve,
                    },
                )),
            },
            ConfigurationOperation::Deleted {
                before: connection(),
            },
        ],
        directives: vec![
            ChangeDirective::Replace(vec![id(LATE)]),
            ChangeDirective::Retire,
        ],
        erased_unread: vec![ConnectionKey {
            subscriber: id(LATE),
            input_port: PortId::try_new("in").unwrap(),
            producer: id(ORDERS),
            output_port: PortId::try_new("out").unwrap(),
        }],
    }
}

#[test]
fn a_change_round_trips_in_its_published_form() {
    let change = example();
    let wire = serde_json::to_value(&change).unwrap();
    assert_eq!(wire["fromRevision"], json!(3));
    assert_eq!(wire["requestId"], json!("request-1"));
    let operations = wire["operations"].as_array().unwrap();
    assert_eq!(operations[0]["op"], json!("updated"));
    assert_eq!(operations[0]["before"]["record"], json!("graph"));
    assert_eq!(
        operations[0]["after"]["pipeRequirements"],
        json!(["Backpressure"])
    );
    assert_eq!(operations[1]["op"], json!("added"));
    assert_eq!(operations[1]["record"]["record"], json!("resource"));
    assert_eq!(
        operations[1]["record"]["origin"],
        json!({"provider": {"role": "stateStore", "name": "main"}})
    );
    let after = &operations[2]["after"];
    assert_eq!(after["record"], json!("component"));
    assert_eq!(after["kind"], json!("drasi.continuous-model/query"));
    assert_eq!(after["autoStart"], json!(false));
    assert_eq!(after["inputMerge"], json!("arrival"));
    assert_eq!(
        after["bindings"],
        json!({"stateStore": "main", "identity": "none"})
    );
    assert_eq!(
        operations[2]["plan"],
        json!({"operationId": "update-1", "mode": "restart", "data": "preserve"})
    );
    assert_eq!(operations[3]["op"], json!("deleted"));
    assert_eq!(operations[3]["before"]["inputPort"], json!("in"));
    assert_eq!(
        operations[3]["before"]["references"][0]["component"],
        json!(LATE)
    );
    assert_eq!(
        wire["directives"],
        json!([
            {"replace": [LATE]},
            "retire"
        ])
    );
    let read: ConfigurationChange = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(read, change);
    assert_eq!(serde_json::to_value(&read).unwrap(), wire);

    let mut extra = wire;
    extra["operations"][2]["after"]["enabled"] = json!(true);
    assert!(serde_json::from_value::<ConfigurationChange>(extra).is_err());
}

#[test]
fn the_inverse_swaps_images_and_drops_the_plan() {
    let change = example();
    let inverse: Vec<_> = change
        .operations
        .iter()
        .map(ConfigurationOperation::inverse)
        .collect();
    assert_eq!(
        inverse.iter().map(|op| op.key()).collect::<Vec<_>>(),
        change
            .operations
            .iter()
            .map(|op| op.key())
            .collect::<Vec<_>>()
    );
    assert!(matches!(
        &inverse[1],
        ConfigurationOperation::Deleted { .. }
    ));
    assert!(matches!(&inverse[3], ConfigurationOperation::Added { .. }));
    let ConfigurationOperation::Updated {
        before,
        after,
        plan,
    } = &inverse[2]
    else {
        panic!("an update");
    };
    assert_eq!(before, &component("late", false));
    assert_eq!(after, &component("late", true));
    assert_eq!(plan, &None);
    let twice: Vec<_> = inverse
        .iter()
        .map(ConfigurationOperation::inverse)
        .collect();
    let mut planless = change.operations.clone();
    if let ConfigurationOperation::Updated { plan, .. } = &mut planless[2] {
        *plan = None;
    }
    assert_eq!(twice, planless);
}

#[test]
fn only_a_component_update_takes_a_plan() {
    let plan = AcceptedPlan::new(
        "update-2",
        ComponentUpdatePlan {
            mode: ComponentUpdateMode::Recreate,
            data: ComponentUpdateData::Rebootstrap,
        },
    );
    let mut operations = example().operations;
    assert!(!operations[0].set_plan(plan.clone()));
    assert!(!operations[1].set_plan(plan.clone()));
    assert!(operations[2].set_plan(plan.clone()));
    assert!(!operations[3].set_plan(plan.clone()));
    assert!(matches!(
        &operations[2],
        ConfigurationOperation::Updated { plan: Some(set), .. } if *set == plan && set.plan().mode == ComponentUpdateMode::Recreate
    ));
}

#[test]
fn keys_order_instance_graph_resources_components_connections() {
    let resource = |name: &str| RecordKey::Resource(ResourceId::try_new(name).unwrap());
    let connection = |subscriber: &str, input: &str, producer: &str| {
        RecordKey::Connection(ConnectionKey {
            subscriber: id(subscriber),
            input_port: port(input),
            producer: id(producer),
            output_port: port("out"),
        })
    };
    let mut keys = vec![
        connection(ORDERS, "in", LATE),
        connection(LATE, "in", ORDERS),
        connection(LATE, "bootstrap", ORDERS),
        RecordKey::Component(id(LATE)),
        resource("state-store/main"),
        RecordKey::Graph,
        RecordKey::Component(id(ORDERS)),
        resource("processing/x"),
        RecordKey::Instance,
    ];
    keys.sort();
    assert_eq!(
        keys,
        [
            RecordKey::Instance,
            RecordKey::Graph,
            resource("processing/x"),
            resource("state-store/main"),
            RecordKey::Component(id(ORDERS)),
            RecordKey::Component(id(LATE)),
            connection(ORDERS, "in", LATE),
            connection(LATE, "bootstrap", ORDERS),
            connection(LATE, "in", ORDERS),
        ]
    );
    assert_eq!(
        connection(LATE, "in", ORDERS).to_string(),
        format!("connection {ORDERS}:out -> {LATE}:in")
    );
}

#[test]
fn request_directives_name_components() {
    let directives = vec![Directive::Restart(vec!["late".into()]), Directive::Retire];
    let wire = serde_json::to_value(&directives).unwrap();
    assert_eq!(
        wire,
        json!([
            {"restart": ["late"]},
            "retire"
        ])
    );
    assert_eq!(
        serde_json::from_value::<Vec<Directive>>(wire).unwrap(),
        directives
    );
}

/// The committed schema is the one the types generate. Regenerate it with
/// `DRASI_UPDATE_SCHEMAS=1`.
#[cfg(feature = "schema")]
#[test]
fn the_committed_configuration_change_schema_matches_the_types() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("schemas")
        .join("configuration-change.schema.json");
    let generated = serde_json::to_string_pretty(&configuration_change_schema()).unwrap() + "\n";
    if std::env::var_os("DRASI_UPDATE_SCHEMAS").is_some() {
        std::fs::write(&path, &generated).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is out of date; regenerate it with DRASI_UPDATE_SCHEMAS=1",
        path.display()
    );
}

#[cfg(feature = "schema")]
#[test]
fn a_change_validates_against_the_generated_schema() {
    let schema = jsonschema::JSONSchema::options()
        .compile(&configuration_change_schema())
        .unwrap();
    let wire = serde_json::to_value(example()).unwrap();
    let errors: Vec<String> = match schema.validate(&wire) {
        Ok(()) => Vec::new(),
        Err(errors) => errors.map(|error| error.to_string()).collect(),
    };
    assert!(errors.is_empty(), "{errors:#?}");
    let mut wrong: serde_json::Value = wire.clone();
    wrong["operations"][0]["op"] = json!("renamed");
    assert!(!schema.is_valid(&wrong));
    let mut wrong = wire;
    wrong["operations"][2]["after"]["autoStart"] = json!("yes");
    assert!(!schema.is_valid(&wrong));
}

fn published(operation: &crate::ChangeOperation) -> (&'static str, Element) {
    match operation {
        crate::ChangeOperation::Added { after, .. } => (
            "added",
            Element::try_from(crate::GraphChangeCodec::decode_element(after).unwrap()).unwrap(),
        ),
        crate::ChangeOperation::Updated { before, after, .. } => {
            assert!(before.is_some(), "an update carries its before image");
            (
                "updated",
                Element::try_from(crate::GraphChangeCodec::decode_element(after).unwrap()).unwrap(),
            )
        }
        crate::ChangeOperation::Deleted { before, .. } => (
            "deleted",
            Element::try_from(
                crate::GraphChangeCodec::decode_element(before.as_ref().unwrap()).unwrap(),
            )
            .unwrap(),
        ),
    }
}

fn properties(element: &Element) -> serde_json::Map<String, serde_json::Value> {
    element.properties().into()
}

use drasi_core_types::models::Element;

#[test]
fn a_change_is_published_as_one_change_set_of_its_records() {
    let source = id("00000000-0000-4000-8000-0000000000ff");
    let publication = publication::Publication {
        instance_id: "instance-a",
        graph_id: "instance",
        source: &source,
    };
    let stream = crate::StreamId::try_new("changes/out").unwrap();
    let mut change = example();
    let mut added = component("orders", true);
    if let ChangeRecord::Component(record) = &mut added {
        record.id = id(ORDERS);
        record.dependencies = BTreeMap::from([(
            "state".to_owned(),
            vec![ResourceId::try_new("state-store/main").unwrap()],
        )]);
    }
    change
        .operations
        .insert(2, ConfigurationOperation::Added { record: added });
    let changes = change.to_change_set(&publication, &stream).unwrap();
    assert_eq!(changes.id().value().as_ref(), 4u64.to_be_bytes());
    let keys: Vec<_> = changes
        .operations()
        .iter()
        .map(|operation| {
            let (op, element) = published(operation);
            let metadata = element.metadata().clone();
            assert_eq!(metadata.reference.namespace.as_ref(), source.as_str());
            (
                op,
                metadata.labels[0].to_string(),
                metadata.reference.element_id.to_string(),
            )
        })
        .collect();
    let hex = |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02x}")).collect() };
    assert_eq!(
        keys,
        vec![
            ("added", "ConfigurationChange".into(), "change:4".into()),
            (
                "updated",
                "Graph".into(),
                format!("graph:{}", hex("instance"))
            ),
            (
                "added",
                "BundleResource".into(),
                format!("resource:{}", hex("state-store/main"))
            ),
            ("added", "Component".into(), ORDERS.into()),
            (
                "added",
                "HAS_COMPONENT".into(),
                format!("has-component:{ORDERS}")
            ),
            (
                "added",
                "USES_RESOURCE".into(),
                format!("uses-resource:{ORDERS}:{}", hex("state-store/main"))
            ),
            // Only the node of an updated component changes.
            ("updated", "Component".into(), LATE.into()),
            (
                "deleted",
                "FLOWS_TO".into(),
                format!("flows-to:{ORDERS}:{}:{LATE}:{}", hex("out"), hex("in"))
            ),
        ]
    );

    let change_node = properties(&published(&changes.operations()[0]).1);
    assert_eq!(change_node["revision"], json!(4));
    assert_eq!(change_node["fromRevision"], json!(3));
    assert_eq!(change_node["requestId"], json!("request-1"));
    assert_eq!(change_node["directives"][0], json!({"replace": [LATE]}));
    assert_eq!(
        change_node["plans"][LATE],
        json!({"operationId": "update-1", "mode": "restart", "data": "preserve"})
    );
    let resource = properties(&published(&changes.operations()[2]).1);
    assert_eq!(resource["purpose"], json!("StateStore"));
    assert_eq!(resource["binding"], json!("main"));
    let Element::Relation {
        in_node, out_node, ..
    } = published(&changes.operations()[4]).1
    else {
        panic!("HAS_COMPONENT is a relation");
    };
    assert_eq!(
        in_node.element_id.as_ref(),
        format!("graph:{}", hex("instance"))
    );
    assert_eq!(out_node.element_id.as_ref(), ORDERS);
    let Element::Relation {
        in_node,
        out_node,
        properties: flow,
        ..
    } = published(&changes.operations()[7]).1
    else {
        panic!("FLOWS_TO is a relation");
    };
    assert_eq!(in_node.element_id.as_ref(), ORDERS);
    assert_eq!(out_node.element_id.as_ref(), LATE);
    let flow: serde_json::Map<_, _> = (&flow).into();
    assert_eq!(flow["outputPort"], json!("out"));
    assert_eq!(flow["pipe"], json!({"Bounded": {"capacity": 64}}));
}

/// A host's change of its own components (4.7) is published with its
/// owner, on the change and on each of its components.
#[test]
fn a_hosts_change_is_published_with_its_owner() {
    let source = id("00000000-0000-4000-8000-0000000000ff");
    let publication = publication::Publication {
        instance_id: "instance-a",
        graph_id: "instance",
        source: &source,
    };
    let stream = crate::StreamId::try_new("changes/out").unwrap();
    let mut view = component("drasi-server.view", true);
    if let ChangeRecord::Component(record) = &mut view {
        record.owner = Some("drasi-server".into());
    }
    let change = ConfigurationChange {
        owner: Some("drasi-server".into()),
        operations: vec![ConfigurationOperation::Added { record: view }],
        directives: Vec::new(),
        ..example()
    };
    let changes = change.to_change_set(&publication, &stream).unwrap();
    let change_node = properties(&published(&changes.operations()[0]).1);
    assert_eq!(change_node["owner"], json!("drasi-server"));
    let component = properties(&published(&changes.operations()[1]).1);
    assert_eq!(component["owner"], json!("drasi-server"));
    let authored = example().to_change_set(&publication, &stream).unwrap();
    assert!(!properties(&published(&authored.operations()[0]).1).contains_key("owner"));
}

/// The node of a component holds its whole record: the record read back
/// from the node's properties is the record published.
#[test]
fn a_component_node_loses_nothing_of_its_record() {
    let source = id("00000000-0000-4000-8000-0000000000ff");
    let publication = publication::Publication {
        instance_id: "instance-a",
        graph_id: "instance",
        source: &source,
    };
    let record = component("late", false);
    let ChangeRecord::Component(expected) = &record else {
        unreachable!()
    };
    let elements = publication::configuration_elements([&record], &publication).unwrap();
    let mut node = properties(&elements[0]);
    assert_eq!(node["role"], json!("continuousModel"));
    assert_eq!(node["stateStore"], json!("main"));
    assert_eq!(node["identity"], json!("none"));
    assert_eq!(
        node["config"]["query"],
        json!({"Literal": "MATCH (o) RETURN o"})
    );
    let mut bindings = serde_json::Map::new();
    for name in ["stateStore", "identity"] {
        bindings.insert(name.into(), node.remove(name).unwrap());
    }
    node.insert("bindings".into(), bindings.into());
    let read: ComponentRecord = serde_json::from_value(node.into()).unwrap();
    assert_eq!(&read, expected);
}
