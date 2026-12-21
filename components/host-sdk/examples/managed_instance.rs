// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Open/restore managed definitions using a trusted, explicitly supplied native
//! plugin. Production hosts should verify artifacts with the Host SDK lifecycle
//! APIs before loading them. This example never downloads code.

use std::{path::Path, sync::Arc};

use anyhow::{Context, Result};
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_host_sdk::{plugins, PluginRegistry};
use drasi_lib::{management::DesiredInstance, DrasiLib};

#[tokio::main(flavor = "current_thread")]
#[allow(clippy::print_stdout)]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    anyhow::ensure!(args.len() == 5 || args.len() == 7,
        "usage: managed_instance <trusted-plugin-library> <database> <32-byte-key-file> <instance-id> [desired.json request-id]");
    let key = std::fs::read(&args[3]).context("read externally provisioned key")?;
    let key: [u8; 32] = key
        .try_into()
        .map_err(|_| anyhow::anyhow!("key file must contain exactly 32 bytes"))?;
    let store = Arc::new(RedbConfigurationStore::new(&args[2], key)?);
    let mut plugins = PluginRegistry::new();
    plugins.register_plugin(plugins::load(Path::new(&args[1]))?)?;
    let instance = DrasiLib::builder()
        .with_id(&args[4])
        .with_plugins(&plugins)
        .with_configuration_store(store)
        .build()
        .await?;
    let operation: Result<()> = async {
        if args.len() == 7 {
            let desired: DesiredInstance = serde_json::from_slice(&std::fs::read(&args[5])?)?;
            // The operations from the accepted configuration to `desired`.
            let current = instance.configuration()?;
            let operations = drasi_lib::management::configuration_change(
                &current,
                &desired,
                &args[6],
                &[],
                Vec::new(),
            )?
            .map(|change| change.operations)
            .unwrap_or_default();
            let receipt = instance
                .apply_operations(current.revision, &args[6], &operations, Vec::new())
                .await?;
            println!("{}", serde_json::to_string(&receipt)?);
        }
        let status = instance.reconcile_desired_state().await?;
        // Do not print configuration or arbitrary constructor errors: both can
        // contain credentials. Use privileged inspection APIs when needed.
        println!(
            "revision={} persistent={} converged={}",
            status.revision,
            status.persistent,
            status.converged()
        );
        Ok(())
    }
    .await;
    let shutdown = instance
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    match (operation, shutdown) {
        (Ok(()), result) | (result, Ok(())) => result,
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("shutdown also failed: {cleanup}")))
        }
    }
}
