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

//! Revision checks and the selection of graph members for an operation.

use super::*;

pub(super) fn check_revision(graph: &Graph, revision: GraphRevision) -> GraphResult<()> {
    if revision == graph.snapshot.revision {
        Ok(())
    } else {
        Err(GraphError::StaleRevision {
            expected: revision,
            actual: graph.snapshot.revision,
        })
    }
}

pub(super) fn select(graph: &Graph, selection: &GraphSelection) -> GraphResult<BTreeSet<usize>> {
    super::super::topology::selected(&graph.snapshot, selection)?
        .into_iter()
        .map(|id| {
            graph
                .ids
                .get(&id)
                .copied()
                .ok_or_else(|| topology(format!("unknown component {id}")))
        })
        .collect()
}
