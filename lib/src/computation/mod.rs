// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Computation contracts and the runtime behind every [`crate::DrasiLib`] instance.
//!
//! Only versioned namespaces are public. [`crate::computation::v1::ComputationGraph`] runs
//! components over capability-checked pipes, with graph-owned query recovery.
//! Server configuration and plugin loading remain the embedding host's
//! responsibility. Computation plugins use the ABI 0.1.0 contract and envelope
//! wire version 1; rebuild plugins against the matching SDK when upgrading.

pub(crate) mod components;
pub(crate) mod instance;
mod instance_ops;
mod internal;
pub(crate) mod runtime;

pub(crate) mod creation;
pub mod v1;
