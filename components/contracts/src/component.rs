// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Component identity, declared descriptions and constraints, lifecycle and
//! update vocabulary, the durable state service and the failure taxonomy.

pub(crate) mod capability;
pub(crate) mod compatibility;
pub(crate) mod configuration_constraint;
pub(crate) mod configuration_refusal;
pub(crate) mod configuration_value;
pub(crate) mod credential_error;
pub(crate) mod description;
pub(crate) mod failure_kind;
pub(crate) mod fingerprint;
pub(crate) mod identity;
pub(crate) mod kind;
pub mod lifecycle;
pub(crate) mod owned_state;
pub(crate) mod reference;
pub mod state;
pub(crate) mod update;
