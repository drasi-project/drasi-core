# Rulings on the review of the contract, the kit and the query component (review-contract-5.1e.md), step 5.1f

The review read a frozen copy (`.overhaul/review/contract-5.1e/`) and ran nothing. For each item that is a fault:
FIRST a test that shows it on the live code and fails, THEN the fix. A finding that cannot be shown is reported as
"not shown" with what was tried. Numbers are the review's.

The runner (`graph-runner/`) is being repaired by another engineer NOW and builds against the contract. So this step
makes NO change that breaks the runner's build. Before changing an existing public item, `grep -rn "<item>"
graph-runner/ --include="*.rs"`. If the runner uses it in a way that the change would break: do not change it, put it
on the list `LATER, WITH THE RUNNER` in the report. Additions are free. Every behaviour that the graph must share
goes into the report as a line `RUNNER MUST …`.

## Wrong data
1. The example of a total for each customer (page 1.5, `tests/contract/model_with_state.rs`) is wrong for an update
   and a delete. Write it right (it keeps the last customer and total of each order), with a test: order 7 of ann
   goes 100, 150, then is deleted: ann has 100, 150, 0. Use the result of 15 and 16 so that the example stays short.
2. The time of a change. One rule, for the kit, the page, the query and (RUNNER MUST) the graph: in a record that a
   reader gets, every change has a time: its own, else the Graph Time of the push for a live change, else 0 for
   starting data. The time is filled in once, when the push is taken, so nothing is copied. The Source Time of a
   record is the time of its first change. No change gets the time of a neighbour. Correct `record.rs` (its text),
   `testing.rs`, the query (`continuous_query.rs`) and the test that pins the neighbour rule (32).
3, 7, 40. Two written forms, never mixed. Stored (state, the buffers): typed, as today. Outside (what a reaction
   writes to a file or a web address; `Change::to::<T>()`; JSON that comes from outside): plain JSON, a date as an
   RFC 3339 text, and never the internal envelope in either direction. `Change::to::<T>()` works for an item with a
   date (a field of a chrono type and a field of type String). JSON from outside cannot make a typed value. Tests:
   a date written to the outside; `to` with a date; an outside JSON that looks like the envelope stays an object.
4. The stale row when an expression fails: with the owner. Nothing here.

## Promises
5. A load sends nothing (choice 23). The kit drops what a step for starting data pushes, as the graph does. The page
   says it where an author meets it (1.2 and 1.5): what a component makes of its starting data goes into its state,
   and its readers get it as its present state; a component without a present state gives its readers nothing of it.
   Correct the test and the page example that show starting data going out.
6. Log positions. On one port, in one numbering, every push has a position or none has; the first push decides. A
   position never goes down; the same number again is allowed (one commit in several pushes). The kit refuses what
   the graph refuses, with an error of its own kind that names the port and the two positions (if a new variant of
   `PushError` would break the runner's build, add it as LATER and use the clearest existing one with a clear text).
   Correct the tests that show a mixed port as good (`outside_state.rs`, the scripted `starting_data.rs`), and the
   page (1.6).
8. The advice to compare `record.id()` is wrong and goes. Say what is true: a record can come again after a step
   whose result was not taken; an effect outside that must not repeat needs a key that the outside system checks,
   and `record.id()` is that key (the same when the record comes again).
9. A present state is checked against the schema of its port, as a push is (kit; RUNNER MUST). `present_state` for a
   port that does not exist fails in the kit. Provider data is the user's and is not checked.
10. The kit refuses a step for an IN port that the component does not have, and a usual record on a port of notices.
11. A secret is a type of the contract (`Secret`): its text never shows in `Debug`, `Display`, an error, a log or a
    schema. The macro refuses the mark `secret` on a plain `String`. The scripted `Password` goes; the scripted
    components use the contract's type. Also decided: `ports` is called before secrets are resolved, so a secret
    holds a stand-in there, and ports must not depend on a secret. The kit calls `ports` with stand-ins, so a
    dependence shows in an author's test. Say it at `ports` in both the traits and the page.
12. The time of a notice in the kit is its due time, as in the graph.
13. `rebuild` and `begin_again` with new settings take the ports of the new settings (in the graph: a remove and an add).
14. `run_until` fails when `run` ends before what the test waits for. Correct the test that passes that way.

## Hard to use (each with its call site in the page)
15. The old value of a changed or deleted item reads as the new one does: the same getters on `before()` as on the
    change (`text`, `number`, `get`, `to`), and getters for a whole number, a bool and a time. No author matches on
    engine types.
16. A step can go through a map of its own state (`entries`, with what the step has written so far), and two maps can
    be used in one step.
17. Page 1.6: where a source begins in its log at its first start. A source takes and stores its first log position in
    `start`, before `run` and before any reader can ask. The example does that.
18. Port calls chain: `.schema(a).schema(b).without_present_state()`, `.labels(..)`.
19. `?` on a library error stays "can pass if tried again" (a wrong "for ever" needs a person, a wrong "again" costs a
    few tries). Say it at `Error` with the example of a line that is not a number. `retry` gives back what its closure
    returns.
20. Errors name the port, the map, and for a type both the one that the port wants and the one that came. A value
    that cannot be encoded has its own error.
21. For now, additive: `record.is_notice()`; the query uses it. That a user's input can have the name of a notice
    port (own namespaces) is LATER, WITH THE RUNNER.
22. The kit has the hooks: `start`, `stop`, and one call that applies a change of settings as the marks say (live:
    `settings_changed`; keeps data: a new object that goes on; else it begins again), and returns the loss. A step
    before `start` is refused. An index, an identity or a state store is given only when `ports.needs(..)` asked.
23. `put("name", "ann")` compiles (`?Sized`); `with_state` and `put` take their value the same way.
24. `set` takes a date, a time of the graph, a Source Time and a map.
25. A `live` setting on a component that has no `settings_changed` is refused when the type is made
    (`ComponentType::of`), or at compile time if the two macros can agree on it. If neither is small, say what it needs.
26. A push of the kit gives up its turn once, as the graph does, so a loop of pushes cannot hang `run_until`.
27. One shape for starting data: the list or the stream first, the position as a modifier:
    `Present::of(list).as_of(7)`, `Present::from(stream).as_of(7)`, as `out.push(..).as_of(7)`. If the old
    `Present::as_of(position, stream)` is used by the runner, keep it too for now and put its removal on LATER.
28. LATER, WITH THE RUNNER (do not do): the calls that only the graph makes move out of the documents of an author's types.

## Tests
29. The refusals of the macros, as `compile_fail` doc tests (no new dependency): `live` with `keeps_data`, `skip`
    with another mark, a secret with a default, settings that are no struct, `secret` on a `String`.
30. The kit can say "the step ended and its result was not taken": the same record, with the same id, comes again.
    The test of a repeated record uses it.
31. Two settings change together: the greater loss wins. A test; fix if it does not hold.

## Leftovers and small
33. `Outputs::position`, `GraphSide::position`: LATER, WITH THE RUNNER (the runner implements the trait).
34. `Need::SecretStore` goes if the runner does not name it; else LATER.
35. `ComponentType::loses` moves to `testing` if the runner does not use it; else LATER.
36. "Nothing uses this module yet" (the module's documentation, page section 3) is made true.
37. A second push to a port after an empty one is refused in a step as in a source's push.
38. A wrong name in written JSON of a change is refused, not ignored.
39. One name for an IN port and an OUT port of one component is refused (a definition has one map `ports`).
41. A time as a setting reads and writes RFC 3339 text and has a schema; in state it stays a number.
42. A port that does not exist: every call on its handle fails with the port's name, in the kit (RUNNER MUST).
Also: a `present_state` on a role that has no OUT port is refused; two fields that give one written name are refused.

## The query component
- Finding 2 and `record.is_notice()`.
- Groups (choice 25, changed): the engine says when the row of a group is new (`default_before`) and when a group has
  emptied (`default_after`). A group with grouping keys whose last item goes is DELETED, as its first item made an
  insert. The one row of an aggregate without grouping keys stays, with its count of 0. So the state does not grow
  with every customer ever seen. Tests; the shared use case `test_aggregation_with_upserts` comes back if it can.
- The loop over due work is bounded: a step handles at most a fixed number of entries (say 1,000) and asks for a
  notice at once for the rest, so that one step cannot run for ever when the handling of an entry makes a new entry
  that is due already. A test for the bound.
