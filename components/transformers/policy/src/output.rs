// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Snapshot publication of the current decision elements.

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::sync::RwLockExt;
use drasi_plugin_sdk::contracts::{
    ElementImage, GraphChangeCodec, GraphProducerIdentity, OutputCursor, OutputReadError,
    OutputSnapshot, SnapshotProvider,
};
use drasi_plugin_sdk::types::models::{Element, ElementReference};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock, Weak},
};

pub(crate) type Rows = HashMap<ElementReference, Element>;

struct Published {
    /// The output's position; `None` until the graph assigns its
    /// incarnation at start.
    cursor: Option<OutputCursor>,
    rows: Rows,
    running: bool,
    retired: bool,
}

pub(crate) struct Output {
    published: Arc<RwLock<Published>>,
    reader: Arc<Reader>,
}

const SNAPSHOT_STATE: &str = "policy snapshot state";

impl Output {
    pub(crate) fn new() -> Result<Self> {
        let published = Arc::new(RwLock::new(Published {
            cursor: None,
            rows: Rows::new(),
            running: false,
            retired: false,
        }));
        let reader = Arc::new(Reader(Arc::downgrade(&published)));
        Ok(Self { published, reader })
    }

    /// Names the output's numbering by `identity` from now on.
    pub(crate) fn set_identity(&self, identity: GraphProducerIdentity) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        let sequence = published.cursor.as_ref().map_or(0, OutputCursor::sequence);
        published.cursor = Some(OutputCursor::try_new(identity, sequence)?);
        Ok(())
    }

    pub(crate) fn reader(&self) -> Arc<dyn SnapshotProvider> {
        self.reader.clone()
    }

    pub(crate) fn set_running(&self, running: bool) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        anyhow::ensure!(!published.retired, "policy state has been deprovisioned");
        published.running = running;
        Ok(())
    }

    /// Applies one emitted envelope's row changes at `sequence`.
    pub(crate) fn publish(
        &self,
        changes: impl IntoIterator<Item = (ElementReference, Option<Element>)>,
        sequence: u64,
    ) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        anyhow::ensure!(
            published.running && !published.retired,
            "policy transformer is not accepting output"
        );
        for (reference, row) in changes {
            match row {
                Some(row) => published.rows.insert(reference, row),
                None => published.rows.remove(&reference),
            };
        }
        let cursor = published
            .cursor
            .as_ref()
            .context("the output has no incarnation before it starts")?
            .at_sequence(sequence);
        published.cursor = Some(cursor);
        Ok(())
    }

    pub(crate) fn retire(&self) -> Result<()> {
        let mut published = self.published.write_checked(SNAPSHOT_STATE)?;
        anyhow::ensure!(
            !published.running,
            "stop the policy transformer before removing its state"
        );
        published.retired = true;
        published.rows.clear();
        Ok(())
    }
}

struct Reader(Weak<RwLock<Published>>);

#[async_trait]
impl SnapshotProvider for Reader {
    async fn snapshot(&self) -> Result<OutputSnapshot, OutputReadError> {
        let published = self.0.upgrade().ok_or(OutputReadError::Retired)?;
        let (cursor, rows) = {
            let published = published
                .read_checked(SNAPSHOT_STATE)
                .map_err(|poisoned| OutputReadError::Failed(poisoned.into()))?;
            if published.retired {
                return Err(OutputReadError::Retired);
            }
            if !published.running {
                return Err(OutputReadError::NotReady(
                    "policy transformer is not running".into(),
                ));
            }
            (
                published.cursor.clone().ok_or_else(|| {
                    OutputReadError::NotReady(
                        "the output has no incarnation before it starts".into(),
                    )
                })?,
                published.rows.values().cloned().collect::<Vec<_>>(),
            )
        };
        let records = rows
            .into_iter()
            .map(|row| {
                let record = GraphChangeCodec::element_record(&ElementImage::try_from(row)?)?;
                Ok((record.identity().clone(), record))
            })
            .collect::<Result<_>>()
            .map_err(OutputReadError::Failed)?;
        let dataset = cursor.producer().component_id().to_string();
        OutputSnapshot::try_new(
            cursor,
            dataset,
            GraphChangeCodec::schema().descriptor().clone(),
            records,
        )
    }
}
