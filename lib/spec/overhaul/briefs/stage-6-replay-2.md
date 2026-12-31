# Stage 6, the replay, part 2: the middle of a change, and the instance whose part waits

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wl/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs and for the simulator: never run more than 4 programs at once.
Your name for messages and labels is `s6-replay2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/management/`, `lib/src/lib_core/api.rs`, `lib/src/status.rs` and
  `lib/tests/support/kept_store.rs` (the keeping of the configuration). Change nothing there.
- One engineer works in the engine (`lib/src/graph/engine/`, `lib/src/graph/runtime.rs`, `lib/src/lib_core.rs`)
  and may change `components/scripted/` and `components/test-graph/`. Change nothing there. If the scripts of
  `drasi-scripted-components` lack something that you need, tell `main` first.
- Your files: `lib/tests/management/unit_replay.rs` (it may become `unit_replay.rs` beside a folder
  `unit_replay/`, never a `mod.rs`) and `lib/tests/management/unit_runs/`. Nothing else: no file of
  `lib/src/`, `graph-flow/` or `graph-runner/`, and no other test file.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short: "the driver" is `lib/tests/management/unit_replay.rs`, and "the script" is
`lib/tests/management/unit_runs/make_runs.py`.

## What this step is
Example: the source `orders` (component 0 of the model) and the reaction `email` (component 1). `email` is
built with a part, which in the code is the secret store `vault`. The host sends an all-or-nothing change of
`email` while `vault` is not there, so the change stays open. The host withdraws it, or its time limit ends
it, and `email` is as before.

**What is there.** Part 1. READ ITS BRIEF FIRST: `.overhaul/briefs/stage-6-replay-1.md`. Its tables (the
fields of the state, the actions and what makes them, the instances) and its rules for the driver hold for
you too. The script lets the simulator of Quint write runs of `lib/spec/drasilib_unit.qnt` as files. The
driver makes each step of a run on a real `DrasiLib`, through its public API and the scripted components, and
compares the two each time both are at rest. It has three instances (`best_effort`, `memory`,
`all_or_nothing`; 62 runs) and three tables: `LEFT_OUT` (a step that the driver cannot make yet: a run is
compared up to it), `DIFFERS` (a step that DrasiLib takes differently: each row has an ignored test) and
`ACTIONS`.

**Your tree has more than the tree of part 1**: the second step of the repairs in the engine. A failure stays
until its own way out. A component runs only while the instance runs, and a start request in an instance that
does not run is accepted and starts nothing (`Started::InstanceNotRunning`). A failed clean-up of a component
is no error of the change. A removal whose clean-up failed for good is kept until a retry. On your tree the
five tests of part 1 pass. Of its nine ignored tests,
`u1_a_retry_starts_nothing_in_an_instance_that_does_not_run` passes now, and the other eight fail as their
reasons say.

**This step** takes out of the driver what waited for that engine step, makes the order of the model inside
a change with the gates of the scripts, and adds the instance `wait` of the model. It repairs no difference:
`lib/src/` is not yours.

## Tasks
1. **What the engine step closed.**
   (a) Take the `#[ignore]` off `u1_a_retry_starts_nothing_in_an_instance_that_does_not_run` and take its row
   out of `DIFFERS` (`Left::ARetryWhileTheInstanceDoesNotRun`), so that the runs are compared through that step.
   (b) Three rows of `LEFT_OUT` have the reason "the second step of the repairs of the engine":
   `Left::ARemovalThatFails`, `Left::AStartWhileTheInstanceDoesNotRun` and
   `Left::AStartOfTheInstanceWithAFailedComponent`. Make each step in the driver and take its row away: a
   `remove` that fails (`fail_next` of `Hook::Dispose`) and `requestRemoveAgain` (`retry_component`); a start
   request while the instance does not run; a `start` of the instance while a component is Failed (the model
   leaves it Failed).
   (c) Where DrasiLib does not do what the model says at such a step or behind it: a row in `DIFFERS` and an
   ignored test, exactly as part 1 did it (task 9 of its brief). Never make a run pass by a mapping that hides
   a difference.
2. **The middle of a change.** The model takes one step at a time, and DrasiLib works on both components at
   once. So two rows of `LEFT_OUT` say "part 2 of the replay": `Left::AFailureAfterAPutBack` and
   `Left::APutBackThatMeetsAFailedComponent`. Make the order of the run with the gates of the scripts:
   `Script::hold` (`components/scripted/src/script.rs`) makes the next call of a hook wait at a `Gate`, and
   `Scripts::wait_for` waits until a call is recorded. Hold the hook of the component whose step the run has
   later, let the other go on, and open the gate when the run takes that step. Then take the two rows away.
   With the gates the driver also makes, in the order of the run, what comes while a change is prepared or
   applied: `fails`, a failing `stage`, `update` or `startComponent` of one component, and a `stop` or a
   `shutdown` of the instance, between the steps of the other. The comparison stays where it is: where the
   model and the code are both at rest, or both wait at the same step. A gate decides the order and nothing
   else. No sleep, and no wait for a length of time. A build cannot wait at a gate (it fails instead: read the
   comment of `Script::hold`), and the brief of part 1 says that no hook tells `beginApply`, `switch`,
   `discard` and `endChange` exactly. Where the order of a run cannot be made for such a reason, the run is
   compared up to that step, with a row that says why. Do not guess an order.
3. **The instance `wait`** (`drasilib_unit_wait` in the model: it allows "limit", "withdraw" and "part", and
   `USES` has `email`).
   (a) `withdraw` is `DrasiLib::withdraw` with the revision of the change. `timeLimit` is the time limit of
   the change on the paused clock. `lib/tests/management/unit_change.rs` does both: read it, and use nothing
   of it that is not public to your module.
   (b) The part. Decided: the part of `email` is the secret store `vault`, as in the tests of today
   (`unit_change.rs`: a setting `${secret:vault/key}`). No public call moves a part without a definition. So
   `partArrives` and `partLeaves` while no change is open are a definition that adds or removes `vault`. That
   definition takes a revision which the model does not count: the driver keeps the count of these revisions
   and compares the revision of DrasiLib less that count, and the table at the head of the driver ("where the
   code tells more than the model") gets a line for it. A run in which the part moves while a change is open
   is compared up to that step, with a row of `LEFT_OUT`: such a definition is refused with
   `ChangeInProgress`, and that is a point for the owner.
4. **Runs.** A run file for `wait`, and new run files for the three instances of part 1 where the steps of
   tasks 1 and 2 come (keep the seed in each file, as part 1 does). The test
   `u1_u6_the_runs_take_every_action_that_they_can` must then find `withdraw`, `timeLimit`, `partLeaves`,
   `partArrives` and `requestRemoveAgain` in a kept run. Then one campaign as part 1 made it (the seeds 0x100
   and 0x200, about 2,700 runs each, not kept as files): each difference that it shows gets its row and its
   ignored test.

## Decided for you
- The three rows that wait for the owner stay as they are: `Left::AStartAfterAFailedCreation`,
  `Left::ARequestThatIsAsItIsAlready` in `LEFT_OUT`, and `Left::APutBackAfterAFailedCreation` in `DIFFERS`.
  `Left::ANoToTheQuestion` stays too.
- The other seven rows of `DIFFERS` stay with their tests: their repairs are steps of their own.
- A new ignored test is named after its rule (`u1_` to `u8_`), with the reason `DrasiLib differs: …`, and it
  must fail for that reason: at the end run all ignored tests once (`--run-ignored all`) and say for each
  whether it fails or passes.
- "Never close a difference by changing the model to say what the code does" (plan, 5.4).
- The script copies the model to a temporary folder. It changes no file under `lib/spec/`.

## Not in this step
- The instances `store` and `snapshots`, and an object of the program: part 3. They need
  `lib/tests/support/kept_store.rs`, which another engineer changes now.
- A repair of a difference, a change of a model or of a rules page, data in the graph, `Blocked`, owners,
  words of a request.

## Tests
- `u5_u6_runs_of_wait`: a change that waits for a part stays open, a withdrawal or its time limit puts it
  back as a revision of its own, and the component is as before (rules 33, 34 and 52 to 58 of
  `lib/spec/rules/drasilib-as-a-unit.md`; read them and name the properties of the model in the test's
  comment).
- The five tests of part 1, with the new runs, and the two tests of the driver's tables.
- One ignored test for each new kind of difference.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` (the script COPIES the model to
  a temporary folder). Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-replay2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-replay2/`. While you work use `cargo check --locked -p drasi-lib --test management` and
  `cargo nextest run --locked -p drasi-lib --test management -E 'test(/unit_replay/)'`. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The tests of the driver 10 times in a row: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/unit_replay/)' --stress-count 10`.

## Report (final message, at most 30 lines)

First: how many runs and steps each file has, how many steps were compared, and the count for each row of `LEFT_OUT` and `DIFFERS`. Then EACH DIFFERENCE between the model and the code that is new: the run and the step, the state of the model, the state of DrasiLib, the action of the model that says it, and what you think it is (a defect of the code, a defect of the mapping, or two models that differ). Then which orders the gates could make and which not. Then each ignored test, with "fails" or "passes". Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 240 minutes.
