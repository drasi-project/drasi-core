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

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use drasi_query_cypher::CypherParser;
use serde_json::json;

use crate::{
    evaluation::{context::QueryPartEvaluationContext, functions::FunctionRegistry},
    in_memory_index::{
        in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
        in_memory_result_index::InMemoryResultIndex,
    },
    interface::{IndexError, IndexSet, NoOpSessionControl, SessionControl},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};

use super::*;

fn memory_indexes(session: Arc<dyn SessionControl>) -> IndexSet {
    let elements = Arc::new(InMemoryElementIndex::new());
    IndexSet {
        element_index: elements.clone(),
        archive_index: elements,
        result_index: Arc::new(InMemoryResultIndex::new()),
        future_queue: Arc::new(InMemoryFutureQueue::new()),
        session_control: session,
    }
}

fn builder() -> QueryBuilder {
    let functions = Arc::new(FunctionRegistry::new());
    QueryBuilder::new(
        "MATCH (n:Person) RETURN n.name AS name",
        Arc::new(CypherParser::new(functions.clone())),
    )
    .with_function_registry(functions)
}

fn change() -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("people", "alice"),
                labels: Arc::from([Arc::from("Person")]),
                effective_from: 100,
            },
            properties: ElementPropertyMap::from(json!({ "name": "Alice" })),
        },
    }
}

mod observation_tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Probe {
        events: Arc<Mutex<Vec<String>>>,
        current: Arc<Mutex<Option<QueryOperation>>>,
    }

    struct Observation {
        probe: Probe,
        operation: QueryOperation,
        finished: bool,
    }

    impl QueryObserver for Probe {
        fn start(
            &self,
            operation: QueryOperation,
            change_count: Option<usize>,
        ) -> std::result::Result<Box<dyn QueryObservation>, IndexError> {
            self.events
                .lock()
                .unwrap()
                .push(format!("{operation:?}.begin"));
            if operation == QueryOperation::Evaluate {
                assert_eq!(change_count, Some(1));
            }
            Ok(Box::new(Observation {
                probe: self.clone(),
                operation,
                finished: false,
            }))
        }
    }

    impl QueryObservation for Observation {
        fn in_scope(&self, work: &mut dyn FnMut()) {
            struct Restore(Arc<Mutex<Option<QueryOperation>>>, Option<QueryOperation>);
            impl Drop for Restore {
                fn drop(&mut self) {
                    *self.0.lock().unwrap() = self.1;
                }
            }
            let prior = self.probe.current.lock().unwrap().replace(self.operation);
            let _restore = Restore(self.probe.current.clone(), prior);
            work();
        }
        fn finish(&mut self, success: bool, result_count: Option<usize>) {
            self.finished = true;
            if self.operation == QueryOperation::Evaluate {
                assert_eq!(result_count, Some(1));
            }
            self.probe.events.lock().unwrap().push(format!(
                "{:?}.{}",
                self.operation,
                if success { "success" } else { "error" }
            ));
        }
    }
    impl Drop for Observation {
        fn drop(&mut self) {
            if !self.finished {
                self.probe
                    .events
                    .lock()
                    .unwrap()
                    .push(format!("{:?}.cancelled", self.operation));
            }
        }
    }

    struct Session {
        probe: Probe,
        fail: bool,
        pending: bool,
        entered: tokio::sync::Notify,
    }
    #[async_trait]
    impl SessionControl for Session {
        async fn begin(&self) -> std::result::Result<(), IndexError> {
            assert!(self.probe.current.lock().unwrap().is_none());
            Ok(())
        }
        async fn commit(&self) -> std::result::Result<(), IndexError> {
            assert_eq!(
                *self.probe.current.lock().unwrap(),
                Some(QueryOperation::Commit)
            );
            self.entered.notify_one();
            if self.pending {
                return std::future::pending().await;
            }
            if self.fail {
                Err(IndexError::IoError)
            } else {
                Ok(())
            }
        }
        fn rollback(&self) -> std::result::Result<(), IndexError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn evaluator_hook_and_commit_are_distinct_and_failure_is_not_success() {
        for fail in [false, true] {
            let probe = Probe::default();
            let session = Arc::new(Session {
                probe: probe.clone(),
                fail,
                pending: false,
                entered: tokio::sync::Notify::new(),
            });
            let resources = IndexBundle::new(memory_indexes(session));
            let query = QueryExecution::try_build_with_observer(
                builder(),
                resources,
                Some(Arc::new(probe.clone())),
            )
            .await
            .unwrap();
            let result = query
                .process_source_changes_with_result_hook(vec![change()], |_| async {
                    assert!(
                        probe.current.lock().unwrap().is_none(),
                        "result hook is outside evaluator observation"
                    );
                    probe.events.lock().unwrap().push("hook".into());
                    Ok(())
                })
                .await;
            assert_eq!(result.is_err(), fail);
            assert_eq!(
                probe.events.lock().unwrap().as_slice(),
                &[
                    "Evaluate.begin",
                    "Evaluate.success",
                    "hook",
                    "Commit.begin",
                    if fail {
                        "Commit.error"
                    } else {
                        "Commit.success"
                    },
                ]
            );
        }
    }

    #[tokio::test]
    async fn interrupted_commit_closes_observation_and_preserves_recovery_fence() {
        let probe = Probe::default();
        let session = Arc::new(Session {
            probe: probe.clone(),
            fail: false,
            pending: true,
            entered: tokio::sync::Notify::new(),
        });
        let resources = IndexBundle::new(memory_indexes(session.clone()));
        let query = QueryExecution::try_build_with_observer(
            builder(),
            resources,
            Some(Arc::new(probe.clone())),
        )
        .await
        .unwrap();
        {
            let processing = query.process_source_change(change());
            tokio::pin!(processing);
            tokio::select! {
                result = &mut processing => panic!("pending commit returned: {result:?}"),
                _ = session.entered.notified() => {}
            }
            assert!(
                probe.current.lock().unwrap().is_none(),
                "poll scope must not leak"
            );
        }
        assert!(query.recovery_required());
        assert_eq!(
            probe.events.lock().unwrap().last().map(String::as_str),
            Some("Commit.cancelled")
        );
    }
}

#[derive(Default)]
struct RecordingSession(Mutex<Vec<&'static str>>);

#[async_trait]
impl SessionControl for RecordingSession {
    async fn begin(&self) -> std::result::Result<(), IndexError> {
        self.0.lock().unwrap().push("begin");
        Ok(())
    }

    async fn commit(&self) -> std::result::Result<(), IndexError> {
        self.0.lock().unwrap().push("commit");
        Ok(())
    }

    fn rollback(&self) -> std::result::Result<(), IndexError> {
        self.0.lock().unwrap().push("rollback");
        Ok(())
    }
}

#[tokio::test]
async fn result_hook_reuses_typed_results_before_commit_without_claiming_memory_atomicity() {
    let session = Arc::new(RecordingSession::default());
    let resources = IndexBundle::new(memory_indexes(session.clone()));
    assert!(!resources.is_atomic());
    let query = QueryExecution::try_build(builder(), resources)
        .await
        .unwrap();
    let mut observed = None;
    let results = query
        .process_source_changes_with_result_hook(vec![change()], |results| async {
            assert_eq!(*session.0.lock().unwrap(), ["begin"]);
            assert!(matches!(
                results.as_ref(),
                [QueryPartEvaluationContext::Adding { .. }]
            ));
            observed = Some(results);
            Ok(())
        })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&observed.unwrap(), &results));
    assert_eq!(*session.0.lock().unwrap(), ["begin", "commit"]);
}

#[tokio::test]
async fn non_atomic_hook_failure_is_visible_and_rolls_back_the_session() {
    let session = Arc::new(RecordingSession::default());
    let resources = IndexBundle::new(memory_indexes(session.clone()));
    let query = QueryExecution::try_build(builder(), resources)
        .await
        .unwrap();
    let result = query
        .process_source_changes_with_result_hook(vec![change()], |_| async {
            Err(IndexError::CorruptedData)
        })
        .await;
    assert!(matches!(
        result,
        Err(QueryExecutionError::Index(IndexError::CorruptedData))
    ));
    // Memory writes are not rolled back; the graph must not infer atomicity.
    assert_eq!(*session.0.lock().unwrap(), ["begin", "rollback"]);
}

#[tokio::test]
async fn empty_future_queue_does_not_call_result_hook() {
    let resources = IndexBundle::new(memory_indexes(Arc::new(NoOpSessionControl)));
    let query = QueryExecution::try_build(builder(), resources)
        .await
        .unwrap();
    let result = query
        .process_due_futures_with_result_hook(|_| async {
            panic!("an empty queue must not invoke the hook")
        })
        .await
        .unwrap();
    assert!(result.is_none());
}

#[tokio::test]
async fn dropping_an_evaluation_fences_the_constructed_query_until_replacement() {
    let session = Arc::new(RecordingSession::default());
    let resources = IndexBundle::new(memory_indexes(session.clone()));
    let query = QueryExecution::try_build(builder(), resources)
        .await
        .unwrap();
    let entered = tokio::sync::Notify::new();
    let mut operation = Box::pin(query.process_source_changes_with_result_hook(
        vec![change()],
        |_| async {
            entered.notify_one();
            std::future::pending().await
        },
    ));
    tokio::select! {
        result = &mut operation => panic!("hook should remain pending: {result:?}"),
        _ = entered.notified() => {}
    }
    assert!(matches!(
        query.shutdown().await,
        Err(QueryExecutionError::OperationInProgress)
    ));
    drop(operation);
    assert!(query.recovery_required());
    assert_eq!(*session.0.lock().unwrap(), ["begin", "rollback"]);
    assert!(matches!(
        query.process_source_change(change()).await,
        Err(QueryExecutionError::RecoveryRequired)
    ));
    assert_eq!(*session.0.lock().unwrap(), ["begin", "rollback"]);
}

#[tokio::test]
async fn rollback_failure_retains_both_errors_and_fences_the_query() {
    struct FailingRollback;

    #[async_trait]
    impl SessionControl for FailingRollback {
        async fn begin(&self) -> std::result::Result<(), IndexError> {
            Ok(())
        }

        async fn commit(&self) -> std::result::Result<(), IndexError> {
            panic!("failed evaluation cannot commit")
        }

        fn rollback(&self) -> std::result::Result<(), IndexError> {
            Err(IndexError::IoError)
        }
    }

    let resources = IndexBundle::new(memory_indexes(Arc::new(FailingRollback)));
    let query = QueryExecution::try_build(builder(), resources)
        .await
        .unwrap();
    let error = query
        .process_source_changes_with_result_hook(vec![change()], |_| async {
            Err(IndexError::CorruptedData)
        })
        .await
        .expect_err("both failures must be returned");
    let QueryExecutionError::Rollback { failure, rollback } = error else {
        panic!("expected evaluation and rollback failures");
    };
    assert!(matches!(
        *failure,
        QueryExecutionError::Index(IndexError::CorruptedData)
    ));
    assert_eq!(rollback, IndexError::IoError);
    assert!(query.recovery_required());
}

#[tokio::test(flavor = "current_thread")]
async fn resource_transaction_cancellation_joins_provider_io_before_rollback() {
    let session = Arc::new(RecordingSession::default());
    let work = Arc::new(BlockingScope::default());
    let transaction = Transaction::for_processing(
        IndexBundle::atomic(memory_indexes(session.clone())).with_cleanup(work.clone()),
    );
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let mut operation = Box::pin(transaction.run(async {
        work.run(move || {
            entered_tx.send(()).unwrap();
            release_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .map_err(IndexError::other)?;
            Ok(())
        })
        .await?;
        Ok(())
    }));
    tokio::select! {
        result = &mut operation => panic!("I/O should still be pending: {result:?}"),
        result = entered_rx => result.unwrap(),
    }
    assert!(matches!(
        transaction.shutdown().await,
        Err(QueryExecutionError::OperationInProgress)
    ));
    drop(operation);
    assert!(transaction.recovery_required());
    assert_eq!(*session.0.lock().unwrap(), ["begin"]);
    let mut shutdown = Box::pin(transaction.shutdown());
    assert!(futures::poll!(&mut shutdown).is_pending());
    drop(shutdown);
    assert_eq!(*session.0.lock().unwrap(), ["begin"]);
    release_tx.send(()).unwrap();
    transaction.shutdown().await.unwrap();
    assert_eq!(*session.0.lock().unwrap(), ["begin", "rollback"]);
    assert!(matches!(
        transaction.run(async { Ok(()) }).await,
        Err(QueryExecutionError::RecoveryRequired)
    ));
}

#[tokio::test]
async fn resource_transaction_rolls_back_before_an_atomic_retry_without_an_evaluator() {
    let session = Arc::new(RecordingSession::default());
    let transaction =
        Transaction::for_processing(IndexBundle::atomic(memory_indexes(session.clone())));
    let result: Result<()> = transaction
        .run(async { Err(IndexError::IoError.into()) })
        .await;
    assert!(matches!(
        result,
        Err(QueryExecutionError::Index(IndexError::IoError))
    ));
    assert!(!transaction.recovery_required());
    assert_eq!(transaction.run(async { Ok(42) }).await.unwrap(), 42);
    assert_eq!(
        *session.0.lock().unwrap(),
        ["begin", "rollback", "begin", "commit"]
    );
}
