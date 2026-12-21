// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A Source -> Query -> Reaction pipeline written in code with the plugins'
//! settings structs: a counter source emitting the values 1 to 10, a query
//! keeping the even ones and a log reaction printing each change. The
//! plugins are linked statically and registered in one `PluginRegistry`.
//! Each struct is generated from its kind's configuration schema
//! (`drasi_plugin_sdk::settings`), with a field for each setting, so the
//! compiler checks names and types; DrasiLib checks the values against the
//! schema when it builds, as it checks a written definition.
//!
//! ```text
//! cargo run -p drasi-host-sdk --example settings_structs
//! ```

use std::time::Duration;

use anyhow::Result;
use drasi_continuous_model_query::settings::ContinuousQuery;
use drasi_host_sdk::{plugins::PluginLibrary, PluginRegistry};
use drasi_lib::DrasiLib;
use drasi_reaction_log::settings::{LogReaction, LogReactionFormat, LogReactionOutput};
use drasi_source_counter::settings::CounterSource;

#[tokio::main]
#[allow(clippy::print_stdout)]
async fn main() -> Result<()> {
    let mut plugins = PluginRegistry::new();
    for plugin in [
        drasi_source_counter::plugin()?,
        drasi_continuous_model_query::plugin()?,
        drasi_reaction_log::plugin()?,
    ] {
        plugins.register_plugin(PluginLibrary::from_definition(plugin)?)?;
    }

    let instance = DrasiLib::builder()
        .with_plugins(&plugins)
        .with_source(
            "numbers",
            CounterSource {
                count: 10,
                start: 1,
                interval_ms: 100,
                ..Default::default()
            },
        )
        .with_continuous_model(
            "evens",
            ContinuousQuery::new("MATCH (c:Counter) WHERE c.value % 2 = 0 RETURN c.value AS value")
                .input("numbers"),
        )
        .with_reaction(
            "printer",
            LogReaction {
                format: LogReactionFormat::Compact,
                output: LogReactionOutput::Stdout,
                ..Default::default()
            }
            .input("evens"),
        )
        .build()
        .await?;

    let run = async {
        instance.start().await?;
        println!("pipeline running for 2s");
        tokio::time::sleep(Duration::from_secs(2)).await;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = instance
        .shutdown()
        .await
        .result
        .map_err(anyhow::Error::from);
    match (run, shutdown) {
        (Ok(()), result) | (result, Ok(())) => result,
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("shutdown also failed: {cleanup}")))
        }
    }
}
