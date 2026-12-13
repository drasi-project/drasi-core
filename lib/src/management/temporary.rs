// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The instance's temporary content (3.7, 8.1): a new subdirectory of the
//! directory the program gave, holding one subdirectory for each `temporary`
//! store, removed at shutdown.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use anyhow::Context;
use drasi_contracts::resources::ProviderReference;

use crate::definition::{ProviderRegistry, ProviderSection};
use crate::graph::{ConfigurationValue, ResourceEntry, ResourceId};

/// This run's area of the temporary directory. It is created on first use.
#[derive(Debug)]
pub(crate) struct TemporaryArea {
    directory: PathBuf,
    run: PathBuf,
    removed: AtomicBool,
}

impl TemporaryArea {
    pub(crate) fn new(directory: &Path) -> Arc<Self> {
        Arc::new(Self {
            directory: directory.to_path_buf(),
            run: directory.join(format!("drasi-{}", uuid::Uuid::new_v4())),
            removed: AtomicBool::new(false),
        })
    }

    /// The directory the program gave.
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    /// The private location of the store of `resource`, created empty the
    /// first time it is asked for in this run.
    pub(crate) fn store(&self, resource: &ResourceId) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(
            !self.removed.load(Ordering::Acquire),
            "the instance's temporary content was removed at shutdown"
        );
        let name: String = resource
            .as_str()
            .chars()
            .map(|character| match character {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => character,
                _ => '_',
            })
            .collect();
        let path = self.run.join("stores").join(name);
        std::fs::create_dir_all(&path)
            .with_context(|| format!("cannot create the temporary location {}", path.display()))?;
        Ok(path)
    }

    /// Removes this run's temporary content.
    pub(crate) fn remove(&self) -> anyhow::Result<()> {
        self.removed.store(true, Ordering::Release);
        match std::fs::remove_dir_all(&self.run) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(anyhow::Error::new(error).context(format!(
                "cannot remove the temporary content {}",
                self.run.display()
            ))),
        }
    }
}

impl Drop for TemporaryArea {
    fn drop(&mut self) {
        if !self.removed.load(Ordering::Acquire) {
            if let Err(error) = self.remove() {
                log::warn!("{error:#}");
            }
        }
    }
}

/// What DrasiLib needs to give a `temporary` store its location when the
/// store is constructed.
#[derive(Clone)]
pub(crate) struct TemporaryStores {
    pub(crate) area: Option<Arc<TemporaryArea>>,
    pub(crate) providers: ProviderRegistry,
}

impl TemporaryStores {
    /// `entry` with the location setting of a temporary store filled with
    /// its private location; any other entry unchanged.
    pub(crate) fn fill(
        &self,
        resource: &ResourceId,
        entry: &ResourceEntry,
    ) -> anyhow::Result<ResourceEntry> {
        let ResourceEntry::Indexes {
            provider,
            implementation,
            configuration_version,
            temporary: true,
        } = entry
        else {
            return Ok(entry.clone());
        };
        let area = self.area.as_ref().with_context(|| {
            format!(
                "store {resource} is temporary and needs the instance's temporary directory, which the program did not give (`with_temporary_directory`)"
            )
        })?;
        let ProviderReference::Factory(selector) = provider else {
            anyhow::bail!("temporary store {resource} is not built by a provider factory");
        };
        let descriptor = self
            .providers
            .descriptors()
            .into_iter()
            .find(|descriptor| {
                descriptor.section == ProviderSection::Storage
                    && descriptor.implementation.name.as_ref() == selector.kind
                    && selector
                        .version
                        .as_deref()
                        .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
            })
            .with_context(|| {
                format!(
                    "the provider of temporary store {resource}, kind `{}`, is not in the provider registry",
                    selector.kind
                )
            })?;
        let key = descriptor.location_setting().with_context(|| {
            format!(
                "kind `{}` marks no location setting, so store {resource} cannot be temporary",
                selector.kind
            )
        })?;
        let path = area.store(resource)?;
        let path = path
            .to_str()
            .with_context(|| format!("temporary location {} is not UTF-8", path.display()))?;
        let mut selector = selector.clone();
        selector.configuration.insert(
            Arc::from(key),
            ConfigurationValue::Literal(serde_json::Value::from(path)),
        );
        Ok(ResourceEntry::Indexes {
            provider: ProviderReference::Factory(selector),
            implementation: implementation.clone(),
            configuration_version: *configuration_version,
            temporary: true,
        })
    }
}
