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
//! values of this run.

mod compile;
mod error;
mod load;
mod registry;
mod settings;

pub(crate) use settings::{check_stored_settings, resolved_instance};

pub use compile::{compile, compile_with_ids, CompileContext};
pub use drasi_contracts::definition::*;
pub use error::{DefinitionError, DefinitionIssue};
pub use load::GraphDefinitionExt;
pub use registry::{ProviderDescriptor, ProviderRegistry};
