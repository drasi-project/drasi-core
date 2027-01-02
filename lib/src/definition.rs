// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Graph definitions: one YAML document that describes a whole DrasiLib
//! graph.
//!
//! The document types live in `drasi_contracts::definition` and are
//! re-exported here. This module reads and writes them as YAML
//! ([`GraphDefinitionExt`](crate::definition::GraphDefinitionExt)); loading fills `${definition:dir}` and checks
//! the document's structure, reporting every problem with its location in
//! the document. [`compile`](fn@crate::definition::compile) turns a loaded definition into the desired state
//! it describes, resolving its environment and parameter references with the
//! values of this run. [`export`](fn@crate::definition::export) writes a stored
//! desired state back as a definition in normal form, and
//! [`normalize`](fn@crate::definition::normalize) gives a definition's normal
//! form.

mod compatibility;
mod compile;
pub(crate) mod error;
mod export;
mod load;
mod registry;
mod schema;
mod settings;
mod without_plugin;

pub(crate) use error::Location;
pub(crate) use settings::{check_stored_settings, resolved_instance};

/// The fixture component types definition tests compile against.
#[cfg(test)]
pub(crate) use compile::tests as fixtures;

pub use compile::{compile, compile_with_ids, host_prefix, normalize, CompileContext};

pub(crate) use compatibility::{check_build, refusals as compatibility_refusals, Scope};
pub use compatibility::{check_configuration, check_creation, CheckContext, HostFacts};
pub(crate) use compile::{
    compile_merge, default_store, fits_what_is_kept, for_check, is_logged,
    losing_a_store_in_memory, match_with_plugins, BRIDGE_FIELD, BRIDGE_REACTION_KIND,
    BRIDGE_SOURCE_KIND, CONFIGURATION_RESOURCE,
};
pub use drasi_contracts::definition::*;
pub use error::{DefinitionError, DefinitionIssue};
pub use export::{export, ExportOptions, ExportRefused};
pub(crate) use export::{export_component, export_owned, frame, ComponentExport};
pub use load::GraphDefinitionExt;
pub use registry::{ProviderDeclare, ProviderDescriptor, ProviderRegistry, ProviderValidate};
pub use schema::definition_schema;
use without_plugin::has_no_plugin;
pub(crate) use without_plugin::{connect_without_plugins, without_plugin};
