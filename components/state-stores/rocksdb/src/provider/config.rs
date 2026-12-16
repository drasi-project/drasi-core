// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `drasi.state-store/rocksdb` configuration: its published schema and
//! the parsed settings.

use std::path::{Component, Path, PathBuf};

use drasi_contracts::{ChangeClass, ConfigurationRefusal};
use drasi_plugin_sdk::config::{Field, Schema, ValueType};
use serde_json::Value;

/// The published configuration schema.
pub(super) fn definition() -> Schema {
    Schema::new([
        Field::new(
            "path",
            ValueType::String,
            false,
            "Directory of the RocksDB databases, relative to the host's storage directory for \
             this provider. Parent-directory components are refused. DrasiLib fills it for a \
             temporary store.",
        )
        .default(Value::from("."))
        .location(),
        Field::new(
            "enableArchive",
            ValueType::Boolean,
            false,
            "Keep the archive index for point-in-time queries.",
        )
        .default(Value::from(false)),
        Field::new(
            "directIo",
            ValueType::Boolean,
            false,
            "Use direct I/O for reads and flushes (recommended for SSDs).",
        )
        .default(Value::from(false))
        .change(ChangeClass::Runtime),
        Field::new(
            "memoryBudgetBytes",
            ValueType::Integer,
            false,
            "Combined capacity for cached blocks and memtable reservations of this provider, in \
             bytes; half becomes the memtable budget.",
        )
        .default_description("the host's shared RocksDB memory budget")
        .minimum(1024 * 1024)
        .change(ChangeClass::Runtime),
        Field::new(
            "syncWrites",
            ValueType::Boolean,
            false,
            "Sync the write-ahead log before each commit returns, so acknowledged data survives \
             an operating-system crash or power loss. Either way the provider declares one \
             `persistence`: surviving a process restart.",
        )
        .default(Value::from(false))
        .change(ChangeClass::Runtime),
    ])
}

/// One store's settings, parsed from a configuration the Host has checked
/// against [`definition`].
pub(super) struct RocksDbStateStoreConfig {
    /// The root of the store's databases, before it is resolved against the
    /// Host's storage directory.
    pub(super) path: PathBuf,
    pub(super) enable_archive: bool,
    pub(super) direct_io: bool,
    pub(super) sync_writes: bool,
    /// The store's own memory budget; `None` shares the factory's.
    pub(super) memory_budget_bytes: Option<usize>,
}

impl RocksDbStateStoreConfig {
    /// Parses `configuration`, adding the rules the schema cannot express:
    /// `path` is not blank and has no parent-directory component. Pure.
    ///
    /// # Errors
    ///
    /// A [`ConfigurationRefusal`] naming the setting.
    pub(super) fn parse(configuration: &Value) -> anyhow::Result<Self> {
        let path = configuration
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or(".");
        ConfigurationRefusal::ensure(
            !path.trim().is_empty(),
            "path",
            "RocksDB index 'path' must not be empty",
        )?;
        ConfigurationRefusal::ensure(
            !Path::new(path)
                .components()
                .any(|component| matches!(component, Component::ParentDir)),
            "path",
            "RocksDB index 'path' must not contain parent directory ('..') components",
        )?;
        let flag = |key: &str| {
            configuration
                .get(key)
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let memory_budget_bytes = configuration
            .get("memoryBudgetBytes")
            .and_then(Value::as_u64)
            .map(|bytes| {
                usize::try_from(bytes).map_err(|_| {
                    ConfigurationRefusal::at(
                        "memoryBudgetBytes",
                        "memoryBudgetBytes does not fit this platform's address space",
                    )
                })
            })
            .transpose()?;
        Ok(Self {
            path: PathBuf::from(path),
            enable_archive: flag("enableArchive"),
            direct_io: flag("directIo"),
            sync_writes: flag("syncWrites"),
            memory_budget_bytes,
        })
    }
}
