// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Held conditions (`drasi.trueFor`): the clock runs from when the
//! condition became true, and only a false evaluation, or the element
//! leaving, resets it.

#![allow(clippy::unwrap_used)]

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

use serde_json::json;

use drasi_core::{
    evaluation::{
        context::QueryPartEvaluationContext, functions::FunctionRegistry,
        variable_value::VariableValue,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::{AutoFutureQueueConsumer, ContinuousQuery, QueryBuilder},
};
use drasi_functions_cypher::CypherFunctionSet;
use drasi_query_cypher::CypherParser;

use super::{contains_data, IGNORED_ROW_SIGNATURE};
use crate::QueryTestConfig;

const QUERY: &str = "
    MATCH (n:Item)
    WHERE drasi.trueFor(n.x > 0, duration({ seconds: 10 }))
    RETURN n.id AS id
";

/// 2020-01-01T00:00:00Z.
const START: u64 = 1_577_836_800_000;
const SECOND: u64 = 1000;
/// How long to wait for a result that is due.
const DUE: std::time::Duration = std::time::Duration::from_secs(5);
/// How long to watch for a result that must not come.
const QUIET: std::time::Duration = std::time::Duration::from_millis(500);

struct Held {
    query: Arc<ContinuousQuery>,
    futures: Arc<AutoFutureQueueConsumer>,
    now: Arc<AtomicU64>,
}

impl Held {
    async fn new(config: &(impl QueryTestConfig + Send)) -> Self {
        let function_registry = Arc::new(FunctionRegistry::new()).with_cypher_function_set();
        let parser = Arc::new(CypherParser::new(function_registry.clone()));
        let builder = QueryBuilder::new(QUERY, parser).with_function_registry(function_registry);
        let query = Arc::new(config.config_query(builder).await.build().await);
        let now = Arc::new(AtomicU64::new(START));
        let futures =
            Arc::new(AutoFutureQueueConsumer::new(query.clone()).with_now_override(now.clone()));
        query.set_future_consumer(futures.clone()).await;
        Self {
            query,
            futures,
            now,
        }
    }

    /// Applies `change` at `START + seconds`.
    async fn change(&self, seconds: u64, change: SourceChange) -> Vec<QueryPartEvaluationContext> {
        self.now.store(START + seconds * SECOND, Ordering::Relaxed);
        self.query.process_source_change(change).await.unwrap()
    }

    /// Moves the clock to `START + seconds` and returns the results that
    /// come due, if any arrive within `wait`.
    async fn at(
        &self,
        seconds: u64,
        wait: std::time::Duration,
    ) -> Option<Vec<QueryPartEvaluationContext>> {
        self.now.store(START + seconds * SECOND, Ordering::Relaxed);
        self.futures.recv(wait).await
    }
}

fn item(id: &str, seconds: u64, properties: serde_json::Value) -> Element {
    Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("test", id),
            labels: Arc::new([Arc::from("Item")]),
            effective_from: START + seconds * SECOND,
        },
        properties: ElementPropertyMap::from(properties),
    }
}

fn insert(id: &str, seconds: u64, x: i64) -> SourceChange {
    SourceChange::Insert {
        element: item(id, seconds, json!({ "id": id, "x": x })),
    }
}

fn update(id: &str, seconds: u64, properties: serde_json::Value) -> SourceChange {
    SourceChange::update(item(id, seconds, properties))
}

fn delete(id: &str, seconds: u64) -> SourceChange {
    SourceChange::Delete {
        metadata: ElementMetadata {
            reference: ElementReference::new("test", id),
            labels: Arc::new([Arc::from("Item")]),
            effective_from: START + seconds * SECOND,
        },
    }
}

fn adding(id: &str) -> QueryPartEvaluationContext {
    let mut after = std::collections::BTreeMap::new();
    after.insert("id".to_string().into(), VariableValue::from(json!(id)));
    QueryPartEvaluationContext::Adding {
        after,
        row_signature: IGNORED_ROW_SIGNATURE,
    }
}

fn removing(id: &str) -> QueryPartEvaluationContext {
    let mut before = std::collections::BTreeMap::new();
    before.insert("id".to_string().into(), VariableValue::from(json!(id)));
    QueryPartEvaluationContext::Removing {
        before,
        row_signature: IGNORED_ROW_SIGNATURE,
    }
}

/// An update that keeps the condition true keeps the time it became true:
/// the row comes 10 seconds after the condition did, not 10 seconds after
/// the update, and a later such update leaves the row in place.
pub async fn an_update_that_keeps_the_condition_true_keeps_its_clock(
    config: &(impl QueryTestConfig + Send),
) {
    let held = Held::new(config).await;

    assert_eq!(held.change(0, insert("a", 0, 1)).await, vec![]);
    let result = held.change(5, update("a", 5, json!({ "y": 1 }))).await;
    assert!(result.is_empty(), "{result:?}");

    let result = held.at(10, DUE).await;
    assert!(
        result
            .as_ref()
            .is_some_and(|result| contains_data(result, &adding("a"))),
        "the row comes 10 seconds after the condition became true: {result:?}"
    );

    let result = held.change(12, update("a", 12, json!({ "y": 2 }))).await;
    assert!(
        !contains_data(&result, &removing("a")),
        "an update that keeps the condition true keeps the row: {result:?}"
    );
    let result = held.at(22, QUIET).await;
    assert!(
        result.is_none(),
        "the row is not added again later: {result:?}"
    );
}

/// A false evaluation resets the clock, and so does the element leaving:
/// a deleted element leaves no time behind for one that comes back.
pub async fn a_false_evaluation_or_a_delete_resets_the_clock(
    config: &(impl QueryTestConfig + Send),
) {
    let held = Held::new(config).await;

    assert_eq!(held.change(0, insert("b", 0, 1)).await, vec![]);
    assert_eq!(
        held.change(5, update("b", 5, json!({ "x": 0 }))).await,
        vec![]
    );
    assert_eq!(
        held.change(6, update("b", 6, json!({ "x": 1 }))).await,
        vec![]
    );
    let result = held.at(10, QUIET).await;
    assert!(result.is_none(), "the clock restarted at 6: {result:?}");
    let result = held.at(16, DUE).await;
    assert!(
        result
            .as_ref()
            .is_some_and(|result| contains_data(result, &adding("b"))),
        "the row comes 10 seconds after the condition became true again: {result:?}"
    );

    let result = held.change(20, delete("b", 20)).await;
    assert!(contains_data(&result, &removing("b")), "{result:?}");
    assert_eq!(held.change(21, insert("b", 21, 1)).await, vec![]);
    let result = held.at(30, QUIET).await;
    assert!(result.is_none(), "the clock restarted at 21: {result:?}");
    let result = held.at(31, DUE).await;
    assert!(
        result
            .as_ref()
            .is_some_and(|result| contains_data(result, &adding("b"))),
        "{result:?}"
    );
}
