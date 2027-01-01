// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The store has an update as complete, and the graph hears of it
//! ([`InstanceSlot::confirms`]), also while an operation has the object of the component.

use drasi_contracts::contract::Loss;

use super::super::*;
use crate::{
    graph::{engine::ComponentUpdateExecution, *},
    management::UpdatePlan,
    test_fixtures::{component_id as id, scripted::graph_source},
};

/// The component `orders`, and what makes an update of it.
fn orders() -> (Arc<InstanceSlot>, impl Fn(&str) -> ComponentUpdateExecution) {
    let (orders, source) = graph_source(id(1));
    let settings = Arc::new(orders.clone());
    let name = ComponentName::try_new("orders").unwrap();
    let graph = Graph::builder("shop").component(name, orders, source);
    let graph = graph.build().unwrap();
    let update = move |operation: &str| ComponentUpdateExecution {
        operation_id: operation.into(),
        plan: UpdatePlan::new(Loss::Object, false),
        current: settings.clone(),
        proposed: settings.clone(),
        require_confirmation: true,
        loses_its_store: false,
    };
    (graph.components[0].clone(), update)
}

fn waits(slot: &Arc<InstanceSlot>) -> bool {
    slot.take().unwrap().pending_update.is_some()
}

#[test]
fn an_object_hears_of_a_confirmation_when_an_operation_gives_it_back() {
    type Operation = fn(&mut Instance);
    let operations: [(&str, bool, Operation); 5] = [
        ("the object has the settings", false, |it| {
            it.initialized = true;
            it.applied_update = Some("first".into());
        }),
        ("its build fails", false, |_| {}),
        ("it is disposed", false, |it| {
            it.initialized = true;
            it.disposed = true;
        }),
        ("it does not have the settings yet", true, |it| {
            it.initialized = true;
        }),
        ("it waits for a later update", true, |it| {
            let later = it.pending_update.as_mut().unwrap();
            later.operation_id = "second".into();
        }),
    ];
    for (what, still_waits, operation) in operations {
        let (slot, update) = orders();
        let mut lease = slot.take().unwrap();
        lease.pending_update = Some(update("first"));
        assert!(!slot.confirms("first"), "{what}");
        operation(&mut lease);
        drop(lease);
        assert_eq!(waits(&slot), still_waits, "{what}");
    }
}

/// The next object was planned with the update before the graph heard that the store has it.
#[test]
fn the_next_object_does_not_wait_for_what_is_confirmed() {
    let (slot, update) = orders();
    assert!(!slot.confirms("first"));
    slot.has_another_object(ComponentGeneration(2));
    for (planned, still_waits) in [("first", false), ("second", true)] {
        slot.take().unwrap().pending_update = Some(update(planned));
        assert_eq!(waits(&slot), still_waits, "{planned}");
    }
}

#[test]
fn a_paused_object_goes_on_when_its_update_is_confirmed() {
    let (slot, update) = orders();
    let mut lease = slot.take().unwrap();
    lease.pending_update = Some(update("first"));
    (lease.initialized, lease.attempted, lease.processing_paused) = (true, true, true);
    lease.applied_update = Some("first".into());
    drop(lease);
    assert!(slot.awaiting_update_confirmation());
    assert!(slot.confirms("first"));
    assert!(!slot.awaiting_update_confirmation());
    assert!(!slot.confirms("first"), "it goes on already");
}
