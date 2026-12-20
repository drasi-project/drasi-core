// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
//
// Transactions: which changes stay together on their way through the
// graph, and where the effect of a change and its confirmation are one
// write.
//
// This model states a design. It was written from what DrasiLib does today
// (source transactions in components/contracts/src/source/transaction.rs,
// the transaction model in docs/reference/transaction-model.md, and
// transactional delivery in lib/src/graph/delivery.rs), from `process_restart.qnt`,
// whose rules R2 to R7 it builds on, and from the systems that solved this
// before (S-Store: each step on a batch is one transaction, and the steps
// of a path run in order; Kafka and MillWheel: the position, the state and
// the output are one write; Flink's sinks: an effect that is one write
// with its confirmation needs no dropping of repeats).
//
// The example: a customer places an order with two lines. The shop's
// database writes them in one transaction. `orders` reads them,
// `order-lines` joins each line to its order, `big-orders` keeps the orders
// above an amount, and `ledger` writes each change of `big-orders` to a
// database.
//
// The rules:
// - X1. A unit. A source that states it gives the changes of one
//   transaction of its outside system as one unit, and the unit has one
//   position. Every rule of `data_flow` and of `process_restart` is about units: a
//   pipe holds, drops, replays and confirms a whole unit. So no connection
//   carries a part of a transaction.
// - X2. A transaction above the limit. A source states the limits of one
//   unit. It never splits a transaction that is above them, and it
//   publishes nothing of that transaction. What it does then depends on
//   who writes to its outside system.
//   A source that only reads its outside system cannot refuse the
//   transaction, because that system has stored it. The source fails and
//   waits for a person. The transactions after it wait too, because the
//   order of the units is kept. If the source went on instead, a
//   transaction that is stored would never reach the graph.
//   A source that carries out the writes of its outside system itself
//   (the shop writes its orders through `orders`) refuses the transaction
//   there, before that system stores it: the writer gets the error,
//   nothing of the transaction exists anywhere, and the source goes on
//   with the next transaction. Nothing is lost, because nothing was
//   stored.
// - X3. A unit is taken whole. A continuous model that keeps state saves
//   the effect of every change of a unit, its position and its output for
//   the unit in one write (`process_restart`, R2), and its output for one unit is
//   one unit. So its state and its subscribers have all of a transaction
//   or nothing of it, after a restart too.
// - X4. Steps of one transaction. Continuous models in a row can be the
//   steps of one transaction: the position of the first, the state of each
//   and the output of the last are one write, and no pipe is between them.
//   Then their states never differ by a unit.
// - X5. No transaction crosses a pipe. Two components that a pipe joins
//   never share a write. What holds between them is `process_restart`, R3 to R5:
//   the later one gets each unit once, and it can be behind.
// - X6. A delivery that is one write. A reaction that writes to a store
//   that takes part in the graph's write saves its effect and its
//   confirmation in one write. Then that store has each unit once and
//   whole, with no dropping of repeats (`process_restart`, R7). A reaction that
//   delivers first and confirms after it gives each change at least once,
//   and the outside system can see a part of a unit.
// - X7. What the graph does not do. It does not hold a transaction of an
//   outside system open, and it cannot take back an effect on an outside
//   system that is not part of its write.
//
// Where DrasiLib differs today. The code was compared with the rules on
// 2026-12-20. Confirmed in the code:
// - X1: whether a source gives whole transactions is its kind
//   (`drasi.source/postgres-transactions` and
//   `drasi.source/postgres-changes`,
//   components/sources/postgres/src/component.rs), and a Continuous Query
//   asks for them with its setting `sourceTransactions`
//   (components/query-common/src/configuration.rs). No capability states
//   either.
// - X3: a Continuous Query saves a unit in one write only with atomic
//   publication on a persistent store. Without `sourceTransactions` it may
//   keep its state in memory or publish in two writes ("complete source
//   transactions require atomic publication",
//   components/plugin-sdk/src/continuous_model/engine.rs).
// - X4: the steps of one transaction are continuous models that implement
//   `TransactionalContinuousModel`
//   (lib/src/graph/continuous_models/transaction.rs). Of the plugins,
//   `arithmetic` declares it and the query plugin does not, so a
//   Continuous Query cannot be a step.
// - X6: a transactional delivery is one write for each operation and not
//   for each unit ("Atomicity is per operation, not the entire input
//   batch", `TransactionalDeliveryHandler`, lib/src/graph/delivery.rs). So
//   the store can have a part of a unit.
// Confirmed in the code as followed:
// - X2. The PostgreSQL source only reads: a transaction above the limit is
//   not confirmed, and it is read again whole when the limit is higher
//   (the test
//   `postgres_rejected_group_is_not_acknowledged_and_higher_limit_replays_it_whole`,
//   components/host-sdk/tests/postgres_components/main.rs). The SQLite
//   source carries out the writes of its outside system: a change above
//   the limits fails the writer's transaction (`Capture::push`,
//   components/sqlite-common/src/capture/worker/capture.rs), and the
//   worker rolls the transaction back, gives the writer the error and
//   takes the next command
//   (components/sqlite-common/src/capture/worker.rs).
// Reported by a reading of the code and not confirmed line by line:
// - X1: a Continuous Query that asks for whole transactions and gets
//   single changes fails when it runs (`SourceTransactionError::Unmarked`),
//   and the output of a Continuous Query does not carry the mark of a
//   whole transaction, so a second one behind it cannot ask for them.
// - X2: the MySQL source fails as the PostgreSQL source does.
// - X6: the store of a transactional delivery is a store of DrasiLib that
//   the `DeliveryRunner` owns, and no reaction plugin in this repository
//   uses it.
// - X5 and X7 are followed.
//
// DrasiLib symbols that the rules are named after:
// `SourceTransactionLimits`, `SourceTransactionError`
// (components/contracts/src/source/transaction.rs), `TransactionModel`
// (the kind `drasi.continuous-model/transaction`),
// `DeliveryRunner::deliver_transactional` (lib/src/graph/delivery.rs).
//
// Abstracted away: content (a change is its number, and SIZE changes in a
// row are one transaction); pipes, confirmations and the saved output of a
// component (`process_restart.qnt`): a later component takes a unit when the
// earlier one has saved it; a step that fails (nothing of the unit is
// saved, and the unit is taken again); the limits as sizes (an instance
// names the transactions that are above them); the writer of the outside
// system (a refusal is one step of the source); what the person does
// after a failure (a higher limit, and the source reads the transaction
// again, whole); time.
//
// Bounds: TRANSACTIONS transactions of SIZE changes and MAX_RESTARTS
// restarts of the process, fixed by the instances at the end of the file.

module transaction {
  const TRANSACTIONS: int
  const SIZE: int
  const MAX_RESTARTS: int
  // The source gives each transaction as one unit. Without it each change
  // is a unit of its own.
  const WHOLE_TRANSACTIONS: bool
  // The transactions that are above the limits of a unit.
  const ABOVE_THE_LIMIT: Set[int]
  // The two continuous models are steps of one transaction. Without it a
  // pipe joins them.
  const STEPS_OF_ONE_TRANSACTION: bool
  // The reaction's effect and its confirmation are one write.
  const DELIVERY_IS_ONE_WRITE: bool
  // The source carries out the writes of its outside system itself, so it
  // can refuse a transaction before that system stores it. Without it the
  // source only reads what its outside system has stored.
  const SOURCE_WRITES_OUTSIDE: bool
  // A fault that X2 forbids, for the instance that shows why: a source
  // that only reads publishes nothing of a transaction above the limit
  // and goes on.
  const READER_GOES_ON: bool

  pure val CHANGES = 1.to(TRANSACTIONS * SIZE)
  pure def transactionOf(c: int): int = (c - 1) / SIZE + 1
  pure val UNITS = if (WHOLE_TRANSACTIONS) 1.to(TRANSACTIONS) else CHANGES
  // The changes of a unit, and the transaction that it is of.
  pure def changesOf(u: int): Set[int] =
    if (WHOLE_TRANSACTIONS) CHANGES.filter(c => transactionOf(c) == u) else Set(u)
  pure def transactionOfUnit(u: int): int = if (WHOLE_TRANSACTIONS) u else transactionOf(u)

  type State = {
    // The source: its position in its outside system, the transactions
    // that it passed and did not publish, and whether it failed. Every
    // unit up to the position is published, or it is of a transaction
    // that the source did not publish.
    sourcePosition: int,
    notPublished: Set[int],
    sourceFailed: bool,
    // The first continuous model, on its store: the changes whose effect
    // is in its state, and its position.
    first: Set[int],
    firstPosition: int,
    // The second continuous model, on its store.
    second: Set[int],
    secondPosition: int,
    // The reaction, in memory: the changes of the next unit that it has
    // delivered since the last restart.
    delivered: Set[int],
    // The graph's record: the units that the reaction confirmed.
    confirmed: int,
    // The store of the reaction's outside system: how many times it has
    // each change.
    ledger: int -> int,
    restarts: int,
  }

  var s: State

  // The source published the unit.
  def isPublished(u: int): bool =
    u <= s.sourcePosition and not(s.notPublished.contains(transactionOfUnit(u)))

  // The first published unit after a position, or 0 when there is none
  // yet. A transaction that the source did not publish has no unit, so a
  // component goes from the unit before it to the unit after it.
  def unitAfter(position: int): int =
    UNITS.fold(0, (found, u) =>
      if (u > position and isPublished(u) and (found == 0 or u < found)) u else found)

  // The last unit that the source published, or 0.
  val lastPublished: int = UNITS.fold(0, (last, u) => if (isPublished(u) and u > last) u else last)

  // The source refused the transaction at its outside system, so that
  // system did not store it. A source that only reads refuses nothing:
  // its outside system has stored every transaction.
  def refusedAtTheWriter(t: int): bool = SOURCE_WRITES_OUTSIDE and s.notPublished.contains(t)

  action init = all {
    s' = {
      sourcePosition: 0, notPublished: Set(), sourceFailed: false, first: Set(), firstPosition: 0, second: Set(), secondPosition: 0,
      delivered: Set(), confirmed: 0, ledger: CHANGES.mapBy(c => 0), restarts: 0,
    },
  }

  // X1: the source publishes its next unit.
  action publish = {
    val u = s.sourcePosition + 1
    all {
      not(s.sourceFailed),
      UNITS.contains(u),
      not(ABOVE_THE_LIMIT.contains(transactionOfUnit(u))),
      s' = { ...s, sourcePosition: u },
    }
  }

  // X2: the next transaction is above the limit, and the source only
  // reads its outside system. That system has stored the transaction, so
  // the source cannot refuse it. The source fails.
  action sourceFails = {
    val u = s.sourcePosition + 1
    all {
      not(SOURCE_WRITES_OUTSIDE),
      not(READER_GOES_ON),
      not(s.sourceFailed),
      UNITS.contains(u),
      ABOVE_THE_LIMIT.contains(transactionOfUnit(u)),
      s' = { ...s, sourceFailed: true },
    }
  }

  // X2: the next transaction is above the limit, and the source carries
  // out the writes of its outside system. It refuses the transaction
  // there: the writer gets the error, the outside system stores nothing
  // of it, and the source goes on.
  action refuseAtTheWriter = {
    val u = s.sourcePosition + 1
    all {
      SOURCE_WRITES_OUTSIDE,
      UNITS.contains(u),
      ABOVE_THE_LIMIT.contains(transactionOfUnit(u)),
      s' = { ...s, sourcePosition: u, notPublished: s.notPublished.union(Set(transactionOfUnit(u))) },
    }
  }

  // The fault that X2 forbids: a source that only reads publishes nothing
  // of the transaction and goes on. Its outside system has the
  // transaction.
  action readerGoesOn = {
    val u = s.sourcePosition + 1
    all {
      not(SOURCE_WRITES_OUTSIDE),
      READER_GOES_ON,
      UNITS.contains(u),
      ABOVE_THE_LIMIT.contains(transactionOfUnit(u)),
      s' = { ...s, sourcePosition: u, notPublished: s.notPublished.union(Set(transactionOfUnit(u))) },
    }
  }

  // X3 and X4: the steps of one transaction take a unit in one write.
  action takeAsOneTransaction = {
    val u = unitAfter(s.firstPosition)
    all {
      STEPS_OF_ONE_TRANSACTION,
      u > 0,
      s' = { ...s,
        first: s.first.union(changesOf(u)), firstPosition: u,
        second: s.second.union(changesOf(u)), secondPosition: u,
      },
    }
  }

  // X3: the first continuous model takes a unit in one write.
  action firstTakes = {
    val u = unitAfter(s.firstPosition)
    all {
      not(STEPS_OF_ONE_TRANSACTION),
      u > 0,
      s' = { ...s, first: s.first.union(changesOf(u)), firstPosition: u },
    }
  }

  // X3 and X5: the second takes a unit that the first has saved.
  action secondTakes = {
    val u = unitAfter(s.secondPosition)
    all {
      not(STEPS_OF_ONE_TRANSACTION),
      u > 0,
      u <= s.firstPosition,
      s' = { ...s, second: s.second.union(changesOf(u)), secondPosition: u },
    }
  }

  // X6: the reaction writes the next unit and its confirmation in one
  // write.
  action deliverAsOneWrite = {
    val u = unitAfter(s.confirmed)
    all {
      DELIVERY_IS_ONE_WRITE,
      u > 0,
      u <= s.secondPosition,
      s' = { ...s,
        ledger: CHANGES.mapBy(c => if (changesOf(u).contains(c)) s.ledger.get(c) + 1 else s.ledger.get(c)),
        confirmed: u,
      },
    }
  }

  // X6: the reaction delivers one change of the next unit.
  action deliverChange = {
    val u = unitAfter(s.confirmed)
    nondet c = CHANGES.oneOf()
    all {
      not(DELIVERY_IS_ONE_WRITE),
      u > 0,
      u <= s.secondPosition,
      changesOf(u).contains(c),
      not(s.delivered.contains(c)),
      not(changesOf(u).exists(x => x < c and not(s.delivered.contains(x)))),
      s' = { ...s, delivered: s.delivered.union(Set(c)), ledger: s.ledger.set(c, s.ledger.get(c) + 1) },
    }
  }

  // X6: the reaction confirms the unit, and the graph saves that.
  action confirm = {
    val u = unitAfter(s.confirmed)
    all {
      not(DELIVERY_IS_ONE_WRITE),
      u > 0,
      u <= s.secondPosition,
      changesOf(u).subseteq(s.delivered),
      s' = { ...s, confirmed: u, delivered: Set() },
    }
  }

  // The process ends and starts again. Every store is kept.
  action restart = all {
    s.restarts < MAX_RESTARTS,
    s' = { ...s, restarts: s.restarts + 1, delivered: Set() },
  }

  action step = any {
    publish, sourceFails, refuseAtTheWriter, readerGoesOn,
    takeAsOneTransaction, firstTakes, secondTakes,
    deliverAsOneWrite, deliverChange, confirm, restart,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  // A set of changes has all of each transaction or nothing of it.
  pure def whole(changes: Set[int]): bool = CHANGES.forall(a => CHANGES.forall(b =>
    (transactionOf(a) == transactionOf(b) and changes.contains(a)) implies changes.contains(b)))

  // X1 and X3: no state has a part of a transaction.
  val noStateHasAPartOfATransaction = whole(s.first) and whole(s.second)

  // X4: the steps of one transaction never differ.
  val stepsNeverDiffer = s.first == s.second

  // X5: a later component is never ahead of an earlier one.
  val laterIsNeverAhead = and {
    s.second.subseteq(s.first),
    CHANGES.forall(c => s.ledger.get(c) > 0 implies s.second.contains(c)),
  }

  // X6: the outside store has no part of a transaction.
  val outsideStoreHasNoPartOfATransaction = whole(CHANGES.filter(c => s.ledger.get(c) > 0))

  // X6: the outside store has each change at most once.
  val outsideStoreHasEachChangeOnce = CHANGES.forall(c => s.ledger.get(c) <= 1)

  // X2: nothing of a transaction above the limit is in a state or in the
  // outside store.
  val nothingFromATransactionAboveTheLimit = CHANGES.forall(c =>
    ABOVE_THE_LIMIT.contains(transactionOf(c)) implies and {
      not(s.first.contains(c)), not(s.second.contains(c)), s.ledger.get(c) == 0,
    })

  // X2: a source that only reads keeps the order. Nothing of a
  // transaction after one above the limit is in a state.
  val nothingLaterFromASourceThatOnlyReads = not(SOURCE_WRITES_OUTSIDE) implies CHANGES.forall(c =>
    ABOVE_THE_LIMIT.exists(t => t < transactionOf(c)) implies not(s.first.contains(c)))

  // X2: a source that carries out the writes of its outside system does
  // not fail for a transaction above the limit.
  val aSourceThatWritesDoesNotFail = SOURCE_WRITES_OUTSIDE implies not(s.sourceFailed)

  // X2: a source leaves out only a transaction that is above the limit.
  val onlyAboveTheLimitIsLeftOut = s.notPublished.subseteq(ABOVE_THE_LIMIT)

  // Every unit is through.
  val through: bool = and {
    s.sourcePosition == UNITS.size(),
    s.firstPosition == lastPublished,
    s.secondPosition == lastPublished,
    s.confirmed == lastPublished,
  }

  // X2: nothing that the outside system of the source stored is lost.
  // When every unit is through, every change of a transaction that was
  // not refused at the writer is in each state and in the outside store.
  val nothingStoredIsLost = through implies CHANGES.forall(c =>
    not(refusedAtTheWriter(transactionOf(c))) implies and {
      s.first.contains(c), s.second.contains(c), s.ledger.get(c) >= 1,
    })
  val throughMeansEveryChangeEverywhere = through implies CHANGES.forall(c => and {
    s.first.contains(c), s.second.contains(c), s.ledger.get(c) >= 1,
  })

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  val witnessNoThroughAfterEveryRestart = not(through and s.restarts == MAX_RESTARTS)
  val witnessNoStateWithAPartOfATransaction = whole(s.first) and whole(s.second)
  val witnessNoStepBehind = s.first == s.second
  val witnessNoPartOfATransactionAtTheOutsideStore = whole(CHANGES.filter(c => s.ledger.get(c) > 0))
  val witnessNoChangeTwiceAtTheOutsideStore = CHANGES.forall(c => s.ledger.get(c) <= 1)
  val witnessNoSourceFailure = not(s.sourceFailed)
  val witnessNoTransactionBeforeTheFailure = not(s.sourceFailed and s.confirmed > 0)
  val witnessNoLaterTransactionThrough = not(s.notPublished.exists(t =>
    CHANGES.exists(c => transactionOf(c) > t and s.ledger.get(c) >= 1)))
  val witnessNoStoredTransactionLost = not(through and CHANGES.exists(c =>
    not(refusedAtTheWriter(transactionOf(c))) and not(s.first.contains(c))))
}

// ----------------------------------------------------------------------
// Instances
// ----------------------------------------------------------------------

// Whole transactions, steps of one transaction, and a delivery that is one
// write.
// check: transaction_whole invariant noStateHasAPartOfATransaction holds
// check: transaction_whole invariant stepsNeverDiffer holds
// check: transaction_whole invariant laterIsNeverAhead holds
// check: transaction_whole invariant outsideStoreHasNoPartOfATransaction holds
// check: transaction_whole invariant outsideStoreHasEachChangeOnce holds
// check: transaction_whole invariant throughMeansEveryChangeEverywhere holds
// check: transaction_whole invariant witnessNoThroughAfterEveryRestart violated -- witness
module transaction_whole {
  import transaction(
    TRANSACTIONS = 2,
    SIZE = 2,
    MAX_RESTARTS = 2,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(),
    STEPS_OF_ONE_TRANSACTION = true,
    DELIVERY_IS_ONE_WRITE = true,
    SOURCE_WRITES_OUTSIDE = false,
    READER_GOES_ON = false
  ).*
}

// Whole transactions, a pipe between the continuous models, and a reaction
// that delivers first and confirms after it.
// check: transaction_pipe invariant noStateHasAPartOfATransaction holds
// check: transaction_pipe invariant laterIsNeverAhead holds
// check: transaction_pipe invariant throughMeansEveryChangeEverywhere holds
// check: transaction_pipe invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: transaction_pipe invariant witnessNoStepBehind violated -- witness: with a pipe between them, `order-lines` has an order that `big-orders` does not have yet
// check: transaction_pipe invariant witnessNoPartOfATransactionAtTheOutsideStore violated -- witness: the reaction delivers one change at a time, and the database has one line of an order
// check: transaction_pipe invariant witnessNoChangeTwiceAtTheOutsideStore violated -- witness: the process ended between a delivery and its confirmation, and the database has a line twice
module transaction_pipe {
  import transaction(
    TRANSACTIONS = 2,
    SIZE = 2,
    MAX_RESTARTS = 2,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(),
    STEPS_OF_ONE_TRANSACTION = false,
    DELIVERY_IS_ONE_WRITE = false,
    SOURCE_WRITES_OUTSIDE = false,
    READER_GOES_ON = false
  ).*
}

// A source that does not give whole transactions.
// check: transaction_single_changes invariant laterIsNeverAhead holds
// check: transaction_single_changes invariant outsideStoreHasEachChangeOnce holds
// check: transaction_single_changes invariant throughMeansEveryChangeEverywhere holds
// check: transaction_single_changes invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: transaction_single_changes invariant witnessNoStateWithAPartOfATransaction violated -- witness: the source gives each change alone, and a state has one line of an order
// check: transaction_single_changes invariant witnessNoPartOfATransactionAtTheOutsideStore violated -- witness
module transaction_single_changes {
  import transaction(
    TRANSACTIONS = 2,
    SIZE = 2,
    MAX_RESTARTS = 1,
    WHOLE_TRANSACTIONS = false,
    ABOVE_THE_LIMIT = Set(),
    STEPS_OF_ONE_TRANSACTION = false,
    DELIVERY_IS_ONE_WRITE = true,
    SOURCE_WRITES_OUTSIDE = false,
    READER_GOES_ON = false
  ).*
}

// The second of three transactions is above the limit, and the source
// only reads its outside system.
// check: transaction_above_the_limit invariant noStateHasAPartOfATransaction holds
// check: transaction_above_the_limit invariant stepsNeverDiffer holds
// check: transaction_above_the_limit invariant laterIsNeverAhead holds
// check: transaction_above_the_limit invariant outsideStoreHasNoPartOfATransaction holds
// check: transaction_above_the_limit invariant outsideStoreHasEachChangeOnce holds
// check: transaction_above_the_limit invariant nothingFromATransactionAboveTheLimit holds
// check: transaction_above_the_limit invariant nothingLaterFromASourceThatOnlyReads holds
// check: transaction_above_the_limit invariant witnessNoSourceFailure violated -- witness: the second order is above the limit, and the source fails
// check: transaction_above_the_limit invariant witnessNoTransactionBeforeTheFailure violated -- witness: the first order is through, and nothing of the second or the third is
module transaction_above_the_limit {
  import transaction(
    TRANSACTIONS = 3,
    SIZE = 2,
    MAX_RESTARTS = 1,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(2),
    STEPS_OF_ONE_TRANSACTION = true,
    DELIVERY_IS_ONE_WRITE = true,
    SOURCE_WRITES_OUTSIDE = false,
    READER_GOES_ON = false
  ).*
}

// The second of three transactions is above the limit, and the source
// carries out the writes of its outside system: the shop writes its orders
// through `orders`.
// check: transaction_refused_at_the_writer invariant noStateHasAPartOfATransaction holds
// check: transaction_refused_at_the_writer invariant stepsNeverDiffer holds
// check: transaction_refused_at_the_writer invariant laterIsNeverAhead holds
// check: transaction_refused_at_the_writer invariant outsideStoreHasNoPartOfATransaction holds
// check: transaction_refused_at_the_writer invariant outsideStoreHasEachChangeOnce holds
// check: transaction_refused_at_the_writer invariant nothingFromATransactionAboveTheLimit holds
// check: transaction_refused_at_the_writer invariant aSourceThatWritesDoesNotFail holds
// check: transaction_refused_at_the_writer invariant onlyAboveTheLimitIsLeftOut holds
// check: transaction_refused_at_the_writer invariant nothingStoredIsLost holds
// check: transaction_refused_at_the_writer invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: transaction_refused_at_the_writer invariant witnessNoLaterTransactionThrough violated -- witness: the second order was refused at the shop, and the third is in the ledger
module transaction_refused_at_the_writer {
  import transaction(
    TRANSACTIONS = 3,
    SIZE = 2,
    MAX_RESTARTS = 1,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(2),
    STEPS_OF_ONE_TRANSACTION = true,
    DELIVERY_IS_ONE_WRITE = true,
    SOURCE_WRITES_OUTSIDE = true,
    READER_GOES_ON = false
  ).*
}

// The same source, with a pipe between the continuous models and a
// reaction that delivers first and confirms after it. The first and the
// third of three transactions are above the limit, so the source ends on
// a transaction that it refused.
// check: transaction_refused_pipe invariant noStateHasAPartOfATransaction holds
// check: transaction_refused_pipe invariant laterIsNeverAhead holds
// check: transaction_refused_pipe invariant nothingFromATransactionAboveTheLimit holds
// check: transaction_refused_pipe invariant onlyAboveTheLimitIsLeftOut holds
// check: transaction_refused_pipe invariant nothingStoredIsLost holds
// check: transaction_refused_pipe invariant witnessNoThroughAfterEveryRestart violated -- witness
// check: transaction_refused_pipe invariant witnessNoLaterTransactionThrough violated -- witness: the first order was refused at the shop, and the second is in the ledger
module transaction_refused_pipe {
  import transaction(
    TRANSACTIONS = 3,
    SIZE = 2,
    MAX_RESTARTS = 1,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(1, 3),
    STEPS_OF_ONE_TRANSACTION = false,
    DELIVERY_IS_ONE_WRITE = false,
    SOURCE_WRITES_OUTSIDE = true,
    READER_GOES_ON = false
  ).*
}

// The fault that X2 forbids: the source only reads its outside system,
// and it goes on after a transaction above the limit.
// check: transaction_reader_goes_on invariant noStateHasAPartOfATransaction holds
// check: transaction_reader_goes_on invariant nothingFromATransactionAboveTheLimit holds
// check: transaction_reader_goes_on invariant witnessNoLaterTransactionThrough violated -- witness: the source went on, and the third order is in the ledger
// check: transaction_reader_goes_on invariant witnessNoStoredTransactionLost violated -- witness: the shop's database has the second order, and no state and no ledger ever gets it
module transaction_reader_goes_on {
  import transaction(
    TRANSACTIONS = 3,
    SIZE = 2,
    MAX_RESTARTS = 1,
    WHOLE_TRANSACTIONS = true,
    ABOVE_THE_LIMIT = Set(2),
    STEPS_OF_ONE_TRANSACTION = true,
    DELIVERY_IS_ONE_WRITE = true,
    SOURCE_WRITES_OUTSIDE = false,
    READER_GOES_ON = true
  ).*
}
