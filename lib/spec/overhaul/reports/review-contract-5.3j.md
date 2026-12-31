# Second review of the component contract, the kit, the query and the page (step 5.3j)

Read from the frozen copy `.overhaul/review/contract-5.3j/`. Nothing was built and no test was run.
"Sure" means: it follows from the text of the code or the page. "Suspicion" is said where it is one.

Places: `page` = `lib/spec/overhaul/call-sites.md`, `c/` = `components/contracts/src/contract/`,
`t/` = `components/contracts/tests/contract/`, `q/` = `components/continuous-models/query/src/continuous_query/`,
`m/` = `components/contracts-macros/src/`, `r/` = `graph-runner/src/`, `choices` = `lib/spec/overhaul/choices.md`.
`parts.rs` and `element_value.rs` are the live `core/src/evaluation/` and `core-types/src/models/`.

| # | Severity | Place | One line |
|---|---|---|---|
| 1 | wrong data | page:450-470 | The example source replays its whole log after each loss of its state |
| 2 | wrong data | page:1502, `c/data.rs:344,377` | A value from `get` or `properties()` goes outside in the internal form |
| 3 | wrong data | `q/text.rs:78-96` | A group made in a `WITH` loses its row when its sum comes back to 0 |
| 4 | wrong data | `q/tests/one_input.rs:281-304` | The old row stays when an expression fails; still open, and written nowhere else |
| 5 | wrong data | page:1144-1154 | The one complete graph loads `history` and throws it all away |
| 6 | breaks a promise | `c/state.rs:26-28`, page:201 | Any binary format written by a reaction gets the stored form |
| 7 | breaks a promise | `r/world/load.rs:194-209`, page:622 | `labels` does nothing when a component starts from its inputs |
| 8 | breaks a promise | page:1094, `c/ports.rs:273-292` | "Every fault, with its place": one fault at a time, and some places are wrong |
| 9 | breaks a promise | choices 26, page:652-660 | A setting that changes the ports loses the data, whatever its mark says |
| 10 | breaks a promise | `c/testing.rs:972-984` | `advance` can loop for ever |
| 11 | breaks a promise | `c/testing.rs:273,997` | The kit takes log positions of starting data that the graph refuses |
| 12 | hard to use | page:924-930, 1019 | `apply(definition)` removes what is absent, and the page never says it |
| 13 | hard to use | page:1209-1217 | One way to start for a whole component: not `history` for one input and the present state for another |
| 14 | hard to use | page:1161-1166, 402, 1544 | The settings of a query are shown nowhere; a wrong label matches nothing and says nothing |
| 15 | hard to use | page:984-992, 1226-1230 | The buffer of a slow reader is a setting of another component, and the error does not say so |
| 16 | hard to use | page:700-702, 1205 | Nothing says how a user gives an index store or an archive |
| 17 | hard to use | page:1030-1033 | `stop`/`shutdown`, and four ways to "start again", are not told apart |
| 18 | hard to use | page:658, 1594 | A `live` setting needs a lock in the object, and no example shows it |
| 19 | hard to use | page:384, 1542 | Who fails when `present_state` fails, and what time 0 does to delayed work, is not said |
| 20 | hard to use | `c/ports.rs:273-279` | A query input with the name `out` is refused with a false reason |
| 21 | inconsistent | page:1233, `c/ports.rs:40-53`, scripted `settings.rs` | A schema has three written forms |
| 22 | inconsistent | page:1166, 1544 | "Join" is two things |
| 23 | inconsistent | page:965, 1211-1217, 1554 | Four words for how a component starts |
| 24 | inconsistent | page:1514-1524 | `Present::from` and `ChangeStream::new` are one thing with two names |
| 25 | inconsistent | `c/ports.rs:135-342` | Calls for the graph stand beside the author's: `needed()` and `needs()` |
| 26 | weak test | `c/settings.rs:42-86` | Five `compile_fail` tests name no error code |
| 27 | weak test | `c/testing.rs:896-898` | The kit takes any input name for a component with `ports.inputs()` |
| 28 | leftover | page:722-826, 1660 | `drasi-test-graph` does not exist, and the page speaks as if it did |
| 29 | leftover | choices:126 | "a reaction ... compares the id": the page says that the outside system checks it |
| 30 | small | `c/support.rs:166`, page:650 | A type with a `default` also needs `Serialize` |
| 31 | small | `c/object.rs:248-257` | `loses` sees the real secret, `ports` a stand-in; neither is explained for `loses` |
| 32 | small | `q/rows.rs:29-32` | "No text can name it" is not true: a name in backticks may hold NUL |
| 33 | small | page:332-375 | The total of a customer without orders stays for ever, with rests of float sums |
| 34 | small | `c/testing.rs:685-691` | A `rebuild` that fails leaves the new ports with the old object |
| 35 | small | page:1455, `c/state.rs:118,197` | The page shows `async fn put`; the code writes at once and returns a finished future |
| 36 | small | `m/settings.rs:206-212` | A type of the author with the name `Secret` counts as the secret |

Count: 5 wrong data, 6 break a promise, 9 hard to use, 5 inconsistent, 2 weak tests, 2 leftovers, 7 small.

## Wrong data

### 1. The example source replays its whole log (sure)

```rust
self.first = db.keep_place(&self.place).await?;                       // page:454, in `start`
let from: u64 = out.state().get("log").await?.unwrap_or(self.first);  // page:460, in `run`
```

`first` is the end of the log at the very first start. It never moves (page:453, "each later one finds it where
it was"). `log` is in the state of the graph. When that state is gone, `run` begins at `first` and pushes every
change since the first day. The state is gone:

- after each restart of the process in a memory graph, the default;
- after `.begin_again("orders")` or a new value of `url`, which has no mark.

A reader that starts from its inputs is safe: it skips up to `table.at`. A reader with `bootstrap: none` has no
table to skip by. The page promises it "only what comes from now on" (page:1213). An `email` that is ready before the
log is read again mails all old orders again.

Two more gaps of the same example:

- Nothing tells the database which part of its log is not needed any more. The database keeps the log from the
  first day. For PostgreSQL that is a replication slot that never moves: the disk fills.
- A source whose log is gone (the database dropped it) has no way to say "begin me again". It can only fail.

This was finding 17 of the first review. The repair closed the first start and opened the later ones.

### 2. A value from `get` or `properties()` goes outside in the internal form (sure)

The page tells an author that outside of the graph a change is plain JSON (page:201). That is true for `Change` and
`Item`. The getter `get(&self, name) -> Option<&Value>` (page:1502) gives `ElementValue`, which has the derived
`Serialize` of an enum (`element_value.rs:35-36`). `properties()` gives `ElementPropertyMap`, derived too (`:430-433`).

```rust
let body = json!({ "id": order.id(), "total": order.get("total"), "all": order.item().map(|o| o.properties()) });
// {"id":"7","total":{"Integer":250},"all":{"values":{"total":{"Integer":250}}}}
```

This is the natural way to build a request body in a reaction. It compiles, and the outside gets a wrong form. The
query's own test avoids it with `Json::Object(row.properties().into())` (`q/tests/settings.rs:166`), and that way
gives a date in the internal envelope (`element_value.rs:303-316`). Finding 3 of the first review is closed for a whole
change only. `t/outside_values.rs` tests changes and never one value.

### 3. A group made in a `WITH` loses its row (from the text of the engine, not run)

The hidden count of the members is added only when the last part of the text is a grouping:

```rust
let last = query.parts.last_mut().map(|part| &mut part.return_clause);   // q/text.rs:81
if let Some(ProjectionClause::GroupBy { grouping, aggregates }) = last
```

With this text the last part is a plain `RETURN`, so nothing is counted:

```
MATCH (o:Order) WITH o.customer AS customer, sum(o.total) AS total RETURN customer, total
```

Then the engine judges by itself. It stores the hash of the empty group, and when a delete brings the group back to
that hash it answers `Removing` (`parts.rs`, the `Aggregation` arm: `should_apply` is `sig != after_hash`, and
`(true, false) => Removing`). So:

- `ann` has orders of 5, 0 and 0. The order of 5 is deleted. Two orders are left and the total is 0. The row of `ann` goes.
- `ann` has orders of 0.1 and 0.2, and both are deleted. A float rest stays, the hash differs, and the row stays for ever.

`b2_a_group_goes_with_its_last_item` (`q/tests/present_state.rs:186`) tests exactly this case, with `RETURN` only. The
tests with `WITH` use `count` (`present_state.rs:32`), for which 0 is right. Choice 25 promises the behaviour for every
group ("what a reader holds always equals..."). Either count in each part that groups, or say it.

Read, with no fault found: two aggregates, no group key, the bound of 1,000 entries, the null for a value that waits, the
need for the archive. `DISTINCT` is not in either grammar.
Small: a constant beside an aggregate (`RETURN count(o) AS n, 1 AS one`) counts as a group key, so that one row goes at 0.

### 4. The old row stays when its expression fails (open)

`100 / o.total` with a total of 0: the row of order 7 stays with its old share, also after order 7 is deleted. The
only record of it is the text of an ignored test (`q/tests/one_input.rs:281-283`). It is not in `choices`, not on the
page and not in section 9 for the owner. A user who divides will meet it.

### 5. The one complete graph of the page throws its first data away (sure)

```yaml
  big-orders:
    kind: example.continuous-model/at-least      # page:1151
    bootstrap: { provider: history }             # page:1154
```

`at-least` keeps no state (page:128-146). What it pushes for starting data "goes nowhere" (page:150). So the graph reads
the whole file `history.csv` and drops every row. Nobody gets one. The page explains this for `all-orders`
(page:1161) and not here. A reader copies this example first. Nothing warns the user: page:152 has a preview text for a
reader behind such a component, and none for a provider that feeds one. Use the query for `big-orders` in the example,
and let the plan warn when a component with a provider has no `present_state` and is no reaction.

## Breaks a promise

### 6. Binary formats get the stored form (sure)

```rust
pub(super) fn is_stored(human_readable: bool) -> bool { !human_readable || STORED.get() }   // c/state.rs:26
```

A reaction that writes `rmp_serde::to_vec(&change)`, CBOR or bincode gets `values` with typed values, and a time as a
number. Choice 28 says that the two forms "never mix", and that outside is plain. The page says "Outside of the graph
a change is plain JSON" (page:201), and the code reads a binary format as "inside". `STORED` alone already says what is
inside: let that decide.

### 7. `labels` of an IN port does nothing for a start from the inputs (sure)

The graph gives the labels to a bootstrap provider (`StartRequest`, `r/world/load.rs:184-191`). For a sender it passes
the port and the state, and no labels (`:196-209`), and `present_state(&self, port, state)` has no place for them. Nothing
filters the answer (`r/work/load.rs:111-154`). The page and the code say that labels select starting data
(page:622, 691-698; `c/ports.rs:120-122`), and the query has a setting for it. With the default way to start, a query
with `labels: { orders: [Order] }` gets every label.

### 8. Faults do not come all together, and some places are wrong (sure)

`Refused` promises "every fault, with its place" (page:1094).

- The reader of the settings stops at the first fault (`m/settings.rs`, `reader.given(..)?` for each field). Two wrong
  settings take two rounds.
- The place stops at the name of the setting. `joins: [.., { id: J, key: [] }]` gives `` `joins` does not fit ``, without
  which join or key.
- A name under `config.labels.right` that is no input gives the place `ports.right` (`c/ports.rs:288-292`,
  `q/tests/several_inputs.rs:65-67`). There is another YAML key `ports.right`, and the user did not write it.
- `inputs` is a list in YAML, and the place is `inputs.<name>`.
- No line of the file is promised anywhere, and nothing says how a place becomes a line.

### 9. A setting that changes the ports loses the data (sure)

Choice 26 says that it is a remove and an add: the component begins again, and so do its readers. Page 1.10 does not
say it. An author marks `tables` of `Report` (page:682) with `keeps_data` and believes the table on page:654. The kit
confirms the wrong belief: `change_settings` and `rebuild` set new ports and keep the state (`c/testing.rs:640-700`), and
the test `g6_new_settings_do_what_their_marks_say` pins it (`t/changes_of_settings.rs`: `every` 1 to 2 adds a port, and
`steps` goes on to 3).

### 10. `advance` can loop for ever (sure)

It repeats until no notice is due (`c/testing.rs:974-977`). The time of the kit stands still meanwhile. A component that
answers each notice with `notify_at(port, key, step.graph_time())` never ends it. In a graph time passes and other
records come between. A test then hangs without a word. A limit and an error are enough.

### 11. The kit forgets the position of starting data (sure)

In the graph the first push **or the first starting data** decides if a port has positions
(`r/world/load.rs:338-348`), and starting data that stands before the end of the log makes the reader lose its place
(`:350-360`). In the kit `present_state` compares with the pushes and records nothing (`c/testing.rs:997-1024`): starting data
with `as_of` and later pushes without pass, and the graph refuses these pushes. page:496 says "The first push decides",
which is the kit and not the graph.

## Hard to use: the definition and the host

### What a user would write

```yaml
version: 1
stateStores:
  disk: { kind: drasi.state-store/rocksdb, config: { path: /data/orders } }
secretStores:
  files: { kind: drasi.secret-store/file, config: { path: /etc/orders/secrets.json } }
bootstrapProviders:
  history: { kind: example.bootstrap-provider/order-file, config: { path: /data/history.csv } }

sources:
  orders:
    kind: drasi.source/postgres
    config: { host: db, user: drasi, password: "${secret:ORDERS_PASSWORD}" }
    ports:
      orders: { buffer: 5000 }        # (15) for `audit`; and the name of the OUT port: from where?
  customers: { kind: example.source/customers }

continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    stateStore: disk                  # (16) the state; the indexes too?
    inputs: [orders, customers]
    bootstrap: { provider: history }  # (13) or `inputs`; not both
    config:
      query: >
        MATCH (o:Order)-[:PLACED_BY]->(c:Customer) WHERE o.total >= 100
        RETURN o.id AS id, o.total AS total, c.name AS name
      joins:                          # (14) these keys are only in the code
        - id: PLACED_BY
          keys: [{ label: Order, property: customer }, { label: Customer, property: id }]
      result: { label: BigOrder }     # (14) the default `Result` is only in the code
  rush-orders:
    kind: drasi.continuous-model/query
    stateStore: disk
    inputs: [big-orders]
    config: { query: "MATCH (b:BigOrder) WHERE b.total >= 500 RETURN b.id AS id" }

reactions:
  email:
    kind: example.reaction/webhook
    config: { url: "https://mail.example/send", token: "${secret:MAIL_TOKEN}" }
    inputs: [big-orders]
    bootstrap: none
  audit:
    kind: example.reaction/order-log
    config: { path: /data/audit.log }
    inputs: [orders]                  # (15) its larger buffer can not be said here
```

```rust
let core = DrasiLib::builder()
    .with_plugins(&plugins)                                   // what `plugins` is and how to load it: not said
    .with_component::<Audit>()
    .with_definition_file("orders.yaml").build().await?;
core.start().await?;
core.apply(Request::merge(only_audit)).await?;                // (12) apply(only_audit) removes all the others
core.update_component("email", |entry| entry.setting("url", "https://mail2.example/send")).await?;
for cause in core.needs_fixing().await? {                     // the whole list; there is no question for one name
    if cause.component == "big-orders" { println!("{}. {}", cause.problem, cause.fix); }
}
core.shutdown().await?;                                       // (17) or stop()? both?
```

What this needs from outside the page: `${secret:..}` with two secret stores, and `parameters`, are only in the reference
(page:1305 names it, and not for secrets). No component is named outside an input. No old word is used outside table 4.6.
"By default" values are stated on the page for `graph`, `bootstrap`, `buffer` and `joinWindowMs`, and not for `language`,
`joins`, `labels` and `result.label`.

### 12. `apply(definition)` and `apply(Request::merge(definition))`

Both stand in 3.1 (page:924 and 930) and the difference is not said. The reference has it for the old method: without
merge, what the definition omits "is removed with everything it holds". On the new page "a removal is never refused" and
it "erases" (page:1019). So a user who adds `audit` with a small file and the shorter call erases the graph. Also silent:
what a merge does with a list (`inputs`: added to, or replaced?), with a map (`ports`), and how to take one key away.
Make the caller say which one it is, by name, in both cases.

### 13. One way to start for the whole component

`bootstrap` is `inputs`, `none` or one provider (page:1209-1217). `big-orders` reads `orders` and `customers`. It can not take
old orders from `history` and the present customers from `customers`. `history` is asked once for each IN port
(page:310), so the order file must also know customers, or `customers` starts empty and the query has no result until a customer changes. The
rules B1 to B3 speak of a component, so this follows them; the page must say the price, because this is the usual case of a query over two inputs.

### 14. The settings of a query

`joins` and its keys are never shown; page:1544 mentions them for engineers. `language` and `labels` are in table 4.6 or nowhere.
`result.label` stands in a paragraph for authors (page:402), without its default `Result` (`q/settings.rs:74-80`). The code form
`Query` has `.input`, `.state_store` and `.transforms` (page:910-912, 1656), and nothing for a join, a label or a provider.

A query that reads another one with the wrong label is silent for ever:

```yaml
rush-orders:
  inputs: [big-orders]                      # its rows have the label Result
  config: { query: "MATCH (b:BigOrder) RETURN b.id AS id" }
```

`q/tests/query_of_a_query.rs:120` pins it (`("Result", 0)`). The schema of the sender's port is known when the definition is
checked, and so are the labels of the text. This can be refused, or said in the preview, before anything runs.

### 15. The buffer is far from where a user looks

`audit` is slow. The message is "too slow to keep up with its input `orders`. Start it" (page:990). The way out is
`sources.orders.ports.orders.buffer`: a setting of another component, under the name of an OUT port that the user must
know (`out` for the query, `orders` for the counter). That one buffer serves all readers follows C2. But:

- the message should name the key, and should not advise only "Start it", which loses the data and fails again;
- nothing at 4.5 or at `audit` says that a reader can not have its own buffer;
- a component with one OUT port has no short form, though `inputs: [orders]` has one.

The flow settings are in four places: `bootstrap` and `joinWindowMs` on the component, `buffer` under `ports`, the defaults
under `defaults`, and the switch in no definition at all (question 3 of the page). 4.3 and 4.4 are the only list.

### 16. Index store, archive, state store

The query `needs(IndexStore)`, and a component without what it needs waits (page:700). No key and no sentence says what gives
an index store: is it `stateStore`? What happens in the default graph, in memory and without any store: does each query
wait, or is there an index in memory? Which store kinds have an archive? `Need::StateStore` asks for "a store on disk"
(page:685); in a logged graph `stateStore` on a component is refused (page:1205), and it is not said that the need is then met.
The words are in three places: `graph.stateStore`, `defaults.stateStore`, `stateStore`.

### 17. Host calls that are not told apart

- `stop` and `shutdown`: page:1056 says "The life of an instance". Which one drains, which one can be started again, and
  what a program calls at its end: only in the rules page. There is no example.
- `start_component`, `retry_component`, `.replace(name)`, `.begin_again(name)`: four words. When is `retry_component` right?
  `start_component` of a reader that lost its place throws its data away (page:991). For one that failed for another
  reason it keeps the data. One call with two effects, and the page says it in a comment.
- The return types of most of the 47 methods are not given, nor the fields of `ComponentInfo`. "Why is `big-orders` not
  running" can be answered only by a search through `needs_fixing()`.
- Component types of the program can be given only before `build`; while it runs there is only `add_plugins`.

## Hard to use: the author

### 18. `live` and an index store

`settings_changed(&self, new)` can not change a field, so a `live` setting needs a lock or an atomic, and a `Settings` type
beside `Self`. The page has no example, and its choice 3 speaks against locks. `t/changes_of_settings.rs` shows the
real form: `Mutex<Option<u64>>`. The hook gets no state and no step, so a live `withinMs` can not move the notices that
are asked for already; the page should say that such a setting can not be live.
For an index store: the page shows `Build::index` and no component that uses one. The traits of the engine are not in the
prelude. With `accepts(Need::IndexStore)` the only way to learn that there is none is an error of `build.index()`.

### 19. What a start does that an author can not see

- When `present_state` or `provide` returns an error, the **reader** fails, and not the component that returned it
  (`Failure::StartingData`). It is only in the documentation of the runner. An author looks in the wrong place.
- Starting data without a time gets 0 (page:77). A query with `trueFor` or a notice made from `change.time()` is then due
  at once for each old order. The table example of 1.6 gives no `.at`.

### 20. An input with the name `out` (sure)

A component with `ports.inputs()` and an OUT port `out`, such as each query, refuses a sender called `out` with
"inputs.out: the component has no IN port `out`" (`c/ports.rs:273-279`). For a query every other name is an IN port. The true
reason is that the name is taken by its OUT port, and the way out is `toPort`. Findings 21 and 39 of the first review.

## Syntax and API that do not agree

- **21. Schema.** YAML: `nodes: [{ label, properties: [{ name, dataType: float }] }]`; the form for relations and rows is not
  shown (page:1233-1236). Scripted settings: `schemas: { out: [{ row: { label, properties: { total: integer } } }] }`. Code:
  `Schema::row(..).property(..)`. One serde form of `Schema` could serve all three.
- **22. Join.** `config.joins` are relations by equal properties. `joinWindowMs` is the wait for a sender that lags. A user
  with a query over two inputs meets both on one component and will think that the window belongs to the join.
- **23. Start.** `bootstrap: none | inputs | { provider }` in YAML; `.no_bootstrap()` and `.bootstrap_provider(..)` in code; "present state"
  and "starting data" in the text. One call `.bootstrap(Bootstrap::None)` with the three values of YAML would be one word.
- **24.** `Present::from(stream)` and `ChangeStream::new(stream)`; `of` and `empty` are the same on both.
- **25.** Still on the author's types though only the graph calls them: `Ports::{needed, accepted, in_ports, in_ports_for,
  out_ports, notice_ports, has_inputs_of_definition}`, `OutPortSpec::{check, gives_state, name, schemas}`, `InPort::{name,
  wanted_labels}`. page:1586 says "What only the graph calls is in one module ... and not on the types of the author".

`entries` promises no order, and the kit sorts, so a test can pin an order by accident.

## Weak tests, leftovers, small

- **26.** `c/settings.rs:42,53,64,75,86` say only `compile_fail`. A missing import passes too. `c/graph_side.rs:10` has `E0599`.
- **27.** For `ports.inputs()` the kit takes each name that is no OUT port (`c/testing.rs:896-898`), so a wrong name in a test
  still passes. `in_ports_for` is never called by the kit: the test of a query with `labels.middle` passes `build` and
  runs, and the graph refuses it (`q/tests/several_inputs.rs:65` must call `in_ports_for` by hand).
- **28.** Section 2 begins "An author names one crate, `drasi-test-graph`. It runs the real graph." No such crate is in the
  workspace. page:3 says only that section 3 is not built. Choice 36 has the kit in `drasi-scripted-components`, and the
  code has `LoneComponent` in `drasi_contracts::contract::testing`.
- **29.** choices:126 against page:257.
- **31.** `loses` gets the settings as they are (`c/object.rs:248-257`). A secret that changes behind the same reference is not seen
  as a change. I do not know if the graph gives resolved text there (suspicion).
- **34.** `set_ports` stands before `build(..)?`. After a refused `rebuild` the old object runs with new ports.
- `anyhow::Error` does not go through `?` (it is no `std::error::Error`). The page does not say it; many authors use it.
- page:1594 says that `settings_changed` can run beside a step. The runner calls it between steps (`r/work.rs:213-224`).

## The findings of the first review

| Finding | State |
|---|---|
| 1, 2, 5, 7-9, 11-16, 18-20, 23-26, 30-38, 40-42 | closed |
| 3 | half closed: a whole change is right, one value is not (2), and binary formats are not (6) |
| 4 | not closed (4) |
| 6 | half closed: pushes are checked, starting data is not (11) |
| 10 | half closed: only for ports that the component names itself (27) |
| 17 | half closed, and worse in one case: the replay (1) |
| 21 | half closed: `due` is free, `out` is not (20) |
| 22 | half closed: `start`, `stop` and `change_settings` are there; `pause`, `resume` and `dispose` only through `object_mut().any_mut()` (page:857); a missing need is refused only for the archive (`c/testing.rs:564`) |
| 27 | half closed: `as_of` is clear now; `from` and `new` are not (24) |
| 28 | half closed: `Record` is clean, `Ports` is not (25) |
| 29 | half closed: the tests exist and prove little (26) |
| 39 | half closed: declared names are refused; the clash with a name of the definition has a false reason (20) |

## Where the kit is not the graph

| Kit (`c/testing.rs`) | Graph |
|---|---|
| 923: one record with all starting data | records of at most 100 changes, and a new one at each change of time (`r/work/load.rs:120-147`) |
| 374: `Step::push` is refused while the switch is off | the check of a step does not look at the switch (`r/side.rs:139-146`); `q/tests/one_input.rs:113-122` rests on the kit |
| 997: starting data does not decide about positions, and may stand before the log end | it decides, and the reader loses its place (`r/world/load.rs:338-360`) |
| 997: answers with the switch off, and before a start | waits until the sender works and is on (F1) |
| 944-951: ids `sender/out/1/n`, no cause, the same epoch after `begin_again` | from the reader, the IN port, the load and a count for starting data; a new epoch |
| 640-700: new ports keep the data | remove and add: begins again (choice 26) |
| `Outputs` push before a start and after `run` ended (`t/kit.rs:443-447`) | `NotRunning` (`r/world.rs:1181-1189`) |
| after a failed step the same object goes on | Failed, and started again |
| 335-347: every due notice is taken at once, withdrawn ones too | at most one on its way for each port (`r/world/notices.rs:143-177`) |
| 405-412: `resize` takes 0, and works with the switch off | 0 is refused, and so is the switch off (`r/world.rs:1257-1276`) |
| 362-368: gives up its turn at each push | only when a reader would lose its place |
| 564: only a missing archive is refused | a missing index store too (`r/plan.rs:102-110`) |
| `SwitchedOff` out of `run` is an error | `run` is called again |
| 937-958: no schema on a record unless the test gives it | always the schema of the sender's port |
| 972: `advance` can run for ever | time passes |

## Choices that look wrong to me

- **Choice 26, a change of ports is a remove and an add.** Its price reaches authors (9), and nobody asks the component. A
  component that only gets one more OUT port loses all data, and so do its readers. If it stays, `loses` must be
  overruled openly: the preview says `Data`, and the kit does the same.
- **Page choice 13 (no `present_state`, silent empty start)** is question 6 of the page. Finding 5 shows that the page itself
  fell into it.
- **Page choice 28 (a removal is never refused)** is safe only when a removal is written on purpose. With `apply(definition)`
  it is not (12).

## What I did not read

- The runner, except `side.rs`, `plan.rs`, the documentation in `lib.rs`, and the parts of `world.rs`, `world/load.rs`,
  `world/notices.rs`, `work.rs` and `work/load.rs` that the kit is compared with.
- In `components/scripted/` only `settings.rs`.
- Of the tests of the contract: not `index.rs`, `schema.rs`, `stored_values.rs`, `source.rs`, `delayed_work.rs`, `webhook.rs`.
  Of the query: not `tests/the_past.rs`, and not the shared use cases.
- The contracts crate outside `contract/`, and most of the query engine: only the grouping in `parts.rs`.
- The two rules pages only in part. So I may have called something a finding that a rule settles, above all in 13 and 17.
- `docs/reference/graph-definition.md` only for secrets, parameters and the two modes of applying.
