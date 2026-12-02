// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use futures::StreamExt;

use super::super::query_bootstrap::{
    validate_bootstrap_state, BootstrapState, QueryBootstrapState, BOOTSTRAP_STATE,
};
use super::*;

pub(super) use drasi_query_common::QueryResetMarker as ResetMarker;

struct BootstrapCounts {
    spans: [tracing::Span; 2],
    inputs: i64,
    changes: i64,
}

impl Drop for BootstrapCounts {
    fn drop(&mut self) {
        for span in &self.spans {
            span.record("input_count", self.inputs);
            span.record("change_count", self.changes);
        }
    }
}

impl ContinuousQueryTransformer {
    /// Wipes every durable trace of the query's output so a recreated query
    /// starts a new incarnation at sequence 1.
    ///
    /// The restarted sequence space is published under a newer output
    /// generation, so a consumer position held for an earlier incarnation can
    /// never match it. The wipe is recorded before it starts: an interrupted
    /// deprovision is an incomplete reset that recovery refuses to resume,
    /// never a partially cleared query. Completion leaves a baseline reset
    /// marker that carries the generation even for checkpoint stores whose
    /// `write_output_generation` is a no-op.
    pub(super) async fn delete_owned_state(&mut self) -> anyhow::Result<()> {
        if let Some(bootstrap) = &self.bootstrap {
            bootstrap.stop().await?;
        }
        if self.query.is_none() {
            self.build().await?;
        }
        let query = self.query()?;
        let previous = self.read_reset_marker().await?;
        let generation = self.next_output_generation(previous.as_ref()).await?;
        if !self.provider.is_volatile() {
            let id = &self.definition.id;
            let output = self.output_key();
            let resources = query.resources();
            let marker = |in_progress| {
                serde_json::to_vec(&ResetMarker {
                    sequence: 0,
                    in_progress,
                    generation,
                })
            };
            if let Some(outbox) = resources.outbox_writer() {
                let started = marker(true)?;
                query
                    .resource_transaction(|| async {
                        outbox.append(&self.reset_key(), 1, &started).await
                    })
                    .await?;
            }
            if let Some(store) = resources.checkpoint_store() {
                store.write_output_generation(&output, generation).await?;
            }
            let baseline = marker(false)?;
            query
                .resource_transaction(|| async {
                    crate::indexes::check_clear(
                        id,
                        "clear element index",
                        resources.indexes().element_index.clear().await,
                    )?;
                    crate::indexes::check_clear(
                        id,
                        "clear archive index",
                        resources.indexes().archive_index.clear().await,
                    )?;
                    crate::indexes::check_clear(
                        id,
                        "clear result index",
                        resources.indexes().result_index.clear().await,
                    )?;
                    crate::indexes::check_clear(
                        id,
                        "clear future queue",
                        query.future_queue().clear().await,
                    )?;
                    if let Some(store) = resources.checkpoint_store() {
                        store.clear_checkpoints().await.map_err(|error| {
                            crate::indexes::operation_error(id, "clear checkpoints", error)
                        })?;
                        store.stage_result_sequence(&output, 0).await?;
                    }
                    if let Some(outbox) = resources.outbox_writer() {
                        outbox.clear(&output).await?;
                        outbox.append(&self.reset_key(), 1, &baseline).await?;
                    }
                    if let Some(live) = resources.live_results_writer() {
                        live.clear(id).await?;
                    }
                    Ok(())
                })
                .await?;
        }
        query.shutdown().await?;
        self.release_query()?;
        self.pending_output.clear();
        self.results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
            .reset_to_sequence(0, generation)?;
        self.input_producers
            .lock()
            .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?
            .clear();
        Ok(())
    }

    /// The generation for the query's next output incarnation: strictly newer
    /// than every generation it has published, persisted or recorded in
    /// `marker`.
    async fn next_output_generation(&self, marker: Option<&ResetMarker>) -> anyhow::Result<u64> {
        let persisted = match self.query()?.resources().checkpoint_store() {
            Some(store) => store
                .read_output_generation(&self.output_key())
                .await?
                .unwrap_or(0),
            None => 0,
        };
        ResetMarker::next_generation(self.results.snapshot()?.generation, persisted, marker)
    }

    fn reset_key(&self) -> drasi_core::interface::OutputPartition {
        super::query_reset_key(&self.definition.id)
    }

    pub(super) async fn read_reset_marker(&self) -> anyhow::Result<Option<ResetMarker>> {
        let Some(outbox) = self.query()?.resources().outbox_writer() else {
            return Ok(None);
        };
        let rows = outbox.read_from(&self.reset_key(), 0).await?;
        match rows.as_slice() {
            [] => Ok(None),
            [(1, bytes)] => Ok(Some(serde_json::from_slice(bytes)?)),
            _ => Err(QueryRecoveryError::Inconsistent("invalid reset marker".into()).into()),
        }
    }

    pub(super) async fn initialize_recovery(&mut self) -> anyhow::Result<()> {
        self.results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
            .ready = false;
        let volatile_failed = self.provider.is_volatile() && self.failure.load(Ordering::Acquire);
        if volatile_failed {
            self.reset_for_bootstrap().await?;
        } else if let Err(error) = self.recover().await {
            if !drasi_query_common::should_reset_query_error(
                &error,
                self.options.recovery,
                self.reset_configuration,
            ) {
                return Err(error);
            }
            self.reset_for_bootstrap().await?;
        }
        let trace = crate::observability::BootstrapTrace::capture();
        let guard = trace.guard();
        if let Some(provider) = &self.bootstrap {
            provider.bind_bootstrap_trace(trace.clone())?;
            if !self.bootstrap_complete.load(Ordering::Acquire) {
                trace.start()?;
            }
        }
        let result = trace
            .scope(Box::pin(self.initialize_bootstrap(&trace)))
            .await?;
        guard.finish(result.is_ok());
        result
    }

    async fn initialize_bootstrap(
        &mut self,
        trace: &crate::observability::BootstrapTrace,
    ) -> anyhow::Result<()> {
        self.publish_source_progress(false).await?;
        if let Some(provider) = self.bootstrap.clone() {
            let preparation = provider
                .prepare_with_state(&QueryBootstrapState::new(self.query()?))
                .await;
            let preparation = match preparation {
                Ok(preparation) => preparation,
                Err(error)
                    if self.options.recovery == QueryRecoveryPolicy::AutoReset
                        && matches!(
                            error.downcast_ref::<super::super::OutputReadError>(),
                            Some(
                                super::super::OutputReadError::Gap { .. }
                                    | super::super::OutputReadError::EpochChanged { .. }
                            )
                        ) =>
                {
                    log::warn!(
                        "Resetting query '{}' under AutoReset after output replay failed: {error:#}",
                        self.definition.id
                    );
                    super::super::BootstrapPreparation::ResetRequired
                }
                Err(error) => return Err(error),
            };
            if preparation != super::super::BootstrapPreparation::Ready
                || provider.has_pending_snapshot()?
            {
                trace.start()?;
            }
            return trace
                .scope(Box::pin(self.finish_bootstrap_preparation(
                    provider,
                    preparation,
                    trace,
                )))
                .await?;
        }
        self.finish_bootstrap(trace).await
    }

    async fn finish_bootstrap_preparation(
        &mut self,
        provider: Arc<dyn super::super::ComputationBootstrapProvider>,
        preparation: super::super::BootstrapPreparation,
        trace: &crate::observability::BootstrapTrace,
    ) -> anyhow::Result<()> {
        if preparation != super::super::BootstrapPreparation::Ready {
            if preparation == super::super::BootstrapPreparation::RefreshVolatile
                && self.provider.is_volatile()
                || self.options.recovery == QueryRecoveryPolicy::AutoReset
            {
                self.reset_and_prepare_bootstrap(provider.as_ref()).await?;
            } else {
                return Err(QueryRecoveryError::SourceResetRequired.into());
            }
        }
        if self.bootstrap_complete.load(Ordering::Acquire) && provider.has_pending_snapshot()? {
            if self.options.recovery != QueryRecoveryPolicy::AutoReset
                && !self.provider.is_volatile()
            {
                return Err(QueryRecoveryError::SourceResetRequired.into());
            }
            // A new prepared cut must initialize a new output incarnation.
            self.reset_and_prepare_bootstrap(provider.as_ref()).await?;
        }
        self.finish_bootstrap(trace).await
    }

    async fn finish_bootstrap(
        &mut self,
        trace: &crate::observability::BootstrapTrace,
    ) -> anyhow::Result<()> {
        if let Some(progress) = &self.source_progress {
            progress.admit();
        }
        Box::pin(self.run_bootstrap(trace)).await
    }

    async fn reset_and_prepare_bootstrap(
        &mut self,
        provider: &dyn super::super::ComputationBootstrapProvider,
    ) -> anyhow::Result<()> {
        self.reset_for_bootstrap().await?;
        self.publish_source_progress(false).await?;
        if provider
            .prepare_with_state(&QueryBootstrapState::new(self.query()?))
            .await?
            != super::super::BootstrapPreparation::Ready
        {
            return Err(QueryRecoveryError::SourceResetRequired.into());
        }
        Ok(())
    }

    async fn reset_for_bootstrap(&mut self) -> anyhow::Result<()> {
        if self.bootstrap.is_none() {
            anyhow::bail!(
                "AutoReset requires a declared bootstrap provider; no data is deleted without one"
            );
        }
        if self.output_persistent
            && !self
                .load_delivery_bindings()
                .await?
                .0
                .destinations()
                .is_empty()
        {
            return Err(super::super::OutputBindingError::ResetRequiresUnboundDestinations.into());
        }
        self.bootstrap_ports.check_output_reset()?;
        if self.output_persistent {
            let expected = self.recovery_identity()?;
            let outbox = self
                .query()?
                .resources()
                .outbox_writer()
                .ok_or_else(|| anyhow::anyhow!("persistent reset requires an output store"))?;
            for (sequence, bytes) in outbox.read_from(&self.output_key(), 0).await? {
                let identity = self
                    .codec
                    .decode(&bytes)
                    .map_err(anyhow::Error::from)
                    .and_then(|output| {
                        super::super::QueryRecoveryIdentity::optional_from_envelope(&output)
                            .map_err(anyhow::Error::from)
                    });
                match identity {
                    Ok(owner) => {
                        drasi_query_common::validate_query_reset_owner(&expected, owner.as_ref())?
                    }
                    Err(error) => {
                        log::warn!(
                            "Authorized reset of query '{}' encountered corrupt output {sequence}: {error:#}",
                            self.definition.id,
                        );
                    }
                }
            }
        }
        let query = self.query()?;
        let resources = query.resources();
        let mut highwater = self.results.snapshot()?.as_of_sequence;
        let mut delivery_sequence = self.delivery_sequence.load(Ordering::Acquire);
        if let Some(checkpoint) = resources.checkpoint_store() {
            if let Some(saved) = checkpoint
                .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                    delivery::DELIVERY_SEQUENCE.to_owned(),
                ))
                .await?
            {
                delivery_sequence = delivery_sequence.max(saved.sequence);
            }
        }
        let old_marker = self.read_reset_marker().await?;
        let generation = self.next_output_generation(old_marker.as_ref()).await?;
        if self.provider.is_volatile() {
            query.shutdown().await?;
            self.release_query()?;
            self.build().await?;
            self.results
                .state
                .write()
                .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
                .reset_to_sequence(highwater, generation)?;
            self.watermarks
                .lock()
                .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
                .clear();
            self.input_producers
                .lock()
                .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?
                .clear();
            self.bootstrap_complete.store(false, Ordering::Release);
            return Ok(());
        }
        if let Some(marker) = old_marker {
            highwater = highwater.max(marker.sequence);
        }
        if let Some(checkpoint) = resources.checkpoint_store() {
            highwater = highwater.max(
                checkpoint
                    .read_result_sequence(&self.output_key())
                    .await?
                    .unwrap_or(0),
            );
            if let Some(pending) = checkpoint
                .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                    PENDING_OUTPUT.to_owned(),
                ))
                .await?
            {
                highwater = highwater.max(pending.sequence);
            }
        }
        if let Some(outbox) = resources.outbox_writer() {
            highwater = highwater.max(
                outbox
                    .read_latest_sequence(&self.output_key())
                    .await?
                    .unwrap_or(0),
            );
            let marker = serde_json::to_vec(&ResetMarker {
                sequence: highwater,
                in_progress: true,
                generation,
            })?;
            query
                .resource_transaction(|| async {
                    outbox.append(&self.reset_key(), 1, &marker).await
                })
                .await?;
        }
        if let Some(checkpoint) = resources.checkpoint_store() {
            checkpoint
                .write_output_generation(&self.output_key(), generation)
                .await?;
        }
        let config = self.definition.configuration_bytes(&self.execution)?;
        // Only an unfinished bootstrap's intent outlives a reset; a completed
        // handover belongs to the state the reset discards.
        let bootstrap_state = if self.bootstrap_complete.load(Ordering::Acquire) {
            None
        } else {
            QueryBootstrapState::new(query).read().await?
        };
        query
            .resource_transaction(|| async {
                crate::indexes::check_clear(
                    &self.definition.id,
                    "clear element index",
                    resources.indexes().element_index.clear().await,
                )?;
                crate::indexes::check_clear(
                    &self.definition.id,
                    "clear archive index",
                    resources.indexes().archive_index.clear().await,
                )?;
                crate::indexes::check_clear(
                    &self.definition.id,
                    "clear result index",
                    resources.indexes().result_index.clear().await,
                )?;
                crate::indexes::check_clear(
                    &self.definition.id,
                    "clear future queue",
                    query.future_queue().clear().await,
                )?;
                if let Some(outbox) = resources.outbox_writer() {
                    outbox.clear(&self.output_key()).await?;
                }
                if let Some(live) = resources.live_results_writer() {
                    live.clear(&self.definition.id).await?;
                }
                if let Some(checkpoint) = resources.checkpoint_store() {
                    checkpoint.clear_checkpoints().await?;
                    if let Some(state) = &bootstrap_state {
                        checkpoint
                            .stage_checkpoint(
                                &drasi_core::interface::CheckpointKey::Metadata(
                                    BOOTSTRAP_STATE.to_owned(),
                                ),
                                1,
                                Some(state),
                            )
                            .await?;
                    }
                    checkpoint
                        .stage_checkpoint(
                            &drasi_core::interface::CheckpointKey::Metadata(
                                QUERY_CONFIGURATION.to_owned(),
                            ),
                            1,
                            Some(&config),
                        )
                        .await?;
                    checkpoint
                        .stage_checkpoint(
                            &drasi_core::interface::CheckpointKey::Metadata(BOOTSTRAP.to_owned()),
                            0,
                            None,
                        )
                        .await?;
                    checkpoint
                        .stage_result_sequence(&self.output_key(), highwater)
                        .await?;
                    if self.delivery_tracking {
                        checkpoint
                            .stage_checkpoint(
                                &drasi_core::interface::CheckpointKey::Metadata(
                                    delivery::DELIVERED.to_owned(),
                                ),
                                highwater,
                                None,
                            )
                            .await?;
                        checkpoint
                            .stage_checkpoint(
                                &drasi_core::interface::CheckpointKey::Metadata(
                                    delivery::DELIVERY_SEQUENCE.to_owned(),
                                ),
                                delivery_sequence,
                                None,
                            )
                            .await?;
                    }
                }
                Ok(())
            })
            .await?;
        self.results
            .state
            .write()
            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
            .reset_to_sequence(highwater, generation)?;
        self.watermarks
            .lock()
            .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
            .clear();
        self.input_producers
            .lock()
            .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?
            .clear();
        self.bootstrap_complete.store(false, Ordering::Release);
        Ok(())
    }

    async fn run_bootstrap(
        &self,
        trace: &crate::observability::BootstrapTrace,
    ) -> anyhow::Result<()> {
        let Some(provider) = &self.bootstrap else {
            return Ok(());
        };
        let requested_snapshot = provider.has_pending_snapshot()?;
        if self.bootstrap_complete.load(Ordering::Acquire) && !requested_snapshot {
            return Ok(());
        }
        anyhow::ensure!(
            !self.bootstrap_complete.load(Ordering::Acquire),
            QueryRecoveryError::SourceResetRequired
        );
        trace.start()?;
        trace
            .scope(Box::pin(self.load_bootstrap(provider, requested_snapshot)))
            .await?
    }

    async fn load_bootstrap(
        &self,
        provider: &Arc<dyn super::super::ComputationBootstrapProvider>,
        requested_snapshot: bool,
    ) -> anyhow::Result<()> {
        let bootstrap_span = tracing::Span::current();
        let snapshot_observation =
            crate::observability::ComponentObservations::current_or_disabled().begin(
                crate::observability::ObservedOperation::Snapshot,
                &crate::observability::ExecutionContext::current(),
                Default::default(),
            )?;
        let snapshot_span = snapshot_observation.span();
        let mut counts = BootstrapCounts {
            spans: [bootstrap_span, snapshot_span],
            inputs: 0,
            changes: 0,
        };
        snapshot_observation
            .run(Box::pin(async {
                let query = self.query()?;
                if let Some(checkpoint) = query.resources().checkpoint_store() {
                    if checkpoint
                        .read_checkpoint(&drasi_core::interface::CheckpointKey::Metadata(
                            BOOTSTRAP.to_owned(),
                        ))
                        .await?
                        .is_some_and(|marker| marker.sequence == 1)
                        && !requested_snapshot
                    {
                        self.bootstrap_complete.store(true, Ordering::Release);
                        return Ok(());
                    }
                    query
                        .resource_transaction(|| async {
                            checkpoint
                                .stage_checkpoint(
                                    &drasi_core::interface::CheckpointKey::Metadata(
                                        BOOTSTRAP.to_owned(),
                                    ),
                                    0,
                                    None,
                                )
                                .await
                        })
                        .await?;
                }
                let mut snapshot = provider
                    .open_snapshot(Arc::new(QueryBootstrapState::new(query)))
                    .await?;
                validate_watermarks(&snapshot.watermarks, !self.provider.is_volatile())?;
                let bootstrap_stream = StreamId::try_new(format!(
                    "{}/bootstrap/{}",
                    self.definition.id,
                    uuid::Uuid::new_v4()
                ))?;
                let mut ordinal = 0u64;
                while let Some(input) = snapshot.changes.next().await {
                    let input = input?;
                    ordinal = ordinal
                        .checked_add(1)
                        .ok_or_else(|| anyhow::anyhow!("bootstrap ordinal exhausted"))?;
                    counts.changes = counts.changes.saturating_add(
                        i64::try_from(input.changes().operations().len())
                            .expect("snapshot collection length fits signed trace counts"),
                    );
                    counts.inputs = i64::try_from(ordinal).unwrap_or(i64::MAX);
                    let mut changes = drasi_core::computation::QueryInputBatch::new(
                        GraphChangeCodec::decode_changes(&input)?,
                        input.system().ordering(),
                    );
                    if let Some(origin) = provider.input_origin(input.system().stream())? {
                        changes = changes.with_input_scope(origin.component.clone());
                    }
                    let prepared = Mutex::new(None);
                    let hook = |results: Arc<
                        [drasi_core::evaluation::context::QueryPartEvaluationContext],
                    >| {
                        let input = &input;
                        let prepared = &prepared;
                        let stream = bootstrap_stream.clone();
                        async move {
                            let mut output = QueryChangeCodec::encode_evaluation(
                                Some(input),
                                &self.definition.id,
                                SystemMetadata::new(stream, ordinal),
                                &self.projector,
                                &results,
                                QueryOutputMetadata {
                                    query_id: self.definition.id.clone(),
                                    input_origin: None,
                                    timestamp: Utc::now(),
                                    metadata: HashMap::new(),
                                    profiling: None,
                                },
                            )
                            .map_err(IndexError::other)?;
                            if let Some(output) = &mut output {
                                self.stamp_output_identity(output).map_err(|error| {
                                    IndexError::Other(error.into_boxed_dyn_error())
                                })?;
                            }
                            if self.output_persistent
                                && self.options.publication == QueryPublicationMode::Atomic
                            {
                                if let Some(output) = &output {
                                    self.stage_projection(output).await?;
                                }
                            }
                            *prepared.lock().map_err(|_| IndexError::CorruptedData)? = output;
                            Ok(())
                        }
                    };
                    if self.options.publication == QueryPublicationMode::Atomic
                        && self.output_persistent
                    {
                        query
                            .process_source_changes_with_result_hook(
                                changes,
                                Some(&query.resources().atomic_result_transaction()?),
                                hook,
                            )
                            .await?;
                    } else {
                        query
                            .process_source_changes_with_result_hook(changes, None, hook)
                            .await?;
                    }
                    if let Some(output) = prepared
                        .into_inner()
                        .map_err(|_| anyhow::anyhow!("bootstrap output poisoned"))?
                    {
                        if self.output_persistent
                            && self.options.publication == QueryPublicationMode::NonAtomic
                        {
                            query
                                .resource_transaction(|| async {
                                    self.stage_projection(&output).await
                                })
                                .await?;
                        }
                        self.results
                            .state
                            .write()
                            .map_err(|_| anyhow::anyhow!("query output state poisoned"))?
                            .apply_rows(&output);
                    }
                    crate::observability::ComponentObservations::current_or_disabled()
                        .query_input(crate::observability::QueryPhase::Bootstrap);
                }
                snapshot
                    .watermarks
                    .extend(provider.complete_snapshot().await?);
                validate_watermarks(&snapshot.watermarks, !self.provider.is_volatile())?;
                let completion_state = provider.completion_state()?;
                if let Some(state) = &completion_state {
                    validate_bootstrap_state(state)?;
                    query.resources().atomic_result_transaction()?;
                    anyhow::ensure!(
                        query.resources().checkpoint_store().is_some(),
                        "bootstrap handover completion requires a checkpoint store"
                    );
                }
                let mut watermarks: Vec<_> = snapshot
                    .watermarks
                    .into_iter()
                    .map(|watermark| {
                        (
                            progress_key(&watermark.stream, watermark.source_id.as_ref()),
                            watermark.sequence,
                            watermark.position,
                            watermark.producer,
                        )
                    })
                    .collect();
                // The handover covers each path through a stateless relay too:
                // each path entry starts at it.
                if let Some(progress) = &self.source_progress {
                    let mut relayed = Vec::new();
                    for (key, sequence, position, _) in &watermarks {
                        for path in progress.relayed_keys(&progress_identity(key)?) {
                            let drasi_contracts::SourceProgressKey::Path { producer, streams } =
                                path
                            else {
                                continue;
                            };
                            relayed.push((
                                drasi_core::interface::CheckpointKey::Path { producer, streams },
                                *sequence,
                                position.clone(),
                                None,
                            ));
                        }
                    }
                    watermarks.extend(relayed);
                }
                if let Some(checkpoint) = query.resources().checkpoint_store() {
                    let sequence = self.results.snapshot()?.as_of_sequence;
                    let reset = self.read_reset_marker().await?;
                    let marker = serde_json::to_vec(&ResetMarker {
                        sequence,
                        in_progress: false,
                        generation: self.results.snapshot()?.generation,
                    })?;
                    query
                        .resource_transaction(|| async {
                            for (key, sequence, position, producer) in &watermarks {
                                if let Some(producer) = producer {
                                    let owner = Bytes::from(
                                        serde_json::to_vec(producer).map_err(IndexError::other)?,
                                    );
                                    checkpoint
                                        .stage_checkpoint(
                                            &super::super::producer_progress::producer_owner_key(
                                                producer.stream(),
                                            ),
                                            1,
                                            Some(&owner),
                                        )
                                        .await?;
                                }
                                checkpoint
                                    .stage_checkpoint(key, *sequence, position.as_ref())
                                    .await?;
                            }
                            checkpoint
                                .stage_checkpoint(
                                    &drasi_core::interface::CheckpointKey::Metadata(
                                        BOOTSTRAP.to_owned(),
                                    ),
                                    1,
                                    None,
                                )
                                .await?;
                            if let Some(state) = &completion_state {
                                checkpoint
                                    .stage_checkpoint(
                                        &drasi_core::interface::CheckpointKey::Metadata(
                                            BOOTSTRAP_STATE.to_owned(),
                                        ),
                                        1,
                                        Some(state),
                                    )
                                    .await?;
                            }
                            checkpoint
                                .stage_result_sequence(&self.output_key(), sequence)
                                .await?;
                            if reset.is_some() {
                                query
                                    .resources()
                                    .outbox_writer()
                                    .ok_or(IndexError::NotSupported)?
                                    .append(&self.reset_key(), 1, &marker)
                                    .await?;
                            }
                            Ok(())
                        })
                        .await?;
                }
                if let Some(progress) = &self.source_progress {
                    for (key, sequence, position, _) in &watermarks {
                        progress.confirm(
                            progress_identity(key)?,
                            SourceCheckpoint::new(*sequence, position.clone()),
                        );
                    }
                }
                {
                    let mut owners = self
                        .input_producers
                        .lock()
                        .map_err(|_| anyhow::anyhow!("input producer identities poisoned"))?;
                    for (key, _, _, producer) in &watermarks {
                        if let Some(producer) = producer {
                            owners.insert(key.clone(), producer.clone());
                        }
                    }
                }
                self.watermarks
                    .lock()
                    .map_err(|_| anyhow::anyhow!("watermarks poisoned"))?
                    .extend(
                        watermarks
                            .into_iter()
                            .map(|(key, sequence, _, _)| (key, sequence)),
                    );
                self.bootstrap_complete.store(true, Ordering::Release);
                Ok(())
            }))
            .await
    }

    pub(super) async fn begin_non_atomic(&self) -> anyhow::Result<()> {
        if !self.output_persistent || self.options.publication != QueryPublicationMode::NonAtomic {
            return Ok(());
        }
        let query = self.query()?;
        query
            .resource_transaction(|| async {
                QueryPublicationCheckpoint::Evaluating
                    .stage(
                        query
                            .resources()
                            .checkpoint_store()
                            .ok_or(IndexError::NotSupported)?
                            .as_ref(),
                    )
                    .await
            })
            .await?;
        Ok(())
    }

    pub(super) async fn finish_non_atomic(
        &self,
        output: Option<&super::super::ChangeEnvelope>,
    ) -> anyhow::Result<()> {
        let query = self.query()?;
        query
            .resource_transaction(|| async {
                if let Some(output) = output {
                    self.stage_output(output).await?;
                }
                QueryPublicationCheckpoint::Complete
                    .stage(
                        query
                            .resources()
                            .checkpoint_store()
                            .ok_or(IndexError::NotSupported)?
                            .as_ref(),
                    )
                    .await?;
                Ok(())
            })
            .await?;
        Ok(())
    }
}
