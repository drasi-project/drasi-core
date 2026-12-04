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

use super::*;
use drasi_core::in_memory_index::in_memory_element_index::InMemoryElementIndex;

fn node(source: &str, id: &str, value: i64) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, id),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 123,
        },
        properties: ElementPropertyMap::from(serde_json::json!({"value": value})),
    }
}

#[tokio::test]
async fn values_and_elements_are_isolated_by_step_and_storage_kind() {
    let index = InMemoryElementIndex::new();
    let first_id = crate::test_fixtures::component_id(451);
    let second_id = crate::test_fixtures::component_id(768);
    let first = TransactionContext::new(
        &first_id,
        &index,
        StreamId::try_new("first/out").unwrap(),
        1,
    );
    let second = TransactionContext::new(
        &second_id,
        &index,
        StreamId::try_new("second/out").unwrap(),
        1,
    );
    for (context, value) in [(&first, 11), (&second, 22)] {
        assert_eq!(context.get("same-key").await.unwrap(), None);
        context
            .put("same-key", ElementValue::Integer(value))
            .await
            .unwrap();
        context
            .put_element(&node("values", "same-key", value + 1))
            .await
            .unwrap();
    }
    let reference = ElementReference::new("values", "same-key");
    assert_eq!(
        first.get("same-key").await.unwrap(),
        Some(ElementValue::Integer(11))
    );
    assert_eq!(
        second.get("same-key").await.unwrap(),
        Some(ElementValue::Integer(22))
    );
    assert_eq!(
        *first.get_element(&reference).await.unwrap().unwrap(),
        node("values", "same-key", 12)
    );
    assert_eq!(
        *second.get_element(&reference).await.unwrap().unwrap(),
        node("values", "same-key", 23)
    );
    first.remove("same-key").await.unwrap();
    first.remove_element(&reference).await.unwrap();
    first.remove("same-key").await.unwrap();
    first.remove_element(&reference).await.unwrap();
    assert_eq!(first.get("same-key").await.unwrap(), None);
    assert!(first.get_element(&reference).await.unwrap().is_none());
    assert_eq!(
        second.get("same-key").await.unwrap(),
        Some(ElementValue::Integer(22))
    );
    assert_eq!(
        *second.get_element(&reference).await.unwrap().unwrap(),
        node("values", "same-key", 23)
    );
}

#[tokio::test]
async fn relation_endpoints_and_source_names_roundtrip_without_cross_step_aliases() {
    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(769);
    let context = TransactionContext::new(
        &step,
        &index,
        StreamId::try_new("relations/out").unwrap(),
        1,
    );
    let relation = Element::Relation {
        metadata: ElementMetadata {
            reference: ElementReference::new("source/\u{00e9}", "relation"),
            labels: Arc::from([Arc::from("CONNECTS")]),
            effective_from: 7,
        },
        in_node: ElementReference::new("source/a", "same"),
        out_node: ElementReference::new("736f757263652f61", "same"),
        properties: ElementPropertyMap::from(serde_json::json!({"weight": 42})),
    };
    context.put_element(&relation).await.unwrap();
    assert_eq!(
        *context
            .get_element(relation.reference())
            .await
            .unwrap()
            .unwrap(),
        relation
    );
    for (source, value) in [("source/a", 1), ("736f757263652f61", 2), ("source/\u{00e9}", 3)] {
        let element = node(source, "same", value);
        context.put_element(&element).await.unwrap();
        assert_eq!(
            *context
                .get_element(element.reference())
                .await
                .unwrap()
                .unwrap(),
            element
        );
    }
    context
        .remove_element(&ElementReference::new("source/a", "same"))
        .await
        .unwrap();
    assert!(context
        .get_element(&ElementReference::new("736f757263652f61", "same"))
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        *context
            .get_element(relation.reference())
            .await
            .unwrap()
            .unwrap(),
        relation
    );
}

#[tokio::test]
async fn empty_keys_and_unsupported_index_operations_fail_without_erasing_state() {
    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(770);
    let context = TransactionContext::new(&step, &index, StreamId::try_new("step/out").unwrap(), 1);
    context
        .put("keep", ElementValue::Integer(42))
        .await
        .unwrap();
    assert!(context.get("").await.is_err());
    assert!(context.put("", ElementValue::Null).await.is_err());
    assert!(context.remove("").await.is_err());
    assert!(matches!(
        context.middleware_index().clear().await,
        Err(IndexError::NotSupported)
    ));
    let reference = ElementReference::new("source", "node");
    assert!(matches!(
        context
            .middleware_index()
            .get_slot_elements_by_inbound(0, &reference)
            .await,
        Err(IndexError::NotSupported)
    ));
    assert!(matches!(
        context
            .middleware_index()
            .get_slot_elements_by_outbound(0, &reference)
            .await,
        Err(IndexError::NotSupported)
    ));
    assert_eq!(
        context.get("keep").await.unwrap(),
        Some(ElementValue::Integer(42))
    );
}

#[tokio::test]
async fn join_reconfiguration_error_fences_the_transaction_even_when_ignored() {
    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(770);
    let context = TransactionContext::new(&step, &index, StreamId::try_new("step/out").unwrap(), 1);
    assert!(context.validate().is_ok());
    assert!(matches!(
        context.middleware_index().set_joins(&[]).await,
        Err(IndexError::NotSupported)
    ));
    assert!(context.validate().is_err());
}

#[test]
fn derive_retains_input_ordering_unless_explicit_and_finish_preserves_output_ordering() {
    use crate::graph::{ChangeOrdering, GraphChangeCodec};
    use drasi_core::models::SourceChange;

    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(770);
    let stream = StreamId::try_new("transaction/step/out").unwrap();
    let context = TransactionContext::new(&step, &index, stream, 41);
    let source = |ordering| {
        let encoded = GraphChangeCodec::encode_change(
            SourceChange::Insert {
                element: node("source", "one", 9),
            },
            StreamId::try_new("source/out").unwrap(),
            7,
            chrono::DateTime::from_timestamp_millis(1_000),
        )
        .unwrap();
        ChangeEnvelope::new(
            encoded.id().clone(),
            encoded.changes().clone(),
            encoded.system().as_ref().clone().with_ordering(ordering),
        )
    };
    for ordering in [ChangeOrdering::EventTime, ChangeOrdering::ProducerSequence] {
        let input = source(ordering);
        let output = context.derive(&input, input.changes().clone()).unwrap();
        assert_eq!(output.system().ordering(), ordering);
        assert_eq!(output.lineage().unwrap().system().ordering(), ordering);
        let finished = context.finish(input.clone()).unwrap();
        assert_eq!(finished.system().ordering(), ordering);
    }
    let input = source(ChangeOrdering::EventTime);
    let chosen = context
        .derive_with_ordering(
            &input,
            input.changes().clone(),
            None,
            ChangeOrdering::ProducerSequence,
        )
        .unwrap();
    assert_eq!(chosen.system().ordering(), ChangeOrdering::ProducerSequence);
    assert_eq!(
        chosen.lineage().unwrap().system().ordering(),
        ChangeOrdering::EventTime
    );
    let finished = context.finish(chosen.clone()).unwrap();
    assert_eq!(
        finished.system().ordering(),
        ChangeOrdering::ProducerSequence
    );
}

#[test]
fn corrupt_or_foreign_element_namespaces_are_not_exposed_as_valid_step_state() {
    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(770);
    let context = TransactionContext::new(&step, &index, StreamId::try_new("step/out").unwrap(), 1);
    for suffix in ["z0", "0", "ff"] {
        let corrupt = node(
            &format!("{}elements/{suffix}", context.elements.prefix),
            "key",
            1,
        );
        assert!(context.elements.decode(&corrupt).is_err(), "{suffix}");
    }
    assert!(context
        .elements
        .decode(&node("another-step/elements/61", "key", 1))
        .is_err());
}

#[test]
fn intermediate_identity_preserves_time_position_annotations_and_lineage() {
    use crate::graph::{ContextEntry, ContextValue, GraphChangeCodec};
    use drasi_core::models::SourceChange;

    let index = InMemoryElementIndex::new();
    let step = crate::test_fixtures::component_id(770);
    let stream = StreamId::try_new("transaction/step/out").unwrap();
    let context = TransactionContext::new(&step, &index, stream.clone(), 41);
    let timestamp = chrono::DateTime::from_timestamp_millis(1_000).unwrap();
    let changes = GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: node("source", "one", 9),
        },
        StreamId::try_new("source/out").unwrap(),
        7,
        Some(timestamp),
    )
    .unwrap();
    let mut input = ChangeEnvelope::new(
        changes.id().clone(),
        changes.changes().clone(),
        changes
            .system()
            .as_ref()
            .clone()
            .with_source_position(bytes::Bytes::from_static(b"\0position"))
            .with_control(
                crate::graph::ControlMessage::try_new(
                    "test.control",
                    bytes::Bytes::from_static(b"control"),
                )
                .unwrap(),
            ),
    );
    let annotation = ContextEntry::try_new(
        crate::test_fixtures::component_id(77),
        "trace",
        ContextValue::String("retained".into()),
    )
    .unwrap();
    input.append_annotation(annotation.clone()).unwrap();
    let output = context.derive(&input, input.changes().clone()).unwrap();
    assert!(output.system().control().is_none());
    assert_eq!(
        output.lineage().unwrap().system().control(),
        input.system().control()
    );
    let forwarded = context.finish(input.clone()).unwrap();
    assert_eq!(forwarded.system().control(), input.system().control());
    let explicit = context
        .derive_with_control(
            &input,
            input.changes().clone(),
            input.system().control().cloned(),
        )
        .unwrap();
    assert_eq!(explicit.system().control(), input.system().control());
    assert_eq!(output.id(), &emission_id(&stream, 41).unwrap());
    assert_eq!(output.system().sequence(), 41);
    assert_eq!(output.system().timestamp(), Some(timestamp));
    assert_eq!(
        output.system().source_position(),
        input.system().source_position()
    );
    assert_eq!(
        output.context().entries().collect::<Vec<_>>(),
        vec![annotation]
    );
    assert_eq!(output.lineage().unwrap().envelope_id(), input.id());
    assert_eq!(output.changes().operations(), input.changes().operations());
    assert_ne!(output.changes().id(), input.changes().id());
    let finished = context.finish(output.clone()).unwrap();
    assert_eq!(finished.id(), output.id());
    assert_eq!(finished.lineage().unwrap().envelope_id(), input.id());
    assert_eq!(input.system().sequence(), 7);
}
