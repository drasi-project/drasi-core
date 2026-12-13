// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{num::NonZeroUsize, path::Component, sync::Arc, time::Duration};

use drasi_contracts::runtime::reconnect::BackoffPolicy;
use drasi_contracts::{
    BinaryEnvelopeCodec, ComponentDescriptor, ComponentId, ComponentRole, GraphChangeCodec,
    PipeCapability, PipeRequirements, PortDescriptor, PortDirection, PortId, ReactionCompletion,
    Schema, SchemaDescriptor, StreamId,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{BridgeError, ErrorCode, Result, TlsResourceRecipe, TlsRole};

/// All bridge data is the standard graph schema. The delivery mode says whether
/// every frame must additionally carry a current complete-source-transaction
/// marker; the schema alone never selects atomic handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PortableDelivery {
    Events,
    CompleteTransactions,
}

impl PortableDelivery {
    pub fn schema(self) -> Arc<Schema> {
        GraphChangeCodec::schema()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    Volatile,
    Durable,
}

/// Version one deliberately uses an identity mapping. The list is an explicit
/// authority declaration over graph element namespaces
/// (`ElementReference::namespace`), not an instruction to modify a business ID.
///
/// Source, query and continuous model outputs are the same graph data, so one list
/// covers physical source namespaces and derived output dataset namespaces
/// (`drasi.output/<hash>`). An entry ending in `/` is a prefix that needs at
/// least one more character; any other entry is one exact namespace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Namespace {
    pub version: u32,
    pub source_prefixes: Vec<String>,
}

impl Namespace {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.version != 1 || self.source_prefixes.len() > 16 {
            return Err(BridgeError::invalid(
                "unsupported namespace version or entry count",
            ));
        }
        for entry in &self.source_prefixes {
            identifier(entry)?;
        }
        Ok(())
    }

    pub(crate) fn validate_namespace(&self, id: &str) -> Result<()> {
        identifier(id)?;
        if !self.source_prefixes.iter().any(|entry| {
            if entry.ends_with('/') {
                id.starts_with(entry.as_str()) && id.len() > entry.len()
            } else {
                id == entry
            }
        }) {
            return Err(BridgeError::invalid(
                "element namespace is outside the declared namespace",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Transport {
    Unix {
        data_path: String,
        control_path: String,
    },
    NamedPipe {
        data_pipe: String,
        control_pipe: String,
    },
    /// Mutual TLS plus a configured peer certificate pin; no plaintext variant.
    Tls {
        data_address: String,
        control_address: String,
        server_name: String,
    },
}

impl Transport {
    pub fn is_tls(&self) -> bool {
        matches!(self, Self::Tls { .. })
    }

    fn validate(&self) -> Result<()> {
        let (data, control) = match self {
            Self::Unix {
                data_path,
                control_path,
            } => {
                if !cfg!(unix) {
                    return Err(BridgeError::invalid("Unix-domain sockets are unavailable"));
                }
                // sockaddr_un is 104 bytes on macOS. Do not truncate addresses.
                if data_path.len() > 100 || control_path.len() > 100 {
                    return Err(BridgeError::invalid("Unix socket paths exceed 100 bytes"));
                }
                (data_path, control_path)
            }
            Self::NamedPipe {
                data_pipe,
                control_pipe,
            } => {
                if !cfg!(windows) {
                    return Err(BridgeError::invalid("Windows named pipes are unavailable"));
                }
                if !data_pipe.starts_with(r"\\.\pipe\") || !control_pipe.starts_with(r"\\.\pipe\") {
                    return Err(BridgeError::invalid(
                        "only local Windows named pipes are supported",
                    ));
                }
                (data_pipe, control_pipe)
            }
            Self::Tls {
                data_address,
                control_address,
                server_name,
            } => {
                identifier(server_name)?;
                for address in [data_address, control_address] {
                    let address = address.parse::<std::net::SocketAddr>().map_err(|_| {
                        BridgeError::invalid("TLS addresses must be IP:port socket addresses")
                    })?;
                    if address.port() == 0 {
                        return Err(BridgeError::invalid("TLS requires explicit nonzero ports"));
                    }
                }
                (data_address, control_address)
            }
        };
        for address in [data, control] {
            if address.is_empty() || address.len() > 256 || address.contains('\0') {
                return Err(BridgeError::invalid("invalid transport address"));
            }
        }
        if data == control {
            return Err(BridgeError::invalid(
                "data and control addresses must be distinct",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub max_envelope_bytes: usize,
    pub max_operations: usize,
    pub max_values: usize,
    pub max_depth: usize,
    pub max_lineage: usize,
    pub max_annotations: usize,
    pub queue_capacity: usize,
    pub timeout_ms: u64,
    /// Ceiling of the sender's first retry delay; it doubles per retry, with
    /// equal jitter, up to [`MAX_RETRY_DELAY`].
    pub retry_delay_ms: u64,
    /// Total time from the sender's first attempt after which no retry starts.
    pub retry_budget_ms: u64,
}

/// Largest delay ceiling between the sender's attempts.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Upper bound on `retryBudgetMs`.
pub const MAX_RETRY_BUDGET_MS: u64 = 3_600_000;

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_envelope_bytes: 1024 * 1024,
            max_operations: 1024,
            max_values: 65_536,
            max_depth: 32,
            max_lineage: 32,
            max_annotations: 64,
            queue_capacity: 16,
            timeout_ms: 5_000,
            retry_delay_ms: 50,
            retry_budget_ms: 120_000,
        }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<()> {
        if !(1024..=4 * 1024 * 1024).contains(&self.max_envelope_bytes)
            || !(1..=4096).contains(&self.max_operations)
            || !(1..=131_072).contains(&self.max_values)
            || !(1..=32).contains(&self.max_depth)
            || !(1..=64).contains(&self.max_lineage)
            || !(1..=128).contains(&self.max_annotations)
            || !(1..=128).contains(&self.queue_capacity)
            || self.queue_capacity * self.max_envelope_bytes > 64 * 1024 * 1024
            || !(1..=60_000).contains(&self.timeout_ms)
            || self.retry_delay_ms > 5_000
            || !(1..=MAX_RETRY_BUDGET_MS).contains(&self.retry_budget_ms)
        {
            return Err(BridgeError::invalid(
                "bridge limits exceed supported bounds",
            ));
        }
        Ok(())
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }

    /// The sender's retry pacing: the shared backoff
    /// (`drasi_contracts::runtime::reconnect`) from `retryDelayMs`, retrying until the
    /// next wait would pass `retryBudgetMs`.
    pub fn retry_policy(&self) -> BackoffPolicy {
        BackoffPolicy {
            initial: Duration::from_millis(self.retry_delay_ms),
            max: MAX_RETRY_DELAY,
            budget: Duration::from_millis(self.retry_budget_ms),
            max_attempts: None,
        }
    }

    pub(crate) fn envelope_limit(&self) -> Result<NonZeroUsize> {
        NonZeroUsize::new(self.max_envelope_bytes)
            .ok_or_else(|| BridgeError::invalid("bridge envelope limit must be positive"))
    }
}

fn is_stall(policy: &drasi_contracts::PermanentFailurePolicy) -> bool {
    *policy == drasi_contracts::PermanentFailurePolicy::Stall
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BridgeConfig {
    pub link_id: String,
    pub sender_instance: String,
    pub receiver_instance: String,
    pub sender_endpoint: ComponentId,
    pub receiver_endpoint: ComponentId,
    /// This component's local output/input binding.
    pub stream: StreamId,
    pub peer_stream: StreamId,
    pub delivery: PortableDelivery,
    pub profile: Profile,
    pub namespace: Namespace,
    pub transport: Transport,
    #[serde(default)]
    pub limits: Limits,
    /// What the graph does with an input the sender can never deliver; the
    /// same `onPermanentFailure` setting every reaction has. Only senders publish
    /// it in their configuration schema.
    #[serde(default, skip_serializing_if = "is_stall")]
    pub on_permanent_failure: drasi_contracts::PermanentFailurePolicy,
    /// This endpoint's mutual-TLS identity; required exactly for the `tls`
    /// transport. A local setting, not part of the link contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls: Option<TlsResourceRecipe>,
    /// Directory of a durable sender's mapping file; required exactly for a
    /// durable reaction. A local setting, not part of the link contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping_directory: Option<String>,
}

impl BridgeConfig {
    /// The configuration one endpoint is given: every setting except the one
    /// it learns from the graph, the reaction's `stream` (its input's) and
    /// the source's `profile` (durable exactly with an admission journal).
    pub fn settings(&self, role: ComponentRole) -> serde_json::Value {
        let mut value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(settings) = value.as_object_mut() {
            settings.remove(if role == ComponentRole::Source {
                "profile"
            } else {
                "stream"
            });
        }
        value
    }

    /// Checks every setting; a refusal names the setting it refuses.
    pub fn validate(&self) -> Result<()> {
        for (field, id) in [
            ("linkId", &self.link_id),
            ("senderInstance", &self.sender_instance),
            ("receiverInstance", &self.receiver_instance),
        ] {
            identifier(id).map_err(refused(field))?;
        }
        self.namespace.validate().map_err(refused("namespace"))?;
        if self.namespace.source_prefixes.is_empty() {
            return Err(refusal(
                "namespace.sourcePrefixes",
                "the selected schema has no namespace authority",
            ));
        }
        self.transport.validate().map_err(refused("transport"))?;
        self.limits.validate().map_err(refused("limits"))?;
        if let Some(tls) = &self.tls {
            tls.validate()
                .map_err(|error| refusal("tls", format!("{error:#}")))?;
        }
        if self.transport.is_tls() != self.tls.is_some() {
            return Err(refusal(
                "tls",
                "the TLS transport requires exactly its TLS identity",
            ));
        }
        if let Some(directory) = &self.mapping_directory {
            local_path(directory).map_err(refused("mappingDirectory"))?;
        }
        Ok(())
    }

    /// Validates the configuration for one endpoint role: the TLS identity
    /// role must match it, and only a durable sender has a mapping directory.
    pub fn validate_role(&self, role: ComponentRole) -> Result<()> {
        self.validate()?;
        let source = match role {
            ComponentRole::Source => true,
            ComponentRole::Reaction => false,
            _ => {
                return Err(BridgeError::invalid(
                    "a bridge endpoint must be a source or a reaction",
                ))
            }
        };
        if let Some(tls) = &self.tls {
            if tls.role
                != if source {
                    TlsRole::Server
                } else {
                    TlsRole::Client
                }
            {
                return Err(refusal(
                    "tls",
                    "bridge TLS client/server role does not match its endpoint",
                ));
            }
        }
        if source && self.mapping_directory.is_some() {
            return Err(refusal(
                "mappingDirectory",
                "a bridge source has no sender mapping directory",
            ));
        }
        if !source && (self.profile == Profile::Durable) != self.mapping_directory.is_some() {
            return Err(refusal(
                "mappingDirectory",
                "a durable sender requires its mapping directory; a volatile sender forbids it",
            ));
        }
        Ok(())
    }

    /// Both profiles complete an input only once the receiver has admitted
    /// it: into its bounded queue (volatile) or its admission journal
    /// (durable). A volatile receiver can still lose admitted work.
    pub fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    pub fn descriptor(&self, role: ComponentRole) -> anyhow::Result<ComponentDescriptor> {
        self.validate()?;
        let source = match role {
            ComponentRole::Source => true,
            ComponentRole::Reaction => false,
            _ => anyhow::bail!("a bridge endpoint must be a source or a reaction"),
        };
        Ok(ComponentDescriptor::try_new(
            if source {
                self.receiver_endpoint.clone()
            } else {
                self.sender_endpoint.clone()
            },
            vec![PortDescriptor::new(
                PortId::try_new(if source { "out" } else { "in" })?,
                if source {
                    PortDirection::Output
                } else {
                    PortDirection::Input
                },
                self.delivery.schema().descriptor().clone(),
                port_requirements(),
            )],
        )?)
    }

    pub fn contract(&self, source: bool) -> LinkContract {
        LinkContract {
            version: u32::from(crate::protocol::PROTOCOL_VERSION),
            envelope_version: BinaryEnvelopeCodec::VERSION,
            link_id: self.link_id.clone(),
            sender_instance: self.sender_instance.clone(),
            receiver_instance: self.receiver_instance.clone(),
            sender_endpoint: self.sender_endpoint.clone(),
            receiver_endpoint: self.receiver_endpoint.clone(),
            sender_stream: if source {
                &self.peer_stream
            } else {
                &self.stream
            }
            .clone(),
            receiver_stream: if source {
                &self.stream
            } else {
                &self.peer_stream
            }
            .clone(),
            delivery: self.delivery,
            schema_descriptor: self.delivery.schema().descriptor().clone(),
            profile: self.profile,
            namespace: self.namespace.clone(),
            limits: self.limits.clone(),
        }
    }
}

/// The pipe requirements of either endpoint's port. Plugin factory ports are
/// fixed, so they do not vary by profile: a durable link is enforced by its
/// admission journal (receiver) and exactly-once input (sender).
pub fn port_requirements() -> PipeRequirements {
    PipeRequirements::new(vec![
        PipeCapability::FifoPerStream,
        PipeCapability::Backpressure,
    ])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkContract {
    pub version: u32,
    pub envelope_version: u32,
    pub link_id: String,
    pub sender_instance: String,
    pub receiver_instance: String,
    pub sender_endpoint: ComponentId,
    pub receiver_endpoint: ComponentId,
    pub sender_stream: StreamId,
    pub receiver_stream: StreamId,
    pub delivery: PortableDelivery,
    pub schema_descriptor: SchemaDescriptor,
    pub profile: Profile,
    pub namespace: Namespace,
    pub limits: Limits,
}

impl LinkContract {
    pub fn fingerprint(&self) -> Result<[u8; 32]> {
        let bytes = serde_json::to_vec(self).map_err(BridgeError::invalid_cause)?;
        Ok(Sha256::digest(bytes).into())
    }

    pub(crate) fn check(&self, other: &Self) -> Result<()> {
        if self != other {
            return Err(BridgeError::new(
                ErrorCode::Incompatible,
                "bridge protocol, identities, schema, namespace or delivery contract differs",
            ));
        }
        Ok(())
    }
}

/// An invalid setting at `field`, which a factory's declaration reports as
/// a refusal of that setting.
fn refusal(field: &str, message: impl std::fmt::Display) -> BridgeError {
    BridgeError::caused(
        ErrorCode::Invalid,
        drasi_contracts::ConfigurationRefusal::at(field, message.to_string()),
    )
}

/// The refusal of the setting at `field` that `error` describes.
fn refused(field: &str) -> impl FnOnce(BridgeError) -> BridgeError + '_ {
    move |error| refusal(field, error.wire_message())
}

/// A bounded local path without parent traversal. Relative paths resolve
/// against the process working directory.
pub(crate) fn local_path(value: &str) -> Result<()> {
    let path = std::path::Path::new(value);
    if value.is_empty()
        || value.len() > 4096
        || value.chars().any(char::is_control)
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(BridgeError::invalid(
            "local paths must be bounded and cannot contain parent traversal",
        ));
    }
    Ok(())
}

pub fn identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(char::is_control)
        || value.trim() != value
    {
        return Err(BridgeError::invalid(
            "identifiers require 1..=256 non-control UTF-8 bytes",
        ));
    }
    Ok(())
}

/// The declaration of a bridge receiver (a source): a durable profile
/// publishes through its Host admission channel, of which it requires
/// `persistence`, under a restart-stable producer identity, and carries no
/// starting state; a volatile profile publishes under a new volatile
/// identity on every construction and serves the producer's current
/// contents the link carries as its subscribers' starting state.
pub fn receiver_declaration(
    descriptor: &drasi_contracts::ComponentDescriptor,
    profile: Profile,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, InstanceDeclaration};
    match profile {
        Profile::Durable => InstanceDeclaration::origin_outputs(descriptor, true)
            .requiring(Claim::slot(Capability::Persistence, "admission")),
        Profile::Volatile => InstanceDeclaration::origin_outputs(descriptor, false)
            .providing_on_outputs(descriptor, Capability::StartingState),
    }
}

/// The lists of a bridge receiver ([`receiver_declaration`]).
pub fn receiver_kind_capabilities() -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim};
    drasi_contracts::KindCapabilities::origin_outputs()
        .with_may_provide(Claim::any_output(Capability::StartingState))
        .with_may_require(Claim::slot(Capability::Persistence, "admission"))
}

/// The declaration of a bridge sender (a reaction). A durable sender keys its
/// persisted sender mapping on the producer's restart-stable identity and
/// sequence, so it requires exactly-once delivery of its input from a
/// durable producer; a volatile or unidentified producer is refused when
/// the edge is bound. The mapping is the sender's own synced file, so it
/// provides `persistence`; the file is named after the sender's instance,
/// graph and component ID, so it requires `stableComponentIds`. It carries
/// no starting state, so its input asks for none. A volatile sender keeps
/// nothing and does not key on producer identity.
pub fn sender_declaration(
    descriptor: &drasi_contracts::ComponentDescriptor,
    config: &BridgeConfig,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, ComponentDescription, InstanceDeclaration};
    let relations =
        ComponentDescription::undeclared().with_permanent_failure(config.on_permanent_failure);
    match config.profile {
        Profile::Durable => InstanceDeclaration::new(relations.with_upstream_initial_state(false))
            .providing(Claim::component(Capability::Persistence))
            .requiring_on_inputs(descriptor, Capability::ExactlyOnceDelivery)
            .requiring(Claim::component(Capability::StableComponentIds)),
        Profile::Volatile => InstanceDeclaration::new(relations),
    }
}

/// The lists of a bridge sender ([`sender_declaration`]).
pub fn sender_kind_capabilities() -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim};
    drasi_contracts::KindCapabilities::new()
        .with_may_provide(Claim::component(Capability::Persistence))
        .with_may_require(Claim::any_input(Capability::ExactlyOnceDelivery))
        .with_may_require(Claim::component(Capability::StableComponentIds))
}
