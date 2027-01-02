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

//! Fixtures shared by DrasiLib's unit tests (the `test-support` feature's
//! [`crate::test_support`] is the public test API): component builders and
//! instances, fixture IDs, a RocksDB provider and the states a component had.

pub(crate) mod creation;
pub(crate) mod instance;
pub(crate) mod kept_store;
#[path = "../tests/support/metrics.rs"]
pub(crate) mod metrics;
mod runtime_behavior;
pub(crate) mod scripted;

/// The name of the component with this UUID, through DrasiLib's
/// operations: the operations on one component take its name.
pub(crate) async fn name_of(core: &crate::DrasiLib, id: &crate::ComponentId) -> String {
    core.components(crate::status::ComponentFilter::all())
        .await
        .expect("components")
        .into_iter()
        .find(|component| &component.id == id)
        .map(|component| component.name)
        .unwrap_or_else(|| panic!("no component has the UUID {id}"))
}

/// A RocksDB state store at `path` with a bounded memory budget.
pub(crate) fn rocks_provider(
    path: impl Into<std::path::PathBuf>,
) -> std::sync::Arc<drasi_state_store_rocksdb::provider::RocksDbGraphStateStore> {
    std::sync::Arc::new(drasi_state_store_rocksdb::testing::provider(path))
}

#[allow(dead_code)]
#[path = "../tests/support/marked_store.rs"]
pub(crate) mod marked_store;

/// Gives the component `owner` of `instance` data in `store`.
pub(crate) async fn give_data(
    store: &dyn drasi_core::graph::StateStore,
    instance: &str,
    owner: &crate::graph::ComponentId,
) {
    let graph = crate::graph::instance::components::INSTANCE_GRAPH_ID;
    let its = crate::graph::made_with::Part::new(instance, graph, None).data_of(owner);
    let data = store.create_indexes(&its.scope, owner).await;
    let data = data.expect("the data of the component");
    let closed = data.cleanup().expect("a store on disk").shutdown();
    closed.await.expect("the store closes");
}

/// Stable fixture UUID selected independently of the component's name.
pub(crate) fn component_id(value: u128) -> crate::config::ComponentId {
    crate::config::ComponentId::from_uuid(uuid::Uuid::from_u128(value))
}

/// Stable fixture identity derived from a component name.
pub(crate) fn named_component_id(name: &str) -> crate::graph::ComponentId {
    use crate::graph::ComponentId;
    let namespace = ComponentId::from_uuid(uuid::Uuid::from_u128(
        0x53b06f53_7ab5_4b95_a64d_6deec593e69d,
    ));
    ComponentId::derive_owned(&namespace, name).expect("fixture component identity")
}

/// The latest publication of the graph of `core`, to give to [`states_since`].
pub(crate) fn publication(core: &crate::DrasiLib) -> u64 {
    let control = core.graph_control().expect("graph control");
    control.inspector().snapshot().sequence
}

/// The states that the component `id` had in the publications after `publication`, in order
/// and each one once in a row. None is a publication without it.
pub(crate) fn states_since(
    core: &crate::DrasiLib,
    id: &crate::ComponentId,
    publication: u64,
) -> Vec<Option<crate::graph::LifecycleState>> {
    let control = core.graph_control().expect("graph control");
    let history = control.inspector().history(publication);
    let mut states: Vec<_> = history
        .expect("the publications are kept")
        .iter()
        .map(|it| {
            it.observed
                .components
                .get(id)
                .map(|component| component.state())
        })
        .collect();
    states.dedup();
    states
}

/// Applies a whole desired instance through the management layer, as the
/// management tests do when they build the desired state directly.
pub(crate) async fn apply_desired(
    management: &crate::management::Management,
    expected: u64,
    request: String,
    desired: crate::management::DesiredInstance,
) -> anyhow::Result<crate::management::AcceptanceReceipt> {
    management
        .accept(
            expected,
            request,
            crate::management::AuthoringOperation::Directed {
                input: crate::management::ConfigurationRequest {
                    desired: Some(desired),
                    additions: Vec::new(),
                },
                directives: Vec::new(),
                at_once: Default::default(),
            },
        )
        .await
}
