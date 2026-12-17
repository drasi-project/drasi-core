//! The declaration of a component instance: its claims and its relational
//! facts.
//!
//! An [`InstanceDeclaration`] is what a factory states about one instance it
//! would build, without building it: the capabilities the instance provides
//! and requires at its sites ([`crate::Claim`]), the relational facts that
//! relate it to specific other components ([`ComponentDescription`]:
//! bootstrap pairing, served namespace, element identity, relay relations,
//! the shared input cut, `startsAfterSubscribers`), and the fingerprints of its
//! configuration ([`crate::Fingerprints`]). Pipe providers state
//! [`PipeCapabilities`]. The graph compares declarations when it binds an
//! edge or a resource and never infers a missing fact: a capability that is
//! not claimed is not provided, and an undeclared fact satisfies no
//! requirement.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    Capability, CapabilityDefect, Claim, ComponentDescriptor, Fingerprints, IdentityGrade,
    InstanceClaims, KindSites, PipeCapabilities, PortDirection, PortId, Site,
};

/// How an output relates to the component's other ports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputRelation {
    /// `Relay` outputs carry their input's progress boundary forward instead
    /// of owning one.
    pub progress: crate::OutputProgress,
    /// The output is published atomically with every other output that
    /// declares this relation.
    pub atomic_with_outputs: bool,
}

impl OutputRelation {
    /// An origin output: it owns its progress boundary and is not published
    /// atomically with other outputs.
    pub const ORIGIN: Self = Self {
        progress: crate::OutputProgress::Origin,
        atomic_with_outputs: false,
    };
    /// A relay output: it carries its input's progress boundary and no
    /// producer identity of its own.
    pub const RELAY: Self = Self {
        progress: crate::OutputProgress::Relay,
        atomic_with_outputs: false,
    };
}

/// The declared relational facts of one port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortDescription {
    /// A data output: how it relates to the component's other ports.
    Output(OutputRelation),
    /// A bootstrap input: what initialization the component accepts there.
    BootstrapInput(BootstrapInputDescription),
    /// A bootstrap output: what the snapshots served there carry.
    BootstrapOutput(BootstrapOutputDescription),
}

/// A versioned source/bootstrap coordination protocol: the typed contract
/// between a coordination-capable source and its paired providers. Shared
/// constants in the family's `*-common` crate name it; it is a declared
/// capability, never a plugin or implementation name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapProtocol {
    /// The protocol's name.
    pub name: String,
    /// The protocol's version.
    pub version: u32,
}

impl BootstrapProtocol {
    /// Returns a protocol of a name and version.
    pub fn new(name: impl Into<String>, version: u32) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }
}

impl std::fmt::Display for BootstrapProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.name, self.version)
    }
}

/// What a bootstrap output's sessions complete with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BootstrapCompletionKind {
    /// Not declared; satisfies no requirement.
    Undeclared,
    /// Records only: no watermarks, no completion state, no progress
    /// binding, and preparation is always ready.
    Quiescent,
    /// Current records and their producer-scoped output cursor. This says
    /// nothing about retention or whether the producer survives a restart.
    OutputCut,
    /// May complete with source watermarks and completion state, and may
    /// bind the subscriber's source progress.
    Durable,
    /// A relay (a source serving its provider's sessions): completes as the
    /// providers on the component's own bootstrap inputs do, or quiescently
    /// (an empty snapshot) when none is connected.
    Relayed,
}

/// Whose element namespace a provider's records use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ElementNamespace {
    /// Not declared; imposes no requirement.
    Undeclared,
    /// Records carry their own identities (a query's output snapshot).
    Own,
    /// Records are namespaced by the source whose bootstrap input the
    /// provider is connected to. The graph relation (the provider's edge to
    /// that source) supplies the source; the provider never names it.
    ServedSource,
}

/// How a component identifies the elements of one family, for comparing a
/// provider with the source it serves. `scheme` is a family-defined identity
/// scheme and `binding` its canonical description (selected tables and key
/// columns). Equal values produce equal element identities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ElementIdentity {
    /// The family-defined identity scheme.
    pub scheme: String,
    /// The scheme's canonical description of the identified elements.
    pub binding: String,
}

/// Declared facts of a bootstrap output port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapOutputDescription {
    /// What the provider's sessions complete with.
    pub completion: BootstrapCompletionKind,
    /// The coordination protocol the provider requires of the source it
    /// serves; `None` for an unpaired provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<BootstrapProtocol>,
    /// Whose element namespace the provider's records use.
    pub namespace: ElementNamespace,
    /// The element identities the provider produces, when they must equal
    /// the served source's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<ElementIdentity>,
}

impl BootstrapOutputDescription {
    /// A bootstrap output that declares nothing.
    pub const UNDECLARED: Self = Self {
        completion: BootstrapCompletionKind::Undeclared,
        pairing: None,
        namespace: ElementNamespace::Undeclared,
        identity: None,
    };
    /// A relay's output (a source serving its provider's sessions).
    pub const RELAYED: Self = Self {
        completion: BootstrapCompletionKind::Relayed,
        pairing: None,
        namespace: ElementNamespace::Own,
        identity: None,
    };
    /// A committed-output snapshot (a Continuous Query or another continuous model serving its own
    /// results): output-cursor watermarks under its own identities.
    pub const OUTPUT_SNAPSHOT: Self = Self {
        completion: BootstrapCompletionKind::OutputCut,
        pairing: None,
        namespace: ElementNamespace::Own,
        identity: None,
    };
}

/// What initialization a bootstrap input accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BootstrapAcceptance {
    /// Only quiescent providers (no watermarks, state or progress).
    Quiescent,
    /// Quiescent providers and materialized outputs with a logical cut.
    /// No source-driver positions, opaque handover state or recovery.
    Bounded,
    /// Quiescent providers, output cuts and durable providers.
    Durable,
}

impl BootstrapAcceptance {
    /// Returns whether an input with this acceptance accepts a provider that
    /// completes with `completion`.
    pub fn accepts(self, completion: BootstrapCompletionKind) -> bool {
        use BootstrapCompletionKind::{OutputCut, Quiescent};
        matches!(
            (self, completion),
            (Self::Durable, _)
                | (Self::Quiescent, Quiescent)
                | (Self::Bounded, Quiescent | OutputCut)
        )
    }
}

/// Declared facts of a bootstrap input port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapInputDescription {
    /// What initialization the input accepts.
    pub accepts: BootstrapAcceptance,
    /// The input belongs to a source that relays its subscribers' sessions to
    /// the provider connected here, so the provider serves that source's
    /// element namespace.
    pub source_relay: bool,
}

impl BootstrapInputDescription {
    /// A source's bootstrap input.
    pub const SOURCE_RELAY: Self = Self {
        accepts: BootstrapAcceptance::Durable,
        source_relay: true,
    };
    /// A Continuous Query's or durable continuous model's bootstrap input.
    pub const DURABLE: Self = Self {
        accepts: BootstrapAcceptance::Durable,
        source_relay: false,
    };
    /// A quiescent continuous model's bootstrap input.
    pub const QUIESCENT: Self = Self {
        accepts: BootstrapAcceptance::Quiescent,
        source_relay: false,
    };
    /// A volatile continuous model that rebuilds from records and suppresses
    /// buffered live input covered by those records' output cuts.
    pub const BOUNDED: Self = Self {
        accepts: BootstrapAcceptance::Bounded,
        source_relay: false,
    };
}

/// A source's offer to coordinate bootstrap with paired providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BootstrapCoordination {
    /// The coordination protocol the source offers.
    pub protocol: BootstrapProtocol,
    /// Only a provider paired through `protocol` may be connected (the
    /// source admits no live data before its coordinated snapshot).
    pub required: bool,
    /// The providers paired through `protocol` answer catch-up requests: a
    /// returning subscriber's missed changes, replayed from the source's own
    /// history ([`crate::SourceCatchUp`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub catch_up: bool,
}

/// The claims of the resources bound to each slot of one instance, as its
/// factory sees them when it declares the instance: for each slot, what every
/// resource bound to it provides (claims at the resource itself).
pub type BoundClaims = BTreeMap<String, Vec<Claim>>;

/// An instance's relational facts: what relates it to specific other
/// components, and so cannot be a capability (design §2.4.2).
///
/// Ports absent from the description are undeclared: an absent output is an
/// origin output, an absent bootstrap port declares nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComponentDescription {
    /// What the graph does with a reaction input that failed permanently.
    /// Only reactions act on it; other roles keep the default.
    #[serde(default)]
    pub on_permanent_failure: crate::PermanentFailurePolicy,
    /// Whether connected data inputs initialize from their producers' current
    /// state. A factory declares the effective value from this configuration.
    /// Without a declaration, the connection uses the port capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_initial_state: Option<bool>,
    /// State-bearing input connections must share one transaction-consistent
    /// cut. Independent reads are not a substitute, even from the same source.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_shared_input_cut: bool,
    /// The instance already has a component-wide seed. Its data connections
    /// carry the live suffix, not an additional baseline from each producer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_seed: bool,
    /// The producer starts only after its subscribers have started (a paired
    /// provider that hands its source the coordinated starting state), so a
    /// subscriber of it does not wait for it to run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub starts_after_subscribers: bool,
    /// The declared facts of each port; an absent port is undeclared.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<PortId, PortDescription>,
    /// A source's coordination offer to providers on its bootstrap input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordination: Option<BootstrapCoordination>,
    /// How a source identifies its elements, compared with providers that
    /// declare an identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_identity: Option<ElementIdentity>,
    /// The producer re-reads its live stream from its port view's confirmed
    /// position whenever the graph moves that position backward, so a
    /// returning subscriber can catch up when no paired provider answers
    /// catch-up requests.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rereads: bool,
    /// The outputs whose starting state is their input's, read through the
    /// component (a state projection), by output: such an output gives
    /// starting state only when every producer connected to that input
    /// does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub relayed_starting_state: BTreeMap<PortId, PortId>,
    /// The node and relation labels the component reads, sent in every
    /// bootstrap request it makes over its connected inputs so providers
    /// select only those elements; none asks for everything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_labels: Option<crate::BootstrapLabels>,
}

impl Default for ComponentDescription {
    fn default() -> Self {
        Self::undeclared()
    }
}

impl ComponentDescription {
    /// Returns a description that declares no relational fact.
    pub fn undeclared() -> Self {
        Self {
            on_permanent_failure: crate::PermanentFailurePolicy::Stall,
            upstream_initial_state: None,
            requires_shared_input_cut: false,
            local_seed: false,
            starts_after_subscribers: false,
            ports: BTreeMap::new(),
            coordination: None,
            element_identity: None,
            rereads: false,
            relayed_starting_state: BTreeMap::new(),
            bootstrap_labels: None,
        }
    }

    /// Declares the labels the component reads, sent in its bootstrap
    /// requests; none asks for everything.
    pub fn with_bootstrap_labels(mut self, labels: Option<crate::BootstrapLabels>) -> Self {
        self.bootstrap_labels = labels;
        self
    }

    /// Declares whether data inputs start from current state or receive live
    /// changes only.
    pub fn with_upstream_initial_state(mut self, enabled: bool) -> Self {
        self.upstream_initial_state = Some(enabled);
        self
    }

    /// Declares that state-bearing inputs must share one consistent cut.
    pub fn with_shared_input_cut(mut self) -> Self {
        self.requires_shared_input_cut = true;
        self
    }

    /// Declares that the producer starts only after its subscribers have started.
    pub fn with_starts_after_subscribers(mut self) -> Self {
        self.starts_after_subscribers = true;
        self
    }

    /// Declares what the graph does with a reaction input that failed permanently.
    pub fn with_permanent_failure(mut self, policy: crate::PermanentFailurePolicy) -> Self {
        self.on_permanent_failure = policy;
        self
    }

    /// Declares `relation` on every data output port of `descriptor`.
    pub fn with_outputs(
        mut self,
        descriptor: &ComponentDescriptor,
        relation: OutputRelation,
    ) -> Self {
        for port in descriptor.ports() {
            if port.direction() == PortDirection::Output && port.kind() == crate::PortKind::Data {
                self.ports
                    .insert(port.id().clone(), PortDescription::Output(relation));
            }
        }
        self
    }

    /// Declares the source's coordination offer.
    pub fn with_coordination(mut self, coordination: BootstrapCoordination) -> Self {
        self.coordination = Some(coordination);
        self
    }

    /// Declares that the producer re-reads its live stream when its port view
    /// moves backward (see [`Self::rereads`]).
    pub fn with_rereads(mut self) -> Self {
        self.rereads = true;
        self
    }

    /// Declares that `output`'s starting state is `input`'s, read through
    /// the component (see [`Self::relayed_starting_state`]).
    pub fn with_relayed_starting_state(mut self, output: PortId, input: PortId) -> Self {
        self.relayed_starting_state.insert(output, input);
        self
    }

    /// The input whose starting state `output` relays, if it relays one.
    pub fn starting_state_relay(&self, output: &PortId) -> Option<&PortId> {
        self.relayed_starting_state.get(output)
    }

    /// Declares how the source identifies its elements.
    pub fn with_element_identity(mut self, identity: ElementIdentity) -> Self {
        self.element_identity = Some(identity);
        self
    }

    /// Declares the facts of one port.
    pub fn with_port(mut self, port: PortId, description: PortDescription) -> Self {
        self.ports.insert(port, description);
        self
    }

    /// Declares `input` on every bootstrap input and `output` on every
    /// bootstrap output of `descriptor`.
    pub fn with_bootstrap_ports(
        mut self,
        descriptor: &ComponentDescriptor,
        input: BootstrapInputDescription,
        output: BootstrapOutputDescription,
    ) -> Self {
        for port in descriptor.ports() {
            if port.kind() != crate::PortKind::Bootstrap {
                continue;
            }
            let description = match port.direction() {
                PortDirection::Input => PortDescription::BootstrapInput(input),
                PortDirection::Output => PortDescription::BootstrapOutput(output.clone()),
            };
            self.ports.insert(port.id().clone(), description);
        }
        self
    }

    /// Returns the relation of a data output (an origin output when absent).
    pub fn output(&self, port: &PortId) -> OutputRelation {
        match self.ports.get(port) {
            Some(PortDescription::Output(relation)) => *relation,
            _ => OutputRelation::ORIGIN,
        }
    }

    /// Returns the declared facts of a bootstrap output (undeclared when absent).
    pub fn bootstrap_output(&self, port: &PortId) -> BootstrapOutputDescription {
        match self.ports.get(port) {
            Some(PortDescription::BootstrapOutput(output)) => output.clone(),
            _ => BootstrapOutputDescription::UNDECLARED,
        }
    }

    /// Returns the declared facts of a bootstrap input, if declared.
    pub fn bootstrap_input(&self, port: &PortId) -> Option<BootstrapInputDescription> {
        match self.ports.get(port) {
            Some(PortDescription::BootstrapInput(input)) => Some(*input),
            _ => None,
        }
    }

    /// Checks the description against the descriptor it belongs to.
    ///
    /// # Errors
    ///
    /// Returns a [`DescriptionError`] for an unknown port, a description of
    /// the wrong direction or kind, or a paired bootstrap output that does
    /// not serve its source's namespace and complete durably.
    pub fn validate(&self, descriptor: &ComponentDescriptor) -> Result<(), DescriptionError> {
        for (id, port) in &self.ports {
            let declared = descriptor
                .ports()
                .iter()
                .find(|candidate| candidate.id() == id)
                .ok_or_else(|| DescriptionError::UnknownPort { port: id.clone() })?;
            let bootstrap = declared.kind() == crate::PortKind::Bootstrap;
            match (port, declared.direction()) {
                (PortDescription::BootstrapInput(_), PortDirection::Input) if bootstrap => {}
                (PortDescription::BootstrapOutput(output), PortDirection::Output) if bootstrap => {
                    if output.pairing.is_some()
                        && (output.namespace != ElementNamespace::ServedSource
                            || output.completion != BootstrapCompletionKind::Durable)
                    {
                        return Err(DescriptionError::PairedBootstrapOutput { port: id.clone() });
                    }
                }
                (PortDescription::Output(_), PortDirection::Output) if !bootstrap => {}
                _ => return Err(DescriptionError::WrongDirectionOrKind { port: id.clone() }),
            }
        }
        for (output, input) in &self.relayed_starting_state {
            for (port, direction) in [
                (output, PortDirection::Output),
                (input, PortDirection::Input),
            ] {
                let declared = descriptor
                    .ports()
                    .iter()
                    .find(|candidate| candidate.id() == port)
                    .ok_or_else(|| DescriptionError::UnknownPort { port: port.clone() })?;
                if declared.direction() != direction || declared.kind() != crate::PortKind::Data {
                    return Err(DescriptionError::WrongDirectionOrKind { port: port.clone() });
                }
            }
        }
        Ok(())
    }
}

/// What a factory declares about one instance it would build, without
/// building it: the instance's claims, its relational facts and the
/// fingerprints of its configuration.
///
/// `fingerprints` is `None` for a kind that computes none; DrasiLib then
/// uses its fallback (the component's entry in normal form). A plugin's
/// declaration always carries them: the plugin SDK computes them from the
/// kind's schema marks when the plugin does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceDeclaration {
    /// What the instance provides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provides: Vec<Claim>,
    /// What the instance requires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Claim>,
    /// The instance's relational facts.
    pub relations: ComponentDescription,
    /// The fingerprints of the instance's configuration, if the kind
    /// computes them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<Fingerprints>,
}

impl Default for InstanceDeclaration {
    fn default() -> Self {
        Self::undeclared()
    }
}

impl InstanceDeclaration {
    /// A declaration with these relational facts and no claims.
    pub fn new(relations: ComponentDescription) -> Self {
        Self {
            provides: Vec::new(),
            requires: Vec::new(),
            relations,
            fingerprints: None,
        }
    }

    /// A declaration that claims nothing and declares no relational fact.
    pub fn undeclared() -> Self {
        Self::new(ComponentDescription::undeclared())
    }

    /// The instance's claims.
    pub fn claims(&self) -> InstanceClaims {
        InstanceClaims {
            provides: self.provides.clone(),
            requires: self.requires.clone(),
        }
    }

    /// Replaces the instance's claims.
    pub fn with_claims(mut self, claims: InstanceClaims) -> Self {
        self.provides = claims.provides;
        self.requires = claims.requires;
        self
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

    /// Provides `capability` at every data output port of `descriptor`.
    pub fn providing_on_outputs(
        mut self,
        descriptor: &ComponentDescriptor,
        capability: Capability,
    ) -> Self {
        for port in data_ports(descriptor, PortDirection::Output) {
            self.provides.push(Claim::output(capability, port));
        }
        self
    }

    /// Requires `capability` at every data input port of `descriptor`.
    pub fn requiring_on_inputs(
        mut self,
        descriptor: &ComponentDescriptor,
        capability: Capability,
    ) -> Self {
        for port in data_ports(descriptor, PortDirection::Input) {
            self.requires.push(Claim::input(capability, port));
        }
        self
    }

    /// The declaration of an origin whose outputs follow its own state: with
    /// `persistent` state, it provides `persistence` and its outputs a durable
    /// producer identity with `replay`; otherwise its outputs a volatile
    /// identity, new on every construction. Its lists are
    /// [`crate::KindCapabilities::origin_outputs`].
    pub fn origin_outputs(descriptor: &ComponentDescriptor, persistent: bool) -> Self {
        let declaration = Self::undeclared();
        if persistent {
            declaration
                .providing(Claim::component(Capability::Persistence))
                .providing_on_outputs(
                    descriptor,
                    Capability::OutputIdentity(IdentityGrade::Durable),
                )
                .providing_on_outputs(descriptor, Capability::Replay)
        } else {
            declaration.providing_on_outputs(
                descriptor,
                Capability::OutputIdentity(IdentityGrade::Volatile),
            )
        }
    }

    /// Replaces the relational facts.
    pub fn with_relations(mut self, relations: ComponentDescription) -> Self {
        self.relations = relations;
        self
    }

    /// Sets the fingerprints.
    pub fn with_fingerprints(mut self, fingerprints: Fingerprints) -> Self {
        self.fingerprints = Some(fingerprints);
        self
    }

    /// Whether the claims and the relational facts of two declarations are
    /// equal (fingerprints aside), as a constructed instance must equal its
    /// factory's declaration.
    pub fn same_claims_and_relations(&self, other: &Self) -> bool {
        self.claims().with_laws() == other.claims().with_laws() && self.relations == other.relations
    }

    /// Checks the declaration against the descriptor of its instance: the
    /// relational facts ([`ComponentDescription::validate`]), every claim at a
    /// data port of the right direction where its capability can be claimed,
    /// and the consistency of each output's claims: a relay output carries no
    /// producer identity, an output that provides `replay` provides
    /// `outputIdentity(durable)`, and an output with a durable identity
    /// belongs to a component that provides `persistence`.
    ///
    /// # Errors
    ///
    /// Returns the first [`DescriptionError`].
    pub fn validate(&self, descriptor: &ComponentDescriptor) -> Result<(), DescriptionError> {
        self.relations.validate(descriptor)?;
        let claims = self.claims();
        claims
            .validate(&KindSites::of(descriptor))
            .map_err(|defect| DescriptionError::Claim(Box::new(defect)))?;
        let persistent = claims.provides(Capability::Persistence, &Site::Component);
        for port in data_ports(descriptor, PortDirection::Output) {
            let site = Site::Output(port.clone());
            let identity = claims.output_identity(&port);
            if self.relations.output(&port).progress == crate::OutputProgress::Relay
                && identity.is_some()
            {
                return Err(DescriptionError::RelayWithIdentity { port });
            }
            if claims.provides(Capability::Replay, &site)
                && identity != Some(IdentityGrade::Durable)
            {
                return Err(DescriptionError::ReplayWithoutDurableIdentity { port });
            }
            if identity == Some(IdentityGrade::Durable) && !persistent {
                return Err(DescriptionError::DurableIdentityWithoutPersistence { port });
            }
        }
        Ok(())
    }
}

fn data_ports(descriptor: &ComponentDescriptor, direction: PortDirection) -> Vec<PortId> {
    descriptor
        .ports()
        .iter()
        .filter(|port| port.direction() == direction && port.kind() == crate::PortKind::Data)
        .map(|port| port.id().clone())
        .collect()
}

/// Why a declaration is inconsistent with itself or with its descriptor.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DescriptionError {
    /// The description declares a port the descriptor does not have.
    #[error("description declares unknown port '{port}'")]
    UnknownPort {
        /// The port.
        port: PortId,
    },
    /// A port's description has the wrong direction or kind for its port.
    #[error("description of port '{port}' has the wrong direction or kind")]
    WrongDirectionOrKind {
        /// The port.
        port: PortId,
    },
    /// A paired bootstrap output does not serve its source's namespace or does
    /// not complete durably.
    #[error(
        "paired bootstrap output '{port}' must serve its source's namespace and complete durably"
    )]
    PairedBootstrapOutput {
        /// The port.
        port: PortId,
    },
    /// A claim is at a site the instance does not have, or where its
    /// capability cannot be claimed.
    #[error("{0}")]
    Claim(#[source] Box<CapabilityDefect>),
    /// A relay output provides a producer identity.
    #[error("output '{port}' is a relay, which carries no producer identity of its own")]
    RelayWithIdentity {
        /// The port.
        port: PortId,
    },
    /// An output provides `replay` without a durable identity.
    #[error("output '{port}' provides `replay`, which requires `outputIdentity(durable)`")]
    ReplayWithoutDurableIdentity {
        /// The port.
        port: PortId,
    },
    /// An output provides a durable identity without component persistence.
    #[error(
        "output '{port}' provides `outputIdentity(durable)` but the component does not provide \
         `persistence`"
    )]
    DurableIdentityWithoutPersistence {
        /// The port.
        port: PortId,
    },
}

/// Why two declarations cannot be connected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Incompatibility {
    /// The subscriber requires a shared input cut the inputs cannot supply.
    #[error(
        "the subscriber requires a shared input cut; independent input snapshots cannot guarantee it"
    )]
    SharedInputCutUnavailable,
    /// The output cannot supply the initial state the input requests.
    #[error("the connected output cannot supply the requested initial state [M1.d]")]
    InitialStateUnavailable,
    /// The output does not support the requested state transfer.
    #[error(
        "the input requires a state transfer of the connected output [R4]; the output does not \
         support the requested one: request a transfer the output offers, or none"
    )]
    StateTransferUnavailable,
    /// The input requires a capability of the producer's output that it does
    /// not provide.
    #[error(
        "the input requires `{required}` of the producer's output, which provides {provided} [{}]",
        crate::Rule::of_input(*.required)
    )]
    ProducerOutput {
        /// The required capability.
        required: Capability,
        /// What the producer's output provides of the same kind, as text.
        provided: String,
    },
    /// The input requires exactly-once delivery of the connection, but its
    /// pipe can drop entries, or neither the producer's output nor the pipe
    /// provides `replay`.
    #[error(
        "the input requires `exactlyOnceDelivery` of the connection, but its pipe can drop \
         entries, or neither the producer's output nor the pipe provides `replay` [M1.c]"
    )]
    ConnectionReplay,
    /// The input requires a transport term of the connection that its pipe
    /// does not provide.
    #[error(
        "the input requires `{required}` of the connection [R4]; its pipe does not provide it: \
         choose a pipe that provides `{required}`"
    )]
    Connection {
        /// The required transport term.
        required: Capability,
    },
    /// A slot requires a capability of its bound resource that it does not
    /// provide.
    #[error(
        "slot '{slot}' requires `{required}` of its bound resource, which does not provide it \
         [M1.h]"
    )]
    Resource {
        /// The slot.
        slot: String,
        /// The required capability.
        required: Capability,
    },
    /// A paired provider is connected to a source that does not offer its
    /// coordination protocol.
    #[error(
        "bootstrap provider requires source coordination {required}, but the connected \
         input offers {offered:?} [R2]"
    )]
    BootstrapPairing {
        /// The protocol the provider requires.
        required: Box<BootstrapProtocol>,
        /// The protocol the source offers, if any.
        offered: Option<Box<BootstrapProtocol>>,
    },
    #[error(
        "source requires a provider paired through {required}, but the connected provider is \
         unpaired [R2]"
    )]
    /// The source requires a paired provider, but the connected one is
    /// unpaired.
    BootstrapCoordinationRequired {
        /// The protocol the source requires.
        required: Box<BootstrapProtocol>,
    },
    /// A provider serving its source's namespace is not connected to a source's
    /// bootstrap input.
    #[error(
        "bootstrap provider serves its source's element namespace and must be connected to a \
         source's bootstrap input [R2]"
    )]
    BootstrapNamespace,
    /// The bootstrap input does not accept the provider's completion kind.
    #[error(
        "bootstrap input accepts {accepts:?} initialization, but the connected provider \
         completes {completion:?} [R2]"
    )]
    BootstrapCompletion {
        /// What the input accepts.
        accepts: BootstrapAcceptance,
        /// What the provider completes with.
        completion: BootstrapCompletionKind,
    },
    /// The provider's element identities differ from the served source's.
    #[error(
        "bootstrap provider produces element identities {provided:?}, but the served source \
         declares {declared:?} [R2]"
    )]
    BootstrapIdentity {
        /// The provider's element identity.
        provided: Box<ElementIdentity>,
        /// The source's declared element identity, if any.
        declared: Option<Box<ElementIdentity>>,
    },
    /// An instance's claims or relational facts differ from its factory's
    /// declaration.
    #[error("instance description differs from its factory's declaration")]
    InstanceDescription,
    /// A subscriber keeps its progress, but its producer can neither re-read nor
    /// catch it up.
    #[error(
        "the subscriber keeps its progress, but its producer can neither re-read its live \
         stream nor catch it up from history through this subscriber's bootstrap edge"
    )]
    CatchUpUnavailable,
    /// The description is internally inconsistent.
    #[error("invalid component description: {0}")]
    InvalidDescription(#[source] DescriptionError),
}

impl Incompatibility {
    /// The rule the incompatibility breaks, when it is one of the
    /// compatibility rules.
    pub fn rule(&self) -> Option<crate::Rule> {
        use crate::Rule;
        Some(match self {
            Self::ProducerOutput { required, .. } => Rule::of_input(*required),
            Self::ConnectionReplay => Rule::M1C,
            Self::Connection { .. } | Self::StateTransferUnavailable => Rule::R4,
            Self::InitialStateUnavailable => Rule::M1D,
            Self::Resource { .. } => Rule::M1H,
            Self::BootstrapPairing { .. }
            | Self::BootstrapCoordinationRequired { .. }
            | Self::BootstrapNamespace
            | Self::BootstrapCompletion { .. }
            | Self::BootstrapIdentity { .. }
            | Self::SharedInputCutUnavailable => Rule::R2,
            Self::InstanceDescription | Self::CatchUpUnavailable | Self::InvalidDescription(_) => {
                return None
            }
        })
    }
}

/// Checks one edge at binding: what the subscriber's input requires of the
/// producer's output and of the connection between them (the pipe), with the
/// same rule as configuration and creation ([`crate::match_input`]).
///
/// # Errors
///
/// Returns the [`Incompatibility`] that prevents the connection.
pub fn check_edge(
    producer: &InstanceClaims,
    output: &PortId,
    pipe: &PipeCapabilities,
    subscriber: &InstanceClaims,
    input: &PortId,
) -> std::result::Result<(), Incompatibility> {
    let connection = crate::connection_provides(producer, output, pipe);
    crate::match_input(producer, output, &connection, subscriber, input)
}

/// The source whose namespace a provider on one bootstrap edge serves: the
/// subscriber itself when it is a source relay, otherwise the single producer
/// of the subscriber's data inputs (a query-local provider serves the source
/// the query reads). The graph supplies it from the edges it binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedNamespace<'a> {
    /// No single source: the subscriber reads none, or several.
    Unavailable,
    /// The single source is known but not constructed yet; its declarations
    /// are compared when it is.
    Pending,
    /// The single source and its declarations.
    Source(&'a ComponentDescription),
}

/// Checks one bootstrap edge: the provider's bootstrap output against the
/// subscriber's bootstrap input and coordination offer.
///
/// A `Relayed` output must be resolved by the caller first (see
/// [`relayed_completion`]); an unresolved relay is treated as undeclared. An
/// undeclared input (`None`) accepts any completion but is no source relay.
///
/// # Errors
///
/// Returns the [`Incompatibility`] that prevents the connection.
pub fn check_bootstrap_edge(
    output: &BootstrapOutputDescription,
    subscriber: &ComponentDescription,
    input: Option<BootstrapInputDescription>,
    served: ServedNamespace<'_>,
) -> std::result::Result<(), Incompatibility> {
    // An undeclared input states no acceptance requirement and is no source
    // relay, so it satisfies no provider requirement either.
    let input = input.unwrap_or(BootstrapInputDescription::DURABLE);
    let offered = subscriber
        .coordination
        .as_ref()
        .filter(|_| input.source_relay);
    match (&output.pairing, offered) {
        (Some(required), Some(offer)) if &offer.protocol == required => {}
        (Some(required), offer) => {
            return Err(Incompatibility::BootstrapPairing {
                required: Box::new(required.clone()),
                offered: offer.map(|offer| Box::new(offer.protocol.clone())),
            })
        }
        (None, Some(offer)) if offer.required => {
            return Err(Incompatibility::BootstrapCoordinationRequired {
                required: Box::new(offer.protocol.clone()),
            })
        }
        (None, _) => {}
    }
    if output.namespace == ElementNamespace::ServedSource && served == ServedNamespace::Unavailable
    {
        return Err(Incompatibility::BootstrapNamespace);
    }
    if let Some(identity) = &output.identity {
        let declared = match served {
            ServedNamespace::Source(source) => source.element_identity.as_ref(),
            ServedNamespace::Pending => Some(identity),
            ServedNamespace::Unavailable => None,
        };
        if declared != Some(identity) {
            return Err(Incompatibility::BootstrapIdentity {
                provided: Box::new(identity.clone()),
                declared: declared.cloned().map(Box::new),
            });
        }
    }
    let completion = match output.completion {
        BootstrapCompletionKind::Relayed => BootstrapCompletionKind::Undeclared,
        completion => completion,
    };
    if input.accepts.accepts(completion) {
        Ok(())
    } else {
        Err(Incompatibility::BootstrapCompletion {
            accepts: input.accepts,
            completion,
        })
    }
}

/// Returns the completion a relay's subscribers observe, given the completions of the
/// providers connected to the relay's bootstrap inputs: quiescent with none,
/// otherwise the weakest guarantee among them (`Undeclared` dominates, then
/// `Durable`, then `OutputCut`). An unresolved nested relay counts as undeclared.
pub fn relayed_completion(
    upstream: impl IntoIterator<Item = BootstrapCompletionKind>,
) -> BootstrapCompletionKind {
    use BootstrapCompletionKind::*;
    upstream
        .into_iter()
        .fold(Quiescent, |current, next| match (current, next) {
            (Undeclared, _) | (_, Undeclared) | (_, Relayed) | (Relayed, _) => Undeclared,
            (Durable, _) | (_, Durable) => Durable,
            (OutputCut, _) | (_, OutputCut) => OutputCut,
            (Quiescent, Quiescent) => Quiescent,
        })
}

/// Checks one resource bound to a slot against what the component requires
/// of that slot: each required capability must be provided by the resource
/// (by a claim at the resource itself).
///
/// A slot without a required claim accepts any resource.
///
/// # Errors
///
/// Returns [`Incompatibility::Resource`] for the first capability the
/// resource does not provide.
pub fn check_dependency(
    subscriber: &InstanceClaims,
    slot: &str,
    resource: &[Claim],
) -> std::result::Result<(), Incompatibility> {
    let site = Site::Slot(slot.to_owned());
    let provided = InstanceClaims {
        provides: resource.to_vec(),
        requires: Vec::new(),
    };
    for required in subscriber.required_at(&site) {
        if !provided.provides(required, &Site::Component) {
            return Err(Incompatibility::Resource {
                slot: slot.to_owned(),
                required,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
