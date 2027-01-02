// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::test_fixtures::scripted;
use drasi_scripted_components::Scripts;

const SHOP: &str = "
version: 1
stateStores:
  disk: { kind: drasi.state-store/application }
  cache: { kind: drasi.state-store/memory }
sources:
  orders: { kind: test.source/scripted }
continuousModels:
  big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders], stateStore: disk, config: { needs: [indexStore] } }
";

/// [`SHOP`] as it is stored first, and the IDs of its two components.
async fn shop() -> (DesiredInstance, [ComponentId; 2]) {
    let disk = Arc::new(drasi_core::graph::InMemoryStateStore);
    let core = scripted::builder(&Scripts::new())
        .with_state_store("disk", disk)
        .with_definition_yaml(SHOP);
    let core = core.build().await.unwrap();
    let ids = ["orders", "big-orders"].map(|name| scripted::handle(&core, name).id().clone());
    let desired = core.configuration().unwrap().desired;
    core.shutdown().await.result.unwrap();
    (desired, ids)
}

fn beginning(configuration: &DesiredInstance, id: &ComponentId) -> Option<String> {
    let record = configuration.configuration.components.get(id);
    record.and_then(|record| record.beginning.clone())
}

fn in_group(configuration: &DesiredInstance, group: &str) -> DesiredInstance {
    let mut changed = configuration.clone();
    for component in &configuration.topology.components {
        let id = component.descriptor.id().clone();
        let record = changed.configuration.components.entry(id).or_default();
        record.isolation = Some(group.to_owned());
    }
    changed
}

fn in_store(configuration: &DesiredInstance, id: &ComponentId, store: &str) -> DesiredInstance {
    let mut changed = configuration.clone();
    for component in &mut changed.topology.components {
        if component.descriptor.id() == id {
            let ComponentConstruction::Factory(specification) = &mut component.construction else {
                panic!("the graph builds it");
            };
            let store = ResourceId::try_new(format!("state-store/{store}")).unwrap();
            let slot = specification.dependencies.get_mut("state").unwrap();
            *slot = vec![store];
        }
    }
    changed
}

fn without_component(configuration: &DesiredInstance, id: &ComponentId) -> DesiredInstance {
    let mut changed = configuration.clone();
    let components = &mut changed.topology.components;
    components.retain(|component| component.descriptor.id() != id);
    changed.configuration.components.remove(id);
    changed
}

/// P10, G6: what a request makes of the beginnings, in one life of an instance.
#[tokio::test]
async fn p10_a_request_gives_a_new_beginning_to_the_components_whose_data_goes() {
    let (first, [orders, big_orders]) = shop().await;
    let mut stored = without(first);
    Request::after(&DesiredInstance::default()).gives(&mut stored, "1");
    for id in [&orders, &big_orders] {
        assert_eq!(beginning(&stored, id).as_deref(), Some("1"));
    }

    let disk = ResourceId::try_new("state-store/disk").unwrap();
    let moves = in_store(&stored, &big_orders, "cache");
    let cases = [
        ("nothing", stored.clone(), None, None, "1"),
        ("the word", stored.clone(), Some(&big_orders), None, "2"),
        ("another store", moves, None, None, "2"),
        (
            "another place of its store",
            stored.clone(),
            None,
            Some(disk),
            "2",
        ),
        // A snapshot says nothing of the beginnings.
        ("a snapshot", without(stored.clone()), None, None, "1"),
    ];
    for (what, mut desired, named, moved, expected) in cases {
        let request = Request {
            begin_again: named.into_iter().collect(),
            moved: moved.into_iter().collect(),
            ..Request::after(&stored)
        };
        request.gives(&mut desired, "2");
        let now = beginning(&desired, &big_orders);
        assert_eq!(now.as_deref(), Some(expected), "{what}");
        assert_eq!(beginning(&desired, &orders).as_deref(), Some("1"), "{what}");
    }

    // It leaves, and comes back with its ID from a configuration that had a beginning for it.
    let gone = without_component(&stored, &big_orders);
    let mut back = stored.clone();
    Request::after(&gone).gives(&mut back, "3");
    assert_eq!(beginning(&back, &big_orders).as_deref(), Some("3"));
    assert_eq!(beginning(&back, &orders).as_deref(), Some("1"));

    // A child instance has the beginnings that its parent gives it, also when the request names
    // the component: the parent has given it a new one for that.
    for (given, id) in
        [(in_group(&back, "edge"), Some("3")), (without(in_group(&back, "edge")), None)]
    {
        let share = crate::management::isolation::share(&given, Some("edge"));
        let mut accepted = share.clone();
        let request = Request {
            begin_again: BTreeSet::from([&big_orders]),
            ..Request::after(&share)
        };
        request.gives(&mut accepted, "4");
        assert_eq!(accepted, share);
        let expected = Beginning {
            group: Some("edge".into()),
            id: id.map(Into::into),
            has_left: false,
        };
        assert_eq!(of(&share).get(&big_orders), Some(&expected));
    }

    // In memory nobody knows whether a component has been here, until it has left.
    for was_here in [false, true] {
        let mut first = without(stored.clone());
        let request = Request {
            was_here: &|_| was_here,
            ..Request::after(&gone)
        };
        request.gives(&mut first, "5");
        let expected = was_here.then_some("5");
        assert_eq!(beginning(&first, &big_orders).as_deref(), expected);
    }
}
