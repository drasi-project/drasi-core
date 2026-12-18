// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Publication of processing results into the transaction group, and the operation driver.

use super::*;

pub(super) struct Publication {
    pub(super) owner: std::sync::Weak<Transaction>,
    pub(super) progress: Option<Arc<progress::Draft>>,
    pub(super) output: Option<Arc<output::Draft>>,
    pub(super) scheduling: Option<Arc<scheduling::Draft>>,
}

#[async_trait::async_trait]
impl drasi_core::graph::TransactionGroupMutation for Publication {
    async fn stage(
        &mut self,
        context: &drasi_core::graph::TransactionGroupContext<'_>,
    ) -> Result<(), IndexError> {
        let owner = self.owner.upgrade().ok_or_else(|| {
            IndexError::other(std::io::Error::other(
                "processing publication owner is closed",
            ))
        })?;
        context.require_member(&owner).map_err(IndexError::other)
    }

    async fn committed(&mut self) -> Result<(), IndexError> {
        if let Some(progress) = &self.progress {
            progress
                .publish()
                .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        }
        if let Some(output) = &self.output {
            output
                .publish()
                .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        }
        if let Some(scheduling) = &self.scheduling {
            scheduling
                .publish()
                .map_err(|error| IndexError::Other(error.into_boxed_dyn_error()))?;
        }
        Ok(())
    }
}

pub(super) async fn drive(
    owner: &Arc<Transaction>,
    work: &Work,
    component: &ComponentId,
    progress: Option<&Arc<progress::Progress>>,
    output: Option<&Arc<output::Output>>,
    scheduling: Option<&Arc<scheduling::Scheduling>>,
    observer: Option<&Arc<dyn drasi_core::graph::QueryObserver>>,
) -> drasi_core::graph::Result<Vec<u8>> {
    if let Some(progress) = progress {
        return Box::pin(async {
            let _serial = progress.serial.lock().await;
            if work.1 == WorkKind::DeferredProgress && owner.is_transaction_group_member() {
                return Err(operation_error(anyhow::anyhow!(
                    "deferred non-atomic publication cannot join a shared transaction group"
                )));
            }
            if progress.has_deferred().map_err(operation_error)? && work.1 != WorkKind::Output {
                return Err(operation_error(anyhow::anyhow!(
                    "finish pending non-atomic output before more work"
                )));
            }
            let reservations = if work.1 == WorkKind::Output && !progress.is_volatile() {
                output
                    .ok_or_else(|| operation_error(anyhow::anyhow!("output work has no owner")))?
                    .reserve()
                    .await
                    .map_err(operation_error)?
            } else {
                None
            };
            let draft = Arc::new(progress::Draft::new(progress).map_err(operation_error)?);
            let output = output
                .map(|output| output::Draft::new(output, work.1 == WorkKind::Output).map(Arc::new))
                .transpose()
                .map_err(operation_error)?;
            let scheduling =
                scheduling.map(|scheduling| Arc::new(scheduling::Draft::new(scheduling.clone())));
            let publication = owner.is_transaction_group_member().then(|| Publication {
                owner: Arc::downgrade(owner),
                progress: Some(draft.clone()),
                output: output.clone(),
                scheduling: scheduling.clone(),
            });
            let result = drive_inner(
                owner,
                work,
                component,
                Some(&draft),
                output.as_deref(),
                scheduling.as_deref(),
                reservations,
                publication,
                observer,
            )
            .await?;
            if !owner.is_transaction_group_member() {
                if work.1 == WorkKind::DeferredProgress {
                    draft.defer().map_err(operation_error)?;
                } else {
                    draft.publish().map_err(operation_error)?;
                }
                if let Some(output) = output {
                    output.publish().map_err(operation_error)?;
                }
                if let Some(scheduling) = scheduling {
                    if let Err(error) = scheduling.publish() {
                        owner.fence();
                        return Err(operation_error(error));
                    }
                }
            }
            Ok(result)
        })
        .await;
    }
    drive_inner(
        owner, work, component, None, None, None, None, None, observer,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn drive_inner(
    owner: &Transaction,
    work: &Work,
    component: &ComponentId,
    progress: Option<&progress::Draft>,
    output: Option<&output::Draft>,
    scheduling: Option<&scheduling::Draft>,
    reservations: Option<drasi_lib::graph::OutputReservations>,
    publication: Option<Publication>,
    observer: Option<&Arc<dyn drasi_core::graph::QueryObserver>>,
) -> drasi_core::graph::Result<Vec<u8>> {
    let operation = async {
        let mut scope = RequestScope::new(
            request::GET_ELEMENT..=request::REBUILD_EVALUATOR,
            abi::MAX_MESSAGE_BYTES,
        );
        let operation = {
            let mut raw = abi::OperationHandle::null();
            let table = scope.table();
            let begin = work.0.begin.ok_or_else(|| {
                operation_error(anyhow::anyhow!(
                    "plugin callback table lacks an entry it was validated to have"
                ))
            })?;
            // SAFETY: a successful request returned this operation handle, and this side owns
            // it.
            unsafe {
                take_status(begin(work.0.context, &table, &mut raw)).map_err(operation_error)?;
                OperationFuture::new(raw).map_err(operation_error)?
            }
        };
        let handler = IndexRequests {
            component,
            resources: owner.resources(),
            configured_joins: AtomicBool::new(false),
            streams: tokio::sync::Mutex::new(SlotStreams::default()),
            progress,
            output,
            scheduling,
        };
        tokio::pin!(operation);
        let result = tokio::select! {
            biased;
            result = &mut operation => result.map(|bytes| bytes.to_vec()).map_err(operation_error),
            result = scope.serve(&handler) => {
                match result {
                    // INVARIANT: the request service never completes successfully.
                    #[allow(clippy::unreachable)]
                    Ok(()) => unreachable!("request service never completes successfully"),
                    Err(error) => Err(operation_error(error)),
                }
            },
        };
        scope.revoke();
        let result = async {
            let bytes = result?;
            scope.finish().map_err(operation_error)?;
            if let Some(progress) = progress {
                progress.validate_completion().map_err(operation_error)?;
            }
            if let Some(scheduling) = scheduling {
                scheduling
                    .stage(owner.resources())
                    .await
                    .map_err(operation_error)?;
            }
            Ok(bytes)
        }
        .await;
        if result.is_err() && handler.configured_joins.load(Ordering::Acquire) {
            owner.fence();
        }
        result
    };
    if let Some(publication) = publication {
        owner
            .run_with_mutations_observed(
                async {
                    let result = operation.await?;
                    let envelope = output
                        .map(output::Draft::emission)
                        .transpose()
                        .map_err(operation_error)?
                        .flatten();
                    let mut mutations = match reservations {
                        Some(reservations) => reservations
                            .mutations(envelope.as_ref())
                            .map_err(operation_error)?,
                        None => Vec::new(),
                    };
                    mutations.push(Box::new(publication));
                    Ok((result, mutations))
                },
                observer,
            )
            .await
    } else {
        owner.run_observed(operation, observer).await
    }
}

pub(super) fn operation_error(error: impl Into<anyhow::Error>) -> QueryExecutionError {
    let error = error.into();
    if let Some(index) = error
        .downcast_ref::<Failure>()
        .and_then(index_error_from_failure)
    {
        return QueryExecutionError::Index(index);
    }
    // A failure of a known kind reaches the model unchanged.
    if let Some(failure) = error
        .downcast_ref::<Failure>()
        .filter(|failure| failure.kind.is_some())
    {
        return QueryExecutionError::Index(IndexError::other(failure.clone()));
    }
    QueryExecutionError::Index(IndexError::Other(error.into_boxed_dyn_error()))
}

pub(super) fn processing_failure(error: QueryExecutionError) -> Failure {
    if let QueryExecutionError::Index(index) = &error {
        if let IndexError::Other(source) = index {
            if let Some(failure) = source.downcast_ref::<Failure>() {
                return failure.clone();
            }
        }
        return index_error_to_failure(index);
    }
    Failure::from(anyhow::Error::new(error))
}
