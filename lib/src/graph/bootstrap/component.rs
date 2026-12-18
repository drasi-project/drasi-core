// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `BootstrapProviderComponent`: a bootstrap provider hosted as a graph component.

use super::*;

/// Builds one provider for each bootstrap session.
pub type BootstrapProviderFactory = Arc<
    dyn Fn(&BootstrapRequest) -> anyhow::Result<Arc<dyn SubscriberBootstrapProvider>> + Send + Sync,
>;

pub(super) struct ProviderScan {
    pub(super) provider: Arc<dyn SubscriberBootstrapProvider>,
    pub(super) worker: tokio::sync::RwLock<Option<tokio::task::JoinHandle<anyhow::Result<()>>>>,
}

impl ProviderScan {
    // Borrow the join in its slot. Dropping a control callback or timing out
    // the lifecycle waiter transfers neither the worker nor the provider.
    pub(super) async fn join(slot: &mut Option<Self>) -> anyhow::Result<()> {
        if let Some(scan) = slot {
            let worker = scan.worker.get_mut();
            if let Some(join) = worker.as_mut() {
                let result = join.await;
                *worker = None;
                result??;
            } else {
                scan.provider.stop().await?;
            }
            *slot = None;
        }
        Ok(())
    }
}

/// A provider node's run state. Requests that arrive while the node is not
/// running wait for it to start; only disposal rejects them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProviderState {
    Idle,
    Running,
    Disposed,
}

pub(super) struct ProviderServer {
    pub(super) ports: Mutex<BootstrapPorts>,
    pub(super) factory: BootstrapProviderFactory,
    pub(super) active: tokio::sync::Mutex<Option<ProviderScan>>,
    pub(super) read_scans: tokio::sync::Mutex<Vec<Option<ProviderScan>>>,
    pub(super) state: tokio::sync::watch::Sender<ProviderState>,
}

#[async_trait]
impl IndependentStateProvider for ProviderServer {
    async fn open_state(
        &self,
        represented: &OutputEndpoint,
        input_port: &PortId,
        provider_port: &PortId,
    ) -> std::result::Result<StateScan, OutputReadError> {
        const MAX_READS: usize = 32;
        let (rows, mut receive) = tokio::sync::mpsc::channel(1);
        let (terminal, finished) = tokio::sync::oneshot::channel();
        {
            let mut scans = self.read_scans.lock().await;
            for slot in scans.iter_mut() {
                if slot.as_mut().is_some_and(|s| {
                    s.worker
                        .get_mut()
                        .as_ref()
                        .is_none_or(tokio::task::JoinHandle::is_finished)
                }) {
                    ProviderScan::join(slot)
                        .await
                        .map_err(OutputReadError::Failed)?;
                }
            }
            scans.retain(Option::is_some);
            if scans.len() == MAX_READS {
                return Err(OutputReadError::NotReady(
                    "provider has no free current-state read slot".into(),
                ));
            }
            let mut state = self.state.subscribe();
            if *state.borrow() != ProviderState::Running {
                return Err(OutputReadError::NotReady(
                    "current-state provider is not running".into(),
                ));
            }
            let request = BootstrapRequest {
                session: BootstrapSessionId::new(),
                subscriber: represented.component.clone(),
                input_port: input_port.clone(),
                output_port: provider_port.clone(),
                persistent: false,
                state: None,
                origin: None,
                resume: false,
                replay_after: None,
                labels: None,
                catch_up_after: None,
            };
            let provider = (self.factory)(&request).map_err(OutputReadError::Failed)?;
            let scan = ProviderScan {
                provider: provider.clone(),
                worker: Default::default(),
            };
            let work = async move {
                let result = tokio::select! {
                    biased;
                    _ = rows.closed() => Ok(()),
                    _ = state.wait_for(|s| *s != ProviderState::Running) => Err(OutputReadError::Retired),
                    result = async {
                        anyhow::ensure!(provider.recovery_reader().is_none(), "independent scan cannot bind subscriber progress");
                        anyhow::ensure!(provider.prepare().await? == BootstrapPreparation::Ready, "independent scan requires fresh read-only preparation");
                        let mut view = provider.snapshot().await?;
                        anyhow::ensure!(view.watermarks.is_empty(), "independent scan attempted a handover");
                        while let Some(row) = view.changes.next().await {
                            rows.send(row?).await.map_err(|_| anyhow::anyhow!("current-state reader closed"))?;
                        }
                        drop(view);
                        anyhow::ensure!(provider.complete_snapshot().await?.is_empty() && provider.completion_state()?.is_none(), "independent scan returned handover state");
                        anyhow::Ok(())
                    } => result.map_err(OutputReadError::Failed),
                };
                drop(rows);
                // A closed queue is not proof of success. Return EOF only
                // after the scan and asynchronous connector cleanup finished.
                let stopped = provider.stop().await;
                let message = match &stopped {
                    Ok(()) => result,
                    Err(e) => Err(OutputReadError::Failed(anyhow::anyhow!(
                        "current-state provider cleanup: {chain_e}",
                        chain_e = drasi_contracts::ErrorChain(e)
                    ))),
                };
                let _ = terminal.send(message);
                stopped
            };
            crate::workers::try_spawn_owned_worker(
                &scan.worker,
                crate::observability::ExecutionScope::capture().scope(work),
            )
            .map_err(|e| OutputReadError::Failed(e.into()))?;
            scans.push(Some(scan));
        }
        // Some connectors establish their read transaction on the first page.
        // Do not return an unopened read that can silently capture a later view.
        let Some(first) = receive.recv().await else {
            finished
                .await
                .map_err(|e| OutputReadError::Failed(e.into()))??;
            return Ok(futures::stream::empty().boxed());
        };
        let rest = futures::stream::try_unfold((receive, finished), |(mut rx, end)| async move {
            match rx.recv().await {
                Some(row) => Ok(Some((row, (rx, end)))),
                None => {
                    end.await.map_err(|e| OutputReadError::Failed(e.into()))??;
                    Ok(None)
                }
            }
        });
        Ok(futures::stream::once(async move { Ok(first) })
            .chain(rest)
            .boxed())
    }
}

impl ProviderServer {
    pub(super) async fn serve(&self, request: &BootstrapRequest) -> anyhow::Result<()> {
        let ports = lock(&self.ports).clone();
        let mut reply = BootstrapReply::open(&ports, request)?;
        let mut state = self.state.subscribe();
        let ready = tokio::select! {
            biased;
            _ = reply.lifetime.clone().ended() => return Ok(()),
            ready = state.wait_for(|state| *state != ProviderState::Idle) => ready.map(|value| *value),
        };
        if !matches!(ready, Ok(ProviderState::Running)) {
            return reply.fail("bootstrap provider is disposed").await;
        }
        let mut active = self.active.lock().await;
        if let Err(error) = ProviderScan::join(&mut active).await {
            return reply.finish(Err(error)).await;
        }
        if *state.borrow() != ProviderState::Running {
            return reply.fail("bootstrap provider stopped").await;
        }
        let provider = match (self.factory)(request) {
            Ok(provider) => provider,
            Err(error) => {
                reply.begin().await?;
                return reply.finish(Err(error)).await;
            }
        };
        let scan = active.insert(ProviderScan {
            provider: provider.clone(),
            worker: Default::default(),
        });
        let request = request.clone();
        let work = async move {
            let stopping = async {
                let _ = state
                    .wait_for(|state| *state != ProviderState::Running)
                    .await;
            };
            if let Err(error) =
                run_provider(&mut reply, &request, provider.as_ref(), stopping).await?
            {
                log::warn!(
                    "Bootstrap session {} for {} failed: {chain_error}",
                    request.session,
                    request.subscriber,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
            Ok(())
        };
        crate::workers::try_spawn_owned_worker(
            &scan.worker,
            crate::observability::ExecutionScope::capture().scope(work),
        )?;
        ProviderScan::join(&mut active).await
    }

    pub(super) async fn settle(&self) -> anyhow::Result<()> {
        tokio::time::timeout(STOP_GRACE, async {
            ProviderScan::join(&mut *self.active.lock().await).await?;
            let mut scans = self.read_scans.lock().await;
            for slot in scans.iter_mut() {
                ProviderScan::join(slot).await?;
            }
            scans.clear();
            anyhow::Ok(())
        })
        .await
        .map_err(|_| anyhow::anyhow!("bootstrap provider cleanup timed out; scan is still owned"))?
    }

    pub(super) async fn cancel(&self, state: ProviderState) -> anyhow::Result<()> {
        self.state.send_replace(state);
        self.settle().await
    }
}

#[async_trait]
impl ControlHandler for ProviderServer {
    async fn on_message(&self, message: PeerMessage, _: ComponentControl) -> anyhow::Result<()> {
        if let Some(request) = accept_request(&message) {
            if let Err(error) = self.serve(request).await {
                log::warn!(
                    "Bootstrap session {} for {} failed: {chain_error}",
                    request.session,
                    request.subscriber,
                    chain_error = drasi_contracts::ErrorChain(&error)
                );
            }
        }
        Ok(())
    }
}

/// A graph node that serves bootstrap sessions from a provider factory. Each
/// session gets its own provider, which is stopped when the session ends.
/// Stopping the node fails its in-flight sessions; requests that arrive
/// before the node starts (or while it is stopped) wait until it runs.
pub struct BootstrapProviderComponent {
    pub(super) descriptor: ComponentDescriptor,
    pub(super) description: crate::graph::ComponentDescription,
    pub(super) server: Arc<ProviderServer>,
    pub(super) readers: OutputReaders,
}

impl BootstrapProviderComponent {
    /// The default provider node description: the node keeps no progress of
    /// its own, its bootstrap outputs declare no producer identity (each
    /// serves a requesting subscriber's own session), and its bootstrap facts
    /// are undeclared. Providers that know their facts declare them with
    /// [`Self::with_description`] (see [`Self::declared_description`]).
    pub fn provider_description() -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }

    /// A provider node's description declaring `output` on every bootstrap
    /// output of `descriptor`.
    pub fn declared_description(
        descriptor: &ComponentDescriptor,
        output: drasi_contracts::BootstrapOutputDescription,
    ) -> crate::graph::ComponentDescription {
        descriptor
            .ports()
            .iter()
            .filter(|port| {
                port.kind() == PortKind::Bootstrap && port.direction() == PortDirection::Output
            })
            .fold(Self::provider_description(), |description, port| {
                description.with_port(
                    port.id().clone(),
                    crate::graph::PortDescription::BootstrapOutput(output.clone()),
                )
            })
    }

    /// Replace the node's description, such as with its factory's declared
    /// bootstrap facts.
    pub fn with_description(mut self, description: crate::graph::ComponentDescription) -> Self {
        self.description = description;
        self
    }

    /// Opt in only for a factory that opens a fresh, effect-free point-in-time
    /// reader per call. Never reuse a paired source handover for inspection.
    pub fn with_independent_read(mut self, port: PortId) -> anyhow::Result<Self> {
        let output = self.description.bootstrap_output(&port);
        anyhow::ensure!(
            self.descriptor.ports().iter().any(|p| p.id() == &port)
                && output.completion == BootstrapCompletionKind::Quiescent
                && output.pairing.is_none(),
            "independent reads require a declared quiescent provider output"
        );
        self.readers = self
            .readers
            .with_independent_provider(port, self.server.clone());
        Ok(self)
    }

    /// A node with a single graph-change bootstrap output,
    /// [`BOOTSTRAP_PROVIDER_OUTPUT_PORT`].
    pub fn new(id: ComponentId, factory: BootstrapProviderFactory) -> anyhow::Result<Self> {
        let descriptor = ComponentDescriptor::try_new(
            id,
            vec![PortDescriptor::bootstrap(
                PortId::try_new(BOOTSTRAP_PROVIDER_OUTPUT_PORT)?,
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?;
        Self::with_descriptor(descriptor, factory)
    }

    /// A node with a custom descriptor; it must declare only bootstrap outputs.
    pub fn with_descriptor(
        descriptor: ComponentDescriptor,
        factory: BootstrapProviderFactory,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !descriptor.ports().is_empty()
                && descriptor.ports().iter().all(|port| {
                    port.kind() == PortKind::Bootstrap && port.direction() == PortDirection::Output
                }),
            "a bootstrap provider declares only bootstrap outputs"
        );
        Ok(Self {
            descriptor,
            description: Self::provider_description(),
            readers: OutputReaders::default(),
            server: Arc::new(ProviderServer {
                ports: Mutex::new(BootstrapPorts::default()),
                factory,
                active: Default::default(),
                read_scans: Default::default(),
                state: tokio::sync::watch::channel(ProviderState::Idle).0,
            }),
        })
    }

    /// Serve every session from one shared provider.
    pub fn shared(
        id: ComponentId,
        provider: Arc<dyn SubscriberBootstrapProvider>,
    ) -> anyhow::Result<Self> {
        Self::new(id, Arc::new(move |_| Ok(provider.clone())))
    }
}

#[async_trait]
impl Component for BootstrapProviderComponent {
    fn output_readers(&self) -> OutputReaders {
        self.readers.clone()
    }

    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn description(&self) -> crate::graph::ComponentDescription {
        self.description.clone()
    }

    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        *lock(&self.server.ports) = ports;
    }

    fn control_handler(&self) -> Option<Arc<dyn ControlHandler>> {
        Some(self.server.clone())
    }

    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);

    async fn start(&mut self, _: &StartContext) -> anyhow::Result<()> {
        self.server.settle().await?;
        self.server.state.send_replace(ProviderState::Running);
        Ok(())
    }

    async fn stop(&mut self, _: &StopContext) -> anyhow::Result<()> {
        self.server.cancel(ProviderState::Idle).await
    }

    async fn dispose(&mut self, _: &DisposeContext) -> anyhow::Result<()> {
        self.server.cancel(ProviderState::Disposed).await?;
        Ok(())
    }
}

impl BootstrapProvider for BootstrapProviderComponent {}
