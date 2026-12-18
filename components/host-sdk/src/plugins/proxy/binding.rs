// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Construction of a component proxy and the host services bound to it.

use super::*;

impl PluginComponentProxy {
    // INVARIANT: timing extension is configured once
    #[allow(clippy::expect_used)]
    pub(in crate::plugins) fn with_timing_extension(
        self,
        extension: Option<abi::telemetry::PluginTelemetry>,
    ) -> Self {
        self.inner
            .timing
            .set(extension)
            .expect("timing extension is configured once");
        self
    }
    #[allow(clippy::too_many_arguments)]
    pub(in crate::plugins) unsafe fn new(
        raw: abi::ComponentHandle,
        metadata: FactoryMetadata,
        request: &drasi_plugin_sdk::wire::CreateRequest,
        codec: Arc<BinaryEnvelopeCodec>,
        schemas: Vec<Arc<Schema>>,
        plugin: Arc<PluginOwner>,
        bindings: SourceBindings,
        telemetry: Option<abi::telemetry::PluginTelemetry>,
        context_enabled: bool,
    ) -> anyhow::Result<Self> {
        let inner =
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            Arc::new(unsafe { RemoteComponent::new(raw, plugin, telemetry, context_enabled)? });
        let mut bindings = bindings;
        let actual = inner.inspect()?;
        let descriptor = metadata.descriptor(request.id.clone())?;
        anyhow::ensure!(
            (actual.descriptor == descriptor
                || actual.descriptor == metadata.data_descriptor(request.id.clone())?)
                && actual.capabilities == metadata.capabilities,
            "constructed component changed its descriptor/capabilities"
        );
        anyhow::ensure!(
            actual
                .queries
                .keys()
                .collect::<std::collections::BTreeSet<_>>()
                == metadata.capabilities.output_queries.iter().collect(),
            "constructed component changed its query read declarations"
        );
        metadata.configuration.validate(&inner.configuration()?)?;
        if let Some(progress) = &mut bindings.progress {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let bytes = unsafe {
                take_reply(progress.extension.inspect.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state))?
            };
            let recovery: drasi_plugin_sdk::__host::progress::InstanceRecovery =
                drasi_plugin_sdk::__host::progress::decode(&bytes)?;
            progress.retention = recovery.retention;
        }
        if let Some(binding) = &mut bindings.position_policy {
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            let bytes = unsafe {
                take_reply(binding.extension.inspect.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state))?
            };
            let declaration: drasi_plugin_sdk::input_position::PositionPolicyDeclaration =
                drasi_plugin_sdk::input_position::decode(&bytes)?;
            let mut raw = abi::position_policy::InputPositionPolicy::null();
            // SAFETY: the callback table was validated when it was bound and its context stays
            // retained until release; the call follows the callback's ABI contract.
            unsafe {
                take_status(binding.extension.position_policy.context(
                    "plugin callback table lacks an entry it was validated to have",
                )?(inner.raw.state, &mut raw))?;
            }
            // SAFETY: the other side supplied this pointer for the binding, and the ABI
            // requires it to obey that table's contract (the callee's `# Safety`).
            binding.policy =
                unsafe { crate::plugins::services::input_position::from_borrowed(raw)? };
            anyhow::ensure!(
                binding.policy.is_some() == declaration.position_policy,
                "producer changed its declared input position policy"
            );
        }
        Ok(Self {
            inner,
            telemetry_binding: None,
            descriptor,
            description: drasi_lib::graph::ComponentDescription::undeclared(),
            claims: drasi_lib::graph::InstanceClaims::default(),
            metadata,
            creation_request: request.clone(),
            codec,
            schemas,
            pending: false,
            activated: false,
            construction_scope: request.scope.clone(),
            bindings,
            batching: None,
            output_snapshots: None,
            processing: None,
            bootstrap: None,
            graph_bootstrap: None,
            graph_bootstrap_bound: false,
            starting_state: None,
            starting_cuts: std::collections::BTreeMap::new(),
            query_bootstrap: None,
            bootstrap_relay: None,
            snapshot_server: None,
            live_hold_decided: false,
            source_coordinator: None,
            graph_control: None,
            bootstrap_replay: std::collections::VecDeque::new(),
            source_schema: None,
            output_reads: None,
            query_descriptions: actual.queries,
            state_reads: actual.state_reads,
            query_api: None,
            query_construction: None,
            test_clock: Default::default(),
            input_bindings: Vec::new(),
            identity: None,
            credentials: None,
            component_state: None,
            stop: tokio::sync::Mutex::new(StopState::default()),
            disposal: tokio::sync::Mutex::new(RetirementState::default()),
            update: tokio::sync::Mutex::new(None),
            management: None,
            assessment: Mutex::new(None),
        })
    }
    pub(in crate::plugins) fn with_telemetry_binding(
        mut self,
        binding: Option<crate::plugins::telemetry::PluginTelemetryBinding>,
    ) -> Self {
        self.telemetry_binding = binding;
        self
    }

    /// Bind an existing provider once, before activation. A progress-bound
    /// provider must retain this proxy's exact local processing-progress owner.
    pub fn bind_bootstrap_provider(
        &mut self,
        resource: Arc<crate::plugins::PluginBootstrapResource>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated && self.bootstrap.is_none(),
            "bootstrap provider must bind once before activation"
        );
        self.install_bootstrap_provider(resource)?;
        self.description.local_seed = true;
        Ok(())
    }

    // Unlike a construction-time resource, the graph lane is rebound on each
    // activation. Both must still validate against the actual processing owner.
    pub(super) fn install_bootstrap_provider(
        &mut self,
        resource: Arc<crate::plugins::PluginBootstrapResource>,
    ) -> anyhow::Result<()> {
        let scope = self.construction_scope.as_ref().ok_or_else(|| {
            anyhow::anyhow!("bootstrap requires the actual component construction scope")
        })?;
        let (profile, input) = self
            .metadata
            .capabilities
            .bootstrap_input()
            .ok_or_else(|| {
                anyhow::anyhow!("continuous model does not declare provider bootstrap")
            })?;
        self.bootstrap = Some(Box::new(
            crate::plugins::bootstrap::subscriber::BootstrapBinding::new(
                resource,
                input.clone(),
                profile,
                scope,
                self.descriptor.id(),
                self.processing.as_ref(),
            )?,
        ));
        Ok(())
    }

    pub(in crate::plugins) fn with_source_schema(
        mut self,
        extension: Option<abi::source_schema::PluginSourceSchema>,
    ) -> anyhow::Result<Self> {
        self.source_schema = extension
            .map(|extension| {
                crate::plugins::services::source_schema::PluginSourceSchemaReader::bind(
                    &self.inner,
                    extension,
                    self.metadata.role,
                )
            })
            .transpose()?
            .flatten();
        Ok(self)
    }
    /// Open the declared providers. The extension is required exactly when
    /// factory metadata declares output reads.
    pub(in crate::plugins) fn with_output_reads(
        mut self,
        extension: Option<abi::output_reads::PluginOutputReads>,
        follow: Option<abi::output_follow::PluginOutputFollow>,
    ) -> anyhow::Result<Self> {
        self.output_reads = crate::plugins::output::reads::PluginOutputReads::bind(
            extension,
            follow,
            &self.inner,
            &self.descriptor,
            &self.metadata,
            &self.query_descriptions,
            &self.state_reads,
            &self.schemas,
            &self.codec,
        )?;
        if let Some(reads) = &self.output_reads {
            let readers = reads.readers();
            let queries: Vec<_> = readers
                .ports()
                .values()
                .filter_map(|port| port.query().cloned())
                .collect();
            anyhow::ensure!(
                queries.len() <= 1,
                "query API requires one declared query output"
            );
            if let Some(reader) = queries.into_iter().next() {
                self.query_api = Some(QueryApi::from_reader(
                    self.descriptor.id().clone(),
                    reader,
                    self.processing_progress_owner(),
                )?);
            }
        }
        Ok(self)
    }
    pub(in crate::plugins) fn with_identity(
        mut self,
        identity: Option<(
            Arc<crate::plugins::IdentityResource>,
            drasi_plugin_sdk::ActivationCredentialContext,
        )>,
    ) -> Self {
        self.identity = identity;
        self
    }
    pub(in crate::plugins) fn with_credentials(
        mut self,
        credentials: Option<crate::plugins::services::identity::CredentialBinding>,
    ) -> Self {
        self.credentials = credentials;
        self
    }
    pub(in crate::plugins) fn with_component_state(
        mut self,
        state: Option<crate::plugins::services::component_state::ComponentStateBinding>,
    ) -> Self {
        self.component_state = state;
        self
    }
    pub(in crate::plugins) fn with_output_snapshots(
        mut self,
        snapshots: Option<crate::plugins::output::snapshots::OutputSnapshotsBinding>,
    ) -> Self {
        self.output_snapshots = snapshots;
        self
    }
    pub(in crate::plugins) fn with_source_coordinator(
        mut self,
        coordinator: Option<SourceCoordinator>,
    ) -> Self {
        self.source_coordinator = coordinator;
        self
    }
    pub(in crate::plugins) fn with_processing(
        mut self,
        processing: Option<crate::plugins::processing::ProcessingBinding>,
    ) -> Self {
        self.processing = processing;
        self
    }
    /// Bind the plugin's management table exactly when this component's
    /// metadata declares instance management.
    pub(in crate::plugins) fn set_description(
        &mut self,
        declaration: drasi_lib::graph::InstanceDeclaration,
    ) {
        self.claims = declaration.claims();
        self.description = declaration.relations;
    }
    /// Attach the plugin's declaration for this instance.
    pub(in crate::plugins) fn with_description(
        mut self,
        declaration: drasi_lib::graph::InstanceDeclaration,
    ) -> Self {
        self.set_description(declaration);
        self
    }
    pub(in crate::plugins) fn with_management(
        mut self,
        extension: Option<abi::management::PluginManagement>,
    ) -> anyhow::Result<Self> {
        if !self.metadata.capabilities.management {
            return Ok(self);
        }
        let extension =
            extension.context("component declares management without the negotiated extension")?;
        extension
            .header
            .validate::<abi::management::PluginManagement>()?;
        anyhow::ensure!(
            extension.assess.is_some() && extension.apply.is_some(),
            "invalid management extension"
        );
        self.management = Some(extension);
        Ok(self)
    }
    /// Whether this is the source's very first start: its progress records no
    /// position for it and no completed configured bootstrap, and neither
    /// does any subscriber of its port view. `None` while that cannot be
    /// told yet, unless `wait` waits for the subscribers' saved progress. A
    /// port view itself is recovered as soon as it is loaded. A fence after
    /// a subscriber's failure keeps what it saved, which still tells; one
    /// fenced before it recovered tells once it starts again, so `wait`
    /// waits for that rather than failing the source with the fence.
    pub(super) async fn fresh_start(&self, wait: bool) -> anyhow::Result<Option<bool>> {
        let Some(progress) = &self.bindings.progress else {
            return Ok(None);
        };
        let key = SourceProgressKey::Source(self.descriptor.id().clone());
        let recorded = |snapshot: &SourceProgressSnapshot| {
            snapshot.bootstrap_complete || snapshot.checkpoints.contains_key(&key)
        };
        let owner = &progress.owner;
        loop {
            let mut changes = vec![owner.subscribe()];
            let mut decided = true;
            let owners = if owner.is_port_view() {
                let snapshot = owner.snapshot();
                if !snapshot.recovered {
                    decided = false;
                    Vec::new()
                } else if recorded(&snapshot) {
                    return Ok(Some(false));
                } else {
                    owner
                        .subscriber_ids()
                        .iter()
                        .filter_map(|id| owner.subscriber_progress(id))
                        .collect()
                }
            } else {
                vec![owner.clone()]
            };
            for owner in owners {
                let mut updates = owner.subscribe();
                let snapshot = updates.borrow_and_update().clone();
                if !snapshot.recovered {
                    decided = false;
                    changes.push(updates);
                } else if recorded(&snapshot) {
                    return Ok(Some(false));
                }
            }
            if decided {
                return Ok(Some(true));
            }
            if !wait {
                return Ok(None);
            }
            futures::future::select_all(
                changes
                    .iter_mut()
                    .map(|changes| Box::pin(changes.changed())),
            )
            .await
            .0?;
        }
    }

    /// The lifecycle payload for one hook, bound to this object's identity.
    pub(super) fn lifecycle_request(&self, scope: &OperationScope) -> LifecycleRequest {
        LifecycleRequest::new(
            scope.operation_id(),
            self.descriptor.id().as_str(),
            scope.generation(),
        )
        .with_deadline(scope.remaining())
    }
    pub(in crate::plugins) fn with_batching(
        mut self,
        extension: abi::batching::PluginBatching,
    ) -> anyhow::Result<Self> {
        extension
            .header
            .validate::<abi::batching::PluginBatching>()?;
        anyhow::ensure!(
            extension.policy.is_some() && self.metadata.role == ComponentRole::Reaction,
            "invalid reaction batching extension"
        );
        self.batching = Some(extension);
        self.batching()?;
        Ok(self)
    }
    pub fn metadata(&self) -> &FactoryMetadata {
        &self.metadata
    }

    pub(in crate::plugins) fn bind_query_construction(
        &mut self,
        construction: QueryConstruction,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated && !self.pending && self.query_construction.is_none(),
            "configured query resources must bind once before activation"
        );
        self.query_bootstrap = construction.bootstrap.clone();
        if let Some(clock) = &construction.scheduling {
            self.processing
                .as_ref()
                .context("query clock requires indexed processing")?
                .bind_clock(clock)?;
        }
        let api = self
            .query_api
            .as_ref()
            .context("query has no query reader")?;
        if let Some(config) = &construction.configuration {
            self.query_api = Some(api.with_graph_configuration(config.clone())?);
        }
        self.query_construction = Some(Box::new(crate::plugins::factory::query::QueryBinding {
            construction,
        }));
        Ok(())
    }

    /// Completes a test control's drain once it has nothing more to do: no
    /// output this call, none awaiting confirmation and nothing to replay.
    pub(super) async fn finish_drain(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        if !outputs.is_empty()
            || self.pending
            || !self.bootstrap_replay.is_empty()
            || !self.test_clock.draining
        {
            return Ok(());
        }
        let (sequence, generation, persistent, publication) = match &self.query_construction {
            Some(binding) => {
                let (sequence, generation, persistent) = self
                    .query_api
                    .as_ref()
                    .context("query drain has no result reader")?
                    .output_frontier()
                    .await?;
                (
                    sequence,
                    generation,
                    persistent,
                    binding.construction.options.publication,
                )
            }
            None => self.output_frontier().await?,
        };
        self.test_clock
            .session
            .as_mut()
            .context("drain has no control session")?
            .complete(sequence, generation, persistent, publication);
        self.test_clock.draining = false;
        Ok(())
    }

    /// A continuous model's committed output head, from the replay reader of
    /// its `out` port (or else its first output with one): the sequence, the
    /// producer incarnation that identifies its output epoch, whether it
    /// persists, and its publication.
    async fn output_frontier(
        &self,
    ) -> anyhow::Result<(u64, u64, bool, drasi_lib::graph::QueryPublicationMode)> {
        let head = self.output_replay()?.committed_head().await?;
        let publication = self.processing.as_ref().map_or(
            drasi_lib::graph::QueryPublicationMode::Atomic,
            |processing| processing.publication(),
        );
        Ok((
            head.sequence(),
            head.producer().incarnation(),
            head.producer().persistent(),
            publication,
        ))
    }

    pub(super) fn output_replay(
        &self,
    ) -> anyhow::Result<Arc<dyn drasi_lib::graph::ReplayProvider>> {
        let readers = self
            .output_reads
            .as_ref()
            .context("a test clock requires output readers")?
            .readers();
        let out = PortId::try_new("out")?;
        Ok(readers
            .ports()
            .get(&out)
            .and_then(|port| port.replay())
            .or_else(|| readers.ports().values().find_map(|port| port.replay()))
            .context("a test clock requires an output replay reader")?
            .clone())
    }

    /// Read the actual indexed owner's committed input progress. This data-only
    /// view supplies no local source-retirement proof. Stop revokes old views.
    pub fn committed_input_progress(
        &self,
    ) -> anyhow::Result<Option<drasi_contracts::SourceProgressView>> {
        Ok(self
            .processing
            .as_ref()
            .map(|processing| processing.committed_input_progress())
            .transpose()?
            .flatten())
    }

    /// State used by a bootstrap provider in this component's actual processing
    /// transaction domain. The handle is inactive until its owner is opened.
    pub fn bootstrap_state(&self) -> Option<Arc<dyn drasi_contracts::BootstrapState>> {
        self.processing
            .as_ref()
            .map(|processing| processing.bootstrap_state())
    }

    /// The local progress resource published by this exact processing owner.
    /// Sources/coordinators must bind this handle, not a same-named replacement.
    pub fn processing_progress_owner(&self) -> Option<Arc<QuerySourceProgress>> {
        self.processing
            .as_ref()
            .and_then(|processing| processing.progress_owner())
    }

    /// Acquire actual index resources before an asserted graph captures this
    /// component's recovery contract. Processing remains inactive until start.
    pub async fn prepare_processing(&mut self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.activated,
            "processing resources must prepare before activation"
        );
        let Some(processing) = &mut self.processing else {
            return Ok(());
        };
        let result = processing.prepare().await;
        if let Err(error) = result {
            return match processing.close().await {
                Ok(()) => Err(error),
                Err(cleanup) => Err(drasi_lib::error::OperationFailures::new(
                    "processing preparation and cleanup failed",
                    vec![error, cleanup],
                )
                .into()),
            };
        }
        Ok(())
    }

    pub(super) fn begin_processing(
        &self,
    ) -> anyhow::Result<Option<crate::plugins::processing::ProcessingCall>> {
        if let Some(processing) = &self.processing {
            processing.output_ready()?;
            processing.progress_call()
        } else {
            Ok(None)
        }
    }

    pub(super) async fn outputs(
        &mut self,
        code: u32,
        input: &[u8],
        contexts: &[ExecutionContext],
    ) -> anyhow::Result<Vec<OutputEnvelope>> {
        if let Some(binding) = &self.telemetry_binding {
            binding.reset_processing_context()?;
        }
        let _query_timer = self.query_api.as_ref().map(|api| api.operation_timer());
        let progress_call = self
            .processing
            .as_ref()
            .map(|processing| processing.progress_call())
            .transpose()?
            .flatten();
        let reply = self.inner.call_inputs(code, input, contexts).await?;
        let result: wire::OutputBatch<'_> = wire::decode(&reply)?;
        anyhow::ensure!(
            result.query_observation.is_none() || self.metadata.capabilities.query_observations,
            "component returned undeclared query observations"
        );
        let observation = result
            .query_observation
            .map(|value| value.into_observation())
            .transpose()?;
        anyhow::ensure!(
            !result.pending || self.metadata.capabilities.continuations,
            "component returned undeclared continuation work"
        );
        reply.check_contexts(result.outputs.len())?;
        let total = result.outputs.len();
        let outputs = result
            .outputs
            .into_iter()
            .enumerate()
            .map(|(index, output)| {
                Ok(output
                    .into_output(&self.codec)?
                    .with_execution_context(reply.context(index, total)?))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        for output in &outputs {
            wire::check_port(
                &self.descriptor,
                &output.port,
                &output.envelope,
                PortDirection::Output,
            )?;
        }
        self.pending = result.pending;
        if let Some(api) = &self.query_api {
            api.observe_progress(&outputs, observation.as_ref())?;
            if let Some(reads) = self.output_reads.as_ref().filter(|_| observation.is_some()) {
                reads.published();
            }
        } else {
            anyhow::ensure!(
                observation.is_none(),
                "query observation has no query reader"
            );
        }
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(outputs)
    }
    pub(super) fn input(&self, input: &InputEnvelope) -> anyhow::Result<Vec<u8>> {
        wire::check_port(
            &self.descriptor,
            &input.port,
            &input.envelope,
            PortDirection::Input,
        )?;
        wire::encode(&wire::Envelope::input(input, &self.codec)?)
    }
    pub(in crate::plugins) fn into_transactional(self) -> anyhow::Result<PluginTransactionalProxy> {
        anyhow::ensure!(
            self.bindings.input_progress.is_none(),
            "graph-owned volatile input progress cannot be used inside a transaction"
        );
        anyhow::ensure!(
            self.metadata.capabilities.transactional,
            "component is not a transaction participant"
        );
        anyhow::ensure!(
            !self.metadata.capabilities.input_binding_updates,
            "transaction steps cannot receive graph input-binding updates"
        );
        let schema = |direction| -> anyhow::Result<Arc<Schema>> {
            let port = self
                .descriptor
                .ports()
                .iter()
                .find(|port| port.direction() == direction)
                .ok_or_else(|| anyhow::anyhow!("missing transaction port"))?;
            self.schemas
                .iter()
                .find(|schema| schema.descriptor() == port.schema())
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("missing transaction schema"))
        };
        let input = schema(PortDirection::Input)?;
        let output = schema(PortDirection::Output)?;
        Ok(PluginTransactionalProxy {
            component: self,
            input,
            output,
        })
    }
}
