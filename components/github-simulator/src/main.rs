// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `drasi-github-simulator [CONFIG.json]`: serves a simulated GitHub on a
//! loopback port and prints `{"apiUrl": ..., "controlUrl": ...}` as its first
//! line of output.

use anyhow::{bail, Context, Result};
use drasi_github_simulator::{Config, Simulator};
use std::io::Write;

const USAGE: &str = "usage: drasi-github-simulator [CONFIG.json]
       drasi-github-simulator --check-config CONFIG.json

Serves GitHub's REST subset and a control API on a loopback port, and prints
{\"apiUrl\": ..., \"controlUrl\": ...} as the first line of output. Without a
configuration it starts empty on an ephemeral port, with user octocat and the
API token sim-token. Nothing is delivered until the control API asks; see
README.md in components/github-simulator. Never give it real credentials.";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, check) = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            return say(USAGE);
        }
        [flag] if flag == "--version" => {
            return say(&format!(
                "drasi-github-simulator {}",
                env!("CARGO_PKG_VERSION")
            ));
        }
        [] => (None, false),
        [path] if !path.starts_with('-') => (Some(path), false),
        [flag, path] if flag == "--check-config" => (Some(path), true),
        _ => bail!("{USAGE}"),
    };
    let config = match path {
        Some(path) => Config::from_json(
            &std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?,
        )?,
        None => Config::default(),
    };
    if check {
        return say("the configuration is valid");
    }
    let simulator = Simulator::start(config).await?;
    say(
        &serde_json::json!({"apiUrl": simulator.api_url(), "controlUrl": simulator.control_url()})
            .to_string(),
    )?;
    stopped().await;
    Ok(())
}

/// Writes `line` to standard output at once.
fn say(line: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(())
}

/// Resolves on Ctrl-C, or SIGTERM where there is one.
async fn stopped() {
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
