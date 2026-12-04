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

//! The Drasi continuous query engine.
//!
//! It evaluates a parsed Cypher or GQL query (the shared AST of
//! `drasi-query-ast`) against a labeled property graph and emits result diffs
//! as source elements change, instead of one-shot results.
//!
//! - [`query`] builds a [`query::ContinuousQuery`] and processes source changes;
//! - [`evaluation`] holds the expression and function evaluators, and
//!   [`evaluation::functions`] the function registry that the language crates
//!   (`drasi-functions-cypher`, `drasi-functions-gql`) populate;
//! - [`interface`] defines the element, result and future-queue index
//!   traits, with [`in_memory_index`] as their reference implementation;
//! - [`middleware`] runs source-change middleware before evaluation;
//! - [`graph`] holds the index providers and transactions that graph hosts
//!   such as DrasiLib use to run queries;
//! - [`models`] re-exports the shared element and change models of
//!   `drasi-core-types`.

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
pub mod evaluation;
pub mod hashing;
pub mod in_memory_index;
pub mod index_cache;
pub mod interface;
pub mod middleware;
pub mod models;
pub mod path_solver;
pub mod query;

pub use drasi_core_types::{ComponentId, ComponentIdentityError, ComponentName};

pub mod graph;
