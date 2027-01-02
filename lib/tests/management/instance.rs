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

use crate::support::HostAccess as _;

use super::new_data_path::{running, ALL};

use drasi_contracts::contract::Error;
use drasi_lib::{error::LifecycleReportError, internals::StopOutcome};
use drasi_lib::{status::LogSelector, DrasiLib};
use drasi_scripted_components::{Hook, Scripts};
use futures::StreamExt as _;
use std::time::Duration;

/// Components of the contract, one of each role, that write a line at their start.
mod role_loggers {
    use drasi_lib::contract::prelude::*;

    #[derive(Settings)]
    pub struct NoSettings {}

    fn role_started() {
        tracing::info!("role started");
    }

    macro_rules! logger {
        ($logger:ident, $kind:literal, $role:ident, [$($port:ident $name:literal),*], $($work:tt)*) => {
            pub struct $logger;

            #[component($kind)]
            impl $role for $logger {
                type Settings = NoSettings;

                fn ports(_: &NoSettings, _ports: &mut Ports) -> Result<()> {
                    $(_ports.$port($name);)*
                    Ok(())
                }

                fn build(_: NoSettings, _: &Build) -> Result<Self> {
                    Ok(Self)
                }

                async fn start(&mut self) -> Result<()> {
                    role_started();
                    Ok(())
                }

                $($work)*
            }
        };
    }

    logger!(SourceLogger, "test/logs", Source, [output "out"],
    async fn run(&self, _: &Outputs) -> Result<()> {
        std::future::pending().await
    });
    logger!(ModelLogger, "test/logs", ContinuousModel, [input "in", output "out"],
    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    });
    // The kind of the Continuous Query.
    logger!(QueryLogger, "drasi/query", ContinuousModel, [input "in", output "out"],
    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    });
    logger!(ReactionLogger, "test/logs", Reaction, [input "in"],
    async fn step(&self, _: Record, _: &mut Step<'_>) -> Result<()> {
        Ok(())
    });
    logger!(
        ServiceLogger,
        "test/logs",
        Service,
        [],
        async fn run(&self) -> Result<()> {
            std::future::pending().await
        }
    );
}

const ROLES: &str = "
version: 1
sources:
  source: { kind: test.source/logs }
continuousModels:
  model: { kind: test.continuous-model/logs, bootstrap: none, inputs: [source] }
  query: { kind: drasi.continuous-model/query, bootstrap: none, inputs: [model] }
reactions:
  reaction: { kind: test.reaction/logs, bootstrap: none, inputs: [query] }
services:
  service: { kind: test.service/logs }
";

async fn role_logs(instance_id: &str) {
    use drasi_lib::internals::get_or_init_global_registry;
    use drasi_lib::observability::ComponentLogKey;
    use drasi_lib::ComponentRole;

    let core = DrasiLib::builder()
        .with_id(instance_id)
        .with_component::<role_loggers::SourceLogger>()
        .with_component::<role_loggers::ModelLogger>()
        .with_component::<role_loggers::QueryLogger>()
        .with_component::<role_loggers::ReactionLogger>()
        .with_component::<role_loggers::ServiceLogger>()
        .with_definition_yaml(ROLES)
        .build()
        .await
        .unwrap();
    let categories = [
        ("source", ComponentRole::Source),
        ("model", ComponentRole::ContinuousModel),
        // A Continuous Query's logs are kept under its role.
        ("query", ComponentRole::ContinuousModel),
        ("reaction", ComponentRole::Reaction),
        // A service has no public role: `logs` does not reach it.
    ];
    let mut receivers = Vec::new();
    // The model and the reaction have two readers of their log.
    for (name, category) in categories.into_iter().chain([categories[1], categories[3]]) {
        let component_id = core.component(name).await.unwrap().id;
        let receiver = Box::pin(
            core.logs(LogSelector::Component(name.into()))
                .await
                .unwrap(),
        );
        receivers.push((component_id, category, receiver));
    }
    assert!(core
        .logs(LogSelector::Component("absent".into()))
        .await
        .is_err());
    core.start().await.unwrap();
    for (id, category, mut receiver) in receivers {
        let message = tokio::time::timeout(Duration::from_secs(5), receiver.next())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "{category:?} log for {id} was dropped: {:?}",
                    core.graph_control().unwrap().observed().components.get(&id)
                )
            })
            .unwrap();
        assert_eq!(message.instance_id, instance_id);
        assert_eq!(message.component_id, id);
        assert_eq!(message.role, category);
        assert_eq!(message.message, "role started");
    }
    for (id, category) in categories {
        let mut lines = Box::pin(core.logs(LogSelector::Component(id.into())).await.unwrap());
        let kept = lines.next().await.expect("the kept line");
        assert_eq!(kept.role, category);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), lines.next())
                .await
                .is_err(),
            "{id} keeps one line"
        );
    }
    let reaction = core.component("reaction").await.unwrap().id;
    let key = ComponentLogKey::new(instance_id, ComponentRole::Reaction, reaction);
    let registry = get_or_init_global_registry();
    assert_eq!(registry.log_count_by_key(&key).await, 1);
    crate::support::remove(&core, "reaction").await.unwrap();
    assert_eq!(
        registry.log_count_by_key(&key).await,
        0,
        "removal must clear the actual role's log history"
    );
    core.shutdown().await.result.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn roles_preserve_log_history_and_streams_on_current_thread() {
    tokio::time::timeout(Duration::from_secs(15), role_logs("role-logs-current"))
        .await
        .expect("log qualification stalled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles_preserve_log_history_and_streams_on_multiple_threads() {
    tokio::time::timeout(Duration::from_secs(15), role_logs("role-logs-multi"))
        .await
        .expect("log qualification stalled");
}

/// The error of a hook of the contract is a text with its answer to whether another try
/// can help, so the report has the text of the member's failure.
#[tokio::test]
async fn instance_stop_preserves_typed_member_failure_and_allows_cleanup_retry() {
    let scripts = Scripts::new();
    let core = running(&scripts).await.unwrap();
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Stop, Error::permanent("incomplete cleanup"));
    let id = core.component("orders").await.unwrap().id;
    let error = tokio::time::timeout(Duration::from_secs(5), core.stop())
        .await
        .expect("stop must report its failed member")
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("incomplete cleanup"),
        "{error:?}"
    );
    let report = error
        .downcast_ref::<LifecycleReportError>()
        .expect("typed stop report");
    let LifecycleReportError::Stop(report) = report else {
        panic!("expected stop report");
    };
    assert!(matches!(
        &report.components[&id],
        StopOutcome::StopFailed(failure) if failure.cause.to_string().contains("incomplete cleanup")
    ));
    tokio::time::timeout(Duration::from_secs(5), core.shutdown())
        .await
        .expect("cleanup retry must finish")
        .result
        .unwrap();
    for name in ALL {
        assert_eq!(scripts.script(name).count(Hook::Dispose), 1, "{name}");
    }
}

#[tokio::test]
async fn a_shutdown_that_failed_has_the_report_of_its_stop_too() {
    let scripts = Scripts::new();
    let core = running(&scripts).await.unwrap();
    let orders = scripts.script("orders");
    orders.fail_next(Hook::Stop, Error::permanent("incomplete cleanup"));
    let ended = tokio::time::timeout(Duration::from_secs(5), core.shutdown()).await;
    let error = ended.expect("the shutdown must end").result.unwrap_err();
    let report = error.downcast_ref::<LifecycleReportError>();
    let is_a_stop = matches!(report, Some(LifecycleReportError::Stop(_)));
    assert!(is_a_stop, "{error:?}");
}

#[tokio::test]
async fn cancelled_shutdown_retains_the_driver_and_actual_async_cleanup_owner() {
    let scripts = Scripts::new();
    let core = running(&scripts).await.expect("instance");
    let orders = scripts.script("orders");
    let stop = orders.hold(Hook::Stop);
    let mut shutdown = Box::pin(core.shutdown());
    tokio::select! {
        result = &mut shutdown => panic!("cleanup was not awaited: {result:?}"),
        entered = stop.entered() => entered.expect("the stop hook"),
    }
    drop(shutdown);
    stop.release();
    tokio::time::timeout(Duration::from_secs(5), core.shutdown())
        .await
        .expect("cleanup deadlock")
        .result
        .expect("retry shutdown");
    for name in ALL {
        let script = scripts.script(name);
        assert_eq!(script.count(Hook::Stop), 1, "{name}");
        assert_eq!(script.count(Hook::Dispose), 1, "{name}");
    }
}
