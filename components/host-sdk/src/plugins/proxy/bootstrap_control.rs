// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Bootstrap request routing and graph bootstrap binding.

use super::*;

/// A source's control handler: bootstrap requests are relayed from
/// the provider on the source's bootstrap input; other messages reach the
/// plugin's own handler, if it has one.
/// Routes bootstrap requests to the component's relay or snapshot server and
/// every other control message to the component.
pub(super) struct BootstrapControl {
    pub(super) bootstrap: Arc<dyn ControlHandler>,
    pub(super) handler: Option<Arc<dyn ControlHandler>>,
}

#[async_trait]
impl ControlHandler for BootstrapControl {
    async fn on_message(
        &self,
        message: PeerMessage,
        control: ComponentControl,
    ) -> anyhow::Result<()> {
        if matches!(
            message.notification,
            ControlNotification::BootstrapRequest(_)
        ) {
            return self.bootstrap.on_message(message, control).await;
        }
        match &self.handler {
            Some(handler) => handler.on_message(message, control).await,
            None => Ok(()),
        }
    }
}

impl PluginComponentProxy {
    /// Bind graph bootstrap: a continuous model with connected bootstrap inputs
    /// reads its snapshot from them. A query's bootstrap resource is its
    /// component-wide seed and replaces them; without either it keeps a
    /// directly bound provider, or none.
    pub(super) fn bind_graph_bootstrap(&mut self) -> anyhow::Result<()> {
        if self.bootstrap.is_some() {
            return Ok(());
        }
        let provider: Arc<dyn SubscriberBootstrapProvider> = match (
            self.query_bootstrap.clone(),
            &self.graph_bootstrap,
            &self.graph_control,
        ) {
            (Some(seed), _, _) => seed,
            (None, Some(ports), Some(control)) if !ports.inputs().is_empty() => {
                let scope = self
                    .construction_scope
                    .as_ref()
                    .context("graph bootstrap requires the actual component construction scope")?;
                // A query asks every producer for only the labels it reads.
                let labels = self
                    .query_construction
                    .as_ref()
                    .map(|binding| binding.construction.bootstrap_labels())
                    .transpose()?
                    .flatten();
                PipeBootstrapProvider::new_with_labels(
                    scope.graph_id.clone(),
                    ports.clone(),
                    control.clone(),
                    self.processing
                        .as_ref()
                        .and_then(crate::plugins::processing::ProcessingBinding::progress_owner),
                    labels,
                )?
            }
            _ => return Ok(()),
        };
        self.install_bootstrap_provider(Arc::new(crate::plugins::PluginBootstrapResource(
            provider,
        )))?;
        self.graph_bootstrap_bound = true;
        Ok(())
    }
}
