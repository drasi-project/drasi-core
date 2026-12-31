// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::*;
use crate::observability::{
    ScopedComponent, TelemetryOptions, TelemetryProfile, TelemetrySettings,
};
use drasi_contracts::ComponentRole;

/// A component of `role` named `name`, as a Continuous Query when
/// `continuous_query` is set.
fn scoped(name: &str, role: ComponentRole, continuous_query: bool) -> ScopedComponent {
    let component = ScopedComponent::new(crate::test_fixtures::named_component_id(name), role);
    if continuous_query {
        component.with_continuous_query()
    } else {
        component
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
        for (role, continuous_query) in [
            (ComponentRole::ContinuousModel, true),
            (ComponentRole::ContinuousModel, false),
            (ComponentRole::Service, false),
        ] {
            tracing::subscriber::with_default(tracing_subscriber::registry(), || {
                let graph =
                    TelemetryOptions::new(TelemetrySettings::new(profile).with_metrics(false))
                        .with_instance_id("instance")
                        .resolve("graph", None)
                        .unwrap();
                let owner = graph
                    .observations(scoped("component", role, continuous_query), 1)
                    .unwrap();
                let observation = owner
                    .begin(
                        ObservedOperation::ServiceWork,
                        &ExecutionContext::default(),
                        Default::default(),
                    )
                    .unwrap();
                assert_eq!(
                    observation.span.metadata().map(|metadata| metadata.name()),
                    (profile != TelemetryProfile::Off).then_some("component.process"),
                    "{profile:?} {role:?} {continuous_query}",
                );
            });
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
                scoped("model", ComponentRole::ContinuousModel, false),
                generation,
            )
            .unwrap()
    };
    let first = owner(1);
    assert!(first.implementation.get().is_none());
    let arithmetic =
        ImplementationIdentity::try_new("drasi.continuous-model/arithmetic", "1").unwrap();
    let middleware =
        ImplementationIdentity::try_new("drasi.continuous-model/middleware", "1").unwrap();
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
fn an_operation_span_replaces_the_trace_of_its_parent() {
    use crate::observability::{TraceContext, TraceContextAdapter, TraceContextGuard};

    fn context(id: u8) -> ExecutionContext {
        ExecutionContext::new(TraceContext::new([id; 16], [id; 8], 0, None).unwrap())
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
        fn add_link(&self, _: &Span, _: &TraceContext) -> super::super::Result<()> {
            Ok(())
        }
    }

    for enabled in [false, true] {
        tracing::subscriber::with_default(tracing_subscriber::registry(), || {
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
                .observations(scoped("source", ComponentRole::Source, false), 1)
                .unwrap();
            let observation = owner
                .begin(ObservedOperation::Start, &context(1), Default::default())
                .unwrap();
            assert_eq!(
                observation.scope.context().trace(),
                context(if enabled { 2 } else { 1 }).trace()
            );
        });
    }
}
