# Review of the contract, the scripted components and the query component (frozen copy 5.1e)

Paths. `c/` is `components/contracts/src/contract/`. `t/` is `components/contracts/tests/contract/`. `q/` is `components/continuous-models/query/src/`. `page` is `lib/spec/overhaul/call-sites.md`. `graph` is the live `drasi-core/graph-runner/src/`, which I read only to compare it with the kit. It changed while I read it, so its line numbers are of 06:15 on 2026-12-30. "The kit" is `LoneComponent` with `TestSide`.

All of this is from reading. No build and no test was run. A finding is sure from the text unless it says **suspicion**.

| # | Severity | Place | One line |
|---|---|---|---|
| 1 | wrong data | page 297-311, `t/model_with_state.rs:62-89` | The example of a total counts an update twice and never takes a delete off |
| 2 | wrong data | `c/record.rs:198-200`, `c/testing.rs:596` | A change without a time gets the time of its neighbour, not the Graph Time |
| 3 | wrong data | `c/data.rs:515-517`, page 1.3 | A date goes to the outside system in the internal envelope |
| 4 | wrong data | `q/continuous_query/tests/one_input.rs:281-302` | The old row stays when its expression fails, also after the order is deleted (known, test ignored) |
| 5 | breaks a promise | `c/testing.rs:555-571`, `t/index.rs:342-353` | The kit sends what a load pushes; the graph sends nothing, and the page does not say so |
| 6 | breaks a promise | `c/testing.rs:236-240`, `t/outside_state.rs:142-170` | The kit takes positions that the graph refuses, and a test shows a refused source as good |
| 7 | breaks a promise | `c/data.rs:425-431` | `Change::to` fails for an item with a date |
| 8 | breaks a promise | `c/component.rs:155-158`, page 334 | "Compare `record.id()`" can not work with the state that the graph keeps |
| 9 | breaks a promise | `c/testing.rs:639-660`, `c/fit.rs:13-16` | Present state and provider data are not checked against the schema |
| 10 | breaks a promise | `c/testing.rs:541-543` | A wrong IN port name in a test passes |
| 11 | breaks a promise | page 623, `t/settings.rs:12-24` | A `secret` is a plain `String`, and `derive(Debug)` prints it |
| 12 | breaks a promise | `c/testing.rs:623-625` | A notice has the time now in the kit, and the due time in the graph |
| 13 | breaks a promise | `c/testing.rs:436-466` | New settings keep the ports of the old settings |
| 14 | breaks a promise | `c/testing.rs:529-534` | `run_until` says Ok when `run` ended before the records came |
| 15 | hard to use | `c/data.rs:259-288` | The old value of a deleted order can be read only by matching on `Value` |
| 16 | hard to use | `c/state.rs:92-134` | A step can not go through a map of its own state |
| 17 | hard to use | page 1.6 | Nothing says where a source begins in the log at its first start |
| 18 | hard to use | `c/ports.rs:121,151,159` | Port calls do not chain |
| 19 | hard to use | `c/error.rs:84-95` | Every `?` makes an error that is tried again, also for data that is wrong for ever |
| 20 | hard to use | `c/error.rs:133-137`, `c/fit.rs:98-100` | Errors leave out the port and the two types |
| 21 | hard to use | `q/continuous_query.rs:33,58` | A query can have no input with the name `due` |
| 22 | hard to use | `c/testing.rs:491-493` | The kit has no `start`, no `stop` and no change of settings |
| 23 | hard to use | `c/state.rs:66,114`, `c/flow.rs:99` | `put` takes a reference and `with_state` a value |
| 24 | hard to use | `c/data.rs:22-109` | Dates, times of the graph and maps can not be set on an item |
| 25 | hard to use | `c/component.rs:97-99` | A `live` setting without `settings_changed` fails only when a user changes it |
| 26 | hard to use | `c/testing.rs:281-284` | A source that pushes without another await hangs `run_until` |
| 27 | hard to use | `c/stream.rs`, `c/flow.rs:93` | `Present::from`, `of`, `as_of` and `Push::as_of` are easy to mix up |
| 28 | hard to use | `c/record.rs:123-161` | Engine calls stand beside author calls: `late()` beside `is_late()` |
| 29 | weak test | `t/` | No test compiles code that a macro must refuse |
| 30 | weak test | `t/reaction.rs:97-114` | The test of a repeated record tests glue made in the test |
| 31 | weak test | `t/settings.rs:93-106` | One setting changes at a time, so "the greater loss" is not tested |
| 32 | weak test | `q/.../tests/one_input.rs:50-71` | A test pins finding 2 as if it were right |
| 33 | leftover | `c/flow.rs:60-63`, `c/graph_side.rs:35-36` | `Outputs::position` has no user |
| 34 | leftover | `c/ports.rs:87-88` | `Need::SecretStore` leads to nothing |
| 35 | leftover | `c/object.rs:298-320` | `ComponentType::loses` is a test helper in the production type |
| 36 | leftover | `components/contracts/src/contract.rs:7-9`, page 3 | "Nothing uses this module yet" and "Nothing else here is built" are old |
| 37 | small | `c/flow.rs:77-84`, `176-182` | A second push after an empty one: refused in `Push`, accepted in `Step` |
| 38 | small | `c/data.rs:582-617,684` | Wrong names in written JSON are ignored without a word |
| 39 | small | `c/ports.rs:353-372` | One name for an IN port and an OUT port is accepted |
| 40 | small | `c/data.rs:75-79` | JSON from outside goes through the internal reader |
| 41 | small | `c/time.rs:37-44` | The document says RFC 3339; serde reads and writes a number |
| 42 | small | `c/testing.rs:318-330` | An OUT port that does not exist has a size of 1000 and can be resized |

Count: wrong data 4, breaks a promise 10, hard to use 14, weak test 4, leftover 4, small 6.

## Wrong data

**1. The example of a total is wrong for updates and deletes.** The page and the test have the same step:

```rust
let (Some(customer), Some(total)) = (order.text("customer"), order.number("total")) else { continue; };
let sum = totals.get::<f64>(customer).await?.unwrap_or(0.0) + total;
```

Order 7 of ann goes from 100 to 150: ann has 250. Order 7 is deleted: a delete has no `customer`, so it is skipped, and ann keeps it. The test deletes order 4 and expects the total to stay at 16 (`t/model_with_state.rs:76,82`). This is the page that an author copies for exactly this task. A right version keeps the last customer and total of each order in a second map. It is about ten lines longer, and it meets findings 15 and 16.

**2. The time of a change that names none.** Page 77 and `c/time.rs:75-77` say: a live change without a time gets the Graph Time of the push. The code gives the first time that any change of the record names:

```rust
let time = changes.iter().find_map(Change::time).unwrap_or(unknown);   // c/testing.rs:596
let time = change.time().unwrap_or(record.source_time());              // q/continuous_query.rs:102
```

A push of order 1 at 5000 and order 2 without a time gives order 2 the time 5000. `c/record.rs:198` states this rule, so two documents of one crate disagree. The graph does the same for live records. For starting data the graph cuts records at each change of time (`graph` `work/load.rs:69`), so there the promise holds, but `starting_record` in the kit mixes them. Delayed work (`trueFor`) counts from this time.

**3. The internal form of a date goes outside.** The JSON of a change is made with `self.properties.into()` (`c/data.rs:516`). For a date that gives:

```json
{"__drasi_v1_envelope__":"drasi.element_value.datetime","__drasi_v1_type__":"drasi.ZonedDateTime","value":"..."}
```

The type that makes it says "for internal round-trips, not an external API shape" (live `core-types/src/models/element_value.rs:275`). Both reactions of page 1.3 write changes this way, one to a file and one to a web address. The receiver gets an object where it expects a text. Page 1409 only says "marked with its type". No test writes a date as JSON to the outside.

**4. A stale row in the query.** Known and written as an ignored test, not in `choices.md`. `100 / o.total` for a total of 0: the engine leaves the change out without an error. The row of order 7 keeps its old share. After order 7 is deleted, the row is still there, and `present_state` gives it to each new reader. I count it because nothing visible to a user or to the owner says it.

## Breaks a promise

**5. A load sends nothing, and only `choices.md` says so.** Choice 23: "A load sends nothing, as the model says". The graph drops the records of a step for starting data (live `world/load.rs:381`: "A load sends nothing"). In the kit such a step is like every other:

```rust
self.side.apply(writes, came);                                         // c/testing.rs:569
assert_eq!(query.side().sent("out"), [order("1", 250), order("2", 20)]); // t/index.rs:353; order 2 is starting data
```

The same lines are in the last example of page section 2. An author sees his starting data go out in the test. In the graph a reader never gets it when the model has no `present_state`. Page 140 says that a reader "starts empty". It does not say that the push of the load is thrown away.

**6. Positions.** The graph refuses three things: a push with a position after one without, the reverse, and a position lower than the last (`world/load.rs:81-95`). The kit stores what it gets: `positions.push(writes.log_position)`. The test `Two` pushes `as_of(7)` and then without, on one port, with the comment "A push with no position is for a state that the graph keeps". The graph refuses that second push. `components/scripted/tests/scripted/starting_data.rs` does the same in `b4_a_source_says_where_...` (`[Some(7), None]`). Page 425 says "on every push", but not that the other way is an error. Two more points:
- The refusal comes as `PushError::Store`, "The store did not take the record". There is no word of its own for it.
- Two pushes with the same number are allowed by the graph. The page says "The number only goes up". An author who splits one large commit does not know what to do.

**7. `Change::to::<T>()`.** It goes through the same JSON as finding 3, so a field of type `DateTime<FixedOffset>` meets an object and fails with "invalid type: map". The error is permanent. The model stops at the first order that has a date. `t/values.rs:8-38` has no date.

**8. The advice about the id.** `c/component.rs:158`: "A reaction that must not repeat an effect compares `Record::id`." With what? The record comes again exactly when the graph did not take the result of the step. The id that the step wrote with `step.state()` is lost with it. Only a store outside, or a key that the outside checks (page 235), helps. A mail server has neither, so an author who follows the advice sends the mail twice and has a test that says he does not.

**9. Present state and provider data are not checked.** `c/fit.rs:13-16` says that the check is at each push. The page says for tests "with the same check as in a graph". `LoneComponent::present_state` returns `present.into_changes().try_collect()` and `provide` does the same. A `present_state` that gives `total` as a text, for a port that says float, passes. A reader then gets a form that the port does not promise. In the graph I found the call of `port.check` only in `side.rs:109`, for pushes, so it is the same there. Also `present_state("typo")` asks the component and does not fail (`c/testing.rs:640-643`).

**10. IN port names.** `step("ordrs", ..)` makes a record with that port and calls the component. It also takes the name of a notice port for a usual record. A component that tests `record.port() == "ordrs"` passes with a test that has the same mistake, and never works in a graph.

**11. Secrets.** Page 623: "never shown, logged or exported". The schema and the settings error keep it. The value is a `String`. `#[derive(Debug, Settings)]` compiles and prints it, and `t/settings.rs:12-24` does exactly that. The scripted components had to write their own `Password` type (`components/scripted/src/settings.rs`). That type belongs in the contract, or the macro must refuse a secret that is a plain text.

**12. The time of a notice.** The kit makes the notice with `self.record(..)`, whose time is the Graph Time now. The graph uses the due time (`world/notices.rs:161`). A test that advances an hour past the due time stamps another time than the graph.

**13. `begin_again` and `rebuild` with new settings.** They build the object and leave `side.ports` as it was. A source with `tables: [orders]` that gets `[orders, lines]` has a push to `lines` refused with `NoSuchPort`. The query with a new `result.label` keeps the old schema. In the graph this is a remove and an add (choice 26). The document says "with the ports of the old one" for `rebuild` only.

**14. `run_until`.** `ended = self.run() => ended` gives `Ok(())` when `run` ends without an error. `t/source.rs:181` waits for two events, gets one, and passes. A source that ends too early passes every test that uses it, if the test does not also count.

## Hard to use

**15. The old value of a deleted item.** To take a deleted order off a total, an author needs its customer. `Change` has `text`, `number`, `get` and `to`, for the item after the change. `before()` gives an `&Item`, which has only `id`, `label` and `properties()`:

```rust
let customer = match change.before().map(|old| &old.properties()["customer"]) {
    Some(Value::String(text)) => text, _ => continue };
```

`ElementPropertyMap` is a type of the engine and is not in the prelude. There is also no call for a whole number, a bool or a time: `number` gives an `f64`, which is wrong above 2^53.

**16. Maps in a step.** `StateMap` has `get`, `put` and `remove`. `entries` is only on `StateView`, and a step does not get one. "Forget all orders of ann" needs an index that the author keeps by hand. `step.state()` also borrows the step, so two maps can not be open at once.

**17. The first start of a source with a log.** `from: u64 = out.state().get("log").await?.unwrap_or(0)`: the example reads the log from its beginning. A real log does not go back so far. The author will begin at "now". **Suspicion**: if a reader reads the table at 90 and `run` then begins at 100, the changes 91 to 100 reach nobody. Page 1.6 must say which of the two is taken first, or that a source stores its first position before anything else.

**18. No chain.** `schema`, `without_present_state` and `labels` return nothing. `.schema(a).schema(b)` and `.schema(a).without_present_state()` do not compile. Page 1266 says "a second `.schema(..)` on a port adds a form". An author must call `ports.output("x")` twice, as `components/scripted/src/settings.rs` does.

**19. `?` and `retry`.** `From<E>` makes every library error retryable. A line that is not a number gives the same error at each start until the limit. Inside `retry(60 s, ..)` it costs a minute for each record. An `anyhow::Error` does not convert. `retry` returns only `()`, so a call that reads something from outside needs an `Option` outside the closure.

**20. Errors.** "the component has no such OUT port" and "a step sends at most one record to each OUT port" name no port. "`total` has another type" names neither the type that the port wants nor the one that came. "the stored value of `ann` does not fit" does not name the map. A value that can not be encoded is `PushError::Store` (`c/flow.rs:105-107`).

**21. The name `due`.** A definition with an input `due`, such as a source of due invoices, is refused with "inputs.due: the component has no IN port `due`". A query takes every other name, so the text is false for the user. With `labels: { due: [..] }` the error is "`due` is an IN port, so no notice can come through it", which a user can not understand. No setting, page or choice names it.

**22. Hooks in the kit.** Every test of a component with `start` has `graph.object_mut().any_mut().start().await?`. A step before `start` is not refused. No call of the kit applies a change of settings and does what the marks say. `set_identity` works only for a later `rebuild`. An index and an identity are given also when the component did not ask for them (`c/testing.rs:351-354`), so a forgotten `ports.needs(..)` passes.

**23. Two ways to store.** `.with_state("last", last)` takes a value. `.put("last", &last)` takes a reference, and `T` must have a size, so `put("name", "ann")` does not compile and `put("name", &"ann")` does. `put` and `notify_at` are `async` and never wait; `step.push` is not `async`.

**24. Values.** `set("day", NaiveDate)`, `set("at", step.graph_time())` and `set("tags", map)` do not compile. A model that writes "when I saw it" is the first to meet this.

**25. `live`.** The macro accepts the mark, and the default of `settings_changed` is `Err("this kind takes no setting while it runs")`. The author finds it when a user changes the setting. `#[component]` can not see the marks, but `ComponentType::of` could refuse it.

**26. A loop of pushes.** `push` of the kit is always ready. `loop { out.push(..).await? }` never gives `select!` a turn, so `run_until` hangs. In the graph the push gives the turn back.

**27. Names for starting data.** `Present::of(list)`, `Present::from(stream)`, `Present::as_of(position, stream)`, `ChangeStream::of(list)`, `ChangeStream::new(stream)`, `Push::as_of(position)`. `of` and `as_of` differ by two letters and mean other things. The wrong one gives lost or doubled changes and no error, until a push names a position.

**28. What is not for authors.** `Record::new`, `with_schema`, `late`, `starting_data`, `Step::new`, `Step::into_writes`, `Outputs::new`, `Build::new` and `StateView::new` are shown in the documents of the types that an author uses. `record.late()` compiles where `record.is_late()` was meant, although not as a condition.

Also: every component that opens something needs `Option<Client>` and `ok_or_else(|| Error::permanent("not started"))` (page 1.3, 1.6). It is a choice, and it is the text an author writes most often.

## Weak tests

**29.** The macros refuse `live` with `keeps_data`, `skip` with another mark, a secret with a default, and settings that are no struct. No test compiles one of them. `default = "x"` on `Option<String>`, and `skip` on a type without `Default`, give the error of the compiler for made code.

**30.** `t/reaction.rs:97-114` builds a second `TestSide` and calls `step` on it. It shows that a clone of a record has the same id. The kit has no way to say "the step ended, and the result was not taken".

**31, 32** are in the table and in the next part.

### Ten promises

| Promise | Does a test catch the most likely wrong code? | A fault that no test catches |
|---|---|---|
| A step is whole or nothing | Yes: `t/index.rs`, `q/.../tests/model.rs`, scripted `step.rs` (notice, state and record) | A notice that was withdrawn in a failed step and stays withdrawn |
| The same record comes again after a failure | No. Each test passes its own clone | A graph that gives the record a new id. The kit can not show it |
| State goes with a push | Yes, for an unknown port and a switch that is off | The second port of a push does not fit its schema, and the state is stored |
| Present state and its position | No. The test skips the records itself (`t/outside_state.rs:133-137`) | A position that falls, or is missing on some pushes |
| A notice comes once, after a failure too | Yes | The notice has the wrong Source Time (finding 12) |
| What a change of settings loses | One setting at a time only | Two settings change, and the last one wins, not the greater loss |
| A value keeps its type through the state | Yes | None found for the state. `Change::to` with a date fails |
| A record fits its port or is refused | Yes, for pushes | Present state and provider data that do not fit |
| A reader gets the label of the rows | Half. The test sets it by hand with `set_input_schema` | A graph that leaves the schema out for starting data |
| A stop drops `run` before a hook | No. The scripted `hooks.rs` calls hooks with no `run` alive. The borrow checker keeps it in the kit | A graph that calls `stop` while `run` still lives |

The last promise and the second one belong to the graph. The tests here can not keep them. I did not look for them in the tests of the runner.

`tests/use_cases_runner/query.rs`: for an aggregation it does not compare the row before when the use case expects a default one (`data_eq`). That is said in the file, and it is right. It turns an update without an old element into a whole item itself, so the use cases do not test a partial update against the component.

## Leftovers

**33.** `Outputs::position` and `GraphSide::position`: no component and no example uses them. They are from the time when a source named a place in the buffer. Beside `as_of(position)` they invite the author to give the wrong number: `as_of` wants a place in the outside log.

**34.** `ports.needs(Need::SecretStore)` is accepted, and `Build` has nothing to reach one. `Identity` has only a name; its document says that the rest comes later. `SecretStore` says nothing.

**35.** `ComponentType::loses` says "for a test in which the name does not matter" and uses the instance name `test`. It belongs in `testing`.

**36.** `contract.rs:7`: "Nothing uses this module yet". The query component, the scripted components and the runner use it. Page 3 says the same of itself.

## Small

**37.** `out.push("a", []).and("a", x)` is refused; `step.push("a", [])?; step.push("a", x)?` is not.
**38.** `{"change":"insert","id":"1","propertes":{..}}` is an item without properties. `properties` beside `values` is dropped, and so are `label` and `properties` on a delete. This is the form of test files and of the YAML of scripted components.
**39.** A definition has one map `ports` for both sides (page 4.4). An IN port and an OUT port with one name can not both be set there. `Ports::check` compares only notices with IN ports.
**40.** `IntoValue for serde_json::Value` uses `Value::from`, which opens the envelope. `Value::from_external_json` exists for outside JSON and does not. An outside JSON can so make a typed value.
**41.** `GraphTime` and `SourceTime` as a setting read `1767225600000`, not `"2027-01-01T00:00:00Z"`, and have no `JsonSchema`.
**42.** `out.port("typo").size()` is 1000 in the kit and 0 in the graph; `resize` succeeds in the kit and fails in the graph. `readers` and `would_lose_a_reader` say "none" and `false` in both, so a wrong name turns off the protection of page 1.7 without a word.

Also small: `ComponentType` accepts a `present_state` on roles that have no OUT port. Two fields that give one camel-case name are accepted (`contracts-macros/src/settings.rs:36-43`).

## The query component

What I checked and found right from the text: the order of a step, a failed or dropped step, one notice for the first entry, the net change of a record, the order of the sender, 10 and 10.0 as one value, present rows as inserts with their last time, the key of a row as the id for the next query, every setting begins again, and today's settings refused by name. Findings: 2, 4 and 21. An insert of an item that exists already is handled as a new version of it in `core/src/query/evaluator.rs`, so it does not count twice.

**Suspicion**: `while let Some(entry) = self.next_due(..)` (`q/continuous_query.rs:94`) does not end if the evaluation of an entry puts in a new entry that is due already. I did not follow the functions of the engine that do so.

## Choices that look wrong to me

- **Choice 23, a load sends nothing.** I do not question it. It must be on the page, and the kit must do it (finding 5).
- **Choice 25, a group whose last item goes stays with count 0.** The state and the present state grow with every customer that was ever seen, and `email` gets a row "0 orders" for each. The reason given (what a reader holds equals all changes) would hold as well with a delete at the end of a group.
- **Choice 20, starting data has the time 0.** With `trueFor(.., 30 minutes)` every held order goes to `email` at the start. The price is named. An author of a source can avoid it with `.at(time)`, and page 1.6 does not tell him; its example gives no time.

## The promises of the page

"Kept" names the place in the contract. "Graph" is a promise that only the graph can keep.

| Section | Promise | Kept by, or the gap |
|---|---|---|
| 1.1 | `run` is dropped before a stop | Graph. The kit leaves it to the test (`c/testing.rs:505`) |
| 1.1 | A push never waits for a reader | `c/testing.rs:282`; hangs `run_until` (26) |
| 1.1 | State and push, both or neither; an empty push stores | `c/testing.rs:210-255` |
| 1.1 | The same port twice is refused | `c/flow.rs:77-84`, `176`; not the same for empty (37) |
| 1.1 | A change without a time gets the Graph Time | **Gap** (2) |
| 1.1 | Starting data without a time gets 0 | `c/testing.rs:583`; **gap** in the kit for a mixed record (2) |
| 1.1 | A refused push does not fail the component | Graph; `Error::as_push` carries it |
| 1.2 | One record for each port in a step | `c/flow.rs:176` |
| 1.2 | `gives_state` is false without `present_state` | `c/ports.rs:329`; that a load sends nothing is **not said** (5) |
| 1.3 | An error undoes the step | `c/testing.rs:555-571` |
| 1.3 | `retry` waits longer each time and ends at three points | `c/error.rs:157-172` |
| 1.3 | The id is the same when the record comes again | Graph. Not in the kit (30) |
| 1.4 | One request for each IN port; `wants` reads the labels | Graph; `c/record.rs` / `StartRequest`. The kit does not check the answer (9) |
| 1.5 | The totals stay right when a record comes twice | Graph. **Gap**: totals are wrong for an update (1). The kit counts a record twice when a test gives it twice after a success |
| 1.5 | `present_state` reads the state of one moment | Graph; `c/testing.rs:342` copies |
| 1.5 | A date comes back as a date | State: yes. `Change::to`: **gap** (7) |
| 1.5 | Every reader gets the schema with each record | `c/record.rs:144`; in the kit only after `set_input_schema` |
| 1.5 | All rows of a port have one label | `c/ports.rs:358-366` |
| 1.6 | The graph skips what the table has | Graph. The kit says that it does not (`c/testing.rs:632-634`), and does not refuse wrong positions (6) |
| 1.7 | Look at the readers, and resize | `c/testing.rs:307-330`; a wrong port name is not refused (42) |
| 1.8 | A second notice with the same key replaces the first | `c/testing.rs:247` |
| 1.8 | Notices are kept and lost with the state | `c/testing.rs:273-278` |
| 1.8 | A notice asked for in a load comes after the load | Graph. The kit has no load |
| 1.8 | Only a notice comes through its port | `c/ports.rs:267-274`; **gap** in the kit (10) |
| 1.9 | The order of the hooks | Graph. The kit calls none (22) |
| 1.10 | A wrong setting is named; a secret is not shown in the error | `c/support.rs`; only the first fault is reported |
| 1.10 | The marks say what a change loses | `contracts-macros/src/settings.rs:81-102` (31) |
| 1.10 | `live`: the running object gets the value | Graph, if the author wrote the hook (25) |
| 1.11 | An input that is not given is refused with its place | `c/ports.rs:278-287` |
| 1.11 | A component without what it needs waits | Graph. The kit builds it (22) |
| 1.11 | A secret is never shown or logged | **Gap** (11) |
| 2 | A push is checked as in a graph | Kind, labels and types: yes. The switch is not the same: the kit refuses a push of a step when it is off (`c/testing.rs:292`), the graph does not look at it there. The tests of `q/.../one_input.rs:111-120` stand on that |
| 2 | Each step is one session of the index store | `c/testing.rs:555-571`. An index call outside a step works in the kit; `c/build.rs:85-89` calls it an error |
| 2 | `advance` brings each notice that is due | `c/testing.rs:615-628`; its time differs (12) |
| 2 | `TestGraph` and its scripts | Not in the frozen copy, so not checked |

## What I did not read

- Of the frozen copy: page sections 4.1 to 4.3, 4.5, 4.6 and 6, a part of the signatures near page 1200, the older code of the contracts crate, and `components/contracts/README.md` beyond a search.
- `components/scripted/src/reaction.rs`, `bootstrap_provider.rs`, `source.rs` and `continuous_model.rs` only in part: they pass each call on.
- The unit page of the rules, for the most part, and sections 1 to 3 of the rules page.
- The query engine, except the way that it takes a change. The runner, except the files that this page names. The tests of the runner.
