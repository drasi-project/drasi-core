// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![warn(unreachable_pub)]
#![deny(unused)]

//! Component messages and contracts shared by the runtime and plugins.
//! This crate contains no graph executor, query evaluator, parser or storage backend.

#![warn(missing_docs)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]
mod bootstrap;
pub mod component;
pub mod configuration_change;
#[cfg(feature = "component-contract")]
pub mod contract;
#[doc(hidden)]
pub mod data;
pub mod definition;
#[doc(hidden)]
pub mod delivery;
#[doc(hidden)]
pub mod error;
pub mod graph;
mod internal;
pub mod output;
mod query;
pub mod resources;
pub mod runtime;
mod secret;
pub mod source;
pub mod telemetry;
pub mod wire;

pub use bootstrap::session::*;
pub use bootstrap::snapshot_reader::SnapshotReader;
pub use bootstrap::*;
pub use component::capability::*;
pub use component::compatibility::*;
pub use component::configuration_constraint::{ConfigurationConstraint, ConfigurationPosition};
pub use component::configuration_refusal::{ConfigurationRefusal, RefusesSetting};
pub use component::configuration_value::ConfigurationValue;
pub use component::credential_error::{CredentialError, CredentialErrorKind};
pub use component::description::*;
pub use component::failure_kind::{
    cause_kind, failure_kind, ClassifiedError, ErrorChain, FailureKind,
};
pub use component::fingerprint::*;
pub use component::identity::*;
pub use component::kind::*;
pub use component::owned_state::{OwnedStateEntry, OwnedStateQuery};
pub use component::reference::*;
pub use component::update::*;
pub use data::element_image::{ElementImage, ElementImageError};
pub use data::element_patch::{ElementPatch, ElementPatchError, ElementPatchKind};
pub use data::graph_view::*;
pub use data::table_key::TableKey;
pub use data::*;
pub use delivery::failure::{
    delivery_failure_class, DeliveryFailure, DeliveryFailureClass, PermanentFailurePolicy,
};
pub use delivery::{
    DeliveryBatch, DeliveryBatchIdentity, DeliveryGuarantee, DeliveryHandler, DeliveryId,
    DeliveryItem, DeliveryPosition, DeliveryScope,
};
pub use drasi_core_types::{profiling, schema, sync};
pub use error::{ContractError, OperationFailures, Result};
pub use graph::admission::*;
pub use graph::input_position::*;
pub use graph::port_formats::*;
pub use graph::ports::*;
pub use graph::primary_ports::PortPrimaries;
pub use graph::producer_identity::{
    has_distinct_producer_lineage, incarnation_clock, next_incarnation, GraphProducerIdentity,
    GraphProducerProgress, INCARNATION_BLOCK,
};
pub use graph::scheduling::*;
pub use output::follow::*;
pub use output::identity::ReplayRejection;
pub use output::read::*;
pub use query::configuration::*;
pub use query::identity::*;
pub use query::joins::*;
pub use query::read::*;
pub use query::recovery::*;
pub use query::snapshot::*;
pub use secret::SecretString;
pub use source::failure::{
    is_permanent_source_failure, is_transport_cause, is_transport_failure, is_transport_io_kind,
    source_failure, SourceFailure,
};
pub use source::progress::*;
pub use source::schema::SourceSchemaReader;
pub use source::transaction::*;
pub use wire::binary_codec::*;
pub use wire::codec::*;
pub use wire::component_data::*;
pub use wire::envelope::*;
pub use wire::graph_codec::*;
pub use wire::query_codec::*;

/// Maximum opaque source cursor size, shared by plugin and runtime validation.
pub const MAX_SOURCE_POSITION_BYTES: usize = 65_536;
/// The largest payload of a control-plane notification (an unavailability
/// reason, or a custom kind and its JSON), in bytes; also the longest
/// bootstrap failure reason.
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 16 * 1024;
/// The deepest nesting of a control message's JSON.
pub const MAX_CONTROL_JSON_DEPTH: usize = 64;
