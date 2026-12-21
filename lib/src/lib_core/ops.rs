// Copyright 2025 The Drasi Authors.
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

//! Core implementation modules for DrasiLib
//!
//! This module contains the implementation details for DrasiLib operations,
//! organized by component role. The main `DrasiLib` struct delegates to
//! these modules for specific functionality.
//!
//! # Module Organization
//!
//! - `source_ops`: the source schema read the change API uses
//! - `continuous_model_ops`: the declaration of a continuous model in the query form
//! - `graph_ops`: the component graph snapshot
//! - `metrics_ops`: continuous model progress and output metrics

mod continuous_model_ops;
mod graph_ops;
mod metrics_ops;
mod source_ops;

// These modules add impl blocks to DrasiLib, they don't export types
// The modules are compiled but we don't need to re-export anything
