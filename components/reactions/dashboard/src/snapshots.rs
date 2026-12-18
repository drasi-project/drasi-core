// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One synchronization boundary for materialized rows, revision and tail.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use axum::http::StatusCode;
use drasi_plugin_sdk::contracts::{sync::MutexExt, GraphChangeBatch};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::rows;

type Rows = BTreeMap<String, Value>;

/// A batch is published only after its update or explicit failure commits.
#[derive(Debug)]
pub(crate) struct Batch {
    pub(crate) query: String,
    pub(crate) revision: u64,
    pub(crate) message: Arc<str>,
}

pub(crate) struct OutputRows {
    pub(crate) revision: u64,
    pub(crate) rows: Vec<(String, Value)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReadFailure {
    UnknownOutput,
    NotReady,
    Failed,
    TooLarge(usize),
    Interrupted,
}

impl ReadFailure {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::UnknownOutput => "UNKNOWN_QUERY",
            Self::NotReady => "NOT_READY",
            Self::Failed => "SNAPSHOT_FAILED",
            Self::TooLarge(_) => "TOO_LARGE",
            Self::Interrupted => "INTERRUPTED",
        }
    }

    pub(crate) fn message(&self) -> String {
        match self {
            Self::UnknownOutput => "The query is not an input of this dashboard".into(),
            Self::NotReady => "The dashboard's starting state is not ready yet".into(),
            Self::Failed => "The dashboard view failed".into(),
            Self::TooLarge(limit) => format!("The query result exceeds maxSnapshotRows ({limit})"),
            Self::Interrupted => "The dashboard is pausing or stopping".into(),
        }
    }

    pub(crate) fn retryable(&self) -> bool {
        matches!(self, Self::NotReady | Self::Interrupted)
    }

    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::UnknownOutput => StatusCode::NOT_FOUND,
            Self::NotReady | Self::Interrupted => StatusCode::SERVICE_UNAVAILABLE,
            Self::Failed => StatusCode::INTERNAL_SERVER_ERROR,
            Self::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
        }
    }
}

impl std::fmt::Display for ReadFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl std::error::Error for ReadFailure {}

struct View {
    rows: BTreeMap<String, Rows>,
    failed: BTreeMap<String, ReadFailure>,
    ready: bool,
    revision: u64,
    changes: broadcast::Sender<Arc<Batch>>,
}

pub(crate) struct Materialized {
    inner: Mutex<View>,
    max_rows: usize,
}

pub(crate) struct Subscription {
    pub(crate) snapshots: BTreeMap<String, OutputRows>,
    pub(crate) changes: broadcast::Receiver<Arc<Batch>>,
}

impl Materialized {
    pub(crate) fn new<'a>(
        aliases: impl Iterator<Item = &'a str>,
        max_rows: usize,
        capacity: usize,
    ) -> Self {
        Self {
            inner: Mutex::new(View {
                rows: aliases
                    .map(|alias| (alias.to_owned(), Rows::new()))
                    .collect(),
                failed: BTreeMap::new(),
                ready: false,
                revision: 0,
                changes: broadcast::channel(capacity).0,
            }),
            max_rows,
        }
    }

    pub(crate) fn ready(&self) -> anyhow::Result<()> {
        self.inner.lock_checked("dashboard view")?.ready = true;
        Ok(())
    }

    /// State and its tail are captured under the very same lock used to
    /// commit and publish a batch. There is no comparable producer position.
    pub(crate) fn subscribe<'a>(
        &self,
        aliases: impl Iterator<Item = &'a str>,
    ) -> Result<Subscription, ReadFailure> {
        let view = self
            .inner
            .lock_checked("dashboard view")
            .map_err(|_| ReadFailure::Failed)?;
        let aliases: Vec<_> = aliases.collect();
        for alias in &aliases {
            if let Some(failure) = view.failed.get(*alias) {
                return Err(failure.clone());
            }
        }
        if !view.ready {
            return Err(ReadFailure::NotReady);
        }
        let mut snapshots = BTreeMap::new();
        for alias in aliases {
            let rows = view.rows.get(alias).ok_or(ReadFailure::UnknownOutput)?;
            snapshots.insert(
                alias.to_owned(),
                OutputRows {
                    revision: view.revision,
                    rows: rows
                        .iter()
                        .map(|(key, row)| (key.clone(), row.clone()))
                        .collect(),
                },
            );
        }
        Ok(Subscription {
            snapshots,
            changes: view.changes.subscribe(),
        })
    }

    /// Validate and stage the entire input before changing the view.
    /// Overflow invalidates reads explicitly; no truncated state is exposed.
    pub(crate) fn apply(
        &self,
        query: &str,
        component: &str,
        port: &str,
        batch: &GraphChangeBatch,
        replace: bool,
        snapshot: bool,
    ) -> anyhow::Result<()> {
        let operations = batch
            .changes()
            .iter()
            .map(rows::row_operation)
            .collect::<Result<Vec<_>, _>>()?;
        let mut view = self.inner.lock_checked("dashboard view")?;
        if let Some(failure) = view.failed.get(query) {
            return Err(failure.clone().into());
        }
        let current = view.rows.get(query).ok_or(ReadFailure::UnknownOutput)?;
        let mut proposed = if replace {
            Rows::new()
        } else {
            current.clone()
        };
        for operation in &operations {
            let key = operation["k"]
                .as_str()
                .ok_or(ReadFailure::Failed)?
                .to_owned();
            match operation["op"].as_str() {
                Some("add") => {
                    proposed.insert(key, operation["data"].clone());
                }
                Some("update") => {
                    proposed.insert(key, operation["after"].clone());
                }
                Some("delete") => {
                    proposed.remove(&key);
                }
                Some("patch") => {
                    let row = proposed.entry(key).or_insert_with(|| json!({}));
                    let object = row.as_object_mut().ok_or(ReadFailure::Failed)?;
                    if let Some(removed) = operation["removed"].as_array() {
                        for name in removed.iter().filter_map(Value::as_str) {
                            object.remove(name);
                        }
                    }
                    if let Some(set) = operation["set"].as_object() {
                        object.extend(set.clone());
                    }
                }
                _ => return Err(ReadFailure::Failed.into()),
            }
            if proposed.len() > self.max_rows {
                let failure = ReadFailure::TooLarge(self.max_rows);
                view.failed.insert(query.to_owned(), failure.clone());
                let revision = view.revision.checked_add(1).ok_or(ReadFailure::Failed)?;
                view.revision = revision;
                let _ = view.changes.send(Arc::new(Batch {
                    query: query.to_owned(),
                    revision,
                    message: Arc::from(
                        json!({
                            "type": "query_error", "query": query,
                            "code": failure.code(), "message": failure.message(),
                            "retryable": false,
                        })
                        .to_string(),
                    ),
                }));
                return Err(failure.into());
            }
        }
        let revision = view.revision.checked_add(1).ok_or(ReadFailure::Failed)?;
        let mut message = json!({
            "type": "query_result", "query": query, "component": component,
            "port": port, "sequence": batch.sequence(), "revision": revision,
            "results": operations,
        });
        if let Some(timestamp) = batch.timestamp() {
            message["timestamp"] = json!(timestamp.timestamp_millis());
        }
        view.rows.insert(query.to_owned(), proposed);
        view.revision = revision;
        if !snapshot {
            let _ = view.changes.send(Arc::new(Batch {
                query: query.to_owned(),
                revision,
                message: Arc::from(message.to_string()),
            }));
        }
        Ok(())
    }
}

pub(crate) fn rows_json(rows: &[(String, Value)]) -> String {
    Value::Array(
        rows.iter()
            .map(|(key, row)| json!({"k": key, "v": row}))
            .collect(),
    )
    .to_string()
}
