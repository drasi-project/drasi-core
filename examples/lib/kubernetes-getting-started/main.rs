// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

use anyhow::{Context, Result};
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::DrasiLib;
use std::path::Path;

fn plugins(directory: Option<&Path>) -> Result<PluginRegistry> {
    let mut registry = PluginRegistry::new();
    if let Some(directory) = directory {
        for package in [
            "drasi_source_kubernetes",
            "drasi_bootstrap_provider_kubernetes",
            "drasi_reaction_dashboard",
        ] {
            let path = directory.join(format!(
                "{}{package}{}",
                std::env::consts::DLL_PREFIX,
                std::env::consts::DLL_SUFFIX,
            ));
            registry.register_plugin(drasi_host_sdk::plugins::load(&path)?)?;
        }
    } else {
        for definition in [
            drasi_source_kubernetes::plugin()?,
            drasi_bootstrap_provider_kubernetes::plugin()?,
            drasi_reaction_dashboard::plugin()?,
        ] {
            registry.register_plugin(PluginLibrary::from_definition(definition)?)?;
        }
    }
    for definition in [
        drasi_continuous_model_query::plugin()?,
        drasi_reaction_log::plugin()?,
    ] {
        registry.register_plugin(PluginLibrary::from_definition(definition)?)?;
    }
    Ok(registry)
}

async fn instance(definition: &str, directory: Option<&Path>) -> Result<DrasiLib> {
    Ok(DrasiLib::builder()
        .with_id("kubernetes-example")
        .with_plugins(&plugins(directory)?)
        .with_definition_yaml(definition)
        .build()
        .await?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let _logging = drasi_lib::init_default_subscriber()?;
    let mut args = std::env::args_os().skip(1);
    let definition = args.next().context(
        "usage: kubernetes-getting-started <definition.yaml> [trusted-plugin-directory]",
    )?;
    let directory = args.next().map(std::path::PathBuf::from);
    anyhow::ensure!(args.next().is_none(), "unexpected extra argument");
    let definition = std::fs::read_to_string(definition)?;
    let core = instance(&definition, directory.as_deref()).await?;
    let run = async {
        core.start().await?;
        tokio::signal::ctrl_c().await?;
        Result::<()>::Ok(())
    }
    .await;
    let shutdown = core.shutdown().await;
    if let Err(error) = &shutdown {
        log_shutdown_failure(error);
    }
    run?;
    shutdown?;
    Ok(())
}

fn log_shutdown_failure(error: &drasi_lib::DrasiError) {
    eprintln!("Kubernetes example shutdown failed: {error:#}");
}

#[cfg(test)]
mod tests;
