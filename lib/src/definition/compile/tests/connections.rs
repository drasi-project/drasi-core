// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Components, their derived settings, inputs, pipes, policies, bootstrap
//! and control inputs.

use serde_json::json;

use super::*;

const GRAPH: &str = r#"
version: 1
defaults:
  pipeCapacity: 64
  bootstrapPipeCapacity: 8
  autoStart: false
  pipeRequirements: [fifoPerStream]
stateStores:
  main:
    kind: test.state-store/indexes
    description: Durable indexes.
    config: {path: /data}
sources:
  orders:
    kind: test.source/source
    description: Order changes.
    streams: {out: orders-stream}
    config: {host: db, port: 5432}
  shipments:
    kind: test.source/feed
continuousModels:
  late:
    kind: test.continuous-model/model
    stateStore: main
    publication: nonAtomic
    inputMerge: eventTime
    recovery: {failureScope: processRestart, guarantees: [replay]}
    inputs:
      - orders
      - from: shipments
        initialState: false
        pipe: {capacity: 4, maxBytes: 4096}
        config: {nodes: [Shipment]}
        policy: {propagateFailure: true}
    config: {query: MATCH (o) RETURN o}
reactions:
  notify:
    kind: test.reaction/reaction
    autoStart: true
    controlInputs: [orders]
    inputs:
      - late
      - orders.snapshot
    config:
      routes: {late: {}}
"#;

#[test]
fn a_definition_compiles_to_components_connections_and_derived_settings() {
    let error = compile_yaml(GRAPH).expect_err("orders.snapshot is a bootstrap port");
    assert_eq!(
        refused_at(&error, "reactions.notify.inputs[1]"),
        "`orders` (kind `test.source/source`) has no data output port `snapshot`"
    );
    let error = compile_yaml(&GRAPH.replace("orders.snapshot", "late"))
        .expect_err("two inputs read one port");
    assert_eq!(
        refused_at(&error, "reactions.notify.inputs[1]"),
        "inputs[0] already reads `late` port `out` into port `in`"
    );

    let text = GRAPH.replace("      - orders.snapshot\n", "");
    let desired = compile_yaml(&text).unwrap();
    let (orders, shipments, late, notify) = (
        id(&desired, "orders"),
        id(&desired, "shipments"),
        id(&desired, "late"),
        id(&desired, "notify"),
    );
    assert_eq!(desired.topology.components.len(), 4);
    assert_eq!(
        component(&desired, "orders").streams,
        BTreeMap::from([(
            PortId::try_new("out").unwrap(),
            StreamId::try_new("orders-stream").unwrap()
        )])
    );
    assert_eq!(
        configuration(&desired, "orders")["stream"],
        literal(json!("orders-stream"))
    );
    assert_eq!(
        configuration(&desired, "shipments")["stream"],
        literal(json!(format!("{shipments}/out")))
    );
    let late_config = configuration(&desired, "late");
    assert_eq!(
        late_config["inputs"],
        literal(json!([
            {"component": orders.to_string(), "port": "out"},
            {"component": shipments.to_string(), "port": "out", "nodes": ["Shipment"]},
        ]))
    );
    assert_eq!(late_config["stream"], literal(json!(format!("{late}/out"))));
    assert_eq!(late_config["bootstrap"], literal(json!(true)));
    assert_eq!(late_config["volatile"], literal(json!(false)));
    assert_eq!(late_config["publication"], literal(json!("nonAtomic")));
    assert_eq!(late_config["componentId"], literal(json!(late.to_string())));
    assert_eq!(late_config["instanceId"], literal(json!(INSTANCE)));
    assert_eq!(late_config["query"], literal(json!("MATCH (o) RETURN o")));
    let notify_config = configuration(&desired, "notify");
    assert_eq!(
        notify_config["outputs"],
        literal(json!({"late": {"component": late.to_string(), "port": "out"}}))
    );
    assert_eq!(
        notify_config["streams"],
        literal(json!([format!("{late}/out")]))
    );

    // The input from `orders` supplies starting state through its state
    // lane, so the continuous model waits for it; the one from `shipments` does
    // not.
    let from_orders = relationship(&desired, "orders", "late");
    assert_eq!(from_orders.definition.from, endpoint(&orders, "out"));
    assert_eq!(from_orders.definition.to, endpoint(&late, "in"));
    assert_eq!(from_orders.pipe, DesiredPipe::Bounded { capacity: 64 });
    assert_eq!(from_orders.policy.initial_state, Some(true));
    assert_eq!(
        from_orders.policy.activation,
        ActivationCoupling::RequiresRunning
    );
    let from_shipments = relationship(&desired, "shipments", "late");
    assert_eq!(
        from_shipments.pipe,
        DesiredPipe::ByteBounded(ByteBoundedPipeConfig {
            capacity: 4,
            max_bytes: 4096
        })
    );
    assert_eq!(from_shipments.policy.initial_state, Some(false));
    assert_eq!(
        from_shipments.policy.activation,
        ActivationCoupling::Independent
    );
    assert!(from_shipments.policy.propagate_failure);
    let to_notify = relationship(&desired, "late", "notify");
    assert_eq!(to_notify.policy.initial_state, None);
    assert_eq!(to_notify.policy.activation, ActivationCoupling::Independent);
    assert_eq!(desired.topology.relationships.len(), 3);
    assert_eq!(
        desired.topology.control_connections,
        vec![(orders.clone(), notify.clone())]
    );
    assert!(desired.topology.subscriptions.is_empty());
    assert!(desired.topology.readiness_required.is_empty());

    let late_component = component(&desired, "late");
    assert!(!late_component.lifecycle.auto_start);
    assert!(component(&desired, "notify").lifecycle.auto_start);
    assert_eq!(
        late_component.input_merge,
        InputMergePolicy::EventTimeAcrossStreams
    );
    let late_record = record(&desired, "late");
    assert_eq!(late_record.bindings.state_store.as_deref(), Some("main"));
    assert_eq!(
        late_record.bindings.publication,
        Some(super::super::super::Publication::NonAtomic)
    );
    assert_eq!(
        record(&desired, "orders").description.as_deref(),
        Some("Order changes.")
    );
    assert_eq!(
        desired.topology.recovery_requirements,
        vec![RecoveryRequirement {
            subscriber: late.clone(),
            scope: RecoveryScope::Failure(drasi_core_types::interface::FailureMode::ProcessRestart),
            guarantees: [RecoveryGuarantee::Replay].into(),
        }]
    );
    assert_eq!(
        desired.topology.requirements,
        PipeRequirements::new([PipeCapability::FifoPerStream])
    );
    // No slot keeps anything in `main`, so it has no entry; the store is
    // still declared.
    let store = ResourceId::try_new("state-store/main").unwrap();
    assert!(!desired
        .topology
        .resource_configurations
        .contains_key(&store));
    assert!(desired.topology.resources.is_empty());
    assert_eq!(desired.providers.len(), 1);
    assert_eq!(
        desired.providers[0].description.as_deref(),
        Some("Durable indexes.")
    );
    assert_eq!(
        desired
            .defaults
            .as_ref()
            .and_then(|d| d.pipe_capacity.clone()),
        Some(64.into())
    );
}

#[test]
fn a_bootstrap_provider_is_connected_with_its_own_pipe() {
    let desired = compile_yaml(
        r#"
version: 1
defaults: {bootstrapPipeCapacity: 8}
sources:
  orders:
    kind: test.source/feed
bootstrapProviders:
  snapshot:
    kind: test.bootstrap-provider/provider
continuousModels:
  late:
    kind: test.continuous-model/model
    bootstrap: {provider: snapshot}
    inputs: [orders]
"#,
    )
    .unwrap();
    let edge = relationship(&desired, "snapshot", "late");
    assert_eq!(
        edge.definition.from,
        endpoint(&id(&desired, "snapshot"), "snapshot")
    );
    assert_eq!(
        edge.definition.to,
        endpoint(&id(&desired, "late"), "bootstrap")
    );
    assert_eq!(edge.pipe, DesiredPipe::Bounded { capacity: 8 });
    assert_eq!(
        configuration(&desired, "late")["bootstrap"],
        literal(json!(true))
    );
    let input = relationship(&desired, "orders", "late");
    assert_eq!(input.policy.initial_state, Some(false));
    assert_eq!(input.policy.activation, ActivationCoupling::Independent);

    let error = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/source}
bootstrapProviders:
  snapshot: {kind: test.bootstrap-provider/provider}
continuousModels:
  late:
    kind: test.continuous-model/model
    bootstrap: {provider: snapshot}
    inputs: [{from: orders, initialState: true}]
reactions:
  notify:
    kind: test.reaction/plain
    bootstrap: {provider: snapshot}
    inputs: [late]
"#,
    )
    .unwrap_err();
    assert_eq!(
        refused_at(&error, "continuousModels.late.inputs[0].initialState"),
        "with a bootstrap provider the inputs are not asked for starting state"
    );
    assert!(refused_at(&error, "reactions.notify.bootstrap").contains("no bootstrap input port"));
}

/// An input that supplies starting state waits for its producer to run,
/// unless the producer is a source whose starting state comes from a
/// provider paired with it: that source hands its subscribers their starting
/// state as part of its own start. An authored `activation` wins.
#[test]
fn an_input_from_a_source_with_a_paired_provider_does_not_wait_for_it() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/coordinated, bootstrap: {provider: orders-snapshot}}
  returns: {kind: test.source/coordinated, bootstrap: {provider: returns-snapshot}}
bootstrapProviders:
  orders-snapshot: {kind: test.bootstrap-provider/paired-provider}
  returns-snapshot: {kind: test.bootstrap-provider/provider}
continuousModels:
  paired: {kind: test.continuous-model/model, inputs: [orders]}
  unpaired: {kind: test.continuous-model/model, inputs: [returns]}
  authored:
    kind: test.continuous-model/model
    inputs: [{from: orders, policy: {activation: requiresRunning}}]
"#,
    )
    .unwrap();
    for (producer, subscriber, activation) in [
        ("orders", "paired", ActivationCoupling::Independent),
        ("returns", "unpaired", ActivationCoupling::RequiresRunning),
        ("orders", "authored", ActivationCoupling::RequiresRunning),
    ] {
        let input = relationship(&desired, producer, subscriber);
        assert_eq!(input.policy.initial_state, Some(true), "{subscriber}");
        assert_eq!(input.policy.activation, activation, "{subscriber}");
    }
}

/// A source that keeps a view of its subscribers' progress on no store
/// starts only once its subscribers have started, so an input from it does
/// not wait for it to run; on a store its view is ready at once (3.4).
#[test]
fn an_input_from_a_source_that_waits_for_its_subscribers_does_not_wait_for_it() {
    let desired = compile_yaml(
        r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  volatile: {kind: test.source/progress}
  kept: {kind: test.source/progress, stateStore: main}
continuousModels:
  first: {kind: test.continuous-model/model, inputs: [volatile]}
  second: {kind: test.continuous-model/model, inputs: [kept]}
"#,
    )
    .unwrap();
    for (producer, subscriber, activation) in [
        ("volatile", "first", ActivationCoupling::Independent),
        ("kept", "second", ActivationCoupling::RequiresRunning),
    ] {
        let input = relationship(&desired, producer, subscriber);
        assert_eq!(input.policy.initial_state, Some(true), "{subscriber}");
        assert_eq!(input.policy.activation, activation, "{subscriber}");
    }
}

#[test]
fn qos_pipes_share_one_channel_per_producer_port_and_store() {
    let text = r#"
version: 1
stateStores:
  main: {kind: test.state-store/indexes, config: {path: /data}}
sources:
  orders: {kind: test.source/feed}
continuousModels:
  a:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 100}}]
  b:
    kind: test.continuous-model/model
    inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 100, subscriber: b-reader, start: latest}}]
"#;
    let desired = compile_yaml(text).unwrap();
    let orders = id(&desired, "orders");
    let channel = ResourceId::try_new(format!("qos/{orders}/out/main")).unwrap();
    let DesiredPipe::Qos(a) = &relationship(&desired, "orders", "a").pipe else {
        panic!("a qos pipe");
    };
    let DesiredPipe::Qos(b) = &relationship(&desired, "orders", "b").pipe else {
        panic!("a qos pipe");
    };
    assert_eq!(a.resource, channel);
    assert_eq!(b.resource, channel);
    assert_eq!(a.subscriber, id(&desired, "a").to_string());
    assert_eq!(b.subscriber, "b-reader");
    assert_eq!(b.start, SubscriptionStart::Latest);
    assert!(a.definition.durable);
    assert_eq!(a.definition.stream.as_str(), format!("{orders}/out"));
    assert!(matches!(
        &desired.topology.resource_configurations[&channel],
        ResourceEntry::Qos { channel, provider: None, recovery: None }
            if channel.capacity.get() == 100 && channel.durable
    ));
    // A durable channel is kept in its store's `indexes` resource.
    let store = ResourceId::try_new("state-store/main").unwrap();
    assert_eq!(
        desired.topology.resource_dependencies[&channel],
        BTreeMap::from([(store.clone(), ResourcePurpose::StateStore)])
    );
    assert!(matches!(
        desired.topology.resource_configurations[&store],
        ResourceEntry::StateStore { .. }
    ));
    assert_eq!(
        desired.configuration.resource_origins[&channel],
        ResourceOrigin::Channel {
            component: orders,
            port: PortId::try_new("out").unwrap(),
            state_store: "main".into()
        }
    );

    let error = compile_yaml(&text.replace(
        "subscriber: b-reader, start: latest",
        "subscriber: b-reader, retention: pruneOldest",
    ))
    .unwrap_err();
    assert!(refused_at(&error, "continuousModels.b.inputs[0].pipe")
        .contains("shares its channel with the one at continuousModels.a.inputs[0].pipe"));
}

#[test]
fn inputs_resolve_names_ports_and_labels() {
    let desired = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/source, config: {late: true}}
  orders.late: {kind: test.source/feed}
reactions:
  notify:
    kind: test.reaction/reaction
    inputs:
      - orders.late
      - {from: orders, port: late, as: tardy}
"#,
    )
    .unwrap();
    let dotted = id(&desired, "orders.late");
    let orders = id(&desired, "orders");
    assert_eq!(
        configuration(&desired, "notify")["outputs"],
        literal(json!({
            "orders.late": {"component": dotted.to_string(), "port": "out"},
            "tardy": {"component": orders.to_string(), "port": "late"},
        }))
    );

    let error = compile_yaml(
        r#"
version: 1
sources:
  orders: {kind: test.source/source, config: {late: true}}
reactions:
  notify:
    kind: test.reaction/plain
    inputs: [orders, {from: orders, port: late, as: tardy, config: {nodes: [A]}}]
  audit:
    kind: test.reaction/reaction
    inputs: [notify, orders.missing, orders, {from: orders, port: late, as: orders}]
continuousModels:
  late:
    kind: test.continuous-model/model
    inputs: [{from: orders, toPort: bootstrap}]
"#,
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.notify.inputs[1].as").contains("takes no input labels"));
    assert!(refused_at(&error, "reactions.notify.inputs[1].config")
        .contains("takes no per-input settings"));
    assert_eq!(
        refused_at(&error, "reactions.audit.inputs[0]"),
        "`notify` is a reaction, which has no outputs to read"
    );
    assert_eq!(
        refused_at(&error, "reactions.audit.inputs[1]"),
        "`orders` (kind `test.source/source`) has no data output port `missing`"
    );
    assert_eq!(
        refused_at(&error, "reactions.audit.inputs[3].as"),
        "inputs[2] and inputs[3] both have the label `orders`; give one a different `as`"
    );
    assert!(refused_at(&error, "continuousModels.late.inputs[0].toPort")
        .contains("has no data input port `bootstrap`"));
}

#[test]
fn an_application_continuous_model_has_an_input_and_an_output_port() {
    let desired = compile_against(
        "version: 1\nsources:\n  orders: {kind: test.source/source}\ncontinuousModels:\n  mine: {kind: drasi.continuous-model/application, inputs: [orders]}\n",
        None,
        &["mine"],
    )
    .unwrap();
    let mine = component(&desired, "mine");
    let ports: Vec<_> = mine
        .descriptor
        .ports()
        .iter()
        .map(|port| (port.id().as_str().to_owned(), port.direction()))
        .collect();
    assert_eq!(
        ports,
        [
            ("in".to_owned(), PortDirection::Input),
            ("out".to_owned(), PortDirection::Output)
        ]
    );
    let ComponentConstruction::Factory(specification) = &mine.construction else {
        panic!("an application component is stored by its application kind");
    };
    assert_eq!(
        specification.configuration["streams"],
        literal(json!({"out": format!("{}/out", id(&desired, "mine"))}))
    );
    relationship(&desired, "orders", "mine");
}

#[test]
fn control_inputs_and_application_components() {
    let text = r#"
version: 1
sources:
  orders: {kind: drasi.source/application}
reactions:
  audit:
    kind: drasi.reaction/application
    completion: handled
    controlInputs: [orders]
    inputs: [orders]
"#;
    let desired = compile_against(text, None, &["orders", "audit"]).unwrap();
    let audit = component(&desired, "audit");
    let ComponentConstruction::Factory(specification) = &audit.construction else {
        panic!("an application component is stored by its application kind");
    };
    assert_eq!(
        specification.implementation.name.as_ref(),
        "drasi.reaction/application"
    );
    assert!(
        !specification.configuration.contains_key("name"),
        "the constructor is found by the component's name, which is not stored again"
    );
    assert_eq!(audit.completion, Some(ReactionCompletion::Handled));
    assert_eq!(audit.descriptor.ports()[0].id().as_str(), "in");
    assert_eq!(
        component(&desired, "orders").streams[&PortId::try_new("out").unwrap()].as_str(),
        format!("{}/out", id(&desired, "orders"))
    );
    assert_eq!(
        desired.topology.control_connections,
        vec![(id(&desired, "orders"), id(&desired, "audit"))]
    );

    let error = compile_against(
        &text.replace("completion: handled", "completion: handled\n    config: {}"),
        None,
        &["orders", "extra"],
    )
    .unwrap_err();
    assert!(refused_at(&error, "reactions.audit.config").contains("takes no `config`"));
    assert!(
        refused_at(&error, "reactions.audit.kind").contains("supplies no constructor for `audit`")
    );
    assert!(refused_at(&error, "").contains("extra"));
}
