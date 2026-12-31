# The Continuous Query component on the component contract

A design study, 2026-12-30. By reading only: nothing was built or run, and the sketch is not compiled.

Short names for paths, all below `drasi-core/`:
`contract/` = `components/contracts/src/contract/`; `query/` = `components/continuous-models/query/src/`;
`common/` = `components/query-common/src/`; `runner/` = `graph-runner/src/`.
The surveys `query-form.md`, `test-query.md` and `other-query-paths.md` list callers and tests in detail; this file does not repeat them.

Example: `orders` is a source, `big-orders` is a query (orders with a total of at least 100), `email` reads `big-orders`.

## 0. The main points

1. **The engine fits.** The four indexes of `IndexHandle` (`contract/build.rs`) go unchanged into the four `with_*` calls of `QueryBuilder` (`core/src/query/query_builder.rs`). The component becomes about 500 lines; today it is 1,784 lines without tests, and `common/` is 1,849.
2. **A step that fails in a memory graph cannot be undone today, and then a result is lost for good.** The indexes in memory write in place (`core/src/in_memory_index/`), and their session does nothing (`NoOpSessionControl`). The step fails after it stored order 7. The record comes again (S5). `admit_mutation` (`core/src/query/evaluator.rs`) sees that order 7 is already there with the same contents and skips it. The row never reaches `email`. An index in memory that can undo a step must come first.
3. **The query keeps its present rows in its own state.** That one map gives the present state, the "before" of a row, and the net change of a record. It replaces `query/view.rs` and most of `common/`.

## 1. The component

### 1.1 Settings

| Setting | Mark | Remark |
|---|---|---|
| `query` | none: a change begins again | the text |
| `language` | none | `cypher` (default) or `gql` |
| `joins` | none | default empty. Today's type `QueryJoinConfig` (`components/contracts/src/query/joins.rs`) has no `JsonSchema`, so the query crate gets its own small struct |
| `labels` | none | by IN port, default empty; the page has it (`call-sites.md` 4.6) |

No setting is `live` or `keeps_data`. Any change of them changes what the result is, so the default answer of `loses` (`Planned::from_marks`, `contract/settings.rs`) is right and the component does not write `loses`.

Gone: `inputs`, `stream`, `bootstrap`, `volatile`, `publication`, `recovery` (the graph's), `middleware` and `pipeline` (transforms of the IN port), `outboxCapacity` (`ports.<out>.buffer`), `sourceTransactions` (a record is one step), `resetConfiguration` (`.begin_again(name)`), `result.label` (question 1).

Answers of `loses`:

| Change | Answer |
|---|---|
| text, language, joins, labels | `Loss::Data`: begins again |
| inputs or transforms added, removed, changed | `Loss::Data`, from `from_marks` (`choices.md` 13) |
| buffer, `joinWindowMs`, name | not asked: the graph's own settings |
| the text changes only in white space | `Loss::Data` too. The price is a needless new start; comparing the parsed text can come later |

### 1.2 Ports

- One IN port for each input of the definition, by `Ports::inputs`.
- One OUT port, `out`, with `Schema::Row` whose columns are the names of `RETURN`. The types are not known, and `PropertySchema::data_type` may stay empty.
- One port for notices, `due`. A user who names an input `due` needs `toPort`; `Ports::check` should refuse the clash.
- `Need::IndexStore`.

`ports` parses the text. So a text that is wrong is refused before anything is built, at the setting `query`.

### 1.3 The sketch

```rust
use drasi_contracts::contract::prelude::*;              // as components/scripted/src/continuous_model.rs
use drasi_core::{..};                                   // the engine, as it is

/// Runs one Continuous Query.
#[derive(Settings)]
pub struct Settings_ {
    /// The query.
    query: String,
    /// The language of the query.
    #[setting(default = Language::Cypher)]
    language: Language,
    /// Relations that the query makes between items with equal properties.
    #[setting(default = Vec::new())]
    joins: Vec<Join>,
    /// The labels to ask an input for, by IN port. The labels of the query when a port is not here.
    #[setting(default = BTreeMap::new())]
    labels: BTreeMap<String, Vec<String>>,
}

pub struct ContinuousQuery {
    settings: Settings_,
    index: IndexHandle,                 // contract/build.rs: "to own for its whole life"
    engine: Option<QueryEvaluator>,     // from `start` to `stop`
}

#[component("drasi/query")]
impl ContinuousModel for ContinuousQuery {
    type Settings = Settings_;

    fn ports(settings: &Settings_, ports: &mut Ports) -> Result<()> {
        let query = parse(settings)?;                                    // Error::permanent, at `query`
        ports.inputs();                                                  // contract/ports.rs
        // CONTRACT LACKS: `inputs()` returns nothing, so the labels have no place:
        //   ports.inputs().labels(labels_of(&query, &settings.joins));
        for (port, labels) in &settings.labels {
            // CONTRACT LACKS: a rule for `input(name)` next to `inputs()` (is it one port or two?)
            ports.input(port).labels(labels);
        }
        ports.notice("due");
        let columns = columns_of(&query).map(PropertySchema::new);       // query_ast::ProjectionClause
        ports.output("out").schema(Schema::Row(columns.collect()));
        ports.needs(Need::IndexStore);
        Ok(())
    }

    fn build(settings: Settings_, build: &Build) -> Result<Self> {       // opens nothing
        Ok(Self { index: build.index()?, settings, engine: None })
    }

    async fn start(&mut self) -> Result<()> {
        let engine = builder(&self.settings)?                            // text, parser, functions, joins
            .with_element_index(self.index.elements.clone())
            .with_archive_index(self.index.archive.clone())
            .with_result_index(self.index.results.clone())
            .with_future_queue(self.index.delayed.clone())
            // CONTRACT LACKS: this calls ElementIndex::set_joins, and a call outside a step is an error
            .try_build_evaluator().await.map_err(Error::permanent)?;
        self.engine = Some(engine);
        Ok(())
    }

    async fn step(&self, record: Record, step: &mut Step<'_>) -> Result<()> {
        let engine = self.engine.as_ref().ok_or_else(|| Error::permanent("not started"))?;
        let now = step.graph_time();
        let (changes, order) = if record.port() == "due" {
            step.state().remove("asked").await?;                         // that notice is used up
            (self.next_due(now).await?, ChangeOrdering::EventTime)
        } else {
            (changes_of(&record)?, order_of(&record))                    // 1.4
        };
        let results = engine.evaluate_changes_with_ordering(changes, order).await.map_err(failed)?;
        let rows = net_rows(results, step.state()).await?;               // 1.5
        step.push("out", rows)?;                                         // empty sends nothing (C6)
        self.ask_for_the_next(step).await
    }

    async fn present_state(&self, _: &str, state: &StateView) -> Result<Present> {
        let rows = state.map("rows").entries::<Row>();
        Ok(Present::from(rows.map_ok(|(_, row)| Change::insert(row))))
    }

    async fn stop(&mut self, _: StopMode) -> Result<()> {
        self.engine = None;
        Ok(())
    }
    // `initialize`, `pause`, `resume`, `dispose`, `settings_changed`, `run`: the defaults.
    // `dispose(Data::Erase)` has nothing to do: the graph erases the state and the indexes.
}

impl ContinuousQuery {
    /// C10: one entry of delayed work, if one is due.
    async fn next_due(&self, now: GraphTime) -> Result<Vec<SourceChange>> {
        let due = self.index.delayed.peek_due_time().await.map_err(store)?;
        if due.is_none_or(|due| due > now.as_millis()) {
            return Ok(Vec::new());                                       // it was withdrawn meanwhile
        }
        let entry = self.index.delayed.pop().await.map_err(store)?;
        Ok(entry.map(|future_ref| SourceChange::Future { future_ref }).into_iter().collect())
    }

    /// Asks the graph for a notice at the time of the first entry, when that time has changed.
    async fn ask_for_the_next(&self, step: &mut Step<'_>) -> Result<()> {
        let first = self.index.delayed.peek_due_time().await.map_err(store)?;
        if step.state().get::<u64>("asked").await? == first {
            return Ok(());
        }
        match first {
            Some(at) => {
                step.state().put("asked", &at).await?;
                step.notify_at("due", "next", GraphTime::from_millis(at)).await
            }
            None => {
                step.state().remove("asked").await?;
                step.withdraw_notice("due", "next").await
            }
        }
    }
}

/// An error of the store can pass. An error of the data comes back each time (P9).
fn failed(error: EvaluationError) -> Error {
    match error {
        EvaluationError::IndexError(error) => store(error),
        error => Error::permanent(error),
    }
}
fn store(error: IndexError) -> Error { Error::retryable(error) }         // CorruptedData, NotSupported: permanent
```

### 1.4 A record becomes changes for the engine

`changes_of` turns the whole record into one call of the engine. Up to 100 changes of starting data come in one record (`call-sites.md`, choice 18).

| `Change` (`contract/data.rs`) | `SourceChange` |
|---|---|
| insert | `Insert { element }` |
| update (the whole item) | `Replace { element }`; `Update` with parts of an item is never used |
| delete (only the id) | `Delete { metadata }` with no labels. `admit_mutation` uses only the reference and the time |

- **Identity**: the namespace of an `ElementReference` is the name of the IN port; the id is the item's id. The two ends of a relation are in the same port.
- **Label**: a node or a relation has one label. A row has none (question 1).
- **Time**: `change.time()`, else `record.source_time()`. The engine refuses a time above 10^13 ms (`InvalidSourceTime`), so that fails the query.
- **Order** (`order_of`): `record.id().cause().is_none()` means that a source made the record, so `ChangeOrdering::EventTime`: the later Source Time wins. Otherwise `ProducerSequence`: a model may send a row with an older time, and its order is the order of its records. The contract has all this. See question 4.
- **A late record** (C5) is evaluated like any other. The query does not look at `is_late`.

### 1.5 Results become rows

`net_rows` reads and writes the state map `rows`, whose key is the row's signature as text (`row_signature` in `core-types/src/query.rs`):

1. For each result, in order: `Adding`, `Updating` and `Aggregation` set the row to `after`; `Removing` removes it; `Noop` does nothing. The first time that a signature comes up, the row in the map is its "before".
2. At the end, for each signature: none then some is `Change::insert`; some then some is `Change::update(..).with_before(..)`; some then none is `Change::delete(..).with_before(..)`; equal is nothing.
3. Values go through `ElementPropertyMap::try_from(&BTreeMap<String, VariableValue>)` (`core-types/src/models/element_value.rs`), which keeps the types, whole nodes included (as `Typed`; not tried).

The key is a hash of 64 bits. Today's row id is the same hash as 16 hexadecimal digits (`ResultNodeProjector::reference`, `components/contracts/src/wire/graph_codec/result_node.rs`). Keep that text.

### 1.6 The indexes and the step

The engine needs these calls and no others. "In the step" means: undone with it.

| Trait | Calls used | Where |
|---|---|---|
| `ElementIndex` | `get_element`, `set_element`, `delete_element`, `get_slot_element_by_ref`, `get_slot_elements`, `get_slot_elements_by_inbound`, `get_slot_elements_by_outbound` | in the step |
| | `set_joins` | in `start`. It writes no data in any of the three stores: RocksDB (`element_index.rs:350`), Garnet (`element_index.rs:975`) and memory (`in_memory_element_index.rs:629`) replace a map in memory |
| | `clear` | never: the graph erases |
| `ElementArchiveIndex` | `get_element_as_at`, `get_element_versions` | in the step, only for the functions over the past |
| `ResultIndex` | `get`, `set`, `get_next`, `get_value_count`, `increment_value_count` | in the step |
| | `apply_sequence`, `sequence` | never. Today's wrapper answers `NotSupported` (`query/indexed.rs`) and the query runs |
| `FutureQueue` | `push`, `remove` (engine), `pop`, `peek_due_time` (component) | in the step |

One trap: the builder wraps the queue in `ShadowedFutureQueue` (`core/src/index_cache/shadowed_future_queue.rs`), which remembers the first due time in memory. A step that is undone leaves that memory wrong. So the component asks `IndexHandle::delayed` and never `QueryEvaluator::future_queue`.

### 1.7 Delayed work

`drasi.trueFor` puts an entry in the queue with its due time. The queue is the state (C10; decisions, lines 52 and 53). The notice is only a wake-up, and the query has at most one: key `next`, at the time of the first entry.

- One notice handles one entry, as today (`process_due_futures`, one transaction for each). If more is due, the step asks for a notice "now", and the graph can take other records between.
- An entry leaves the store in the step that handles it. If that step fails, it is there again, and so is the notice.
- Due times are Source Time and the notice is Graph Time. When a source's clock is five minutes ahead, the row comes five minutes later. That is how it is today.
- What the runner has to do is in 6, item 5.

### 1.8 A step that fails

| | Memory graph | Logged graph |
|---|---|---|
| state, notices, sends | never applied (`StepWrites`, `contract/flow.rs`) | the same |
| indexes | **stay changed today.** They must be undone by the graph's side | the open transaction of the store is rolled back (`SessionControl::rollback`) |
| evaluator object | keeps nothing but the head of the queue, see 1.6 | the same |
| after it | Failed. At a start the same record comes again and gives the same rows | the same |

A step can also be dropped at any `await`: `Work::step` in `runner/work.rs` returns `Taken::Dropped`. The indexes must be undone there too, so the undo belongs in the drop of a guard. `SessionGuard` (`core-types/src/interface/session_control.rs`) does exactly that, and `rollback` is not async.

Two ways to undo in memory, both inside `core/src/in_memory_index/`, about 200 to 300 lines:
- **(a) maps that share their parts** (`im`, already a dependency): `begin` keeps a clone, `rollback` puts it back. Little code; each read and write is slower.
- **(b) a list of the old values**, written while a step runs. Reads cost nothing; each place that writes needs a line (10 maps in three files).

Take (a) first and measure it with `query-perf`; take (b) if it costs too much. A wrapper around the public traits does not work: slots and half-made joins cannot be read back through them.

In a memory graph the query's data ends with the process, and it starts again by its way (M1).

## 2. What of today's code goes, stays or moves

### 2.1 The query crate

| File (`query/`) | Lines | What happens |
|---|---|---|
| `lib.rs` | 287 | goes: the plugin factory and descriptor. The call that builds the evaluator (15 lines) moves into `start` |
| `component.rs` | 472 | written new, about 200 lines |
| `config.rs`, `settings.rs` | 185, 138 | one settings struct, about 60 lines |
| `indexed.rs` | 280 | goes: `IndexHandle` |
| `view.rs` | 234 | goes: `present_state` |
| `observations.rs` | 122 | goes from here. Which numbers of a query are kept is a question for the telemetry of the runner |
| `update.rs`, `update/tests.rs` | 66, 213 | go: marks and `loses`; two of the tests are written again |
| `tests.rs` | 253 | 8 tests: see 9 |

### 2.2 `components/query-common`

| File (`common/`) | Lines | What happens |
|---|---|---|
| `configuration.rs` | 292 | `parser`, `query_builder`, `check_query_text` move to the query crate (about 60 lines); the rest goes |
| `execution.rs`, `query_output.rs` | 220, 242 | go: 1.4 and 1.5 |
| `query_state.rs`, `recovery.rs`, `publication.rs` | 546, 233, 139 | go: the graph's work |
| `definition.rs`, `lib.rs` | 125, 52 | go |

### 2.3 Elsewhere

| Where | Lines | What happens |
|---|---|---|
| `components/contracts/src/wire/query_codec.rs` | 1,032 | goes: a result is a `Row` |
| `.../wire/graph_codec/result_node.rs`, `result_change.rs` | 251, 131 | go; the hexadecimal key is kept |
| `components/contracts/src/query/` | about 1,100 | goes; `validate_query_joins` (20 lines) moves |
| `components/contracts/src/graph/scheduling.rs:145-255` | 110 | goes: `FutureWakeup` asks every 25 ms |
| `components/plugin-sdk/src/query_telemetry.rs` | 422 | goes |
| `components/plugin-sdk/src/continuous_model/` | 5,451 | goes with the old SDK; its queries are the largest user |
| `components/host-sdk/src/plugins/factory/query.rs`, `processing/` | 605, 4,442 | go with the old Host path |
| `lib/src/graph/query.rs`, `graph/query/` | 731 and more | go: `query-form.md` 2 |
| `lib/src/queries/label_extractor.rs` | 217 | **moves to the query crate**, with its 5 tests. It has the labels of a text and whether a pattern has no label |
| `core/src/graph/` | not read in full | the adapter of the engine for the old graph. The new component does not use it. Its transaction group may serve stage 7 |
| `core/src/query/continuous_query.rs` | stays | the shared tests run through it |

## 3. Middleware

Today a query has `middleware` (named, with a kind and a config), and each input has a `pipeline` of names. The engine runs them before it evaluates (`execute_source_middleware`).

| Kind | What it does | Needs the item as it was? | On the contract |
|---|---|---|---|
| `decoder`, `parseJson`, `promote`, `jq` | change properties | no | transform |
| `relabel` | changes the label | no | transform |
| `map` | makes other changes from one | not from the store, but it picks its rule by label | transform; a delete is hard, see below |
| `unwind` | one item for each element of a list | **yes**: reads `get_element` (`middleware/src/unwind.rs`) | the page calls it a transform; it needs memory |

So all seven become transforms of an IN port, as `call-sites.md` 4.4 says, and none is query logic. The six kinds without memory already have a trait for it: `StatelessMiddleware` (`middleware/src/stateless.rs`), over one `SourceChange`.

What is there today: the YAML of the page (`ports.<in>.transforms: [{kind, config}]`) and `Planned::transforms_changed`. The contract has no transform type, which is right, since an author writes none. The runner has none yet (slice F). `runner/side.rs` `check` returns the changes as they came.

**The hard part is a delete.** `Change::delete` has an id and no label, and `before` is optional. `unwind` of an order with three lines must delete three items, and `map` must know the label to pick its rule. Question 6.

The query is not part of this work. It must only see the records after the transforms, in starting data from inputs too (B2), and it must see a provider's data as it is (B3).

## 4. Joins, labels of inputs, starting data by label

- **`joins`** is a setting of the query. The engine makes the relations itself in its element index, from equal properties of two labels, across IN ports too. Nothing of it is in the graph. It is not the join of C5, which only puts the records of several inputs in order; the page should say so in one line.
- **The name of a port is not the label.** `MATCH (o:Order)` finds orders from every IN port. A query with the inputs `orders` and `payments` needs no more than their labels.
- **Labels for starting data.** From the text: all labels of nodes and relations, plus the labels in the keys of `joins`, minus the ids of `joins` (no sender has those). A pattern without a label means no labels at all, that is, everything (`LabelExtractor::matches_unlabeled`). `labels.<port>` in the settings replaces the answer for one port.
- They select starting data only (`contract/ports.rs`). Later changes come with every label, and the engine does not match the others.
- **A port with transforms.** A transform can change labels, so the query's labels must not reach the sender through it. The runner must ask for everything there and select after the transforms. Today the query sends no labels when middleware can rename them (`lib/AGENTS.md`), so this rule is known.

## 5. Results

One record of `big-orders` is the net change of one step, as `Change`s of `Row`s. The properties are the columns of `RETURN`. `email` uses `change.is_insert()`, `change.number("total")`, `change.before()`, or `change.to::<Order>()`. No part of the query's crate is needed to read it.

| Today (`ResultDiff`, `components/contracts/src/graph/exchange.rs:194`) | On the contract |
|---|---|
| `ADD` with `data` | insert |
| `UPDATE` with `data`, `before`, `after` | update with `before`. `data` and `after` were the same |
| `DELETE` with `data` | delete with `before` |
| `aggregation`, `before` may be absent | insert, or update with `before`. A reader no longer sees a difference |
| `grouping_keys` | goes. No reaction was looked for that needs it: check in stage 10 |
| `row_signature` | the id of the row |
| sequence, query id, profiling | `record.id()`; the rest is telemetry |

A row of a group whose last order has gone: today it is an update to the empty value (`count` 0), not a delete, because `default_after` does not prove that the group is empty (comment in `core-types/src/query.rs`). What a query computes is out of the plan (1.3), so it stays.

In both kinds of graph the present state is the map `rows`. The key order of the map is not an order of results; there is none today either.

## 6. What the contract lacks or makes awkward

1. **A store of indexes that undoes a step** (0, point 2). Not a new call for an author: the graph's side needs an `IndexHandle` together with its `SessionControl`, and `begin`, `commit` and `rollback` around each step. `runner/plan.rs` has only `state`; it needs an `index` beside it. `Side::index` returns an error today. In memory the commit throws the undo data away and cannot fail, as `StateStore::write` requires.
2. **`LoneComponent` has no index**: `TestSide::index` returns an error, and the object is built in `named`, so no query can be built in a test. Proposed:
   `LoneComponent::with_index::<C>(settings, IndexHandle, Arc<dyn SessionControl>)`, with the session around `step_record`. About 60 lines. The handle comes from the test, so the contracts crate still needs only `drasi-core-types`.
3. **`set_joins` outside a step.** `start` must build the engine, and that calls `set_joins`. Proposed: one sentence at `IndexHandle`: "`set_joins` is a setting of the index, not data. Call it in `start`." The undo in memory leaves it alone.
4. **Labels for the inputs of the definition.** `Ports::inputs()` returns nothing. Proposed: it returns `&mut InPort` for "each of them"; `input(name)` next to it speaks of that one input, and an unknown name is refused with its place.
5. **When a notice comes** is not written. Needed, in the doc of `Step::notify_at`: a time that has passed is allowed and comes as soon as the component can take a record; a notice asked for during the load of starting data comes after the load; the join does not wait its window for a port of notices (decisions, line 58, leaves this open); a notice is kept across a stop and a failure; and a notice that a step withdraws may still come once.
   Without the second, `trueFor` over starting data sends rows before the start is complete.
6. **`?` on an error of the engine makes it retryable** (`contract/error.rs`). A text that divides by zero in a step would be tried five times. Awkward, not wrong; the component maps errors itself, in one function.
7. **The archive.** A query that uses `drasi.getVersionByTimestamp` needs the old versions of items, and other queries should not pay for them. Today it is a setting of the store (`enable_archive`), and the memory store of `core/src/graph/indexes.rs` never has it. Proposed: `Need::Archive`, from the text in `ports`.
8. **A record's columns.** `Schema::row().property(name, type)` wants a type. `Schema::Row(vec![..])` avoids it, so nothing must change. A `column(name)` would read better.

Not lacking, though it looked so: an order rule for one sender (`RecordId::cause`), going through a map (only `present_state` does that, and `StateView::entries` is there), several changes in one record, sequence numbers.

## 7. Open questions

**1. What label does a row of `big-orders` have when another query reads it?** `all-orders` has the input `big-orders` and says `MATCH (o:Order)`. A row has no label.
- (a) The reader says it: the one label in `labels.big-orders`, else the name of the IN port.
- (b) The sender says it, as `result.label` does today. A `Row` then needs a label in the contract.
- (c) A `relabel` transform at the reader's port.

Recommended: (a). No new setting and no change of the contract. Price: a name like `big-orders` needs back-ticks in the text, unless the reader names the label or uses `toPort`.

**2. The same order comes through two inputs.** `all-orders` reads `big-orders` and `rush-orders`, and order 7 is in both.
- (a) Two items, one for each IN port: two rows.
- (b) One item by its id: one row, and a delete on one input deletes it for both.

Recommended: (a), which is also today's answer. Price: who wants one row must group (`RETURN o.id, max(o.total)`); neither parser has `DISTINCT`.

**3. One record brings three changes of order 7** (100, then 150, then 90). What does `email` get?
- (a) The net change: nothing, if 7 was not there before.
- (b) Every change in order: an insert, an update, a delete.

Recommended: (a). A record has one cause, and the present state never had the steps between. Price: a reaction never sees the 150.

**4. An older change of order 7 arrives after a newer one**, from the source itself.
- (a) The later Source Time wins, and the older change does nothing, as today.
- (b) The order of arrival wins.

Recommended: (a) for a record of a source, and (b) for a record of a model, whose own order is right. B2 gives unknown data the time 0 "so that a new record always updates it", which only makes sense with (a). Price: a source with a clock that goes back loses changes, with a warning in the log.

**5. Starting data without a time, and a query with `trueFor(o.total >= 100, 30 minutes)`.** B2 gives the orders Source Time 0, so they have been big since 1970.
- (a) The rows come at once, as soon as the load is complete.
- (b) The 30 minutes begin at the load.

Recommended: (a). It follows from the rule, and it is right for old orders. Price: after a start from such data `email` gets every held order at once, also one that is a minute old.

**6. A transform must know an item as it was** (section 3): `orders` deletes order 7, and the port has an `unwind` of its lines.
- (a) The graph keeps the last contents of each item at a port that has `unwind` or `map`.
- (b) The sender must give `before` with each delete and update; without it the step fails.
- (c) `unwind` goes back into the query, which has the item.

Recommended: (a). It works with every sender and every reader. Price: the items of that port are kept twice, in the query and at the port.

## 8. Steps

Sizes are lines of code without tests. "Lone" is `contract/testing.rs`, "scripted" is `components/scripted`.

| # | What it changes | Lines | The test that proves it | Needs |
|---|---|---|---|---|
| 1 | **Indexes in memory that undo a step** (`core/src/in_memory_index/`), with a `SessionControl` | 250 | after `begin`, writes and `rollback` every read answers as before; the same `SourceChange` twice, the first one rolled back, gives its row; the 103 shared tests stay green | nothing: **can start today** |
| 2 | `LoneComponent::with_index`; the sentence for `set_joins` | 60 | a tiny model that writes one element and fails: the index is empty after it | 1 |
| 3 | The query for one input in a crate module beside the old one: settings, `ports`, `build`, `start`, `step`, rows in the state | 350 | Lone: 100, then 150, then 90 gives insert, update, delete, each with `before`; a wrong text is refused at `query`; **a failed step, then the same record: the row comes** | 2 |
| 4 | `present_state`, the net change, aggregates | 60 | Lone: the present state equals all changes added up; three changes in one record give one | 3 |
| 5 | Delayed work | 60 | Lone `advance`: `trueFor` 30 minutes gives the row at 30 and not at 29; an order that drops below 100 gives none; two due at once give two steps; a failed notice step comes again | 3 |
| 6 | Several inputs, `joins`, labels; `Ports::inputs()` with labels; the label extractor moves | 120 + 217 moved | Lone: a join across two ports; the labels that `ports` declares, for a text with and without labels | 3, question 1 |
| 7 | The cases of `shared-tests` through the component | 150 | the 103 cases in memory, as a second runner of the same use cases | 4 to 6 |
| 8 | The runner: `index` in `ComponentPlan`, the session around a step, a drop too | 100 | scripted source, query, scripted reaction: rows arrive; a step dropped by a switch-off leaves nothing | 1; slice F |
| 9 | The runner: notices, their rules (6, item 5) | in slice F | the same with `trueFor`, and with a stop between | 8 |
| 10 | The three ways to start, a failure and a start after it | 0 to 50 | `email` begins with the rows of `big-orders`; B1, B2, B3 each once | slice E |
| 11 | One way to declare: YAML, `Query::cypher`, a partial definition | 100 | one test for each, with the same parts (plan 5.8) | the definition of `lib` |
| 12 | Delete the old query, `query-common` and what 2.3 names | minus | the crates build | 11, stage 5.0 |
| 13 | A logged graph: state and indexes in one transaction of the store | stage 7 | a crash after each step, then the same rows | stage 7 |

Steps 1 to 7 need no engine. Transforms are not in this list: they are slice F and question 6.

Two points for step 13. The state of the component and its indexes must be in the same store, so `stateStore` of the query names one store for both. And `SessionControl::commit` is async, while `World::finish` in the runner runs under a lock and cannot wait; the line of writes (L1) has to take the commit.

## 9. Tests of today that carry over

"Carry over" means that the behaviour must hold; most tests are written again, since they build old objects.

| Where | Tests | What carries over |
|---|---|---|
| `shared-tests/src/use_cases/`, run by `shared-tests/src/in_memory.rs` | 103 | all: the answers of the query language. Step 7 |
| `core/src/query/tests.rs` and `tests/*.rs` | 62 | all stay where they are; they test the engine |
| `core/src/evaluation/functions/future/tests.rs` | 7 | stay |
| `core/src/in_memory_index/` | 36 | stay; step 1 adds to them |
| `query/tests.rs` | 8 | 4: each setting changes the answer of `loses`, each refusal is at its setting, the settings are up to date, the middleware kinds (to the transforms). The others test the old runtime |
| `query/update/tests.rs` | 6 | 2, as `loses` |
| `components/contracts/.../query_codec/tests/`, `result_node/tests.rs` | 30, 9 | about 5: a row keeps its types, `before` is there, the text of a row's id |
| `lib/src/queries/label_extractor.rs` | 5 | all, moved |
| `lib/tests/queries/` | 98 in 19 files | see below |
| `middleware/src/*/tests.rs` | 164 | all, for the transforms, not for the query |
| `lib-integration-tests/tests/`: `future_notification_dedup.rs`, `query_output_atomicity.rs`, `source_query_reaction_e2e.rs` | 2, 1, 3 | the statements: one notice gives one row; rows and state are together; source to reaction |

Of `lib/tests/queries/`, by file name and count, not read one by one:
- **The behaviour must hold** (about 22): `aggregate_snapshot_e2e.rs` 5, `mutation_integrity.rs` 4, `query_faults.rs` 8, `query_input_ports.rs` 4, `query_definition_wakeup.rs` 1.
- **Stage 7** (6): `query_recovery.rs` 4, `query_storage.rs` 2.
- **They test the old form, codec, factory, clock or output** (about 47): `queries.rs` 21, `query_test_control.rs` 14, `query_codec.rs` 5, `plugin_set.rs` 5, `query_factory_registration.rs` 2. `queries.rs` needs a look: some of it may be behaviour.
- **To sort** (23): the other seven files.

`test-query.md`, sections 3 and 4, sorts the tests inside `lib/src`.

## 10. What was not read, and what is not settled

- Not read: `core/src/graph/` in full, the RocksDB and Garnet indexes beyond `set_joins` and the session, `components/contracts-macros/`, the bodies of the tests in section 9, `components/continuous-models/scheduler` and `view`.
- Whether a whole node in `RETURN o` comes back from the state unchanged was not tried.
- What the undo in memory costs was not measured (1.8). The numbers of lines in section 8 are estimates.
