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
        beginning: None,
        input_order: Vec::new(),
        references: Vec::new(),
        authored_ids: BTreeSet::from([id(LATE)]),
        authored_fields: BTreeSet::from([AuthoredField::AutoStart, AuthoredField::Bootstrap]),
        awaiting: Awaiting {
            inputs: vec![AwaitedInput {
                position: 1,
                entry: crate::definition::InputEntry::Name("returns".into()),
                producer: None,
            }],
            bootstrap: None,
        },
    })
}

fn connection() -> ChangeRecord {
    ChangeRecord::Connection(ConnectionRecord {
        subscriber: id(LATE),
        input_port: port("in"),
        producer: id(ORDERS),
        output_port: port("out"),
        policy: json!({"initial_state": true}),
        unbound: false,
        references: vec![ReferenceSite {
            component: Some(id(LATE)),
            field: "config.query".into(),
            expression: "${param:QUERY}".into(),
            address: json!({"Configuration": {}}),
        }],
        authored: BTreeSet::from([InputField::ToPort]),
    })
}

fn example() -> ConfigurationChange {
    ConfigurationChange {
        revision: 4,
        from_revision: 3,
        request_id: "request-1".into(),
        owner: None,
        mode: ChangeMode::BestEffort,
        reverses: None,
        reason: None,
        operations: vec![
            ConfigurationOperation::Updated {
                before: ChangeRecord::Graph(GraphRecord {
                    graph_id: "instance".into(),
                    ..GraphRecord::default()
                }),
                after: ChangeRecord::Graph(GraphRecord {
                    graph_id: "instance".into(),
                    graph: Some(crate::definition::Graph::logged("main").into()),
                    isolation: BTreeMap::from([(
                        "edge".to_owned(),
                        crate::definition::IsolationGroup::default(),
                    )]),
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
                plan: Some(AcceptedPlan::new("update-1", Loss::Object)),
            },
            ConfigurationOperation::Deleted {
                before: connection(),
            },
        ],
        directives: vec![
            ChangeDirective::Replace(vec![id(LATE)]),
            ChangeDirective::BeginAgain(vec![id(LATE)]),
            ChangeDirective::Restart(vec![id(ORDERS)]),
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
    assert_eq!(operations[0]["after"]["isolation"], json!({"edge": {}}));
    assert_eq!(
        operations[0]["after"]["graph"],
        json!({"kind": "logged", "stateStore": "main"})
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
    assert_eq!(
        after["bindings"],
        json!({"stateStore": "main", "identity": "none"})
    );
    assert_eq!(
        operations[2]["plan"],
        json!({"operationId": "update-1", "loses": "object"})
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
            {"beginAgain": [LATE]},
            {"restart": [ORDERS]}
        ])
    );
    let read: ConfigurationChange = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(read, change);
    assert_eq!(serde_json::to_value(&read).unwrap(), wire);

    let mut extra = wire;
    extra["operations"][2]["after"]["enabled"] = json!(true);
    assert!(serde_json::from_value::<ConfigurationChange>(extra).is_err());
}

/// Every reason with its stored form and its text.
fn reasons() -> [(PutBackReason, serde_json::Value, &'static str); 5] {
    let failed = PutBackReason::Failed {
        component: "email".into(),
        cause: "no route to the server".into(),
    };
    [
        (
            failed,
            json!({"failed": {"component": "email", "cause": "no route to the server"}}),
            "component `email` failed: no route to the server",
        ),
        (
            PutBackReason::TimeLimit,
            json!("timeLimit"),
            "the time limit of the change passed",
        ),
        (
            PutBackReason::Withdrawn,
            json!("withdrawn"),
            "the change was withdrawn",
        ),
        (
            PutBackReason::NewInstance,
            json!("newInstance"),
            "a new instance found the change unfinished",
        ),
        (
            PutBackReason::StoreFailed {
                cause: "the disk is full".into(),
            },
            json!({"storeFailed": {"cause": "the disk is full"}}),
            "the store of the graph failed: the disk is full",
        ),
    ]
}

#[test]
fn an_entry_keeps_its_mode_and_what_it_reverses() {
    let wire = serde_json::to_value(example()).unwrap();
    assert_eq!(wire["mode"], json!("bestEffort"));
    assert!(wire.get("reverses").is_none() && wire.get("reason").is_none());
    let mut without = wire;
    without.as_object_mut().unwrap().remove("mode");
    assert!(serde_json::from_value::<ConfigurationChange>(without).is_err());

    let whole = ConfigurationChange {
        mode: ChangeMode::AllOrNothing,
        ..example()
    };
    let wire = serde_json::to_value(&whole).unwrap();
    assert_eq!(wire["mode"], json!("allOrNothing"));
    assert_eq!(
        serde_json::from_value::<ConfigurationChange>(wire).unwrap(),
        whole
    );

    for (reason, stored, text) in reasons() {
        assert_eq!(reason.to_string(), text);
        let back = ConfigurationChange {
            reverses: Some(3),
            reason: Some(reason),
            ..example()
        };
        let wire = serde_json::to_value(&back).unwrap();
        assert_eq!((&wire["reverses"], &wire["reason"]), (&json!(3), &stored));
        assert_eq!(
            serde_json::from_value::<ConfigurationChange>(wire).unwrap(),
            back
        );
    }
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
    let plan = AcceptedPlan::new("update-2", Loss::Data);
    let mut operations = example().operations;
    assert!(!operations[0].set_plan(plan.clone()));
    assert!(!operations[1].set_plan(plan.clone()));
    assert!(operations[2].set_plan(plan.clone()));
    assert!(!operations[3].set_plan(plan.clone()));
    assert!(matches!(
        &operations[2],
        ConfigurationOperation::Updated { plan: Some(set), .. } if *set == plan
    ));
}

/// A plan says what the update loses in one word, and one of the older form is an error
/// that says so: it is never read as "nothing is lost".
#[test]
fn a_plan_of_the_older_form_is_not_read() {
    for (loses, word) in [
        (Loss::None, "nothing"),
        (Loss::Object, "object"),
        (Loss::Data, "data"),
    ] {
        let wire = json!({"operationId": "update-3", "loses": word});
        let plan = AcceptedPlan::new("update-3", loses);
        assert_eq!(serde_json::to_value(&plan).unwrap(), wire);
        assert_eq!(serde_json::from_value::<AcceptedPlan>(wire).unwrap(), plan);
    }
    let read = |wire| {
        let plan = serde_json::from_value::<AcceptedPlan>(wire);
        plan.unwrap_err().to_string()
    };
    let older = read(json!({"operationId": "update-3", "mode": "inPlace", "data": "preserve"}));
    assert!(
        older.contains("update-3") && older.contains("older form"),
        "{older}"
    );
    let without = read(json!({"operationId": "update-3"}));
    assert!(without.contains("missing field `loses`"), "{without}");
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
    for (reason, _, _) in reasons() {
        let back = ConfigurationChange {
            reverses: Some(3),
            reason: Some(reason),
            ..example()
        };
        assert!(schema.is_valid(&serde_json::to_value(back).unwrap()));
    }
    let mut wrong: serde_json::Value = wire.clone();
    wrong["operations"][0]["op"] = json!("renamed");
    assert!(!schema.is_valid(&wrong));
    let mut wrong = wire;
    wrong["operations"][2]["after"]["autoStart"] = json!("yes");
    assert!(!schema.is_valid(&wrong));
}

/// The publication makes items of the component contract.
#[cfg(feature = "component-contract")]
mod published {
    use super::*;
    use crate::contract::{Change, Item};

    /// What a change does, and its item: the one before a deletion.
    fn published(change: &Change) -> (&'static str, &Item) {
        let before = change.before();
        match change.item() {
            Some(item) if change.is_insert() => ("added", item),
            Some(item) => {
                assert!(before.is_some(), "an update has the item before it");
                ("updated", item)
            }
            None => ("deleted", before.unwrap()),
        }
    }

    fn properties(item: &Item) -> serde_json::Map<String, serde_json::Value> {
        item.properties().into()
    }

    #[test]
    fn a_change_is_published_as_the_changes_of_its_records() {
        let publication = publication::Publication {
            instance_id: "instance-a",
            graph_id: "instance",
        };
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
        let changes = change.to_changes(&publication).unwrap();
        let keys: Vec<_> = changes
            .iter()
            .map(|change| {
                let (op, item) = published(change);
                (op, item.label().unwrap().to_owned(), item.id().to_owned())
            })
            .collect();
        let hex =
            |text: &str| -> String { text.bytes().map(|byte| format!("{byte:02x}")).collect() };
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

        let change_node = properties(published(&changes[0]).1);
        assert_eq!(change_node["revision"], json!(4));
        assert_eq!(change_node["fromRevision"], json!(3));
        assert_eq!(change_node["requestId"], json!("request-1"));
        assert_eq!(change_node["directives"][0], json!({"replace": [LATE]}));
        assert_eq!(
            change_node["plans"][LATE],
            json!({"operationId": "update-1", "loses": "object"})
        );
        let resource = properties(published(&changes[2]).1);
        assert_eq!(resource["purpose"], json!("StateStore"));
        assert_eq!(resource["binding"], json!("main"));
        let ends = |change: &Change| match published(change).1 {
            Item::Relation(relation) => {
                (relation.from_id().to_owned(), relation.to_id().to_owned())
            }
            other => panic!("{other:?} is no relation"),
        };
        assert_eq!(
            ends(&changes[4]),
            (format!("graph:{}", hex("instance")), ORDERS.to_owned())
        );
        assert_eq!(ends(&changes[7]), (ORDERS.to_owned(), LATE.to_owned()));
        let flow = properties(published(&changes[7]).1);
        assert_eq!(flow["outputPort"], json!("out"));
        assert_eq!(flow["policy"], json!({"initial_state": true}));
    }

    /// A host's change of its own components (4.7) is published with its
    /// owner, on the change and on each of its components.
    #[test]
    fn a_hosts_change_is_published_with_its_owner() {
        let publication = publication::Publication {
            instance_id: "instance-a",
            graph_id: "instance",
        };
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
        let changes = change.to_changes(&publication).unwrap();
        let change_node = properties(published(&changes[0]).1);
        assert_eq!(change_node["owner"], json!("drasi-server"));
        let component = properties(published(&changes[1]).1);
        assert_eq!(component["owner"], json!("drasi-server"));
        let authored = example().to_changes(&publication).unwrap();
        assert!(!properties(published(&authored[0]).1).contains_key("owner"));
    }

    #[test]
    fn the_change_source_publishes_mode_and_reverses() {
        let publication = publication::Publication {
            instance_id: "instance-a",
            graph_id: "instance",
        };
        let node = |change: &ConfigurationChange| {
            let changes = change.to_changes(&publication).unwrap();
            properties(published(&changes[0]).1)
        };
        let best_effort = node(&example());
        assert_eq!(best_effort["mode"], json!("bestEffort"));
        assert!(!best_effort.contains_key("reverses") && !best_effort.contains_key("reason"));
        let whole = ConfigurationChange {
            mode: ChangeMode::AllOrNothing,
            ..example()
        };
        assert_eq!(node(&whole)["mode"], json!("allOrNothing"));
        for (reason, stored, _) in reasons() {
            let back = node(&ConfigurationChange {
                reverses: Some(3),
                reason: Some(reason),
                ..example()
            });
            assert_eq!(back["mode"], json!("bestEffort"));
            assert_eq!(back["reverses"], json!(3));
            assert_eq!(back["reason"], stored);
        }
    }

    /// The node of a component holds its whole record: the record read back
    /// from the node's properties is the record published.
    #[test]
    fn a_component_node_loses_nothing_of_its_record() {
        let publication = publication::Publication {
            instance_id: "instance-a",
            graph_id: "instance",
        };
        let record = component("late", false);
        let ChangeRecord::Component(expected) = &record else {
            unreachable!()
        };
        let items = publication::configuration_items([&record], &publication).unwrap();
        let mut node = properties(&items[0]);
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
}
