// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A local GitHub simulator for tests and demos of Drasi applications.
//!
//! It serves the REST subset of `drasi-github-common`'s
//! [`FakeGitHub`](drasi_github_common::testing::FakeGitHub) on a loopback
//! port, beside a control API (`/control/...`) that drives it:
//!
//! - **Scenarios.** Issues, pull requests, labels, reviews, comments, check
//!   runs, statuses, workflow runs, workflows, default branches and pushes;
//!   every change queues the webhook deliveries GitHub would send.
//! - **Webhooks.** Each queued delivery is signed (`X-Hub-Signature-256`) and
//!   sent only when the operator asks: all pending or one at a time; held,
//!   released, dropped, replayed with the same or a new GUID, or failed
//!   before it reaches the receiver. Every attempt is recorded in its
//!   webhook's delivery log, which the REST API serves.
//! - **Faults.** Transport faults before or after a request's effect (a lost
//!   answer, a dropped connection, a malformed body, a delay), answers held
//!   on a chosen route, and records hidden from list reads.
//! - **State.** A snapshot of everything.
//!
//! Nothing happens on its own: there are no workers and no automatic
//! deliveries. See `README.md`.
#![warn(unreachable_pub)]
// No panics in library code (see the root AGENTS.md); test code is exempt.
#![cfg_attr(
    not(test),
    warn(
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented,
        clippy::undocumented_unsafe_blocks,
        clippy::print_stderr
    )
)]

mod config;
mod control;
mod webhooks;

pub use config::{
    AppConfig, Config, HookConfig, InstallationConfig, RepositoryConfig, WebhookConfig,
    WorkflowConfig,
};

use anyhow::{Context, Result};
use drasi_github_common::testing::FakeGitHub;
use std::{
    collections::BTreeMap,
    sync::{atomic::AtomicU64, Arc, OnceLock, Weak},
    time::Duration,
};

/// What the control API shares.
pub(crate) struct Shared {
    pub(crate) config: Config,
    fake: OnceLock<Weak<FakeGitHub>>,
    pub(crate) queue: tokio::sync::Mutex<webhooks::Queue>,
    pub(crate) http: reqwest::Client,
    /// Holds armed through the control API, by ID: method, path, release.
    pub(crate) holds: tokio::sync::Mutex<BTreeMap<u64, (String, String, Arc<tokio::sync::Notify>)>>,
    pub(crate) next_hold: AtomicU64,
}

impl Shared {
    /// The fake, while the simulator runs.
    pub(crate) fn fake(&self) -> Result<Arc<FakeGitHub>, webhooks::Refusal> {
        self.fake
            .get()
            .and_then(Weak::upgrade)
            .ok_or(webhooks::Refusal::Stopped)
    }
}

/// A running simulator. Dropping it stops it.
pub struct Simulator {
    fake: Arc<FakeGitHub>,
    api_url: String,
}

impl Simulator {
    /// Starts a simulator with `config`.
    ///
    /// # Errors
    ///
    /// Returns an error if the configuration is invalid or the address cannot
    /// be bound.
    pub async fn start(config: Config) -> Result<Self> {
        config.validate()?;
        let listener = tokio::net::TcpListener::bind(config.listen)
            .await
            .with_context(|| format!("cannot listen on {}", config.listen))?;
        let address = listener.local_addr()?;
        let http = drasi_http_common::client::builder()?
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let shared = Arc::new(Shared {
            config: config.clone(),
            fake: OnceLock::new(),
            queue: tokio::sync::Mutex::default(),
            http,
            holds: tokio::sync::Mutex::default(),
            next_hold: AtomicU64::new(0),
        });
        let fake = Arc::new(FakeGitHub::serve(listener, control::router(shared.clone())));
        let _ = shared.fake.set(Arc::downgrade(&fake));
        for repository in &config.repositories {
            fake.add_repository(&repository.full_name);
            fake.set_default_branch(&repository.full_name, &repository.default_branch);
            for workflow in &repository.workflows {
                let inputs: Vec<&str> = workflow.inputs.iter().map(String::as_str).collect();
                fake.add_workflow(&repository.full_name, &workflow.file, &inputs);
            }
        }
        for (token, login) in &config.tokens {
            if let Some(user) = config.user(login) {
                fake.add_token(token, user);
            }
        }
        if let Some(app) = &config.app {
            fake.with_app(&app.private_key()?);
            fake.with_app_id(app.id);
            for installation in &app.installations {
                let repositories: Option<Vec<&str>> = installation
                    .repositories
                    .as_ref()
                    .map(|names| names.iter().map(String::as_str).collect());
                fake.install(&installation.owner, repositories.as_deref());
            }
        }
        fake.summarize_task_names(config.task_name.as_deref());
        Ok(Self {
            fake,
            api_url: format!("http://{address}/"),
        })
    }

    /// The REST API's base URL, ending in `/`.
    pub fn api_url(&self) -> &str {
        &self.api_url
    }

    /// The control API's base URL, ending in `/`.
    pub fn control_url(&self) -> String {
        format!("{}control/", self.api_url)
    }

    /// The fake behind the simulator, for a Rust test that links this crate.
    pub fn fake(&self) -> &FakeGitHub {
        &self.fake
    }
}
