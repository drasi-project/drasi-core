// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The capture reaction component: the capture file and the lifecycle.

use crate::config::CaptureReactionConfig;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, EnvelopeCodec, GraphChangeCodec, InputEnvelope, ReactionCompletion,
};
use drasi_plugin_sdk::lifecycle::{LifecycleError, LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::{PluginComponent, PluginReaction};
use std::{io::SeekFrom, num::NonZeroUsize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// The largest envelope the capture reaction decodes.
const CAPTURE_ENVELOPE_LIMIT: NonZeroUsize =
    const { NonZeroUsize::new(64 * 1024 * 1024).expect("nonzero constant") };

/// The open capture file and the length of its complete frames.
struct Output {
    file: tokio::fs::File,
    /// File length after the last frame that was completely written.
    committed: u64,
    /// A write after `committed` failed or was cancelled and may have left a
    /// partial frame.
    dirty: bool,
}

impl Output {
    /// Opens the file. When appending, a trailing partial frame left by an
    /// earlier process is removed, so every frame starts on its own line.
    async fn open(path: &str, append: bool) -> anyhow::Result<Self> {
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            // Windows append-only handles cannot truncate a partial frame.
            // repair() positions the writer at the end of the complete frames.
            .append(append && !cfg!(windows))
            .truncate(!append)
            .open(path)
            .await?;
        let committed = if append {
            complete_length(&mut file).await?
        } else {
            0
        };
        let mut output = Self {
            file,
            committed,
            dirty: true,
        };
        output.repair().await?;
        Ok(output)
    }

    /// Cuts the file back to its complete frames. A cancelled write's
    /// in-flight I/O completes before `set_len` runs.
    async fn repair(&mut self) -> anyhow::Result<()> {
        if self.dirty {
            self.file.set_len(self.committed).await?;
            self.file.seek(SeekFrom::Start(self.committed)).await?;
            self.dirty = false;
        }
        Ok(())
    }

    /// Writes one complete frame, or leaves the file to be cut back to the
    /// previous frame before anything else is written.
    async fn write_frame(&mut self, frame: &[u8]) -> anyhow::Result<()> {
        self.repair().await?;
        self.dirty = true;
        self.file.write_all(frame).await?;
        self.file.flush().await?;
        self.committed += frame.len() as u64;
        self.dirty = false;
        Ok(())
    }
}

/// The length of the file's complete, newline-terminated frames.
async fn complete_length(file: &mut tokio::fs::File) -> anyhow::Result<u64> {
    const CHUNK: u64 = 64 * 1024;
    let mut end = file.metadata().await?.len();
    let mut buffer = vec![0; CHUNK as usize];
    while end > 0 {
        let start = end.saturating_sub(CHUNK);
        let chunk = &mut buffer[..(end - start) as usize];
        file.seek(SeekFrom::Start(start)).await?;
        file.read_exact(chunk).await?;
        if let Some(newline) = chunk.iter().rposition(|byte| *byte == b'\n') {
            return Ok(start + newline as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

/// Writes each input as one JSON frame per line to the configured file.
pub(super) struct CaptureReaction {
    descriptor: ComponentDescriptor,
    configuration: CaptureReactionConfig,
    codec: EnvelopeCodec,
    output: Option<Output>,
}
impl CaptureReaction {
    /// Parses the configuration; nothing is opened until Start.
    pub(super) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
    ) -> anyhow::Result<Self> {
        let configuration = CaptureReactionConfig::parse(configuration)?;
        let mut codec = EnvelopeCodec::new(CAPTURE_ENVELOPE_LIMIT);
        codec.register_schema(GraphChangeCodec::schema())?;
        Ok(Self {
            descriptor,
            configuration,
            codec,
            output: None,
        })
    }
}
#[async_trait]
impl PluginComponent for CaptureReaction {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }
    // Construction checked the configuration; nothing is opened before Start.
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    /// Opens the file within the Start scope: truncated, or, with `append`,
    /// cut back to its last complete frame. A pre-cancelled Start opens
    /// nothing and leaves the reaction startable.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.output.is_some() {
            return Err(anyhow::anyhow!("capture reaction already started").into());
        }
        let (path, append) = (&self.configuration.path, self.configuration.append);
        let output = ctx
            .scope()
            .run(async {
                Output::open(path, append)
                    .await
                    .map_err(LifecycleError::from)
            })
            .await?;
        self.output = Some(output);
        Ok(())
    }
    // Host-driven: the Host calls no `handle` while paused, and the reaction
    // has no worker of its own.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);
    /// Cuts back a frame a dropped `handle` left partial, flushes and closes
    /// the file. Nothing else is in flight, so Drain and Abort are the same.
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        if let Some(output) = &mut self.output {
            output.repair().await?;
            output.file.flush().await.map_err(anyhow::Error::from)?;
        }
        self.output = None;
        Ok(())
    }
    // The file belongs to the operator, not the reaction: Erase removes
    // nothing.
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

#[async_trait]
impl PluginReaction for CaptureReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    /// Appends one newline-terminated frame. A write that fails (for example
    /// on a full disk) or is cancelled is cut back before the next write, so
    /// the retried input never follows a partial frame.
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(input.port.as_str() == "in", "unknown capture input port");
        let output = self
            .output
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("capture reaction is not running"))?;
        let mut bytes = self.codec.encode(&input.envelope)?.to_vec();
        bytes.push(b'\n');
        output.write_frame(&bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::{ComponentId, GraphChangeCodec, PortId, StreamId};
    use drasi_plugin_sdk::testing::contexts;
    use drasi_plugin_sdk::types::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, ElementValue, SourceChange,
    };
    use drasi_plugin_sdk::Factory;
    use std::sync::Arc;

    const SOURCE: &str = "5c3e49cc-32f8-5b75-888d-30b75b572221";

    fn input(sequence: u64, payload_bytes: usize) -> anyhow::Result<InputEnvelope> {
        let mut properties = ElementPropertyMap::new();
        properties.insert(
            "payload",
            ElementValue::String(Arc::from("x".repeat(payload_bytes))),
        );
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(SOURCE, "one"),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 1,
            },
            properties,
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in")?,
            envelope: GraphChangeCodec::encode_changes(
                &[SourceChange::Insert { element }],
                StreamId::try_new(format!("{SOURCE}/out"))?,
                sequence,
                None,
            )?,
        })
    }

    fn frames(path: &std::path::Path, codec: &EnvelopeCodec) -> anyhow::Result<Vec<u64>> {
        let bytes = std::fs::read(path)?;
        anyhow::ensure!(
            bytes.last().is_none_or(|byte| *byte == b'\n'),
            "partial tail"
        );
        bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| Ok(codec.decode(line)?.system().sequence()))
            .collect()
    }

    /// A write cancelled midway through a frame (as by Abort or a deadline)
    /// leaves no partial frame in front of the redelivered input, and a
    /// restart in append mode drops a partial tail left by a crash.
    #[tokio::test(flavor = "multi_thread")]
    async fn interrupted_writes_never_leave_a_partial_frame() -> anyhow::Result<()> {
        let directory = crate::tests::Scratch::new("interrupted")?;
        let path = directory.path().join("frames.jsonl");
        let configuration = serde_json::json!({"path": path, "append": true});
        let mut reaction = CaptureReaction::new(
            crate::CaptureReactionFactory
                .metadata()
                .descriptor(ComponentId::try_new(
                    "b11e8f74-9ac7-5734-b9b8-d9fd4c356f13",
                )?)?,
            configuration,
        )?;
        reaction.start(&mut contexts::start()).await?;
        reaction.handle(input(1, 16)?).await?;
        // Larger than one buffered file write, so the frame is still partial
        // when the cancelled future is dropped.
        let large = input(2, 8 * 1024 * 1024)?;
        assert!(
            tokio::time::timeout(std::time::Duration::ZERO, reaction.handle(large.clone()))
                .await
                .is_err()
        );
        reaction.handle(large).await?;
        assert_eq!(frames(&path, &reaction.codec)?, [1, 2]);

        // A crash mid-frame leaves a partial tail; restarting in append mode
        // continues from the last complete frame.
        reaction
            .stop(&contexts::stop(
                drasi_plugin_sdk::lifecycle::StopMode::Drain,
            ))
            .await?;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| std::io::Write::write_all(&mut file, b"{\"partial"))?;
        reaction.start(&mut contexts::start()).await?;
        reaction.handle(input(3, 16)?).await?;
        assert_eq!(frames(&path, &reaction.codec)?, [1, 2, 3]);
        Ok(())
    }
}
