// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![deny(unused)]

//! Component messages and contracts shared by the runtime and plugins.
//! This crate contains no graph executor, query evaluator, parser or storage backend.

// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks
    )
)]
mod admission_messages;
#[doc(hidden)]
pub mod binary_codec;
mod bootstrap;
mod bootstrap_session;
#[doc(hidden)]
pub mod codec;
mod component_data;
mod component_reference;
pub mod component_state;
mod component_update;
mod configuration_constraint;
#[doc(hidden)]
pub mod delivery;
mod delivery_failure;
mod description;
mod element_image;
mod element_patch;
#[doc(hidden)]
pub mod output_identity;
pub use admission_messages::*;
#[doc(hidden)]
pub mod data;
#[doc(hidden)]
pub mod envelope;
#[doc(hidden)]
pub mod error;
pub mod exchange;
mod failure_kind;
#[doc(hidden)]
pub mod graph_codec;
mod graph_view;
mod identity;
mod input_position;
mod internal;
pub mod lifecycle;
mod output_follow;
mod output_read;
pub mod pause;
mod port_formats;
#[doc(hidden)]
pub mod ports;
mod primary_ports;
mod producer_identity;
mod progress;
#[doc(hidden)]
pub mod query_codec;
mod query_configuration;
mod query_identity;
mod query_joins;
mod query_read;
mod query_recovery;
pub mod reconnect;
mod scheduling;
mod secret;
mod snapshot;
mod snapshot_consumer;
pub mod source_failure;
mod source_schema;
#[doc(hidden)]
pub mod source_transaction;
mod table_key;
pub mod telemetry;
pub mod workers;

pub use binary_codec::*;
pub use codec::*;
pub use component_data::*;
pub use component_reference::*;
pub use component_update::*;
pub use configuration_constraint::{ConfigurationConstraint, ConfigurationPosition};
pub use data::*;
pub use delivery_failure::{
    delivery_failure_class, DeliveryFailure, DeliveryFailureClass, PermanentFailurePolicy,
};
pub use description::*;
pub use drasi_core_types::{profiling, schema, sync};
pub use element_image::{ElementImage, ElementImageError};
pub use element_patch::{ElementPatch, ElementPatchError, ElementPatchKind};
pub use envelope::*;
pub use error::{ContractError, OperationFailures, Result};
pub use failure_kind::{cause_kind, failure_kind, ClassifiedError, FailureKind};
pub use graph_codec::*;
pub use graph_view::*;
pub use identity::*;
pub use input_position::*;
pub use output_follow::*;
pub use output_read::*;
pub use port_formats::*;
pub use ports::*;
pub use primary_ports::PortPrimaries;
pub use progress::*;
pub use query_codec::*;
pub use secret::SecretString;
pub use snapshot::*;
pub use snapshot_consumer::SnapshotConsumer;
pub use source_failure::{
    is_permanent_source_failure, is_transport_cause, is_transport_failure, is_transport_io_kind,
    source_failure, SourceFailure,
};
pub use source_schema::SourceSchemaReader;
pub use source_transaction::*;
pub use table_key::TableKey;

/// Maximum opaque source cursor size, shared by plugin and runtime validation.
pub const MAX_SOURCE_POSITION_BYTES: usize = 65_536;
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 16 * 1024;
pub const MAX_CONTROL_JSON_DEPTH: usize = 64;

pub use producer_identity::{
    has_distinct_producer_lineage, GraphProducerIdentity, GraphProducerProgress,
};
pub use query_configuration::*;
pub use query_identity::*;
pub use query_joins::*;
pub use query_read::*;
pub use query_recovery::*;
pub use scheduling::*;

pub use bootstrap::*;
pub use bootstrap_session::*;
pub use delivery::{
    DeliveryBatch, DeliveryBatchIdentity, DeliveryGuarantee, DeliveryHandler, DeliveryId,
    DeliveryItem, DeliveryPosition, DeliveryScope,
};
pub use output_identity::ReplayRejection;
