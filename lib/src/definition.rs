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

mod compile;
mod error;
mod export;
mod fingerprint;
mod load;
mod registry;
mod schema;
mod settings;

pub(crate) use error::Location;
pub(crate) use settings::{check_stored_settings, resolved_instance};

/// The fixture factories definition tests compile against.
#[cfg(test)]
pub(crate) use compile::tests as fixtures;

pub use compile::{compile, compile_with_ids, host_prefix, normalize, CompileContext};

/// Every component of the compiled `desired` checked by its factory's own
/// rules that its schema cannot express (3.10), as seeding checks them: with
/// the values resolved now, secrets left as placeholders. A refusal names
/// the setting the factory names.
pub fn check_plugin_rules(
    factories: &crate::graph::FactoryRegistry,
    desired: &crate::management::DesiredInstance,
) -> Result<(), DefinitionError> {
    let issues = compile::plugin_refusals(factories, None, desired, None);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DefinitionError { issues })
    }
}
pub(crate) use compile::{
    compile_merge, plugin_refusals, BRIDGE_FIELD, BRIDGE_REACTION, BRIDGE_SOURCE,
    CONFIGURATION_RESOURCE,
};
pub use drasi_contracts::definition::*;
pub use error::{DefinitionError, DefinitionIssue};
pub use export::{export, ExportOptions, ExportRefused};
pub(crate) use export::{export_owned, frame};
pub use fingerprint::{fallback_fingerprints, FALLBACK_FINGERPRINT_VERSION};
pub use load::GraphDefinitionExt;
pub use registry::{ProviderDescriptor, ProviderRegistry};
pub use schema::definition_schema;
