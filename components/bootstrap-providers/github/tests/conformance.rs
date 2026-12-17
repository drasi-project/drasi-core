// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The actual paired factory and source, using only their public SDK APIs.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_bootstrap_provider_github::coordinated_factory;
use drasi_github_common::{
    model,
    testing::{self, FakeGitHub, User},
};
use drasi_plugin_sdk::contracts::{BootstrapLabels, ComponentId, GraphChangeCodec};
use drasi_plugin_sdk::lifecycle::{DisposeReason, StateIntent, StopMode};
use drasi_plugin_sdk::testing::{
    contexts, create_request, network::free_port, Offer, PairedBootstrapConformance,
    SnapshotExpectation, SourceProbe, TestSourceProgress,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    wire::Scope, Component, ControlSender, Factory, ServiceBindings, SourceBootstrapLiveProgress,
    SourceBootstrapProgress,
};
use drasi_source_github::GitHubSourceFactory;
use serde_json::{json, Value};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::time::timeout;
use uuid::Uuid;

const SOURCE: &str = "70e337a1-4f44-5f7b-b47e-7452e3c9c2ed";
const GRAPH: &str = "github-bootstrap-tests";
const REPO: &str = "acme/widgets";
const SECRET: &str = "bootstrap-conformance-secret";
const WAIT: Duration = Duration::from_secs(10);

fn client() -> Result<reqwest::Client> {
    Ok(drasi_http_common::client::builder()?.build()?)
}

struct Probe {
    fake: Arc<FakeGitHub>,
}

impl Probe {
    fn issue_delivery(&self) -> model::Delivery {
        let user = User::new(1, "octocat");
        let issue = self.fake.open_issue(REPO, "offered", &user);
        let payload = self
            .fake
            .payload(REPO, Some("opened"), &user, json!({"issue": issue}));
        model::Delivery {
            id: Uuid::new_v4().to_string(),
            event: "issues".into(),
            delivered_at: "2026-01-01T00:00:00Z".into(),
            payload,
        }
    }

    async fn deliver(&self, configuration: &Value, delivery: &model::Delivery) -> Result<Offer> {
        let (headers, body) =
            testing::signed_delivery(SECRET, &delivery.event, &delivery.id, &delivery.payload);
        let mut request = client()?
            .post(format!(
                "http://127.0.0.1:{}/webhook",
                configuration["port"]
            ))
            .body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        Ok(if request.send().await?.status().is_success() {
            Offer::Accepted
        } else {
            Offer::Refused
        })
    }
}

#[async_trait]
impl SourceProbe for Probe {
    async fn offer(&self, configuration: &Value) -> Result<Offer> {
        self.deliver(configuration, &self.issue_delivery()).await
    }
}

/// Expect the complete fixture model independently of the snapshot being tested,
/// and consume its live changes before stopping and reopening the journal.
async fn seed(configuration: &Value, probe: &Probe) -> Result<usize> {
    let delivery = probe.issue_delivery();
    let repository = model::repository(&delivery.payload["repository"])
        .context("the fixture repository has a domain model")?;
    let issue = model::issue(&repository.facts.repository, &delivery.payload["issue"])
        .context("the fixture issue has a domain model")?;
    let event = model::event(&delivery).context("an issue delivery has an event model")?;
    let expected = [
        repository.elements,
        repository.shared,
        issue.elements,
        issue.shared,
        event.elements,
        event.shared,
    ]
    .into_iter()
    .flatten()
    .map(|element| element.id)
    .collect::<BTreeSet<_>>();
    let id = ComponentId::try_new(SOURCE)?;
    let port = TestSourceProgress::port_view(GRAPH, &id);
    let mut request = create_request(&GitHubSourceFactory, &id, configuration.clone());
    request.scope = Some(Scope {
        instance_id: "bootstrap-tests".into(),
        graph_id: GRAPH.into(),
        generation: 1,
    });
    let coordinator = GitHubSourceFactory
        .bootstrap_coordination()
        .context("the source coordinates paired bootstrap")?
        .create_bootstrap_coordinator(&request, SourceBootstrapProgress::Single(port.view()))?;
    let created = coordinator.create_source(
        &request,
        ControlSender::default(),
        SourceBootstrapLiveProgress::Single(port.view()),
        ServiceBindings::none(),
    )?;
    let Component::Source(mut source) = created.component else {
        anyhow::bail!("the coordinator must create a source");
    };
    source.initialize(&contexts::initialize()).await?;
    source.start(&mut contexts::start()).await?;
    assert_eq!(
        probe.deliver(configuration, &delivery).await?,
        Offer::Accepted
    );
    timeout(WAIT, async {
        let mut seen = BTreeSet::new();
        loop {
            let output = source.next().await?.context("the journal stays live")?;
            for change in GraphChangeCodec::decode_changes(&output.envelope)? {
                match change {
                    SourceChange::Insert { element } | SourceChange::Replace { element } => {
                        seen.insert(element.metadata().reference.element_id.to_string());
                    }
                    SourceChange::Delete { metadata } => {
                        seen.remove(metadata.reference.element_id.as_ref());
                    }
                    _ => anyhow::bail!("the fixture emits graph changes only"),
                }
            }
            if expected.is_subset(&seen) {
                assert_eq!(seen, expected);
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await??;
    source.stop(&contexts::stop(StopMode::Drain)).await?;

    source
        .dispose(&contexts::dispose(
            DisposeReason::Shutdown,
            StateIntent::Preserve,
            1,
        )?)
        .await?;
    coordinator.stop().await?;
    Ok(expected.len())
}

async fn conformance() -> Result<()> {
    let fake = Arc::new(FakeGitHub::start().await);
    fake.add_repository(REPO);
    let dir = tempfile::tempdir()?;
    let configuration = json!({
        "stream": "github/out",
        "path": dir.path().join("github.redb"),
        "repositories": [REPO],
        "apiUrl": fake.api_url(),
        "webhookSecret": SECRET,
        "token": testing::TOKEN,
        "port": free_port(),
        "readOnStart": false,
        "requestTimeoutMs": 5000,
    });
    let factory = coordinated_factory();
    let suite = PairedBootstrapConformance::new(&factory, &GitHubSourceFactory, SOURCE)?;
    suite.declaration(&configuration).await?;
    suite.coordinator_rules(&configuration).await?;
    let probe = Probe { fake };
    let records = seed(&configuration, &probe).await?;
    suite
        .session(
            &configuration,
            &[
                SnapshotExpectation {
                    labels: None,
                    records,
                },
                SnapshotExpectation {
                    labels: Some(BootstrapLabels::new(["Issue"], Vec::<String>::new())?),
                    records: 1,
                },
            ],
        )
        .await?;
    suite.handover(&configuration, &probe).await
}

#[tokio::test]
async fn conformance_current_thread() -> Result<()> {
    conformance().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conformance_multi_thread() -> Result<()> {
    conformance().await
}
