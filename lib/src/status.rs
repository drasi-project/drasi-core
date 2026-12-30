// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host reads about an instance and its components: the instance's
//! status ([`InstanceStatus`]), whether the graph is Changing or Settled
//! ([`ChangeStatus`]), what needs fixing ([`Cause`]), each component as
//! data ([`ComponentInfo`]) and how a change ended ([`Settled`]).
//!
//! The words follow the accepted model `lib/spec/component_state.qnt`: the
//! graph is Changing while it still has a step of its own to take, and
//! Settled otherwise. Settled does not say that the graph works: a Settled
//! graph can have components that do not run, and the list of what needs
//! fixing says why. A component that is started is never in that list.

use std::fmt;

use crate::graph::{ComponentHealth, ComponentId, DependencyWait, LifecycleState};
use crate::management::PruningStatus;
use crate::ComponentRole;

/// Whether the graph still has a step of its own to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ChangeStatus {
    /// A hook is running, an accepted revision is not applied yet, or the
    /// graph will try a component again by itself.
    Changing,
    /// The graph takes no step by itself until a request or a change from
    /// outside. Components may still be failed or waiting: see
    /// [`InstanceStatus::needs_fixing`].
    Settled,
}

/// What keeps a component from running, at the component that has it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "problem", rename_all = "camelCase")]
#[non_exhaustive]
pub enum Problem {
    /// Its object could not be built, and the graph does not try again.
    CreationFailed {
        /// The failure.
        cause: String,
    },
    /// It failed, and the graph does not try again.
    Failed {
        /// The failure.
        cause: String,
    },
    /// It failed and its object is damaged (a panic or an interrupted hook):
    /// a retry builds a new object first.
    Damaged {
        /// The failure.
        cause: String,
    },
    /// Its object refused the update of its settings. A refused update is
    /// not retried: the definition must change.
    UpdateRefused {
        /// The refusal.
        cause: String,
    },
    /// Its `stop` or `dispose` failed and waits for a request.
    CleanUpFailed {
        /// The failure.
        cause: String,
    },
    /// Another component names it as a producer, and the graph has no
    /// component of this name.
    NotInGraph,
    /// A connection to it does not fit: what it requires of the connection
    /// is not provided.
    DoesNotFit {
        /// Why.
        cause: String,
    },
    /// No registered plugin provides its kind.
    PluginMissing {
        /// The kind.
        kind: String,
    },
    /// A resource it is built with (a store, a provider) is not there.
    ResourceMissing {
        /// The resource: a declared store or provider by its role and name
        /// (``store `disk` ``, ``identity provider `corp` ``), the secret
        /// store or identity provider its scope lacks as "a secret store" or
        /// "an identity provider", any other resource by its ID.
        resource: String,
    },
}

impl Problem {
    /// The request that fixes the problem.
    pub fn fix(&self) -> Fix {
        match self {
            Self::CreationFailed { .. }
            | Self::Failed { .. }
            | Self::Damaged { .. }
            | Self::CleanUpFailed { .. } => Fix::Retry,
            Self::UpdateRefused { .. } | Self::DoesNotFit { .. } => Fix::ChangeDefinition,
            Self::NotInGraph => Fix::AddComponent,
            Self::PluginMissing { .. } => Fix::RegisterPlugin,
            Self::ResourceMissing { .. } => Fix::ProvideResource,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreationFailed { cause } => write!(formatter, "creation failed ({cause})"),
            Self::Failed { cause } => write!(formatter, "failed ({cause})"),
            Self::Damaged { cause } => write!(formatter, "failed, object damaged ({cause})"),
            Self::UpdateRefused { cause } => write!(formatter, "update refused ({cause})"),
            Self::CleanUpFailed { cause } => write!(formatter, "clean-up failed ({cause})"),
            Self::NotInGraph => formatter.write_str("not in the graph"),
            Self::DoesNotFit { cause } => write!(formatter, "a connection does not fit ({cause})"),
            Self::PluginMissing { kind } => write!(formatter, "no plugin provides kind {kind}"),
            // A resource named in words; an ID holds no space.
            Self::ResourceMissing { resource } if resource.contains(' ') => {
                write!(formatter, "{resource} absent")
            }
            Self::ResourceMissing { resource } => write!(formatter, "resource {resource} absent"),
        }
    }
}

/// The request that fixes a problem, or that a refused request needs first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Fix {
    /// Retry the component ([`crate::DrasiLib::retry_component`]), or change
    /// its definition.
    Retry,
    /// Change its definition, replace it, or remove it.
    ChangeDefinition,
    /// Add the component to the definition.
    AddComponent,
    /// Register a plugin that provides the kind.
    RegisterPlugin,
    /// Provide the resource.
    ProvideResource,
    /// Start the component.
    Start,
    /// Stop the component first.
    Stop,
    /// Nothing: the component is already as the request asks.
    NotNeeded,
}

impl fmt::Display for Fix {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Retry => "retry it, or change its definition",
            Self::ChangeDefinition => "change its definition, replace it, or remove it",
            Self::AddComponent => "add it to the definition",
            Self::RegisterPlugin => "register a plugin that provides its kind",
            Self::ProvideResource => "provide the resource",
            Self::Start => "start it",
            Self::Stop => "stop it first",
            Self::NotNeeded => "nothing is needed",
        })
    }
}

/// One entry of the list of what needs fixing: a problem, the component
/// that has it, and every component it holds back.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cause {
    /// The component that has the problem. For [`Problem::NotInGraph`], the
    /// name other components wait for.
    pub component: String,
    /// The problem.
    pub problem: Problem,
    /// The components it holds back: the component itself, when it is in
    /// the graph, and every component that waits for it, directly or
    /// through others.
    pub holds_back: Vec<String>,
    /// The request that fixes it.
    pub fix: Fix,
}

impl fmt::Display for Cause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.component, self.problem)
    }
}

/// Where an instance keeps its accepted configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum Persistence {
    /// In a persistent configuration store: a new instance on the same
    /// store is built again from it.
    Kept,
    /// In memory only: the configuration ends with the process.
    Memory,
}

/// The status of an instance ([`crate::DrasiLib::status`]).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct InstanceStatus {
    /// Whether the instance is started.
    pub running: bool,
    /// The latest accepted revision.
    pub accepted_revision: u64,
    /// The accepted revision when the graph has applied it; `None` while a
    /// newer revision is accepted and not yet applied.
    pub applied_revision: Option<u64>,
    /// The last failure to apply or confirm a revision, if any.
    pub error: Option<String>,
    /// Changing or Settled.
    pub change: ChangeStatus,
    /// What needs a person or a change from outside.
    pub needs_fixing: Vec<Cause>,
    /// Where the configuration is kept.
    pub persistence: Persistence,
    /// What the orphan clean-up of the latest start found and did.
    pub orphan_cleanup: PruningStatus,
}

/// One component as data ([`crate::DrasiLib::component`]).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ComponentInfo {
    /// The component's ID.
    pub id: ComponentId,
    /// Its name.
    pub name: String,
    /// Its role.
    pub role: ComponentRole,
    /// Its kind, `<publisher>.<role>/<name>`; `None` for an object the
    /// program supplied. [`Self::parsed_kind`] gives its parts.
    pub kind: Option<String>,
    /// The host that owns it ([`crate::DrasiLibBuilder::with_host_owner`]),
    /// or `None` for a component of the definition's author.
    pub owner: Option<String>,
    /// Its one state.
    #[serde(serialize_with = "state_name")]
    pub state: LifecycleState,
    /// How it reports its health.
    #[serde(skip)]
    pub health: ComponentHealth,
    /// What it waits for, if anything.
    pub waiting_for: Vec<DependencyWait>,
    /// The failure on record, if any.
    pub failure: Option<FailureInfo>,
    /// Whether the program supplied its object, so that DrasiLib cannot
    /// build it again.
    pub supplied: bool,
    /// The components it takes input from.
    pub dependencies: Vec<ComponentId>,
    /// The components that take input from it.
    pub dependents: Vec<ComponentId>,
}

impl ComponentInfo {
    /// The parts of its kind: publisher, role and name.
    pub fn parsed_kind(&self) -> Option<drasi_contracts::Kind<'_>> {
        self.kind
            .as_deref()
            .and_then(|kind| drasi_contracts::Kind::parse(kind).ok())
    }
}

/// A component's failure on record.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct FailureInfo {
    /// What the component was doing when it failed.
    pub phase: crate::graph::FailurePhase,
    /// The cause, as text.
    pub cause: String,
    /// When it failed.
    pub at: chrono::DateTime<chrono::Utc>,
    /// Whether a retry of the same object or configuration can pass: the
    /// failure is not terminal, the object is not damaged and the failure
    /// is not a refused update. Otherwise the way out is a change of the
    /// definition or a removal.
    pub retry_can_pass: bool,
}

fn state_name<S: serde::Serializer>(
    state: &LifecycleState,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(state.name())
}

/// Which components [`crate::DrasiLib::components`] returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ComponentFilter {
    role: Option<ComponentRole>,
}

impl ComponentFilter {
    /// Every component.
    pub fn all() -> Self {
        Self::default()
    }

    /// The components of one role.
    pub fn role(role: ComponentRole) -> Self {
        Self { role: Some(role) }
    }

    pub(crate) fn admits(&self, role: ComponentRole) -> bool {
        self.role.is_none_or(|wanted| wanted == role)
    }
}

/// What a start of one component did ([`crate::DrasiLib::start_component`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Started {
    /// The component runs.
    Running,
    /// The component is to run and waits: it starts by itself when what it
    /// waits for is there. The causes say why, when something needs fixing.
    Waiting(Vec<Cause>),
}

/// How a change ended ([`Settled::ended`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChangeEnd {
    /// The graph applied the revision and has nothing more to do for it.
    Applied,
    /// A later revision was accepted before the graph settled on this one;
    /// the graph settled on `by`.
    Replaced {
        /// The revision the graph settled on.
        by: u64,
    },
}

/// What [`crate::DrasiLib::settled`] returns.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Settled {
    /// The revision that was waited for.
    pub revision: u64,
    /// How its change ended.
    pub ended: ChangeEnd,
    /// What needs fixing now.
    pub needs_fixing: Vec<Cause>,
}

/// Which captured log lines [`crate::DrasiLib::logs`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogSelector {
    /// The lines of one component, by name.
    Component(String),
    /// The lines of every component the graph has when the logs are asked
    /// for, the kept ones in the order they were written. A component added
    /// later is not followed: ask again.
    All,
}
