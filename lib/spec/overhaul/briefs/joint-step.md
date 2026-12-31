# The joint step (5.3 J): the contract, the kit, the scripted components, the query and the runner, one writer

Sources: the second review of the runner (`.overhaul/reports/review-runner-5.3r.md`, numbers "R n" below; it read a
frozen copy and ran nothing, and two of its findings, R3 and R19, are already fixed in the live code), the LATER list
of the contract repairs, and what the first run of the real query in the real runner showed.
For each fault: FIRST a test that fails on the live code, THEN the fix. A finding that cannot be shown: "not shown",
with what was tried; do not fix blind, except where the fix only removes a way to go wrong (say so).

## Part 1. Across the crates (do these first; each lands in all crates at once)

1. A port that a component does not have: the handle fails, not its calls. `out.port("typo")` returns an error once,
   with the port's name (`let port = out.port("out")?;`); `size`, `readers`, `would_lose_a_reader` stay plain
   values. Kit and graph the same. The trait `GraphSide` gets what it needs for that.
2. `PushError::NoSuchPort` and `SecondPush` carry the port's name, and their text names it.
3. `Outputs::position` and `GraphSide::position` go (nothing uses them; `as_of` wants a place in the outside log).
4. A user's input may have the name of a port of notices: the two kinds of IN port have their own namespaces, so a
   query can have an input `due`. A record says which it is with `is_notice()`; a setting such as
   `labels: { due: [..] }` means the input.
5. The calls that only the graph makes (`Record::new`, `with_schema`, `late`, `starting_data`, `notice`,
   `Step::new`, `Step::into_writes`, `Outputs::new`, `Build::new`, `StateView::new`, and the like) leave what an
   author sees on his types: move them behind one module for the graph's side (for example an extension trait or
   functions in `contract::graph_side`), not `#[doc(hidden)]`. `record.late()` must not complete for an author.
6. The archive. A query that uses a function over the past needs old versions of its elements, and that archive
   only grows. New `Need::Archive`: the query component asks for it in `ports` exactly when its text uses such a
   function (the engine registers those functions only with an archive: find the list there, do not copy names by
   hand if the engine can tell). The host gives an index store with an archive only then (`IndexStore`/the plan
   says whether it has one); a query that needs it and gets a store without it is refused when it is added, with
   a clear error. The glue in the runner's tests follows.
7. A value that is not there yet. `RETURN drasi.trueFor(..) AS held` sends its reader the engine's inner form
   (`{"__drasi_v1_envelope__": .., "value": "Awaiting"}`) before the time. Decided: such a value is null in the
   row until it is there. No inner form ever reaches a reader (choice 28). Test in the query and in
   `graph-runner/tests/query`.
8. `Runner::add` refuses a plan that lacks what the component's ports need (an index store, an archive), with the
   need in the error; today it is found only at `build`.

## Part 2. The runner (R = the second review)

R1. `data_stands_at` takes the number of the load and does nothing for a load that was given up.
R2. A state store that panics in `write` or `clear`: what it has is not known, with or without an index. The
    component is marked as `Torn` in every such case and begins again with a new object; a person's start of the
    old object is refused. A test store that panics AFTER a part of its writes.
R4. A place that is lost at the load (the present state stands before the oldest record that the sender still has)
    is the same error as a place lost at a full buffer: the component is in error, `flow_of` shows it, a start by
    the graph is refused, a start by a person ends it. Add no step to the flow core that the model lacks; if the
    flow has no action for it, the runner keeps the mark itself.
R5. `WorkEnded` comes only when the index store has answered everything that was asked of it, a `begin` too. A
    `begin` that hangs holds an abort, as a commit does. The page (`lib.rs`) and the test that pins the other
    behaviour (`index.rs`, near "the object is back while `begin` hangs") are corrected.
R6, R14. No code of a host runs or is dropped under the graph's lock: closed asks with their snapshots, refused
    plans in `add`, and the host's clock (read it before the lock is taken). A panic in such a drop is caught.
R7. A component that loses its place while it drains or stops: `Failed` with that cause comes before `WorkEnded`.
    Silence after a drain means that every record was done.
R8, R11. `Runner::close().await`: waits until every task has ended and every piece that cannot be cut has finished;
    nothing is written to a store after it returns. The controller's list gets "a shutdown that keeps the data"
    (stop with a drain in the order of the data, `rests`, then `close`); it says plainly that `leaves` is a removal
    and erases, and gives the order for "stop all" (`orders`, then `big-orders`, then `email`).
R9. The object is tied to its number so that the mistake cannot be written: `built` takes the object and gives
    back a holder that only `runs` takes and that gives the hooks their `&mut` object; `WorkEnded` gives the holder
    back, or the bare object when it is damaged (which `runs` cannot take). If this turns out to cost more than
    about 300 changed lines outside the tests' helpers, stop and do the smaller form instead (`runs` takes the
    number too, and a damaged number is refused for ever), and say so.
R10. The usual mistakes of a controller have names of the runner's own: not built, not at rest (a missing `rests`),
    a switch that is there already, a connection that is there twice, a cycle. `Flow(..)` is left for a fault of the
    runner itself. Everything public is re-exported from the crate.
R12. A call that is taken during a commit: what a component waits for is visible (`flow_of` or `observed` shows
    "commits", and the call that is put off), and the table of the page says that `Failed` can follow `pauses`.
R13. The weak tests of its section b: the several-thread index test must have at least one cut step (force one);
    no start placed by counted yields; `start.rs` also with a start by the graph; `failure.rs` looks at the events;
    a line in `slow_reader.rs` where every buffer has one record; the poisoned lock with a commit, a change of
    settings and a notice in progress.
R20. A provider that drains finishes the streams that it has begun and takes no new ask; an abort cuts them.
R21, R23, R25 and the leftovers: `SettingsChanged` or a failure always answers a call, also after a poisoned lock;
    `commits` cannot stay set by an early return (a guard); `tell` once; the unused `Taken`; the text of `DoesNotWork`.
Also: `WorkEnded` says what ended the work (a stop with its mode, a pause, a failure, the end of `run`), so that the
    controller need not remember it. And in the list, a person's start that is answered with `Failed` (a place lost
    while stopped) stands where a person's start is described.
Not in this step (they wait for the measurement, step 5.3 P): R15, R16, R17, R18. R22 and R24: document only.
