// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The transactional continuous model proxy.

use super::*;

pub(in crate::plugins) struct PluginTransactionalProxy {
    pub(super) component: PluginComponentProxy,
    pub(super) input: Arc<Schema>,
    pub(super) output: Arc<Schema>,
}
#[async_trait]
impl Component for PluginTransactionalProxy {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        self.component.description()
    }
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        self.component.claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        self.component.descriptor()
    }
    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        self.component.configuration()
    }
    fn output_readers(&self) -> OutputReaders {
        self.component.output_readers()
    }
    fn worker_failures(&self) -> Option<Arc<dyn WorkerFailures>> {
        self.component.worker_failures()
    }
    async fn initialize(&mut self, context: &InitializeContext) -> anyhow::Result<()> {
        self.component.initialize(context).await
    }
    async fn start(&mut self, context: &StartContext) -> anyhow::Result<()> {
        self.component.start(context).await
    }
    async fn stop(&mut self, context: &StopContext) -> anyhow::Result<()> {
        self.component.stop(context).await
    }
    async fn pause(&mut self, context: &PauseContext) -> anyhow::Result<()> {
        self.component.pause(context).await
    }
    async fn resume(&mut self, context: &ResumeContext) -> anyhow::Result<()> {
        self.component.resume(context).await
    }
    async fn dispose(&mut self, context: &DisposeContext) -> anyhow::Result<()> {
        self.component.dispose(context).await
    }
    fn management(&self) -> Option<&dyn ComponentManagement> {
        self.component.management()
    }
    fn management_mut(&mut self) -> Option<&mut dyn ComponentManagement> {
        self.component.management_mut()
    }
}
#[async_trait]
impl ContinuousModel for PluginTransactionalProxy {
    fn processing_context(&self) -> Option<ExecutionContext> {
        self.component.processing_context()
    }

    fn observes_input(&self, input: &InputEnvelope) -> bool {
        self.component.observes_input(input)
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        self.component.transform(input).await
    }
    async fn delivery_completed(&mut self, outputs: &[OutputEnvelope]) -> anyhow::Result<()> {
        self.component.delivery_completed(outputs).await
    }
}
#[async_trait]
impl TransactionalContinuousModel for PluginTransactionalProxy {
    fn transaction_input_schema(&self) -> Arc<Schema> {
        self.input.clone()
    }
    fn transaction_output_schema(&self) -> Arc<Schema> {
        self.output.clone()
    }
    async fn transform_in_transaction(
        &self,
        input: ChangeEnvelope,
        context: &TransactionContext<'_>,
    ) -> anyhow::Result<ChangeEnvelope> {
        anyhow::ensure!(
            context.step_id() == self.component.descriptor.id(),
            "transaction step identity mismatch"
        );
        anyhow::ensure!(
            input.changes().schema() == self.input.descriptor(),
            "transaction input schema mismatch"
        );
        let output =
            crate::plugins::proxy::transaction::run(&self.component, input, context).await?;
        anyhow::ensure!(
            output.changes().schema() == self.output.descriptor(),
            "transaction output schema mismatch"
        );
        Ok(output)
    }
}
