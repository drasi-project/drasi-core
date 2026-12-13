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

#![deny(missing_docs, clippy::unwrap_used, clippy::expect_used)]

//! Lifecycle hook contexts for in-process graph components.
//!
//! Every [`crate::graph::Component`] implements six required hooks:
//! Initialize, Start, Pause, Resume, Stop and Dispose. Each receives a typed
//! context carrying the operation identity, deadline and cancellation token.
//! These contexts are DrasiLib's own; the host proxy translates them
//! into plugin operations.

pub use drasi_contracts::component::lifecycle::{
    unsupported, ApplyError, Assessment, CancellationToken, DisposeReason, LifecycleError,
    LifecycleResult, OperationScope, StateIntent, StopMode, UpdateBoundary,
};
pub use drasi_contracts::{failure_kind, FailureKind};

macro_rules! scoped_context {
    ($name:ident) => {
        impl $name {
            /// Operation identity, deadline and cancellation.
            pub fn scope(&self) -> &OperationScope {
                &self.scope
            }

            /// Signalled when the graph stops waiting for this hook. The token
            /// belongs to this operation only; do not bind activation work to it.
            pub fn cancellation(&self) -> &CancellationToken {
                self.scope.cancellation()
            }

            /// When the graph stops waiting. Expiry is neither completion nor rollback.
            pub fn deadline(&self) -> Option<tokio::time::Instant> {
                self.scope.deadline()
            }
        }
    };
}

/// Context for [`crate::graph::Component::initialize`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct InitializeContext {
    scope: OperationScope,
}

/// Context for [`crate::graph::Component::start`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StartContext {
    scope: OperationScope,
    unconnected_inputs: bool,
    state_subscribers: bool,
    rebuild_destinations: Option<crate::graph::OutputBindings>,
    retained_inputs: crate::graph::RetainedInputs,
    output_sequence_floors: std::collections::BTreeMap<crate::graph::PortId, u64>,
    output_incarnations: std::collections::BTreeMap<crate::graph::PortId, u64>,
    persistent_connections: std::collections::BTreeSet<crate::graph::StreamId>,
}

/// Context for [`crate::graph::Component::pause`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PauseContext {
    scope: OperationScope,
}

/// Context for [`crate::graph::Component::resume`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ResumeContext {
    scope: OperationScope,
}

/// Context for [`crate::graph::Component::stop`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct StopContext {
    scope: OperationScope,
    mode: StopMode,
}

/// Context for [`crate::graph::Component::dispose`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct DisposeContext {
    scope: OperationScope,
    reason: DisposeReason,
    intent: StateIntent,
    attempt: u32,
}

/// Context for [`crate::graph::ComponentManagement::apply`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ApplyContext {
    scope: OperationScope,
    boundary: UpdateBoundary,
}

scoped_context!(InitializeContext);
scoped_context!(StartContext);
scoped_context!(PauseContext);
scoped_context!(ResumeContext);
scoped_context!(StopContext);
scoped_context!(DisposeContext);
scoped_context!(ApplyContext);

impl InitializeContext {
    /// Context for one Initialize operation.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl StartContext {
    /// Context for one Start operation.
    pub fn new(scope: OperationScope) -> Self {
        Self {
            scope,
            unconnected_inputs: false,
            state_subscribers: false,
            rebuild_destinations: None,
            retained_inputs: crate::graph::RetainedInputs::default(),
            output_sequence_floors: std::collections::BTreeMap::new(),
            output_incarnations: std::collections::BTreeMap::new(),
            persistent_connections: std::collections::BTreeSet::new(),
        }
    }

    pub(crate) fn with_unconnected_inputs(mut self, unconnected: bool) -> Self {
        self.unconnected_inputs = unconnected;
        self
    }

    /// The graph has no incoming data or seed relationship configured at this
    /// activation. A configured relationship waiting to bind is not unconnected.
    pub fn unconnected_inputs(&self) -> bool {
        self.unconnected_inputs
    }

    pub(crate) fn with_state_subscribers(mut self, subscribed: bool) -> Self {
        self.state_subscribers = subscribed;
        self
    }

    /// Another component has installed this component's output state through
    /// a bound state connection. Replacing that view must publish its change.
    pub fn state_subscribers(&self) -> bool {
        self.state_subscribers
    }

    pub(crate) fn with_rebuild_destinations(
        mut self,
        bindings: crate::graph::OutputBindings,
    ) -> Self {
        self.rebuild_destinations = Some(bindings);
        self
    }

    /// Actual, graph-validated destinations for a producer that must retain a
    /// correction during Start, before normal post-activation delivery binding.
    pub fn rebuild_destinations(&self) -> Option<&crate::graph::OutputBindings> {
        self.rebuild_destinations.as_ref()
    }

    pub(crate) fn with_retained_inputs(mut self, inputs: crate::graph::RetainedInputs) -> Self {
        self.retained_inputs = inputs;
        self
    }

    /// The data inputs whose pipes can lose history this component has not
    /// read. A restarted subscriber that must rebuild when an input lost history
    /// checks them before it resumes.
    pub fn retained_inputs(&self) -> &crate::graph::RetainedInputs {
        &self.retained_inputs
    }

    /// Context carrying the last sequence each output port has carried.
    pub fn with_output_sequence_floors(
        mut self,
        floors: std::collections::BTreeMap<crate::graph::PortId, u64>,
    ) -> Self {
        self.output_sequence_floors = floors;
        self
    }

    /// The last sequence each output port has carried in this process. Outputs
    /// on a port must stay above its floor, so a component that starts a new
    /// epoch, or a replacement on the same stream, continues the numbering.
    pub fn output_sequence_floors(&self) -> &std::collections::BTreeMap<crate::graph::PortId, u64> {
        &self.output_sequence_floors
    }

    /// Context carrying the incarnation the graph assigned each output port.
    pub fn with_output_incarnations(
        mut self,
        incarnations: std::collections::BTreeMap<crate::graph::PortId, u64>,
    ) -> Self {
        self.output_incarnations = incarnations;
        self
    }

    /// The incarnation the graph assigned each output port's numbering for
    /// this object: it starts the object's numbering when the component has no
    /// kept identity for the port. A durable output that kept its identity
    /// keeps its own; a volatile one uses this. The same object gets the same
    /// incarnations at every start; a new object gets higher ones.
    pub fn output_incarnations(&self) -> &std::collections::BTreeMap<crate::graph::PortId, u64> {
        &self.output_incarnations
    }

    /// The incarnation the graph assigned output `port`
    /// ([`Self::output_incarnations`]).
    ///
    /// # Errors
    ///
    /// Returns an error naming the output when the context carries none: the
    /// graph assigns every output's incarnation, and a component never
    /// chooses one.
    pub fn output_incarnation(&self, port: &crate::graph::PortId) -> anyhow::Result<u64> {
        self.output_incarnations.get(port).copied().ok_or_else(|| {
            anyhow::anyhow!(
                "the start context carries no incarnation for output {port}: the graph assigns \
                 every output's incarnation"
            )
        })
    }

    /// Context carrying the producer streams whose connection provides
    /// `persistence`.
    pub fn with_persistent_connections(
        mut self,
        streams: std::collections::BTreeSet<crate::graph::StreamId>,
    ) -> Self {
        self.persistent_connections = streams;
        self
    }

    /// The producer output streams whose connection to this component
    /// provides `persistence` (a lossless `qos` or retained channel on a
    /// persistent store): their changes reach it from a journal, so a
    /// persistent subscriber may take a volatile producer's output from them
    /// (M1.a), and a change at or below its recorded position from them is a
    /// resend, not a clock regression.
    pub fn persistent_connections(&self) -> &std::collections::BTreeSet<crate::graph::StreamId> {
        &self.persistent_connections
    }
}

impl PauseContext {
    /// Context for one Pause operation.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl ResumeContext {
    /// Context for one Resume operation.
    pub fn new(scope: OperationScope) -> Self {
        Self { scope }
    }
}

impl StopContext {
    /// Context for one Stop operation.
    pub fn new(scope: OperationScope, mode: StopMode) -> Self {
        Self { scope, mode }
    }

    /// `Drain` completes in-flight work; `Abort` cancels promptly.
    pub fn mode(&self) -> StopMode {
        self.mode
    }
}

impl DisposeContext {
    /// Fails when the reason forbids the intent.
    pub fn new(
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult<Self> {
        reason.validate(intent)?;
        Ok(Self {
            scope,
            reason,
            intent,
            attempt,
        })
    }

    /// Why the object is being retired.
    pub fn reason(&self) -> DisposeReason {
        self.reason
    }

    /// `Erase` permits erasing only state this component generation owns.
    pub fn intent(&self) -> StateIntent {
        self.intent
    }

    /// Whether owned state must be erased before releasing the object.
    pub fn erases_owned_state(&self) -> bool {
        self.intent == StateIntent::Erase
    }

    /// One for the first attempt; retries keep the same reason and intent, so
    /// erasure must tolerate being repeated.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

impl ApplyContext {
    /// Context for one accepted update at an established boundary.
    pub fn new(scope: OperationScope, boundary: UpdateBoundary) -> Self {
        Self { scope, boundary }
    }

    /// The boundary that the graph established before calling `apply`.
    pub fn boundary(&self) -> UpdateBoundary {
        self.boundary
    }
}

/// Implements every [`crate::graph::Component`] lifecycle hook as a
/// successful no-op: such a component owns nothing, so an erasing Dispose
/// has nothing to erase.
///
/// An explicit opt-in for components that own no instance or activation work.
/// Pause succeeds immediately, so a component using this macro must not run
/// independent workers that produce output while paused.
///
/// A component with some hooks of its own lists the passive ones by name:
/// `passive_component_lifecycle!(initialize, pause, resume, dispose)`. The
/// single-hook form `passive_component_lifecycle!(@hook pause, PauseContext)`
/// is equivalent to listing one hook.
///
/// Use it inside an `#[async_trait]` impl; it emits the boxed signatures that
/// `async_trait` produces, because attribute macros run before it expands.
#[macro_export]
macro_rules! passive_component_lifecycle {
    () => {
        $crate::passive_component_lifecycle!(initialize, start, pause, resume, stop, dispose);
    };
    (@hook $hook:ident, $context:ident) => {
        fn $hook<'this, 'ctx, 'async_trait>(
            &'this mut self,
            _: &'ctx $crate::graph::$context,
        ) -> ::std::pin::Pin<
            ::std::boxed::Box<
                dyn ::std::future::Future<Output = ::anyhow::Result<()>>
                    + ::std::marker::Send
                    + 'async_trait,
            >,
        >
        where
            'this: 'async_trait,
            'ctx: 'async_trait,
            Self: 'async_trait,
        {
            ::std::boxed::Box::pin(async { ::std::result::Result::Ok(()) })
        }
    };
    (@one initialize) => {
        $crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    };
    (@one start) => {
        $crate::passive_component_lifecycle!(@hook start, StartContext);
    };
    (@one pause) => {
        $crate::passive_component_lifecycle!(@hook pause, PauseContext);
    };
    (@one resume) => {
        $crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    };
    (@one stop) => {
        $crate::passive_component_lifecycle!(@hook stop, StopContext);
    };
    (@one dispose) => {
        $crate::passive_component_lifecycle!(@hook dispose, DisposeContext);
    };
    ($($hook:ident),+ $(,)?) => {
        $($crate::passive_component_lifecycle!(@one $hook);)+
    };
}
