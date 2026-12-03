// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::observability::{TelemetryOptions, TelemetryProfile, TelemetrySettings};
use drasi_contracts::ComponentSemanticKind;

#[test]
fn confirmation_span_names_follow_component_identity() {
    let operation = ObservedOperation::Confirm;
    assert_eq!(operation.label(), "confirm_outputs");
    assert_eq!(operation.span_name(None), Some("component.confirm_outputs"));
    for profile in [
        TelemetryProfile::Off,
        TelemetryProfile::Basic,
        TelemetryProfile::Debug,
        TelemetryProfile::Persistence,
    ] {
        for (role, kind, expected) in [
            (
                ComponentRole::Transformer,
                ComponentSemanticKind::Query,
                "query.confirm_outputs",
            ),
            (
                ComponentRole::Transformer,
                ComponentSemanticKind::Transformer,
                "transformer.confirm_outputs",
            ),
            (
                ComponentRole::Transformer,
                ComponentSemanticKind::Service,
                "component.confirm_outputs",
            ),
        ] {
            tracing::subscriber::with_default(tracing_subscriber::registry(), || {
                let graph =
                    TelemetryOptions::new(TelemetrySettings::new(profile).with_metrics(false))
                        .with_instance_id("instance")
                        .resolve("graph", None)
                        .unwrap();
                let owner = graph
                    .observations(
                        crate::test_helpers::named_component_id("component"),
                        role,
                        kind,
                        1,
                    )
                    .unwrap();
                let observation = owner
                    .begin(operation, &ExecutionContext::default(), Default::default())
                    .unwrap();
                assert_eq!(
                    observation
                        .span()
                        .metadata()
                        .map(|metadata| metadata.name()),
                    (profile == TelemetryProfile::Debug).then_some(expected),
                    "{profile:?} {role:?} {kind:?}",
                );
            });
        }
    }
}

#[test]
fn processing_span_names_follow_component_identity() {
    for profile in [
        TelemetryProfile::Off,
        TelemetryProfile::Basic,
        TelemetryProfile::Debug,
        TelemetryProfile::Persistence,
    ] {
        for (role, kind) in [
            (ComponentRole::Transformer, ComponentSemanticKind::Query),
            (
                ComponentRole::Transformer,
                ComponentSemanticKind::Transformer,
            ),
            (ComponentRole::Service, ComponentSemanticKind::Service),
        ] {
            for operation in [
                ObservedOperation::Transform,
                ObservedOperation::Continue,
                ObservedOperation::ServiceWork,
            ] {
                tracing::subscriber::with_default(tracing_subscriber::registry(), || {
                    let graph =
                        TelemetryOptions::new(TelemetrySettings::new(profile).with_metrics(false))
                            .with_instance_id("instance")
                            .resolve("graph", None)
                            .unwrap();
                    let owner = graph
                        .observations(
                            crate::test_helpers::named_component_id("component"),
                            role,
                            kind,
                            1,
                        )
                        .unwrap();
                    let expected = if kind == ComponentSemanticKind::Query
                        && matches!(
                            operation,
                            ObservedOperation::Transform | ObservedOperation::Continue
                        ) {
                        "query.process"
                    } else if kind == ComponentSemanticKind::Transformer
                        && matches!(
                            operation,
                            ObservedOperation::Transform | ObservedOperation::Continue
                        )
                    {
                        "transformer.process"
                    } else {
                        "component.process"
                    };
                    let observation = owner
                        .begin(operation, &ExecutionContext::default(), Default::default())
                        .unwrap();
                    assert_eq!(
                        observation
                            .span()
                            .metadata()
                            .map(|metadata| metadata.name()),
                        (profile != TelemetryProfile::Off).then_some(expected),
                        "{profile:?} {role:?} {kind:?} {operation:?}",
                    );
                });
            }
        }
    }
}

#[test]
fn implementation_identity_is_owned_by_the_component_generation() {
    let graph =
        TelemetryOptions::new(TelemetrySettings::new(TelemetryProfile::Basic).with_metrics(false))
            .with_instance_id("instance")
            .resolve("graph", None)
            .unwrap();
    let owner = |generation| {
        graph
            .observations(
                crate::test_helpers::named_component_id("transformer"),
                ComponentRole::Transformer,
                ComponentSemanticKind::Transformer,
                generation,
            )
            .unwrap()
    };
    let first = owner(1);
    assert!(first.implementation.get().is_none());
    let arithmetic = ImplementationIdentity::try_new("drasi.standard/arithmetic", "1").unwrap();
    let middleware = ImplementationIdentity::try_new("drasi.standard/middleware", "1").unwrap();
    first.bind_implementation(&arithmetic).unwrap();
    first.bind_implementation(&arithmetic).unwrap();
    assert_eq!(first.implementation.get(), Some(&arithmetic.name));
    assert!(first.bind_implementation(&middleware).is_err());
    let replacement = owner(2);
    assert!(replacement.implementation.get().is_none());
    replacement.bind_implementation(&middleware).unwrap();
    assert_eq!(replacement.implementation.get(), Some(&middleware.name));
    assert_eq!(first.implementation.get(), Some(&arithmetic.name));
}

#[test]
fn operation_span_replacement_preserves_the_original_timing_lease() {
    use crate::observability::{
        HandledBranchTracker, TraceContextAdapter, TraceContextGuard, TraceContextV1,
    };

    fn context(id: u8) -> ExecutionContext {
        ExecutionContext::new(TraceContextV1::new([id; 16], [id; 8], 0, None).unwrap())
    }

    #[derive(Debug)]
    struct Adapter;
    struct Guard;
    impl TraceContextGuard for Guard {}
    impl TraceContextAdapter for Adapter {
        fn enter(&self, _: &ExecutionContext) -> Box<dyn TraceContextGuard> {
            Box::new(Guard)
        }
        fn current_context(&self) -> ExecutionContext {
            context(2)
        }
        fn span_context(&self, _: &Span) -> ExecutionContext {
            context(2)
        }
        fn set_parent(&self, _: &Span, _: &ExecutionContext) -> super::super::Result<()> {
            Ok(())
        }
        fn add_link(&self, _: &Span, _: &TraceContextV1) -> super::super::Result<()> {
            Ok(())
        }
    }

    for enabled in [false, true] {
        tracing::subscriber::with_default(tracing_subscriber::registry(), || {
            let tracker = HandledBranchTracker::new(Default::default()).unwrap();
            let parent = context(1).with_handled_branch(tracker.start().unwrap());
            let token = parent.handled_branch().unwrap().token();
            let graph = TelemetryOptions::new(
                TelemetrySettings::new(TelemetryProfile::Basic)
                    .with_metrics(false)
                    .with_tracing(enabled),
            )
            .with_instance_id("instance")
            .with_context_adapter(Arc::new(Adapter))
            .resolve("graph", None)
            .unwrap();
            let owner = graph
                .observations(
                    crate::test_helpers::named_component_id("source"),
                    ComponentRole::Source,
                    ComponentSemanticKind::Source,
                    1,
                )
                .unwrap();
            let observation = owner
                .begin(ObservedOperation::Publish, &parent, Default::default())
                .unwrap();
            assert_eq!(
                observation.context().trace(),
                context(if enabled { 2 } else { 1 }).trace()
            );
            assert_eq!(
                observation.context().handled_branch().unwrap().token(),
                token
            );
            drop((observation, parent));
            assert_eq!(tracker.diagnostics().unwrap().records, 0);
        });
    }
}

#[test]
fn query_hooks_stay_unbound_when_detail_collection_is_disabled() {
    for profile in [
        TelemetryProfile::Off,
        TelemetryProfile::Basic,
        TelemetryProfile::Persistence,
        TelemetryProfile::Debug,
    ] {
        for tracing in [false, true] {
            let graph = TelemetryOptions::new(
                TelemetrySettings::new(profile)
                    .with_metrics(false)
                    .with_tracing(tracing),
            )
            .with_instance_id("instance")
            .resolve("graph", None)
            .unwrap();
            let owner = graph
                .observations(
                    crate::test_helpers::named_component_id("query"),
                    ComponentRole::Transformer,
                    ComponentSemanticKind::Query,
                    1,
                )
                .unwrap();
            assert_eq!(
                owner.query_observer().is_some(),
                profile == TelemetryProfile::Debug && tracing
            );
        }
    }
}
