# Rule G10, part 3: a host reads which sender a reader waits for

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vn/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Two engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=9 NEXTEST_TEST_THREADS=9` (half of the machine for your builds and your tests).
Your name for messages and labels is `g10c`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer of stage 6 (`s6-6b`) works in `lib/src/graph/engine/`, `lib/src/management/`,
  `lib/src/graph.rs` and `components/contracts/`. You change nothing there but the lines that reading the new
  field forces in `lib/src/graph/engine/controller/data_flow.rs`, and you name them in your report. Your
  files are `lib/src/lib_core/api.rs` and `api/`, `lib/src/status.rs`, `lib/AGENTS.md` (one sentence) and
  tests in `lib/tests/management/`.
- One engineer of stage 7 works in `graph-runner/`, one writes new tests under
  `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is
Running example: the source `orders` sends to `big-orders` and to the reaction `audit`. `audit` starts empty.

**Today.** `audit` is built and started before `orders` has an object. It takes its place at once. Then
`orders` is built. A new object begins its output again, so each reader that has a place loses it and restarts
completely (G6, B7). The first object of `orders` restarts `audit`, and `audit` had nothing to lose.

**The design** (G10, register line 104). A component that does not load from its inputs (B1, B3) takes its
place on them (A9) only when each of its senders has an object NOW. Until then it reads nothing, also from a
sender that runs, and the graph names the sender without an object (G7). A LATER new object of a sender that
lost its data still restarts its readers. The price: a reader of two senders waits until both have an object.

In `lib/spec/graph_flow.qnt`: `withoutAnObject`, `waitsForAnObject`, and the two actions `begin` and `finishLoad`
(part of `dataStep`). `graph_flow_logged.qnt` has the same two, `unit_flow.qnt` has `begin`. Four
invariants: I1 `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`, I2 `theFirstObjectOfASenderRestartsNoReader`, I3
`aWaitForAnObjectHasThatSenderAsItsCause`, I4 `theNoticeGoesOnAlsoDuringAWaitForAnObject`.

**This step makes** a host read the wait through DrasiLib (part 3 of 3). The flow core (part 1) and the
runner (part 2) follow G10 already, and both are in your copy.


## What is there

**DrasiLib, `lib/src/`**
- `audit` is `Running` during the wait. `component_state.qnt` needs no new state: a component can be Running
  before its producer is built (`witnessNoRunningBeforeItsProducer`), and G2 says the same.
- `lib_core/api/state.rs`, `graph_state`: `needs_fixing` names `orders` and its problem (say
  `CreationFailed`). Nothing says that `audit` waits for `orders`: a Running component has no `waiting_for`,
  `graph()` shows `ConnectionState::Connected`, and the component log says a wait only of a Blocked or unbuilt
  component.
- `lib_core/api.rs`: `info` makes `ComponentInfo` and reads `publication.flow.flow_of(&id)`. `DrasiLib::idle`
  is `Runner::idle` and a settled graph.

**What parts 1 and 2 gave you** (in your copy; you change neither `graph-flow/` nor `graph-runner/`)
- The flow core answers `Reason::SenderHasNoObject` to a reader that would take its place while a sender has
  no object. The runner takes that as a wait, not as an error, and `Runner::idle` returns during it.
- The runner names the cause for one component:
  `ComponentFlow::senders_without_an_object: Vec<ComponentId>` (`graph-runner/src/runner.rs`). It is empty when
  the component has its place, and for a reader that loads from its inputs. The hidden sender of notices is
  never in it. It is ALSO filled while the component is not Running or its switch is off: read it together
  with `doing`, and show the cause only for a component that is Running and waits to take its place.
- While a reader waits, its activity stays `Loading`, and `Event::Ready` comes when it has its place.
- The runner sends NO event when the wait begins, and none when one of several missing senders is built.
  You need none: the controller makes each of these moments itself (it gives the reader its object, and it
  gives a sender its object), so it reads the flow of the reader after those calls. That is where the two
  lines of the component log come from, once each. Do not poll, and add no task for it.
- The engineer of part 2 wrote: "This is from reading the code; no `lib/` test covers the wait." Your tests
  are the first that do.

## Tasks

**Part 3: `lib/`.** Files: `src/lib_core/api.rs`, `src/status.rs`, tests in `tests/management/`.
11. **A host reads the cause** (G7, I3): "`audit` waits for `orders`, which has no object", from the public
    API. `audit` stays Running, is in no `holds_back`, and the entry of `orders` in `needs_fixing` stays as it
    is (`startedHasNoCause`, P13). The answer goes when `orders` is built, without a request.
12. **`DrasiLib::idle()`** returns during the wait; its rustdoc says so.
13. **`lib/AGENTS.md`**, line of `graph_flow.qnt`: it has the sentence of `.overhaul/scratch/mc1/words.md`,
    without "(the code does not follow this yet)".

## Decided for you

- The rule and its price: G10 in `lib/spec/rules/computation-graph.md`, register line 104 (owner, 2026-12-30).
- "A component that has its place on `disk` keeps it. One that has none waits until each of its senders is
  built again (G10)" (LG4). "A sender that has only a staged object has no object yet (G10)" (UF3).
- Choice 35 kept the code as it was "until he answers". He has answered: the marked test becomes ordinary.
- **Where a host reads the cause** (choice 55 of `choices.md`): a field of its own on `ComponentInfo`, with
  the names of the senders that have no object, empty when the reader has its place; and one line of the
  component log when the wait begins and one when it ends. NOT `waiting_for`: `graph_state` and `runtime.rs`
  read it as "not started". NOT an entry of the reader in `needs_fixing`: a started component has none
  (`startedHasNoCause`, P13), and the entry of the sender already names the problem to fix.
- **The call site, before the code.** Write the call site first, as a host writes it, and put it at the top
  of your report in a block of its own: the line that reads the field for `audit`, what it prints while
  `orders` has no object, and what after. Name the field in the words of the rule ("waits for the object
  of"), as the other fields of `ComponentInfo` are named. `main` puts it on the page of call sites for the
  owner's review; a later change of the name is cheap, so do not wait for an answer.
- The component log is written when the wait begins and when it ends, once each, not at each `settle`.

## Not in this step

- A change of a model, a property or a rule. If the code cannot follow one, stop and tell `main`.
- A change in `graph-flow/` or `graph-runner/`. If part 2 lacks something, stop that task and tell `main`.
- A new state, a new `ConnectionState` or a new reason of `DependencyWait`: `audit` is Running and connected.
- The page `lib/spec/overhaul/call-sites.md` and the documents for people: `main` and the owner.

## Tests

In `lib/tests/management/flow_at_a_component.rs` (T11, T12) and `idle.rs` (T13), with scripted components.
`orders` gets no object by `fail_next(Hook::Initialize, Error::permanent(..))`; `retry_component` builds it:
- T11 `g10_g7_a_host_reads_which_sender_a_reader_waits_for`: `audit` Running, the cause is `orders`; after the
  retry the cause is gone, the next order arrives, and `audit` had one `start` (I3).
- T12 `g10_a_reader_of_two_sources_reads_nothing_until_both_are_built` (I1).
- T13 `g10_idle_returns_while_a_reader_waits_for_its_sender`.
Comparison with the models: `lib/spec/conformance.py` sees nothing of this step: it judges changes of
published states only, and this step makes no new change. Run it once at the end all the same.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label g10c-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/g10c/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

First the call site, in a block of its own. Then what you built for each task, in one line each, and the two lines of the component log as a host reads them. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 120 minutes.
