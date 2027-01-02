// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! What the loop of the driver does with a command that arrives: a command that only reads
//! is answered at once, from what is committed, and so is one that sets a switch. Any other
//! command takes its turn.

use super::*;

/// The answer to a command that reads. It gives a turn back when the answer needs the
/// change that is being carried out to end first.
pub(super) type Read = BoxFuture<'static, Option<Turn>>;

/// The work of one turn. It owns the driver while it goes on, so nothing else reads or
/// changes the state of the driver, and it gives the driver back at its end. It gives none
/// back when the driver has closed.
pub(super) type Work = BoxFuture<'static, Option<Box<Driver>>>;

/// Work that waits until it gets the driver.
pub(super) struct Turn {
    work: Box<dyn FnOnce(Box<Driver>) -> Work + Send>,
    /// Whether it closes the store, which every read has to have left.
    pub(super) closes: bool,
}

impl Turn {
    pub(super) fn new<F>(work: impl FnOnce(Box<Driver>) -> F + Send + 'static) -> Self
    where
        F: std::future::Future<Output = Option<Box<Driver>>> + Send + 'static,
    {
        Self {
            work: Box::new(move |driver| Box::pin(work(driver))),
            closes: false,
        }
    }

    pub(super) fn begin(self, driver: Box<Driver>) -> Work {
        (self.work)(driver)
    }
}

/// What the loop does with a command.
pub(super) enum Served {
    /// It only reads: the loop answers it beside a change that is carried out.
    Now(Read),
    /// It takes its turn, in the order of arrival.
    InTurn(Turn),
}

/// Answers `reply` with what `answer` gives.
fn now<T: Send + 'static>(
    reply: oneshot::Sender<Result<T>>,
    answer: impl std::future::Future<Output = Result<T>> + Send + 'static,
) -> Served {
    Served::Now(Box::pin(async move {
        let _ = reply.send(answer.await);
        None
    }))
}

fn in_turn<F>(work: impl FnOnce(Box<Driver>) -> F + Send + 'static) -> Served
where
    F: std::future::Future<Output = Option<Box<Driver>>> + Send + 'static,
{
    Served::InTurn(Turn::new(work))
}

/// What a read is answered from while a turn has the driver.
pub(super) struct Reads {
    pub(super) store: Arc<dyn ConfigurationSession>,
    /// The basis of the driver, as it was published last.
    pub(super) basis: watch::Receiver<Arc<Basis>>,
    pub(super) shutdown: Arc<AtomicBool>,
    pub(super) confirmed: Arc<AtomicBool>,
    /// Held from the write of a switch until the graph has it, so the store and the graph hear of
    /// two commands in the same order.
    pub(super) switches: Arc<tokio::sync::Mutex<()>>,
}

impl Reads {
    /// Decides for each command whether it is answered now or takes its turn. This is the
    /// one place that decides it. `is_under_way` says that a turn has the driver.
    pub(super) fn serve(&self, command: Command, is_under_way: bool) -> Served {
        let store = self.store.clone();
        match command {
            // They read the store only.
            Command::Receipt(id, reply) => now(reply, async move { store.receipt(&id).await }),
            Command::ConfigurationChanges(after, reply) => {
                now(
                    reply,
                    async move { store.configuration_changes(after).await },
                )
            }
            Command::LoadSnapshot(name, reply) => {
                now(reply, async move { store.load_snapshot(&name).await })
            }
            Command::ListSnapshots(after, limit, reply) => now(reply, async move {
                store.list_snapshots(after.as_deref(), limit).await
            }),
            Command::Preview {
                request,
                expected,
                request_id,
                mode,
                reply,
            } => {
                let request_id = request_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let closed = self.shutdown.load(Ordering::Acquire);
                // Without a turn under way the driver confirms the configuration first, and
                // it does so for a configuration that the store did not confirm.
                if closed || !is_under_way || !self.confirmed.load(Ordering::Acquire) {
                    return Served::InTurn(preview_in_turn(
                        request, expected, request_id, mode, reply,
                    ));
                }
                let basis = self.basis.borrow().clone();
                Served::Now(Box::pin(async move {
                    let answer =
                        basis.preview_during_a_change(&request, expected, &request_id, mode);
                    match answer.await {
                        Some(answer) => {
                            release_object(&request);
                            let _ = reply.send(answer);
                            None
                        }
                        None => Some(preview_in_turn(request, expected, request_id, mode, reply)),
                    }
                }))
            }

            // It changes no configuration, so no change holds it back (unit rule 6).
            Command::SetSwitch {
                component,
                command,
                reply,
            } => {
                let (switches, graph) = (self.switches.clone(), self.basis.borrow().graph.clone());
                now(reply, async move {
                    let _in_order = switches.lock().await;
                    let is_on = command == drasi_graph_runner::Command::Start;
                    store.set_switch(&component, is_on).await?;
                    let publication = graph.get().await?.control().registry_snapshot();
                    publication.flow.command(&component, command);
                    Ok(())
                })
            }

            // They change the configuration, or have the graph follow it.
            Command::Accept {
                expected,
                request,
                operation,
                activation,
                reply,
            } => in_turn(move |mut driver| async move {
                driver
                    .carry_out(expected, request, operation, activation, reply)
                    .await;
                Some(driver)
            }),
            Command::AcceptAuto {
                expected,
                request,
                operation,
                mode,
                activation,
                reply,
            } => in_turn(move |mut driver| async move {
                driver
                    .carry_out_found(expected, request, operation, mode, activation, reply)
                    .await;
                Some(driver)
            }),
            Command::RestoreSnapshot {
                name,
                expected,
                request,
                mode,
                reply,
            } => in_turn(move |mut driver| async move {
                driver
                    .restore_snapshot(name, expected, request, mode, reply)
                    .await;
                Some(driver)
            }),
            Command::Withdraw(revision, reply) => in_turn(move |mut driver| async move {
                let withdrawn = driver.withdraw(revision).await;
                let is_put_back = withdrawn.is_ok();
                let _ = reply.send(withdrawn);
                if is_put_back {
                    driver.follow_accepted().await;
                }
                Some(driver)
            }),
            Command::Reconcile(cancellation, reply) => in_turn(move |mut driver| async move {
                let _ = reply.send(driver.reconcile_cancellable(cancellation).await);
                Some(driver)
            }),
            Command::Retry(reply) => in_turn(move |mut driver| async move {
                match driver.pass_between() {
                    Some(pass) => {
                        let status = driver.reconcile().await;
                        tokio::spawn(async move {
                            let _ = reply.send(pass.await.and(status));
                        });
                    }
                    None => {
                        let _ = reply.send(driver.reconcile().await);
                    }
                }
                Some(driver)
            }),
            Command::ResolveForStart(reply) => in_turn(move |mut driver| async move {
                let _ = reply.send(driver.resolve_for_start().await);
                Some(driver)
            }),

            // They write the store: a new request ID can end the time of older receipts.
            Command::NewRequestId(reply) => in_turn(move |mut driver| async move {
                let _ = reply.send(driver.new_request_id().await);
                Some(driver)
            }),
            Command::Snapshot(name, reply) => in_turn(move |driver| async move {
                let _ = reply.send(match driver.basis.held_supplied() {
                    Ok(held) if held.is_empty() => store.snapshot(&name).await,
                    Ok(held) => Err(ManagementError::HoldsSuppliedObject(held).into()),
                    Err(error) => Err(error),
                });
                Some(driver)
            }),
            Command::DeleteSnapshot(name, expected, reply) => in_turn(move |driver| async move {
                let _ = reply.send(store.delete_snapshot(&name, expected).await);
                Some(driver)
            }),

            Command::Close {
                reply,
                confirm_cleanup,
            } => {
                let mut turn = Turn::new(move |mut driver| async move {
                    let result = driver.close(confirm_cleanup).await;
                    let closed = result.is_ok();
                    let _ = reply.send(result);
                    (!closed).then_some(driver)
                });
                turn.closes = true;
                Served::InTurn(turn)
            }
        }
    }
}

fn preview_in_turn(
    request: super::super::DefinitionRequest,
    expected: Option<u64>,
    request_id: String,
    mode: RequestMode,
    reply: oneshot::Sender<Result<super::Previewed>>,
) -> Turn {
    Turn::new(move |mut driver| async move {
        let previewed = driver.preview(&request, expected, &request_id, mode).await;
        release_object(&request);
        let _ = reply.send(previewed);
        Some(driver)
    })
}

/// A preview needs the type of the object only.
fn release_object(request: &super::super::DefinitionRequest) {
    if let Some(object) = request.object() {
        object.release();
    }
}
