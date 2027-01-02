// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The starting data of a component (B2, B3): the work of the reader, which
//! loads it, and of the component that gives it.

use std::{future::pending, panic::AssertUnwindSafe, sync::Arc, task::Poll};

use drasi_contracts::contract::{
    graph_side::{self, GraphSide},
    Change, ChangeStream, Changes, ComponentId, ComponentObject, Error, Result,
};
use drasi_graph_flow::FlowError;
use futures_util::{
    stream::{iter, poll_fn, unfold, FuturesUnordered},
    FutureExt, StreamExt,
};
use tokio::{
    sync::mpsc::{channel, Receiver, Sender},
    task::coop::consume_budget,
};

use super::{locked, Work};
use crate::{
    session::{text, Session},
    side::checked,
    transforms::Form,
    watch::{Begins, Followed, StepOutcome},
    world::{Ask, Asked, Given, Load, Part},
    Failure, TaskScope,
};

/// The most changes of starting data in one record. One step for each change
/// would make a large start slow.
const CHANGES_IN_A_RECORD: usize = 100;

/// What a provider's work gives on of its stream.
enum Piece {
    Changes(Vec<Result<Change>>),
    /// The stream has ended. Without this word it was cut.
    End,
}

/// The stream that the reader of a provider gets.
fn joined_again(pieces: Receiver<Piece>) -> ChangeStream {
    let pieces = unfold(Some(pieces), |pieces| async move {
        let mut pieces = pieces?;
        match pieces.recv().await {
            Some(Piece::Changes(changes)) => Some((changes, Some(pieces))),
            Some(Piece::End) => None,
            None => {
                let cut = "the work of the provider ended before its data did";
                Some((vec![Err(Error::retryable(cut))], None))
            }
        }
    });
    ChangeStream::from(pieces.flat_map(iter))
}

/// C3: a present state goes through the transforms of its port and has its form, as a push
/// has. A change that does not fit cuts the data, so the load of the reader fails and says why.
fn as_sent(changes: ChangeStream, port: String, ports: Option<Arc<Form>>) -> ChangeStream {
    let changes = changes.map(move |change| {
        let changes = change.map(Changes::from).and_then(|changes| match &ports {
            Some(ports) => Ok(checked(ports, &port, changes).map_err(|refused| refused.error)?),
            None => Ok(changes),
        });
        match changes {
            Ok(changes) => changes.into_iter().map(Ok).collect(),
            Err(error) => vec![Err(error)],
        }
    });
    ChangeStream::from(changes.flat_map(iter))
}

/// Reads the stream of a provider in the provider's own work, so that its hooks
/// come after it and a panic of it is the provider's.
async fn gives_on(changes: ChangeStream, reader: Sender<Piece>) {
    let mut changes = changes.ready_chunks(CHANGES_IN_A_RECORD);
    loop {
        let piece = tokio::select! {
            biased;
            () = reader.closed() => return,
            next = changes.next() => next.map_or(Piece::End, Piece::Changes),
        };
        let is_the_end = matches!(piece, Piece::End);
        if reader.send(piece).await.is_err() || is_the_end {
            return;
        }
        consume_budget().await;
    }
}

/// The same stream for another component to read: it is polled and dropped in the scope
/// of the component that gives it. A panic of its drop ends there, as for the reader.
fn in_scope(mut given: Given, scope: &TaskScope, giver: &ComponentId) -> ChangeStream {
    let changes = ChangeStream::from(poll_fn(move |context| match &mut given.changes {
        Some(changes) => changes.poll_next_unpin(context),
        None => Poll::Ready(None),
    }));
    let (reader, pieces) = channel(1);
    let mut giving = Some(scope(giver, gives_on(changes, reader).boxed()));
    let mut changes = joined_again(pieces);
    ChangeStream::from(poll_fn(move |context| {
        if let Some(gives) = &mut giving {
            if gives.as_mut().poll(context).is_ready() {
                giving = None;
            }
        }
        changes.poll_next_unpin(context)
    }))
}

impl Work<'_> {
    // ---- The reader

    /// Loads the starting data, unless the component gives up the load (A8, S3).
    pub(super) async fn load(&self, side: &Arc<dyn GraphSide>, load: Load) -> Result<(), Failure> {
        let number = load.number;
        let mut followed = self.hears.and_then(|hears| hears.follows(Begins::Load));
        let loads = async {
            let load = self.load_all(side, load, followed.as_ref());
            match &followed {
                None => load.await,
                Some(followed) => Box::pin(followed.scope(load)).await,
            }
        };
        let loaded = tokio::select! {
            biased;
            () = self.until(|world| Ok(!world.loads(self.at, number)?)) => Ok(false),
            loaded = loads => match loaded {
                // The data was cut because its sender ceased: the load was given up.
                Err(Failure::StartingData { .. })
                    if self.ask(|world| world.loads(self.at, number)).is_ok_and(|loads| !loads) =>
                {
                    Ok(false)
                }
                loaded => loaded,
            },
        };
        if let Some(followed) = &mut followed {
            followed.ended(match loaded {
                Ok(true) => StepOutcome::Done,
                Ok(false) => StepOutcome::Undone,
                Err(_) => StepOutcome::Failed,
            });
        }
        loaded.map(drop)
    }

    /// Everything is asked for already. The streams are read one after the
    /// other, in the order of the inputs. Returns whether the component has all of its data: not
    /// when the load was given up.
    async fn load_all(
        &self,
        side: &Arc<dyn GraphSide>,
        load: Load,
        followed: Option<&Followed>,
    ) -> Result<bool, Failure> {
        let mut given = Vec::with_capacity(load.parts.len());
        for mut part in load.parts {
            let data = self.answer_to(&mut part).await?;
            if let Some(position) = data.log_position {
                let world = self.shared.world_when_free(self.at).await;
                let mut world = world.map_err(Failure::Runner)?;
                world.data_stands_at((self.at, load.number), &part, position)?;
            }
            given.push((part, data));
        }
        // B2: a logged graph has one session of the index around the whole load, and a load that
        // is dropped anywhere rolls it back. A memory graph has one around each step.
        let is_logged = self.ask(|world| Ok(world.is_logged()));
        let is_logged = is_logged.map_err(Failure::Runner)?;
        let mut session = None;
        let mut records = 0;
        for (part, mut data) in given {
            let Some(changes) = data.changes.as_mut() else {
                continue;
            };
            let mut changes = changes.ready_chunks(CHANGES_IN_A_RECORD);
            loop {
                // The stream is code of its giver. Its panic does not damage this object.
                let next = AssertUnwindSafe(changes.next()).catch_unwind().await;
                let next = next.map_err(|panic| {
                    let text = text(&*panic);
                    self.cut(&part, Error::permanent(format!("a panic: {text}")))
                })?;
                let Some(changes) = next else {
                    break;
                };
                let changes: Result<Vec<Change>> = changes.into_iter().collect();
                let mut changes = changes.map_err(|error| self.cut(&part, error))?;
                // A record has one Source Time. Its changes are given on, not copied.
                while let Some(time) = changes.first().map(Change::time) {
                    let same = changes.iter().take_while(|change| change.time() == time);
                    let others = changes.split_off(same.count());
                    let changes = std::mem::replace(&mut changes, others);
                    records += 1;
                    let number = (load.number, records);
                    let of_the_load = is_logged.then_some(&mut session);
                    let count = changes.len();
                    self.starting_step(side, &part, number, changes, of_the_load)
                        .await?;
                    if let Some(followed) = followed {
                        followed.loaded(count);
                    }
                }
                consume_budget().await;
            }
        }
        // The session goes after the lock is open, when the world has not taken it.
        self.ask_mut(|world| world.finish_load(self.at, load.number, &mut session))
            .map_err(Failure::Runner)
    }

    fn cut(&self, part: &Part, error: Error) -> Failure {
        match self.ask(|world| world.giver(part)) {
            Ok(from) => Failure::StartingData {
                port: part.port.to_string(),
                from,
                error,
            },
            Err(error) => Failure::Runner(error),
        }
    }

    /// What the sender or the provider gives.
    async fn answer_to(&self, part: &mut Part) -> Result<Given, Failure> {
        loop {
            if let Ok(given) = (&mut part.answer).await {
                return given.map_err(|error| self.cut(part, error));
            }
            // The work of the giver ended before it had answered.
            let again = self.ask_mut(|world| {
                if world.has_a_provider(self.at)? {
                    world.ask_for(part.connection)
                } else {
                    Ok(None)
                }
            });
            match again.map_err(Failure::Runner)? {
                // A10: the flow knows nothing of a provider. It answers when it runs again.
                Some(answer) => part.answer = answer,
                // A8: the component gives up this load, as its sender can not give its state.
                None => return pending().await,
            }
        }
    }

    /// One step of a load. With `of_the_load`, the session of the whole load in a logged graph,
    /// it is a piece of one transaction: it commits nothing and waits for nothing of the store.
    async fn starting_step(
        &self,
        side: &Arc<dyn GraphSide>,
        part: &Part,
        (load, n): (u64, u64),
        changes: Vec<Change>,
        of_the_load: Option<&mut Option<Session>>,
    ) -> Result<(), Failure> {
        let told = (part.number, changes.len());
        let record = self.ask(|world| world.record_of_starting_data(part, (load, n), changes));
        let record = record.map_err(Failure::Runner)?;
        let id = record.id().clone();
        let failed = |error| Failure::Step { record: id, error };
        let at = self.at;
        if let Some(session) = of_the_load {
            let written = self.call_step(side, record, session).await;
            let writes = written.map_err(failed)?;
            let taken = locked(self.shared)?.finish_starting_data((at, load), writes, told, None);
            return taken.map(drop);
        }
        let mut session = None;
        let written = self.call_step(side, record, &mut session).await;
        let writes = match written {
            Ok(writes) => writes,
            Err(error) => return Err(failed(error)),
        };
        let runner = |error: FlowError| Failure::Runner(error.into());
        self.end_step(
            (session, &mut None),
            (writes, false),
            failed,
            move |world| world.loads(at, load).map_err(runner),
            move |world, writes, _, commit| {
                world.finish_starting_data((at, load), writes, told, commit)
            },
        )
        .await
    }

    // ---- The sender, or the provider

    /// Answers the readers that start, beside `run` and the steps. It ends only
    /// with a failure.
    pub(super) async fn answers(&self) -> Failure {
        let Some(mut turn) = self.turn() else {
            return pending().await;
        };
        let mut answers = FuturesUnordered::new();
        loop {
            turn.borrow_and_update();
            match self.ask_mut(|world| world.asks_of(self.at)) {
                Ok(asks) => answers.extend(asks.into_iter().map(|ask| async {
                    let a_stream = ask.what.is_a_stream();
                    self.answer(ask).await;
                    a_stream
                })),
                Err(error) => return Failure::Runner(error),
            }
            tokio::select! {
                changed = turn.changed() => if changed.is_err() {
                    return pending().await;
                },
                Some(a_stream) = answers.next() => {
                    if let Err(error) = self.ask_mut(|world| world.answered(self.at, a_stream)) {
                        return Failure::Runner(error);
                    }
                }
            }
        }
    }

    /// Dropped when the reader has given up its load.
    async fn answer(&self, ask: Ask) {
        let mut answer = ask.answer;
        let given = tokio::select! {
            biased;
            () = answer.closed() => return,
            given = self.give(ask.what) => given,
        };
        match given {
            Ok((given, None)) => drop(answer.send(Ok(given))),
            Ok((given, Some((changes, reader)))) => {
                if answer.send(Ok(given)).is_ok() {
                    gives_on(changes, reader).await;
                }
            }
            Err(error) => drop(answer.send(Err(error))),
        }
    }

    /// The answer, and for a provider the stream that its work gives on.
    async fn give(&self, what: Asked) -> Result<(Given, Option<(ChangeStream, Sender<Piece>)>)> {
        match (what, self.object) {
            (Asked::State { port, state }, object) => {
                let state = graph_side::state_view(Arc::new(self.side().with_state(state)));
                let present = object.any().present_state(&port, &state).await?;
                let mut given = Given::from(present);
                let ports = self.ask(|world| Ok(world.ports(self.at)))?;
                given.changes = given.changes.take().map(|data| as_sent(data, port, ports));
                if let Some(scope) = &self.shared.task_scope {
                    given = Given {
                        log_position: given.log_position,
                        changes: Some(in_scope(given, scope, self.component)),
                    };
                }
                Ok((given, None))
            }
            (Asked::Data(request), ComponentObject::BootstrapProvider(provider)) => {
                let changes = provider.provide(&request).await?;
                let (reader, pieces) = channel(1);
                let given = Given {
                    log_position: None,
                    changes: Some(joined_again(pieces)),
                };
                Ok((given, Some((changes, reader))))
            }
            (Asked::Data(_), other) => {
                let role = other.role().words();
                Err(Error::permanent(format!("a {role} gives no starting data")))
            }
        }
    }
}
