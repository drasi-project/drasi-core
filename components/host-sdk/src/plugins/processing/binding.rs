// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The processing binding's operations: bind, start, stop, reset, retire and cleanup of a host-owned index session.

use super::*;
use drasi_contracts::sync::MutexExt;

impl ProcessingBinding {
    /// What the bound processing provider provides: `persistence` exactly
    /// when it is persistent.
    pub(in crate::plugins) fn claims(&self) -> Vec<drasi_lib::graph::Claim> {
        drasi_lib::graph::state_store_claims(self.provider.as_ref())
    }

    pub(in crate::plugins) fn new(
        provider: Arc<dyn StateStore>,
        graph: String,
        component: ComponentId,
    ) -> Self {
        Self {
            state: Arc::new(State {
                component: component.clone(),
                progress: None,
                output: None,
                scheduling: None,
                live: Mutex::new(Live {
                    owner: None,
                    active: false,
                    prepared: false,
                    cancel: CancellationToken::new(),
                    runtime: None,
                    outstanding: 0,
                    quiesced: false,
                }),
                settled: Notify::new(),
            }),
            provider,
            graph,
            component,
            opening: Mutex::new(None),
            runtime: None,
            volatile_processing: false,
            non_atomic_publication: false,
            replacement: false,
            failed_start: false,
        }
    }

    pub(in crate::plugins) fn with_volatile_processing(mut self, supported: bool) -> Self {
        self.volatile_processing = supported && self.provider.durability().is_volatile();
        self
    }

    pub(in crate::plugins) fn with_replacement(mut self, replacement: bool) -> Self {
        self.replacement = replacement;
        self
    }

    pub(in crate::plugins) fn with_scheduling(
        mut self,
        enabled: bool,
        clock: Option<Arc<dyn drasi_contracts::PhysicalClock>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            enabled || clock.is_none(),
            "a scheduling clock requires negotiated scheduled processing"
        );
        if enabled {
            anyhow::ensure!(
                !self.provider.durability().is_volatile()
                    && !self.volatile_processing
                    && !self.non_atomic_publication
                    && self.state.progress.is_some(),
                "scheduled processing requires persistent atomic input progress"
            );
            Arc::get_mut(&mut self.state)
                .context("scheduling must bind before export")?
                .scheduling = Some(Arc::new(scheduling::Scheduling::new(clock)));
        }
        Ok(self)
    }

    pub(in crate::plugins) fn with_publication(
        mut self,
        mode: drasi_lib::graph::QueryPublicationMode,
        supported: bool,
    ) -> anyhow::Result<Self> {
        self.non_atomic_publication = !self.provider.durability().is_volatile()
            && mode == drasi_lib::graph::QueryPublicationMode::NonAtomic;
        anyhow::ensure!(
            !self.non_atomic_publication || supported,
            "factory does not support persistent non-atomic publication"
        );
        Ok(self)
    }

    #[cfg(test)]
    pub(in crate::plugins) fn with_committed_input_progress(
        self,
        port: Option<drasi_contracts::PortId>,
    ) -> anyhow::Result<Self> {
        self.with_committed_input_progress_owner(port, None)
    }

    pub(in crate::plugins) fn with_committed_input_progress_owner(
        mut self,
        port: Option<drasi_contracts::PortId>,
        owner: Option<Arc<drasi_lib::graph::QuerySourceProgress>>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            port.is_some() || owner.is_none(),
            "processing does not expose committed input progress"
        );
        if let Some(port) = port {
            Arc::get_mut(&mut self.state)
                .ok_or_else(|| anyhow::anyhow!("processing progress must bind before export"))?
                .progress = Some(Arc::new(progress::Progress::with_reader(
                self.graph.clone(),
                self.component.clone(),
                port,
                owner,
                self.volatile_processing,
                self.non_atomic_publication,
                self.replacement,
            )?));
        }
        Ok(self)
    }

    pub(in crate::plugins) fn with_durable_output(
        mut self,
        enabled: bool,
        codec: Arc<drasi_contracts::BinaryEnvelopeCodec>,
    ) -> anyhow::Result<Self> {
        if enabled && !self.volatile_processing {
            anyhow::ensure!(
                self.state.progress.is_some(),
                "durable output requires committed input progress"
            );
            Arc::get_mut(&mut self.state)
                .ok_or_else(|| anyhow::anyhow!("durable output must bind before export"))?
                .output = Some(Arc::new(output::Output::new(
                self.component.clone(),
                self.graph.clone(),
                codec,
                !self.non_atomic_publication,
            )));
        }
        Ok(self)
    }

    pub(in crate::plugins) fn committed_input_progress(
        &self,
    ) -> anyhow::Result<Option<drasi_contracts::SourceProgressView>> {
        self.state
            .progress
            .as_ref()
            .map(|progress| progress.view())
            .transpose()
    }

    pub(in crate::plugins) fn bootstrap_state(&self) -> Arc<dyn drasi_contracts::BootstrapState> {
        Arc::new(bootstrap_state::ProcessingBootstrapState::new(
            Arc::downgrade(&self.state),
        ))
    }

    pub(in crate::plugins) fn bind_bootstrap_ports(
        &self,
        ports: &drasi_lib::graph::BootstrapPorts,
    ) {
        if let Some(progress) = &self.state.progress {
            progress.bind_bootstrap_ports(ports.clone());
        }
    }

    pub(in crate::plugins) fn progress_owner(
        &self,
    ) -> Option<Arc<drasi_lib::graph::QuerySourceProgress>> {
        self.state
            .progress
            .as_ref()
            .map(|progress| progress.owner_reader())
    }

    pub(in crate::plugins) fn bind_scheduling(
        &self,
        scheduling: &drasi_lib::graph::QuerySchedulingResource,
    ) -> anyhow::Result<()> {
        let live = self.state.live.lock_checked("processing state")?;
        let owner = live
            .owner
            .as_ref()
            .context("query scheduling requires active processing resources")?;
        scheduling.bind_processing(owner);
        Ok(())
    }

    pub(in crate::plugins) fn bind_clock(
        &self,
        clock: &Arc<drasi_lib::graph::QuerySchedulingResource>,
    ) -> anyhow::Result<()> {
        self.state
            .progress
            .as_ref()
            .context("query clock requires its processing owner")?
            .bind_clock(clock)
    }

    /// The publication of the bound processing.
    pub(in crate::plugins) fn publication(&self) -> drasi_lib::graph::QueryPublicationMode {
        if self.non_atomic_publication {
            drasi_lib::graph::QueryPublicationMode::NonAtomic
        } else {
            drasi_lib::graph::QueryPublicationMode::Atomic
        }
    }

    /// Selects an activation's physical clock, or restores system time.
    pub(in crate::plugins) fn bind_test_clock(
        &self,
        clock: Option<Arc<dyn drasi_contracts::PhysicalClock>>,
    ) -> anyhow::Result<()> {
        match &self.state.progress {
            Some(progress) => progress.bind_test_clock(clock),
            None if clock.is_none() => Ok(()),
            None => anyhow::bail!("a test clock requires committed input progress"),
        }
    }

    // INVARIANT: volatile processing progress
    #[allow(clippy::expect_used)]
    pub(in crate::plugins) fn recovery_contract(&self) -> drasi_lib::graph::ComponentRecovery {
        let mut recovery = drasi_lib::graph::ComponentRecovery::default();
        {
            let live = self.state.live.lock_recover();
            {
                if let Some(owner) = &live.owner {
                    if self.volatile_processing {
                        return recovery.with_committed_progress(
                            self.progress_owner().expect("volatile processing progress"),
                        );
                    }
                    if !self.non_atomic_publication {
                        if let Ok(actual) =
                            drasi_lib::graph::ComponentRecovery::transactional(owner.resources())
                        {
                            recovery = actual;
                        }
                    }
                }
            }
        }
        if let Some(progress) = self.progress_owner() {
            recovery = recovery.with_committed_progress(progress);
        }
        if let Some(output) = &self.state.output {
            recovery = recovery.with_output_bindings(output.publication.clone());
        }
        recovery
    }

    pub(in crate::plugins) fn progress_call(&self) -> anyhow::Result<Option<progress::Call>> {
        self.state.progress_call()
    }

    pub(in crate::plugins) fn cleanup_call(&self) -> anyhow::Result<Option<progress::Call>> {
        self.state
            .progress
            .as_ref()
            .map(|progress| progress.cleanup_call())
            .transpose()
    }

    pub(in crate::plugins) async fn bind_outputs(
        &mut self,
        bindings: &drasi_lib::graph::OutputBindings,
    ) -> anyhow::Result<()> {
        let Some(output) = &self.state.output else {
            anyhow::ensure!(
                bindings.destinations().is_empty(),
                "component does not track durable output destinations"
            );
            return Ok(());
        };
        let (owner, cancel) = {
            let mut live = self.state.live.lock_checked("processing state")?;
            anyhow::ensure!(
                live.active && live.outstanding < MAX_OPERATIONS,
                "output binding requires an active processing owner"
            );
            let owner = live
                .owner
                .clone()
                .ok_or_else(|| anyhow::anyhow!("output binding owner is missing"))?;
            live.outstanding += 1;
            (owner, live.cancel.clone())
        };
        let _owned = OperationGuard(self.state.clone());
        let _serial = self
            .state
            .progress
            .as_ref()
            .context("durable output progress")?
            .serial
            .lock()
            .await;
        output.validate_bindings(&owner, bindings)?;
        let call = self.progress_call()?;
        let draft = Arc::new(output::Draft::new(output, false)?);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => anyhow::bail!("output binding was cancelled"),
            result = async {
                if owner.is_transaction_group_member() {
                    owner.run_with_mutations(async {
                        draft.bind(owner.resources(), &self.component, bindings).await.map_err(operation_error)?;
                        Ok(((), vec![Box::new(Publication {
                            owner: Arc::downgrade(&owner), progress: None, output: Some(draft.clone()),
                            scheduling: None,
                        }) as Box<dyn drasi_core::graph::TransactionGroupMutation>]))
                    }).await
                } else {
                    owner.run(async {
                        draft.bind(owner.resources(), &self.component, bindings).await.map_err(operation_error)?;
                        Ok(())
                    }).await
                }
            } => result?,
        }
        if !owner.is_transaction_group_member() {
            draft.publish()?;
        }
        output.bound();
        if let Some(call) = call {
            call.complete();
        }
        Ok(())
    }

    pub(in crate::plugins) fn output_ready(&self) -> anyhow::Result<()> {
        if let Some(output) = &self.state.output {
            output.ensure_bound()?;
        }
        Ok(())
    }

    pub(in crate::plugins) fn needs_cleanup(&self) -> anyhow::Result<bool> {
        let owned = self
            .state
            .live
            .lock_checked("processing state")?
            .owner
            .is_some();
        Ok(owned || self.opening.lock_checked("processing opening")?.is_some())
    }

    pub(in crate::plugins) fn progress_ready(&self) -> anyhow::Result<()> {
        if let Some(progress) = &self.state.progress {
            progress.ready()?;
        }
        Ok(())
    }

    pub(in crate::plugins) fn suspend_progress(&self) -> anyhow::Result<()> {
        if let Some(scheduling) = &self.state.scheduling {
            scheduling.suspend()?;
        }
        if let Some(progress) = &self.state.progress {
            progress.suspend()?;
        }
        Ok(())
    }

    pub(super) fn fence_progress(&self) -> anyhow::Result<()> {
        if let Some(progress) = &self.state.progress {
            progress.fail()?;
        }
        self.suspend_progress()
    }

    /// Fence the progress view after a failed start has been cleaned up. The
    /// cleanup reset the view, so a subscriber waiting for this component to become
    /// ready, such as a source waiting for its subscribers, would otherwise wait
    /// for an activation that has already ended.
    pub(in crate::plugins) fn fail_start(&mut self) -> anyhow::Result<()> {
        if let Some(progress) = &self.state.progress {
            progress.fail()?;
            self.failed_start = true;
        }
        Ok(())
    }

    /// Notes the producer streams whose connection to this component provides
    /// `persistence` at this activation
    /// ([`drasi_lib::graph::StartContext::persistent_connections`]).
    pub(in crate::plugins) fn set_persistent_connections(
        &self,
        streams: std::collections::BTreeSet<drasi_contracts::StreamId>,
    ) -> anyhow::Result<()> {
        if let Some(progress) = &self.state.progress {
            progress.set_persistent_connections(streams)?;
        }
        Ok(())
    }

    /// Clear a failed start's fence before the next activation, as its cleanup
    /// would have done.
    pub(in crate::plugins) fn clear_failed_start(&mut self) -> anyhow::Result<()> {
        if !std::mem::take(&mut self.failed_start) {
            return Ok(());
        }
        let Some(progress) = &self.state.progress else {
            return Ok(());
        };
        let quiesced = {
            let live = self.state.live.lock_checked("processing state")?;
            live.owner.clone().filter(|_| live.quiesced)
        };
        match quiesced {
            Some(owner) => progress.reset_after_quiesce(&owner),
            None => progress.reset(),
        }
    }

    pub(in crate::plugins) fn table(&self) -> Processing {
        Processing {
            header: abi::Header::new::<Processing>(),
            context: Arc::as_ptr(&self.state).cast_mut().cast(),
            retain: Some(transport::retain_arc::<State>),
            release: Some(transport::release_arc::<State>),
            run: Some(run),
        }
    }

    pub(in crate::plugins) fn with_table<T>(&self, use_table: impl FnOnce(&Processing) -> T) -> T {
        if self.state.scheduling.is_some() {
            let table = ScheduledProcessing {
                processing: Processing {
                    header: abi::Header::new::<ScheduledProcessing>(),
                    ..self.table()
                },
                observe: Some(scheduling::observe),
            };
            use_table(&table.processing)
        } else {
            use_table(&self.table())
        }
    }

    pub(in crate::plugins) async fn open(&mut self) -> anyhow::Result<()> {
        self.acquire(true).await?;
        if let Some(scheduling) = &self.state.scheduling {
            let progress = self
                .state
                .progress
                .as_ref()
                .context("missing scheduling progress")?;
            let _serial = progress.serial.lock().await;
            let owner = self
                .state
                .live
                .lock_checked("processing state")?
                .owner
                .clone()
                .context("missing scheduling transaction owner")?;
            scheduling.recover(&owner).await?;
        }
        Ok(())
    }

    pub(in crate::plugins) async fn prepare(&mut self) -> anyhow::Result<()> {
        self.acquire(false).await
    }

    pub(super) async fn acquire(&mut self, activate: bool) -> anyhow::Result<()> {
        let progress_call = self.progress_call()?;
        {
            let mut live = self.state.live.lock_checked("processing state")?;
            if live.active || live.prepared {
                anyhow::ensure!(
                    activate || !live.active,
                    "cannot prepare active processing resources"
                );
                if activate {
                    self.runtime = Some(Handle::try_current()?);
                    live.runtime = self.runtime.clone();
                    live.active = true;
                    live.prepared = false;
                    live.quiesced = false;
                    if live.cancel.is_cancelled() {
                        live.cancel = CancellationToken::new();
                        live.quiesced = false;
                    }
                }
                if let Some(call) = progress_call {
                    call.complete();
                }
                return Ok(());
            }
            anyhow::ensure!(
                live.owner.is_none(),
                "processing must finish cleanup before restarting"
            );
        }
        let opening = self.opening.get_mut_checked("processing open state")?;
        if opening.is_none() {
            self.runtime = Some(Handle::try_current()?);
            let provider = self.provider.clone();
            let graph = self.graph.clone();
            let component = self.component.clone();
            *opening = Some(Box::pin(async move {
                provider.create_indexes(&graph, &component).await
            }));
        }
        // Keep the accepted provider operation in the binding if this caller is
        // cancelled; stop or Drop still owns its eventual resource cleanup.
        let result = opening.as_mut().context("opening retained")?.await;
        *opening = None;
        let owner = Arc::new(Transaction::for_processing(result?));
        let mut live = self.state.live.lock_checked("processing state")?;
        live.cancel = CancellationToken::new();
        live.runtime = self.runtime.clone();
        live.owner = Some(owner.clone());
        if let Some(scheduling) = &self.state.scheduling {
            scheduling.validate(&owner)?;
        }
        if let Some(progress) = &self.state.progress {
            progress.bind_owner(&owner)?;
        }
        if let Some(output) = &self.state.output {
            output.bind_owner(&self.provider, &owner)?;
        }
        live.active = activate;
        live.prepared = !activate;
        if let Some(call) = progress_call {
            call.complete();
        }
        Ok(())
    }

    pub(in crate::plugins) async fn close(&mut self) -> anyhow::Result<()> {
        // Closing resets the progress view, which also clears a failed start.
        self.failed_start = false;
        let cleanup_call = self.cleanup_call()?;
        self.suspend_progress()?;
        let owner = {
            let mut live = self.state.live.lock_checked("processing state")?;
            live.active = false;
            live.prepared = false;
            live.cancel.cancel();
            live.owner.clone()
        };
        loop {
            let settled = self.state.settled.notified();
            if self
                .state
                .live
                .lock_checked("processing state")?
                .outstanding
                == 0
            {
                break;
            }
            settled.await;
        }
        let opening = self.opening.get_mut_checked("processing open state")?;
        let owner = match (owner, opening.as_mut()) {
            (Some(owner), _) => Some(owner),
            (None, Some(pending)) => {
                let result = pending.await;
                *opening = None;
                let owner = Arc::new(Transaction::for_processing(result?));
                self.state.live.lock_checked("processing state")?.owner = Some(owner.clone());
                Some(owner)
            }
            (None, None) => None,
        };
        if let Some(owner) = owner {
            // A healthy volatile owner the progress adopted is kept, quiesced,
            // for the next start; one a failed start never adopted is closed.
            let adopted = match &self.state.progress {
                Some(progress) => progress.is_bound_to(&owner)?,
                None => false,
            };
            if self.volatile_processing && !owner.recovery_required() && adopted {
                owner.quiesce().await?;
                {
                    let mut live = self.state.live.lock_checked("processing state")?;
                    live.prepared = true;
                    live.quiesced = true;
                }
                self.state
                    .progress
                    .as_ref()
                    .context("volatile processing progress")?
                    .reset_after_quiesce(&owner)?;
                if let Some(call) = cleanup_call {
                    call.complete();
                }
                return Ok(());
            }
            match &self.state.output {
                Some(output) => output.publication.close_standalone_owner(&owner).await?,
                None => owner.shutdown().await?,
            }
            self.state.live.lock_checked("processing state")?.owner = None;
        }
        if let Some(progress) = &self.state.progress {
            progress.discard_volatile_state().await?;
            progress.reset()?;
        }
        if let Some(call) = cleanup_call {
            call.complete();
        }
        Ok(())
    }
}

impl Drop for ProcessingBinding {
    fn drop(&mut self) {
        let retirement = match self.needs_cleanup() {
            Ok(false) => self
                .state
                .progress
                .as_ref()
                .map_or(Ok(()), |progress| progress.retire_closed()),
            Ok(true) => self.fence_progress(),
            Err(error) => {
                log::error!(
                    "processing cleanup state of {} unavailable: {chain_error}",
                    self.component,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
                self.fence_progress()
            }
        };
        if let Err(error) = retirement {
            log::error!(
                "committed progress retirement of {} failed: {chain_error}",
                self.component,
                chain_error = drasi_contracts::ErrorChain(&error)
            );
        }
        let (owner, quiesced) = {
            let mut live = self.state.live.lock_recover();
            live.active = false;
            live.cancel.cancel();
            (live.owner.take(), live.quiesced && live.outstanding == 0)
        };
        if let Some(owner) = &owner {
            if let Some(cleanup) = owner.resources().cleanup() {
                cleanup.cancel();
            }
        }
        let opening = self.opening.get_mut_recover().take();
        if owner.is_none() && opening.is_none() {
            return;
        }
        if self.volatile_processing && quiesced && opening.is_none() {
            return;
        }
        let state = self.state.clone();
        if let Some(runtime) = self.runtime.clone().or_else(|| Handle::try_current().ok()) {
            let component = self.component.clone();
            let mut attempt = CleanupAttempt {
                component: component.clone(),
                finished: false,
            };
            // Deliberately detached: Drop cannot wait. Stop quiesces and
            // cleans up processing first; this only finishes the cleanup of a
            // binding dropped without it, and `CleanupAttempt` reports one
            // that is interrupted.
            runtime.spawn(async move {
                let owner = match (owner, opening) {
                    (Some(owner), _) => Some(owner),
                    (None, Some(opening)) => match opening.await {
                        Ok(indexes) => Some(Arc::new(Transaction::for_processing(indexes))),
                        Err(error) => {
                            log::error!(
                                "processing open of {component} failed during cleanup: {error}"
                            );
                            None
                        }
                    },
                    (None, None) => None,
                };
                if let Some(owner) = owner {
                    loop {
                        let settled = state.settled.notified();
                        if state.live.lock_recover().outstanding == 0 {
                            break;
                        }
                        settled.await;
                    }
                    if let Err(error) = owner.shutdown().await {
                        log::error!("processing cleanup of {component} failed: {error}");
                    }
                }
                attempt.finish();
            });
        } else {
            log::error!(
                "processing of {} was dropped without a runtime to finish cleanup",
                self.component
            );
        }
    }
}
