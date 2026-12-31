# Rule G10, part 4: a sender whose object is gone and whose data stays has no object

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vt/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Four engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `g10d`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s6-6cr` works in `graph-runner/` and `graph-flow/` at the same time: a new file
  `graph-runner/src/world/exchange.rs`, two methods of `Runner` in `runner.rs`, one `mod` line, an entry of
  `Observed`, rows of the table in `lib.rs`, and tests in `graph-runner/tests/runner/changes.rs`. So add
  your method of `Runner` right after `object_gone`, your row of the table as a new line, and put your tests
  in your own file. Do not reformat or reorder in those files.
- `s6-13` works in `lib/src/management/`, `components/contracts/` and `lib/tests/management/`
  (`drasilib_unit.rs` and others). In `lib/` you change `ctl/data_flow.rs` (one arm), and the two test
  files that this brief names.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short names: `gr/` is `graph-runner/src/`, `ctl/` is `lib/src/graph/engine/controller/`. G6, G10 and so on
are rules of `lib/spec/rules/computation-graph.md`.

## What this step is

Example: the sources `orders` and `returns` feed `both`, a memory graph; `both` does not load from its
inputs. Rule G10: a component that does not load its starting data from its inputs takes its place on them
only when each of its senders has an object NOW. Until then it reads nothing, and a host reads whom it
waits for (`ComponentInfo::waits_for_the_object_of`).
**The gap.** A change gives `returns` another identity provider. Its object cannot be built beside the old
one, so the old object is disposed first and the new one is built after. The type answered that it keeps
its data (G6), so the data stays for the new object. Now the build of the new object fails. `returns` has no
object, but the graph still counts one: when `orders` begins again, `both` takes its place at once, the
field is empty and the log has no line. No record is lost. G10 does not hold.
**The cause.** `Wired::disposed` (`ctl/data_flow.rs`) returns early for `Leaves::ItsData`, with the comment
"The runner exchanges the two when the next one is built (G6)". The runner is never told that the object is
gone, because in a memory graph the data belongs to the object: `World::has_data` (`gr/world.rs`) is
`node.object.is_some()`, and `built(.., true)` goes on from the object that the node still has.
**This step**: the runner gets one word, "the object is gone, and its data stays for the next one", and
DrasiLib says it. One test is ignored for exactly this and passes after the step.

## What is there

- `gr/world.rs`: `World::loses_its_object` is "the one place that says" that an object is gone and the data
  stays; in a memory graph it clears `node.object`, so nothing stays. `World::object_gone` and `leaves` are
  the two calls of today. `World::built(at, role, keeps_data)` refuses `NoDataToKeep` in a memory graph
  when the node has no object. `World::has_data`: see above.
- `graph-flow/src/graph_flow.rs`: `GraphFlow::senders_without_an_object` and `require_objects` (G10) ask
  `has_object`, which is true while the joint has an object. `begin` and `finish_load` refuse with
  `Reason::SenderHasNoObject`.
- `gr/world/edges.rs`, `World::takes_its_place`: the one way of a reader to its place; a refusal for a sender
  without an object leaves `NotYet::SenderHasNoObject` on the node. `gr/world.rs`,
  `World::senders_without_an_object`, fills `ComponentFlow::senders_without_an_object` for a host.
- No model has this case: in `graph_flow.qnt` (a memory graph) an object that is gone takes its data with
  it (`released`), and `unit_flow.qnt` keeps data only at a switch (`KEEPS`). So the flow core gets NO new
  state and no new action for it. The runner knows what the flow core does not.
- `ctl/data_flow.rs`: `Wired::disposed(leaves)`; `Link::gives_up_the_data(of)` calls `Runner::object_gone`
  when the graph gives up the data that waited (`ctl/launch.rs`, `ctl/reconcile/waits.rs`).
- `lib/tests/management/flow_at_a_component.rs`:
  `g10_g6_a_reader_waits_for_a_sender_whose_data_stays`, with
  `#[ignore = "G10: a sender whose object is gone and whose data stays counts as having an object ..."]`.

## Tasks

The names are proposals. **The call site comes first** in your report: the arm of `Wired::disposed` as you
wrote it.

1. **The word of the runner.** `Runner::object_gone_data_stays(id, object)`: the object is disposed, the
   component stays in the graph, and its data waits for the next object. Same refusals as `object_gone`
   (work that goes on, not its object). In a logged graph it is `object_gone`: the data is the graph's
   there (LG2), and nothing else changes. In a memory graph, after it:
   - the component has no object for a host and for G10: `ComponentFlow::senders_without_an_object` of each
     reader that has not its place names it, and such a reader does not take its place
     (`NotYet::SenderHasNoObject`), also when its other senders have an object;
   - a reader that HAS its place keeps it, and what the component had sent stays for it (G5, G6);
   - `built(.., true)` goes on with the data, exactly as today; `built(.., false)` begins again;
   - `object_gone` for it gives the data up, as `Link::gives_up_the_data` asks today; `leaves` as today;
   - a start request for it is refused as for a component without an object;
   - the error of a lost place: as `loses_its_object` has it for a memory graph today (G5).
   The flow core is not changed: the runner keeps this in its own node and asks it before the flow.
2. **A reader goes on by itself** when the sender is built again, with kept data too: it takes its place
   with no call for it, as after the first object of a sender (G10).
3. **DrasiLib says the word**: the arm of `Wired::disposed` for `Leaves::ItsData`. Read what the mailbox
   and `HeldObject` need there; a second call after a store that did not close must still be right (the
   comment in `disposed`: "the runner takes the end of an object only once").
4. **The ignored test passes**: take its `#[ignore]` away. Change nothing else in it.
5. **The texts**: the table of the calls in `gr/lib.rs` gets the word as a new row; the comment of
   `loses_its_object` and of `Wired::disposed` say what is true now.

## Decided for you

- **The runner, not the flow core, knows this state**, because the memory model has none for it. Add no
  field to `graph-flow/`. If the runner cannot hold G10 without a change there, stop and tell `main` what
  is missing, with the smallest case.
- **A new call, and `object_gone` keeps its form**: another engineer edits tests of the runner now, and
  every test that calls `object_gone` would change.
- **The price is the price of G10**: `both` waits for as long as `returns` cannot be built. A host reads why
  in the list of what needs fixing, and the retry of `returns` ends it.

## Not in this step

A change of `graph-flow/`. A logged graph beyond "same as `object_gone`". The switch (`built_with`,
`prepares`) of another engineer. Any change of a model, a property or a rule.

## Tests

New file `graph-runner/tests/runner/data_stays.rs` (one `mod` line in `tests/runner/main.rs`), each also
replayed on the flow core where the tests beside it are:
- `g10_a_reader_waits_for_a_sender_whose_object_is_gone_and_whose_data_stays`: two senders, one gone with
  its data; the reader is named the sender, reads nothing, and takes its place when the sender is built.
- `g6_the_next_object_goes_on_with_the_data_that_stayed`: the numbers go on, and a reader that had its
  place gets the next record after the last one it had.
- `g5_g6_a_reader_that_has_its_place_keeps_it_while_the_data_waits`.
- `g6_the_data_that_waited_is_given_up`: `object_gone` after the word; then `built(.., true)` is refused
  with `NoDataToKeep`, and `built(.., false)` begins again.
- `lg2_in_a_logged_graph_the_word_is_the_end_of_an_object`: same rows and same events as `object_gone`.
- `g10_the_word_is_refused_as_the_end_of_an_object_is`: work that goes on; not its object; twice.
In `lib/`: the test of task 4, and `g10_g6_a_wait_for_a_sender_whose_data_stays_is_in_the_log` in
`lib/tests/management/component_log.rs` (the two lines of the component log for this wait).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label g10d-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/g10d/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -p drasi-lib -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-graph-runner -p drasi-lib -E 'test(/data_stays/) | test(/whose_data_stays/)' --stress-count 20`.

## Report (final message, at most 30 lines)

The call site first: the arm of `Wired::disposed`. The final name and signature of the word, with every refusal. Where the runner keeps the state and where it is asked (each place, one line). How a reader is made to go on when the sender is built again. What you did for a second call of `disposed` after a store that did not close. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 120 minutes.
