# Stage 7, step 16c, part 1: what a host declares about a logged graph; and the kit for it

STEP 7-16c-1: a host that asks for a logged graph gets one clear answer at the door for each thing that a logged graph
cannot have. STEP 7-18: a test of a component author runs in a logged graph, with `.logged()` and `restart()`.

These are two steps, one after the other, in one copy. Each is accepted by itself. They run **beside** the six parts of
16b, so that the door can open as soon as the last of those is in. **Decided on 2027-01-01, 16:25: the door opens with STEP 7-18**,
because the tests of the kit need it and no host gets this branch before Gate A (`Check::graph` in
`lib/src/definition/compatibility.rs`, with `runs_a_logged_graph`). Part 2 (`stage-7-step-16c-2.md`) adds what `status()`
says of the store, and what happens when it fails.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run every
cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo
command at a time. A fault that you meet beside your tasks is one line in your report.

**Not your files**, because 16b and 8.2-name change them now: everything in `lib/src/graph/engine/controller/`, and
`graph-runner/`. If a task needs a line there, stop and say which.

## Read first

- `lib/spec/AGENTS.md`; the rules M1, L1, L2, L5, LG5, T2 and T4 in `lib/spec/rules/computation-graph.md`.
- `lib/spec/overhaul/call-sites.md`, sections 2.2, 4.2 and 4.6, and the questions 2 and 39 of section 9.
- `lib/spec/overhaul/choices.md`, "A logged graph with data (stage 7, step 16): eleven picks": the picks 4, 5, 9 and 10
  are your tasks 2 to 5.
- `lib/src/definition/compile/whole_graph.rs`: what is checked today.

The example: a logged graph `orders` -> `big-orders` -> `email`, with `graph: { kind: logged, stateStore: disk }`.

## STEP 7-16c-1, the tasks

1. **An object of the program is refused** (L5). `email` is an object that the program hands over. DrasiLib cannot build
   it again, so after a crash nobody has it. So a logged graph refuses it at every door: the builder (`with_reaction(..)`
   with an object and its two twins), a request that adds one, and an all-or-nothing change that brings one. The answer
   says why, and what to do: hand over a function of the program, or a kind. Functions (`on_change(..)`,
   `with_component_fn`) work, because DrasiLib can call them again. One check, in one place, for all doors.
2. **The key `graph` of a running instance does not change** (pick 4; the owner has question 2). A full definition, a
   snapshot and a request of a host with another `kind`, `stateStore` or `stepsBehind` are refused as a merge is today
   (`not_as_stored`), with the same reason and for the same place. Today (read): a full definition is taken, and the
   graph ignores the choice. What a definition leaves out means what it means in `choice(..)`: a memory graph.
3. **A builder that names another kind than the kept configuration has is refused at the build** (pick 10), so no host
   gets a memory graph where it asked for a logged one. Today only `seed_outcome()` tells it. The answer names both.
4. **A logged graph needs an instance that keeps its configuration** (pick 5). With a configuration store in memory each
   start gives new IDs, and the first write would erase the whole log. The build refuses it, with the reason. What counts
   is the answer of the store (`ConfigurationStore::is_persistent`).
5. **The store entry of the log stays while the graph is logged** (pick 9, T4). A definition or a request that takes
   `disk` away is refused, as a change of it is. That `disk` is *absent* in the program stays a wait, as for any part (T2).
6. **The four removed keys name `graph`**: `publication`, `admission`, `delivery` and `recovery` of a component
   (`WHOLE_GRAPH` in `components/contracts/src/definition/removed.rs`, and the comment above it goes).

`preview` and `validate` give the same answers as `apply`. All the answers are of the form that the definition has for its
other faults: the place, what is wrong, and what to write.

**Tests.** A host is refused a logged graph, so the tests that need one are tests inside the crate, with the permission
`runs_a_logged_graph`. Put them into `lib/src/definition/compile/tests/whole_graph.rs` and
`lib/src/definition/compatibility/tests.rs` as far as they go; those that need an instance go into a file beside
`lib/src/management/runtime/tests/`.

| Test | What it shows |
|---|---|
| `l5_a_logged_graph_refuses_an_object` | each door, once |
| `m1_a_function_works_in_a_logged_graph` | `on_change` and `with_component_fn` |
| `m1_another_kind_for_a_running_graph_is_refused` | another kind, store and `stepsBehind`, each in a full definition; the same choice written again is taken |
| `m1_a_builder_with_another_kind_than_the_kept_one_is_refused` | both directions |
| `m1_a_logged_graph_needs_a_kept_configuration` | memory is refused, a kept store is taken |
| `t4_the_store_of_the_log_stays` | task 5 |
| `m1_the_removed_keys_name_graph` | task 6 |

**Done means:** fmt; clippy of `drasi-lib`, `drasi-contracts` and `drasi-test-graph` with `--all-targets -- -D warnings`;
`python3 ci/check_code_names.py`; `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-test-graph`; the
judged run `python3 lib/spec/conformance.py` once; each new or changed test 50 times with 16 at once (`repeat.py`).

90 minutes. Then stop and report, also when it is not finished.

## STEP 7-18, the kit

After the report of the first step, without waiting for its check.

A component author writes `TestGraph::of::<Counter>(settings).logged().await?`, lets it count to 5, calls
`graph.restart().await?`, and it goes on with 6. The words are agreed (`call-sites.md`, section 2.2): the example
`goes_on_counting_after_a_restart` and the block "Planned, with the logged graph".

1. `.logged()` on the builders of `TestGraph` (`of`, `from_yaml`): the graph gets `graph: { kind: logged, stateStore:
   disk }` with the scripted store `test.state-store/scripted` (step 17), which is the script `disk`. The configuration is
   in a store of the kit that outlives the instance and says that it is persistent (`lib/tests/support/kept_store.rs` is
   one).
2. `graph.restart()`: the instance ends and a new one begins on the same two stores. After `disk.crash_at_write(n)` and
   `crash_after_write(n)` the old one ends as in a crash, and `restart()` begins with what the store has. The recipe of
   the graph is kept, so it is built a second time with the same kinds and functions. What the test holds (`script`,
   `collected`, the clock) works on after it.
3. `.logged().steps_behind(n)`, if a test of the page needs it.
4. The tests of the kit itself, in `components/test-graph/tests/test_graph/`, and the block of the page that is marked
   "not compiled" gets its compiled twin.

**The door is closed for the kit too.** In your copy open it: in `Check::graph` a logged graph is taken, in one line that
your report names and that does not go into the commit. What you then meet because a part of 16b is not there, is no fault
of yours: write down the script and what happened, one line each, and go on. This list is worth much: it is the first
look at the logged graph through the public API.

**Done means** the same as above, for `drasi-test-graph`, with the door open. 120 minutes.

## The reports

What a host reads now at each door, in the words of the code; what changed, in lines without tests; each new test, and what
it said before; your decisions, each with its example; and one line for each thing that you found and left.
