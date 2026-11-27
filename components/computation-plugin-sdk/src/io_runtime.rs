// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The I/O runtime of a plugin.
//!
//! Plugin code drives its I/O (sockets, timers, `tokio::spawn`) on a
//! multi-thread Tokio runtime owned by the plugin's side of the ABI. The host
//! only polls operations and enters this runtime while it does. Each plugin
//! definition gets its own runtime, both when it is loaded as a library (its
//! own SDK copy) and when several plugins are linked statically into one
//! process (one shared SDK copy), so one plugin's worker count and I/O load do
//! not affect another's. A runtime is built on first use and kept for the
//! process lifetime, like the plugin code. Every export of the same plugin id
//! with the same worker count shares one runtime, so defining a plugin again
//! does not start more threads.
//!
//! The worker count is resolved once, when the plugin is exported. The first
//! of these that applies wins:
//!
//! 1. the plugin's own variable, [`io_workers_variable`]: `DRASI_PLUGIN_WORKERS_`
//!    followed by the plugin id in upper case, with every character other
//!    than an ASCII letter or digit replaced by `_`;
//! 2. [`IO_WORKERS_VARIABLE`] (`DRASI_PLUGIN_WORKERS`), for every plugin;
//! 3. [`PluginDefinition::with_io_workers`](crate::PluginDefinition::with_io_workers);
//! 4. [`DEFAULT_IO_WORKERS`].
//!
//! An environment value that is not an integer from 1 to [`MAX_IO_WORKERS`]
//! is ignored with a logged warning, and the next source applies.

use crate::transport::Failure;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

/// Worker threads of a plugin's I/O runtime when nothing else is configured.
pub const DEFAULT_IO_WORKERS: NonZeroUsize = NonZeroUsize::MIN;
/// The most worker threads one plugin's I/O runtime may have.
pub const MAX_IO_WORKERS: usize = 64;
/// Sets the I/O worker count of every plugin without its own variable.
pub const IO_WORKERS_VARIABLE: &str = "DRASI_PLUGIN_WORKERS";

/// The variable that sets the I/O worker count of the plugin with this id.
pub fn io_workers_variable(plugin_id: &str) -> String {
    let suffix: String = plugin_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{IO_WORKERS_VARIABLE}_{suffix}")
}

/// Resolves a plugin's worker count from `variable` lookups and the
/// definition's request, in the order the module documents.
pub(crate) fn resolve_io_workers(
    plugin_id: &str,
    requested: Option<NonZeroUsize>,
    variable: impl Fn(&str) -> Option<OsString>,
) -> NonZeroUsize {
    [
        io_workers_variable(plugin_id),
        IO_WORKERS_VARIABLE.to_owned(),
    ]
    .iter()
    .find_map(|name| {
        let value = variable(name)?;
        let workers = value
            .to_str()
            .and_then(|value| value.trim().parse::<NonZeroUsize>().ok())
            .filter(|workers| workers.get() <= MAX_IO_WORKERS);
        if workers.is_none() {
            log::warn!(
                "ignoring {name}={value:?} for plugin {plugin_id}: expected an integer \
                     from 1 to {MAX_IO_WORKERS}"
            );
        }
        workers
    })
    .or(requested)
    .unwrap_or(DEFAULT_IO_WORKERS)
}

/// The I/O runtime of one plugin definition, built on first use.
pub(crate) struct PluginIo {
    plugin: Arc<str>,
    workers: NonZeroUsize,
    runtime: OnceLock<Result<Arc<tokio::runtime::Runtime>, String>>,
}

impl PluginIo {
    pub(crate) fn new(plugin: Arc<str>, workers: NonZeroUsize) -> Self {
        Self {
            plugin,
            workers,
            runtime: OnceLock::new(),
        }
    }

    pub(crate) fn workers(&self) -> NonZeroUsize {
        self.workers
    }

    pub(crate) fn runtime(&self) -> Result<Arc<tokio::runtime::Runtime>, Failure> {
        self.runtime
            .get_or_init(|| shared_runtime(&self.plugin, self.workers))
            .clone()
            .map_err(Failure::failed)
    }
}

fn shared_runtime(
    plugin: &str,
    workers: NonZeroUsize,
) -> Result<Arc<tokio::runtime::Runtime>, String> {
    // Runtimes are never dropped: operations, spawned tasks and the plugin
    // code that created them live for the process lifetime.
    static RUNTIMES: Mutex<BTreeMap<(String, usize), Arc<tokio::runtime::Runtime>>> =
        Mutex::new(BTreeMap::new());
    let mut runtimes = RUNTIMES.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (plugin.to_owned(), workers.get());
    if let Some(runtime) = runtimes.get(&key) {
        return Ok(runtime.clone());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers.get())
        .thread_name("drasi-native-plugin-io")
        .enable_all()
        .build()
        .map(Arc::new)
        .map_err(|error| format!("plugin {plugin} I/O runtime: {error}"))?;
    runtimes.insert(key, runtime.clone());
    Ok(runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workers(count: usize) -> NonZeroUsize {
        NonZeroUsize::new(count).unwrap()
    }

    #[test]
    fn the_plugin_variable_is_derived_from_the_plugin_id() {
        assert_eq!(
            io_workers_variable("drasi-computation.sink/log2"),
            "DRASI_PLUGIN_WORKERS_DRASI_COMPUTATION_SINK_LOG2"
        );
    }

    fn lookup<'a>(values: &'a [(String, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            values
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn the_plugin_variable_beats_the_global_variable_beats_the_definition() {
        let plugin = "drasi-io-test";
        let own = io_workers_variable(plugin);
        let global = IO_WORKERS_VARIABLE.to_owned();
        let both = [(own, "3"), (global.clone(), "2")];
        assert_eq!(
            resolve_io_workers(plugin, Some(workers(5)), lookup(&both)),
            workers(3)
        );
        let only_global = [(global, "2")];
        assert_eq!(
            resolve_io_workers(plugin, Some(workers(5)), lookup(&only_global)),
            workers(2)
        );
        assert_eq!(
            resolve_io_workers(plugin, Some(workers(5)), lookup(&[])),
            workers(5)
        );
        assert_eq!(
            resolve_io_workers(plugin, None, lookup(&[])),
            DEFAULT_IO_WORKERS
        );
    }

    #[test]
    fn invalid_variables_are_ignored_in_favour_of_the_next_source() {
        let plugin = "drasi-io-test";
        let own = io_workers_variable(plugin);
        for invalid in ["0", "-1", "many", "", "65"] {
            let values = [
                (own.clone(), invalid),
                (IO_WORKERS_VARIABLE.to_owned(), " 4 "),
            ];
            assert_eq!(
                resolve_io_workers(plugin, None, lookup(&values)),
                workers(4)
            );
            let values = [(own.clone(), invalid)];
            assert_eq!(
                resolve_io_workers(plugin, Some(workers(2)), lookup(&values)),
                workers(2)
            );
        }
        let largest = MAX_IO_WORKERS.to_string();
        let values = [(own, largest.as_str())];
        assert_eq!(
            resolve_io_workers(plugin, None, lookup(&values)),
            workers(MAX_IO_WORKERS)
        );
    }

    #[test]
    fn each_plugin_runtime_has_its_worker_count_and_is_shared_by_its_exports() {
        let first = PluginIo::new("drasi-io-first".into(), workers(3));
        let again = PluginIo::new("drasi-io-first".into(), workers(3));
        let other = PluginIo::new("drasi-io-other".into(), workers(2));
        let runtime = first.runtime().unwrap();
        assert_eq!(runtime.metrics().num_workers(), 3);
        assert!(Arc::ptr_eq(&runtime, &again.runtime().unwrap()));
        let other = other.runtime().unwrap();
        assert_eq!(other.metrics().num_workers(), 2);
        assert!(!Arc::ptr_eq(&runtime, &other));
    }
}
