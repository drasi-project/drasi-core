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

use std::sync::Arc;

use crate::config::RuntimeConfig;

/// The settings of an instance with this ID and no time limit of its own.
pub(crate) fn settings(id: &str) -> Arc<RuntimeConfig> {
    Arc::new(RuntimeConfig {
        id: id.to_owned(),
        allow_external_component_ids: false,
        state_stores: Default::default(),
        activation_timeout_ms: None,
        startup_timeout_ms: None,
        shutdown_timeout_ms: None,
        construction_timeout_ms: None,
        resource_construction_timeout_ms: None,
        cleanup_timeout_ms: None,
        retry_limit: None,
        change_time_limit_ms: None,
        graph_clock: None,
        has_the_ids_in_memory: false,
    })
}
