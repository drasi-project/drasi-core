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

//! Metrics reads of [`DrasiLib`] that the change API uses: continuous model
//! progress and output metric snapshots.

use crate::config::ComponentId;
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::metrics::ContinuousModelOutputMetricsSnapshot;

impl DrasiLib {
    /// Returns the committed input and produced-output progress of every
    /// ready continuous model that reports it (today, Continuous Queries).
    ///
    /// This bounded, synchronous observation performs no storage or network I/O
    /// and is suitable for OpenTelemetry observable-instrument callbacks.
    /// Stopped, unavailable and unready continuous models are omitted, never
    /// reported as zero. Component generation/operation and output generation
    /// distinguish replacement, lifecycle changes and output resets.
    ///
    /// These values do not prove delivery or completion of scheduled work.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if
    /// the instance is not initialized, or an
    /// [`OperationFailed`](crate::DrasiError::OperationFailed) error if the
    /// graph state cannot be read.
    pub(crate) fn continuous_model_progress_metrics(
        &self,
    ) -> Result<Vec<crate::metrics::ContinuousModelProgressMetricsSnapshot>> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .continuous_model_progress_metrics()
            .map_err(|error| {
                crate::DrasiError::operation_failed(
                    "instance",
                    crate::error::OperationSubject::Instance(self.config.id.clone()),
                    "continuous_model_progress_metrics",
                    error.to_string(),
                )
                .with_cause(error)
            })
    }

    /// Returns the output metrics of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID, and
    /// [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if it
    /// reports no output metrics (today only Continuous Queries do).
    pub(crate) async fn get_continuous_model_output_metrics_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<ContinuousModelOutputMetricsSnapshot> {
        self.inspection
            .get_continuous_model_output_metrics_by_id(id)
            .await
    }
}
