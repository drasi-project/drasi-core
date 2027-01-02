// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What a host reads about an instance and its components: the instance's
//! status ([`InstanceStatus`]), whether the graph is Changing or Settled
//! ([`ChangeStatus`]), what needs fixing ([`Cause`]), each component as
//! data ([`ComponentInfo`]), what the graph counts at its ports
//! ([`ComponentMetrics`]), the whole graph as one picture ([`Graph`]) and how a change
//! ended ([`Settled`]).
//!
//! The words follow the accepted model `lib/spec/component_state.qnt`: the
//! graph is Changing while it still has a step of its own to take, and
//! Settled otherwise. Settled does not say that the graph works: a Settled
//! graph can have components that do not run, and the list of what needs
//! fixing says why. A component that is started is in that list for three problems only, which
//! change no state: the object for its new settings waits for what is absent
//! ([`Problem::UpdateWaits`]) or could not be built ([`Problem::UpdateNotBuilt`]), and the
//! `dispose` of its old object failed ([`Problem::CleanUpFailed`]).

use std::fmt;

use crate::definition::{PortSchemaEntry, ResourceRole};
use crate::graph::{ComponentHealth, ComponentId, DependencyWait, LifecycleState};
use crate::management::PruningStatus;
use crate::ComponentRole;
pub use drasi_contracts::configuration_change::PutBackReason;
pub use drasi_contracts::contract::{Activity, Need, Reader};
pub use drasi_contracts::{PortDirection, PortKind};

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
    /// It read an input so slowly that the full buffer of the sender dropped a record
    /// that it had not processed. The graph never starts it again by itself. A start
    /// begins it again, from all its inputs.
    TooSlow {
        /// The inputs that it was too slow for.
        inputs: Vec<SlowInput>,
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
    /// Its new settings need what is not there, so the object for them is not built yet. It
    /// goes on as it was, with its earlier settings, and the graph builds the new object by
    /// itself when that is there. It holds back nothing.
    UpdateWaits {
        /// What it waits for: the problem that a new component with these settings has.
        on: Box<Problem>,
    },
    /// The object that its new settings need could not be built. It goes on as it was, with
    /// its earlier settings, and the graph does not try again. It holds back nothing.
    UpdateNotBuilt {
        /// The failure of the build.
        failure: String,
    },
    /// Its `stop` or `dispose` failed and waits for a request. When it is the `dispose` of
    /// an object that another one has replaced, it holds back nothing.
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
        /// The name of the producer.
        producer: String,
        /// The OUT port that the input names; none when it names no port.
        port: Option<String>,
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
    /// It needs something that its entry in the definition, or the store that the
    /// entry names, does not give.
    NeedNotMet {
        /// The key of its entry that gives it: `stateStore`, `identity`, or a setting
        /// whose reference has no value, such as `config.port`.
        key: String,
        /// The part that is there and does not give it: a store by its role and name
        /// (``store `disk` ``). None when the entry names none, and for a setting
        /// without a value.
        part: Option<String>,
        /// What the part must provide and does not. None for a setting without a value, and for
        /// a store that can provide everything and does not work now: its disk is full, or
        /// another process has it open.
        lacks: Option<Need>,
        /// What it needs, and what is there.
        reason: String,
    },
    /// It runs a function of the program, and the program did not give it.
    FunctionMissing,
}

/// An input that a component was too slow for ([`Problem::TooSlow`]).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlowInput {
    /// The input port.
    pub port: String,
    /// The name of the sender.
    pub from: String,
    /// The key of the definition that sets the size of the sender's buffer, such as
    /// `sources.orders.ports.out.buffer`.
    pub buffer: String,
}

impl Problem {
    /// What a component needs and does not get, when that is what it waits for.
    pub(crate) fn of_need(wait: &DependencyWait) -> Option<Self> {
        match wait {
            DependencyWait::Need {
                key,
                part,
                lacks,
                reason,
            } => Some(Self::NeedNotMet {
                key: key.to_string(),
                part: part.clone(),
                lacks: *lacks,
                reason: reason.clone(),
            }),
            DependencyWait::Function => Some(Self::FunctionMissing),
            _ => None,
        }
    }

    /// What a component that waits for this cannot do. None for a failure, which is
    /// not a wait.
    pub fn cannot(&self) -> Option<Cannot> {
        match self {
            Self::ResourceMissing { .. }
            | Self::NeedNotMet { .. }
            | Self::PluginMissing { .. }
            | Self::FunctionMissing => Some(Cannot::BeBuilt),
            Self::NotInGraph | Self::DoesNotFit { .. } => Some(Cannot::Start),
            Self::CreationFailed { .. }
            | Self::Failed { .. }
            | Self::TooSlow { .. }
            | Self::Damaged { .. }
            | Self::UpdateRefused { .. }
            | Self::UpdateWaits { .. }
            | Self::UpdateNotBuilt { .. }
            | Self::CleanUpFailed { .. } => None,
        }
    }

    /// The request that fixes the problem.
    pub fn fix(&self) -> Fix {
        match self {
            Self::CreationFailed { .. }
            | Self::Failed { .. }
            | Self::Damaged { .. }
            | Self::UpdateNotBuilt { .. }
            | Self::CleanUpFailed { .. } => Fix::Retry,
            // The store that it names is the right one, and does not work now.
            Self::NeedNotMet {
                part: Some(_),
                lacks: None,
                ..
            } => Fix::ProvideResource,
            Self::UpdateRefused { .. } | Self::DoesNotFit { .. } | Self::NeedNotMet { .. } => {
                Fix::ChangeDefinition
            }
            Self::UpdateWaits { on } => on.fix(),
            Self::TooSlow { .. } => Fix::Start,
            Self::FunctionMissing => Fix::GiveFunction,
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
            Self::TooSlow { inputs } => {
                let from: Vec<_> = inputs.iter().map(|it| format!("`{}`", it.from)).collect();
                let keys: Vec<_> = inputs.iter().map(|it| format!("`{}`", it.buffer)).collect();
                write!(
                    formatter,
                    "too slow to keep up with its input {}; a larger buffer ({}) or a sender \
                     of its own gives it more room",
                    from.join(" and "),
                    keys.join(" and "),
                )
            }
            Self::Damaged { cause } => write!(formatter, "failed, object damaged ({cause})"),
            Self::UpdateRefused { cause } => write!(formatter, "update refused ({cause})"),
            Self::UpdateWaits { on } => write!(
                formatter,
                "the object for its new settings is not built yet, and it goes on with its \
                 earlier settings ({on})"
            ),
            Self::UpdateNotBuilt { failure } => write!(
                formatter,
                "the object for its new settings could not be built, and it goes on with its \
                 earlier settings ({failure})"
            ),
            Self::CleanUpFailed { cause } => write!(formatter, "clean-up failed ({cause})"),
            Self::NotInGraph => formatter.write_str("not in the graph"),
            Self::DoesNotFit { cause, .. } => {
                write!(formatter, "a connection does not fit ({cause})")
            }
            Self::PluginMissing { kind } => write!(formatter, "no plugin provides kind {kind}"),
            // A resource named in words; an ID holds no space.
            Self::ResourceMissing { resource } if resource.contains(' ') => {
                write!(formatter, "{resource} absent")
            }
            Self::ResourceMissing { resource } => write!(formatter, "resource {resource} absent"),
            Self::NeedNotMet { key, reason, .. } => {
                write!(formatter, "{reason} (`{key}` names it)")
            }
            Self::FunctionMissing => formatter.write_str("its function is missing"),
        }
    }
}

/// What a component cannot do while it waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum Cannot {
    /// It has no object: a part that it is built with is missing or does not fit. It is
    /// Pending.
    BeBuilt,
    /// A producer that it reads is missing, or a connection does not fit. When it is
    /// built it is Blocked.
    Start,
}

impl fmt::Display for Cannot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::BeBuilt => "cannot be built",
            Self::Start => "cannot start",
        })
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
    /// Give the function of the program to the builder, with
    /// [`crate::DrasiLibBuilder::with_reaction`] and [`crate::application::on_change`].
    GiveFunction,
    /// Remove the component and add it again with another object: the program supplied the
    /// one that has failed ([`crate::Entry::object`]), and the graph cannot build one.
    AddAgain,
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
            Self::GiveFunction => {
                "give its function to the builder: `with_reaction` with `on_change`"
            }
            Self::AddAgain => crate::application::supplied::ADD_AGAIN,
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
    /// Whether the component that waits cannot be built or cannot start. None for a
    /// failure.
    pub cannot: Option<Cannot>,
    /// The components it holds back: the component itself, when it is in
    /// the graph, and every component that waits for it, directly or
    /// through others. Empty for a problem that leaves the component as it is.
    pub holds_back: Vec<String>,
    /// The request that fixes it.
    pub fix: Fix,
}

impl Cause {
    pub(crate) fn new(component: String, problem: Problem, holds_back: Vec<String>) -> Self {
        Self {
            component,
            cannot: problem.cannot(),
            fix: problem.fix(),
            problem,
            holds_back,
        }
    }

    /// The order of the list of what needs fixing: by the name of the component, then by
    /// the problem, which names the other part. The ID of a new component differs between
    /// a preview and the change, so it is not in the order.
    pub(crate) fn in_order(causes: impl Iterator<Item = Self>) -> Vec<Self> {
        let mut causes: Vec<_> = causes.collect();
        causes.sort_by_cached_key(|it| (it.component.clone(), it.problem.to_string()));
        causes
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.component, self.problem)
    }
}

/// Where an instance keeps its accepted configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all_fields = "camelCase")]
#[non_exhaustive]
pub enum Persistence {
    /// In a persistent configuration store: a new instance on the same
    /// store is built again from it.
    Kept,
    /// In memory only, from the first revision on: the configuration ends with the
    /// process.
    Memory,
    /// In memory only, since the instance took an object of the program
    /// ([`crate::management::ChangeRequest::ending_persistence`]). The persistent
    /// configuration store has the configuration from just before, and a new instance on
    /// the same store is built from that one. It stays so for the life of the instance,
    /// also when the object is removed.
    Ended {
        /// The last revision that the store has.
        last_on_disk: u64,
    },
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
    /// newer revision is accepted and not yet applied, and so while an
    /// all-or-nothing change is open.
    pub applied_revision: Option<u64>,
    /// The last failure to apply or confirm a revision, if any.
    pub error: Option<String>,
    /// Changing or Settled. While an all-or-nothing change is open it is
    /// Changing.
    pub change: ChangeStatus,
    /// What needs a person or a change from outside.
    pub needs_fixing: Vec<Cause>,
    /// How many steps the store of a logged graph does not have yet: a crash takes these back.
    /// The most is the `stepsBehind` of the definition, and 1 in the middle of a step when that
    /// is 0. None for a memory graph, and while the log of the graph is not open:
    /// [`Self::needs_fixing`] says why then, for each component that waits for the store.
    pub steps_behind: Option<usize>,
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
    /// Its kind, `<publisher>.<role>/<name>`, also for an object that the
    /// program supplied ([`Self::supplied`]); `None` for a component that has no
    /// component type. [`Self::parsed_kind`] gives its parts.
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
    /// The names of the senders whose object it waits for. It is Running and connected, and
    /// reads nothing yet, also from its other senders. It goes on by itself when the last of
    /// them is built, and [`crate::DrasiLib::needs_fixing`] says why each is not. Empty when
    /// it has its place at its inputs, and for a component that loads from its inputs.
    pub waits_for_the_object_of: Vec<String>,
    /// The failure on record, if any.
    pub failure: Option<FailureInfo>,
    /// Whether the program supplied its object, so that DrasiLib cannot
    /// build it again.
    pub supplied: bool,
    /// The components it takes input from.
    pub dependencies: Vec<ComponentId>,
    /// The components that take input from it.
    pub dependents: Vec<ComponentId>,
    /// Whether data flows through it: the switch as [`crate::DrasiLib::set_flow`] set it, in every
    /// state of the component. Data flows only while it is also Running.
    pub flow: Flow,
    /// How many records it processed late: after a record of another input with a later
    /// time. A larger `reorderWindowMs` makes them fewer.
    pub late: u64,
    /// The readers of its output ports: where each is and what it does, and whether the
    /// graph calls it slow.
    pub readers: Vec<Reader>,
    /// Whether a reader that starts can get what the component holds now: at least one of
    /// its output ports gives its present state. Without it, a reader starts empty.
    pub gives_state: bool,
    /// What needs fixing before it runs: its own problem, or that of a component that it
    /// waits for. One that is started has only the problems that leave it as it is:
    /// [`Problem::UpdateWaits`], [`Problem::UpdateNotBuilt`], and
    /// [`Problem::CleanUpFailed`] of its old object.
    pub needs_fixing: Vec<Cause>,
}

/// What the graph counts at the ports of one component
/// ([`crate::DrasiLib::component_metrics`]), all at one moment. A component that does not
/// run has it too.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentMetrics {
    /// The component's ID.
    pub id: ComponentId,
    /// Its name.
    pub name: String,
    /// Each input that the definition gives it, in the order of the names of its IN ports.
    pub inputs: Vec<InputMetrics>,
    /// Each OUT port, in the order in which the component declares them. Empty while the
    /// graph does not know its ports, such as when no plugin provides its kind.
    pub outputs: Vec<OutputMetrics>,
}

/// Where a component is at one of its inputs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputMetrics {
    /// The IN port.
    pub name: String,
    /// The name of the sender, which can be missing in the graph.
    pub from: String,
    /// The OUT port of the sender. None while the sender is missing, or has no single OUT
    /// port, and the input names none.
    pub from_port: Option<String>,
    /// How many records of that port the component has processed, or has in its starting
    /// data. It counts from the same beginning as [`OutputMetrics::sent`] of the sender.
    /// None while it has no place there: the input has no connection, the component has not
    /// begun, or it was too slow and lost its place.
    pub position: Option<u64>,
}

/// An OUT port of a component: its buffer and its readers.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputMetrics {
    /// The OUT port.
    pub name: String,
    /// How many records the component has sent to it. It begins again at 0 when the
    /// component begins again without its data.
    pub sent: u64,
    /// How many records its buffer holds: those that a reader has still to process. A record
    /// leaves the buffer when every reader has processed it.
    pub held: usize,
    /// The most records that its buffer holds.
    pub size: usize,
    /// Where each reader is, what it does and whether the graph calls it slow: the values
    /// that the component itself can get.
    pub readers: Vec<Reader>,
}

/// The graph as one picture ([`crate::DrasiLib::graph`]): what the accepted definition
/// says, with what runs.
///
/// Its lists have a fixed order, so two pictures of an unchanged graph are equal.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Graph {
    /// Every component that the definition declares, by name.
    pub components: Vec<GraphComponent>,
    /// Every connection, also one that waits: by the component that reads, its IN port, and
    /// then the producer.
    pub connections: Vec<Connection>,
    /// Every resource that the definition declares, by name. The store `memory` has no
    /// entry in a definition: it is in the list while a component is bound to it.
    pub resources: Vec<Resource>,
}

/// A component in the picture of the graph. [`crate::DrasiLib::component`] says more
/// about one component.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct GraphComponent {
    /// Its ID.
    pub id: ComponentId,
    /// Its name.
    pub name: String,
    /// Its role.
    pub role: ComponentRole,
    /// Its kind, `<publisher>.<role>/<name>`. Every entry of a definition has one: it is
    /// `None` only for an object that the program supplied.
    pub kind: Option<String>,
    /// Its one state. A component that is accepted and not yet in the running graph is
    /// Pending.
    #[serde(serialize_with = "state_name")]
    pub state: LifecycleState,
    /// Its ports, in the order in which its type declares them. A component whose plugin is
    /// missing has the ports that the definition names.
    pub ports: Vec<Port>,
    /// Its slots, by name: those that its type uses, and those that its entry names.
    pub slots: Vec<Slot>,
}

/// A port of a component.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Port {
    /// Its name.
    pub name: String,
    /// IN or OUT.
    pub direction: PortDirection,
    /// What it carries.
    pub kind: PortKind,
    /// The schema of an OUT port, in the form of `ports.<out>.schema` in a definition. None
    /// when the port does not say what it gives, and for an IN port.
    pub schema: Option<PortSchemaEntry>,
}

/// A place of a component for a resource.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Slot {
    /// The key of the component's entry that binds it: `stateStore`, `identity`, or the
    /// setting that reads a secret, such as `config.password`.
    pub name: String,
    /// The kind of resource that it takes.
    pub role: ResourceRole,
    /// The name of the resource that is bound to it. None when nothing is bound. A name that
    /// [`Graph::resources`] does not have is a resource that the component waits for.
    pub resource: Option<String>,
}

/// A connection from an OUT port to an IN port.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Connection {
    /// The name of the producer, as the input writes it when no component has it.
    pub from: String,
    /// The OUT port. None when the connection waits and its input names no port.
    pub from_port: Option<String>,
    /// The name of the component that reads.
    pub to: String,
    /// The IN port. None when the connection waits and nothing says which port it goes to.
    pub to_port: Option<String>,
    /// Whether it is made or waits.
    pub state: ConnectionState,
}

impl fmt::Display for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let end = |formatter: &mut fmt::Formatter<'_>, name: &str, port: &Option<String>| {
            formatter.write_str(name)?;
            port.iter()
                .try_for_each(|port| write!(formatter, ".{port}"))
        };
        end(formatter, &self.from, &self.from_port)?;
        formatter.write_str(" -> ")?;
        end(formatter, &self.to, &self.to_port)?;
        write!(formatter, ": {}", self.state)
    }
}

/// The state of a connection.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum ConnectionState {
    /// The two ports fit. Data flows when the two components run.
    Connected,
    /// The connection is not made, for the problem that [`InstanceStatus::needs_fixing`]
    /// gives too.
    Waits(Problem),
}

impl fmt::Display for ConnectionState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connected => formatter.write_str("connected"),
            Self::Waits(problem) => write!(formatter, "waits: {problem}"),
        }
    }
}

/// A resource of the graph.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Resource {
    /// Its name.
    pub name: String,
    /// What it is: a state store, a secret store or an identity provider.
    pub role: ResourceRole,
    /// Its kind.
    pub kind: String,
    /// The names of the components that use it, and of the resources whose settings read it,
    /// in order.
    pub used_by: Vec<String>,
}

/// The switch of a component ([`crate::DrasiLib::set_flow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Flow {
    /// Data flows through the component while it is Running.
    On,
    /// No data flows through it. It takes nothing new, and it keeps its state and its
    /// place at its inputs.
    Off,
    /// It processes what waited when the switch was set, and then the switch is off. So it is
    /// after a restart of the process, also when it had not processed all of that.
    Drain,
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
    /// The start has succeeded: the component runs. A later request can have stopped the
    /// component again when this answer comes.
    Running,
    /// The component is to run and waits: it starts by itself when what it
    /// waits for is there. The causes say why, when something needs fixing.
    Waiting(Vec<Cause>),
    /// The instance does not run, so the component does not run either. It can have been
    /// stopped after the start was asked for. The next start of
    /// the instance starts each component whose definition says `autoStart`, and only those.
    InstanceNotRunning,
}

/// How a change ended ([`Settled::ended`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeEnd {
    /// The graph applied the revision and has nothing more to do for it.
    Applied,
    /// The change was all-or-nothing and did not reach its end: the
    /// configuration from before it is back.
    PutBack {
        /// The revision that put it back.
        revision: u64,
        /// Why.
        reason: PutBackReason,
    },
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
