// Copyright 2024 The Drasi Authors.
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

//! Source-change middleware: transforms applied to a query input's changes
//! before the query evaluates them.
//!
//! Each middleware kind is behind a Cargo feature of the same name (`decoder`,
//! `jq`, `map`, `parseJson` (feature `parse_json`), `promote`, `relabel`,
//! `unwind`);
//! [`source_middleware_factories`] returns the factories this build enables.
//! The query plugin registers them. The runner of a Computation Graph
//! (`drasi-graph-runner`) has them too, as the transforms of a port.

#![warn(unreachable_pub)]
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
pub mod common;
pub mod stateless;

#[cfg(feature = "decoder")]
pub mod decoder;

#[cfg(feature = "jq")]
pub mod jq;

#[cfg(feature = "map")]
pub mod map;

#[cfg(feature = "parse_json")]
pub mod parse_json;

#[cfg(feature = "promote")]
pub mod promote;

#[cfg(feature = "relabel")]
pub mod relabel;

#[cfg(feature = "unwind")]
pub mod unwind;

/// Returns the factories of the middleware kinds enabled in this build.
///
/// Their interfaces depend only on shared data and index contracts, not on the
/// query evaluator.
pub fn source_middleware_factories(
) -> Vec<std::sync::Arc<dyn drasi_core_types::interface::SourceMiddlewareFactory>> {
    vec![
        #[cfg(feature = "jq")]
        std::sync::Arc::new(jq::JqFactory::new()),
        #[cfg(feature = "map")]
        std::sync::Arc::new(map::MapFactory::new()),
        #[cfg(feature = "unwind")]
        std::sync::Arc::new(unwind::UnwindFactory::new()),
        #[cfg(feature = "relabel")]
        std::sync::Arc::new(relabel::RelabelMiddlewareFactory::new()),
        #[cfg(feature = "decoder")]
        std::sync::Arc::new(decoder::DecoderFactory::new()),
        #[cfg(feature = "parse_json")]
        std::sync::Arc::new(parse_json::ParseJsonFactory::new()),
        #[cfg(feature = "promote")]
        std::sync::Arc::new(promote::PromoteMiddlewareFactory::new()),
    ]
}
