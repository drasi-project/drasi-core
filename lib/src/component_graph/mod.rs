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

//! Read-only component inspection: graph snapshots, event history and status waits.
//!
//! The graph runtime owns membership, resources and lifecycle;
//! [`ComponentGraphView`] holds only a weak reference to it, and
//! [`GraphSnapshot`] is a serializable copy of one registry publication.

mod graph;
mod node;
mod wait;

pub use graph::ComponentGraphView;
pub use node::{ComponentNode, GraphEdge, GraphSnapshot, RelationshipKind};
pub use wait::{wait_for_status_by_id, wait_for_status_by_name};
