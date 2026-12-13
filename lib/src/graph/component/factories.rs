// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::sync::{Arc, OnceLock};

use crate::graph::{
    ComponentFactory, FactoryRegistry, MiddlewareTransformerFactory, QueryReplayFactory,
    QueryResultsOutletFactory, SourceTimeMergeFactory, TopologySourceFactory,
    TransactionTransformerFactory,
};

impl FactoryRegistry {
    // INVARIANT: standard component implementations are unique
    #[allow(clippy::expect_used)]
    /// Built-in graph components.
    pub fn standard() -> Self {
        static STANDARD: OnceLock<FactoryRegistry> = OnceLock::new();
        STANDARD
            .get_or_init(|| {
                let factories: Vec<Arc<dyn ComponentFactory>> = vec![
                    Arc::new(MiddlewareTransformerFactory::default()),
                    Arc::new(TransactionTransformerFactory::default()),
                    Arc::new(SourceTimeMergeFactory::default()),
                    Arc::new(QueryReplayFactory::default()),
                    Arc::new(QueryResultsOutletFactory::default()),
                    Arc::new(TopologySourceFactory::default()),
                    Arc::new(crate::management::ConfigurationChangesSourceFactory::default()),
                    Arc::new(crate::graph::QueryScheduledSourceFactory::default()),
                ];
                let mut registry = Self::default();
                for factory in factories {
                    registry
                        .register(factory)
                        .expect("standard component implementations are unique");
                }
                registry
            })
            .clone()
    }
}
