# Start here: taking over the overhaul of drasi-lib

Written on 2026-12-31 by the primary agent of the first machine, and kept true since then by the primary
agent of the second one. It is for the primary agent that goes on with the work. It says where the work
stands, what to read, and what to do next. It holds no open decision: a decision is asked of the owner in the
conversation, and open work is in `plan.md`.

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
| `lib/spec/overhaul/later.md` | What is known and not repaired, one line each, for the owner at Gate A |
| `lib/spec/overhaul/choices.md` | Each question that the agent decided from the models and the owner's rules. The owner reviews them at Gate A |
| `lib/spec/overhaul/call-sites.md` | The agreed API and form of the configuration, with the examples that the tests compile. Section 9 holds the questions for the owner that are still open |
| `lib/AGENTS.md` | What the code of `lib/` does today, rule by rule, and which model defines what |

How the pieces fit: a rule of the page has a number. A model (`lib/spec/*.qnt`) states the rule so that a
checker can test it. A test of the code is named after the rule (`p9_…`, `u4_…`), and
`python3 lib/spec/overhaul/rule_tests.py` counts which rules have a test. `python3 lib/spec/conformance.py`
compares every change of state that the tests make with the table of the model.

## 2. The rules that are easy to break

- **Stay on the plan.** The owner on 2027-01-01: "stay focused on the planned implementation and do not let agents go off
  down obscure rabit holes that are not majorly related to the plan". So:
  - A fault that somebody finds beside his step is repaired only if the step causes it or cannot work with it, or if it
    breaks ordinary use (one rare thing at most, not three at once) and costs under half an hour. Everything else is one
    line in `later.md`: no test, no search for the cause, no step of its own.
  - A review has one round and one look at the corrections. A reviewer asks whether the step does what it says and breaks
    nothing that worked.
  - An engineer stops at the time of his brief and reports. Nobody tries more forms, grids or instances than the brief
    asks for.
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
- **The owner's word on commits** (2026-12-31): each accepted step is one commit, signed off (`git commit -s`), and is
  pushed to `main-cg`. Nothing else is committed or pushed without his word. Never force a push. A push to `main-cg`
  starts `.github/workflows/publish-cg-plugins.yml`, which builds the plugins for about 17 minutes and publishes them
  with the tag `drasi-cg`: push the commits that are ready together.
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

The tree holds every step that `status.md` calls "merged into this tree", up to merge 90, and the steps of the
second machine that `status.md` calls done. Those are committed. A step that runs is only in the checkout.

The last numbers of a check are in `status.md`, in the row of each step. Since the step 8.2-answers every step was
checked with the judged tests of `drasi-lib` and the test graph (`conformance.py`: 0 known differences, 0 not allowed),
once alone and twice with 30 tests at once.

Not verified, or known to be wrong:

1. **Three tests depend on the load of the machine** and on nothing else that is known: a limit of 100 ms in a test of the
   unit model, a test of speed with 40 components, and a count of builds (`briefs/plan-8-2-unsteady-2.md`). A failure of
   any other test is new. What else is known and not repaired is in `later.md`.
2. **The random runs end at findings that are known**, each with its number: 26, 31, 32, 33 and 34 have a step that
   repairs them (`briefs/plan-8-2-name-waits.md`, part 2a, and `briefs/plan-8-2-repairs-engine-4b.md`). Two seeds are a
   fault of the kit (1422, 1733: `briefs/plan-8-2-wider.md`, part 2).
3. **An all-or-nothing change can end as applied while a component has its old settings still**, and four smaller
   points (`briefs/plan-8-2-late-settings.md`).
4. **Eleven tests of the replay of the unit model fail for a difference between the model and DrasiLib**
   (`reports/replay-2-report.md`). Seven of the 18 that are ignored pass since merge 90, and their rows can go.
5. **The model checks.** The text of decision 107 is in `lib/spec`. The text of the decisions 109 to 111 is being made
   (part 5, step 2), and it changes `component_state.qnt`, `drasilib_unit.qnt` and the joins once more.
   - On the text of decision 107, each as expected: `drasilib_unit.qnt` 371 of 371 with its broken-rule tests (76 of 76),
     `unit_flow_chain` 4 of 4, and the 32 other instances of `graph_flow`, `graph_flow_logged`, `unit_change`, `unit_flow`
     and `tutorial_graphs` in which nothing is removed (309 checks). `mcg.qnt` 86 of 86, `lcg.qnt` 39 of 39 and
     `graph_topology.qnt` 104 of 104 do not import a changed model, so their results stand, and so do the broken-rule
     tests of `mcg` (55 of 55) and `lcg` (16 of 16).
   - Not run since decision 107: `component_state`, `dependency_wait` and each instance with a removal. They run on the
     text of the decisions 109 to 111. On the text before decision 107 they were as expected, apart from one check that
     ran out of time with no verdict (`graph_flow_diamond_remove_stops`, `everyStopReturns`).
6. **The code does not hold two decisions yet**: 107 in its second answer (a request for what is already so succeeds), and
   109 (a request says how its change stops components). See part 5, steps 3 and 4. The third answer of 107 was replaced
   by 110. The code does 110 and 111 already, apart from one case each (`briefs/plan-8-2-repairs-engine-4b.md`, tasks 2 and 8).
7. **The full gates of the repository were not run** on this tree (`make test` fails by design until the
   Host SDK is back in the build at stage 9: root `AGENTS.md`). Run the gates for each crate, as
   `plan.md` says.
8. The crates that depend on `drasi-lib` (Host SDK, the plugins, the examples) are out of the build until
   their stage. Drasi Server is ported by another agent: do not touch it.

## 4. Work that is running

`status.md` has a row for each step that was started, and says which one is running now. A worker that ended with
its session has left its changes in the one checkout: read `git status` and the diff first.

**Several lines of work, since 2026-12-31, 22:35.** The owner: "you may use worktrees or clones. but you need to keep a close
eye on the disk space because my experience shows you allow hundreds of GB of crap to fill the disk and then it runs out."
So there are more working copies, worktrees with no branch of their own, and each copy has one writer at a time:
- *Line A* is the checkout, and the lines *B*, *C*, *D* and so on are the other copies. `status.md` says which step is in
  which line now. Steps that change the same files come one after the other in one line. Where two lines meet in a file,
  each engineer changes only the lines that he needs, and moves and renames nothing, because the texts are merged.
- *Line V* belongs to the primary: a step is put there on top of the newest commit and checked, while its engineer goes on.
The primary checks a step in the copy of its engineer, takes a snapshot of its files for the reviewer, and commits the
snapshot with `commit_step.py`, which touches no working file. `advance_copy.py` then brings the commit into the checkout
and into the other copies: it keeps what is changed there, merges what both changed, and changes nothing at a conflict.
Measured: two engineers and the model checker keep the 10 processors about half busy, because a worker reads and writes
most of the time. Five engineers, the model checker and two readers who simulate models fill them, and then a test run
takes up to eight times as long (the judged run 434 s and not 50 s, at a load of 95). So five lines are the most, and
`timed.py` gives a note and no warning while the machine is full. Spotlight indexes the build folders, unless the name of the folder ends in `.noindex`; a build folder
can be renamed without building anything again.

**A full machine and the renames.** On this Mac each rename of a file takes one second, and not 10 ms, while programs of
the normal class keep all ten processors busy. It happens in every folder, also on a disk in memory, and the priority
(`nice`) changes nothing. Cargo and the stores of the tests rename all the time. So builds worked for a tenth of their
time and waited for the rest, and a test over RocksDB missed the 5 s of a `stop` in 8 of 200 runs. The cure is the class
`utility` of macOS (`taskpolicy -c utility <command>`): work of this class can fill the machine, and a rename stays
fast. `timed.py`, `repeat.py` and `stress.py` start their commands so, and the children inherit it. Start every long
loop and every model check with one of them, and use no `nice`. Measured on 2027-01-01: with 24 computing programs more,
44 to 100 of 100 renames took longer than half a second, and 0 to 10 of 100 with the same programs in that class.

**The disk.** `disk.py` beside this page watches the build folders of all lines (`--watch`): at most 80 GB together with seven
copies, and at least 300 GB free. It deletes the caches of the compiler that no build uses any more, which is what fills a build
folder: each other selection of packages makes one more variant of every crate. So use one selection for all test runs,
`-p drasi-lib -p drasi-test-graph`, and narrow it with `-E`. When a line is done, its copy goes with its build folder.

A brief of the first machine names its folders (`<work>/.overhaul/trees/…`, a build folder, a number of jobs). When
you use one as a pattern, take the head of a brief of the second machine (`briefs/plan-8-2-*.md`).

A brief of the second machine has two placeholders, and the primary gives a worker both when he starts him:
`<checkout>` is the folder `drasi-core`, and `<files>` is the session folder of the primary, with `overhaul-env.sh`.
Every shell command reads that file first. It sets `JAVA_HOME`, `QUINT` (the program Quint 0.35.0), the folder of the
timings (`DRASI_OVERHAUL_LOG_DIR`), one build folder for all (`CARGO_TARGET_DIR=<checkout>/target/overhaul`) and builds
without debug information (`CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`). `repeat.py` (one test some hundred
times, several at once) and `stress.py` (one seed of the random runs) are beside this page.

## 5. What to do next, in this order

`status.md` has the state of each. What is not in this list is in `later.md`.

1. **What is built goes in:** 8.2-engine-3b, 8.2-quick-updates with `answer::of`, 6-C1, 8.2-erase, `gauges` of 8.6, and the
   text of the models for the decisions 109 to 111 (`briefs/model-decision-109.md`), after one run of the model checker on
   the instances that changed. Five tests of `drasi-graph-flow` read the models, so that text and step 109-flow
   (`briefs/decision-109-flow.md`) are one commit. The owner's yes for the comments of the models is there
   (`briefs/model-headers.md`).
2. **8.2-name, part 2a** (`briefs/plan-8-2-name-waits.md`, task 6), four points: an accepted change is never lost, and a
   component that comes back under its ID has the accepted settings, its switch, and a way on when its `dispose` has begun.
3. **The logged graph, stage 7**: 16b in five parts, then 16c, 18, 19, 20. Of 16b, part 1 is in work; part 3
   (`briefs/stage-7-step-16b-3.md`, with the older 3b in it) follows it in the same copy and needs 6-C1; part 2
   (`briefs/stage-7-step-16b-2.md`) follows 8.2-name, part 2a, in the copy of that step. The parts 4 (the runner) and 5 (the
   engine) come after part 3, part 4 also after 109-flow, and two people can do them at the same time
   (`briefs/stage-7-step-16b-4.md`, `-5.md`).
   16c is cut in two: what a host declares (`briefs/stage-7-step-16c-1.md`), and with it step 18, the test kit, run beside
   16b in a copy of their own, and the door for hosts opens with the kit. Part 2 (`briefs/stage-7-step-16c-2.md`), a store
   that fails, comes after part 3 of 16b and can run beside the parts 4 and 5. Then step 19 (`briefs/stage-7-step-19.md`).
4. **The put-back, one step** (`briefs/plan-8-2-put-back.md`): what the plan needs from two older briefs. It holds the
   owner's decisions 110 and 111.
5. **Beside it, where the files allow it:**
   - decision 107 in the code (`briefs/decision-107-code.md`), with task 8 of `briefs/plan-8-2-name-waits.md`;
   - decision 109 in the code, parts 2 to 4 (`briefs/decision-109-code.md`). The page `call-sites.md` gets the words first;
   - 8.6: `query`, `speed`, `end-to-end`, `trace`, `spans`, `last`.
6. **The proof, stage 8:** the replay of the unit model with the decisions 107 and 109 in one step
   (`briefs/stage-6-replay-107.md` and part 3); the stories and one step of random runs for the logged graph and for
   all-or-nothing changes; the sweep; `lib/AGENTS.md`; the full model checks.
7. **Gate A is the owner's.** Before it, give him `choices.md`, `later.md`, section 9 of `call-sites.md` and the state of the
   checks, short and in plain words. Stages 9 to 12 (the plugin boundary, the plugins, the rest of the repository) start
   only after his go.

## 6. How the two machines worked, and what they learned

- On the first machine (18 processors) each worker had its own copy of the tree, at most four built at once, and
  the primary merged one step at a time. On the second one (10 processors) one worker wrote in the one checkout until
  2026-12-31, 22:35; since then there are up to five lines (section 4).
- Check a worker's result yourself: the tests, clippy, `conformance.py`, each new test some hundred times with 24 at
  once, and the whole suites a few times with many more threads than processors. Four unsteady tests and one fault of
  the graph came to light only under load.
- Tokio's paused clock (`start_paused`) goes on to the next timer when every task waits. It stands still for a
  `spawn_blocking` task, and it knows no other thread. A test on that clock that waits for a thread of its own fails
  under load, or passes without having waited.
- Give each change of behaviour to an independent reviewer who reads the diff against the rules, and give the
  corrections to the same reviewer again. In the step 8.2-seeds the reviewer found real faults in the first round and
  two more in the corrections, and no test had shown one of them.
- **Try every way in a small world.** The reviewer of 8.2-engine-3b wrote a test that gives `orders` five forms (there, gone,
  another kind, without its port, as it was) and runs every sequence of four of them, 625 for each of four states of its
  reader. It found four faults in a step that 1,729 tests, wide random runs and the primary had passed, and it shows at
  once whether a correction is complete. Ask for such a test when a step is about what happens one after the other. In
  the models the same holds: short guided runs of a graph that no instance has found eight losses that every rule held for.
- **Let each engineer keep a note of his state on the disk**, 20 lines, written anew after each task: what is done, what
  comes next, what is decided, which commands have passed on which text. On 2027-01-01 the Mac crashed twice (`status.md`, the
  last section). No file was damaged, but all checks that ran were gone, and six workers did not know their last hour.
- **After a crash, in this order** (20 minutes the second time): `git fsck --connectivity-only`, changed files that are
  empty, and empty files in the build folders; the notes of the workers and the times of their newest files. Everybody
  stands still, so commit what is accepted and bring it into all copies now (`advance_copy.py`). Then a full order for each
  worker, as if he knew nothing of his last turn: where he stands, what is new in his copy, what comes next. Last the
  checks and the model checker, from where they were cut.
- **The long random runs are the primary's.** They were the largest load of the machine, and each engineer and the primary
  had run them on nearly the same text. Now they run once for each step, on the merged text in line V.
- Run every build and test through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`
  and read its warnings (`plan.md`, section 4). Keep the labels fixed, so that the times compare.
- Measure before you explain a slow run. On the second machine the tests of `drasi-lib` took 72 seconds, and the first
  guess was the model checker beside them. It was not that. The workers had only 6 test threads for 1,616 short tests, and
  RocksDB, compiled without optimisation, took 40 ms at the start of each test process. With all processors and RocksDB
  optimised (root `Cargo.toml`) they take 20 seconds, and about 30 beside the model checker. Each selection of packages
  (`-p …`) is built by itself, so use the same one for all test runs of a step.
- On macOS, build with `CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. With debug information
  cargo keeps every object file, a build folder reached 2.1 million files, and every compiler start
  became ten times slower. Count `target/debug/deps` now and then.
- If a build waits much longer than it works (wall time against processor time), the cause on the first
  machine was the system's scan of new programs: the terminal or agent program must be in "Developer
  Tools" under Privacy and Security. On the second machine a scan costs 0.7 s for each new program, and
  the cause was the renames (section 4). `sample <process> 1` shows in which call a program waits: look
  there before you guess. Tell the owner at once; do not plan around a slow machine.
- The model checker (TLC, through `check.py`) uses every processor. Beside builds, limit it
  (`JAVA_TOOL_OPTIONS=-XX:ActiveProcessorCount=3`, `--jobs 2`), start it through `timed.py`
  and run one `check.py` at a time. A full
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
