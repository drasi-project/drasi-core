// Copyright 2025 The Drasi Authors.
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

//! An aggregate under a property access, a list range or a list range bound
//! makes its RETURN expression an aggregate, so the query groups by the other
//! RETURN expressions and keeps one accumulator per group.

use std::{collections::HashMap, sync::Arc};

use drasi_query_ast::api::QueryParser;
use drasi_query_cypher::CypherParser;
use drasi_query_gql::GqlParser;
use serde_json::json;

use crate::{
    evaluation::{
        context::{QueryPartEvaluationContext, QueryVariables},
        functions::{Collect, Count, Date, Function, FunctionRegistry, Max},
    },
    in_memory_index::{
        in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
        in_memory_result_index::InMemoryResultIndex,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::{ContinuousQuery, QueryBuilder},
};

#[derive(Clone, Copy)]
enum Language {
    Cypher,
    Gql,
}

/// A query and the rows its changes add up to, by row identity.
struct MaterializedQuery {
    query: ContinuousQuery,
    rows: HashMap<u64, QueryVariables>,
}

impl MaterializedQuery {
    async fn new(language: Language, query_text: &str) -> Self {
        let functions = Arc::new(FunctionRegistry::new());
        functions.register_function("count", Function::Aggregating(Arc::new(Count {})));
        functions.register_function("max", Function::Aggregating(Arc::new(Max {})));
        functions.register_function("collect", Function::Aggregating(Arc::new(Collect {})));
        functions.register_function("date", Function::Scalar(Arc::new(Date {})));
        let parser: Arc<dyn QueryParser> = match language {
            Language::Cypher => Arc::new(CypherParser::new(functions.clone())),
            Language::Gql => Arc::new(GqlParser::new(functions.clone())),
        };
        let element_index = Arc::new(InMemoryElementIndex::new());
        let query = QueryBuilder::new(query_text, parser)
            .with_function_registry(functions)
            .with_element_index(element_index.clone())
            .with_archive_index(element_index)
            .with_result_index(Arc::new(InMemoryResultIndex::new()))
            .with_future_queue(Arc::new(InMemoryFutureQueue::new()))
            .build()
            .await;
        Self {
            query,
            rows: HashMap::new(),
        }
    }

    async fn process(&mut self, change: SourceChange) {
        for change in self.query.process_source_change(change).await.unwrap() {
            match change {
                QueryPartEvaluationContext::Adding {
                    after,
                    row_signature,
                }
                | QueryPartEvaluationContext::Updating {
                    after,
                    row_signature,
                    ..
                }
                | QueryPartEvaluationContext::Aggregation {
                    after,
                    row_signature,
                    ..
                } => {
                    self.rows.insert(row_signature, after);
                }
                QueryPartEvaluationContext::Removing { row_signature, .. } => {
                    self.rows.remove(&row_signature);
                }
                QueryPartEvaluationContext::Noop => {}
            }
        }
    }

    /// The rows by their `site` value, each with its other values as JSON.
    fn by_site(&self) -> HashMap<String, serde_json::Value> {
        let rows: HashMap<String, serde_json::Value> = self
            .rows
            .values()
            .map(|row| {
                let mut row: serde_json::Map<String, serde_json::Value> = row
                    .iter()
                    .map(|(name, value)| (name.to_string(), serde_json::Value::from(value.clone())))
                    .collect();
                let site = row.remove("site").unwrap();
                (
                    site.as_str().unwrap().to_string(),
                    serde_json::Value::Object(row),
                )
            })
            .collect();
        assert_eq!(rows.len(), self.rows.len(), "one row for each site");
        rows
    }
}

fn reading_element(id: &str, time: u64, site: &str, day: &str, value: i64) -> Element {
    Element::Node {
        metadata: reading_metadata(id, time),
        properties: ElementPropertyMap::from(json!({
            "site": site,
            "day": day,
            "value": value,
        })),
    }
}

fn reading_metadata(id: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new("test", id),
        labels: Arc::new([Arc::from("Reading")]),
        effective_from: time,
    }
}

fn insert(id: &str, time: u64, site: &str, day: &str, value: i64) -> SourceChange {
    SourceChange::Insert {
        element: reading_element(id, time, site, day, value),
    }
}

fn update(id: &str, time: u64, site: &str, day: &str, value: i64) -> SourceChange {
    SourceChange::update(reading_element(id, time, site, day, value))
}

fn delete(id: &str, time: u64) -> SourceChange {
    SourceChange::Delete {
        metadata: reading_metadata(id, time),
    }
}

fn sites<const N: usize>(
    rows: [(&str, serde_json::Value); N],
) -> HashMap<String, serde_json::Value> {
    rows.into_iter()
        .map(|(site, row)| (site.to_string(), row))
        .collect()
}

/// Inserts, an update and a delete that leave every site with a reading.
async fn assert_per_site_changes(subject: &mut MaterializedQuery) {
    subject
        .process(insert("n1", 1, "north", "2023-05-01", 1))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([("north", json!({"latestYear": 2023, "firstTwo": [1]}))])
    );

    subject
        .process(insert("n2", 2, "north", "2024-02-01", 2))
        .await;
    subject
        .process(insert("n3", 3, "north", "2022-01-01", 3))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([("north", json!({"latestYear": 2024, "firstTwo": [1, 2]}))])
    );

    // A second site has its own accumulators.
    subject
        .process(insert("s1", 4, "south", "2021-07-01", 10))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"latestYear": 2024, "firstTwo": [1, 2]})),
            ("south", json!({"latestYear": 2021, "firstTwo": [10]})),
        ])
    );

    // The latest reading moves back: the site's maximum and list follow.
    subject
        .process(update("n2", 5, "north", "2020-01-01", 5))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"latestYear": 2023, "firstTwo": [1, 3]})),
            ("south", json!({"latestYear": 2021, "firstTwo": [10]})),
        ])
    );

    subject.process(delete("n1", 6)).await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"latestYear": 2022, "firstTwo": [3, 5]})),
            ("south", json!({"latestYear": 2021, "firstTwo": [10]})),
        ])
    );

    // A reading that changes site leaves one group and joins the other.
    subject
        .process(update("n3", 7, "south", "2022-01-01", 3))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"latestYear": 2020, "firstTwo": [5]})),
            ("south", json!({"latestYear": 2022, "firstTwo": [10, 3]})),
        ])
    );
}

#[tokio::test]
async fn cypher_return_groups_aggregates_under_property_access_and_list_range() {
    let mut subject = MaterializedQuery::new(
        Language::Cypher,
        "MATCH (r:Reading)
         RETURN r.site AS site,
                max(date(r.day)).year AS latestYear,
                collect(r.value)[0..2] AS firstTwo",
    )
    .await;
    assert_per_site_changes(&mut subject).await;
}

#[tokio::test]
async fn gql_return_groups_aggregates_under_property_access_and_list_range() {
    for group_by in ["", "GROUP BY site"] {
        let mut subject = MaterializedQuery::new(
            Language::Gql,
            &format!(
                "MATCH (r:Reading)
                 RETURN r.site AS site,
                        max(date(r.day)).year AS latestYear,
                        collect(r.value)[0..2] AS firstTwo
                 {group_by}"
            ),
        )
        .await;
        assert_per_site_changes(&mut subject).await;
    }
}

/// A WITH part groups in the same way, and a later part removes the row of a
/// site that has no reading left.
#[tokio::test]
async fn with_groups_nested_aggregates_and_drains_an_emptied_group() {
    let mut subject = MaterializedQuery::new(
        Language::Cypher,
        "MATCH (r:Reading)
         WITH r.site AS site,
              max(date(r.day)).year AS latestYear,
              collect(r.value)[0..2] AS firstTwo
         RETURN site, latestYear, firstTwo",
    )
    .await;
    assert_per_site_changes(&mut subject).await;

    subject.process(delete("n2", 8)).await;
    assert_eq!(
        subject.by_site(),
        sites([("south", json!({"latestYear": 2022, "firstTwo": [10, 3]}))])
    );
}

/// Before nested aggregates were recognized, `max(...).year` was a grouping
/// key, and a second aggregate that evaluated its grouping keys recursed
/// through it without end.
#[tokio::test]
async fn nested_aggregate_beside_a_plain_aggregate_shares_the_group() {
    let mut subject = MaterializedQuery::new(
        Language::Cypher,
        "MATCH (r:Reading)
         RETURN r.site AS site,
                max(date(r.day)).year AS latestYear,
                count(r) AS readings,
                max(date(r.day)).month + count(r) AS monthPlusReadings",
    )
    .await;

    subject
        .process(insert("n1", 1, "north", "2023-05-01", 1))
        .await;
    subject
        .process(insert("n2", 2, "north", "2024-02-01", 2))
        .await;
    subject
        .process(insert("s1", 3, "south", "2021-07-01", 10))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            (
                "north",
                json!({"latestYear": 2024, "readings": 2, "monthPlusReadings": 4})
            ),
            (
                "south",
                json!({"latestYear": 2021, "readings": 1, "monthPlusReadings": 8})
            ),
        ])
    );

    subject
        .process(update("n2", 4, "north", "2022-11-01", 2))
        .await;
    subject
        .process(insert("s2", 5, "south", "2019-03-01", 4))
        .await;
    subject
        .process(insert("s3", 6, "south", "2018-12-01", 6))
        .await;
    subject.process(delete("s1", 7)).await;
    assert_eq!(
        subject.by_site(),
        sites([
            (
                "north",
                json!({"latestYear": 2023, "readings": 2, "monthPlusReadings": 7})
            ),
            (
                "south",
                json!({"latestYear": 2019, "readings": 2, "monthPlusReadings": 5})
            ),
        ])
    );
}

/// The aggregate is only in the bound of the range.
#[tokio::test]
async fn aggregate_in_a_list_range_bound_is_per_group() {
    let mut subject = MaterializedQuery::new(
        Language::Cypher,
        "MATCH (r:Reading)
         RETURN r.site AS site, [10, 20, 30, 40][0..count(r)] AS firstByCount",
    )
    .await;

    subject
        .process(insert("n1", 1, "north", "2023-05-01", 1))
        .await;
    subject
        .process(insert("n2", 2, "north", "2024-02-01", 2))
        .await;
    subject
        .process(insert("n3", 3, "north", "2022-01-01", 3))
        .await;
    subject
        .process(insert("s1", 4, "south", "2021-07-01", 10))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"firstByCount": [10, 20, 30]})),
            ("south", json!({"firstByCount": [10]})),
        ])
    );

    subject.process(delete("n1", 5)).await;
    subject
        .process(update("n2", 6, "south", "2024-02-01", 2))
        .await;
    assert_eq!(
        subject.by_site(),
        sites([
            ("north", json!({"firstByCount": [10]})),
            ("south", json!({"firstByCount": [10, 20]})),
        ])
    );
}
