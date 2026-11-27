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

//! Built-in application components: in-process input, output and snapshots.
//!
//! These components connect application code directly to a ComputationGraph.
//! They are part of DrasiLib, not plugins: they are constructed in Rust and
//! added with `add_computation_component` or a component batch, and they are
//! not reconstructible from a configuration snapshot.
//!
//! - [`ApplicationSource`] publishes graph changes. [`ApplicationSource::channel`]
//!   returns an [`ApplicationSourceHandle`] for bounded, volatile input;
//!   [`ApplicationSource::durable`] binds an existing `SourceAdmission` service.
//!   Build element properties with [`PropertyMapBuilder`].
//! - [`ApplicationReaction`] receives a producer's output, either through a
//!   bounded channel ([`ApplicationReaction::channel`]) or a callback
//!   ([`ApplicationReaction::callback`]).
//! - [`ApplicationBootstrapProvider`] supplies application-owned data to a
//!   query's initial snapshot; bind it as the query's `bootstrap` resource
//!   (a `QueryBootstrapResource`) or connect it to the query's bootstrap input.

mod bootstrap;
mod handle;
mod property_builder;
mod reaction;
mod source;

pub use bootstrap::{ApplicationBootstrapProvider, ApplicationBootstrapProviderBuilder};
pub use handle::ApplicationSourceHandle;
pub use property_builder::PropertyMapBuilder;
pub use reaction::{ApplicationReaction, ApplicationReactionError};
pub use source::ApplicationSource;

#[cfg(test)]
mod lifecycle_ctx {
    use crate::computation::v1::{
        CancellationToken, OperationScope, StartContext, StopContext, StopMode,
    };

    fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }

    pub(super) fn start() -> StartContext {
        StartContext::new(scope())
    }

    pub(super) fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }
}
