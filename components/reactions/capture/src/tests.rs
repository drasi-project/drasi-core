// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The shared reaction conformance scenarios, linked, on both Tokio flavours.

mod declaration;

use crate::CaptureReactionFactory;
use anyhow::Result;
use drasi_plugin_sdk::contracts::{
    FingerprintChange, GraphChangeCodec, InputEnvelope, PortId, StreamId,
};
use drasi_plugin_sdk::testing::{
    contexts, create_reaction, ReactionConformance, ReactionProbe, STEP_TIMEOUT,
};
use drasi_plugin_sdk::types::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc},
    time::Duration,
};

const ID: &str = "8d0f6b1e-52c4-4a9e-b0f7-3e1c9a6d2b40";

/// A directory of its own under the workspace's `target/`, removed on drop.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-scratch/drasi-reaction-capture")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&directory)?;
        Ok(Self(directory))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Builds inputs and counts the frames in the capture file.
struct Probe {
    directory: Scratch,
}

impl Probe {
    fn new() -> Result<Self> {
        Ok(Self {
            directory: Scratch::new("conformance")?,
        })
    }

    /// Appends across restarts, so deliveries accumulate.
    fn configuration(&self) -> Value {
        json!({"path": self.directory.path().join("capture.jsonl"), "append": true})
    }

    fn frames(&self) -> usize {
        std::fs::read_to_string(self.directory.path().join("capture.jsonl"))
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }
}

#[async_trait::async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> Result<InputEnvelope> {
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("conformance", &format!("row-{sequence}")),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: sequence,
            },
            properties: ElementPropertyMap::from(json!({ "n": sequence })),
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope: GraphChangeCodec::encode_change(
                SourceChange::Insert { element },
                StreamId::try_new("conformance/out")?,
                sequence,
                None,
            )?,
        })
    }

    async fn expect_delivered(&self, _configuration: &Value, count: usize) -> Result<()> {
        let deadline = tokio::time::Instant::now() + STEP_TIMEOUT;
        while self.frames() < count {
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                "the capture file holds {} of {count} frames",
                self.frames()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }
}

fn conformance() -> ReactionConformance<'static> {
    ReactionConformance::new(&CaptureReactionFactory, ID, Vec::new()).expect("conformance")
}

macro_rules! both_flavors {
    ($name:ident, $body:expr) => {
        mod $name {
            use super::*;

            #[tokio::test(flavor = "current_thread")]
            async fn current_thread() -> Result<()> {
                $body.await
            }

            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn multi_thread() -> Result<()> {
                $body.await
            }
        }
    };
}

both_flavors!(lifecycle, async {
    let probe = Probe::new()?;
    conformance().lifecycle(probe.configuration(), &probe).await
});

both_flavors!(cancelled_start, async {
    let probe = Probe::new()?;
    conformance()
        .cancelled_start(probe.configuration(), &probe)
        .await
});

both_flavors!(erase, async {
    let probe = Probe::new()?;
    conformance().erase(probe.configuration()).await
});

// Not run: `batching` and `apply` (the kind declares neither
// `reaction_batching` nor management),
// `retry_after_failure` (the probe cannot make the file fail) and
// `dispose_after_failed_initialize` (Initialize checks nothing and cannot fail).

both_flavors!(dispose_matrix, async {
    let probe = Probe::new()?;
    conformance().dispose_matrix(probe.configuration()).await
});

#[test]
fn configuration_round_trips() -> Result<()> {
    conformance().configuration_round_trip(&[
        json!({"path": "capture.jsonl"}),
        json!({"path": "capture.jsonl", "append": true, "onPermanentFailure": "skip"}),
    ])
}

#[test]
fn every_change_rebuilds_the_reaction() -> Result<()> {
    let current = json!({"path": "capture.jsonl"});
    conformance().change_matrix(
        &current,
        &[
            (current.clone(), Some(FingerprintChange::None)),
            (
                json!({"path": "other.jsonl"}),
                Some(FingerprintChange::Runtime),
            ),
            (
                json!({"path": "capture.jsonl", "append": true}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"path": ""}), None),
            (json!({"path": "capture.jsonl", "fsync": true}), None),
        ],
    )
}

/// The kit's `cancelled_start` cannot see the file system.
#[tokio::test]
async fn a_pre_cancelled_start_opens_no_file() -> Result<()> {
    let probe = Probe::new()?;
    let mut reaction = create_reaction(
        &CaptureReactionFactory,
        conformance().id(),
        probe.configuration(),
        &[],
    )?;
    assert!(reaction
        .start(&mut contexts::cancelled_start())
        .await
        .is_err());
    assert!(!probe.directory.path().join("capture.jsonl").exists());
    Ok(())
}
