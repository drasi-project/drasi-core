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

use anyhow::Result;
use async_trait::async_trait;

use crate::{
    component_events::ComponentStatus, config::AssignedQueryConfig as QueryConfig,
    metrics::QueryOutputMetrics,
};

/// The application-facing contract of a running query: lifecycle, results and
/// metrics.
///
/// Graph-owned queries implement it. It does not select or construct an
/// execution runtime.
#[async_trait]
pub trait Query: Send + Sync {
    /// Starts the query.
    async fn start(&self) -> Result<()>;
    /// Stops the query and releases its active subscriptions and processing tasks.
    ///
    /// This must also clean up queries in `Error`, because failed starts and
    /// processing errors can leave resources behind. A terminal configuration
    /// error remains visible until the configuration is corrected, even after
    /// all runtime work has stopped. Calling it on an already
    /// stopped query is a no-op, whereas [`crate::DrasiLib::stop_continuous_model_by_id`]
    /// rejects an already stopped query.
    async fn stop(&self) -> Result<()>;
    /// Returns the query's current status.
    async fn status(&self) -> ComponentStatus;
    /// Returns the query's accepted configuration.
    fn config(&self) -> &QueryConfig;
    /// Returns `self` for downcasting to the implementation type.
    fn as_any(&self) -> &dyn std::any::Any;

    /// Returns the query's output metrics, if it keeps any.
    fn output_metrics(&self) -> Option<Arc<QueryOutputMetrics>> {
        None
    }
}
