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

#![cfg(test)]

use crate::support as fixture_support;
use fixture_support::scripted_instance::{builder, hooks, in_time, ALL, DEFINITION, STARTED};
use fixture_support::wait_status;

use bytes::Bytes;
use drasi_contracts::{contract::Error, error::ContractError};
use drasi_lib::graph::*;
use drasi_lib::internals::Graph;
use drasi_scripted_components::{Hook, Scripts};

fn component(id: &str) -> ComponentId {
    fixture_support::component_id(match id {
        "source" => 1,
        "reaction" => 2,
        "transform" => 3,
        "second" => 4,
        "duplicate" => 5,
        "unknown" => 6,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn port(id: &str) -> PortId {
    PortId::try_new(id).expect("valid fixture port ID")
}

fn schema() -> SchemaDescriptor {
    SchemaDescriptor::try_new(
        SchemaId::try_new("test.empty").expect("valid fixture schema ID"),
        SchemaVersion::try_new(1).expect("nonzero schema version"),
        "empty",
        Bytes::from_static(b"no records"),
    )
    .expect("valid empty schema")
}

async fn startup_failures() -> anyhow::Result<()> {
    for failing in ALL {
        let scripts = Scripts::new();
        scripts
            .script(failing)
            .fail_next(Hook::Start, Error::permanent("start failed"));
        let core = builder(&scripts, DEFINITION).build().await?;
        let error = core.start().await.expect_err("one component failed");
        assert!(format!("{error:#}").contains("start failed"), "{error:#}");
        // A component whose start fails is stopped before it is Failed
        // (`spec/component_state.qnt`). No other component is stopped.
        for name in ALL {
            let (expected, stops) = match name == failing {
                true => (LifecycleState::Failed, 1),
                false => (LifecycleState::Running, 0),
            };
            wait_status(&core, name, expected).await;
            assert_eq!(scripts.script(name).count(Hook::Start), 1, "{name}");
            assert_eq!(scripts.script(name).count(Hook::Stop), stops, "{name}");
        }
        in_time("the shutdown", core.shutdown()).await.result?;
        // Every one that was asked to start is stopped once.
        for name in ALL {
            let expected = [&STARTED[..], &[Hook::Stop, Hook::Dispose]].concat();
            assert_eq!(hooks(&scripts.script(name)), expected, "{name}");
        }
        assert!(core.start().await.is_err(), "a start after the shutdown");
        in_time("a second shutdown", core.shutdown()).await.result?;
    }
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn failed_start_is_local_and_cleanup_preserves_every_attempted_resource() -> anyhow::Result<()>
{
    startup_failures().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_start_multi_thread() -> anyhow::Result<()> {
    startup_failures().await
}

#[tokio::test]
async fn empty_and_deferred_graphs_build_without_startup_side_effects() -> anyhow::Result<()> {
    let core = builder(&Scripts::new(), "version: 1").build().await?;
    let filter = || drasi_lib::status::ComponentFilter::all();
    assert!(core.components(filter()).await?.is_empty());
    assert!(core.graph().await?.connections.is_empty());
    core.shutdown().await.result?;

    let scripts = Scripts::new();
    let unconnected = "
version: 1
sources:
  orders: { kind: test.source/scripted }
reactions:
  email: { kind: test.reaction/scripted }
";
    let core = builder(&scripts, unconnected).build().await?;
    let components = core.components(filter()).await?;
    assert_eq!(components.len(), 2);
    for component in components {
        assert!(component.dependencies.is_empty(), "{component:?}");
        assert!(component.dependents.is_empty(), "{component:?}");
        let script = scripts.script(&component.name);
        for hook in [Hook::Start, Hook::Stop, Hook::Run, Hook::Step] {
            assert_eq!(script.count(hook), 0, "{}: {hook:?}", component.name);
        }
    }
    core.shutdown().await.result?;
    Ok(())
}

#[test]
fn duplicate_ports_and_invalid_cleanup_timeouts_are_rejected() {
    assert!(matches!(
        ComponentDescriptor::try_new(
            component("duplicate"),
            vec![
                PortDescriptor::new(
                    port("out"),
                    PortDirection::Output,
                    schema(),
                    PipeRequirements::default()
                ),
                PortDescriptor::new(
                    port("out"),
                    PortDirection::Output,
                    schema(),
                    PipeRequirements::default()
                ),
            ]
        ),
        Err(ContractError::DuplicatePort { .. })
    ));
    for timeout in [std::time::Duration::ZERO, std::time::Duration::MAX] {
        let graph = Graph::builder("lifecycle").cleanup_timeout(timeout);
        assert!(graph.build().is_err());
    }
}
