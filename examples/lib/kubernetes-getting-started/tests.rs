// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use super::*;
use drasi_kubernetes_common::testing::{object, MockApi};
use drasi_lib::definition::{GraphDefinition, GraphDefinitionExt};
use drasi_lib::management::ApplyOptions;
use serde_json::{json, Value};
use std::time::Duration;

const NAMESPACE: &str = "drasi-plugin-demo";

fn configmap(value: &str) -> Value {
    let mut object = object("ConfigMap", Some(NAMESPACE), "settings", "config-1");
    object["metadata"]["labels"] = json!({"app":"drasi-plugin-demo"});
    object["data"] = json!({"greeting":value});
    object
}

async fn rows_match(client: &reqwest::Client, url: &str, expected: Value) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let response = match client.get(url).send().await {
                Ok(response) => response,
                Err(error) if error.is_connect() => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            let body: Value = response.error_for_status()?.json().await?;
            let rows: Vec<_> = body["rows"]
                .as_array()
                .context("dashboard snapshot rows")?
                .iter()
                .map(|row| row["v"].clone())
                .collect();
            if Value::Array(rows) == expected {
                return Result::<()>::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("dashboard did not converge to the expected complete rows")?
}

/// Waits for `converged` while reconciling as a managed host does, so a
/// retryable start failure is retried.
async fn reconciled(
    core: &DrasiLib,
    converged: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    tokio::pin!(converged);
    loop {
        tokio::select! {
            result = &mut converged => return result,
            () = tokio::time::sleep(Duration::from_millis(100)) => {
                core.reconcile_desired_state().await?;
            }
        }
    }
}

async fn pipeline(directory: Option<&Path>, late: bool, extra_objects: usize) -> Result<()> {
    let api = MockApi::start().await;
    api.apply(configmap("hello"));
    for index in 0..extra_objects {
        let mut extra = object(
            "ConfigMap",
            Some(NAMESPACE),
            &format!("extra-{index}"),
            &format!("extra-{index}"),
        );
        extra["metadata"]["labels"] = json!({"app":"drasi-plugin-demo"});
        api.apply(extra);
    }
    let storage = tempfile::tempdir()?;
    let path = storage.path().join("kubeconfig.yaml");
    std::fs::write(&path, format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- name: fake\n  cluster:\n    server: {}\ncontexts:\n- name: explicit-test\n  context:\n    cluster: fake\n    user: anonymous\n    namespace: {NAMESPACE}\nusers:\n- name: anonymous\n  user: {{}}\ncurrent-context: unused-global-context\n",
        api.url(),
    ))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    let mut definition = include_str!("kubernetes.yaml")
        .replace("${env:DRASI_KUBECONFIG}", &path.to_string_lossy())
        .replace("${env:DRASI_KUBERNETES_CONTEXT}", "explicit-test")
        .replace("port: 8080", &format!("port: {port}"));
    if extra_objects > 0 {
        definition = definition.replace(
            "MATCH (c:ConfigMap) RETURN c.name AS name, c.data AS data",
            "MATCH (c:ConfigMap) RETURN count(c) AS count",
        );
    }
    let initial = if late {
        definition
            .split_once("continuousModels:")
            .context("source-only definition")?
            .0
    } else {
        &definition
    };
    let core = instance(initial, directory).await?;
    let run = async {
        let started = core.start().await;
        if extra_objects > 0 {
            // A live suffix that overflows before the first cut fails the
            // subscriber's start as retryable; reconciliation reads a new
            // starting state within the same bounds.
            if let Err(error) = started {
                let error = format!("{error:#}");
                anyhow::ensure!(
                    error.contains("the next start reads a new starting state"),
                    "unexpected startup failure: {error}"
                );
            }
        } else {
            started?;
        }
        if late {
            api.wait_for_watches(2).await;
            core.apply_definition(
                &GraphDefinition::from_yaml(&definition)?,
                ApplyOptions::default(),
            )
            .await?;
        }
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        let url = format!("http://127.0.0.1:{port}/api/queries/settings/snapshot");
        let expected = |greeting: &str, count: usize| {
            if extra_objects > 0 {
                json!([{"count": count}])
            } else if count == 0 {
                json!([])
            } else {
                json!([{"name":"settings","data":{"greeting":greeting}}])
            }
        };
        reconciled(
            &core,
            rows_match(&client, &url, expected("hello", extra_objects + 1)),
        )
        .await?;
        api.apply(configmap("goodbye"));
        rows_match(&client, &url, expected("goodbye", extra_objects + 1)).await?;
        api.delete("ConfigMap", Some(NAMESPACE), "settings");
        rows_match(&client, &url, expected("", extra_objects)).await?;
        let response = client
            .get(format!("http://127.0.0.1:{port}/api/queries"))
            .send()
            .await?
            .error_for_status()?;
        let body: Value = response.json().await?;
        anyhow::ensure!(
            body["queries"][0]["name"] == "settings",
            "generic input alias was not bound: {body}"
        );
        Result::<()>::Ok(())
    }
    .await;
    let shutdown = core.shutdown().await;
    run?;
    shutdown?;
    api.wait_for_closed_watches().await;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn static_pipeline_current_thread() -> Result<()> {
    pipeline(None, false, 0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn static_pipeline_multi_thread() -> Result<()> {
    pipeline(None, false, 0).await
}

#[tokio::test(flavor = "current_thread")]
async fn late_query_current_thread() -> Result<()> {
    pipeline(None, true, 0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_query_multi_thread() -> Result<()> {
    pipeline(None, true, 0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_state_larger_than_output_and_live_pipe_buffers() -> Result<()> {
    pipeline(None, false, 4096).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires rebuilt dynamic libraries and DRASI_KUBERNETES_PLUGIN_DIR"]
async fn loaded_pipeline_current_thread() -> Result<()> {
    let directory =
        std::env::var_os("DRASI_KUBERNETES_PLUGIN_DIR").context("DRASI_KUBERNETES_PLUGIN_DIR")?;
    pipeline(Some(Path::new(&directory)), false, 0).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires rebuilt dynamic libraries and DRASI_KUBERNETES_PLUGIN_DIR"]
async fn loaded_pipeline_multi_thread() -> Result<()> {
    let directory =
        std::env::var_os("DRASI_KUBERNETES_PLUGIN_DIR").context("DRASI_KUBERNETES_PLUGIN_DIR")?;
    pipeline(Some(Path::new(&directory)), false, 0).await
}
