// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A step of a query that is cut half way, over the in-memory indexes.
//!
//! The example: `orders` is a source and `big-orders` is a query over it. The
//! step that handles order 7 fails, or is dropped, and the same change comes
//! again.

use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};

use async_trait::async_trait;
use drasi_query_cypher::CypherParser;
use ordered_float::OrderedFloat;
use serde_json::json;
use tokio::sync::Notify;

use super::{
    in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
    in_memory_result_index::InMemoryResultIndex, in_memory_session::InMemorySessionControl,
};
use crate::{
    evaluation::{
        context::QueryPartEvaluationContext,
        functions::{
            aggregation::{Count, Min, Sum, ValueAccumulator},
            Function, FunctionRegistry,
        },
    },
    interface::{
        AccumulatorIndex, ElementIndex, ElementStream, IndexError, IndexJoin, LazySortedSetStore,
        NoOpSessionControl, ResultIndex, ResultKey, ResultOwner, ResultSequence,
        ResultSequenceCounter, SessionControl,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::{ContinuousQuery, QueryBuilder},
};

const BIG_ORDERS: &str = "MATCH (o:Order) WHERE o.total >= 100 RETURN o.id AS id, o.total AS total";
const BIG_ORDERS_BY_CUSTOMER: &str = "MATCH (o:Order) WHERE o.total >= 100 \
     RETURN o.customer AS customer, count(o) AS orders, sum(o.total) AS total, min(o.total) AS least";

/// How the armed call ends the step.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cut {
    /// The index call fails, and with it the step.
    Fails,
    /// The index call never returns, and the caller drops the step.
    Hangs,
}

/// Cuts a step at one chosen call into the indexes.
#[derive(Default)]
struct Scissors {
    calls_left: AtomicUsize,
    hangs: AtomicBool,
    hung: Notify,
}

impl Scissors {
    /// Cuts at the `call`th call from now, counted from 1; 0 never cuts.
    fn arm(&self, call: usize, cut: Cut) {
        self.hangs.store(cut == Cut::Hangs, Ordering::SeqCst);
        self.calls_left.store(call, Ordering::SeqCst);
    }

    fn is_armed(&self) -> bool {
        self.calls_left.load(Ordering::SeqCst) > 0
    }

    async fn pass(&self) -> Result<(), IndexError> {
        match self.calls_left.load(Ordering::SeqCst) {
            0 => Ok(()),
            left => {
                self.calls_left.store(left - 1, Ordering::SeqCst);
                if left > 1 {
                    Ok(())
                } else if self.hangs.load(Ordering::SeqCst) {
                    self.hung.notify_one();
                    std::future::pending().await
                } else {
                    Err(IndexError::IoError)
                }
            }
        }
    }
}

/// An index that a step can be cut at: the call that cuts does nothing.
struct Cuttable<T> {
    inner: Arc<T>,
    scissors: Arc<Scissors>,
}

#[async_trait]
impl ElementIndex for Cuttable<InMemoryElementIndex> {
    async fn get_element(
        &self,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.scissors.pass().await?;
        self.inner.get_element(element_ref).await
    }

    async fn set_element(
        &self,
        element: &Element,
        slot_affinity: &Vec<usize>,
    ) -> Result<(), IndexError> {
        self.scissors.pass().await?;
        self.inner.set_element(element, slot_affinity).await
    }

    async fn delete_element(&self, element_ref: &ElementReference) -> Result<(), IndexError> {
        self.scissors.pass().await?;
        self.inner.delete_element(element_ref).await
    }

    async fn get_slot_element_by_ref(
        &self,
        slot: usize,
        element_ref: &ElementReference,
    ) -> Result<Option<Arc<Element>>, IndexError> {
        self.scissors.pass().await?;
        self.inner.get_slot_element_by_ref(slot, element_ref).await
    }

    async fn get_slot_elements(&self, slot: usize) -> Result<ElementStream, IndexError> {
        self.scissors.pass().await?;
        self.inner.get_slot_elements(slot).await
    }

    async fn get_slot_elements_by_inbound(
        &self,
        slot: usize,
        inbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        self.scissors.pass().await?;
        self.inner
            .get_slot_elements_by_inbound(slot, inbound_ref)
            .await
    }

    async fn get_slot_elements_by_outbound(
        &self,
        slot: usize,
        outbound_ref: &ElementReference,
    ) -> Result<ElementStream, IndexError> {
        self.scissors.pass().await?;
        self.inner
            .get_slot_elements_by_outbound(slot, outbound_ref)
            .await
    }

    async fn clear(&self) -> Result<(), IndexError> {
        ElementIndex::clear(self.inner.as_ref()).await
    }

    async fn set_joins(&self, joins: &[IndexJoin]) -> Result<(), IndexError> {
        self.inner.set_joins(joins).await
    }
}

#[async_trait]
impl AccumulatorIndex for Cuttable<InMemoryResultIndex> {
    async fn clear(&self) -> Result<(), IndexError> {
        self.inner.clear().await
    }

    async fn get(
        &self,
        key: &ResultKey,
        owner: &ResultOwner,
    ) -> Result<Option<ValueAccumulator>, IndexError> {
        self.scissors.pass().await?;
        self.inner.get(key, owner).await
    }

    async fn set(
        &self,
        key: ResultKey,
        owner: ResultOwner,
        value: Option<ValueAccumulator>,
    ) -> Result<(), IndexError> {
        self.scissors.pass().await?;
        self.inner.set(key, owner, value).await
    }
}

#[async_trait]
impl LazySortedSetStore for Cuttable<InMemoryResultIndex> {
    async fn get_next(
        &self,
        set_id: u64,
        value: Option<OrderedFloat<f64>>,
    ) -> Result<Option<(OrderedFloat<f64>, isize)>, IndexError> {
        self.scissors.pass().await?;
        self.inner.get_next(set_id, value).await
    }

    async fn get_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
    ) -> Result<isize, IndexError> {
        self.scissors.pass().await?;
        self.inner.get_value_count(set_id, value).await
    }

    async fn increment_value_count(
        &self,
        set_id: u64,
        value: OrderedFloat<f64>,
        delta: isize,
    ) -> Result<(), IndexError> {
        self.scissors.pass().await?;
        self.inner.increment_value_count(set_id, value, delta).await
    }
}

#[async_trait]
impl ResultSequenceCounter for Cuttable<InMemoryResultIndex> {
    async fn apply_sequence(
        &self,
        sequence: u64,
        source_change_id: &str,
    ) -> Result<(), IndexError> {
        self.inner.apply_sequence(sequence, source_change_id).await
    }

    async fn sequence(&self) -> Result<ResultSequence, IndexError> {
        self.inner.sequence().await
    }
}

impl ResultIndex for Cuttable<InMemoryResultIndex> {}

struct Subject {
    query: ContinuousQuery,
    scissors: Arc<Scissors>,
}

impl Subject {
    async fn build(text: &str, with_session: bool) -> Self {
        let elements = Arc::new(InMemoryElementIndex::new());
        let results = Arc::new(InMemoryResultIndex::new());
        let futures = Arc::new(InMemoryFutureQueue::new());
        let session_control: Arc<dyn SessionControl> = if with_session {
            Arc::new(InMemorySessionControl::new(
                elements.clone(),
                results.clone(),
                futures.clone(),
            ))
        } else {
            Arc::new(NoOpSessionControl)
        };
        Self::new(text, elements, results, futures, session_control).await
    }

    async fn new(
        text: &str,
        elements: Arc<InMemoryElementIndex>,
        results: Arc<InMemoryResultIndex>,
        futures: Arc<InMemoryFutureQueue>,
        session_control: Arc<dyn SessionControl>,
    ) -> Self {
        let functions = Arc::new(FunctionRegistry::new());
        functions.register_function("count", Function::Aggregating(Arc::new(Count {})));
        functions.register_function("sum", Function::Aggregating(Arc::new(Sum {})));
        functions.register_function("min", Function::Aggregating(Arc::new(Min {})));
        let scissors = Arc::new(Scissors::default());
        let query = QueryBuilder::new(text, Arc::new(CypherParser::new(functions.clone())))
            .with_function_registry(functions)
            .with_element_index(Arc::new(Cuttable {
                inner: elements,
                scissors: scissors.clone(),
            }))
            .with_result_index(Arc::new(Cuttable {
                inner: results,
                scissors: scissors.clone(),
            }))
            .with_future_queue(futures)
            .with_session_control(session_control)
            .build()
            .await;
        Self { query, scissors }
    }

    /// One whole step; returns its result rows in a fixed order.
    async fn step(&self, change: SourceChange) -> Vec<String> {
        rows(&self.query.process_source_change(change).await.unwrap())
    }

    /// Cuts the step at its `call`th index call. Returns `false` when the step
    /// made fewer calls and so came to its end.
    async fn cut_step(&self, change: SourceChange, call: usize, cut: Cut) -> bool {
        self.scissors.arm(call, cut);
        let outcome = tokio::select! {
            outcome = self.query.process_source_change(change) => Some(outcome),
            () = self.scissors.hung.notified() => None,
        };
        let was_cut = !self.scissors.is_armed();
        self.scissors.arm(0, cut);
        if let Some(outcome) = outcome {
            assert_eq!(outcome.is_err(), was_cut);
        } else {
            assert!(was_cut && cut == Cut::Hangs);
        }
        was_cut
    }

    /// The evaluation comes to its end and the rest of the step fails.
    async fn fail_after_evaluation(&self, change: SourceChange) {
        self.query
            .process_source_change_with_hook(change, |rows| {
                assert!(!rows.is_empty());
                async { Err(IndexError::IoError) }
            })
            .await
            .unwrap_err();
    }
}

fn rows(results: &[QueryPartEvaluationContext]) -> Vec<String> {
    let mut rows: Vec<_> = results.iter().map(|row| format!("{row:?}")).collect();
    rows.sort();
    rows
}

fn metadata(id: u64, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("orders", &id.to_string()),
        labels: Arc::from([Arc::from("Order")]),
        effective_from: time,
    }
}

fn order(id: u64, time: u64, total: i64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: metadata(id, time),
            properties: ElementPropertyMap::from(
                json!({"id": id, "customer": "ann", "total": total}),
            ),
        },
    }
}

fn delete(id: u64, time: u64) -> SourceChange {
    SourceChange::Delete {
        metadata: metadata(id, time),
    }
}

/// Why the session exists: order 7 is in the index already, so the engine
/// takes the same change for one that it handled, and the row never leaves.
#[tokio::test]
async fn without_a_session_the_row_of_a_failed_step_is_lost() {
    let subject = Subject::build(BIG_ORDERS, false).await;
    subject.fail_after_evaluation(order(7, 1000, 150)).await;
    assert!(subject.step(order(7, 1000, 150)).await.is_empty());
}

#[tokio::test]
async fn with_a_session_the_row_of_a_failed_step_comes_once() {
    let uncut = Subject::build(BIG_ORDERS, true).await;
    let expected = uncut.step(order(7, 1000, 150)).await;
    assert_eq!(expected.len(), 1);

    let subject = Subject::build(BIG_ORDERS, true).await;
    subject.fail_after_evaluation(order(7, 1000, 150)).await;
    assert_eq!(subject.step(order(7, 1000, 150)).await, expected);
    assert!(subject.step(order(7, 1000, 150)).await.is_empty());
}

/// Cuts one step after another at each of its index calls. The same change
/// then gives the rows of an uncut step, and so does every step after it.
#[tokio::test]
async fn a_step_cut_at_any_index_call_gives_the_same_rows_when_it_comes_again() {
    let steps = [
        order(6, 1000, 200),
        order(7, 1001, 150),
        order(7, 1002, 300),
        order(8, 1003, 100),
        order(7, 1004, 50),
        delete(6, 1005),
        delete(8, 1006),
    ];
    for text in [BIG_ORDERS, BIG_ORDERS_BY_CUSTOMER] {
        let uncut = Subject::build(text, true).await;
        let mut expected = Vec::new();
        for step in &steps {
            expected.push(uncut.step(step.clone()).await);
        }
        for cut in [Cut::Fails, Cut::Hangs] {
            for cut_at in 0..steps.len() {
                for call in 1.. {
                    let subject = Subject::build(text, true).await;
                    let mut was_cut = false;
                    for (at, (step, expected)) in steps.iter().zip(&expected).enumerate() {
                        if at == cut_at {
                            was_cut = subject.cut_step(step.clone(), call, cut).await;
                            if !was_cut {
                                break;
                            }
                        }
                        assert_eq!(
                            &subject.step(step.clone()).await,
                            expected,
                            "{text}: step {cut_at} {cut:?} at call {call}, then step {at}"
                        );
                    }
                    if !was_cut {
                        assert!(call > 2, "a step makes several index calls");
                        break;
                    }
                }
            }
        }
    }
}
