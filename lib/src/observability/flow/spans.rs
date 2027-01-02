// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The spans of the data of a graph: one for each push, each step and each load, and at the debug
//! profile one for the commit of a step.
//!
//! Example: one order that is big. The step of `big-orders` belongs to the push of `orders`, and
//! the step of `email` to the one of `big-orders`:
//!
//! ```text
//! source.publish         orders
//! ├─ query.process       big-orders
//! │  └─ reaction.handle  email
//! └─ reaction.handle     audit
//! ```
//!
//! The runner asks who follows a piece of work when it begins, and the answer has the span until
//! the work ends ([`InASpan`]). A record carries the context of the span that sent it, and not the
//! span: one that a record holds would stay open until the last reader has it.
//!
//! Whether a trace is sampled is decided once, where it begins: at a push, a notice or a load.
//! What comes from work that is not sampled opens no span, and the runner does not ask about it.
//! An author who pushes inside of a trace has decided it: the push belongs to that trace.

use std::{
    hash::{BuildHasher, RandomState},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

use drasi_contracts::{
    telemetry::{
        ExecutionContext, ExecutionScope, RootSampling, TelemetryError, TelemetryScope,
        TraceContext,
    },
    ComponentRole,
};
use drasi_graph_runner::{Begins, Ended, Follower, Trace, Watched};
use futures::{future::BoxFuture, FutureExt};
use tracing::{field::Empty, Instrument, Span};

use super::{reason_of, Outcome};
use crate::observability::{GraphTelemetry, TELEMETRY_TARGET};

/// Opens the spans of one component. Which of them it has is settled when the runner asks about the
/// component, and not for each record.
pub(super) struct Spans {
    telemetry: GraphTelemetry,
    /// The names of the ports, by the numbers that the runner says.
    inputs: Vec<Arc<str>>,
    outputs: Vec<Arc<str>>,
    notices: Vec<Arc<str>>,
    push: bool,
    step: Option<&'static str>,
    load: bool,
    commit: bool,
    /// The query opens a span of its own in its step.
    evaluation: bool,
    draws: Draws,
    has_refused: AtomicBool,
}

/// The work that a span is for.
#[derive(Clone, Copy)]
enum Work {
    Push,
    Step,
    Load,
    Commit,
}

/// A span of this component. The parent is one that is open. None: the adapter of the host knows the
/// parent ([`TraceContextAdapter`](drasi_contracts::telemetry::TraceContextAdapter)).
macro_rules! span {
    ($scope:expr, $parent:expr, $name:literal $(, $field:ident = $value:expr)*) => {
        tracing::info_span!(target: TELEMETRY_TARGET, parent: $parent, $name,
            instance_id = $scope.instance_id(),
            graph_id = $scope.graph_id(),
            component_id = $scope.component_id().map(|id| id.as_str()),
            component_kind = $scope.kind(),
            role = $scope.role().map(|role| role.as_str()),
            outcome = Empty
            $(, $field = $value)*)
    };
}

const PUBLISH: &str = "source.publish";
const QUERY: &str = "query.process";
const MODEL: &str = "continuous_model.process";
const REACTION: &str = "reaction.handle";

impl Spans {
    /// For a graph that opens spans. None: it has no such component.
    pub(super) fn of(telemetry: &GraphTelemetry, of: &Watched<'_>) -> Option<Arc<Self>> {
        let policy = telemetry.policy();
        let scope = telemetry.scope()?;
        let step = match scope.role()? {
            ComponentRole::ContinuousModel if scope.is_continuous_query() => Some(QUERY),
            ComponentRole::ContinuousModel => Some(MODEL),
            ComponentRole::Reaction => Some(REACTION),
            _ => None,
        };
        Some(Arc::new(Self {
            push: policy.allows_span(PUBLISH),
            step: step.filter(|name| policy.allows_span(name)),
            load: policy.allows_span("component.load"),
            commit: policy.allows_span("component.commit"),
            evaluation: policy.allows_span("query.evaluate"),
            telemetry: telemetry.clone(),
            inputs: of.in_ports.to_vec(),
            outputs: of.out_ports.to_vec(),
            notices: of.notice_ports.to_vec(),
            draws: Draws::default(),
            has_refused: AtomicBool::new(false),
        }))
    }

    /// Who follows this work, which begins now. None: it has no span.
    pub(super) fn follows(self: &Arc<Self>, work: Begins<'_>) -> Option<Box<dyn Follower>> {
        let scope = self.telemetry.scope()?;
        match work {
            Begins::Push { port, changes } => {
                let port = port.and_then(|port| self.outputs.get(port));
                let opens = || {
                    span!(
                        scope,
                        None,
                        "source.publish",
                        port = port.map(|port| &**port),
                        change_count = count(changes),
                        reason = Empty
                    )
                };
                let parent = self.push.then(|| self.context_of_the_author())?;
                self.opens(Work::Push, parent, opens)
            }
            Begins::Step {
                port,
                notice,
                late,
                changes,
                trace,
            } => {
                let (ports, started_by) = match notice {
                    true => (&self.notices, "notice"),
                    false => (&self.inputs, "record"),
                };
                let port = ports.get(port).map(|port| &**port);
                macro_rules! step {
                    ($name:literal $(, $field:ident = $value:expr)*) => {
                        span!(
                            scope,
                            None,
                            $name,
                            port = port,
                            change_count = count(changes),
                            output_count = Empty,
                            late = late,
                            started_by = started_by
                            $(, $field = $value)*
                        )
                    };
                }
                let name = self.step?;
                let opens = || match name {
                    // The field has no value, so no trace shows it. The query looks whether it is
                    // there: then the profile has the span of its evaluation too.
                    QUERY if self.evaluation => step!("query.process", detail = Empty),
                    QUERY => step!("query.process"),
                    MODEL => step!("continuous_model.process"),
                    _ => step!("reaction.handle"),
                };
                let sender = match trace {
                    Trace::Of(sender) => sender.downcast_ref::<ExecutionContext>().cloned(),
                    Trace::None | Trace::NotSampled => None,
                };
                self.opens(Work::Step, sender, opens)
            }
            Begins::Load => {
                let opens = || span!(scope, None, "component.load", change_count = Empty);
                self.load.then(|| self.opens(Work::Load, None, opens))?
            }
        }
    }

    /// What the code of the author runs in, when that is a trace.
    fn context_of_the_author(&self) -> Option<ExecutionContext> {
        let context = ExecutionScope::supplied_context();
        let adapter = self.telemetry.context_adapter();
        let current = adapter.map(|adapter| adapter.current_context());
        let context = match current.filter(|current| current.trace().is_some()) {
            Some(current) => context.with_trace_from(&current),
            None => context,
        };
        context.trace().is_some().then_some(context)
    }

    /// Opens the span of this work, in the trace of `parent`. Without one a new trace begins here,
    /// and it is decided whether it is sampled. A parent without a trace is one of a graph that has
    /// no adapter: it says only that it is sampled.
    fn opens(
        self: &Arc<Self>,
        work: Work,
        parent: Option<ExecutionContext>,
        opens: impl FnOnce() -> Span,
    ) -> Option<Box<dyn Follower>> {
        let is_sampled = |context: &ExecutionContext| {
            let trace = context.trace();
            trace.is_none_or(TraceContext::sampled)
        };
        let begins = match &parent {
            Some(parent) => is_sampled(parent),
            None => self.samples_a_root(),
        };
        if !begins {
            return Some(Box::new(NotSampled));
        }
        let span = opens();
        let mut context = parent.unwrap_or_default();
        if let Some(adapter) = self
            .telemetry
            .context_adapter()
            .filter(|_| !span.is_disabled())
        {
            let sampling = self.telemetry.policy().sampling();
            match adapter.prepare_operation(&span, &context, &[], sampling) {
                Ok(()) => {
                    let own = adapter.span_context(&span);
                    // Another layer can take a span that the one of the traces does not.
                    if own.trace().is_some() {
                        context = context.with_trace_from(&own);
                    }
                }
                Err(error) => self.refused(&error),
            }
        }
        // Nobody takes the span, and there is no trace to hand on.
        let is_nothing = span.is_disabled() && context.is_empty();
        if is_nothing || !is_sampled(&context) {
            return Some(Box::new(NotSampled));
        }
        Some(Box::new(InASpan {
            spans: self.clone(),
            work,
            span,
            context,
        }))
    }

    /// With an adapter a ratio is up to the host, which is asked with the span.
    fn samples_a_root(&self) -> bool {
        match self.telemetry.policy().sampling() {
            RootSampling::Always => true,
            RootSampling::Never => false,
            RootSampling::Ratio(_) if self.telemetry.context_adapter().is_some() => true,
            RootSampling::Ratio(ratio) => self.draws.is_below(ratio.value()),
        }
    }

    /// Telemetry stops no work, so the log says it once for a component.
    #[cold]
    fn refused(&self, error: &TelemetryError) {
        if !self.has_refused.swap(true, Ordering::Relaxed) {
            let scope = self.telemetry.scope();
            let component = scope.and_then(TelemetryScope::component_id);
            let component = component.map_or("", |id| id.as_str());
            log::warn!("The traces of the component {component} are not complete: {error}");
        }
    }
}

/// Draws the traces that a ratio samples. Each push can begin one, so this asks the system for
/// randomness once, and not for each.
#[derive(Default)]
struct Draws {
    keys: RandomState,
    last: AtomicU64,
}

impl Draws {
    /// For 0.3 it is true for about three of ten traces.
    fn is_below(&self, ratio: f64) -> bool {
        let number = self.last.fetch_add(1, Ordering::Relaxed);
        let drawn = self.keys.hash_one(number) as f64 / u64::MAX as f64;
        ratio >= 1.0 || drawn < ratio
    }
}

/// OpenTelemetry has signed numbers only, and one that has no sign becomes a text there.
fn count(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// Follows work that is not sampled, so that nothing that comes from it is.
struct NotSampled;

impl Follower for NotSampled {
    fn trace(&self) -> Trace {
        Trace::NotSampled
    }

    fn ends(self: Box<Self>, _: Ended) {}
}

/// Follows a piece of work, which has this span until it ends.
struct InASpan {
    spans: Arc<Spans>,
    work: Work,
    span: Span,
    /// The one of the span: for the code of the component, and for each record that the work sends.
    context: ExecutionContext,
}

impl Follower for InASpan {
    /// The same as for a hook of the component: what its code opens belongs to the span, and what it
    /// sends to the outside can carry the context.
    fn scope<'a>(&self, work: BoxFuture<'a, ()>) -> BoxFuture<'a, ()> {
        let adapter = self.spans.telemetry.context_adapter().cloned();
        let scope = ExecutionScope::capture()
            .with_context(self.context.clone())
            .with_adapter(adapter);
        scope.scope(work.instrument(self.span.clone())).boxed()
    }

    fn trace(&self) -> Trace {
        Trace::Of(Arc::new(self.context.clone()))
    }

    fn commits(&self) -> Option<Box<dyn Follower>> {
        let spans = Some(&self.spans).filter(|spans| spans.commit)?;
        let scope = spans.telemetry.scope()?;
        let opens = || span!(scope, &self.span, "component.commit");
        spans.opens(Work::Commit, Some(self.context.clone()), opens)
    }

    fn ends(self: Box<Self>, how: Ended) {
        let span = &self.span;
        span.record("outcome", Outcome::from(how.outcome).label());
        match self.work {
            Work::Push => {
                if let Some(refusal) = how.refused {
                    span.record("reason", reason_of(refusal).1);
                }
            }
            Work::Step => {
                span.record("output_count", count(how.records));
            }
            Work::Load => {
                span.record("change_count", count(how.changes));
            }
            Work::Commit => {}
        }
    }
}
