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

use super::*;
use drasi_contracts::{ClassifiedError, FailureKind};

fn fixture_id(name: &str) -> ComponentId {
    let value = match name {
        "first" => 10_001,
        "last" => 10_002,
        "source-00512-extra" => 20_000,
        name if name.starts_with("source-") => {
            name["source-".len()..]
                .parse::<u128>()
                .expect("fixture source index")
                + 1
        }
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    crate::test_fixtures::component_id(value)
}

#[test]
fn outgoing_relationship_ranges_select_exact_producers_without_scanning_the_graph() {
    use crate::graph::{Endpoint, PortId};
    use equivalent::Comparable;
    let mut observed = ObservedGraph {
        revision: GraphRevision(1),
        run_epoch: 0,
        components: im::OrdMap::new(),
        relationships: im::OrdMap::new(),
        resources: im::OrdMap::new(),
        deployment: None,
        retirement_failures: Vec::new(),
        startup: None,
        retry_limit: DEFAULT_RETRY_LIMIT,
        instance_runs: true,
        began_anew: None,
    };
    for index in 0..1024 {
        for port in ["a", "z"] {
            for destination in ["first", "last"] {
                observed.relationships.insert(
                    EdgeDefinition::new(
                        Endpoint::new(
                            fixture_id(&format!("source-{index:05}")),
                            PortId::try_new(port).unwrap(),
                        ),
                        Endpoint::new(fixture_id(destination), PortId::try_new("in").unwrap()),
                    ),
                    ObservedRelationship {
                        binding: BindingState::Bound,
                        availability: DataAvailability::Idle,
                        generation: 1,
                        revision: GraphRevision(1),
                        failure: None,
                        transition_time: Utc::now(),
                    },
                );
            }
        }
    }
    for name in ["source-00000", "source-00512", "source-01023", "source-00512-extra"] {
        let id = fixture_id(name);
        let actual: Vec<_> = observed
            .outgoing_relationships(&id)
            .map(|(edge, _)| edge)
            .collect();
        let expected: Vec<_> = observed
            .relationships
            .keys()
            .filter(|edge| edge.from.component == id)
            .collect();
        assert_eq!(actual, expected);
    }

    struct Counted<'a>(RelationshipProducer<'a>, &'a std::cell::Cell<usize>);
    impl equivalent::Equivalent<EdgeDefinition> for Counted<'_> {
        fn equivalent(&self, edge: &EdgeDefinition) -> bool {
            self.0.equivalent(edge)
        }
    }
    impl Comparable<EdgeDefinition> for Counted<'_> {
        fn compare(&self, edge: &EdgeDefinition) -> std::cmp::Ordering {
            self.1.set(self.1.get() + 1);
            self.0.compare(edge)
        }
    }
    let comparisons = std::cell::Cell::new(0);
    let id = crate::test_fixtures::component_id(774);
    let matches = observed
        .relationships
        .range((
            std::ops::Bound::Excluded(Counted(RelationshipProducer(&id, false), &comparisons)),
            std::ops::Bound::Excluded(Counted(RelationshipProducer(&id, true), &comparisons)),
        ))
        .count();
    assert_eq!(matches, 4);
    assert!(
        comparisons.get() < 256,
        "range lookup compared {} keys",
        comparisons.get()
    );
}

#[tokio::test(start_paused = true)]
async fn total_deadline_is_not_restarted_between_phases() {
    let deadline =
        OperationDeadline::new("instance", "stop", std::time::Duration::from_secs(5)).unwrap();
    deadline
        .wait(
            "first phase",
            true,
            tokio::time::sleep(std::time::Duration::from_secs(3)),
        )
        .await
        .unwrap();
    let began = tokio::time::Instant::now();
    assert!(matches!(
        deadline
            .wait(
                "second phase",
                true,
                tokio::time::sleep(std::time::Duration::from_secs(3))
            )
            .await,
        Err(GraphError::LifecycleTimeout(LifecycleTimeoutError {
            phase: "second phase",
            ..
        }))
    ));
    assert_eq!(began.elapsed(), std::time::Duration::from_secs(2));
    let polled = std::cell::Cell::new(false);
    assert!(deadline
        .wait("late phase", true, async { polled.set(true) })
        .await
        .is_err());
    assert!(
        !polled.get(),
        "expired operations must not begin another phase"
    );
}

#[test]
fn failure_policy_preserves_classification_through_context_and_reporting() {
    for (kind, disposition) in [
        (FailureKind::Transient, FailureDisposition::Retryable),
        (FailureKind::Permanent, FailureDisposition::Terminal),
    ] {
        let source = anyhow::Error::new(ClassifiedError::new(
            kind,
            drasi_core::interface::IndexError::IoError,
        ))
        .context("operation");
        let error = GraphError::Component {
            component: crate::test_fixtures::component_id(46),
            operation: "process",
            source,
        };
        assert_eq!(error.failure_disposition(), disposition);
        let reported = GraphError::Reported {
            cause: Arc::new(error),
        };
        assert_eq!(reported.failure_disposition(), disposition);
        assert_eq!(failure_from_report(reported).disposition, disposition);
    }
}

fn failure_from_report(error: GraphError) -> ComponentFailure {
    ComponentFailure {
        disposition: error.failure_disposition(),
        phase: FailurePhase::Processing,
        cause: Arc::new(error),
        timestamp: Utc::now(),
    }
}

#[test]
fn io_failures_and_corruption_do_not_share_a_retry_policy() {
    use drasi_core::{
        evaluation::EvaluationError, graph::QueryExecutionError, interface::IndexError,
    };
    for evaluation in [false, true] {
        for (cause, expected) in [
            (IndexError::IoError, FailureDisposition::Retryable),
            (IndexError::CorruptedData, FailureDisposition::Terminal),
            (IndexError::NotSupported, FailureDisposition::Terminal),
        ] {
            let cause = if evaluation {
                QueryExecutionError::Evaluation(EvaluationError::IndexError(cause))
            } else {
                QueryExecutionError::Index(cause)
            };
            let cause = anyhow::Error::new(cause)
                .context("evaluating input")
                .context("query");
            assert_eq!(operation_failure_disposition(&cause), expected);
        }
    }
    assert_eq!(
        operation_failure_disposition(&anyhow::anyhow!("retryable transient error")),
        FailureDisposition::Terminal,
        "messages are not a retry protocol"
    );
}

#[test]
fn structural_failure_policy_precedes_nested_transient_causes() {
    use drasi_core::{graph::QueryExecutionError, interface::IndexError};
    let errors = [
        anyhow::Error::new(QueryExecutionError::Rollback {
            failure: Box::new(QueryExecutionError::Index(IndexError::IoError)),
            rollback: IndexError::IoError,
        }),
        anyhow::Error::new(drasi_contracts::PipeError::AcceptanceUnknown {
            source: IndexError::IoError.into(),
        }),
        anyhow::Error::new(GraphError::Cleanup {
            primary: Some(Box::new(GraphError::Component {
                component: crate::test_fixtures::component_id(46),
                operation: "process",
                source: IndexError::IoError.into(),
            })),
            errors: vec![GraphError::topology("corrupt ownership")],
        }),
    ];
    for error in errors {
        let error = error.context("operation").context("reported failure");
        assert_eq!(
            operation_failure_disposition(&error),
            FailureDisposition::Terminal
        );
    }
}

#[test]
fn a_broken_graph_invariant_is_internal_and_keeps_its_cause() {
    let error = GraphError::internal_cause(
        "cannot bind control telemetry",
        anyhow::Error::new(std::io::Error::other("registry closed")).context("binding"),
    );
    assert_eq!(
        error.to_string(),
        "internal graph failure: cannot bind control telemetry: binding: registry closed"
    );
    assert!(std::error::Error::source(&error).is_some());
    assert_eq!(error.failure_disposition(), FailureDisposition::Terminal);
    assert_eq!(
        GraphError::internal("graph revision exhausted").to_string(),
        "internal graph failure: graph revision exhausted"
    );
}

#[test]
fn uncertain_admission_effects_and_mixed_cleanup_failures_are_terminal() {
    for error in [
        drasi_contracts::PipeError::AcceptanceUnknown {
            source: drasi_core::interface::IndexError::IoError.into(),
        },
        drasi_contracts::PipeError::AcknowledgementUnknown {
            source: drasi_core::interface::IndexError::IoError.into(),
        },
    ] {
        assert_eq!(
            admission_failure_disposition(&error),
            FailureDisposition::Terminal
        );
    }
    let transient = || GraphError::StopTimeout {
        component: crate::test_fixtures::component_id(46),
    };
    assert_eq!(
        GraphError::Cleanup {
            primary: Some(Box::new(transient())),
            errors: vec![transient()],
        }
        .failure_disposition(),
        FailureDisposition::Retryable
    );
    assert_eq!(
        GraphError::Cleanup {
            primary: Some(Box::new(transient())),
            errors: vec![GraphError::topology("invalid binding")],
        }
        .failure_disposition(),
        FailureDisposition::Terminal
    );
}

fn failure(phase: FailurePhase, disposition: FailureDisposition) -> ComponentFailure {
    ComponentFailure {
        phase,
        disposition,
        cause: Arc::new(GraphError::Cancelled),
        timestamp: Utc::now(),
    }
}

fn observed(
    realization: RealizationState,
    lifecycle: ComponentLifecycle,
    failure: Option<ComponentFailure>,
) -> ObservedComponent {
    ObservedComponent {
        generation: ComponentGeneration(1),
        operation: OperationEpoch(1),
        read_epoch: OperationEpoch(1),
        revision: GraphRevision(1),
        realization,
        lifecycle,
        health: ComponentHealth::Unknown,
        failure,
        waiting_for: Vec::new(),
        deferred: false,
        exhausted: false,
        started: false,
        to_run: true,
        skipped_inputs: 0,
        retries: 0,
        transition_time: Utc::now(),
    }
}

#[test]
fn explicit_stop_clears_only_failures_a_restart_can_resolve() {
    use FailureDisposition::{Retryable, Terminal};
    use FailurePhase::*;
    for (phase, disposition, cleared) in [
        (Activation, Terminal, true),
        (Processing, Terminal, true),
        (Stop, Retryable, true),
        (Creation, Retryable, false),
        (Creation, Terminal, false),
        (Validation, Retryable, false),
        (Binding, Retryable, false),
        (Removal, Retryable, false),
        (Control, Retryable, false),
    ] {
        let mut node = observed(
            RealizationState::Created,
            ComponentLifecycle::Failed,
            Some(failure(phase, disposition)),
        );
        node.record_stopped(ComponentLifecycle::Stopped);
        assert_eq!(node.lifecycle, ComponentLifecycle::Stopped);
        assert_eq!(
            node.failure.is_none(),
            cleared,
            "{phase:?}/{disposition:?} after an explicit stop"
        );
    }
}

#[test]
fn propagated_stop_keeps_the_failure_that_explains_it() {
    let mut node = observed(
        RealizationState::Created,
        ComponentLifecycle::Running,
        Some(failure(
            FailurePhase::Processing,
            FailureDisposition::Retryable,
        )),
    );
    node.record_stopped(ComponentLifecycle::Failed);
    assert_eq!(node.lifecycle, ComponentLifecycle::Failed);
    assert!(node.failure.is_some());

    node.failure = Some(failure(FailurePhase::Stop, FailureDisposition::Retryable));
    node.record_stopped(ComponentLifecycle::Failed);
    assert!(
        node.failure.is_none(),
        "a successful stop supersedes a stop failure"
    );
}

#[test]
fn a_stop_does_not_acknowledge_a_failed_creation() {
    // After a failed creation a stop request is not valid
    // (`spec/component_state.qnt`): the failure stays on record until the
    // creation is retried.
    for (disposition, retried) in
        [(FailureDisposition::Retryable, true), (FailureDisposition::Terminal, false)]
    {
        let mut node = observed(
            RealizationState::CreationFailed,
            ComponentLifecycle::Stopped,
            Some(failure(FailurePhase::Creation, disposition)),
        );
        assert!(!node.acknowledge_stopped(), "{disposition:?}");
        assert!(node.failure.is_some(), "{disposition:?}");
        assert_eq!(node.state(), crate::graph::LifecycleState::CreationFailed);
        assert_eq!(node.retried_by_reconciliation(), retried, "{disposition:?}");
    }
}
