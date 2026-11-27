// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `DRASI_PLUGIN_WORKERS` variables override a definition's I/O worker
//! request when it is exported. This target changes the process environment,
//! so it is a separate test binary with a single test.

use drasi_computation_contracts::ImplementationIdentity;
use drasi_computation_plugin_sdk::{
    io_runtime::{io_workers_variable, IO_WORKERS_VARIABLE},
    metadata::ProviderFactoryMetadata,
    ConfigDefinition, ExportedPlugin, PluginDefinition, ProviderCategory, ProviderCreateRequest,
    ProviderFactory, SecretStore, SecretStoreFactory,
};
use std::{num::NonZeroUsize, sync::Arc};

struct Factory;
impl SecretStoreFactory for Factory {
    fn metadata(&self) -> ProviderFactoryMetadata {
        ProviderFactoryMetadata::new(
            ImplementationIdentity::try_new("test/io-workers", "1").expect("identity"),
            ProviderCategory::SecretStore,
            1,
            &ConfigDefinition::try_new([]).expect("configuration"),
        )
    }
    fn create(&self, _: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        anyhow::bail!("not constructed")
    }
}

const PLUGIN: &str = "drasi-io-workers.test";

fn exported(requested: Option<usize>) -> anyhow::Result<usize> {
    let definition = PluginDefinition::new_with_providers(
        PLUGIN,
        "1",
        vec![ProviderFactory::SecretStore(Arc::new(Factory))],
    )?;
    let definition = match requested.and_then(NonZeroUsize::new) {
        Some(workers) => definition.with_io_workers(workers)?,
        None => definition,
    };
    Ok(ExportedPlugin::new(definition)?.io_workers().get())
}

#[test]
fn the_plugin_variable_beats_the_global_variable_beats_the_definition() -> anyhow::Result<()> {
    let own = io_workers_variable(PLUGIN);
    assert_eq!(own, "DRASI_PLUGIN_WORKERS_DRASI_IO_WORKERS_TEST");
    std::env::remove_var(&own);
    std::env::remove_var(IO_WORKERS_VARIABLE);
    assert_eq!(exported(None)?, 1);
    assert_eq!(exported(Some(5))?, 5);

    std::env::set_var(IO_WORKERS_VARIABLE, "2");
    assert_eq!(exported(Some(5))?, 2);
    std::env::set_var(&own, "3");
    assert_eq!(exported(Some(5))?, 3);

    std::env::set_var(&own, "0");
    assert_eq!(exported(Some(5))?, 2);
    std::env::set_var(IO_WORKERS_VARIABLE, "many");
    assert_eq!(exported(Some(5))?, 5);
    std::env::set_var(IO_WORKERS_VARIABLE, "65");
    assert_eq!(exported(None)?, 1);

    std::env::remove_var(&own);
    std::env::remove_var(IO_WORKERS_VARIABLE);
    Ok(())
}
