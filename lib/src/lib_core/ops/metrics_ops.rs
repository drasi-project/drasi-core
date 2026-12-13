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

//! Metrics operations of [`DrasiLib`]: continuous model progress and output
//! metric snapshots.
//! Per-component `ComponentName` selectors are exact current names; use the paired
//! `_by_id` methods for explicit [`crate::config::ComponentId`] selection.

use crate::config::ComponentId;
use crate::error::Result;
use crate::lib_core::DrasiLib;
use crate::metrics::ContinuousModelOutputMetricsSnapshot;
use crate::ComponentName;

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
    pub fn continuous_model_progress_metrics(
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

    /// Returns the output metrics of the continuous model with this name.
    ///
    /// # Errors
    ///
    /// Returns [`DrasiError::ComponentNotFound`](crate::DrasiError::ComponentNotFound)
    /// if no continuous model has this name, and otherwise the errors of
    /// [`get_continuous_model_output_metrics_by_id`](Self::get_continuous_model_output_metrics_by_id).
    ///
    /// # Example
    /// ```no_run
    /// # use drasi_lib::DrasiLib;
    /// # async fn example(core: &DrasiLib) -> Result<(), Box<dyn std::error::Error>> {
    /// let metrics = core.get_continuous_model_output_metrics_by_name(&drasi_lib::ComponentName::try_new("my_query")?).await?;
    /// println!("Outbox size: {}", metrics.outbox_size);
    /// println!("Sequence advances: {}", metrics.result_seq_advances);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn get_continuous_model_output_metrics_by_name(
        &self,
        name: &ComponentName,
    ) -> Result<ContinuousModelOutputMetricsSnapshot> {
        let id = self.resolve_component_name(name, "continuousModel")?;
        self.get_continuous_model_output_metrics_by_id(&id).await
    }

    /// Returns the output metrics of the continuous model with this UUID.
    ///
    /// # Errors
    ///
    /// Returns an error if the instance is not initialized or no continuous
    /// model has this UUID, and
    /// [`DrasiError::InvalidState`](crate::DrasiError::InvalidState) if it
    /// reports no output metrics (today only Continuous Queries do).
    pub async fn get_continuous_model_output_metrics_by_id(
        &self,
        id: &ComponentId,
    ) -> Result<ContinuousModelOutputMetricsSnapshot> {
        self.inspection
            .get_continuous_model_output_metrics_by_id(id)
            .await
    }
}
