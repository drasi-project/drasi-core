// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Host services bound to a plugin component or factory: admission, durable
//! component state, activation credentials, input positions, source
//! progress, source schema reads and the provider registry.

pub(crate) mod admission;
pub(crate) mod component_state;
pub(crate) mod identity;
pub(crate) mod input_position;
pub(crate) mod progress;
pub(crate) mod providers;
pub(crate) mod source_schema;
