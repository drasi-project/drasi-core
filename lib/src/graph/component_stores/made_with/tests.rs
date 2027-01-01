// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use drasi_scripted_components::ScriptedModel;
use futures::FutureExt;
use serde_json::{json, Value};

use super::*;
use crate::test_fixtures::{
    component_id,
    marked_store::{Fault, MarkedStore},
    rocks_provider,
    scripted::{graph_component, graph_edge},
};

const BIG_ORDERS: u128 = 1;
const ORDERS: u128 = 2;
const RETURNS: u128 = 3;

fn input(sender: u128) -> EdgeDefinition {
    graph_edge(&component_id(sender), &component_id(BIG_ORDERS))
}

/// `big-orders` with these settings, which reads `orders`.
pub(in crate::graph::component_stores) fn big_orders(settings: Value) -> Configured {
    let id = component_id(BIG_ORDERS);
    let (entry, component_type) = graph_component::<ScriptedModel>(id, settings);
    Configured {
        part: Part::new("shop", "graph", None),
        name: ComponentName::try_new("big-orders").unwrap(),
        component_type: Some(component_type),
        entry,
        beginning: Some("first".into()),
        inputs: BTreeSet::from([input(ORDERS)]),
        provider: None,
        waits: false,
    }
}

fn of_setting_1() -> Configured {
    big_orders(json!({ "setting": 1 }))
}

/// G6, P10: each part of the configuration that decides about the data.
#[test]
fn g6_data_stays_when_the_configuration_of_now_keeps_it() {
    let with = |change: fn(&mut Configured)| {
        let mut changed = of_setting_1();
        change(&mut changed);
        changed
    };
    let without_its_plugin = |settings| Configured {
        component_type: None,
        ..big_orders(settings)
    };
    let live = json!({ "setting": 1, "liveSetting": 2 });
    let changes = [
        ("nothing", of_setting_1(), true),
        ("a setting", big_orders(json!({ "setting": 2 })), false),
        (
            "a setting that keeps it",
            big_orders(json!({ "setting": 1, "keptSetting": 2 })),
            true,
        ),
        (
            "a live setting",
            big_orders(json!({ "setting": 1, "liveSetting": 2 })),
            true,
        ),
        (
            "another input",
            with(|it| it.inputs = BTreeSet::from([input(RETURNS)])),
            false,
        ),
        (
            "one more input",
            with(|it| it.inputs.extend([input(RETURNS)])),
            false,
        ),
        (
            "another name",
            with(|it| it.name = ComponentName::try_new("big").unwrap()),
            true,
        ),
        (
            "another beginning",
            with(|it| it.beginning = Some("second".into())),
            false,
        ),
        ("no beginning", with(|it| it.beginning = None), true),
        (
            "no plugin",
            without_its_plugin(json!({ "setting": 1 })),
            true,
        ),
        (
            "no plugin and another setting",
            without_its_plugin(live),
            false,
        ),
        (
            "another kind",
            with(|it| it.entry.implementation.name = "test/other".into()),
            false,
        ),
        (
            "another version",
            with(|it| it.entry.implementation.version = "2".into()),
            true,
        ),
    ];
    let old = of_setting_1().record();
    for (what, now, stays) in changes {
        let new = now.goes_on_from(&old);
        assert_eq!(new, stays.then(|| now.record()), "{what}");
    }
    let of_another_form = MadeWith {
        version: VERSION + 1,
        ..old.clone()
    };
    assert_eq!(of_setting_1().goes_on_from(&of_another_form), None);
    // The first configuration in memory knows no beginning, and the next one is a new one.
    let in_memory = with(|it| it.beginning = None).record();
    assert_eq!(of_setting_1().goes_on_from(&in_memory), None);
}

/// K2: a bootstrap provider is no sender. It can be away, and come back with another ID.
#[test]
fn k2_a_bootstrap_provider_is_known_by_its_name() {
    let provided = |provider: Option<(u128, &str)>| {
        let mut configured = of_setting_1();
        let flow = FlowSettings {
            starts_from: StartsFrom::Provider(provider.map(|(id, _)| component_id(id))),
            ..configured.entry.descriptor.flow().clone()
        };
        configured.entry.descriptor = configured.entry.descriptor.with_flow(flow);
        configured.provider = provider.map(|(_, name)| ComponentName::try_new(name).unwrap());
        configured.waits = provider.is_none();
        configured
    };
    let old = provided(Some((4, "history"))).record();
    let away = provided(None).goes_on_from(&old).unwrap();
    assert_eq!(away.provider, old.provider);
    assert_eq!(away.inputs, old.inputs);
    for record in [&old, &away] {
        assert!(provided(Some((5, "history")))
            .goes_on_from(record)
            .is_some());
        assert!(provided(Some((6, "archive")))
            .goes_on_from(record)
            .is_none());
        // Without a provider it starts in another way.
        assert!(of_setting_1().goes_on_from(record).is_none());
    }
}

/// T2: what the component waits for is compared when it is there.
#[test]
fn t2_an_input_that_is_away_is_compared_later() {
    let waits = Configured {
        inputs: BTreeSet::new(),
        waits: true,
        ..of_setting_1()
    };
    let old = of_setting_1().record();
    let meanwhile = waits.goes_on_from(&old).unwrap();
    assert_eq!(meanwhile, old);
    let other = Configured {
        inputs: BTreeSet::from([input(RETURNS)]),
        ..of_setting_1()
    };
    assert!(other.goes_on_from(&meanwhile).is_none());
    // One that has waited since its data was emptied has read nothing.
    assert!(other.goes_on_from(&waits.record()).is_some());
}

fn on_disk(folder: &tempfile::TempDir) -> Arc<dyn StateStore> {
    rocks_provider(folder.path())
}

/// What the store has for the component now, whatever this process knows of it.
async fn in_the_store(record: &mut Record) -> Option<MadeWith> {
    record.known = None;
    let read = record.read().await.unwrap();
    read.map(|read| MadeWith::clone(&read))
}

/// Opens what the store has for the component, and says whether the data has stayed.
async fn opens(store: &Arc<dyn StateStore>, configured: &Configured) -> (Record, bool) {
    Record::open(store, configured).await.unwrap()
}

/// The record follows what the object gets in its place, and it is as large as the entry is.
#[tokio::test]
async fn g6_the_record_is_what_the_component_has_now() {
    let folder = tempfile::tempdir().unwrap();
    let store = on_disk(&folder);
    let (mut record, stays) = opens(&store, &of_setting_1()).await;
    assert!(!stays, "nobody knows what was there");
    let large = "x".repeat(300_000);
    let large = big_orders(json!({ "setting": 1, "liveSetting": large }));
    assert!(record.follows(&large, true).await.unwrap());
    record.close().await.unwrap();

    let (mut record, stays) = opens(&store, &large).await;
    assert!(stays);
    assert_eq!(in_the_store(&mut record).await, Some(large.record()));
    // Data of something else is not taken over, and the record stays as it is.
    let other = big_orders(json!({ "setting": 2 }));
    assert!(!record.follows(&other, false).await.unwrap());
    assert_eq!(in_the_store(&mut record).await, Some(large.record()));
    record.close().await.unwrap();
}

/// `big-orders` with another ID, in this part of the store.
fn of(part: &Part, number: u128) -> Configured {
    let mut configured = of_setting_1();
    let descriptor = crate::graph::ComponentDescriptor::try_new(
        component_id(number),
        configured.entry.descriptor.ports().to_vec(),
    );
    configured.entry.descriptor = descriptor.unwrap();
    configured.part = part.clone();
    configured
}

/// The parts of three instances and of their groups, where one name begins with another one.
fn parts() -> Vec<(&'static str, Part)> {
    let instances = ["north", "north/graph", "graph"];
    let groups = [None, Some("edge"), Some("graph")];
    let all = { instances.iter() }.flat_map(|instance| {
        let part = move |group| (*instance, Part::new(instance, "graph", group));
        groups.iter().copied().map(part)
    });
    all.collect()
}

/// P10: whose data a partition has can be seen at its scope, and nobody takes it for his own
/// but the instance that made it.
#[test]
fn p10_the_scope_of_a_partition_names_the_instance_and_the_group() {
    for (maker, part) in parts() {
        let id = component_id(BIG_ORDERS);
        let (record, is_alone) = part.record_of(&id).unwrap();
        assert_eq!(is_alone, part.group.is_some());
        for (reader, _) in parts() {
            let its = (maker == reader).then(|| part.clone());
            let found = Part::of_scope(reader, "graph", &part.data_of(&id).scope);
            assert_eq!(found, its, "{reader} reads {maker}");
            // The partition that has all records of an instance is never an orphan.
            let found = Part::of_scope(reader, "graph", &record.scope);
            assert_eq!(found, its.filter(|_| is_alone), "{reader} reads {maker}");
        }
    }
}

/// Each component has a record of its own, whatever part of the store it is in.
#[tokio::test]
async fn p10_no_component_writes_the_record_of_another() {
    let folder = tempfile::tempdir().unwrap();
    let store = on_disk(&folder);
    let all: Vec<_> = { parts().into_iter() }
        .flat_map(|(_, part)| (1..=2).map(move |number| of(&part, number)))
        .collect();
    let mut open = Vec::new();
    for configured in &all {
        open.push(opens(&store, configured).await);
    }
    for (record, stays) in &mut open {
        assert!(!*stays);
        record.close().await.unwrap();
    }
    let gone = &all[0];
    let (mut record, _) = opens(&store, gone).await;
    record.goes().await.unwrap();
    record.ends().await.unwrap();
    for (index, configured) in all.iter().enumerate() {
        let (mut record, stays) = opens(&store, configured).await;
        assert_eq!(stays, index != 0, "{index}");
        record.close().await.unwrap();
    }
}

/// A process ends at any time, and a caller has a time limit. After a call that was cut, or
/// that the store has refused, the next one works.
#[tokio::test]
async fn p10_a_record_goes_on_after_a_call_that_did_not_end() {
    let folder = tempfile::tempdir().unwrap();
    let marked = MarkedStore::new(on_disk(&folder));
    let store: Arc<dyn StateStore> = marked.clone();
    let (mut record, _) = opens(&store, &of_setting_1()).await;
    let changed = big_orders(json!({ "setting": 1, "liveSetting": 2 }));

    // The same configuration as before asks the store for nothing.
    let same = Box::pin(record.follows(&of_setting_1(), false)).now_or_never();
    assert!(same.unwrap().unwrap());

    let cut = Box::pin(record.follows(&changed, true)).now_or_never();
    assert!(cut.is_none());
    assert!(record.opened.as_ref().unwrap().recovery_required());
    assert!(record.follows(&changed, true).await.unwrap());
    assert_eq!(in_the_store(&mut record).await, Some(changed.record()));

    marked.has(Fault::TakesNoRecord);
    record.goes().await.unwrap_err();
    record.goes().await.unwrap_err();
    marked.has(Fault::None);
    assert_eq!(in_the_store(&mut record).await, Some(changed.record()));
    record.goes().await.unwrap();
    assert_eq!(in_the_store(&mut record).await, None);
    record.close().await.unwrap();
}

/// A component comes back with the ID of one whose data the clean-up erases.
#[tokio::test]
async fn p10_a_store_opens_after_the_erase_that_has_begun() {
    let folder = tempfile::tempdir().unwrap();
    let store = on_disk(&folder);
    let configured = of_setting_1();
    let erasing = Erasing::begins(&configured.data());
    let mut opens = Box::pin(Record::open(&store, &configured));
    for _ in 0..8 {
        assert!((&mut opens).now_or_never().is_none());
        tokio::task::yield_now().await;
    }
    let other = Configured {
        part: Part::new("another", "graph", None),
        ..of_setting_1()
    };
    let (mut record, _) = Record::open(&store, &other).await.unwrap();
    record.close().await.unwrap();
    drop(erasing);
    let (mut record, _) = opens.await.unwrap();
    record.close().await.unwrap();
}
