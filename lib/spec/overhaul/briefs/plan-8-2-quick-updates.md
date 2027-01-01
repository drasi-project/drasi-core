# Plan 8.2: two quick updates, and a store that fails once

STEP 8.2-quick-updates: when a newer update comes while the exchange of a component has not ended, the component ends
with its newest settings, and the change ends. No object waits for another one in a circle.

Both faults are older than the step that found them (the second review of `author` in `stage-8-step-6-*.md`, 2027-01-01).
They were run, each time the same. In random runs with updates, failed builds, stops and a failing store, one script in
ten ended in one of them. It comes before `plan-8-2-index.md`.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Other
steps run in other copies and the texts are merged later: in `controller/switch.rs`, `launch.rs` and `event_loop.rs`
change only the lines that you need, and move and rename nothing.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time, and no `nice`.

## Read first

- `lib/spec/AGENTS.md`; the rules P2, P8, P9, P12, P13 and UF2 in `lib/spec/rules/computation-graph.md`; the rules 13, 16,
  17, 35 and 50 in `lib/spec/rules/drasilib-as-a-unit.md`.
- `stageDue`, `switchReady`, `switchSettled`, `discardDue` and `waitsForAnotherObject` in `lib/spec/unit_change.qnt`: when the
  newest object is built, when the old one is disposed, and when a start waits for another object.
- In `lib/src/graph/engine/controller/`: `complete_exchange`, `advance_old_objects`, `is_settled`, `follows_the_exchange`,
  `starts_with_its_new_object` and `OldObject` in `switch.rs`, the second place of a slot in `staged.rs` (`exchange`, `is_kept`), and `discard` in `build.rs`.

The example: `orders` -> `big-orders` -> `email`. `orders` keeps its data in the store `disk`, and its `setting` needs a new
object.

## What is wrong

**A. A component at rest gets two quick updates, and the change never ends.** `orders` is stopped.
1. It gets `setting: 2`. The graph builds the new object and exchanges the two, and the store of the new one opens slowly.
2. Before it is open, `setting: 3` comes. The component is at rest, so the graph disposes of the old object at once, and
   builds the newest one in the place that is free now.
3. The store is open, and `complete_exchange` notes an old object for the second place, as after every exchange
   (`self.old_objects.insert(index, old)`). But the newest object is in that place.
4. The graph disposes of the newest object as if it were the old one. The change stays Changing for ever. A start of
   `orders` gets no answer, and the process uses 1.6 processors as long as it lives.

**B. A store that fails once blocks a component for good.** `orders` runs.
1. It gets `setting: 2`. The two are exchanged, and the store of the new object fails to open, so that it can pass.
2. Before the graph tries again, `setting: 3` comes.
3. Now three things wait for each other. The newest object waits for the second place, where the first object still is.
   The first object waits until the component is settled (`is_settled`), and that is only after the next try of the start.
   The next try waits for the newest object: the pass leaves out each component whose exchange goes on (`event_loop.rs`,
   about 341, `if switch_goes_on { continue; }`).
4. `orders` stays Failed. The retry of a person gets no answer. Only a shutdown ends it. With one update alone the graph
   comes out of it by itself.

**C. A try that is used up** (by reading, the plan of the engineer). The driver makes its own try once for each failure, and
the same line of the pass uses it up. `orders` has failed with an error that can pass, and its new object takes longer than
about 200 ms and then cannot be built. Nobody tries again, and the graph stays Changing for ever.

After each of them `settled` does not answer for a later change either, although the other components go on.

B was found a second time on the same day, by the strict random runs (finding 36): the first start of the new object fails so
that it can pass, and then a change comes. The ignored test `p8_p12_a_change_comes_while_a_new_object_waits_for_a_retry` holds
it. Its sister (finding 35: the new object has not started yet, and then a change comes with which the component begins
again) is repaired in the joint step of 8.2-open and 8.2-name, with one condition in `has_a_new_object_to_start`: a start
waits for no other object while an old one is still in the second place. Look first whether the same condition is the
repair here.

## The rule

- The end of an exchange notes an old object only when the second place still holds the object that the exchange put there.
- The model has no circle in B. A start of the graph waits for another object only when that one is ready
  (`waitsForAnotherObject`, through `switchReady`), and not when it is only due. So the next try goes on with the object
  that the component has (`setting: 2`). When it runs, or when the tries are used up, the exchange is settled
  (`switchSettled`), the old object is disposed (`discardDue`), the newest one is built in the free place (`stageDue`), and the
  component gets it.
- So only an exchange that is next or has begun holds the graph's own next try back (`holds_starts`), or a damaged object,
  which cannot start again. The line of the pass saves a start with settings that are old already, and nothing needs it.
- While an exchange has not ended, nothing is built in the second place: from the exchange on it holds the old object, and the
  controller notes that only when the store is open.
- The old object is not disposed before the exchange is settled: it would be quicker here, and the model does not do it.

If the model says something else than this page, the model is right: then stop and report.

## Tasks

1. **Tests first**, through the public API, with a store that opens slowly and one that fails once (the kit of
   `lib/tests/support/`, or the stores of `controller/tests/`). Each of A and B as above; the same for a component that is
   switched off, that is Failed, and that is Blocked because its sender is away; with three updates in a row; with a second
   update that only needs a live setting; and with a removal in place of the second update. In each: the change ends,
   `settled` answers, the newest settings are there, each object is disposed once, and only objects that were built.
2. **A**, and **B** with **C**.
3. **The same place from the other side:** look through each other path on which an object comes into the second place or
   leaves it while an exchange has not ended (a put-back, a stop and a shutdown in the middle, a failed creation of the
   newest object, a damaged old object). Name each one with what you read. Repair only what a test shows.
4. **The busy loop.** In A the controller runs without a pause while nothing can go on. By reading it is no wake-up: the
   switch says `Ready` and its object is gone, so `advance_exchange` launches a stop that exchanges nothing, and its end
   starts the next one. A graph that waits uses no processor, whatever brought it there: repair it too, with a test.
5. **A shutdown in an exchange** (seen, not explained): 4 of 1,528 shutdowns during an exchange failed after 60 s, while the
   configuration store was closing. Look for the cause with the tests of task 1, for at most 30 minutes, and report what you
   find. Do not repair it here.

You may change `controller/{switch, staged, build, launch}.rs`, one line of another file of the controller that your work
forces (name it), tests under `controller/tests/` and `lib/tests/management/`, and a line of `lib/AGENTS.md` that your
change makes untrue. Nothing else, no new public name, and never a model or a rules page.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
| `new-tests` | each new test 200 times with 16 at once (`repeat.py`) | 0 failed |
| `random-wide` | `stress.py` with 2 runs, 2 at once, 50 scripts, from the seeds 1000 to 1950 in steps of 50, for each of the seven graphs | no new finding |

Stop and report when you meet a choice that the rules do not settle. Stop after 120 minutes of work and report where you
are. The report: what was wrong in each case, what you changed, each new test with what it said before, what you read for
the tasks 3 to 5, what no test sees, and what you found and did not repair.
