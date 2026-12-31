# Step 5.1g: the repairs from the second review of the contract, the kit, the query and the design page

The review: `.overhaul/reports/review-contract-5.3j.md` (numbers below are its findings; it read a frozen copy,
`.overhaul/review/contract-5.3j/`, and ran nothing, so find each place again in the live code).
For each fault in code: FIRST a test that fails on the live code, THEN the fix. A fault that cannot be shown: "not
shown", with what was tried.

## The one hard limit
Two other engineers build against your crates right now: `lib-1b` (in `lib/`) and `runner-5.3p` (in
`graph-runner/src` and `graph-runner/benches`). So:
- Change NO public item that `graph-runner/src`, `graph-runner/benches`, `lib/src` or `lib/tests` compile against.
  Before a change of a public item, search those four places for it. If an item of this brief needs such a change,
  do not make it: put it in your report under "left for the joint step" with the exact change.
- You may edit files under `graph-runner/tests/` and the query's tests only to keep them compiling and right after
  a change of yours (list each). Never `graph-runner/src`, `graph-runner/benches`, `lib/`, `core/`, `graph-flow/`.
- Keep every crate compiling at each moment that you can: make a change and its followers in one go, then build.
- Already left for the joint step (do NOT do them): 25 (the reading calls of `Ports`, `OutPortSpec`, `InPort` move
  to `contract::graph_side`); the Rust field `join_window` of the runner's plan; the time of starting data in the
  runner (see 19 below; you do the kit and the page).

## A. Wrong data and broken promises (code)
2. No value that an author can reach goes outside in the inner form. `get(..)` and `properties()` (and what
   `entries`, `before()`, `Item` give) return values whose outside form is plain JSON (a number, a text, a date as
   RFC 3339 text, a list, a map, null) and whose stored form is typed, by the same switch as a whole change. Do it
   with a thin view type of the contract over the engine's value (it may `Deref` to it), not by a change in
   `core-types`. Tests: one value, a map of values, a date, a nested map, null, in a `json!` body of a reaction.
6. Only the graph's own stores get the stored form. `is_stored` is decided by the graph's mark alone, not by
   "the format is binary". Test: a reaction that writes a change as MessagePack (a crate that is already in
   `Cargo.lock`) gets the plain form.
3. The count of the members of a group is kept in EVERY part of the text that groups, and carried to the row, so
   that a row is deleted exactly when its group has no member: also for `WITH customer, sum(..) .. RETURN ..`.
   Tests first: orders of 5, 0 and 0, the 5 is deleted, the row stays with 0; orders of 0.1 and 0.2, both deleted,
   the row goes. A part whose other items are all constants has no group key (`RETURN count(o) AS n, 1 AS one`
   keeps its one row at 0).
32. A query text that contains the hidden name of that count (a NUL character in a name) is refused with a clear
   error.
8. A refusal names every fault at once, each with its place as the user wrote it: the reader of the settings
   collects all faults; the place goes inside a setting (`config.joins[1].keys`); a name under `config.labels`
   that is no input has the place `config.labels.<name>`; an item of `inputs` has the place `inputs.<name>`. Keep
   the public type of the error and add to it (see the hard limit).
20. An input whose name is the name of an OUT port of the reader is refused with the true reason and the way
   out: "`out` is the name of the OUT port of `big-orders`; give the input another port name with `toPort`".
   (One namespace for the IN and OUT ports that a user sees stays; only notice ports have their own.)
36. The macro decides "this is a secret" by the type, not by the last word of its path (a trait that only the
   contract's `Secret` has), if that is possible without a change for authors; else document it at the macro.
30, 31, 35: make the documentation true (a `default` needs `Serialize`: remove the need if it is one line, else
   say it; `loses` compares the settings as they are written, `ports` gets a stand-in at each secret; `put` writes
   into the step and returns at once).
Also: `Present` and `ChangeStream` have the same three makers with the same names (`from` a stream, `of` a list,
   `empty`) (24). `LoneComponent` gets `pause`, `resume` and `dispose` (first review, 22). One function turns an
   `anyhow::Error` into the contract's error, if `anyhow` is already a dependency of the crate, and the page shows it.
   `Live<T>` in `contract::support`: a cell for a setting that changes while the component runs (`Live::new(v)`,
   `.get()` for a `Clone` value, `.set(v)`; no lock held over an await, poisoning handled as the crate does
   elsewhere), used by the page's example of a `live` setting (18). The five `compile_fail` tests name their
   error code (26).

## B. The kit does what the graph does, or refuses (choice 28). The graph is right in each of these.
10. `advance` has a limit (for example 10,000 notices at one time) and then fails with a clear error.
11. The first push OR the first starting data decides whether a port has positions; starting data that stands
    before the end of the log makes the reader lose its place, as in the graph. The page says the same.
9.  New settings that change the ports: the component begins again (its data is gone) whatever its mark says, and
    the `Loss` that the kit returns says so (choice 26). The test that pins the opposite is corrected.
27. A component with `ports.inputs()` is given the names of its inputs by the test, the kit calls `in_ports_for`
    and refuses every other name.
34. A `rebuild` that fails leaves the old object with its old ports.
From the review's table "Where the kit is not the graph": starting data comes in records of at most 100 changes
   and a new record at each change of time; a push inside a step is NOT refused because the switch went off;
   `present_state` is refused for a component that is not started or is switched off; the ids of starting data
   and the new epoch after `begin_again` are as in the graph; `Outputs` refuses a push before a start and after
   `run` ended; after a failed step no step runs until the test starts the component again; one notice for each
   port at a time, in the order of their times, and none that was withdrawn; `resize` refuses 0 and a
   switched-off component; a missing index store is refused as a missing archive is; `run` that returns
   `SwitchedOff` is no error and is called again at the next start. Not changed: how often the kit gives up its
   turn; a record has a schema only when the test gives one (say so in the kit's documentation).
`entries` of a state map: read what the runner's state in memory and the engine's stores do. If every one gives
   the keys in the order of the keys, promise that order in the documentation and test it; else the kit gives
   them in a changing order.
19. WITHDRAWN on 2026-12-30: my ruling (the Graph Time of the load) was against rule B2, which says Source Time 0
   for starting data without a time. The kit, the tests and the page follow B2; the question is put to the owner.

## C. The design page (`lib/spec/overhaul/call-sites.md`); keep `page_examples.py --check` at "0 different"
1.  The source of 1.6: when the graph has no place for it, it begins at the PRESENT end of the log, not at the
    place of its first start (its readers get the table as it is now, and a reader that starts empty gets only what
    comes from now on). After a push is accepted it tells the database the place that it no longer needs. A log
    that the database no longer has: a failure that the graph does not retry, and the page says the person's way
    out (`begin_again`). The test behind the example changes with it.
5.  The complete graph of 4.1 uses the query for `big-orders` (a kind that keeps state), so that the data of
    `history` is not thrown away.
7.  Labels select only what a bootstrap provider gives. From an input a reader gets the whole present state of
    the port, as it gets every change of it. Say so at 1.4, 1.8 and in the documentation of `InPort`.
9.  1.10 says: new settings that change the ports are a removal and an addition; the data goes, whatever the mark.
12. 3.1 says in one table what `apply(definition)` and `apply(Request::merge(definition))` do: the first makes
    the graph equal to the definition and REMOVES AND ERASES what the definition omits; the second changes only the
    entries that it names (a named entry replaces the entry of that name as a whole, `inputs` and `ports` too) and
    removes only what its `remove` list names. No change of the API here (question for the owner, below).
13. 4.3 says the price of a provider: it gives the starting data of EVERY input of the component.
14. 4.x shows the whole of a query's settings with their defaults (`query`, `language`, `joins` with its keys,
    `labels`, `result.label` and its default `Result`), and one query that reads another with the right label.
15, 16, 17. 4.4 says that a buffer belongs to an OUT port of the sender and serves all its readers, so a reader
    has none of its own. 4.2 says that `stateStore` of a component names the store of its state AND its indexes,
    that the default is the store in memory (with an index and an archive in memory), that a query whose store has
    no archive waits and the list of what needs fixing says so, and what `Need::StateStore` gets in a logged graph.
    3.2 has one table for `stop` and `shutdown` (which drains, which can be started again, what a program calls at
    its end) and one for `start_component`, `retry_component`, `.replace(name)` and `.begin_again(name)` (in which
    state each is right and what each does to the data), from the rules pages.
18, 19. 1.10 shows a `live` setting with `Live<T>`, says that `settings_changed` runs beside the `run` of a source
    and between the steps of the others, and that a setting from which notices were already asked for cannot be
    live. 1.6 says that when `present_state` or `provide` fails, the READER fails, with the sender in the cause.
21. One written form of a schema, the one of the page (`nodes: [{ label, properties: [{ name, dataType }] }]`,
    with `relations` and `rows` in the same style), is the serde form of `Schema`; the settings of the scripted
    components use it; the builder in code is the same thing in code. Show relations and rows on the page.
22. The setting of the flow is `reorderWindowMs` (and `defaults.reorderWindowMs`), so that it cannot be taken for
    `joins` of a query. On the page only; the runner's field follows in the joint step.
23. In code one call `.bootstrap(Bootstrap::None | Bootstrap::Inputs | Bootstrap::Provider(name))`, the three
    values of the YAML (page only: the host API is not built). "Present state" is what a sender gives, "starting
    data" is what a reader gets: define both once and use them so.
28. Section 2 says what exists (the kit `LoneComponent` in `drasi_contracts::contract::testing`) and what is only
    planned (`drasi-test-graph`).
33. The example of 1.5 does not leave a total behind for a customer without orders.
Section 9 (for the owner) gains, in plain words with lettered choices and the page's running example, and with my
recommendation first: (a) what a query does when an expression fails for one order (`100 / o.total` with a total
of 0): A the row goes while it fails and comes back after, B the query is Failed, C as today (the row keeps its
old value); (b) `apply(definition)`: A both forms are named by the caller (`Request::whole`, `Request::merge`)
and a bare definition is not taken, B as today; (c) new settings that add or take away a port: A a removal and an
addition (the data goes), B the component is asked and the ports that stay keep their data; (d) a provider for one
input and the present state for another: A not possible (one way to start for a component), B a way to start for
each input.
