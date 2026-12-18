// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stateful continuous models.
//!
//! A continuous model reads changes on its input port, maintains state and
//! publishes the changes to that state on its output port. A Continuous Query
//! is one such continuous model; so is any other component whose output is the
//! current state it maintains.
//!
//! This module is everything those continuous models share:
//!
//! - lifecycle and the atomic, non-atomic and volatile storage profiles;
//! - configuration identity, producer epoch and committed input progress;
//! - bootstrap from a provider or from connected inputs, including a first
//!   input connected after the continuous model started;
//! - restart replay of unconfirmed output, rebuild after a history gap or a
//!   first input that a running dependent must follow, crash-safe
//!   installation, and refusal when retained state cannot be trusted;
//! - the materialized output and its snapshot, snapshot-and-follow and replay
//!   readers, delivery confirmation and scheduled work;
//! - durable input images and private tables for the logic's own state;
//! - the update rules for the shared options and output retention.
//!
//! An implementation supplies only [`ContinuousModelLogic`]: how input changes
//! update its private state and which output changes they produce.

mod binding;
mod component;
mod engine;
mod non_atomic;
mod observations;
mod output;
mod rebuild;
mod recovery;
mod state;
mod update;
mod volatile;

use std::{num::NonZeroUsize, sync::Arc};

use anyhow::{Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use drasi_contracts::{
    ChangeEnvelope, ComponentId, ComponentUpdatePlan, GraphProducerIdentity, InputBinding,
    InputEnvelope, OutputProgress, OutputReaders, PortId, QueryRecoveryPolicy as RecoveryPolicy,
    Record, SourceTransactionLimits, StreamId,
};

pub use drasi_contracts::telemetry::QueryObservationPhase;

pub use binding::{BoundContext, ContextBinding, ContextGuard};
pub use component::StatefulContinuousModel;
pub use observations::{Observations, Run};
pub use output::{
    apply_operations, derive_output, difference, logical_sequence, restore_row, row_key,
    row_mutations, ContinuousModelOutput, OutputState, Rows,
};
pub use state::{
    apply_inputs, apply_inputs_where, get_value, get_values, set_value, HostState, InputChange,
    ModelState,
};
#[cfg(any(test, feature = "test-support"))]
pub use state::{MemoryState, MemoryTransaction};
pub use update::{update_plan, validate_reconstruction, RECOVERY_OPTIONS};

use crate::{
    config::Field,
    config::ValueType,
    contracts::{
        Capability, Claim, ComponentDescription, IdentityGrade, InstanceDeclaration,
        KindCapabilities,
    },
    wire::{ApplyUpdateRequest, CreateRequest, DeclareRequest, UpdateRequest},
    Capabilities, HostProcessingContext,
};

/// The input port every stateful continuous model reads.
pub const INPUT_PORT: &str = "in";
/// The output port every stateful continuous model publishes its state on.
pub const OUTPUT_PORT: &str = "out";

/// What a stateful continuous model implementation supplies.
///
/// The runtime calls these hooks inside host processing operations, so state
/// changes commit atomically with the continuous model's output and input progress.
///
/// The one capability-gated hook is a typed handler, [`Self::updates`],
/// present exactly when the factory declares management. Every other hook
/// with a default is optional, because the stateful runtime declares and
/// serves its capability for every logic and the default is the correct
/// answer of logic that does not use it: `bind`, `reset`, `scope`,
/// `bind_inputs` and `committed` have nothing private to bind, clear, scope,
/// rebind or annotate; `take_schedule_change`, `next_due` and `due` say that
/// nothing is scheduled; `decorate`, `verify` and `verify_owner` add and
/// check no annotations of their own; `row_mutations`, `restore_row`,
/// `difference` and `readers` use the shared output rows and readers; and
/// `rebuild_supported` says that re-reading the single input reproduces the
/// state.
#[async_trait]
pub trait ContinuousModelLogic: Send + Sync + Sized + 'static {
    /// Private state opened over the component's bound host stores, such as
    /// an evaluator and its indexes. Use `()` when the output is the state.
    type State: Send + Sync + 'static;
    /// One input batch decoded for evaluation.
    type Prepared: Send + 'static;
    /// What evaluating a batch produced, before it is projected to output.
    type Evaluation: Send + 'static;

    /// Binds private stores to one processing operation. Dropping the
    /// returned guard unbinds them.
    fn bind(&self, _context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        Ok(Box::new(()))
    }

    /// Opens private state inside a bound operation, after any owned reset.
    async fn open(&self, context: &Arc<HostProcessingContext>) -> Result<Arc<Self::State>>;

    /// Clears in-memory state that an owned storage reset does not reach.
    async fn reset(&self, _state: &Self::State) -> Result<()> {
        Ok(())
    }

    /// Returns the input scope a batch evaluates in, when the logic distinguishes
    /// its inputs.
    fn scope(
        &self,
        _input: &InputEnvelope,
        _phase: QueryObservationPhase,
    ) -> Result<Option<ComponentId>> {
        Ok(None)
    }

    /// Handles the Host's change of the bound inputs.
    fn bind_inputs(&self, _bindings: &[InputBinding]) -> Result<()> {
        Ok(())
    }

    /// Decodes one batch. `source` names the source that committed input
    /// progress attributes a steady batch to.
    fn prepare(
        &self,
        input: &ChangeEnvelope,
        scope: Option<ComponentId>,
        source: Option<ComponentId>,
        phase: QueryObservationPhase,
    ) -> Result<Self::Prepared>;

    /// Applies a prepared batch to private state.
    async fn evaluate(
        &self,
        state: &Self::State,
        prepared: &mut Self::Prepared,
        phase: QueryObservationPhase,
        observations: &Observations,
    ) -> Result<Self::Evaluation>;

    /// Returns the output changes an evaluation produced, as an envelope on the
    /// output stream numbered `sequence`, or `None` when nothing changed.
    fn project(
        &self,
        input: &ChangeEnvelope,
        prepared: Self::Prepared,
        evaluation: Self::Evaluation,
        sequence: u64,
    ) -> Result<Option<ChangeEnvelope>>;

    /// Annotates an output after its transaction committed.
    fn committed(&self, _output: &mut ChangeEnvelope, _core_return_ns: u64) -> Result<()> {
        Ok(())
    }

    /// Returns whether processing changed the logic's own schedule since last asked.
    fn take_schedule_change(&self) -> bool {
        false
    }

    /// Returns the physical time the logic next has scheduled work.
    async fn next_due(&self, _state: &Self::State) -> Result<Option<u64>> {
        Ok(None)
    }

    /// Runs due scheduled work, returning its output numbered `sequence`.
    async fn due(
        &self,
        _state: &Self::State,
        _sequence: u64,
        _observations: &Observations,
    ) -> Result<Option<ChangeEnvelope>> {
        Ok(None)
    }

    /// Adds the logic's own annotations to an output before it is stored.
    fn decorate(
        &self,
        _output: &mut ChangeEnvelope,
        _producer: &GraphProducerIdentity,
        _generation: u64,
    ) -> Result<()> {
        Ok(())
    }

    /// Checks a stored, retained or confirmed output against this logic.
    fn verify(
        &self,
        _output: &ChangeEnvelope,
        _producer: &GraphProducerIdentity,
        _generation: u64,
    ) -> Result<()> {
        Ok(())
    }

    /// Refuses a reset that would discard `output` when it belongs to another
    /// owner than `producer`'s continuous model. Undecodable outputs are allowed.
    fn verify_owner(
        &self,
        _output: &ChangeEnvelope,
        _producer: &GraphProducerIdentity,
    ) -> Result<()> {
        Ok(())
    }

    /// Returns the storage keys and current images of the rows `output` changed.
    fn row_mutations(
        &self,
        output: &ChangeEnvelope,
        after: &Rows,
    ) -> Result<Vec<(u64, Option<Bytes>)>> {
        Ok(output::row_mutations(output, after))
    }

    /// Rebuilds a stored row.
    fn restore_row(&self, key: u64, payload: Bytes) -> Result<Record> {
        output::restore_row(key, payload)
    }

    /// Returns the output that moves a dependent from `old` to `new` after a rebuild
    /// read `upstream` again.
    fn difference(
        &self,
        old: &Rows,
        new: &Rows,
        stream: &StreamId,
        sequence: u64,
        _upstream: &StreamId,
    ) -> Result<Option<ChangeEnvelope>> {
        output::difference(old, new, stream.clone(), sequence)
    }

    /// Returns whether re-reading the single input reproduces this state, so a
    /// rebuild can replace it.
    fn rebuild_supported(&self) -> bool {
        true
    }

    /// Readers of the output beyond snapshot, follow and replay. Called once
    /// when the continuous model is created.
    fn readers(
        &self,
        _output: &Arc<ContinuousModelOutput>,
        readers: OutputReaders,
    ) -> OutputReaders {
        readers
    }

    /// Returns the logic's in-place updates. Present exactly when the
    /// factory declares management ([`capabilities`]`(true)`); the
    /// continuous model's management handler is present exactly when this
    /// is, and construction refuses a difference from the declaration.
    fn updates(&self) -> Option<&dyn ContinuousModelUpdates<Self::State>> {
        None
    }
}

/// In-place updates of a stateful continuous model's logic, for a factory
/// that declares management ([`ContinuousModelLogic::updates`]).
pub trait ContinuousModelUpdates<State>: Send + Sync {
    /// Plans an update. `state` is the open state, when the continuous model
    /// is running, for a plan that depends on what it retains.
    /// [`update_plan`] applies the shared rules.
    ///
    /// # Errors
    ///
    /// Returns an error when the update cannot be planned.
    fn plan_update(
        &self,
        state: Option<&State>,
        request: &UpdateRequest,
    ) -> Result<ComponentUpdatePlan>;

    /// Applies an approved in-place update, returning the retained output
    /// capacity the new configuration requires.
    ///
    /// # Errors
    ///
    /// Returns an error when the update cannot be applied; the logic is
    /// then unchanged.
    fn apply_update(&self, request: &ApplyUpdateRequest) -> Result<NonZeroUsize>;
}

/// What the logic declares about its output when the continuous model is created.
pub struct Settings {
    /// The output stream.
    pub stream: StreamId,
    /// Retained output history, in outputs.
    pub capacity: NonZeroUsize,
    /// The snapshot dataset name.
    pub dataset: String,
    /// The logic configuration retained state was built from. Retained
    /// state is reused only with the same value.
    pub identity: serde_json::Value,
    /// Complete source transactions; these require atomic publication.
    pub source_transactions: Option<SourceTransactionLimits>,
}

/// The runtime's own configuration options, shared by every stateful
/// continuous model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// `bootstrap`: initialize state from the bound bootstrap provider or the
    /// connected input's current state.
    pub bootstrap: bool,
    /// `volatile`: keep state in memory only.
    pub volatile: bool,
    /// `publication: nonAtomic`: publish state, output and input progress
    /// separately. Always `false` for volatile state.
    pub non_atomic: bool,
    /// `recovery`: what to do with retained state that cannot be reused.
    pub recovery: RecoveryPolicy,
    /// `resetConfiguration`: reset retained state when the configuration
    /// changed.
    pub reset_configuration: bool,
}

impl Options {
    /// Reads the options from a component configuration; absent fields take
    /// their defaults.
    ///
    /// # Errors
    ///
    /// Returns an error for a field of the wrong type or an unknown value.
    pub fn parse(configuration: &serde_json::Value) -> Result<Self> {
        use crate::contracts::ConfigurationRefusal;
        let flag = |name: &str| -> Result<bool> {
            configuration
                .get(name)
                .map(|value| {
                    value.as_bool().ok_or_else(|| {
                        anyhow::Error::from(ConfigurationRefusal::at(
                            name,
                            format!("{name} must be a boolean"),
                        ))
                    })
                })
                .transpose()
                .map(Option::unwrap_or_default)
        };
        let volatile = flag("volatile")?;
        let non_atomic = match configuration.get("publication") {
            None => false,
            Some(serde_json::Value::String(value)) if value == "atomic" => false,
            Some(serde_json::Value::String(value)) if value == "nonAtomic" => true,
            _ => {
                return Err(ConfigurationRefusal::at(
                    "publication",
                    "publication must be 'atomic' or 'nonAtomic'",
                )
                .into())
            }
        };
        let recovery = match configuration.get("recovery") {
            None => RecoveryPolicy::Strict,
            Some(serde_json::Value::String(value)) if value == "strict" => RecoveryPolicy::Strict,
            Some(serde_json::Value::String(value)) if value == "autoReset" => {
                RecoveryPolicy::AutoReset
            }
            _ => {
                return Err(ConfigurationRefusal::at(
                    "recovery",
                    "recovery must be 'strict' or 'autoReset'",
                )
                .into())
            }
        };
        Ok(Self {
            bootstrap: flag("bootstrap")?,
            volatile,
            non_atomic: non_atomic && !volatile,
            recovery,
            reset_configuration: flag("resetConfiguration")?,
        })
    }

    /// Reads the options as [`Self::parse`] does and applies the runtime's
    /// own rules that a schema cannot express, each refused at its setting:
    /// `recovery: autoReset` needs a configured bootstrap to rebuild from.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::contracts::ConfigurationRefusal`] at the refused
    /// setting.
    pub fn checked(configuration: &serde_json::Value) -> Result<Self> {
        let options = Self::parse(configuration)?;
        crate::contracts::ConfigurationRefusal::ensure(
            options.recovery != RecoveryPolicy::AutoReset || options.bootstrap,
            "recovery",
            "recovery: autoReset requires a configured bootstrap to rebuild state from",
        )?;
        Ok(options)
    }
}

/// How a continuous model retains committed output: the `outboxCapacity`
/// it publishes ([`configuration_fields`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputRetention {
    /// The retained outputs when `outboxCapacity` is unset; the factory's
    /// parsing of the setting uses the same default.
    pub default: NonZeroUsize,
    /// Whether an in-place update can raise it (`live`); otherwise a change
    /// rebuilds the component and keeps its state (`runtime`).
    pub live: bool,
}

impl Default for OutputRetention {
    /// One retained output ([`output_capacity`]'s default), changed by a
    /// rebuild.
    fn default() -> Self {
        Self {
            default: NonZeroUsize::MIN,
            live: false,
        }
    }
}

/// The names of the runtime's shared options ([`configuration_fields`]),
/// which a factory's own configuration parsing skips.
pub const OPTION_FIELDS: [&str; 6] = [
    "bootstrap",
    "volatile",
    "publication",
    "recovery",
    "resetConfiguration",
    "outboxCapacity",
];

/// Returns the runtime's optional configuration fields, for a factory's schema.
/// `bootstrap`, `volatile` and `publication` are derived settings: DrasiLib
/// fills them from the component's bootstrap, store and publication.
/// `recovery` and `resetConfiguration` decide only what happens to retained
/// state that cannot be reused, so a change of either rebuilds the component
/// and keeps its state (`runtime`). `outboxCapacity` decides only how much
/// output is retained (a restart keeps the newest); `retention` gives its
/// published default and whether an in-place update can raise it (`live`)
/// or a change rebuilds the component and keeps its state (`runtime`).
pub fn configuration_fields(retention: OutputRetention) -> [Field; 6] {
    use drasi_contracts::definition::DerivedSetting;
    use drasi_contracts::ChangeClass;
    [
        Field::new(
            "bootstrap",
            ValueType::Boolean,
            false,
            "Initialize state from the bound bootstrap provider or the connected input's current state.",
        )
        .derived(DerivedSetting::Bootstrap),
        Field::new(
            "volatile",
            ValueType::Boolean,
            false,
            "Keep state in memory only; every initialization publishes a new output epoch.",
        )
        .derived(DerivedSetting::Volatile),
        Field::new(
            "publication",
            ValueType::String,
            false,
            "Publication of state, output and input progress: atomic (default) or nonAtomic.",
        )
        .derived(DerivedSetting::Publication),
        Field::new(
            "recovery",
            ValueType::String,
            false,
            "Recovery policy for retained state that cannot be reused: strict (default) or autoReset.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "resetConfiguration",
            ValueType::Boolean,
            false,
            "Reset retained state when the configuration changed.",
        )
        .change(ChangeClass::Runtime),
        Field::new(
            "outboxCapacity",
            ValueType::Integer,
            false,
            "Committed outputs retained for replay and restart delivery.",
        )
        .minimum(1)
        .default(serde_json::json!(retention.default.get()))
        .change(if retention.live {
            ChangeClass::Live
        } else {
            ChangeClass::Runtime
        }),
    ]
}

/// Returns the capabilities every stateful continuous model declares. Implementations add
/// their own, such as the Continuous Query declaration or extra readers.
pub fn capabilities(manages_updates: bool) -> Capabilities {
    let input = PortId::input;
    let output = PortId::output;
    Capabilities {
        output_progress: Some(OutputProgress::Origin),
        output_snapshots: vec![output()],
        output_follows: vec![output()],
        output_replays: vec![output()],
        continuations: true,
        startup_continuation: true,
        wakeups: true,
        input_binding_updates: true,
        management: manages_updates,
        indexed_processing: true,
        volatile_processing: true,
        non_atomic_publication: true,
        committed_input_progress: Some(input()),
        durable_bootstrap: Some(input()),
        durable_output: true,
        erases_owned_state: true,
        ..Capabilities::default()
    }
}

/// Declares a stateful continuous model from its shared options
/// ([`Options::checked`]) and its bound `processing`:
///
/// - its output always gives a new subscriber its current contents
///   (`startingState`, the state lane);
/// - kept in memory (`volatile`), its output carries a volatile producer
///   identity, new on every construction;
/// - otherwise its state is persistent: it provides `persistence` and its
///   output a durable identity with `replay` (and `atomicCommit` under
///   atomic publication); it requires `persistence` of its `processing`
///   resource, `restartableOutput` of each producer it reads (it resumes
///   from the input position it committed) and `stableComponentIds` (its
///   state is keyed by its ID).
///
/// The storage profile follows the `volatile` setting DrasiLib derives from
/// the component's store, because the runtime refuses a `processing`
/// resource whose profile differs; what the bound resources provide is not
/// known when a configuration is first checked. Without `processing` bound
/// it claims no storage. A configured bootstrap reads upstream state.
///
/// # Errors
///
/// Returns a [`crate::contracts::ConfigurationRefusal`] for an invalid
/// shared option.
pub fn declare(request: &DeclareRequest) -> Result<InstanceDeclaration> {
    let options = Options::checked(&request.request.configuration)?;
    let relations =
        ComponentDescription::undeclared().with_upstream_initial_state(options.bootstrap);
    let declaration = InstanceDeclaration::new(relations)
        .providing(Claim::output(Capability::StartingState, PortId::output()));
    if !request.bound("processing") {
        return Ok(declaration);
    }
    if options.volatile {
        return Ok(declaration.providing_on_outputs(
            &request.descriptor,
            Capability::OutputIdentity(IdentityGrade::Volatile),
        ));
    }
    let declaration = declaration
        .providing(Claim::component(Capability::Persistence))
        .providing_on_outputs(
            &request.descriptor,
            Capability::OutputIdentity(IdentityGrade::Durable),
        )
        .providing_on_outputs(&request.descriptor, Capability::Replay)
        .requiring(Claim::slot(Capability::Persistence, "processing"))
        .requiring_on_inputs(&request.descriptor, Capability::RestartableOutput)
        .requiring(Claim::component(Capability::StableComponentIds));
    Ok(if options.non_atomic {
        declaration
    } else {
        declaration.providing_on_outputs(&request.descriptor, Capability::AtomicCommit)
    })
}

/// The kind lists of a stateful continuous model ([`declare`]).
pub fn kind_capabilities() -> KindCapabilities {
    KindCapabilities::new()
        .with_provides(Claim::output(Capability::StartingState, PortId::output()))
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_provide(Claim::any_output(Capability::OutputIdentity(
            IdentityGrade::Durable,
        )))
        .with_may_provide(Claim::any_output(Capability::Replay))
        .with_may_provide(Claim::any_output(Capability::AtomicCommit))
        .with_may_require(Claim::slot(Capability::Persistence, "processing"))
        .with_may_require(Claim::any_input(Capability::RestartableOutput))
        .with_may_require(Claim::component(Capability::StableComponentIds))
}

/// Returns the retained output history a configuration names, defaulting to one.
pub fn output_capacity(request: &CreateRequest) -> Result<NonZeroUsize> {
    Ok(request
        .configuration
        .get("outboxCapacity")
        .map(|value| serde_json::from_value::<NonZeroUsize>(value.clone()))
        .transpose()
        .context("invalid output retention capacity")?
        .unwrap_or(NonZeroUsize::MIN))
}
