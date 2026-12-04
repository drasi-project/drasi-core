//! Declared capabilities and requirements of a component instance.
//!
//! A [`ComponentDescription`] is what a component (or its factory, for one
//! specification and its bound resources) states about itself, in three
//! parts: component-level facts, per-port facts (including cross-port
//! relations) and per-dependency requirements on bound resources. Resources
//! state their own [`ResourceCapabilities`]; pipe providers state
//! [`PipeCapabilities`]. The graph compares declarations when it binds an
//! edge or a resource and never infers a missing fact: every fact is an
//! explicit value, and `Undeclared` satisfies no requirement.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    ComponentDescriptor, DeliveryGuarantee, PipeCapabilities, PipeCapability, PortDirection, PortId,
};

/// Whether a component's own progress state survives a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProgressPersistence {
    /// Not declared; satisfies no requirement.
    Undeclared,
    /// The component keeps no progress state of its own.
    Stateless,
    /// Progress is lost on reconstruction.
    Volatile,
    /// Progress survives reconstruction and process restart.
    Durable,
}

/// Component-level capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComponentCapabilities {
    /// Whether the component's progress state survives a restart.
    pub progress: ProgressPersistence,
    /// What the graph does with a reaction input that failed permanently. Only
    /// reactions act on it; other roles keep the default.
    #[serde(default)]
    pub on_permanent_failure: crate::PermanentFailurePolicy,
}

/// The producer identity an output stream carries, as an identity-keyed
/// consumer input sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputIdentity {
    /// Not declared; satisfies no identity-keyed input.
    Undeclared,
    /// The output carries no producer identity for its own stream (a relay,
    /// or a source whose outputs carry only source replay progress).
    Untracked,
    /// A producer identity whose incarnation changes on every
    /// reconstruction; sequences do not survive a restart.
    Volatile,
    /// A restart-stable producer identity with persistent progress.
    Durable,
}

/// Whether an output stream can be replayed from a committed position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplayAbility {
    /// Not declared; satisfies no requirement.
    Undeclared,
    /// Nothing before the current position can be produced again.
    None,
    /// The producer replays from a committed position after a restart.
    FromPosition,
}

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

/// Declared facts of one output port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputDescription {
    /// The producer identity the output carries.
    pub identity: OutputIdentity,
    /// Whether the output can be replayed from a committed position.
    pub replay: ReplayAbility,
    /// How the output relates to the component's other ports.
    pub relation: OutputRelation,
}

/// What an input requires of the producer identity it receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputDelivery {
    /// The input does not key its delivery on producer identity.
    Unkeyed,
    /// Exactly-once delivery keyed on a durable producer identity.
    ExactlyOnce,
    /// At-least-once delivery keyed on a volatile or durable identity.
    AtLeastOnce,
}

impl InputDelivery {
    /// Returns the delivery guarantee the input requires, or `None` for an unkeyed
    /// input.
    pub fn guarantee(self) -> Option<DeliveryGuarantee> {
        match self {
            Self::Unkeyed => None,
            Self::ExactlyOnce => Some(DeliveryGuarantee::ExactlyOnce),
            Self::AtLeastOnce => Some(DeliveryGuarantee::AtLeastOnce),
        }
    }
}

impl From<DeliveryGuarantee> for InputDelivery {
    fn from(guarantee: DeliveryGuarantee) -> Self {
        match guarantee {
            DeliveryGuarantee::ExactlyOnce => Self::ExactlyOnce,
            DeliveryGuarantee::AtLeastOnce => Self::AtLeastOnce,
        }
    }
}

/// Declared requirements of one input port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputDescription {
    /// What the input requires of the producer identity it receives.
    pub delivery: InputDelivery,
}

/// The declared facts of one port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortDescription {
    /// A data input.
    Input(InputDescription),
    /// A data output.
    Output(OutputDescription),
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
    /// bind the consumer's source progress.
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
    /// A committed-output snapshot (a query or transformer serving its own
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
    /// The input belongs to a source that relays its consumers' sessions to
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
    /// A query's or durable transformer's bootstrap input.
    pub const DURABLE: Self = Self {
        accepts: BootstrapAcceptance::Durable,
        source_relay: false,
    };
    /// A quiescent transformer's bootstrap input.
    pub const QUIESCENT: Self = Self {
        accepts: BootstrapAcceptance::Quiescent,
        source_relay: false,
    };
    /// A volatile transformer that rebuilds from records and suppresses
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

/// Durability a resource declares about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceDurability {
    /// Not declared; satisfies no requirement.
    Undeclared,
    /// The resource's data is lost on restart.
    Volatile,
    /// The resource's data survives a restart.
    Durable,
}

/// Capabilities a resource declares about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceCapabilities {
    /// The resource's durability.
    pub durability: ResourceDurability,
}

impl ResourceCapabilities {
    /// A resource that declares nothing.
    pub const UNDECLARED: Self = Self {
        durability: ResourceDurability::Undeclared,
    };
    /// A volatile resource.
    pub const VOLATILE: Self = Self {
        durability: ResourceDurability::Volatile,
    };
    /// A durable resource.
    pub const DURABLE: Self = Self {
        durability: ResourceDurability::Durable,
    };
}

/// Durability a component requires of the resources bound to one dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DurabilityRequirement {
    /// Any resource, whatever its durability.
    Any,
    /// Only durable resources.
    Durable,
}

/// Requirements on every resource bound to one named dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DependencyRequirement {
    /// The durability every bound resource must have.
    pub durability: DurabilityRequirement,
}

/// The declared capabilities of the resources bound to each named dependency
/// of one specification, as a factory sees them when it describes an instance.
pub type DependencyCapabilities = BTreeMap<String, Vec<ResourceCapabilities>>;

/// A component instance's declared capabilities and requirements.
///
/// Ports absent from the description are undeclared: an absent output
/// carries [`OutputIdentity::Undeclared`] and [`ReplayAbility::Undeclared`],
/// an absent input is [`InputDelivery::Unkeyed`]. Hosts that key delivery on
/// producer identity must refuse an instance whose identity-keyed input is
/// not declared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComponentDescription {
    /// Component-level capabilities.
    pub component: ComponentCapabilities,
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
    /// The declared facts of each port; an absent port is undeclared.
    pub ports: BTreeMap<PortId, PortDescription>,
    /// The requirements on the resources of each named dependency.
    pub dependencies: BTreeMap<String, DependencyRequirement>,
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
}

impl ComponentDescription {
    /// Returns a description that declares nothing: every fact is undeclared.
    pub fn undeclared() -> Self {
        Self {
            component: ComponentCapabilities {
                progress: ProgressPersistence::Undeclared,
                on_permanent_failure: crate::PermanentFailurePolicy::Stall,
            },
            upstream_initial_state: None,
            requires_shared_input_cut: false,
            local_seed: false,
            ports: BTreeMap::new(),
            dependencies: BTreeMap::new(),
            coordination: None,
            element_identity: None,
            rereads: false,
        }
    }

    /// Returns a description with this progress persistence and every other fact
    /// undeclared.
    pub fn new(progress: ProgressPersistence) -> Self {
        Self {
            component: ComponentCapabilities {
                progress,
                on_permanent_failure: crate::PermanentFailurePolicy::Stall,
            },
            ..Self::undeclared()
        }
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

    /// Declares what the graph does with a reaction input that failed permanently.
    pub fn with_permanent_failure(mut self, policy: crate::PermanentFailurePolicy) -> Self {
        self.component.on_permanent_failure = policy;
        self
    }

    /// Declares `description` on every data output port of `descriptor`.
    pub fn with_outputs(
        mut self,
        descriptor: &ComponentDescriptor,
        description: OutputDescription,
    ) -> Self {
        for port in descriptor.ports() {
            if port.direction() == PortDirection::Output && port.kind() == crate::PortKind::Data {
                self.ports
                    .insert(port.id().clone(), PortDescription::Output(description));
            }
        }
        self
    }

    /// Declares `delivery` on every data input port of `descriptor`.
    pub fn with_inputs(
        mut self,
        descriptor: &ComponentDescriptor,
        delivery: InputDelivery,
    ) -> Self {
        for port in descriptor.ports() {
            if port.direction() == PortDirection::Input && port.kind() == crate::PortKind::Data {
                self.ports.insert(
                    port.id().clone(),
                    PortDescription::Input(InputDescription { delivery }),
                );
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

    /// Declares the requirement on the resources of a named dependency.
    pub fn with_dependency(
        mut self,
        name: impl Into<String>,
        requirement: DependencyRequirement,
    ) -> Self {
        self.dependencies.insert(name.into(), requirement);
        self
    }

    /// Returns the declared facts of a data output (undeclared when absent).
    pub fn output(&self, port: &PortId) -> OutputDescription {
        match self.ports.get(port) {
            Some(PortDescription::Output(output)) => *output,
            _ => OutputDescription::UNDECLARED,
        }
    }

    /// Returns the declared requirements of a data input (unkeyed when absent).
    pub fn input(&self, port: &PortId) -> InputDescription {
        match self.ports.get(port) {
            Some(PortDescription::Input(input)) => *input,
            _ => InputDescription {
                delivery: InputDelivery::Unkeyed,
            },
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

    /// Returns whether any input keys delivery on producer identity.
    pub fn has_keyed_inputs(&self) -> bool {
        self.ports.values().any(|port| {
            matches!(
                port,
                PortDescription::Input(InputDescription {
                    delivery: InputDelivery::ExactlyOnce | InputDelivery::AtLeastOnce
                })
            )
        })
    }

    /// Checks the description against the descriptor it belongs to.
    ///
    /// # Errors
    ///
    /// Returns a [`DescriptionError`] for an unknown port, a description of
    /// the wrong direction or kind, an inconsistent output, or a paired
    /// bootstrap output that does not serve its source's namespace and
    /// complete durably.
    pub fn validate(&self, descriptor: &ComponentDescriptor) -> Result<(), DescriptionError> {
        for (id, port) in &self.ports {
            let declared = descriptor
                .ports()
                .iter()
                .find(|candidate| candidate.id() == id)
                .ok_or_else(|| DescriptionError::UnknownPort { port: id.clone() })?;
            let bootstrap = declared.kind() == crate::PortKind::Bootstrap;
            match (port, declared.direction()) {
                (PortDescription::Input(_), PortDirection::Input) if !bootstrap => {}
                (PortDescription::BootstrapInput(_), PortDirection::Input) if bootstrap => {}
                (PortDescription::BootstrapOutput(output), PortDirection::Output) if bootstrap => {
                    if output.pairing.is_some()
                        && (output.namespace != ElementNamespace::ServedSource
                            || output.completion != BootstrapCompletionKind::Durable)
                    {
                        return Err(DescriptionError::PairedBootstrapOutput { port: id.clone() });
                    }
                }
                (PortDescription::Output(output), PortDirection::Output) if !bootstrap => {
                    output
                        .validate()
                        .map_err(|source| DescriptionError::Output {
                            port: id.clone(),
                            source,
                        })?;
                    if output.identity == OutputIdentity::Durable
                        && self.component.progress != ProgressPersistence::Durable
                    {
                        return Err(DescriptionError::DurableIdentityWithoutDurableProgress {
                            port: id.clone(),
                            progress: self.component.progress,
                        });
                    }
                }
                _ => return Err(DescriptionError::WrongDirectionOrKind { port: id.clone() }),
            }
        }
        Ok(())
    }
}

/// Why a [`ComponentDescription`] is inconsistent with itself or with its
/// descriptor.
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
    /// An output's description is inconsistent.
    #[error("output '{port}': {source}")]
    Output {
        /// The port.
        port: PortId,
        /// Why.
        #[source]
        source: OutputDescriptionError,
    },
    /// An output declares a durable identity without durable progress.
    #[error(
        "output '{port}' declares a durable identity but the component's progress is {progress:?}"
    )]
    DurableIdentityWithoutDurableProgress {
        /// The port.
        port: PortId,
        /// The component's progress persistence.
        progress: ProgressPersistence,
    },
}

/// Why an [`OutputDescription`] is inconsistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OutputDescriptionError {
    /// A relay output declares a producer identity.
    #[error("a relay output carries no producer identity of its own")]
    RelayWithIdentity,
    /// Replay from a position without a durable identity.
    #[error("replay from a position requires a durable identity")]
    ReplayWithoutDurableIdentity,
}

impl OutputDescription {
    /// An output that declares nothing.
    pub const UNDECLARED: Self = Self {
        identity: OutputIdentity::Undeclared,
        replay: ReplayAbility::Undeclared,
        relation: OutputRelation::ORIGIN,
    };
    /// An origin output with a restart-stable identity that replays from a
    /// committed position.
    pub const DURABLE: Self = Self {
        identity: OutputIdentity::Durable,
        replay: ReplayAbility::FromPosition,
        relation: OutputRelation::ORIGIN,
    };
    /// An origin output whose identity changes on every reconstruction.
    pub const VOLATILE: Self = Self {
        identity: OutputIdentity::Volatile,
        replay: ReplayAbility::None,
        relation: OutputRelation::ORIGIN,
    };
    /// An origin output that carries no producer identity (for example a
    /// source whose outputs carry only source replay progress).
    pub const UNTRACKED: Self = Self {
        identity: OutputIdentity::Untracked,
        replay: ReplayAbility::None,
        relation: OutputRelation::ORIGIN,
    };
    /// A relay output: carries its input's progress boundary and no identity
    /// of its own.
    pub const RELAY: Self = Self {
        identity: OutputIdentity::Untracked,
        replay: ReplayAbility::None,
        relation: OutputRelation {
            progress: crate::OutputProgress::Relay,
            atomic_with_outputs: false,
        },
    };

    /// Returns the origin output matching a resource durability.
    pub fn following(durability: ResourceDurability) -> Self {
        match durability {
            ResourceDurability::Durable => Self::DURABLE,
            ResourceDurability::Volatile => Self::VOLATILE,
            ResourceDurability::Undeclared => Self::UNDECLARED,
        }
    }

    fn validate(&self) -> Result<(), OutputDescriptionError> {
        if self.relation.progress == crate::OutputProgress::Relay
            && self.identity != OutputIdentity::Untracked
        {
            return Err(OutputDescriptionError::RelayWithIdentity);
        }
        if self.replay == ReplayAbility::FromPosition && self.identity != OutputIdentity::Durable {
            return Err(OutputDescriptionError::ReplayWithoutDurableIdentity);
        }
        Ok(())
    }
}

impl OutputRelation {
    /// An origin output: it owns its progress boundary and is not published
    /// atomically with other outputs.
    pub const ORIGIN: Self = Self {
        progress: crate::OutputProgress::Origin,
        atomic_with_outputs: false,
    };
}

/// Why two declarations cannot be connected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Incompatibility {
    /// The consumer requires a shared input cut the inputs cannot supply.
    #[error(
        "the consumer requires a shared input cut; independent input snapshots cannot guarantee it"
    )]
    SharedInputCutUnavailable,
    /// The output cannot supply the initial state the input requests.
    #[error("the connected output cannot supply the requested initial state")]
    InitialStateUnavailable,
    /// The output does not support the requested state transfer.
    #[error("the connected output does not support the requested state transfer")]
    StateTransferUnavailable,
    /// The input keys delivery on a producer identity the output does not carry.
    #[error(
        "input requires {required:?} delivery keyed on producer identity, but the producer's \
         output identity is {identity:?}"
    )]
    ProducerIdentity {
        /// The input's required guarantee.
        required: DeliveryGuarantee,
        /// The output's declared identity.
        identity: OutputIdentity,
    },
    #[error(
        "input requires exactly-once delivery, but neither the producer (replay {replay:?}) \
         nor the pipe can replay"
    )]
    /// The input requires exactly-once delivery, but neither the producer nor
    /// the pipe can replay.
    Replay {
        /// The producer's replay ability.
        replay: ReplayAbility,
    },
    /// A bound resource is less durable than its dependency requires.
    #[error(
        "dependency '{dependency}' requires {required:?} resources, but a bound resource \
         declares {declared:?}"
    )]
    ResourceDurability {
        /// The dependency's name.
        dependency: String,
        /// The dependency's requirement.
        required: DurabilityRequirement,
        /// The resource's declared durability.
        declared: ResourceDurability,
    },
    /// A paired provider is connected to a source that does not offer its
    /// coordination protocol.
    #[error(
        "bootstrap provider requires source coordination {required}, but the connected \
         input offers {offered:?}"
    )]
    BootstrapPairing {
        /// The protocol the provider requires.
        required: Box<BootstrapProtocol>,
        /// The protocol the source offers, if any.
        offered: Option<Box<BootstrapProtocol>>,
    },
    #[error(
        "source requires a provider paired through {required}, but the connected provider is \
         unpaired"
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
         source's bootstrap input"
    )]
    BootstrapNamespace,
    /// The bootstrap input does not accept the provider's completion kind.
    #[error(
        "bootstrap input accepts {accepts:?} initialization, but the connected provider \
         completes {completion:?}"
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
         declares {declared:?}"
    )]
    BootstrapIdentity {
        /// The provider's element identity.
        provided: Box<ElementIdentity>,
        /// The source's declared element identity, if any.
        declared: Option<Box<ElementIdentity>>,
    },
    /// An instance's description differs from its factory's declaration.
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

/// Checks one edge: producer output × pipe × consumer input.
///
/// # Errors
///
/// Returns the [`Incompatibility`] that prevents the connection.
pub fn check_edge(
    output: OutputDescription,
    pipe: &PipeCapabilities,
    input: InputDescription,
) -> std::result::Result<(), Incompatibility> {
    let Some(required) = input.delivery.guarantee() else {
        return Ok(());
    };
    match (output.identity, required) {
        (OutputIdentity::Durable, _)
        | (OutputIdentity::Volatile, DeliveryGuarantee::AtLeastOnce) => {}
        (identity, required) => {
            return Err(Incompatibility::ProducerIdentity { required, identity })
        }
    }
    if required == DeliveryGuarantee::ExactlyOnce
        && output.replay != ReplayAbility::FromPosition
        && !pipe.supported().contains(&PipeCapability::Replay)
    {
        return Err(Incompatibility::Replay {
            replay: output.replay,
        });
    }
    Ok(())
}

/// The source whose namespace a provider on one bootstrap edge serves: the
/// consumer itself when it is a source relay, otherwise the single producer
/// of the consumer's data inputs (a query-local provider serves the source
/// the query reads). The graph supplies it from the edges it binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServedNamespace<'a> {
    /// No single source: the consumer reads none, or several.
    Unavailable,
    /// The single source is known but not constructed yet; its declarations
    /// are compared when it is.
    Pending,
    /// The single source and its declarations.
    Source(&'a ComponentDescription),
}

/// Checks one bootstrap edge: the provider's bootstrap output against the
/// consumer's bootstrap input and coordination offer.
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
    consumer: &ComponentDescription,
    input: Option<BootstrapInputDescription>,
    served: ServedNamespace<'_>,
) -> std::result::Result<(), Incompatibility> {
    // An undeclared input states no acceptance requirement and is no source
    // relay, so it satisfies no provider requirement either.
    let input = input.unwrap_or(BootstrapInputDescription::DURABLE);
    let offered = consumer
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

/// Returns the completion a relay's consumers observe, given the completions of the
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

/// Checks one resource bound to a named dependency against the requirement
/// the component declares for it.
///
/// Dependencies without a declared requirement accept any resource.
///
/// # Errors
///
/// Returns [`Incompatibility::ResourceDurability`] for a resource that is
/// not durable enough.
pub fn check_dependency(
    description: &ComponentDescription,
    dependency: &str,
    resource: ResourceCapabilities,
) -> std::result::Result<(), Incompatibility> {
    let Some(requirement) = description.dependencies.get(dependency) else {
        return Ok(());
    };
    match (requirement.durability, resource.durability) {
        (DurabilityRequirement::Any, _)
        | (DurabilityRequirement::Durable, ResourceDurability::Durable) => Ok(()),
        (required, declared) => Err(Incompatibility::ResourceDurability {
            dependency: dependency.to_owned(),
            required,
            declared,
        }),
    }
}

#[cfg(test)]
mod tests;
