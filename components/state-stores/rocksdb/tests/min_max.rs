// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `min()` and `max()` give the same results on RocksDB as in memory. A value
//! is compared in memory by the change that adds it and read back from the
//! store by later changes, so every case goes on after its extreme is added.

use std::{path::Path, sync::Arc};

use drasi_core::{
    evaluation::{
        context::QueryPartEvaluationContext,
        functions::{FunctionRegistry, RegisterAggregationFunctions},
    },
    interface::{IndexBackendPlugin, IndexError},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::{ContinuousQuery, QueryBuilder},
};
use drasi_core_types::{ComponentId, StorageScope};
use drasi_query_cypher::CypherParser;
use drasi_state_store_rocksdb::{open_unified_db, testing::options, RocksDbStateStore};
use serde_json::json;

const MIN: &str = "MATCH (t:Thing) RETURN min(t.Value) AS v";
const MAX: &str = "MATCH (t:Thing) RETURN max(t.Value) AS v";

enum Change {
    Insert(&'static str, f64),
    Update(&'static str, f64),
    Delete(&'static str),
}
use Change::{Delete, Insert, Update};

impl Change {
    fn at(&self, time: u64) -> SourceChange {
        let metadata = |id: &str| ElementMetadata {
            reference: ElementReference::new("test", id),
            labels: Arc::from([Arc::from("Thing")]),
            effective_from: time,
        };
        let node = |id: &str, value: f64| Element::Node {
            metadata: metadata(id),
            properties: ElementPropertyMap::from(json!({ "Value": value })),
        };
        match self {
            Insert(id, value) => SourceChange::Insert {
                element: node(id, *value),
            },
            Update(id, value) => SourceChange::Update {
                element: node(id, *value),
                removed_properties: Default::default(),
            },
            Delete(id) => SourceChange::Delete {
                metadata: metadata(id),
            },
        }
    }
}

fn builder(query: &str) -> QueryBuilder {
    let functions = Arc::new(FunctionRegistry::new());
    functions.register_aggregation_functions();
    QueryBuilder::new(query, Arc::new(CypherParser::new(functions.clone())))
        .with_function_registry(functions)
}

async fn open(
    path: &Path,
    owner: &ComponentId,
    query: &str,
) -> Result<ContinuousQuery, IndexError> {
    let indexes = RocksDbStateStore::new(path, false, false)
        .create_indexes(owner)
        .await?
        .set;
    Ok(builder(query)
        .with_element_index(indexes.element_index)
        .with_archive_index(indexes.archive_index)
        .with_result_index(indexes.result_index)
        .with_future_queue(indexes.future_queue)
        .with_session_control(indexes.session_control)
        .build()
        .await)
}

/// The printed `before` and `after` of the change to the one result row, or
/// `None` when the change leaves it as it is. Printed, because `-0.0 == 0.0`.
async fn process(query: &ContinuousQuery, change: SourceChange) -> Option<(String, String)> {
    let results = query.process_source_change(change).await.expect("process");
    assert!(results.len() <= 1, "one result row: {results:?}");
    results.into_iter().next().map(|result| match result {
        QueryPartEvaluationContext::Aggregation { before, after, .. } => (
            before.expect("before")["v"].to_string(),
            after["v"].to_string(),
        ),
        other => panic!("not an aggregation: {other:?}"),
    })
}

/// Runs `steps` on both stores, once with the RocksDB database open
/// throughout and once reopening it before every change. Each step names the
/// extreme the group has after it.
async fn check(text: &str, steps: &[(Change, &str)]) {
    for reopen in [false, true] {
        let directory = tempfile::tempdir().expect("directory");
        let owner = ComponentId::generate();
        let memory = builder(text).build().await;
        let mut rocksdb = Some(open(directory.path(), &owner, text).await.expect("open"));
        let mut current = "null".to_owned();
        for (step, (change, expected)) in steps.iter().enumerate() {
            if reopen {
                drop(rocksdb.take());
                rocksdb = Some(open(directory.path(), &owner, text).await.expect("reopen"));
            }
            let time = step as u64 * 1000;
            for (store, query) in [
                ("memory", &memory),
                ("RocksDB", rocksdb.as_ref().expect("open query")),
            ] {
                let (before, after) = process(query, change.at(time))
                    .await
                    .unwrap_or_else(|| (current.clone(), current.clone()));
                assert_eq!(
                    (before.as_str(), after.as_str()),
                    (current.as_str(), *expected),
                    "{store}, change {step} of {text}, reopen: {reopen}"
                );
            }
            current = (*expected).to_owned();
        }
    }
}

/// Inserts `values` one change at a time; `expected` is the extreme after each.
async fn check_inserts(text: &str, values: [f64; 3], expected: [&str; 3]) {
    let steps: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .zip(values)
        .zip(expected)
        .map(|((id, value), expected)| (Insert(id, value), expected))
        .collect();
    check(text, &steps).await;
}

#[tokio::test]
async fn max_orders_values_that_share_a_whole_number() {
    check_inserts(MAX, [21.25, 21.75, 20.0], ["21.25", "21.75", "21.75"]).await;
}

#[tokio::test]
async fn max_keeps_the_sign_of_values_below_one() {
    check_inserts(MAX, [0.25, 0.75, 0.1], ["0.25", "0.75", "0.75"]).await;
}

#[tokio::test]
async fn min_keeps_the_sign_of_values_above_minus_one() {
    check_inserts(MIN, [-0.5, 0.25, 3.0], ["-0.5", "-0.5", "-0.5"]).await;
}

#[tokio::test]
async fn min_orders_negative_values_that_share_a_whole_number() {
    check_inserts(MIN, [-1.25, -1.75, 3.0], ["-1.25", "-1.75", "-1.75"]).await;
}

#[tokio::test]
async fn values_the_old_encoding_ordered_stay_correct() {
    check_inserts(MAX, [21.25, 22.75, 20.0], ["21.25", "22.75", "22.75"]).await;
    check_inserts(MAX, [21.0, 22.0, 20.0], ["21", "22", "22"]).await;
    check_inserts(MIN, [21.25, 21.75, 30.0], ["21.25", "21.25", "21.25"]).await;
}

#[tokio::test]
async fn values_closer_than_nine_decimals_and_beyond_64_bits_are_exact() {
    check_inserts(
        MAX,
        [0.12345678901, 0.12345678909, 0.1],
        ["0.12345678901", "0.12345678909", "0.12345678909"],
    )
    .await;
    check_inserts(
        MIN,
        [-1e19, -2e19, 0.5],
        [
            "-10000000000000000000",
            "-20000000000000000000",
            "-20000000000000000000",
        ],
    )
    .await;
}

/// Zero has one result, `0` and not `-0`, whichever sign the property or the negation
/// `max()` stores gives it.
#[tokio::test]
async fn zero_is_never_negative() {
    check_inserts(MAX, [0.0, -5.0, -6.0], ["0", "0", "0"]).await;
    check_inserts(MIN, [-0.0, 5.0, 6.0], ["0", "0", "0"]).await;
    for (text, later, printed) in [(MIN, 3.5, "3.5"), (MAX, -3.5, "-3.5")] {
        check(
            text,
            &[
                (Insert("a", 0.0), "0"),
                (Insert("b", -0.0), "0"),
                (Update("a", -0.0), "0"),
                (Delete("a"), "0"),
                (Delete("b"), "null"),
                (Insert("c", later), printed),
            ],
        )
        .await;
    }
}

#[tokio::test]
async fn max_follows_updates_and_deletes() {
    check(
        MAX,
        &[
            (Insert("a", 21.25), "21.25"),
            (Insert("b", 21.75), "21.75"),
            (Insert("c", 0.5), "21.75"),
            (Update("b", 21.5), "21.5"),
            (Insert("d", 21.5), "21.5"),
            (Delete("b"), "21.5"),
            (Update("d", -0.5), "21.25"),
            (Delete("a"), "0.5"),
            (Update("c", -0.75), "-0.5"),
            (Delete("d"), "-0.75"),
            (Delete("c"), "null"),
            (Insert("e", -5.5), "-5.5"),
        ],
    )
    .await;
}

#[tokio::test]
async fn min_follows_updates_and_deletes() {
    check(
        MIN,
        &[
            (Insert("a", -21.25), "-21.25"),
            (Insert("b", -21.75), "-21.75"),
            (Insert("c", -0.5), "-21.75"),
            (Update("b", -21.5), "-21.5"),
            (Insert("d", -21.5), "-21.5"),
            (Delete("b"), "-21.5"),
            (Update("d", 0.5), "-21.25"),
            (Delete("a"), "-0.5"),
            (Update("c", 0.75), "0.5"),
            (Delete("d"), "0.75"),
            (Delete("c"), "null"),
            (Insert("e", 5.5), "5.5"),
        ],
    )
    .await;
}

const ROOT_MARKER: &str = ".drasi-rocksdb-identity-format";

/// A root whose database has data, with its markers set back to format 2.
async fn format_2_root(owner: &ComponentId) -> tempfile::TempDir {
    let directory = tempfile::tempdir().expect("directory");
    let query = open(directory.path(), owner, MAX).await.expect("open");
    process(&query, Insert("a", 21.25).at(0)).await;
    drop(query);
    let scope = StorageScope::default();
    let path = directory.path().to_str().expect("path");
    let db = open_unified_db(path, &scope, owner, &options()).expect("database");
    db.put(
        b"\0drasi:storage-identity-format",
        serde_json::to_vec(&(2, &scope, owner)).expect("marker"),
    )
    .expect("database marker");
    drop(db);
    let marker = directory.path().join(ROOT_MARKER);
    std::fs::write(marker, b"drasi-rocksdb-identity-v2\n").expect("root marker");
    directory
}

async fn refusal(path: &Path, owner: &ComponentId) -> String {
    let Err(error) = open(path, owner, MAX).await else {
        panic!("format 2 must be refused");
    };
    error.to_string()
}

#[tokio::test]
async fn a_root_of_the_old_format_is_refused_and_left_alone() {
    let owner = ComponentId::generate();
    let directory = format_2_root(&owner).await;
    let error = refusal(directory.path(), &owner).await;
    assert!(error.contains("drasi-rocksdb-identity-v2"), "{error}");
    assert!(error.contains("rebuild"), "{error}");
    assert_eq!(
        std::fs::read(directory.path().join(ROOT_MARKER)).unwrap(),
        b"drasi-rocksdb-identity-v2\n"
    );
}

/// A database moved from an old root into a current one is not reported as
/// another owner's.
#[tokio::test]
async fn a_database_of_the_old_format_in_a_current_root_is_refused() {
    let owner = ComponentId::generate();
    let old = format_2_root(&owner).await;
    let current = tempfile::tempdir().unwrap();
    drop(open(current.path(), &ComponentId::generate(), MAX).await);
    std::fs::rename(
        old.path().join(owner.as_str()),
        current.path().join(owner.as_str()),
    )
    .unwrap();
    let error = refusal(current.path(), &owner).await;
    assert!(error.contains("storage format 2"), "{error}");
    assert!(error.contains("rebuild"), "{error}");
}
