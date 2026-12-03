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

//! Component name resolution and error conversion for the per-kind operations.
//!
//! Internal runtime code uses `anyhow::Result<T>`. At the public API boundary
//! (`lib_core/ops/*.rs`), the helpers here convert those errors to
//! `DrasiError` variants, keeping the original cause.

use crate::{
    error::DrasiError,
    graph::{ComponentId, ComponentName},
    lib_core::DrasiLib,
};
use anyhow::Result as AnyhowResult;

impl DrasiLib {
    pub(crate) fn resolve_component_name(
        &self,
        name: &ComponentName,
        component_type: &'static str,
    ) -> crate::error::Result<ComponentId> {
        self.resolve_component_name_inner(name, Some(component_type))
    }

    pub(crate) fn resolve_any_component_name(
        &self,
        name: &ComponentName,
    ) -> crate::error::Result<ComponentId> {
        self.resolve_component_name_inner(name, None)
    }

    fn resolve_component_name_inner(
        &self,
        name: &ComponentName,
        component_type: Option<&'static str>,
    ) -> crate::error::Result<ComponentId> {
        self.state_guard.require_initialized()?;
        self.graph_runtime
            .component_id_by_name(name, component_type)
    }
}

impl crate::graph::runtime::Runtime {
    pub(crate) fn component_id_by_name(
        &self,
        name: &ComponentName,
        component_type: Option<&'static str>,
    ) -> crate::error::Result<ComponentId> {
        let publication = self.control()?.registry_snapshot();
        let node = publication
            .desired
            .component_by_name(name)
            .filter(|node| {
                component_type.is_none_or(|component_type| {
                    crate::graph::runtime::Runtime::public_component_kind(
                        &publication.desired,
                        node,
                    ) == Some(component_type)
                })
            })
            .ok_or_else(|| {
                DrasiError::component_not_found_by_name(component_type.unwrap_or("component"), name)
            })?;
        Ok(node.descriptor.id().clone())
    }
}

// ============================================================================
// Error mapping functions
// ============================================================================

/// Converts a runtime result into a public one (see [`component_error`]).
pub(crate) fn map_component_error<T>(
    result: AnyhowResult<T>,
    component_type: &str,
    component_id: &ComponentId,
    operation: &str,
) -> crate::error::Result<T> {
    result.map_err(|e| component_error(e, component_type, component_id, operation))
}

/// Classifies a runtime failure of one component operation: a wrapped
/// [`ComponentNotFoundError`](crate::error::ComponentNotFoundError) becomes
/// [`DrasiError::ComponentNotFound`]; anything else is
/// [`DrasiError::OperationFailed`] for this component and operation, keeping
/// the original error as the cause.
pub(crate) fn component_error(
    e: anyhow::Error,
    component_type: &str,
    component_id: &ComponentId,
    operation: &str,
) -> DrasiError {
    if let Some(not_found) = e.downcast_ref::<crate::error::ComponentNotFoundError>() {
        DrasiError::component_not_found_by_id(not_found.component_type, &not_found.component_id)
    } else {
        DrasiError::operation_failed(
            component_type,
            crate::error::OperationSubject::Id(component_id.clone()),
            operation,
            e.to_string(),
        )
        .with_cause(e)
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[test]
    fn test_map_component_error_success() {
        let result: AnyhowResult<i32> = Ok(42);
        let mapped = map_component_error(
            result,
            "source",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e0")
                .expect("fixture UUID"),
            "start",
        );
        assert!(mapped.is_ok());
        assert_eq!(mapped.unwrap(), 42);
    }

    #[test]
    fn test_map_component_error_failure() {
        let result: AnyhowResult<()> = Err(anyhow!("Connection timeout"));
        let mapped = map_component_error(
            result,
            "query",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000050")
                .expect("fixture UUID"),
            "stop",
        );
        assert!(mapped.is_err());

        let err = mapped.unwrap_err();
        match err.classification() {
            DrasiError::OperationFailed {
                component_type,
                subject: crate::error::OperationSubject::Id(component_id),
                operation,
                reason,
            } => {
                assert_eq!(component_type, "query");
                assert_eq!(
                    component_id,
                    &crate::ComponentId::try_new("00000000-0000-0000-0000-000000000050").unwrap()
                );
                assert_eq!(operation, "stop");
                assert!(reason.contains("Connection timeout"));
            }
            _ => panic!("Expected OperationFailed variant"),
        }
    }

    #[test]
    fn a_missing_component_is_not_found_from_every_operation() {
        let id = drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000072")
            .expect("fixture UUID");
        let result: AnyhowResult<()> = Err(anyhow::Error::new(
            crate::error::ComponentNotFoundError::new("source", id.clone()),
        )
        .context("starting"));
        let error = map_component_error(result, "source", &id, "start").unwrap_err();
        assert!(matches!(
            error.classification(),
            DrasiError::ComponentNotFound { .. }
        ));
    }

    #[test]
    fn component_mapping_preserves_provider_causes() {
        let cause = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "provider rejected write",
        ))
        .context("flushing progress");
        let result: AnyhowResult<()> = Err(cause);
        let error = map_component_error(
            result,
            "source",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000071")
                .expect("fixture UUID"),
            "stop",
        )
        .unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn component_mapping_preserves_graph_and_worker_cleanup_causes() {
        use crate::graph::{ComponentId, GraphError};
        use crate::workers::WorkerCleanupError;

        let cause = GraphError::Component {
            component: ComponentId::generate(),
            operation: "stop",
            source: anyhow::Error::new(WorkerCleanupError::TimedOut {
                timeout: std::time::Duration::from_secs(5),
            })
            .context("joining listener"),
        };
        let error = map_component_error::<()>(
            Err(anyhow::Error::new(cause).context("stopping graph")),
            "source",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000071")
                .expect("fixture UUID"),
            "stop",
        )
        .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<GraphError>(),
            Some(GraphError::Component {
                operation: "stop",
                ..
            })
        ));
        assert!(matches!(
            error.downcast_ref::<WorkerCleanupError>(),
            Some(WorkerCleanupError::TimedOut { timeout })
                if *timeout == std::time::Duration::from_secs(5)
        ));
    }
}
