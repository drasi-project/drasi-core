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

//! The built-in continuous models: the middleware pipeline and its durable state,
//! the source-time merge, and the transaction model.

pub(in crate::graph) mod middleware;
pub(in crate::graph) mod middleware_recovery;
pub(in crate::graph) mod time_merge;
pub(in crate::graph) mod transaction;

/// The declaration of a built-in continuous model that keeps its state in the
/// store bound to `slot` when `persistent`: it then provides `persistence`,
/// and its outputs a durable producer identity with `replay`, published in
/// the commit of its state and input progress (`atomicCommit`); it requires
/// `persistence` and `indexedState` of that store (it keeps its state in
/// the store's indexes), `restartableOutput` of each producer it reads (it
/// resumes from the input position it committed) and `stableComponentIds`
/// (its state is keyed by its ID). Otherwise it opens no store, and its
/// outputs carry a volatile identity, new on every construction.
pub(in crate::graph) fn built_in_declaration(
    descriptor: &crate::graph::ComponentDescriptor,
    persistent: bool,
    slot: &str,
) -> drasi_contracts::InstanceDeclaration {
    use drasi_contracts::{Capability, Claim, InstanceDeclaration};
    let declaration = InstanceDeclaration::origin_outputs(descriptor, persistent);
    if persistent {
        declaration
            .providing_on_outputs(descriptor, Capability::AtomicCommit)
            .requiring(Claim::slot(Capability::Persistence, slot))
            .requiring(Claim::slot(Capability::IndexedState, slot))
            .requiring_on_inputs(descriptor, Capability::RestartableOutput)
            .requiring(Claim::component(Capability::StableComponentIds))
    } else {
        declaration
    }
}

/// The kind lists of a built-in continuous model declared by
/// [`built_in_declaration`] whose store `slot` may be persistent.
pub(in crate::graph) fn built_in_kind_capabilities(
    slot: &str,
) -> drasi_contracts::KindCapabilities {
    use drasi_contracts::{Capability, Claim, KindCapabilities};
    KindCapabilities::origin_outputs()
        .with_may_provide(Claim::any_output(Capability::AtomicCommit))
        .with_may_require(Claim::slot(Capability::Persistence, slot))
        .with_may_require(Claim::slot(Capability::IndexedState, slot))
        .with_may_require(Claim::any_input(Capability::RestartableOutput))
        .with_may_require(Claim::component(Capability::StableComponentIds))
}
