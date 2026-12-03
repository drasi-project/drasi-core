// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Receivers and readers of a query's results.

use super::*;

pub(super) struct GraphQueryReceiver {
    pub(super) receiver: super::super::CatalogSubscription,
    pub(super) handle: ComponentHandle,
    pub(super) control: GraphControl,
}

impl GraphQueryReceiver {
    pub(super) fn require_current(&self) -> anyhow::Result<()> {
        self.handle.observed()?;
        anyhow::ensure!(
            !matches!(
                self.control.state(),
                GraphState::Cancelled
                    | GraphState::Completed
                    | GraphState::Failed
                    | GraphState::CleanupRequired
            ),
            "query output owner is shut down"
        );
        Ok(())
    }
}

pub(super) struct QueryResultReader {
    pub(super) query: Arc<GraphQuery>,
    pub(super) receiver: GraphQueryReceiver,
    pub(super) generation: u64,
    pub(super) head: QuerySubscriptionHead,
    pub(super) sequence: u64,
    pub(super) replay: std::vec::IntoIter<Arc<QueryResult>>,
}

impl QueryResultReader {
    pub(super) async fn require_current(&self) -> anyhow::Result<()> {
        let mut observed = self.query.control.subscribe_observed();
        loop {
            self.receiver.require_current()?;
            if matches!(
                self.query.status_now(),
                ComponentStatus::Running | ComponentStatus::Reconfiguring
            ) {
                let api = self.query.access()?;
                tokio::select! {
                    result = api.validate_subscription(&self.head) => {
                        self.receiver.require_current()?;
                        if matches!(self.query.status_now(), ComponentStatus::Running | ComponentStatus::Reconfiguring) {
                            return result;
                        }
                    }
                    changed = observed.changed() => { changed?; }
                }
            } else {
                match self.query.status_now() {
                    ComponentStatus::Error => {
                        if let Some(failure) = self.query.handle.observed()?.failure {
                            return Err(GraphError::Reported {
                                cause: failure.cause,
                            }
                            .into());
                        }
                        anyhow::bail!("query failed while its result subscription was active");
                    }
                    ComponentStatus::Removed => return Err(GraphError::StaleGeneration.into()),
                    _ => {}
                }
                observed.changed().await?;
            }
        }
    }

    pub(super) async fn recv(&mut self) -> anyhow::Result<Arc<QueryResult>> {
        let mut observed = self.query.control.subscribe_observed();
        loop {
            self.require_current().await?;
            if let Some(result) = self.replay.next() {
                self.sequence = result.sequence;
                return Ok(result);
            }
            let received = tokio::select! {
                result = self.receiver.recv() => result,
                changed = observed.changed() => { changed?; continue; }
            };
            let result = match received {
                Ok(result) => Some(result),
                Err(error)
                    if matches!(
                        error.downcast_ref::<tokio::sync::broadcast::error::RecvError>(),
                        Some(tokio::sync::broadcast::error::RecvError::Lagged(_))
                    ) =>
                {
                    None
                }
                Err(error) => return Err(error),
            };
            self.require_current().await?;
            if let Some(result) = result {
                if result.sequence <= self.sequence {
                    continue;
                }
                if self.sequence.checked_add(1) == Some(result.sequence) {
                    self.sequence = result.sequence;
                    return Ok(result);
                }
            }
            let replay = self.query.fetch_outbox(self.sequence).await?;
            self.require_current().await?;
            anyhow::ensure!(
                replay.output_generation == self.generation,
                "query output generation changed during subscription recovery"
            );
            anyhow::ensure!(
                replay.is_contiguous_after(self.sequence),
                "query output history is not contiguous after sequence {}",
                self.sequence
            );
            self.replay = replay.results.into_iter();
        }
    }
}

#[async_trait]
impl crate::query_results::ChangeReceiver<crate::query_results::QueryResult>
    for GraphQueryReceiver
{
    async fn recv(&mut self) -> anyhow::Result<Arc<crate::query_results::QueryResult>> {
        Ok(self.recv_message().await?.payload)
    }

    async fn recv_message(
        &mut self,
    ) -> anyhow::Result<crate::query_results::ChangeMessage<crate::query_results::QueryResult>>
    {
        let mut observed = self.control.subscribe_observed();
        loop {
            self.require_current()?;
            tokio::select! {
                result = self.receiver.receive_message_after_head() => {
                    let message = result?;
                    self.require_current()?;
                    return Ok(crate::query_results::ChangeMessage::new(
                        Arc::new(QueryChangeCodec::to_query_result(&message.envelope)?),
                        message.execution_context,
                    ));
                }
                result = observed.changed() => { result?; }
            }
        }
    }
}
