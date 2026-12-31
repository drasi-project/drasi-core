// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeSet, sync::Arc};

use drasi_core::{
    interface::{
        ElementArchiveIndex, ElementIndex, ElementStream, IndexError, IndexJoin, SessionControl,
    },
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, QueryJoin,
        QueryJoinKey, TimestampBound, TimestampRange,
    },
};
use futures::TryStreamExt;
use serde_json::{json, Value};

use super::{HUB, JOINED, JOINED_IDS};

fn node(label: &str, id: &str, key: Option<&str>) -> Element {
    let mut properties = ElementPropertyMap::new();
    if let Some(key) = key {
        properties.insert("key", ElementValue::String(key.into()));
    }
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source1", id),
            labels: Arc::new([Arc::from(label)]),
            effective_from: 1000,
        },
        properties,
    }
}

/// The identities of the elements that the join connects with the element: its own one
/// only if a relation has it at both ends.
async fn joined_with(
    subject: &impl ElementIndex,
    element: &ElementReference,
) -> BTreeSet<(String, String)> {
    let to = subject.get_slot_elements_by_inbound(JOINED, element).await;
    let from = subject.get_slot_elements_by_outbound(JOINED, element).await;
    let mut others = BTreeSet::new();
    for relations in [to.expect("inbound failed"), from.expect("outbound failed")] {
        let relations: Vec<_> = relations.try_collect().await.expect("a relation");
        for relation in relations {
            let Element::Relation {
                in_node, out_node, ..
            } = relation.as_ref()
            else {
                panic!("not a relation: {relation:?}");
            };
            let other = if in_node == element {
                out_node
            } else {
                in_node
            };
            others.insert(identity(other));
        }
    }
    others
}

fn identity(reference: &ElementReference) -> (String, String) {
    let ElementReference {
        namespace,
        element_id,
    } = reference;
    (namespace.to_string(), element_id.to_string())
}

/// The elements that the join connects with the person.
async fn joined_with_the_person(subject: &impl ElementIndex) -> BTreeSet<String> {
    let person = ElementReference::new("source1", "person");
    let joined = joined_with(subject, &person).await;
    joined.into_iter().map(|(_, id)| id).collect()
}

/// The join of a person with the places that have the same key.
fn lives_in() -> IndexJoin {
    let key = |label: &str| QueryJoinKey {
        label: label.into(),
        property: "key".into(),
    };
    let join = QueryJoin {
        id: "LIVES_IN".into(),
        keys: vec![key("Person"), key("Place")],
    };
    IndexJoin {
        join: Arc::new(join),
        slots: vec![JOINED],
    }
}

/// A step can change one element more than once. Each change takes the element out of
/// the join that the change before it made, also when that one is of the same step.
pub async fn a_step_moves_a_node_between_joins(
    subject: &impl ElementIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    subject
        .set_joins(&[lives_in()])
        .await
        .expect("set_joins failed");

    session_control.begin().await.expect("begin failed");
    for place in ["a", "b", "c"] {
        let place = node("Place", place, Some(place));
        subject
            .set_element(&place, &vec![2])
            .await
            .expect("a place");
    }
    // The person is new in this step, and moves in it.
    for place in ["a", "b"] {
        let person = node("Person", "person", Some(place));
        subject.set_element(&person, &vec![0]).await.expect("moves");
        let joined = joined_with_the_person(subject).await;
        assert_eq!(joined, BTreeSet::from([place.to_owned()]));
    }
    session_control.commit().await.expect("commit failed");

    // From `b`, where an earlier step has left the person, and back to it.
    session_control.begin().await.expect("begin failed");
    for place in [
        Some("c"),
        Some("a"),
        Some("b"),
        None,
        Some("b"),
        Some("c"),
        None,
    ] {
        let person = node("Person", "person", place);
        subject.set_element(&person, &vec![0]).await.expect("moves");
        let joined = joined_with_the_person(subject).await;
        assert_eq!(joined, place.map(str::to_owned).into_iter().collect());
    }
    session_control.commit().await.expect("commit failed");
}

fn version(id: &str, effective_from: u64) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source1", id),
            labels: Arc::new([Arc::from("Thing")]),
            effective_from,
        },
        properties: ElementPropertyMap::new(),
    }
}

/// The identity of an element and the time of its version.
fn named(element: &Element) -> (String, u64) {
    let id = element.reference().element_id.to_string();
    (id, element.effective_from())
}

async fn all_named(elements: ElementStream) -> Vec<(String, u64)> {
    let elements: Vec<_> = elements.try_collect().await.expect("an element");
    elements.iter().map(|element| named(element)).collect()
}

async fn version_at(
    subject: &impl ElementArchiveIndex,
    id: &str,
    time: u64,
) -> Option<(String, u64)> {
    let reference = ElementReference::new("source1", id);
    let version = subject.get_element_as_at(&reference, time).await;
    version.expect("as at failed").map(|it| named(&it))
}

async fn versions(
    subject: &impl ElementArchiveIndex,
    id: &str,
    from: TimestampBound<u64>,
    to: u64,
) -> Vec<(String, u64)> {
    let reference = ElementReference::new("source1", id);
    let range = TimestampRange { from, to };
    let versions = subject.get_element_versions(&reference, range).await;
    all_named(versions.expect("versions failed")).await
}

/// The archive gives the versions of the element that it is asked for, and never one of
/// another element: also at a time before the first version, and for an element that has
/// none.
///
/// A store can keep the elements in any order, so each of them is asked for: all but one
/// have a neighbour before them, whose last version is later than their own first one.
pub async fn an_archive_keeps_the_elements_apart(
    subject: &(impl ElementIndex + ElementArchiveIndex),
    session_control: &Arc<dyn SessionControl>,
) {
    const ELEMENTS: u64 = 8;
    let id = |element: u64| format!("element{element}");
    let first = |element: u64| 1000 + element;
    let last = |element: u64| 2000 + element;

    session_control.begin().await.expect("begin failed");
    for time in [first, last] {
        for element in 0..ELEMENTS {
            let version = version(&id(element), time(element));
            subject.set_element(&version, &vec![0]).await.expect("set");
        }
    }

    // In the step that wrote the versions, and in a later one.
    for _ in 0..2 {
        for element in 0..ELEMENTS {
            let (id, first, last) = (id(element), first(element), last(element));
            let at_first = Some((id.clone(), first));
            let at_last = Some((id.clone(), last));
            assert_eq!(version_at(subject, &id, 0).await, None);
            assert_eq!(version_at(subject, &id, first - 1).await, None);
            assert_eq!(version_at(subject, &id, first).await, at_first);
            assert_eq!(version_at(subject, &id, last - 1).await, at_first);
            assert_eq!(version_at(subject, &id, last).await, at_last);
            assert_eq!(version_at(subject, &id, 9000).await, at_last);

            let both = vec![(id.clone(), first), (id.clone(), last)];
            for from in [0, first - 1, first, last - 1] {
                let from = TimestampBound::StartFromPrevious(from);
                assert_eq!(versions(subject, &id, from, 9000).await, both);
            }
            let from = TimestampBound::StartFromPrevious(9000);
            assert_eq!(versions(subject, &id, from, 9000).await, both[1..]);
            let from = TimestampBound::Included(first + 1);
            assert_eq!(versions(subject, &id, from, 9000).await, both[1..]);
            let from = TimestampBound::Included(0);
            assert_eq!(versions(subject, &id, from, first).await, both[..1]);
        }
        for element in 0..ELEMENTS {
            let id = format!("nothing{element}");
            assert_eq!(version_at(subject, &id, 9000).await, None);
            for from in [
                TimestampBound::Included(0),
                TimestampBound::StartFromPrevious(9000),
            ] {
                assert_eq!(versions(subject, &id, from, 9000).await, []);
            }
        }
        session_control.commit().await.expect("commit failed");
        session_control.begin().await.expect("begin failed");
    }
    session_control.commit().await.expect("commit failed");
}

/// The elements with these labels and a key: whether each can be read, by its identity
/// and by its slot, and then the elements of the slot of the nodes and of the join.
async fn seen(subject: &impl ElementIndex) -> (BTreeSet<String>, BTreeSet<String>) {
    let slot = subject.get_slot_elements(0).await.expect("slot failed");
    let of_the_slot: BTreeSet<_> = all_named(slot).await.into_iter().map(|it| it.0).collect();
    for id in ["person", "a", "b"] {
        let is_there = of_the_slot.contains(id);
        let reference = ElementReference::new("source1", id);
        let by_id = subject.get_element(&reference).await.expect("get failed");
        assert_eq!(by_id.is_some(), is_there, "{id}");
        let by_slot = subject.get_slot_element_by_ref(0, &reference).await;
        assert_eq!(by_slot.expect("get by slot failed").is_some(), is_there);
    }
    (of_the_slot, joined_with_the_person(subject).await)
}

fn names<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

/// A `clear` during a step is a part of the step: the step sees no element any longer,
/// neither a committed one nor one of its own, can store new ones, and an undone step
/// leaves every element as it was. Without an open session it is done at once.
pub async fn a_step_clears_the_elements(
    subject: &(impl ElementIndex + ElementArchiveIndex),
    session_control: &Arc<dyn SessionControl>,
) {
    let person = node("Person", "person", Some("k"));
    let place = |id: &str| node("Place", id, Some("k"));
    let nodes = vec![0];
    subject.set_joins(&[lives_in()]).await.expect("set_joins");
    session_control.begin().await.expect("begin failed");
    subject.set_element(&person, &nodes).await.expect("set");
    subject.set_element(&place("a"), &nodes).await.expect("set");
    session_control.commit().await.expect("commit failed");
    let before = (names(["person", "a"]), names(["a"]));

    for is_undone in [true, false] {
        session_control.begin().await.expect("begin failed");
        assert_eq!(seen(subject).await, before);
        subject.set_element(&place("b"), &nodes).await.expect("set");
        let both = (names(["person", "a", "b"]), names(["a", "b"]));
        assert_eq!(seen(subject).await, both);
        ElementIndex::clear(subject).await.expect("clear failed");
        assert_eq!(seen(subject).await, (names([]), names([])));
        // The past is another index.
        let past = version_at(subject, "person", 9000).await;
        assert_eq!(past, Some(("person".into(), 1000)));

        // The joins are still configured, and nothing of before is in them.
        subject.set_element(&person, &nodes).await.expect("set");
        assert_eq!(seen(subject).await, (names(["person"]), names([])));
        subject.set_element(&place("b"), &nodes).await.expect("set");
        let new = (names(["person", "b"]), names(["b"]));
        assert_eq!(seen(subject).await, new);
        if is_undone {
            session_control.rollback().expect("rollback failed");
        } else {
            session_control.commit().await.expect("commit failed");
            session_control.begin().await.expect("begin failed");
            assert_eq!(seen(subject).await, new);
            session_control.commit().await.expect("commit failed");
        }
    }

    ElementIndex::clear(subject).await.expect("clear failed");
    session_control.begin().await.expect("begin failed");
    assert_eq!(seen(subject).await, (names([]), names([])));
    session_control.commit().await.expect("commit failed");
}

/// As [`a_step_clears_the_elements`], for the versions of the archive.
pub async fn a_step_clears_the_archive(
    subject: &(impl ElementIndex + ElementArchiveIndex),
    session_control: &Arc<dyn SessionControl>,
) {
    async fn past(subject: &impl ElementArchiveIndex) -> Vec<u64> {
        let all = versions(subject, "thing", TimestampBound::Included(0), 9000).await;
        let last = version_at(subject, "thing", 9000).await;
        assert_eq!(all.last(), last.as_ref());
        all.into_iter().map(|(_, time)| time).collect()
    }
    let set = async |time| {
        let version = version("thing", time);
        subject.set_element(&version, &vec![0]).await.expect("set");
    };
    session_control.begin().await.expect("begin failed");
    set(1000).await;
    set(2000).await;
    session_control.commit().await.expect("commit failed");

    for is_undone in [true, false] {
        session_control.begin().await.expect("begin failed");
        set(3000).await;
        assert_eq!(past(subject).await, [1000, 2000, 3000]);
        ElementArchiveIndex::clear(subject).await.expect("clear");
        assert!(past(subject).await.is_empty());
        // The present is another index.
        let thing = ElementReference::new("source1", "thing");
        let present = subject.get_element(&thing).await.expect("get failed");
        assert_eq!(present.map(|it| it.effective_from()), Some(3000));
        set(4000).await;
        assert_eq!(past(subject).await, [4000]);
        if is_undone {
            session_control.rollback().expect("rollback failed");
        } else {
            session_control.commit().await.expect("commit failed");
        }
        session_control.begin().await.expect("begin failed");
        let left: &[u64] = if is_undone { &[1000, 2000] } else { &[4000] };
        assert_eq!(past(subject).await, left);
        session_control.commit().await.expect("commit failed");
    }

    ElementArchiveIndex::clear(subject).await.expect("clear");
    session_control.begin().await.expect("begin failed");
    assert!(past(subject).await.is_empty());
    session_control.commit().await.expect("commit failed");
}

/// The identities of [`JOINED_IDS`], one after the other.
fn joined_ids() -> impl Iterator<Item = ElementReference> {
    let ids = JOINED_IDS.into_iter().flatten();
    ids.map(|(namespace, id)| ElementReference::new(namespace, id))
}

/// A thing without a property, or a relation between two nodes.
fn element(
    reference: &ElementReference,
    effective_from: u64,
    ends: Option<[&ElementReference; 2]>,
) -> Element {
    let metadata = ElementMetadata {
        reference: reference.clone(),
        labels: Arc::new([Arc::from("Thing")]),
        effective_from,
    };
    let properties = ElementPropertyMap::new();
    match ends {
        None => Element::Node {
            metadata,
            properties,
        },
        Some([in_node, out_node]) => Element::Relation {
            metadata,
            in_node: in_node.clone(),
            out_node: out_node.clone(),
            properties,
        },
    }
}

/// The identities of the elements of a stream, each with its time.
async fn identities(
    elements: Result<ElementStream, IndexError>,
) -> BTreeSet<((String, String), u64)> {
    let elements = elements.expect("a stream").try_collect::<Vec<_>>().await;
    let elements = elements.expect("an element").into_iter();
    elements
        .map(|it| (identity(it.reference()), it.effective_from()))
        .collect()
}

/// The namespace and the id of an element are two parts of its identity. Two elements
/// are two, also when their parts join to one text: each has its own values, slots and
/// relations, and the deletion of one leaves the other.
pub async fn ids_that_join_to_one_text_name_two_elements(
    subject: &impl ElementIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let hub = ElementReference::new(HUB.0, HUB.1);
    // The relations with the hub have such identities too.
    let relation = |kind: &str, node: &ElementReference| {
        ElementReference::new(&format!("{kind}{}", node.namespace), &node.element_id)
    };
    let slot = |index: usize| 10 + index;
    let time = |index: usize| 1000 + index as u64;

    session_control.begin().await.expect("begin failed");
    let hub_node = element(&hub, 1, None);
    subject.set_element(&hub_node, &vec![0]).await.expect("set");
    for (index, id) in joined_ids().enumerate() {
        let node = element(&id, time(index), None);
        let to = element(&relation("to", &id), time(index), Some([&id, &hub]));
        let from = element(&relation("from", &id), time(index), Some([&hub, &id]));
        for (element, slot) in [(node, slot(index)), (to, JOINED), (from, JOINED)] {
            let stored = subject.set_element(&element, &vec![slot]).await;
            stored.expect("set failed");
        }
    }

    // In the step that wrote them, in a later one, and without the first of each pair.
    for round in 0..3 {
        if round == 2 {
            for id in joined_ids().step_by(2) {
                subject.delete_element(&id).await.expect("delete failed");
            }
        }
        for (index, id) in joined_ids().enumerate() {
            let is_there = round < 2 || index % 2 == 1;
            let expected = is_there.then(|| (identity(&id), time(index)));
            let found = |element: Option<Arc<Element>>| {
                element.map(|it| (identity(it.reference()), it.effective_from()))
            };
            let by_id = subject.get_element(&id).await.expect("get failed");
            assert_eq!(found(by_id), expected);
            let by_slot = subject.get_slot_element_by_ref(slot(index), &id).await;
            assert_eq!(found(by_slot.expect("get by slot failed")), expected);
            let of_the_slot = subject.get_slot_elements(slot(index)).await;
            let all = expected.into_iter().collect();
            assert_eq!(identities(of_the_slot).await, all);
            if is_there {
                let own = |kind| BTreeSet::from([(identity(&relation(kind, &id)), time(index))]);
                let to = subject.get_slot_elements_by_inbound(JOINED, &id).await;
                assert_eq!(identities(to).await, own("to"));
                let from = subject.get_slot_elements_by_outbound(JOINED, &id).await;
                assert_eq!(identities(from).await, own("from"));
            }
        }
        let all = |kind| {
            let ids = joined_ids().enumerate();
            ids.map(|(index, id)| (identity(&relation(kind, &id)), time(index)))
                .collect()
        };
        let to_hub = subject.get_slot_elements_by_outbound(JOINED, &hub).await;
        assert_eq!(identities(to_hub).await, all("to"));
        let from_hub = subject.get_slot_elements_by_inbound(JOINED, &hub).await;
        assert_eq!(identities(from_hub).await, all("from"));

        session_control.commit().await.expect("commit failed");
        session_control.begin().await.expect("begin failed");
    }
    session_control.commit().await.expect("commit failed");
}

/// As [`ids_that_join_to_one_text_name_two_elements`], for the versions of the archive.
pub async fn ids_that_join_to_one_text_have_their_own_versions(
    subject: &(impl ElementIndex + ElementArchiveIndex),
    session_control: &Arc<dyn SessionControl>,
) {
    let time = |index: usize| 1000 + index as u64;
    session_control.begin().await.expect("begin failed");
    for (index, id) in joined_ids().enumerate() {
        let node = element(&id, time(index), None);
        subject.set_element(&node, &vec![0]).await.expect("set");
    }
    // In the step that wrote the versions, and in a later one.
    for _ in 0..2 {
        for (index, id) in joined_ids().enumerate() {
            let range = TimestampRange {
                from: TimestampBound::Included(0),
                to: 9000,
            };
            let versions = subject.get_element_versions(&id, range).await;
            let own = BTreeSet::from([(identity(&id), time(index))]);
            assert_eq!(identities(versions).await, own);
        }
        session_control.commit().await.expect("commit failed");
        session_control.begin().await.expect("begin failed");
    }
    session_control.commit().await.expect("commit failed");
}

/// The label and the property of a join key are two parts of it, and so are the
/// namespace and the id of an element that has the key, however long they are: a node
/// joins the nodes with the other key of the join, and never itself.
pub async fn names_that_join_to_one_text_are_two_join_keys(
    subject: &impl ElementIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let key = |(label, property): (&str, &str)| QueryJoinKey {
        label: label.into(),
        property: property.into(),
    };
    let long = "s".repeat(257);
    for [first, second] in [[("ab", "c"), ("a", "bc")], [("a:b", "c"), ("a", "b:c")]] {
        let join = QueryJoin {
            id: "SAME".into(),
            keys: vec![key(first), key(second)],
        };
        let join = IndexJoin {
            join: Arc::new(join),
            slots: vec![JOINED],
        };
        subject.set_joins(&[join]).await.expect("set_joins failed");

        // The namespaces of the second and the third node differ by 256 bytes.
        let nodes = [
            (first, ElementReference::new("source1", "first")),
            (second, ElementReference::new(&long, "x")),
            (
                second,
                ElementReference::new("s", &format!("{}x", &long[1..])),
            ),
        ];
        session_control.begin().await.expect("begin failed");
        for ((label, property), reference) in &nodes {
            let mut properties = ElementPropertyMap::new();
            properties.insert(property, ElementValue::String("k".into()));
            let node = Element::Node {
                metadata: ElementMetadata {
                    reference: reference.clone(),
                    labels: Arc::new([Arc::from(*label)]),
                    effective_from: 1000,
                },
                properties,
            };
            subject.set_element(&node, &vec![0]).await.expect("set");
        }
        let [one, two, three] = nodes.map(|(_, reference)| reference);
        let others = BTreeSet::from([identity(&two), identity(&three)]);
        let only_one = BTreeSet::from([identity(&one)]);
        assert_eq!(joined_with(subject, &one).await, others);
        assert_eq!(joined_with(subject, &two).await, only_one);
        assert_eq!(joined_with(subject, &three).await, only_one);

        // The first node comes last now: it finds the others by the key that they left.
        subject.delete_element(&one).await.expect("delete failed");
        assert_eq!(joined_with(subject, &two).await, BTreeSet::new());
        let mut properties = ElementPropertyMap::new();
        properties.insert(first.1, ElementValue::String("k".into()));
        let node = Element::Node {
            metadata: ElementMetadata {
                reference: one.clone(),
                labels: Arc::new([Arc::from(first.0)]),
                effective_from: 2000,
            },
            properties,
        };
        subject.set_element(&node, &vec![0]).await.expect("set");
        assert_eq!(joined_with(subject, &one).await, others);
        for reference in [one, two, three] {
            subject.delete_element(&reference).await.expect("delete");
        }
        session_control.commit().await.expect("commit failed");
    }
}

/// Two nodes are joined exactly when the values of their keys are equal: an object by
/// its names and values, in any order and at any depth, and a number by its value.
pub async fn a_join_compares_whole_values(
    subject: &impl ElementIndex,
    session_control: &Arc<dyn SessionControl>,
) {
    let mut probes = vec![
        (json!(0.0), json!(-0.0), true),
        (json!(1.5), json!(-1.5), false),
        (json!(["ab", "c"]), json!(["a", "bc"]), false),
        (json!([["a"], "b"]), json!([["a", "b"]]), false),
    ];
    // An object has no order. A store can have one for it by chance, so there are many.
    for number in 0..16 {
        let [a, b, c] = ["a", "b", "c"].map(|name| format!("{name}{number}"));
        let object = json!({ &a: 1, &b: 2, &c: { &a: 3, &b: 4 } });
        probes.push((object.clone(), object, true));
        probes.push((json!({ &a: { &b: 1 } }), json!({ &a: {}, &b: 1 }), false));
    }

    let with_key = |label: &str, id: &str, key: &Value| {
        let mut node = node(label, id, None);
        if let Element::Node { properties, .. } = &mut node {
            *properties = ElementPropertyMap::from(json!({ "key": key }));
        }
        node
    };
    subject.set_joins(&[lives_in()]).await.expect("set_joins");
    for (person, place, is_equal) in probes {
        let context = format!("{person} and {place}");
        session_control.begin().await.expect("begin failed");
        let person = with_key("Person", "person", &person);
        subject.set_element(&person, &vec![0]).await.expect("set");
        let place = with_key("Place", "a", &place);
        subject.set_element(&place, &vec![2]).await.expect("set");
        let expected = if is_equal { names(["a"]) } else { names([]) };
        assert_eq!(joined_with_the_person(subject).await, expected, "{context}");
        for element in [person, place] {
            let deleted = subject.delete_element(element.reference()).await;
            deleted.expect("delete failed");
        }
        session_control.commit().await.expect("commit failed");
    }
}

/// An element has one version for each time: a later write with the time of a version
/// takes the place of the version, whether that one is of the same step or of an earlier
/// one, and an undone step leaves the version that it replaced.
pub async fn an_archive_has_one_version_for_each_time(
    subject: &(impl ElementIndex + ElementArchiveIndex),
    session_control: &Arc<dyn SessionControl>,
) {
    fn named(element: &Element) -> (u64, Option<ElementValue>) {
        let (Element::Node { properties, .. } | Element::Relation { properties, .. }) = element;
        let value = properties.get("value").cloned();
        (element.effective_from(), value)
    }
    let set = async |time, value: i64| {
        // The names have no order, so a store can write one element in many ways.
        let properties = json!({ "value": value, "a": 1, "b": 2, "c": 3, "d": 4 });
        let mut thing = version("thing", time);
        if let Element::Node { properties: it, .. } = &mut thing {
            *it = ElementPropertyMap::from(properties);
        }
        subject.set_element(&thing, &vec![0]).await.expect("set");
    };
    let check = async |expected: &[(u64, i64)]| {
        let thing = ElementReference::new("source1", "thing");
        let expected: Vec<_> = expected
            .iter()
            .map(|(time, value)| (*time, Some(ElementValue::Integer(*value))))
            .collect();
        let range = TimestampRange {
            from: TimestampBound::Included(0),
            to: 9000,
        };
        let versions = subject.get_element_versions(&thing, range).await;
        let versions = versions.expect("versions failed").try_collect::<Vec<_>>();
        let versions = versions.await.expect("a version");
        let versions: Vec<_> = versions.iter().map(|it| named(it)).collect();
        assert_eq!(versions, expected);
        for version in expected {
            for time in [version.0, version.0 + 1] {
                let found = subject.get_element_as_at(&thing, time).await;
                let found = found.expect("as at failed").map(|it| named(&it));
                assert_eq!(found.as_ref(), Some(&version));
            }
        }
    };

    session_control.begin().await.expect("begin failed");
    set(1000, 1).await;
    set(1000, 2).await;
    set(2000, 3).await;
    check(&[(1000, 2), (2000, 3)]).await;
    session_control.commit().await.expect("commit failed");

    for is_undone in [true, false] {
        session_control.begin().await.expect("begin failed");
        check(&[(1000, 2), (2000, 3)]).await;
        // Equal to the version that it replaces, and then not.
        for value in [3, 4, 5] {
            set(2000, value).await;
            check(&[(1000, 2), (2000, value)]).await;
        }
        set(1000, 6).await;
        check(&[(1000, 6), (2000, 5)]).await;
        if is_undone {
            session_control.rollback().expect("rollback failed");
        } else {
            session_control.commit().await.expect("commit failed");
        }
    }

    session_control.begin().await.expect("begin failed");
    check(&[(1000, 6), (2000, 5)]).await;
    ElementArchiveIndex::clear(subject).await.expect("clear");
    set(1000, 7).await;
    set(1000, 8).await;
    check(&[(1000, 8)]).await;
    session_control.commit().await.expect("commit failed");
    session_control.begin().await.expect("begin failed");
    check(&[(1000, 8)]).await;
    session_control.commit().await.expect("commit failed");
}
