# Start here: taking over the overhaul of drasi-lib

Written on 2026-12-31 by the primary agent of the first machine, for the primary agent that goes on with
the work on another machine. It says where the work stands, what to read, and what to do next. It holds no
open decision: a decision is asked of the owner in the conversation, and open work is in `plan.md`.

You are the **primary agent**. You pick the next step, write its brief, give it to a worker (an Opus
subagent), check what comes back, and keep `plan.md` and `status.md` true. You write no Rust yourself
(`plan.md`, section 3.1).

## 1. Read these, in this order, before you change anything

| File | Why |
|---|---|
| `AGENTS.md` (the root) | The repository, its gates, and the rule "Design models come first" |
| `lib/spec/AGENTS.md` | How to work with the models. Its part "Integrity" binds you and every worker |
| `lib/spec/README.md` | The ten design models, their status, the tools and how to run the checks |
| `lib/spec/rules/computation-graph.md` | The whole design of the graph in words, on one page: the plumbing, the flow, and the two together. Each rule has a number (P9, G6, C5) that the models, the tests and the briefs use |
| `lib/spec/rules/drasilib-as-a-unit.md` | DrasiLib as a host program sees it: a change as a definition, best effort and all-or-nothing, a put-back |
| `lib/spec/rules/decisions.md` | Every decision of the owner, in his words (Part 1). Part 2 lists what was replaced: never propose it again. Part 3 is the agent's own additions, which are not his words |
| `lib/spec/overhaul/plan.md` | The plan. Sections 2 to 5 are the method (how workers work, how the machine is watched, how the models judge the code). Section 6 is the stages. It lists only open work |
| `lib/spec/overhaul/status.md` | One row for each step that was started: where it is and what it found |
| `lib/spec/overhaul/choices.md` | Each question that the agent decided from the models and the owner's rules. The owner reviews them at Gate A |
| `lib/spec/overhaul/call-sites.md` | The agreed API and form of the configuration, with the examples that the tests compile. Section 9 holds the questions for the owner that are still open |
| `lib/AGENTS.md` | What the code of `lib/` does today, rule by rule, and which model defines what |

How the pieces fit: a rule of the page has a number. A model (`lib/spec/*.qnt`) states the rule so that a
checker can test it. A test of the code is named after the rule (`p9_…`, `u4_…`), and
`python3 lib/spec/overhaul/rule_tests.py` counts which rules have a test. `python3 lib/spec/conformance.py`
compares every change of state that the tests make with the table of the model.

## 2. The rules that are easy to break

- **The model comes first.** A change of behaviour that a model defines starts with the owner's yes, then
  the model, then its checks, then the code. A change of a model, a property, a rule of the page, or of how
  a check judges, is the owner's alone. His yes so far covers what Part 1 of `decisions.md` holds, and
  nothing else.
- **Never hide a failure.** No weaker property, no smaller instance, no changed expectation, no new line in
  `lifecycle_differences.tsv`. A check that runs out of time is not a pass and not a failure: say so.
- **An intermittent test failure is a bug.** Never retry it. Run the test alone 100 times with
  `--failure-output final` to get its text.
- **No plugin is moved before Gate A**: the owner's thorough review that DrasiLib works correctly and that
  the API and the form of the configuration are right (`decisions.md`, line 102). No adapter for the old
  plugin model, no backward compatibility, no migration.
- **The owner decided the main points of the public API** (`decisions.md`, line 108): every change goes
  through a definition, start, stop and retry are operations, no public component handle, named shortcuts,
  a direct `watch()`, snapshots, the results view. To change one of them needs his yes.
- **Commit or push only on the owner's word.** Never force a push.
- **Do not edit the documents for people** (developer guide, technical reference, maintainers guide,
  READMEs outside `lib/spec`). Keep every `AGENTS.md` and `lib/spec/README.md` true.
- **One writer for a file.** Two workers never change the same file at the same time. A brief names its
  files, and a file outside the list is a finding.
- **A worker's report is not proof.** Run the checks yourself before you accept a step.
- **Ask the owner in plain words.** One running example (`orders` sends to `big-orders`, which sends to
  `email`; `left` and `right` feed `joined`; `audit` is a slow reader; `disk` is the store), lettered
  choices, your recommendation first. Never refer to a question only by its number. Keep reports short:
  decisions first.

## 3. Where the code stands

The tree holds every step that `status.md` calls "merged into this tree", up to merge 90.

Checked on 2026-12-31 at 10:31, on a copy with exactly this code:
`3813 tests run: 3813 passed, 29 skipped` (the crates `drasi-lib`, `drasi-graph-flow`, `drasi-graph-runner`,
`drasi-contracts`, the scripted components, the test graph and the query component), clippy with no
warning, the doc tests, and `56660 state changes from 1082 tests: 29 kinds in the model, 0 known differences, 0 not allowed; passed` from `conformance.py`. `112 rules: 112 with a test, 0 without`.

Not verified, or known to be wrong:

1. **One random run fails 1 to 4 times in 20**: the random runs of the test graph from seed 217 fail at
   seed 231 (`g7_s3_c2_random_runs_of_curbside_pickup`, in `components/test-graph/tests/random_runs/`).
   Nobody knows yet whether the graph or the check is wrong. See part 5, step 1.
   **A second one failed in the one longer run that was made after merge 90**: seed 252, in two graphs
   (`g7_s3_c2_random_runs_of_high_risk_containers` and `c5_random_runs_with_a_window`), with "P8 does not
   hold: a retry of the kept `high-risk-containers` calls nothing": the kit sends a retry for a component
   whose removal it takes as kept, and DrasiLib refuses it with `NotNeeded`, because the component is
   Stopped. The check came with management step A. Nobody knows yet whether the kit or the graph is
   wrong. The random runs with the usual seeds, which are part of the tests, pass.
   More random runs fail for causes that nobody looked for: with the seeds 1000 to 1399, nine seeds fail
   (Building Comfort 1220; High Risk 1010; Queries 1079 and 1256; with a window 1010, 1044, 1142, 1145
   and 1157), on the code before the last merges too. And
   `findings::p5_a_start_while_the_sender_leaves_ends_in_blocked` failed once.
   Also: 18 tests of the replay of the unit model are ignored, and each fails for a known difference
   between the model and DrasiLib (`reports/replay-2-report.md`); some of them pass since merge 90
   (part 5, step 5).
2. **One model check fails** on the model text that is in this tree:
   `unit_change.qnt`, instance `unit_change_damaged_blocked`, invariant `theBoundHoldsNothingBack`
   (the checker found a state that breaks it after 6.4 million states). The property says that the
   bound `MAX_REQUESTS` of an instance never holds a request back. The instance is new: it came with
   the model change for decision 106 and has `MAX_REQUESTS = 7`. So the likely cause is a bound that is
   too small, and not a fault of the design. This is a reading of the text, not proven: the trace was
   not read. See part 5, step 2.
3. **The model checks were not all run** on this model text. Done, each as expected: `component_state.qnt` 391 of 391,
   `drasilib_unit.qnt` 326 of 326, `dependency_wait.qnt` 46 of 46, `graph_topology.qnt` 104 of 104,
   `graph_flow_logged.qnt` 61 of 61, `tutorial_graphs.qnt` 14 of 14; `unit_change.qnt` 159 of 160 (point 2); and
   `unit_flow.qnt` 69 of 70, where the one left (`unit_flow_chain`, `allTheRulesHold`) ran out of time after
   15 minutes with no verdict, in a run that had three processors. On the text from before the last model change: `mcg.qnt`
   86 of 86, `lcg.qnt` 39 of 39, `graph_flow.qnt` 102 of 103, where the one left
   (`graph_flow_diamond_remove_stops`, `everyStopReturns`) ran out of time after one hour with no verdict.
   Not run to their end on this text: `graph_flow`, `mcg`, `lcg`. `mutants.py` was not run for `component_state`,
   `unit_change`, `mcg` and `lcg` after their last change.
4. **The models do not hold decision 107 yet** (four answers on requests for one component and on a
   put-back). The rules pages say it; the models and, for one answer, the code do not. `rules.py --check`
   does not see this. See part 5, step 3.
5. **The full gates of the repository were not run** on this tree (`make test` fails by design until the
   Host SDK is back in the build at stage 9: root `AGENTS.md`). Run the gates for each crate, as
   `plan.md` says.
6. The crates that depend on `drasi-lib` (Host SDK, the plugins, the examples) are out of the build until
   their stage. Drasi Server is ported by another agent: do not touch it.

## 4. Work that was running

None. Every step that the first machine started is in this tree, and `status.md` says for each one what
it found. A brief names folders of the first machine (`<work>/.overhaul/trees/…`, a build folder, a
number of jobs): when you use a brief as a pattern, replace those with your own, and give each worker a
git worktree.

## 5. What to do next, in this order

1. **Find the cause of the random run that fails** (part 3, point 1). The finding is "S3, S5, G9:
   `dashboard` was too slow, nobody started it: Some(Stopped)", and once "P4, G2: no line named it, and
   it is Some(Failed)". The shortest script that the engineer found: stop `delay`; push three rows at
   `retail-ops` at once; stop `dashboard`; rest; a live change of `dashboard`. First run it on the code
   from before the third engine repair (the commit history has it only as one commit, so compare by
   reading), then decide whether the graph or the check of the kit is wrong. Run it 20 times:
   `DRASI_RANDOM_SEED=231 DRASI_RANDOM_SCRIPTS=1 cargo nextest run -p drasi-test-graph --test random_runs
   -E 'test(g7_s3_c2_random_runs_of_curbside_pickup)'` (the head of `random_runs/main.rs` says how a
   seed, a number of scripts and a number of lines are given).
   Then the same for seed 252:
   `DRASI_RANDOM_SEED=252 DRASI_RANDOM_SCRIPTS=1 DRASI_RANDOM_LINES=60 cargo test --locked -p
   drasi-test-graph --test random_runs g7_s3_c2_random_runs_of_high_risk_containers -- --exact --nocapture`.
2. **Find the cause of the failing model check** (part 3, point 2):
   `python3 lib/spec/check.py --filter theBoundHoldsNothingBack --verbose` gives the trace. Decide whether
   the model, the property or the instance is wrong, and report it with the trace. The instance came with
   the model change for decision 106 (a component at rest can become Failed directly). If the trace shows
   only that the seven requests are used up before the last stop or removal, give the instance a larger
   bound (a larger instance is a stronger check, never a weaker one) and run its three checks again.
   Any other fix of a property or of the model needs the owner's yes.
3. **Decision 107 in the models, then in the code.** The brief is `briefs/model-decision-107.md`. After
   the models: the code for the second answer (a request for what is already so is answered with success
   and calls no hook). Today `DrasiLib::start_component` and `stop_component` (`lib/src/lib_core/api.rs`)
   and `HandleRequest::validate` (`controller/handle_requests.rs`) refuse with `Fix::NotNeeded`, and some
   tests assert that refusal.
4. **Run the model checks that are open** (part 3, point 3): `python3 lib/spec/check.py` for each model,
   one run of the model checker at a time, then the one long check alone with a longer time limit
   (`--filter graph_flow_diamond_remove_stops --timeout 14400`), the same for `--filter unit_flow_chain`, then
   `mutants.py` for the four models. A check that runs out of time is no pass and no failure.
5. **Then, in the order of `plan.md`, section 6:**
   - take the rows D1, D2, D5 and D6 and the `#[ignore]` of their tests off the replay of the unit model
     (`lib/tests/management/unit_replay/left_out.rs`): the fourth engine repair, part a, repaired them,
     and its engineer saw the five `u1_` tests pass (`reports/management-a-and-engine-4a.md`);
   - the eight repairs that the replay of the unit model found (`reports/replay-2-report.md`), each with
     its ignored test; the two points of that report in which the models differ go to the owner first;
   - the fourth engine repair, part b (the put-back that builds anew, and the guard for Failed at rest):
     the draft is `briefs/drafts/plan-8-2-repairs-engine-4.md`, and the four picks on it are in
     `choices.md`;
   - the third engine repair, part 2 (findings 16 and 21, in `Places::follow` of
     `controller/data_flow.rs`);
   - the replay of the unit model, part 3; management repairs, step C (what begins again);
   - stage 7: steps 16b and 16c (the changes of a logged graph; the row of 16a part 3 in `status.md`
     lists what is open for 16b), then 18 to 20;
   - stage 8: the proof on larger graphs, the first sweep for dead and duplicate code, and **Gate A**.
6. **Gate A is the owner's.** Before it, give him `choices.md`, section 9 of `call-sites.md` and the
   state of the checks, short and in plain words. Stages 9 to 12 (the plugin boundary, the plugins, the
   rest of the repository) start only after his go.

## 6. How the first machine worked, and what it learned

- Each worker worked in its own copy of the tree, and only the primary changed the main tree. On a
  machine with a clean checkout, use a git worktree for each worker and merge with git. Check a worker's
  result in its worktree (tests, clippy, `conformance.py`, the worker's new tests 20 times) before you
  merge it, and merge one step at a time.
- At most four workers that build at once on 18 processors, plus one check of the primary. Above that,
  every run slowed down.
- Run every build and test through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`
  and read its warnings (`plan.md`, section 4). Keep the labels fixed, so that the times compare.
- On macOS, build with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. With debug information
  cargo keeps every object file, a build folder reached 2.1 million files, and every compiler start
  became ten times slower. Count `target/debug/deps` now and then.
- If a build waits much longer than it works (wall time against processor time), the cause on macOS was
  the system's scan of new programs: the terminal or agent program must be in "Developer Tools" under
  Privacy and Security. Tell the owner at once; do not plan around a slow machine.
- The model checker (TLC, through `check.py`) uses every processor. Beside builds, limit it
  (`JAVA_TOOL_OPTIONS=-XX:ActiveProcessorCount=3`, `--jobs 2`) and run one `check.py` at a time. A full
  run of all models takes about an hour with all processors. Workers get the simulator (`quint run`)
  only.
- A brief must be true when the worker reads it: before it says that a name exists or what a model
  allows, look in the tree and read the model's action. Tell each worker to run only the tests that its
  change can reach, and to hand back the list of its changed files.
- When two merged steps meet, expect faults in the build and in behaviour: run the full tests after each
  merge. `lib/AGENTS.md`, `lib/tests/management/main.rs` and `deleted-tests.tsv` are changed by many
  steps and conflict often: merge them by hand, keeping both sides.
- `make check-code-names` reads only tracked files: mark a new file with `git add -N` before you run it.
- The tests of `graph-flow/` read the models and the rules page, so a model change and its code land in
  one commit.

## 7. What did not travel

The names `.overhaul/trees/…` and `.overhaul/scratch/…` in `status.md` and `choices.md` are folders of
the first machine (copies of the tree and logs of runs). They are not needed: every accepted step is in
this tree. The briefs, the surveys and the reviews came along, as `lib/spec/overhaul/briefs/`,
`surveys/` and `reports/`; in them `<work>` stands for the working folder of the first machine.
