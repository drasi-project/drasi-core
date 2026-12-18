// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The graph Component lifecycle of a plugin component.

use super::*;

#[async_trait]
impl Component for PluginComponentProxy {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        self.description.clone()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        self.claims.clone()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn bind_test_support(
        &mut self,
        inspector: &GraphInspector,
        generation: ComponentGeneration,
        clock: Option<drasi_lib::graph::TestClock>,
    ) {
        self.test_clock = TestClockState::default();
        if let Some(binding) = &self.query_construction {
            // A declared query's control comes with its scheduling resource.
            self.test_clock.observer =
                binding
                    .construction
                    .scheduling
                    .as_ref()
                    .and_then(|scheduling| {
                        scheduling.observe_query(
                            inspector,
                            self.descriptor.id().clone(),
                            generation,
                        )
                    });
            return;
        }
        let bound = (|| -> anyhow::Result<()> {
            if clock.is_some() {
                let capabilities = &self.metadata.capabilities;
                anyhow::ensure!(
                    capabilities.wakeups
                        && capabilities.continuations
                        && !capabilities.scheduled_processing,
                    "a test clock requires wakeups and continuations, \
                     without the scheduled-processing service"
                );
                self.output_replay()?;
                anyhow::ensure!(
                    self.processing.is_some(),
                    "a test clock requires host-owned processing"
                );
            }
            if let Some(processing) = &self.processing {
                processing.bind_test_clock(clock.as_ref().map(|clock| clock.physical_clock()))?;
            }
            Ok(())
        })();
        match bound {
            Ok(()) => {
                if let Some(clock) = clock {
                    self.test_clock.observer =
                        Some(clock.observe(inspector, self.descriptor.id().clone(), generation));
                    self.test_clock.clock = Some(clock);
                }
            }
            // Its control's requests then fail with this reason.
            Err(error) => {
                log::error!(
                    "Continuous model {} cannot use its test clock: {error:#}",
                    self.descriptor.id()
                );
                if let Some(clock) = clock {
                    clock.refuse(self.descriptor.id().clone(), error);
                }
            }
        }
    }
    fn query_api(&self) -> Option<Arc<QueryApi>> {
        self.query_api.clone()
    }
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        self.source_schema
            .as_ref()
            .map(|reader| reader.clone() as Arc<dyn SourceSchemaReader>)
    }
    fn output_readers(&self) -> OutputReaders {
        self.output_reads
            .as_ref()
            .map_or_else(OutputReaders::default, |reads| reads.readers())
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        if let Some(processing) = &self.processing {
            if processing.progress_owner().is_some() {
                return processing.recovery_contract();
            }
        }
        let recovery = match &self.bindings.progress {
            Some(progress) => {
                progress
                    .retention
                    .map_or_else(ComponentRecovery::default, |retention| {
                        ComponentRecovery::admitted(retention)
                            .replay_until(progress.owner.component_id().clone())
                    })
            }
            None => ComponentRecovery::default(),
        };
        let recovery = match self
            .bindings
            .position_policy
            .as_ref()
            .and_then(|binding| binding.policy.clone())
        {
            Some(policy) => recovery.with_subscriber_positions(policy),
            None => recovery,
        };
        match &self.bindings.input_progress {
            Some(progress) => recovery.with_volatile_input_progress(progress.clone()),
            None => recovery,
        }
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        let value = self.inner.configuration()?;
        self.metadata.configuration.validate(&value)?;
        Ok(value)
    }
    #[allow(
        clippy::misnamed_getters,
        reason = "factory construction bindings and component updates are distinct capabilities"
    )]
    /// A reaction with snapshot inputs also takes its bindings, to name the
    /// stream of a producer whose current contents are empty.
    fn binds_inputs(&self) -> bool {
        self.metadata.capabilities.input_binding_updates
            || !self.metadata.capabilities.snapshot_inputs.is_empty()
    }
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.binds_inputs(),
            "component does not support input-binding updates"
        );
        if self.metadata.capabilities.input_binding_updates {
            self.inner
                .unit(abi::operation::BIND_INPUTS, &wire::encode(&bindings)?)
                .await?;
        }
        self.input_bindings = bindings.to_vec();
        Ok(())
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.graph_control = Some(control.clone());
        if self.metadata.capabilities.control {
            control::bind(&self.inner, control);
        }
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        if let Some(processing) = &self.processing {
            processing.bind_bootstrap_ports(&ports);
        }
        match self.metadata.role {
            ComponentRole::Source => {
                // The provider's watermarks are the native source's own
                // positions, so they are the handover boundary unchanged.
                // One relay serves every activation, so the published control
                // handler stays current. Requests wait until `start` begins
                // an activation with the bound provider input.
                let relay = self
                    .bootstrap_relay
                    .get_or_insert_with(|| BootstrapRelay::new(Arc::new(|_| Ok(Vec::new()))));
                relay.end_activation();
                relay.bind(ports);
                // The plugin source answers whether a returning subscriber's
                // position can still be re-read, so a lost position resets
                // or fails only that subscriber at its start.
                if self.metadata.capabilities.reread_check {
                    let remote = self.inner.clone();
                    relay.bind_reread(Arc::new(move |after| {
                        let remote = remote.clone();
                        Box::pin(async move {
                            wire::decode(
                                &remote
                                    .call(abi::operation::REREAD_CHECK, &wire::encode(&after)?)
                                    .await?,
                            )
                        })
                    }));
                }
            }
            ComponentRole::ContinuousModel => {
                if let Some((snapshot, replay)) = self
                    .metadata
                    .capabilities
                    .output_snapshots
                    .first()
                    .and_then(|port| {
                        self.output_readers().ports().get(port).and_then(|readers| {
                            Some((readers.snapshot()?.clone(), readers.replay().cloned()))
                        })
                    })
                {
                    let server = self
                        .snapshot_server
                        .get_or_insert_with(|| BootstrapSnapshotServer::new(snapshot, replay));
                    server.bind(ports.clone());
                }
                if self.metadata.capabilities.provider_bootstrap().is_some() {
                    self.graph_bootstrap = Some(ports);
                }
            }
            ComponentRole::Reaction if !self.metadata.capabilities.snapshot_inputs.is_empty() => {
                self.starting_state = Some(ports);
            }
            _ => {}
        }
    }
    fn worker_failures(&self) -> Option<Arc<dyn WorkerFailures>> {
        Some(Arc::new(PluginWorkerFailures(self.inner.clone())))
    }
    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        let handler = self
            .metadata
            .capabilities
            .control
            .then(|| Arc::new(control::Handler(self.inner.clone())) as Arc<dyn ControlHandler>);
        let bootstrap = match (&self.bootstrap_relay, &self.snapshot_server) {
            (Some(relay), _) => relay.clone() as Arc<dyn ControlHandler>,
            (None, Some(server)) => server.clone() as Arc<dyn ControlHandler>,
            (None, None) => return handler,
        };
        Some(Arc::new(BootstrapControl { bootstrap, handler }))
    }
    fn requires_readiness_confirmation(&self) -> bool {
        self.metadata.capabilities.readiness
    }
    async fn initialize(&mut self, context: &InitializeContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::INITIALIZE,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    async fn pause(&mut self, context: &PauseContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::PAUSE,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    async fn resume(&mut self, context: &ResumeContext) -> anyhow::Result<()> {
        let request = self.lifecycle_request(context.scope());
        self.inner
            .lifecycle(
                abi::operation::RESUME,
                &request,
                context.scope().cancellation(),
            )
            .await
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        self.management
            .is_some()
            .then_some(self as &dyn ComponentManagement)
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        if self.management.is_some() {
            Some(self)
        } else {
            None
        }
    }
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        if context.scope().cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled().into());
        }
        anyhow::ensure!(
            self.update
                .get_mut()
                .as_ref()
                .is_none_or(updates::UpdateState::permits_activation),
            "component cannot start with an unfinished or damaging update"
        );
        if self.inner.stopping.load(Ordering::Acquire)
            || self.inner.retiring.load(Ordering::Acquire)
        {
            return Err(operation_failure(Failure::closed()));
        }
        self.bind_graph_bootstrap()?;
        let unconnected = context.unconnected_inputs()
            && self.graph_bootstrap.is_some()
            && self.bootstrap.is_none()
            && self.query_bootstrap.is_none();
        // Connected inputs, none of which carries initial state: an empty
        // bootstrap initializes a continuous model configured to bootstrap.
        let stateless_inputs = !unconnected
            && self.bootstrap.is_none()
            && self
                .graph_bootstrap
                .as_ref()
                .is_some_and(|ports| ports.inputs().is_empty());
        anyhow::ensure!(
            self.metadata.capabilities.provider_bootstrap().is_none()
                || self.metadata.capabilities.durable_bootstrap.is_some()
                || self.metadata.capabilities.bootstrap_optional
                || unconnected
                || self.bootstrap.is_some(),
            "bootstrap subscriber requires a bound provider"
        );
        anyhow::ensure!(
            !self
                .bootstrap
                .as_ref()
                .is_some_and(|binding| binding.needs_cleanup()),
            "bootstrap requires successful cleanup before restarting"
        );
        if self.metadata.capabilities.durable_bootstrap.is_some()
            || self.metadata.capabilities.bootstrap_optional
        {
            let status: drasi_contracts::BootstrapStatus = wire::decode(
                &self
                    .inner
                    .call(abi::operation::BOOTSTRAP_STATUS, &[])
                    .await?,
            )?;
            anyhow::ensure!(
                unconnected || stateless_inputs || status.configured == self.bootstrap.is_some(),
                "bootstrap configuration requires its actual provider before initialization"
            );
        }
        self.activated = true;
        *self.stop.get_mut() = StopState::default();
        self.stop.get_mut().cleanup_complete = false;
        if let Some(reads) = &self.output_reads {
            reads.advance();
        }
        if let Some(schema) = &self.source_schema {
            schema.advance();
        }
        {
            let binding = self.inner.control.lock_checked("control binding")?;
            if let Some(error) = &binding.error {
                return Err(operation_failure(error.clone()));
            }
        }
        // Caller-owned resolution is cancelled with this activation. Nothing is
        // cached on the proxy or sent to native code until resolution succeeds.
        let mut request = self.lifecycle_request(context.scope());
        request.unconnected_inputs = unconnected;
        request.state_subscribers = context.state_subscribers();
        // The graph assigns every data output's incarnation; the plugin is
        // given them and never chooses one.
        let incarnations = self
            .descriptor
            .ports()
            .iter()
            .filter(|port| {
                port.direction() == drasi_lib::graph::PortDirection::Output
                    && port.kind() == drasi_lib::graph::PortKind::Data
            })
            .map(|port| Ok((port.id().clone(), context.output_incarnation(port.id())?)))
            .collect::<anyhow::Result<_>>()?;
        request = request
            .with_output_sequence_floors(context.output_sequence_floors().clone())
            .with_output_incarnations(incarnations);
        if let Some(relay) = &self.bootstrap_relay {
            relay.begin_activation();
            self.live_hold_decided = false;
            request = request.with_fresh_start(self.fresh_start(false).await?);
        }
        if let Some((identity, endpoint)) = &self.identity {
            request = request.with_credentials(identity.resolve(endpoint).await?);
        }
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(operation_failure(Failure::closed()));
        }
        if let Some(binding) = &self.output_snapshots {
            binding.activate()?;
        }
        if let Some(binding) = &self.credentials {
            binding.activate()?;
        }
        if let Some(processing) = &mut self.processing {
            processing.clear_failed_start()?;
            processing.set_persistent_connections(context.persistent_connections().clone())?;
        }
        let progress_call = self
            .processing
            .as_ref()
            .map(|processing| processing.progress_call())
            .transpose()?
            .flatten();
        let result = async {
            if let Some(processing) = &mut self.processing {
                processing.open().await?;
            }
            self.inner
                .lifecycle(
                    abi::operation::START,
                    &request,
                    context.scope().cancellation(),
                )
                .await?;
            self.deliver_starting_state().await?;
            if let Some(bootstrap) = &mut self.bootstrap {
                let bindings = self
                    .metadata
                    .capabilities
                    .input_binding_updates
                    .then_some(self.input_bindings.as_slice());
                self.bootstrap_replay = Box::pin(bootstrap.initialize(
                    &self.inner,
                    &self.codec,
                    bindings,
                    self.processing.as_mut().zip(context.rebuild_destinations()),
                    context.retained_inputs(),
                ))
                .await?
                .into();
            } else if unconnected
                || self.metadata.capabilities.durable_bootstrap.is_some()
                || self.metadata.capabilities.bootstrap_optional
            {
                if !unconnected {
                    let status: drasi_contracts::BootstrapStatus = wire::decode(
                        &self
                            .inner
                            .call(abi::operation::BOOTSTRAP_STATUS, &[])
                            .await?,
                    )?;
                    anyhow::ensure!(
                        stateless_inputs && status.configured
                            || !status.configured && status.complete,
                        "durable bootstrap requires a bound provider"
                    );
                }
                let completion = if self.metadata.capabilities.quiescent_bootstrap.is_none() {
                    wire::encode(&drasi_plugin_sdk::__host::bootstrap::Completed::from(
                        drasi_contracts::BootstrapCompletion::default(),
                    ))?
                } else {
                    Vec::new()
                };
                self.inner
                    .unit(abi::operation::BOOTSTRAP_COMPLETE, &completion)
                    .await?;
            }
            if let Some(processing) = &self.processing {
                processing.progress_ready()?;
                if let Some(binding) = &mut self.query_construction {
                    if let Some(scheduling) = &binding.construction.scheduling {
                        processing.bind_scheduling(scheduling)?;
                        self.test_clock.session = scheduling.connect_test_control()?;
                    }
                } else if let Some(clock) = &self.test_clock.clock {
                    self.test_clock.session = Some(clock.connect()?);
                }
            }
            if let Some(api) = &self.query_api {
                api.initialize_progress().await?;
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        let owned_cleanup = self.bootstrap.is_some()
            || self
                .metadata
                .capabilities
                .committed_input_progress
                .is_some();
        match result {
            Err(error) if owned_cleanup => {
                let scope = context.scope();
                let cleanup = StopContext::new(
                    OperationScope::new(
                        format!("{}/abort", scope.operation_id()),
                        scope.component_id(),
                        scope.generation(),
                        scope.deadline(),
                        scope.cancellation().clone(),
                    ),
                    StopMode::Abort,
                );
                let cleaned = self.stop(&cleanup).await.and_then(|()| {
                    self.processing
                        .as_mut()
                        .map_or(Ok(()), |processing| processing.fail_start())
                });
                match cleaned {
                    Ok(()) => Err(error),
                    Err(cleanup) => Err(drasi_lib::error::OperationFailures::new(
                        "startup and owned initialization cleanup failed",
                        vec![error, cleanup],
                    )
                    .into()),
                }
            }
            Err(error) => {
                if let Some(binding) = &self.output_snapshots {
                    binding.deactivate();
                }
                if let Some(binding) = &self.credentials {
                    binding.deactivate();
                }
                if let Some(processing) = &mut self.processing {
                    let closed = processing.close().await;
                    if let Err(cleanup) = closed.and_then(|()| processing.fail_start()) {
                        return Err(drasi_lib::error::OperationFailures::new(
                            "startup and indexed processing cleanup failed",
                            vec![error, cleanup],
                        )
                        .into());
                    }
                }
                Err(error)
            }
            Ok(()) => {
                self.pending = self.metadata.capabilities.startup_continuation;
                if let Some(reads) = &self.output_reads {
                    reads.recovery_ready();
                }
                if let Some(call) = progress_call {
                    call.complete();
                }
                Ok(())
            }
        }
    }
    async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
        if self.inner.retiring.load(Ordering::Acquire) {
            return Err(operation_failure(Failure::closed()));
        }
        let cleanup_call = self
            .processing
            .as_ref()
            .map(|processing| processing.cleanup_call())
            .transpose()?
            .flatten();
        self.inner
            .cancel_operations_except(Some(abi::operation::STOP));
        if let Some(relay) = &self.bootstrap_relay {
            relay.end_activation();
        }
        if let Some(reads) = &self.output_reads {
            reads.advance();
        }
        if let Some(schema) = &self.source_schema {
            schema.advance();
        }
        self.test_clock.session.take();
        self.test_clock.draining = false;
        if let Some(binding) = &mut self.query_construction {
            if let Some(scheduling) = &binding.construction.scheduling {
                scheduling.suspend();
            }
        }
        self.inner.stopping.store(true, Ordering::Release);
        if let Some(processing) = &self.processing {
            processing.suspend_progress()?;
        }
        if let Some(bootstrap) = &mut self.bootstrap {
            bootstrap.stop().await?;
        }
        // An activation's control attachment may be retired. Bind the actual
        // edge again on start; an explicitly supplied provider is unaffected.
        if self.graph_bootstrap_bound {
            self.bootstrap = None;
            self.graph_bootstrap_bound = false;
        }
        if !self.stop.get_mut().completed {
            if self.stop.get_mut().operation.is_none() {
                let request = self
                    .lifecycle_request(context.scope())
                    .with_stop_mode(context.mode());
                self.stop.get_mut().operation = Some(self.inner.begin(
                    abi::operation::STOP,
                    &wire::encode(&request)?,
                    None,
                )?);
            }
            // Retain the accepted STOP and its readers across caller cancellation
            // or timeout. A retry polls this same operation.
            let result = self
                .stop
                .get_mut()
                .operation
                .as_mut()
                .context("owned stop operation")?
                .await;
            self.stop.get_mut().operation.take();
            anyhow::ensure!(
                result.map_err(lifecycle_failure)?.is_empty(),
                "unit operation returned unexpected data"
            );
            self.stop.get_mut().completed = true;
        }
        if let Some(binding) = &self.output_snapshots {
            binding.deactivate();
        }
        if let Some(binding) = &self.credentials {
            binding.deactivate();
        }
        if let Some(binding) = &self.output_snapshots {
            binding.ensure_quiesced()?;
        }
        self.inner
            .timing_resolver
            .lock_checked("timing resolver")?
            .take();
        self.inner
            .has_timing_resolver
            .store(false, Ordering::Release);
        if let Some(processing) = &mut self.processing {
            processing.close().await?;
        }
        self.stop.get_mut().cleanup_complete = true;
        self.bootstrap_replay.clear();
        if let Some(reads) = &self.output_reads {
            reads.recovery_ready();
        }
        self.inner.stopping.store(false, Ordering::Release);
        if let Some(call) = cleanup_call {
            call.complete();
        }
        Ok(())
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        // Every deletion erases: the plugin erases what it owns (nothing,
        // for most), and the Host what it keeps for the component.
        let erase = context.erases_owned_state();
        anyhow::ensure!(
            self.stop.get_mut().cleanup_complete && !self.inner.stopping.load(Ordering::Acquire),
            "disposal requires successfully stopped work"
        );
        self.inner
            .cancel_operations_except(Some(abi::operation::DISPOSE));
        self.inner.retiring.store(true, Ordering::Release);
        if let Some(schema) = &self.source_schema {
            schema.retire();
        }
        if let Some(reads) = &self.output_reads {
            reads.retire();
        }
        let mut request = self.lifecycle_request(context.scope()).with_dispose(
            context.reason(),
            context.intent(),
            context.attempt(),
        );
        if !erase {
            if let Some(processing) = &mut self.processing {
                processing.close().await?;
            }
            return self.run_dispose(&request).await;
        }
        // Erasure may have to reach the external system without any start in
        // this process, so a bound factory receives freshly resolved
        // activation credentials. A retry that polls the accepted operation
        // resolves nothing.
        if let Some((identity, endpoint)) = &self.identity {
            let state = self.disposal.get_mut();
            if !state.completed && state.operation.is_none() {
                request = request.with_credentials(identity.resolve(endpoint).await?);
            }
        }
        // Erasure needs the owned processing state open while native code
        // removes it; it is closed again whatever the outcome.
        self.activated = true;
        if let Some(binding) = &self.credentials {
            binding.activate()?;
        }
        let result = async {
            let state = self.disposal.get_mut();
            if !state.completed && state.operation.is_none() {
                if let Some(processing) = &mut self.processing {
                    if processing.needs_cleanup()? {
                        processing.close().await?;
                    }
                    processing.open().await?;
                }
            }
            self.run_dispose(&request).await?;
            // The plugin may read its state while erasing; the Host removes it
            // after, idempotently on a retried disposal.
            if let Some(binding) = &self.component_state {
                binding.erase().await?;
            }
            Ok(())
        }
        .await;
        if let Some(binding) = &self.credentials {
            binding.deactivate();
        }
        let cleanup = match &mut self.processing {
            Some(processing) => processing.close().await,
            None => Ok(()),
        };
        match (result, cleanup) {
            (Ok(()), Ok(())) => Ok(()),
            (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
            (Err(error), Err(cleanup)) => Err(drasi_lib::error::OperationFailures::new(
                "state erasure and processing cleanup failed",
                vec![error, cleanup],
            )
            .into()),
        }
    }
}

impl PluginComponentProxy {
    /// The bootstrap relay a source serves its subscribers' sessions with.
    #[cfg(test)]
    pub(in crate::plugins) fn bootstrap_relay(&self) -> Option<Arc<BootstrapRelay>> {
        self.bootstrap_relay.clone()
    }

    /// Retain an accepted DISPOSE across caller cancellation; a retry polls it.
    pub(super) async fn run_dispose(&mut self, request: &LifecycleRequest) -> anyhow::Result<()> {
        let state = self.disposal.get_mut();
        if state.completed {
            return Ok(());
        }
        if state.operation.is_none() {
            state.operation = Some(self.inner.begin(
                abi::operation::DISPOSE,
                &wire::encode(request)?,
                None,
            )?);
        }
        let result = state
            .operation
            .as_mut()
            .context("owned dispose operation")?
            .await;
        state.operation.take();
        anyhow::ensure!(
            result.map_err(lifecycle_failure)?.is_empty(),
            "disposal returned unexpected data"
        );
        state.completed = true;
        if let Some(source) = self
            .source_coordinator
            .as_ref()
            .filter(|source| source.owned)
        {
            // Each bootstrap session reports its own failure to its subscriber; a
            // session cut short by the stop must not fail the source's disposal.
            if let Err(error) =
                drasi_lib::graph::ResourceCleanup::shutdown(source.coordinator.as_ref()).await
            {
                log::warn!(
                    "Source {} bootstrap coordinator stopped with a failed session: {chain_error}",
                    self.descriptor.id(),
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
        Ok(())
    }
}
