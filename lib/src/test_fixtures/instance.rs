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

use crate::{
    config::{ComponentId, ComponentName, DrasiLibConfig, RuntimeConfig},
    DrasiLib,
};
use std::sync::Arc;

/// A bare initialized instance with the reference query factory and no
/// components.
pub(crate) async fn empty_core() -> Arc<DrasiLib> {
    let config = RuntimeConfig::new(
        DrasiLibConfig {
            id: "test-instance".into(),
            allow_external_component_ids: true,
            ..Default::default()
        },
        Default::default(),
    );
    let mut core = DrasiLib::new_with_middleware(
        Arc::new(config),
        Arc::new(drasi_core::middleware::MiddlewareTypeRegistry::new()),
    );
    core.register_query_factory(crate::graph::test_query_factory())
        .expect("explicit reference factory");
    core.initialize().await.expect("computation fixture");
    Arc::new(core)
}

/// Returns the running query with this name, as its [`crate::queries::Query`]
/// contract, checking that it executes through the graph runtime.
pub(crate) async fn query_instance(
    core: &DrasiLib,
    name: &ComponentName,
) -> anyhow::Result<Arc<dyn crate::queries::Query>> {
    let id = core.resolve_component_name(name, "continuousModel")?;
    let query = core.graph_runtime.query_instance(&id).await?;
    assert!(
        query.as_any().is::<crate::graph::runtime::GraphQuery>(),
        "queries must execute through the graph runtime"
    );
    Ok(query)
}

/// Starts the query with this name and waits until it has started.
pub(crate) async fn start_query_and_wait_by_name(
    core: &DrasiLib,
    name: &ComponentName,
) -> anyhow::Result<()> {
    let handle = core.component_by_name(name)?;
    start_query_and_wait_by_id(core, handle.id()).await
}

/// Starts the query with this UUID and waits until it has started.
pub(crate) async fn start_query_and_wait_by_id(
    core: &DrasiLib,
    id: &ComponentId,
) -> anyhow::Result<()> {
    core.start_continuous_model_by_id(id).await?;
    let handle = core.component_by_id(id)?;
    tokio::time::timeout(std::time::Duration::from_secs(5), handle.wait_started()).await??;
    Ok(())
}
