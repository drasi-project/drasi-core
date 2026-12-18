// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The closed default set of capabilities, the claims that place them at a
//! component's sites, a kind's four lists and the invariant that bounds an
//! instance's claims by its kind's lists.
//!
//! A [`Capability`] is a general property, never a specific resource. A
//! [`Claim`] provides or requires one at a [`Site`]: the component itself,
//! one of its ports or one of its slots. A kind publishes
//! [`KindCapabilities`]: what every instance provides and requires, and what
//! an instance may provide or require depending on its configuration. An
//! instance's concrete claims ([`InstanceClaims`]) always stay within its
//! kind's lists ([`KindCapabilities::admits`]); a claim outside them is a
//! defect of the kind, never a refusal of a configuration.
//!
//! The laws of the set ([`provided_closure`], [`InstanceClaims::with_laws`])
//! add what a claim implies, so an author cannot forget them. A capability
//! that is not claimed is not provided, and a requirement that is not
//! claimed requires nothing.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    ComponentDescriptor, DeliveryGuarantee, PipeCapabilities, PipeCapability, PortDirection,
    PortId, PortKind,
};

/// The grade of an output's producer identity. `Durable` is the higher
/// grade: it also provides `Volatile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IdentityGrade {
    /// A producer identity that is new for each construction.
    Volatile,
    /// A producer identity that is stable across restarts.
    Durable,
}

impl fmt::Display for IdentityGrade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Volatile => "volatile",
            Self::Durable => "durable",
        })
    }
}

/// One capability of the closed default set DrasiLib ships. It is versioned
/// with the plugin ABI and contains only general properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Capability {
    /// After a restart, a subscriber that kept its position gets exactly what
    /// follows it.
    RestartableOutput,
    /// The output carries a producer identity of this grade.
    OutputIdentity(IdentityGrade),
    /// The output, or its connection, can publish again from a committed
    /// position.
    Replay,
    /// The output can give a new subscriber its current contents.
    StartingState,
    /// The output is published in the same commit as the producer's state and
    /// input progress.
    AtomicCommit,
    /// Each change reaches the subscriber once.
    ExactlyOnceDelivery,
    /// Transport: FIFO for each logical producer stream.
    FifoPerStream,
    /// Transport: merged by event time and query-local rank.
    RankedEventOrder,
    /// Transport: capacity pressure waits or refuses instead of dropping.
    Backpressure,
    /// Transport: delivered events are acknowledged separately.
    ExplicitAcknowledgement,
    /// Transport: atomic delivery and acknowledgement in a negotiated scope.
    Transactions,
    /// Transport: retained history within the declared storage lifetime.
    RetainedHistory,
    /// Committed data survives a process restart.
    Persistence,
    /// A state store keeps state in structures it maintains and looks up in
    /// more than one way: graph elements by reference and by relation, their
    /// earlier versions, aggregation state, scheduled work, current results,
    /// retained output and progress.
    IndexedState,
    /// A state store keeps values by key, as a source or a reaction keeps its
    /// own state.
    KeyValueState,
    /// A component keeps its ID across restarts.
    StableComponentIds,
    /// The instance's configuration, its allocated IDs and change history
    /// survive a process restart.
    ConfigurationPersistence,
    /// The component can be built again from its stored configuration.
    Reconstructible,
    /// Secret references can be resolved.
    Secrets,
    /// Credentials can be obtained.
    Identity,
    /// A private location, removed at shutdown.
    TemporaryStorage,
    /// Components can run in a child instance.
    ChildInstanceIsolation,
}

/// The dimension a capability is asked in: of a connected producer's output
/// and the connection, of the resource bound to a slot, or of the scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Dimension {
    /// Asked of a connected producer's output port and of the connection.
    Connection,
    /// Asked of the resource bound to a slot.
    Binding,
    /// Asked of any provider in the component's scope.
    Scope,
}

impl Capability {
    /// Every capability of the default set, each grade listed once.
    pub const ALL: [Self; 23] = [
        Self::RestartableOutput,
        Self::OutputIdentity(IdentityGrade::Volatile),
        Self::OutputIdentity(IdentityGrade::Durable),
        Self::Replay,
        Self::StartingState,
        Self::AtomicCommit,
        Self::ExactlyOnceDelivery,
        Self::FifoPerStream,
        Self::RankedEventOrder,
        Self::Backpressure,
        Self::ExplicitAcknowledgement,
        Self::Transactions,
        Self::RetainedHistory,
        Self::Persistence,
        Self::IndexedState,
        Self::KeyValueState,
        Self::StableComponentIds,
        Self::ConfigurationPersistence,
        Self::Reconstructible,
        Self::Secrets,
        Self::Identity,
        Self::TemporaryStorage,
        Self::ChildInstanceIsolation,
    ];

    /// The dimension the capability is asked in.
    pub fn dimension(self) -> Dimension {
        match self {
            Self::Persistence | Self::IndexedState | Self::KeyValueState => Dimension::Binding,
            Self::StableComponentIds
            | Self::ConfigurationPersistence
            | Self::Reconstructible
            | Self::Secrets
            | Self::Identity
            | Self::TemporaryStorage
            | Self::ChildInstanceIsolation => Dimension::Scope,
            _ => Dimension::Connection,
        }
    }

    /// Whether the capability is a delivery mechanic of a pipe.
    pub fn is_transport(self) -> bool {
        matches!(
            self,
            Self::FifoPerStream
                | Self::RankedEventOrder
                | Self::Backpressure
                | Self::ExplicitAcknowledgement
                | Self::Transactions
                | Self::RetainedHistory
        )
    }

    /// Whether this capability, provided, satisfies `required`: the same
    /// capability, at an equal or higher grade.
    pub fn satisfies(self, required: Self) -> bool {
        match (self, required) {
            (Self::OutputIdentity(provided), Self::OutputIdentity(required)) => {
                provided >= required
            }
            (provided, required) => provided == required,
        }
    }

    /// Whether the two are the same capability, whatever their grades.
    pub fn same_kind(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    /// The capability a pipe's transport member provides. The transport
    /// members `durableAcceptance`, `replay` and `exactlyOnce` are
    /// `persistence`, `replay` and `exactlyOnceDelivery`.
    pub fn of_pipe(capability: PipeCapability) -> Self {
        match capability {
            PipeCapability::FifoPerStream => Self::FifoPerStream,
            PipeCapability::RankedEventOrder => Self::RankedEventOrder,
            PipeCapability::Backpressure => Self::Backpressure,
            PipeCapability::DurableAcceptance => Self::Persistence,
            PipeCapability::ExplicitAcknowledgement => Self::ExplicitAcknowledgement,
            PipeCapability::Replay => Self::Replay,
            PipeCapability::RetainedHistory => Self::RetainedHistory,
            PipeCapability::Transactions => Self::Transactions,
            PipeCapability::ExactlyOnce => Self::ExactlyOnceDelivery,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::RestartableOutput => "restartableOutput",
            Self::OutputIdentity(grade) => return write!(f, "outputIdentity({grade})"),
            Self::Replay => "replay",
            Self::StartingState => "startingState",
            Self::AtomicCommit => "atomicCommit",
            Self::ExactlyOnceDelivery => "exactlyOnceDelivery",
            Self::FifoPerStream => "fifoPerStream",
            Self::RankedEventOrder => "rankedEventOrder",
            Self::Backpressure => "backpressure",
            Self::ExplicitAcknowledgement => "explicitAcknowledgement",
            Self::Transactions => "transactions",
            Self::RetainedHistory => "retainedHistory",
            Self::Persistence => "persistence",
            Self::IndexedState => "indexedState",
            Self::KeyValueState => "keyValueState",
            Self::StableComponentIds => "stableComponentIds",
            Self::ConfigurationPersistence => "configurationPersistence",
            Self::Reconstructible => "reconstructible",
            Self::Secrets => "secrets",
            Self::Identity => "identity",
            Self::TemporaryStorage => "temporaryStorage",
            Self::ChildInstanceIsolation => "childInstanceIsolation",
        };
        f.write_str(name)
    }
}

/// Where a claim is placed: the component itself, one of its own ports or
/// one of its own slots. Never another resource.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Site {
    /// The component itself.
    Component,
    /// One data output port.
    Output(PortId),
    /// One data input port.
    Input(PortId),
    /// Every data output port.
    AnyOutput,
    /// Every data input port.
    AnyInput,
    /// One named slot (a dependency the component binds a resource to).
    Slot(String),
}

impl Site {
    /// Whether a claim at this site also holds at `other`: the same site, or
    /// every output (input) for one output (input).
    pub fn covers(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::AnyOutput, Self::Output(_)) | (Self::AnyInput, Self::Input(_)) => true,
            (left, right) => left == right,
        }
    }

    fn is_output(&self) -> bool {
        matches!(self, Self::Output(_) | Self::AnyOutput)
    }

    fn is_input(&self) -> bool {
        matches!(self, Self::Input(_) | Self::AnyInput)
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Component => f.write_str("the component"),
            Self::Output(port) => write!(f, "output '{port}'"),
            Self::Input(port) => write!(f, "input '{port}'"),
            Self::AnyOutput => f.write_str("every output"),
            Self::AnyInput => f.write_str("every input"),
            Self::Slot(slot) => write!(f, "slot '{slot}'"),
        }
    }
}

/// A capability provided or required at a site of a component.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Claim {
    /// The capability, with its grade.
    pub capability: Capability,
    /// Where it is claimed.
    pub site: Site,
}

impl Claim {
    /// A claim of `capability` at `site`.
    pub fn new(capability: Capability, site: Site) -> Self {
        Self { capability, site }
    }

    /// A claim at the component itself.
    pub fn component(capability: Capability) -> Self {
        Self::new(capability, Site::Component)
    }

    /// A claim at one output port.
    pub fn output(capability: Capability, port: PortId) -> Self {
        Self::new(capability, Site::Output(port))
    }

    /// A claim at one input port.
    pub fn input(capability: Capability, port: PortId) -> Self {
        Self::new(capability, Site::Input(port))
    }

    /// A claim at every output port.
    pub fn any_output(capability: Capability) -> Self {
        Self::new(capability, Site::AnyOutput)
    }

    /// A claim at every input port.
    pub fn any_input(capability: Capability) -> Self {
        Self::new(capability, Site::AnyInput)
    }

    /// A claim at one slot.
    pub fn slot(capability: Capability, slot: impl Into<String>) -> Self {
        Self::new(capability, Site::Slot(slot.into()))
    }

    /// Whether this claim, provided, satisfies `required`: its site covers
    /// the required site and its capability satisfies the required one.
    pub fn satisfies(&self, required: &Self) -> bool {
        self.site.covers(&required.site) && self.capability.satisfies(required.capability)
    }
}

impl fmt::Display for Claim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` at {}", self.capability, self.site)
    }
}

/// Provided claims with what they imply by the laws of the set, sorted and
/// without duplicates:
/// - `outputIdentity(durable)` also provides `outputIdentity(volatile)` and
///   `restartableOutput` at its site;
/// - `configurationPersistence` also provides `stableComponentIds`.
pub fn provided_closure<'a>(claims: impl IntoIterator<Item = &'a Claim>) -> Vec<Claim> {
    let mut closed = BTreeSet::new();
    for claim in claims {
        closed.insert(claim.clone());
        match claim.capability {
            Capability::OutputIdentity(IdentityGrade::Durable) => {
                closed.insert(Claim::new(
                    Capability::OutputIdentity(IdentityGrade::Volatile),
                    claim.site.clone(),
                ));
                closed.insert(Claim::new(
                    Capability::RestartableOutput,
                    claim.site.clone(),
                ));
            }
            Capability::ConfigurationPersistence => {
                closed.insert(Claim::new(
                    Capability::StableComponentIds,
                    claim.site.clone(),
                ));
            }
            _ => {}
        }
    }
    closed.into_iter().collect()
}

/// What storage provides, at itself, from the failures its committed data
/// survives: `persistence` exactly when surviving a process restart is
/// guaranteed. Storage that declares nothing (`Unknown`) or no guarantee
/// provides nothing.
pub fn storage_claims(durability: drasi_core_types::interface::StorageDurability) -> Vec<Claim> {
    if !durability.is_volatile() {
        vec![Claim::component(Capability::Persistence)]
    } else {
        Vec::new()
    }
}

/// The two storage services of a state store: `indexedState` and
/// `keyValueState`. Every state store provides both, because both are kept
/// through the one state store interface.
pub fn state_services() -> [Claim; 2] {
    [
        Claim::component(Capability::IndexedState),
        Claim::component(Capability::KeyValueState),
    ]
}

/// What a state store provides, at the store itself: its two storage
/// services ([`state_services`]) and, from the failures its committed data
/// survives, `persistence` ([`storage_claims`]).
pub fn state_store_claims(
    durability: drasi_core_types::interface::StorageDurability,
) -> Vec<Claim> {
    let mut claims = storage_claims(durability);
    claims.extend(state_services());
    claims
}

/// What a connection between a producer's output and a subscriber's input
/// provides, by the connection law: `persistence` and `replay` when its pipe
/// accepts durably, replays and is lossless (it applies backpressure rather
/// than dropping entries), and neither otherwise; `exactlyOnceDelivery` when
/// the pipe is lossless, the producer's output provides
/// `outputIdentity(durable)`, and either the producer or the connection
/// provides `replay` (a producer's replay cannot restore an entry a lossy
/// pipe dropped after accepting it); and the pipe's transport terms.
pub fn connection_provides(
    producer: &InstanceClaims,
    output: &PortId,
    pipe: &PipeCapabilities,
) -> BTreeSet<Capability> {
    let mut provided: BTreeSet<Capability> = pipe
        .supported()
        .iter()
        .map(|capability| Capability::of_pipe(*capability))
        .collect();
    let lossless = pipe.supported().contains(&PipeCapability::Backpressure);
    if !lossless {
        provided.remove(&Capability::Persistence);
        provided.remove(&Capability::Replay);
    }
    let site = Site::Output(output.clone());
    let replay =
        producer.provides(Capability::Replay, &site) || provided.contains(&Capability::Replay);
    if lossless
        && replay
        && producer.provides(Capability::OutputIdentity(IdentityGrade::Durable), &site)
    {
        provided.insert(Capability::ExactlyOnceDelivery);
    }
    provided
}

/// The concrete claims of one instance: what it provides and what it
/// requires, each at a site of the instance.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceClaims {
    /// The provided claims.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<Claim>,
    /// The required claims.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Claim>,
}

impl InstanceClaims {
    /// Claims that provide and require nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether nothing is claimed.
    pub fn is_empty(&self) -> bool {
        self.provides.is_empty() && self.requires.is_empty()
    }

    /// Adds a provided claim.
    pub fn providing(mut self, claim: Claim) -> Self {
        self.provides.push(claim);
        self
    }

    /// Adds a required claim.
    pub fn requiring(mut self, claim: Claim) -> Self {
        self.requires.push(claim);
        self
    }

    /// The claims with what they imply by the laws of the set, sorted and
    /// without duplicates: the provided closure ([`provided_closure`]);
    /// `reconstructible` of every component required by a provider of
    /// `configurationPersistence`; and `stableComponentIds` required by a
    /// component that provides `persistence` for its own data, which is
    /// keyed by its ID (persistent data needs stable IDs).
    pub fn with_laws(&self) -> Self {
        let provides = provided_closure(&self.provides);
        let mut requires: BTreeSet<Claim> = self.requires.iter().cloned().collect();
        if provides
            .iter()
            .any(|claim| claim.capability == Capability::ConfigurationPersistence)
        {
            requires.insert(Claim::component(Capability::Reconstructible));
        }
        if provides.contains(&Claim::component(Capability::Persistence)) {
            requires.insert(Claim::component(Capability::StableComponentIds));
        }
        Self {
            provides,
            requires: requires.into_iter().collect(),
        }
    }

    /// Whether `capability` is provided at `site`, including what the
    /// provided claims imply by the laws of the set.
    pub fn provides(&self, capability: Capability, site: &Site) -> bool {
        let required = Claim::new(capability, site.clone());
        provided_closure(&self.provides)
            .iter()
            .any(|claim| claim.satisfies(&required))
    }

    /// Whether `capability` is required at `site` (by a claim at that site,
    /// or at every port of its direction).
    pub fn requires(&self, capability: Capability, site: &Site) -> bool {
        self.requires
            .iter()
            .any(|claim| claim.capability == capability && claim.site.covers(site))
    }

    /// The capabilities required at `site`.
    pub fn required_at<'a>(&'a self, site: &'a Site) -> impl Iterator<Item = Capability> + 'a {
        self.requires
            .iter()
            .filter(move |claim| claim.site.covers(site))
            .map(|claim| claim.capability)
    }

    /// The highest grade of producer identity `port` provides, if any.
    pub fn output_identity(&self, port: &PortId) -> Option<IdentityGrade> {
        let site = Site::Output(port.clone());
        [IdentityGrade::Durable, IdentityGrade::Volatile]
            .into_iter()
            .find(|grade| self.provides(Capability::OutputIdentity(*grade), &site))
    }

    /// The delivery guarantee an input keys on a producer identity: exactly
    /// once when it requires `exactlyOnceDelivery`, at least once when it
    /// requires an output identity; `None` for an unkeyed input.
    pub fn input_guarantee(&self, port: &PortId) -> Option<DeliveryGuarantee> {
        let site = Site::Input(port.clone());
        if self.requires(Capability::ExactlyOnceDelivery, &site) {
            Some(DeliveryGuarantee::ExactlyOnce)
        } else if self
            .required_at(&site)
            .any(|capability| matches!(capability, Capability::OutputIdentity(_)))
        {
            Some(DeliveryGuarantee::AtLeastOnce)
        } else {
            None
        }
    }

    /// Checks that every claim is at a site of `sites` where its capability
    /// can be claimed.
    ///
    /// # Errors
    ///
    /// Returns the first [`CapabilityDefect`].
    pub fn validate(&self, sites: &KindSites) -> Result<(), CapabilityDefect> {
        check_claims(ClaimList::Provides, &self.provides, sites)?;
        check_claims(ClaimList::Requires, &self.requires, sites)
    }

    /// Whether any input keys delivery on a producer identity.
    pub fn has_keyed_inputs(&self) -> bool {
        self.requires.iter().any(|claim| {
            claim.site.is_input()
                && matches!(
                    claim.capability,
                    Capability::ExactlyOnceDelivery | Capability::OutputIdentity(_)
                )
        })
    }
}

/// Which of a kind's four lists, or an instance's two, a claim is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ClaimList {
    /// Every instance provides it, or this instance provides it.
    Provides,
    /// An instance may provide it.
    MayProvide,
    /// Every instance requires it, or this instance requires it.
    Requires,
    /// An instance may require it.
    MayRequire,
}

impl ClaimList {
    fn provided(self) -> bool {
        matches!(self, Self::Provides | Self::MayProvide)
    }
}

impl fmt::Display for ClaimList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Provides => "provides",
            Self::MayProvide => "mayProvide",
            Self::Requires => "requires",
            Self::MayRequire => "mayRequire",
        })
    }
}

/// A kind's or an instance's claim that breaks the rules of the
/// vocabulary or the invariant. It is a defect of the kind (its plugin),
/// refused when the plugin loads or declares; never a refusal of the
/// configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CapabilityDefect {
    /// A claim names a port or slot the kind does not have.
    #[error("{list} {claim}, which is not a site of the kind")]
    UnknownSite {
        /// The list.
        list: ClaimList,
        /// The claim.
        claim: Claim,
    },
    /// A claim is at a site its capability cannot be claimed at.
    #[error("{list} {claim}: {reason}")]
    Misplaced {
        /// The list.
        list: ClaimList,
        /// The claim.
        claim: Claim,
        /// Why it cannot be claimed there.
        reason: &'static str,
    },
    /// The same claim is in two of the kind's lists.
    #[error("{claim} is in both {first} and {second}")]
    Overlap {
        /// The claim.
        claim: Claim,
        /// The first list.
        first: ClaimList,
        /// The second list.
        second: ClaimList,
    },
    /// An instance claim that the kind's lists do not allow.
    #[error("the instance {list} {claim}, which the kind's lists do not allow")]
    Outside {
        /// The instance's list.
        list: ClaimList,
        /// The claim.
        claim: Claim,
    },
    /// A claim the kind always makes that the instance does not.
    #[error("the kind always {list} {claim}, but the instance does not")]
    Missing {
        /// The kind's list.
        list: ClaimList,
        /// The claim.
        claim: Claim,
    },
}

/// The sites a kind has: its data output and input ports, and its slots.
/// With `slots` unknown, slot names are not checked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KindSites {
    /// The data output ports.
    pub outputs: BTreeSet<PortId>,
    /// The data input ports.
    pub inputs: BTreeSet<PortId>,
    /// The slots, when known.
    pub slots: Option<BTreeSet<String>>,
}

impl KindSites {
    /// The data ports of `descriptor`, with the slots unknown.
    pub fn of(descriptor: &ComponentDescriptor) -> Self {
        let mut sites = Self::default();
        for port in descriptor.ports() {
            if port.kind() != PortKind::Data {
                continue;
            }
            match port.direction() {
                PortDirection::Output => sites.outputs.insert(port.id().clone()),
                PortDirection::Input => sites.inputs.insert(port.id().clone()),
            };
        }
        sites
    }

    /// The same sites with these slots.
    pub fn with_slots<S: Into<String>>(mut self, slots: impl IntoIterator<Item = S>) -> Self {
        self.slots = Some(slots.into_iter().map(Into::into).collect());
        self
    }

    fn has(&self, site: &Site) -> bool {
        match site {
            Site::Component => true,
            Site::AnyOutput => !self.outputs.is_empty(),
            Site::AnyInput => !self.inputs.is_empty(),
            Site::Output(port) => self.outputs.contains(port),
            Site::Input(port) => self.inputs.contains(port),
            Site::Slot(slot) => self.slots.as_ref().is_none_or(|slots| slots.contains(slot)),
        }
    }

    /// The claim at each concrete site it holds at: a claim at every
    /// output (input) once per output (input) port.
    fn expand(&self, claim: &Claim) -> Vec<Claim> {
        let ports = match claim.site {
            Site::AnyOutput => &self.outputs,
            Site::AnyInput => &self.inputs,
            _ => return vec![claim.clone()],
        };
        ports
            .iter()
            .map(|port| {
                Claim::new(
                    claim.capability,
                    if claim.site == Site::AnyOutput {
                        Site::Output(port.clone())
                    } else {
                        Site::Input(port.clone())
                    },
                )
            })
            .collect()
    }
}

/// Checks that `claim`, in `list`, is at a site its capability can be
/// claimed at:
/// - connection capabilities are provided on outputs (`exactlyOnceDelivery`
///   also on the component, for a reaction's destination) and required on
///   inputs (transport terms also on outputs; `atomicCommit` and
///   `exactlyOnceDelivery` also of the component itself);
/// - storage capabilities (`persistence`, `indexedState`, `keyValueState`)
///   are provided by the component and required of a slot or of the
///   component's own state;
/// - scope capabilities are provided and required by the component.
fn check_placement(list: ClaimList, claim: &Claim) -> Result<(), CapabilityDefect> {
    let capability = claim.capability;
    let site = &claim.site;
    let (allowed, reason) = match (capability.dimension(), list.provided()) {
        (Dimension::Connection, true) => (
            site.is_output()
                || (*site == Site::Component && capability == Capability::ExactlyOnceDelivery),
            "a connection capability is provided on an output",
        ),
        (Dimension::Connection, false) => (
            site.is_input()
                || (site.is_output() && capability.is_transport())
                || (*site == Site::Component
                    && matches!(
                        capability,
                        Capability::AtomicCommit | Capability::ExactlyOnceDelivery
                    )),
            "a connection capability is required on an input",
        ),
        (Dimension::Binding, true) => (
            *site == Site::Component,
            "a storage capability is provided by the component",
        ),
        (Dimension::Binding, false) => (
            matches!(site, Site::Component | Site::Slot(_)),
            "a storage capability is required of a slot or of the component's own state",
        ),
        (Dimension::Scope, _) => (
            *site == Site::Component,
            "a scope capability is claimed by the component",
        ),
    };
    if allowed {
        Ok(())
    } else {
        Err(CapabilityDefect::Misplaced {
            list,
            claim: claim.clone(),
            reason,
        })
    }
}

fn check_claims<'a>(
    list: ClaimList,
    claims: impl IntoIterator<Item = &'a Claim>,
    sites: &KindSites,
) -> Result<(), CapabilityDefect> {
    for claim in claims {
        if !sites.has(&claim.site) {
            return Err(CapabilityDefect::UnknownSite {
                list,
                claim: claim.clone(),
            });
        }
        check_placement(list, claim)?;
    }
    Ok(())
}

/// A kind's four lists: what every instance provides and requires, and what
/// an instance may provide or require depending on its configuration.
/// Connection capabilities sit on the kind's ports: provided on outputs,
/// required on inputs. For `outputIdentity`, a provided grade is the highest
/// grade the kind can provide; a required grade is one it can require.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KindCapabilities {
    /// What every instance provides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<Claim>,
    /// What an instance provides depending on its configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_provide: Vec<Claim>,
    /// What every instance requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Claim>,
    /// What an instance requires depending on its configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub may_require: Vec<Claim>,
}

impl KindCapabilities {
    /// Lists that claim nothing: every instance provides and requires
    /// nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// The lists of an origin declared by
    /// [`crate::InstanceDeclaration::origin_outputs`]: every instance's
    /// outputs carry a producer identity (volatile at least), and an instance
    /// may provide `persistence`, a durable identity and `replay`.
    pub fn origin_outputs() -> Self {
        Self::new()
            .with_provides(Claim::any_output(Capability::OutputIdentity(
                IdentityGrade::Volatile,
            )))
            .with_may_provide(Claim::any_output(Capability::OutputIdentity(
                IdentityGrade::Durable,
            )))
            .with_may_provide(Claim::any_output(Capability::Replay))
            .with_may_provide(Claim::component(Capability::Persistence))
    }

    /// The lists of a state store kind: every instance provides the two
    /// storage services ([`state_services`]), and an instance may provide
    /// `persistence`.
    pub fn state_store() -> Self {
        let [indexed, key_value] = state_services();
        Self::new()
            .with_provides(indexed)
            .with_provides(key_value)
            .with_may_provide(Claim::component(Capability::Persistence))
    }

    /// The lists of a secret store kind: every instance provides `secrets`.
    pub fn secret_store() -> Self {
        Self::new().with_provides(Claim::component(Capability::Secrets))
    }

    /// The lists of an identity provider kind: every instance provides
    /// `identity`.
    pub fn identity_provider() -> Self {
        Self::new().with_provides(Claim::component(Capability::Identity))
    }

    /// Whether every list is empty.
    pub fn is_empty(&self) -> bool {
        self.provides.is_empty()
            && self.may_provide.is_empty()
            && self.requires.is_empty()
            && self.may_require.is_empty()
    }

    /// Adds a claim every instance provides.
    pub fn with_provides(mut self, claim: Claim) -> Self {
        self.provides.push(claim);
        self
    }

    /// Adds a claim an instance may provide.
    pub fn with_may_provide(mut self, claim: Claim) -> Self {
        self.may_provide.push(claim);
        self
    }

    /// Adds a claim every instance requires.
    pub fn with_requires(mut self, claim: Claim) -> Self {
        self.requires.push(claim);
        self
    }

    /// Adds a claim an instance may require.
    pub fn with_may_require(mut self, claim: Claim) -> Self {
        self.may_require.push(claim);
        self
    }

    /// The lists with what their provided claims imply by the laws of the
    /// set, each sorted and without duplicates. A law's claim already in
    /// `provides` is not repeated in `mayProvide`.
    pub fn with_laws(&self) -> Self {
        let provides = InstanceClaims {
            provides: self.provides.clone(),
            requires: self.requires.clone(),
        }
        .with_laws();
        let may = InstanceClaims {
            provides: self.may_provide.clone(),
            requires: self.may_require.clone(),
        }
        .with_laws();
        Self {
            may_provide: may
                .provides
                .into_iter()
                .filter(|claim| !provides.provides.contains(claim))
                .collect(),
            may_require: may
                .requires
                .into_iter()
                .filter(|claim| !provides.requires.contains(claim))
                .collect(),
            provides: provides.provides,
            requires: provides.requires,
        }
    }

    fn lists(&self) -> [(ClaimList, &Vec<Claim>); 4] {
        [
            (ClaimList::Provides, &self.provides),
            (ClaimList::MayProvide, &self.may_provide),
            (ClaimList::Requires, &self.requires),
            (ClaimList::MayRequire, &self.may_require),
        ]
    }

    /// Checks the lists as a plugin's load does: every claim is at a site
    /// the kind has and its capability can be claimed there, and the four
    /// lists are disjoint, per site.
    ///
    /// # Errors
    ///
    /// Returns the first [`CapabilityDefect`].
    pub fn validate(&self, sites: &KindSites) -> Result<(), CapabilityDefect> {
        let lists = self.lists();
        for (list, claims) in lists {
            check_claims(list, claims, sites)?;
        }
        for (index, (first, claims)) in lists.iter().enumerate() {
            for (second, others) in &lists[index + 1..] {
                if let Some(claim) = claims.iter().find(|claim| others.contains(claim)) {
                    return Err(CapabilityDefect::Overlap {
                        claim: claim.clone(),
                        first: *first,
                        second: *second,
                    });
                }
            }
        }
        Ok(())
    }

    /// Checks the invariant that bounds an instance's claims by its kind's
    /// lists:
    ///
    /// ```text
    /// kind.provides ⊆ instance.provides ⊆ kind.provides ∪ kind.may_provide
    /// kind.requires ⊆ instance.requires ⊆ kind.requires ∪ kind.may_require
    /// ```
    ///
    /// Provided claims are compared with what they imply by the laws, and a
    /// provided grade within the highest listed grade; a required grade
    /// must be listed. A claim at every output (input) holds at each.
    ///
    /// # Errors
    ///
    /// Returns the first [`CapabilityDefect`], naming the site and the
    /// capability.
    pub fn admits(
        &self,
        instance: &InstanceClaims,
        sites: &KindSites,
    ) -> Result<(), CapabilityDefect> {
        check_claims(ClaimList::Provides, &instance.provides, sites)?;
        check_claims(ClaimList::Requires, &instance.requires, sites)?;
        // Both sides with what the laws imply: a requirement a law adds (for
        // example `stableComponentIds` of a component that provides
        // `persistence`) holds whether or not a plugin writes it.
        let lists = self.with_laws();
        let instance = &instance.with_laws();
        lists.admits_closed(instance, sites)
    }

    fn admits_closed(
        &self,
        instance: &InstanceClaims,
        sites: &KindSites,
    ) -> Result<(), CapabilityDefect> {
        let expand = |claims: &[Claim]| -> Vec<Claim> {
            claims
                .iter()
                .flat_map(|claim| sites.expand(claim))
                .collect()
        };
        let allowed_provided = expand(&provided_closure(
            self.provides.iter().chain(&self.may_provide),
        ));
        let provided = expand(&provided_closure(&instance.provides));
        for claim in &provided {
            if !allowed_provided
                .iter()
                .any(|allowed| allowed.satisfies(claim))
            {
                return Err(CapabilityDefect::Outside {
                    list: ClaimList::Provides,
                    claim: claim.clone(),
                });
            }
        }
        for claim in expand(&self.provides) {
            if !provided.iter().any(|actual| actual.satisfies(&claim)) {
                return Err(CapabilityDefect::Missing {
                    list: ClaimList::Provides,
                    claim,
                });
            }
        }
        let allowed_required = expand(
            &self
                .requires
                .iter()
                .chain(&self.may_require)
                .cloned()
                .collect::<Vec<_>>(),
        );
        let required = expand(&instance.requires);
        for claim in &required {
            if !allowed_required.contains(claim) {
                return Err(CapabilityDefect::Outside {
                    list: ClaimList::Requires,
                    claim: claim.clone(),
                });
            }
        }
        for claim in expand(&self.requires) {
            if !required.contains(&claim) {
                return Err(CapabilityDefect::Missing {
                    list: ClaimList::Requires,
                    claim,
                });
            }
        }
        Ok(())
    }

    /// Every capability an instance of the kind may require (its `requires`
    /// and `mayRequire`), for tools that show what a kind can need.
    pub fn may_need(&self) -> BTreeSet<Capability> {
        self.requires
            .iter()
            .chain(&self.may_require)
            .map(|claim| claim.capability)
            .collect()
    }
}

#[cfg(test)]
mod tests;
