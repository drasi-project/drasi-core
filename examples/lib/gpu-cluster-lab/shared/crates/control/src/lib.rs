// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The GPU Cluster Lab's control service: commands on the lab database, the
//! evaluation of the graph's placement proposals, scenario loads and
//! readiness.

pub mod db;
pub mod number;
pub mod proposal;
pub mod readiness;

pub async fn shutdown_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            signal = tokio::signal::ctrl_c() => signal?,
            signal = terminate.recv() => anyhow::ensure!(signal.is_some(), "termination signal stream closed"),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}
