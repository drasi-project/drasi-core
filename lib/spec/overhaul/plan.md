# The overhaul of DrasiLib: the plan

Written 2026-12-30 from the code of `drasi-core`, branch `main-cg`, commit `839af5104`. It replaces `background/code-change-plan.md`.

This file is for the agents that do the work, and for the owner who directs them.

An agent that takes the work over reads `START-HERE.md`, beside this file, first: it says where the work stands, what was in flight, and the next steps in order.

- It lists only work that is not done. When a step is accepted, the primary agent deletes it from this file in the same commit. The record of what was done is the commit history.
- It holds no rule of the design. The rules are the ten accepted models in the folder above, and the same design in words in `../rules/computation-graph.md` and `../rules/drasilib-as-a-unit.md`.
- It holds no decision. A decision of the owner is recorded in `../rules/decisions.md`, in his words. A choice that the primary made where the rules were silent is recorded in `choices.md`, beside this file, for his review (section 2).

Words used here:

- **The owner**: the person who decides.
- **The primary**: the one agent that runs the work, starts the others and talks to the owner.
- **A worker**: an agent that the primary starts for one step.
- **A step**: one piece of work for one worker. **A stage**: a group of steps. **A gate**: the checks at the end of a stage. Some gates need the owner's yes.
- **The kit**: the one set of test components (section 6, stage 5).
- **The flow core**: the new code for the flow of data, written from the models (stage 3).
- **The example**: `orders` is a source. `big-orders` and `rush-orders` read `orders`, and `all-orders` reads both. `audit` is another reader of `orders`. `email` reads `big-orders`. `left` and `right` are two sources that feed `joined`. `disk` is a state store.

## Contents

1. [Scope](#1-scope)
2. [Three rules that come before everything](#2-three-rules-that-come-before-everything)
3. [How the agents work](#3-how-the-agents-work)
4. [Watching the machine](#4-watching-the-machine)
5. [How the models guide the code and judge it](#5-how-the-models-guide-the-code-and-judge-it)
6. [The stages](#6-the-stages)
7. [What the code has today](#7-what-the-code-has-today)
8. [What was checked for this plan, and what was not](#8-what-was-checked-for-this-plan-and-what-was-not)

## 1. Scope

### 1.1 The goal

DrasiLib's code follows the ten design models, and nothing else is left in it.

1. **The code follows the models.** Today no code follows the five models of the data flow, and the code differs from the other five in the places that their headers list.
2. **One way to do each thing.** One way to declare a Continuous Query. One way to write a component. One way to send a record and one way to receive one. One way for a host to change the graph. One set of test components.
3. **Writing a component is easy.** An author writes the settings, the ports and the work of the component, and nothing twice.
4. **No old code.** No path that only an older design used, no second copy of a helper, no type that nothing produces.
5. **Proof before plugins.** The graph is shown to work with test components, against the models, before any of the 37 plugins is touched.

### 1.2 Done means

- Every rule of the two rules pages has a test in the code that is named after it, and the tests pass (`python3 lib/spec/overhaul/rule_tests.py --check`). On 2026-12-30 that is 5 of 111.
- The header of each model has no entry left under "Where DrasiLib differs today".
- `python3 lib/spec/conformance.py` passes with `lifecycle_differences.tsv` empty, and the record of the flow (stage 5) replays on the models.
- The names in the "goes" lists of section 6 are not in the workspace.
- `cargo fmt -- --check`, `make clippy`, `make test`, `make check-code-names`, `make check-publish-cycles` and `make check-plugin-dependencies` pass.
- Every `AGENTS.md` and `lib/spec/README.md` describes the code as it is.

### 1.3 Not in this work

- Drasi Server and every other host outside this repository. Another agent moves them.
- The documents written for people: the developer guide, the technical reference, the maintainers guide, each `README.md` outside `lib/spec`, each `STANDARD.md`. They are not changed. Stage 12 hands the owner a list of what is no longer true in them.
- What a Continuous Query computes (`core/` and the query crates).
- Backward compatibility. Every change is a breaking change. There is no migration path, no adapter for an older form and no deprecated copy.
- A change of a rule or of a model. If the work shows that a rule is wrong, the work stops there and the owner decides (section 2).

### 1.4 What is fixed

These are decided. Do not reopen them, and do not propose again what `../rules/decisions.md` marks as replaced.

- The models come first. A change of behaviour that a model defines starts in the model, with the owner's yes.
- Every change of the graph by a host arrives as a full or partial graph definition.
- `drasi.continuous-model/query` is the only component that processes Continuous Queries, and there is one way to declare one.
- A component hands a record over by a push. Nothing asks a component for its next record.
- Components relate only through connections. No setting names another component.
- The join that orders the inputs of a component is a part of DrasiLib in front of every component. It is not a plugin.
- The delayed work of a query is a part of the query component.
- A record is stored once. A reader holds a position, never a copy.
- A sender never waits for a reader. A reader that falls off the end of a buffer is in error until a person starts it.
- A graph is a memory graph or a logged graph, as one choice for the whole graph. A component is usable in both.
- A bootstrap provider is a component.
- DrasiLib must be more capable and easier to program against than it was. No hacks.
- A test may build a graph directly, but no effort goes into a scenario that no host can reach.

### 1.5 The stages at a glance

| Stage | What | Needs | Gate |
|---|---|---|---|
| 0 | Set up, measure the machine, confirm the inventory | Nothing | Report to the owner |
| 1 | Take out what has no place: the second ways to declare a query, dead code | 0 | Names gone, tests pass |
| 2 | The call sites on paper: writing a component, testing one, the host's methods | 0 | The page is reviewed against the rules, and the owner has it |
| 3 | The flow core, written from the models, with no engine around it | 0 | Model runs replay on it |
| 4 | The plumbing rules that changed, in the code that exists | 1 | Three model headers have no difference left |
| 5 | One component contract, the engine on the flow core, the kit, and the query component on the contract | 2, 3, 4 | Old data path gone, rule tests pass, a real query runs |
| 6 | DrasiLib as a unit, and one host API | 5 | Unit rules pass, the public list is the agreed list |
| 7 | The logged graph | 5 | Crash tests pass |
| 8 | Proof on larger graphs, the first sweep | 6, 7 | **Gate A: the owner says that plugins can start** |
| 9 | The plugin boundary: one way to write a component, in a plugin too | 8 | A kit component and the query pass the same tests as plugins |
| 10 | The pilot plugins: one of each role | 9 | **Gate B: the owner agrees the contract is final** |
| 11 | The other plugins, side by side | 10 | Each plugin's own gate |
| 12 | The hosts and examples of this repository, the last sweep | 11 | Section 1.2 |

Stages 1, 2, 3 and 4 need nothing from each other except that 4 follows 1. They can run side by side when no file has two writers (section 3.3).

No plugin is changed before Gate A, with one exception: the query component. It is the one component that processes Continuous Queries, the owner wants one way to declare a query shown before the plugins start, and a DrasiLib in which no query runs cannot be reviewed. So it moves onto the new contract in stage 5, inside the process, and the owner sees real queries run at Gate A.

**The order in the library: the old data path is cut out before the new one is plugged in.** Two surveys of the code (where the plumbing depends on the old data path, and where the code differs from the plumbing rules) gave this order, which is not the order of the stage numbers:

1. The experiment of step 5.0a is done: with the bodies of the old data path empty no record moves, and all 89 tests of the safety net pass, so the plumbing stands by itself. Of 2,114 tests, 480 need the old data path.
2. The tests that need data are deleted, each with a line in the list of deleted tests. The rest of stage 1 is then nearly all deletion.
3. Step 5.0: the old data path leaves, module by module. Beside it, in crates of their own: the flow core (stage 3), the contract (5.1) and the kit (5.2).
4. The slices of 5.3 plug the flow core in. From the experiment until slice A works, no record moves in `drasi-lib`. That stretch is kept short: slice A starts as soon as the flow core has the buffer, a step, the switch and the drain.
5. Stage 4. Its steps on the order of starts and on what does not fit change the same controller files as the cut and are much smaller after it, so they follow it. Its steps that do not touch those files (the scripted components, the names of the tests, one state in the events, the removals that are still refused) fill the gaps between library steps.

Why not both paths side by side: the old path keeps its data in the object of each component and in the wiring of each connection, the new one in one state of the graph, and `next` is asked where `run` pushes. Side by side needs two paths in about 20 files of the controller and an adapter between two contracts, and both are deleted right after.

**The plugin side between stage 5 and stage 9.** When the engine moves onto the new contract, the code that loads today's plugins into DrasiLib (the Host SDK, the instance host, the bridge, `lib-integration-tests`, the examples that host plugins) no longer fits it. No adapter from the old plugin model to the new contract is written. Those crates leave the build of the workspace at the cut (step 5.0b), by a list in the root `Cargo.toml` that names each with the stage that brings it back, and each comes back in stage 9, 10, 11 or 12. The plugins themselves depend only on the plugin SDK and keep building, but nothing loads them. DrasiLib's own tests use the kit and the query component.

## 2. Three rules that come before everything

**1. The model is right until the owner says otherwise.** When a test that comes from a model fails, the code, the test or the model is wrong. Find which, and report it with the failing case. Never make it pass by changing a model, a property, an example graph, a rule of a rules page, the way `check.py` or `conformance.py` judges, or by adding a line to `lifecycle_differences.tsv`. `lib/spec/AGENTS.md` ("Integrity") is binding on every agent.

**2. Slow work is a fault to find now.** Every build, test run and model check is timed. A run that waits more than it works, or takes twice its usual time, stops the work until the cause is known, and the owner hears of it within the hour, with numbers (section 4). Nobody plans around slowness.

**3. Where the rules are silent, the primary decides, and writes it down.** The owner's instruction of 2026-12-30: for a question, make the best judgement from the models and from his rules and answers, and keep the work moving. So:

- A worker never decides. It stops that part, and reports the question with the example graph.
- The primary decides from the models, the rules pages and `../rules/decisions.md`, in that order, and prefers the simplest general behaviour to one behaviour for each case. It never leaves both ways in the code.
- Every such choice gets a line in `lib/spec/overhaul/choices.md`: the question with the example, what was chosen, the rule or decision that it follows from, and where it shows in the code. The owner reviews that file at each gate. A choice that he confirms moves to `../rules/decisions.md` in his words. A choice that he rejects is a step.
- This does not cover a change of a model, of a property, of an example graph or of a rule of a rules page. That still needs his yes first (rule 1).
- It does not cover what he has said is his: the go at Gate A before any plugin is moved, a commit or a push, an install, and anything that cannot be undone.

## 3. How the agents work

### 3.1 Who does what

| Role | How many | Does | Never |
|---|---|---|---|
| Primary | One | Picks the next step, writes its brief, starts the worker, checks the result against the diff and the oracle, commits, keeps this file and `status.md` true, watches the machine, talks to the owner | Writes Rust. Accepts a report without checking it |
| Surveyor | Several at once | Reads and counts: which code only one path uses, who calls a name, which tests need what. Returns a list | Changes a file. Runs a build |
| Test writer | One for a set of test files | Writes the tests of a step from the rules page and the model, before or beside the code | Reads the new code first and writes tests to match it |
| Implementer | One for a set of source files | Writes the Rust of a step | Changes a test to make it pass. Touches a file outside its list |
| Reviewer | One for a step that changes behaviour | Reads the diff against the text of the rules. It gets the diff and the rules, not the implementer's report | Fixes what it finds |
| Model keeper | Rarely | Changes a model or a rules page after the owner's yes, and runs the model checks | Works without that yes |

The owner's standing choice is that Rust code and tests are written by Opus workers. A survey can use a smaller model.

The primary does not write Rust for two reasons. Its context must last for the whole overhaul. And a check by the one who wrote the code is a weak check.

### 3.2 One step, from start to end

1. **Pick.** The next step whose inputs are accepted. If it is larger than the size in section 3.5, split it first.
2. **Brief.** Write the brief from the template in section 3.6. Name the files, the rules and the oracle. If you cannot name the oracle, the step is not ready: send a surveyor first.
3. **Start.** One fresh worker, in a free slot (section 3.3). A fresh worker for every step. Do not keep one worker for a stage: a worker that ran for seven and a half hours in this project produced a diff that nobody could check.
4. **Wait without polling.** The worker reports when it ends. Do other work that needs no processor: the next brief, a review, a question for the owner.
5. **Check.** When the report arrives:
   - `git diff --stat` against the list of files in the brief. A file outside the list is a finding.
   - Run the oracle yourself, through `timed.py`. Do not copy the worker's result.
   - Read the diff of everything public: a new public name that is not on the agreed page of stage 2 is a finding.
   - Read `python3 lib/spec/overhaul/timed.py --report --since <hours>` for the step: the time, the warnings, the same command run twice with nothing changed.
   - For a step that changes behaviour, start a reviewer.
6. **Accept or send back.** Accepted: commit (section 3.9), delete the step from this file, update `status.md`, and correct every `AGENTS.md` line that the step made untrue, all in the same commit. Not accepted: a new brief that names the findings, for a fresh worker. Only a small correction goes back to the same worker.
7. **Carry what was found.** A choice for the owner goes to the owner. A defect that the step found and did not fix becomes a step.

### 3.3 Slots, and how many work at once

Two writers never have the same file. A reader can run beside anything.

- **A slot** is a git worktree with its own build folder: `CARGO_TARGET_DIR` outside every repository, one for each slot. Make the slots once, in stage 0, and keep them: a new build folder costs a whole cold build. Two builds on one build folder do not run side by side, they queue ("Blocking waiting for file lock on build directory"). If you see that line, two workers share a folder: fix the slots.
- **How many slots**: the number of processors divided by 6, at least 1 and at most 4. Each writer gets `CARGO_BUILD_JOBS` and the test threads of nextest (`--test-threads`) set to the processors divided by the number of writers that are active.
- **The library is one large crate.** A change to one file of `drasi-lib` takes about a minute to check, on one processor, however many processors the machine has (section 4.2). So more processors do not shorten a step in `lib/src`. Two things do: steps in different crates run side by side in different slots, and new code that can live in a small crate of its own is put there (stage 3).
- **The model checker takes every processor.** One run of TLC starts one worker for each processor. Run `check.py` alone on the machine, with `--jobs 2`, never beside a build or a test run. A worker never runs `check.py` or `mutants.py`. A worker that needs to try a model uses the simulator (`quint run`), which is one thread when it has a seed.
- **A loaded machine fails tests that are right.** Tests with time limits failed in this repository at a load of 45 to 95 on 10 processors (`.config/nextest.toml`). A failure under load costs more time than the queue would have. Keep the load below the number of processors (section 4).
- Before a stage that runs writers side by side, list the files of each step. If two lists share a file, the steps run one after the other.
- **A file that is copied between trees gets a new time.** Cargo decides by the time of a file whether a crate is built again. A file that is copied into a tree with its old time (`cp -p`, `rsync -a`, a merge script that keeps times) can be older than the last build of its crate, and then a stale build stays: one check runs the new code and the next one the old. After every merge that copies files, `touch` each file that was written, then run the checks. On this machine a merge passed the tests of the library and failed the tests of the contracts and clippy for this reason alone (2026-12-30).

### 3.4 What each worker must be told about tests and builds

The tests are quick. The builds are the cost. So:

- While editing, check only the crate that you change: `cargo check --locked -p <crate> --lib`.
- Run only the tests that your change can reach: one test program (`--test <area>`), with a filter (`-E 'test(/^s3_/)'`).
- The whole test run of the crate once, at the end of the step.
- `make test`, `make clippy` over the workspace, the Host SDK targets, the doctests and the examples run at the gate of a stage, started by the primary. A worker never runs them.
- Never run a command again when nothing changed since its last run.
- One cargo command at a time in a slot.

### 3.5 The size of a step

- One worker can finish it in about 90 minutes of wall time. The primary works the budget out from the baselines of stage 0: the number of build and test rounds that the step needs, times their measured times, plus the reading.
- A reviewer can read its diff: under about 1,500 changed lines, not counting lines that are only deleted or moved.
- It has one oracle.
- It leaves the workspace building and its tests passing. Where a change cannot be done in one such step, the brief says which tests are expected to fail between two named steps, and the second step follows at once.

### 3.6 The brief and the report

Every brief has these parts, in this order. A worker knows only what the brief says.

```text
STEP <id>: <the goal in one sentence>

Read first:
  lib/spec/AGENTS.md (all of it), lib/AGENTS.md (the lines on <...>)
  lib/spec/overhaul/plan.md, sections 2 and 3.4, and the stage of this step
  The rules: <ids> in lib/spec/rules/computation-graph.md
  The model: <file>, <the actions and properties that matter>

You may change: <files and folders>
You must not change: anything else. Never a file of lib/spec apart from <...>.

Done means (the oracle):
  - <tests that must exist and pass, by name or by filter>
  - <tests that fail before your change and pass after>
  - <names that must not be in the workspace afterwards: the grep that shows it>

Run, each through timed.py with the label given:
  python3 lib/spec/overhaul/timed.py --label <label> -- <command>
Run only these. Never: make test, the whole workspace, check.py, two cargo commands at once.

Your slot: <worktree>, CARGO_TARGET_DIR=<folder>, CARGO_BUILD_JOBS=<n>, --test-threads <n>

Budget: <n> minutes. At <1.5 n> minutes stop and report where you are.

Stop and report, and do not decide, when you meet:
  - a choice that the rules do not settle (the primary decides it: plan.md, section 2)
  - a rule that the code cannot follow as it is written
  - a test that you would have to weaken, or a model that looks wrong
  - a caller that is hard to move. The hard callers are the step. Never leave one and list it.
  - a timed.py warning: say what you found (plan.md, section 4.4)

Report in this form: <the form below>
```

The report:

```text
STEP <id>: done | not done | blocked
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Time: <wall minutes of the step>; <the lines of timed.py --report for it>; warnings and what caused each
Not done: <...>
Not confirmed: <what you could not check>
For the owner: <choices, each with the example and what you would pick>
Found and not fixed: <...>
```

### 3.7 What no worker may do

- Change a model, a rules page, `check.py`, `conformance.py`, `rules.py`, `mutants.py`, a list under `mutants/` or `lifecycle_differences.tsv`.
- Weaken, skip, ignore or delete a test to make a run pass. A test of something that the design removed is deleted by a step whose brief says so.
- Add a way to do something that already has a way. Add a setting, a public name or a trait that is not on the agreed page.
- Leave a compatibility path, a re-export for old callers, a `#[deprecated]` item, an `#[allow(dead_code)]`, or a comment that says "for now".
- Commit, push, or install a tool.
- Go on past 1.5 times its budget.

### 3.8 Talking to the owner

- Lead with what he must decide. Then the largest assumptions. Then nothing: the rest is in the files.
- A question for him (section 2, rule 3 says which are his): one question, one paragraph of context, the example graph, lettered choices, and which one you would pick. No names of models, checks or types in the body of a question.
- Collect questions and ask them together, unless work is stopped by one.
- Record his answer in `../rules/decisions.md`, in his words, with the date. If it changes a rule, the rule and the model change first, by a model keeper.
- At each gate, give him the new lines of `choices.md`, the most far-reaching first.
- A report is short: what is now true, what is not done, what was not checked, how long it took against the budget.
- When a report of a worker and the code disagree, the code is right.

### 3.9 Commits and branches

- The work needs one commit for each accepted step. Ask the owner once, at the end of stage 0, whether you may commit each accepted step and push the branch, and on which branch. Without his yes, commit nothing.
- The subject is a conventional commit and names the step: `refactor(lib)!: remove the query form (step 1.3)`. Sign off with `git commit -s`. The body says in prose what changed and which rules it follows.
- Never force a push. Never rewrite a commit that was pushed.
- Leave alone every change in the working tree that you did not make.
- Never put a file back with its old date (a copy that keeps dates, an archive) into a tree that has a build folder. Cargo then uses a stale library, and a build fails on code that is right, or passes on code that is wrong. Move files with git.

### 3.10 `status.md`

The primary creates `lib/spec/overhaul/status.md` in stage 0 and keeps it true. It is overwritten, not appended to. A new session of the primary reads this plan and that file, and knows where the work stands.

It holds: the machine and its baselines (section 4.2); the stage in progress; the steps in progress, with the slot and the start time of each; the questions that wait for the owner; the last hourly reading of the machine (section 4.5).

## 4. Watching the machine

This project lost most of two days to builds that took ten times too long. The cause was found in minutes once somebody measured: the compiler was waiting, not working. One rebuild took 907 seconds of wall time for 12 seconds of processor time. The work had gone on for hours before that, with rules written to work around the slowness. This section exists so that it does not happen again.

### 4.1 Time everything

Every cargo, make, nextest and model-check command runs through `lib/spec/overhaul/timed.py`:

```sh
python3 lib/spec/overhaul/timed.py --label lib-check -- cargo check --locked -p drasi-lib --lib
```

It runs the command unchanged and writes one line to a log outside the repository (`~/.drasi-overhaul/timings.tsv`, or the folder that `DRASI_OVERHAUL_LOG_DIR` names): the wall time, the processor time, the share (processor time divided by wall time), the largest memory, the exit code. Use the same label for the same kind of run every time. The labels of section 4.2 are fixed.

It prints a warning, and logs it, in two cases:

- **It waited more than it worked**: a run of a minute or more whose share is under 0.5.
- **It took more than twice its baseline.**

### 4.2 The baseline, taken first

Stage 0 runs each of these once with `--baseline`, on a quiet machine, and writes the numbers into `status.md`. Run them in this order, one at a time.

| Label | Command | What it tells |
|---|---|---|
| `ws-check` | `cargo check --locked --workspace --all-targets` | The cost of a change that reaches everything |
| `lib-check` | `touch lib/src/lib.rs`, then `cargo check --locked -p drasi-lib --lib` | The inner loop of work on the library |
| `lib-test-check` | `cargo check --locked -p drasi-lib --test management` | One test program more |
| `lib-unit-build` | `touch lib/src/lib.rs`, then `cargo nextest run --locked -p drasi-lib --lib --no-run` | Building the unit tests after a change |
| `lib-test-build` | `cargo nextest run --locked -p drasi-lib --test management --no-run` | Building one test program |
| `lib-test-run` | `cargo nextest run --locked -p drasi-lib --test management` | Running one test program |
| `lib-tests` | `cargo nextest run --locked -p drasi-lib --no-fail-fast` | The whole test run of the library |
| `clippy` | `make clippy` | The lint gate |
| `make-test` | `make test` | The whole gate |
| `model-one` | `python3 lib/spec/check.py --filter component_state --jobs 2` | One model |
| `model-all` | `python3 lib/spec/check.py --jobs 2` | Every model. Alone on the machine, once |
| `conformance` | `python3 lib/spec/conformance.py` | The record of the tests, judged |

Then one more test, for the build cache: run `lib-check`, then `clippy`, then `lib-check` with nothing touched. If the second check is not done in a second or two, the two commands throw away each other's work. Give `make clippy` a build folder of its own, and measure again.

**A baseline can be sick too.** A baseline taken on a machine that is already slow makes slow look normal. So compare yours with the numbers below, and check two things that do not depend on the machine:

- A check of one large crate is the work of one processor, so its share is near 1.0. A share far under 1 on a build means that the compiler waits for something.
- A build of many crates uses many processors, so its share is well above 1.

Reference numbers, measured on 2026-12-30 on an Apple M5 Pro with 18 processors, 64 GB of memory and an SSD, at commit `839af5104`:

| What | Wall | Processor | Share |
|---|---|---|---|
| Check with nothing changed | 0.2 s | 0.2 s | |
| Check of `drasi-lib` alone after one file changed (`lib-check`) | 61 s | 54 s | 0.9 |
| Check of one test program after that (`lib-test-check`) | 20 s | 14 s | 0.7 |
| Check of every test program of `drasi-lib` after that | 34 s | 100 s | 2.9 |
| Check of `drasi-lib`, its tests and what depends on it, after its manifest changed | 410 s | 505 s | 1.2 |
| Run of one test program of `drasi-lib` (212 tests) | 11 s | 44 s | 4.2 |
| Run of every test of `drasi-lib` (2,123 tests) | 52 s | 424 s | 8.1 |

The same machine had the fault of section 4.4, step 3, on that day: the system held each new program before it let it run. These three runs show what that fault looks like. They are not reference numbers: on a healthy machine the wall time of each is close to its processor time.

| What, with the fault | Wall | Processor | Share |
|---|---|---|---|
| Build of the unit tests of `drasi-lib` after one file changed | 196 s | 40 s | 0.21 |
| Build of one test program after that | 92 s | 15 s | 0.16 |
| Build of every test program after `drasi-contracts` changed: 626 s of build, then 134 s in which the 12 new test programs waited to start | 760 s | 816 s | 1.07 |

If your numbers are more than twice these on a machine of this class, do not start stage 1. Find out why (section 4.4) and tell the owner.

### 4.3 What stops the work

Each of these means: stop starting new steps, find the cause, tell the owner. None of them means "note it and go on".

- A `timed.py` warning.
- A step that passes 1.5 times its budget.
- A load average above the number of processors for more than five minutes. Swap in use. Less than a tenth of the disk free.
- A worker that ran the whole test suite more than once in a step, or ran a command again with nothing changed.
- "Blocking waiting for file lock on build directory" in any output.
- A check that passes where a build fails, or the reverse, on the same source. That is a stale build cache (section 3.9): refresh the dates of the files (`touch`) or clean that one crate (`cargo clean -p <crate>`), and find out how the cache went stale.
- A test that fails in a full run and passes alone. First look at the load. A test that fails alone too is a defect.
- Test programs that take more than a few seconds to start. Cargo prints `Finished ... in <time>` when the build ends: the time between that line and the first test (or the end of a `--no-run`) is the time that the new test programs took to start, and it should be a second or two. `timed.py` cannot see this wait when a busy build came before it in the same command, so look for it after each rebuild of a large crate. On 2026-12-30 it was 134 seconds for the 12 test programs of `drasi-lib`, each about 200 MB: the system was checking each new program before it let it run (section 4.4, step 3).

### 4.4 Finding the cause, in ten minutes

Do these in order, and stop at the first that explains it.

1. `python3 lib/spec/overhaul/timed.py --snapshot`. It prints the load, the memory, the free disk space and the processes that use the most processor time.
2. **Is something else running?** Another worker's build, a model check, a container machine, an indexer, a backup. Look at the top of the list.
3. **Is the compiler working or waiting?** Look at the share of the slow run.
   - Share near or above 1: it works. The work is larger than you thought: a cold cache, a change of a crate that everything depends on (`drasi-contracts`, `drasi-core-types`), a new build folder, a changed profile or `RUSTFLAGS`. Check what was rebuilt.
   - Share above 1 and still slow: look at the split of the processor time. If `top` shows more `sys` than `user` while compilers run, the compiler is reading, not compiling. Count the files of the build folder: `ls -f <build folder>/debug/deps | wc -l`. On 2026-12-30 the build folder of the main tree had 2.1 million files in that one folder. Every compiler start reads the whole list (`sample <pid> 1` showed `SearchPath::new` in `readdir`), which took about 100 seconds for each of 16 compilers at once: a lint run took 384 seconds there and 58 seconds in a copy with a younger folder, and the compile of the workspace did not end in 20 minutes. `timed.py` gave no warning: the time was processor time, and the runs had a new label for each merge, so they had no baseline. The cure is a new build folder: move the old one away (`mv`, at once) and delete it in the background. A folder with 250,000 files costs little. What the files were: 99 of 100 were object files (`*.rcgu.o`). On macOS a build with debug information keeps the object files of every test program beside it, because the debugger reads them there: about 1,000 for one build of the tests of `drasi-lib`. Cargo gives each new set of features, flags or dependencies a new set and never deletes an old one, and nothing had cleaned that folder for 17 days (148 builds of `drasi-lib`, about 470 GB). The same test build leaves 369 object files with debug information and none without it. So every build of the overhaul runs with `export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0` (the message of a failed test still names its file and line; a backtrace has no line numbers), and `timed.py` prints the count of files with each run and warns above 400,000.
   - Share far under 1: it waits. On macOS look for `syspolicyd` or `XprotectService` near the top with idle processors: the system scans each new program before it runs. The cure is the owner's: the app that starts the builds goes under Developer Tools in Privacy & Security, and is started again. Never change that setting yourself. To confirm, sample a compiler process that sits at 0% (`sample <pid> 1`) and look for `dlopen` and `fcntl`, or `_dyld_start`. On Linux look at `vmstat 1 5` for waiting on the disk and for swap, and at whether the build folder is on a network or slow disk.
4. **Is it the tests, not the build?** A test run with a low share is tests that sleep or wait for a time limit. Compare with the baseline of the same label, and look at the slowest tests that nextest prints.
5. **Is it the worker?** Read its commands in `timings.tsv`. The whole suite after every edit, and the same command twice, are the usual causes.

Then tell the owner, in one short message: the command, its wall time and processor time, its baseline, what the snapshot shows, what you tried, and what you need from him. Send it within the hour of the first warning, whether or not you have the cause. Do not write a rule that works around the slowness. Do not lower the number of checks to save time.

### 4.5 Every hour, and at every gate

- Every hour of work: `timed.py --snapshot` and `timed.py --report --since 1`. Put both into `status.md`. Look at the warnings, the share of each label and the labels that took the most time.
- At every gate, the report to the owner has the time of the stage: wall hours, of which builds, tests and model checks; the number of warnings and the cause of each; the three slowest runs; each baseline label now against its baseline.
- If the time of a stage is more than 1.5 times the sum of the budgets of its steps, say why before the next stage starts.
- The count of files of each build folder in use is part of the same look (`timed.py` prints it with each run; `ls -f <build folder>/debug/deps | wc -l`). Above 400,000 take a new folder (section 4.4). Delete a build folder that no step uses any more: cargo never cleans one.
- Free disk space is part of the same look (`df -h`). A build cache (`CARGO_TARGET_DIR`) that is given to a new copy of the tree reuses only the external crates: the path of a copy is in the hash of each workspace crate, so `debug/incremental` keeps a dead copy for each tree that ever used the folder. On 2026-12-30 this took 1 GB a minute with four workers, and 133 GB of three finished caches were such copies. Before a build cache goes to a new copy, remove its `debug/incremental`; never touch the cache of a running worker.

### 4.6 The speed of DrasiLib itself

The overhaul replaces the path that every record takes. Measure it before and after.

- In stage 0 run the benchmarks of `lib/benches` as their scripts say (`measure-fast-path.py`, `measure-core-workloads.py`) and keep the numbers in `status.md`.
- Run them again at the gates of stages 5, 7 and 8. A number that is more than a tenth worse goes to the owner with the gate report. A record is stored once and a reader holds a position, so the new path has no reason to be slower.

## 5. How the models guide the code and judge it

### 5.1 The chain

Every step that changes behaviour follows one chain, and its brief names each link:

1. **The rule**, by its id, on a rules page (`S3`).
2. **The model** that holds it, and the action and the properties there (`mcg.qnt`, action `create`, the checks that name S3).
3. **The check** of the model that tests it: `../rules/rules-and-checks.md` lists the checks of each rule.
4. **The test in the code**, named after the rule (`s3_a_sender_never_waits_for_a_reader`).
5. **The code.**

The test is written from links 1 to 3, not from link 5.

### 5.2 Before a step: read the model as the specification

- The header of each model lists its rules, in the words of the rules page, and what it leaves out.
- An action of a model is a thing that can happen. The memory-graph model has 16: `create`, `take`, `process`, `hold`, `begin`, `openStreams`, `finishLoad`, `restart`, `finishDrain`, `recover`, `tick`, `command`, `failure`, `restartProcess`, `startAgain` and `resize`. Its state is one value, the world.
- A property of a model is what must always hold, or what must happen in the end.
- A model's example graphs are small on purpose: a fan-out, a fan-in, a diamond, a late start, a failure chain. They are the first test cases.
- To see what a model does in a case, run it. Do not reason about it from memory:

  ```sh
  quint run lib/spec/mcg.qnt --main fanout --max-steps 30 --seed 0x1 --invariant <property>
  ```

  A worker may use the simulator. Only the primary or a model keeper runs `check.py`.

### 5.3 Five kinds of evidence

From the cheapest to the strongest. Section 6 says which stage owes which.

**A. Tables compared with the model's text.** Where a model has a table, the code has the same table, and a test compares the two. This exists for the states: `lib/src/graph/component/lifecycle/model.rs` holds the states, the changes of state and the states of each hook, and its tests compare them with `component_state.qnt`. Do the same for each table that the code takes from a model: the ports of each role and the faults that refuse an entry (`graph_topology.qnt`), the ways a change can end (`drasilib_unit.qnt`), the actions of the flow (`mcg.qnt`).

**B. Rule tests.** A test through the public API, with the kit, named after its rule. `rule_tests.py` counts them:

```sh
python3 lib/spec/overhaul/rule_tests.py                        # each group, and the rules without a test
python3 lib/spec/overhaul/rule_tests.py --check --groups C,S,B  # the gate of a stage
```

- A rule usually needs several tests: the plain case, the case at each edge that the model's properties name, and the case of each broken-rule test of the model (`../mutants/<model>.json`) that a host can reach. Each entry of those lists is a way to break the rule that a check of the model catches. Ask the same of the code.
- An existing test that already tests a rule is renamed to carry the rule's id. That is a rename, not new work. A surveyor makes the list for the plumbing rules in stage 4.
- The count shows names, not quality. The reviewer of a step reads each new rule test against the text of the rule.

**C. The recorded run, judged by the model.** With the `test-support` feature the graph writes each change of a component's published state to the file that `DRASI_LIFECYCLE_TRANSITIONS` names, and `conformance.py` judges the record against the state table. It passes today, with no known difference. Extend this in two directions:

- *Whole-graph properties on the same record* (stage 4). Today each change is judged alone. Add the properties that need the graph around the change: one step changes one component, so a subscriber's state never changes in the step in which only its producer changed (P4); every Blocked component has a finding (W3). Adding a check is allowed. Removing or loosening one is not.
- *The flow* (stage 5). The engine records one event for each action of the flow model: which action, which component and port, and the values that the model's action takes. A script turns a recorded run into a run of the model and executes it (`quint test`). A recorded run that the model cannot make is a failure. This works only if the code has one event for each action of the model. So the flow core is built that way from its first line (stage 3), not fitted afterwards.

**D. Runs of the model, replayed on the code.** The simulator writes runs of a model as data:

```sh
quint run lib/spec/mcg.qnt --main fanout --mbt --n-traces 200 --max-samples 200 --max-steps 40 --seed 0x1 --out-itf "runs_{seq}.itf.json"
```

Each state of such a run names the action that was taken and the values that it picked. A small test driver in Rust reads a run, calls the same action on the code, and compares the state after each step with the model's state. This is the strongest check that this plan has, and it is cheap for code that has no clock and no tasks. So:

- The flow core is replayed against `mcg.qnt` and `lcg.qnt` (stage 3).
- The state of a component is replayed against `component_state.qnt` with the kit (stage 4).
- A host's changes are replayed against `drasilib_unit.qnt` through the public API with the kit (stage 6).

This export was tried for this plan with Quint 0.35.0 on `mcg.qnt` and it works: each state of a run holds the world (`fanout::mcg::w`), the action (`mbt::actionTaken`, for example `create` or `take`) and the values that it picked (`mbt::nondetPicks`). Two things to know: `--mbt` is marked experimental, and with more than one run the file name needs the place-holder `{seq}` (`--out-itf "runs_{seq}.itf.json"`), or the command fails. The first step of stage 3 builds the whole loop on one example graph. Write the driver in this repository: adding a crate for it from outside needs the owner's word.

**E. The defects that have happened, and the stories.** `../background/known-defects.md` lists 52 defects that the Computation Graph has had. For 36 of them a rule forbids the defect. Each of those 36 becomes a test that is named after its rule and says which defect it is. `../background/tutorial-stories.md` holds stories from the tutorials of Drasi Server, and `../tutorial_graphs.qnt` their graphs: each story becomes an end-to-end test, first with the kit (stage 8) and then with the real plugins (stage 10).

### 5.4 When the code and a model disagree

| What you see | What to do |
|---|---|
| A rule test fails, and the code does what the old design did | The code is wrong. Fix the code |
| A rule test fails, and the test asks for more than the rule says | The test is wrong. Correct it, and say so in the report with the text of the rule |
| The code cannot follow the rule: two rules ask for different things, or the rule leaves a case open | Stop. Make the smallest example with the example graph. The primary asks the owner. A model keeper changes the model first |
| A replayed run diverges | Find the first step where the states differ. That step is a defect of the code, a defect of the driver's mapping, or a behaviour that the model leaves out. Report which, with the run |
| The models do not cover the behaviour at all | See 5.5 |

Never close a difference by changing the model to say what the code does.

### 5.5 What the models do not cover

`lib/spec/README.md` (Status) has a table of what each area's models cover and what they do not. Section 12 of the rules page lists the rules that no check tests. For behaviour outside the models, the tests of the code are the only check, and nothing says what is right except the owner. Known areas: what a record holds (schemas, transforms, the chain in an id), delayed work, lengths of time, the steps by which the graph carries out a change, the delivery of a reaction to its outside system, the changes of one transaction of a source as one unit, several instances and the bridge between them.

When a step needs behaviour there:

1. Look for a rule that already says it. Often one does.
2. If none does, the step stops and the owner is asked. The answer becomes a rule on the page before it becomes code.
3. The code that keeps such behaviour from today is kept as it behaves, and moved onto the new contract unchanged.

### 5.6 The model checks during the overhaul

The models do not change in most steps, so their checks do not run in most steps.

| When | Run | Time |
|---|---|---|
| A rules page or a picture changed | `python3 lib/spec/rules.py --check` and `python3 lib/spec/pictures.py --check` | Seconds |
| The header of a model changed (a difference was closed) | `quint typecheck lib/spec/<model>.qnt` and `python3 lib/spec/rules.py --check` | Seconds |
| A model changed (the owner agreed) | `python3 lib/spec/check.py --filter <model> --jobs 2`, then `python3 lib/spec/mutants.py <model>` | Minutes |
| A property or an example graph changed, and at Gate A | `python3 lib/spec/check.py --jobs 2`: 1,344 checks | About an hour, alone on the machine |
| Code that `component_state.qnt` defines changed | `python3 lib/spec/conformance.py` | Minutes |

When a step closes a difference, it deletes that entry from "Where DrasiLib differs today" in the model's header, in the same commit. That is the one change that a worker's brief may allow in a `.qnt` file, and it is a change of a comment only.

## 6. The stages

Each stage lists its steps, where today's code is, and its gate. The counts and paths were read on 2026-12-30 by text search: each is an upper limit, and the first step of a stage confirms them on the commit that is checked out.

### Stage 0. Set up, measure, confirm

No file of the code changes.

- **0.1 Tools.** Rust 1.95.0 with clippy and rustfmt (`rust-toolchain.toml`). cargo-nextest at the version of `.github/scripts/install-nextest.sh`. Quint 0.35.0. A Java runtime for the model checker, with `JAVA_HOME` set. Python 3.11 or later. The system libraries that `make clippy` and the plugin builds need (libjq with `JQ_LIB_DIR`, the protobuf compiler, cmake). A container runtime for the tests that start Redis. Report what is missing. Install nothing without the owner's word.
- **0.2 The baseline** of section 4.2, and the benchmarks of section 4.6.
- **0.3 The state of the tests.** `make test`, `make clippy` and `python3 lib/spec/conformance.py`. Every failure is written down before anything changes, so that no later failure is blamed on the wrong step.
- **0.4 The slots** of section 3.3, each built once so that its build folder is warm.
- **0.5 The inventory.** Four surveyors confirm section 7 on the commit that is checked out: the ways to declare a query, the contract of a component, the code of the data path, and the duplicates and plugins.
- **0.6 A working folder outside every repository** for what is not source: the timing log (`DRASI_OVERHAUL_LOG_DIR`), the build folders of the slots, the results of surveys, the briefs and the reports.
- **0.7 Report to the owner**: the machine against the reference numbers, the failures of 0.3, what is missing, how many slots. Ask the two questions of section 3.9.

**Gate:** the owner has the report, and has answered about commits and the branch.

### Stage 1. Take out what has no place

Only deletions and the moves that they need. Nothing that stays changes its behaviour. Less code goes into the hard stages.

**The rule:** `drasi.continuous-model/query` is the only component that processes Continuous Queries, and a query is declared in one way: as an entry of a graph definition. `Query::cypher` and `Query::gql` stay, because they write that entry.

What stays:

```yaml
continuousModels:
  big-orders:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total"}
```

```rust
let builder = DrasiLib::builder().with_continuous_model(
    "big-orders",
    Query::cypher("MATCH (o:Order) WHERE o.total > 1000 RETURN o.id AS id, o.total AS total")
        .input("orders")
        .state_store("disk"),
);
```

What goes (section 7.1 has the files and the counts):

- **The query form**: `QueryConfig`, `AssignedQueryConfig`, `ResolvedQueryConfig`, `QueryInputConfig`, `QueryConfigBuilder`, `ContinuousModelConfig` with `AssignedContinuousModelConfig` and `ContinuousModelEntry`, `DrasiLibConfig.continuous_models`; `add_continuous_model_config`, `add_continuous_model_with_handle`, `update_continuous_model_by_name`; `declare_query`, `add_declared_query`, `AuthoringOperation::Queries` and `QueryUpdate`; `graph/runtime/query_assembly*` and `graph/runtime/graph_query*`.
- **The pipeline builder**: `DrasiLib::pipeline()`, `graph::PipelineBuilder`.
- **The queue that only they build**: `RankedInputQueue`, `ordered_heap`, and every arm for `DesiredPipe::Ranked`.
- **The helper source for delayed work**: `drasi.source/query-scheduled`, `QueryScheduledSource`, `QuerySchedulingResource`, where only the two paths above use them. A definition entry does its delayed work without them today.
- **The wrapper factory and the hooks that choose a query factory**: `ContinuousQueryFactory`, `QueryAuthoring`, `QueryConstructor`, `QueryConstruction`, `with_query_factory`, `register_query_factory`, the Host SDK's `query_factory` on `PluginLibrary` and `PluginRegistry`. The plugin's own factory, registered under its kind, is the only factory of a query. A second plugin that marks itself as a Continuous Query is refused when it is registered.
- **The second query component**: the test query of DrasiLib's unit tests (`lib/src/graph/query/fixture.rs` and `fixture/`, 3,342 lines, `graph::test_query_factory`).
- **The second trait named `Query`**: `queries::Query`.
- **The separate start of queries that only the form reaches**: `Runtime::start_queries`. A definition entry also reaches `start_query`, `stop_query`, `query_members` and `query_needs_stop` (through `start_component` and `stop_component`), so those go in stage 4, where the order of starts changes.
- **Dead code**: section 7.6.

Steps. The order is the order in which the code compiles: the pipeline builder takes the form's type, the form's unit tests reach the test query through the form, and the test query uses the wrapper and the scheduling resource. Three surveys sorted every file, test and caller before this list was written.

- **1.2 Free the reads that an entry shares with the form.** The schema report, the graph metadata and `component_metrics` read a definition entry through the form's types (`ResolvedQueryConfig`, `AssignedQueryConfig`): they read the ID, the text and the language from the entry instead. `component_handle`, `resource_users` and `remove_unused_resources` move out of the form's folders, because every component uses them.
- **1.3 What an entry cannot say yet.** A test first, then the fix: the default state store of a definition (`defaults.stateStore`) is the store of a query entry that names none (today such an entry gets a memory store without a word). And one behaviour to keep in mind for stage 6: the form deletes and makes again a persistent query on a running instance, and an entry needs a stop and the `retire` directive.
- **1.4 Sort the tests that use a path that goes, then move or delete them.** Stage 5 deletes the old data path and the tests of its parts, and stage 9 writes the tests of the Host SDK again. Moving such a test to another way of building a query now is work that is thrown away. So each test that builds a query through a path that goes is put into one of four groups:
  - it tests the path itself (the form, the pipeline builder, the ranked queue, the wrapper, the test query): it is deleted with the path;
  - it tests a part that stage 5 replaces (a pipe, the QoS channel, a bootstrap edge, a state lane, the switching of edges, the time merge, the old recovery of the data path) and uses the path only to get a query: it is deleted now, with a line in the list of deleted tests (below), because the part keeps the cover of the tests that use a definition entry until stage 5 removes it;
  - it tests behaviour that stays (the lifecycle, the change API, a definition, the configuration store, logs and metrics) and needs only some component: it moves to one shared pass-through model in `test_fixtures` (inside `lib/src`) or to a scripted component (in `lib/tests`);
  - it tests behaviour that stays and needs a real query: it moves to a definition entry in `lib/tests`, where the query plugin is loaded. A test that builds a graph directly may bind the query's `processing` slot by hand, as the compiler of a definition does.

  The run of step 5.0a sorts the tests without reading them: a test that fails there needs data. A test that needs a real query is deleted here with a line in the list, and its line names step 5.8, where a real query runs again.

  The list of deleted tests is a file in the working folder outside the repository: the test, what it tested, and the rule whose test replaces it in stage 5. The reviewer of each step reads it. One writer for each file. The steps, each of a size for one worker:
  - the callers outside `lib/src`, one step for each group of test programs: `lib/tests`, `lib-integration-tests`, the Host SDK, the Stockroom example (the only caller that is not a test), and `application_host.rs` by itself, test by test, because its eight tests share one helper;
  - the unit tests that test the form or the test query themselves: deleted, each with the name of the test that covers the same rule for an entry, or the note that the rule is gone;
  - the shared pass-through model, then the unit tests that need only some component, file by file;
  - the unit tests that need real query results: moved to `lib/tests`, or deleted with a line in the list where a test there already covers them.
- **1.5 Delete the test query** and the test-only code that only it uses.
- **1.6 Delete the public query form**: `continuous_model_ops`, `QueryConfigBuilder`, `BuildWithQueries`, `DrasiLibConfig.continuous_models` and the names they export.
- **1.7 Delete the form's run path**: `AuthoringOperation::Queries` and `QueryUpdate`, `prepare_queries`, `query_assembly/`, `start_queries`, the refresh of query inputs and what only they call.
- **1.8 Delete the pipeline builder, the ranked queue and the helper source for delayed work**, with the `priorityQueueCapacity` setting and the branch of the definition compiler that makes that source.
- **1.9 Delete the wrapper factory, the hooks and the form's types.** Before the wrapper goes, compare what it publishes for the query kind (the descriptor, the lists of capabilities, the answer about rebuilding state) with what the plugin's own factory publishes, and make the plugin's own the one that is right. The refusal of a second query plugin moves to the registration of a factory, with its test. The query plugin's own factory has the same type name as the wrapper and stays. The stored copy of the query form (`queryConfig`, `QUERY_DECLARATION_FIELD`; `DECLARATION_FIELD` in the Host SDK) goes here: it is a whole copy of the query form inside a query's settings, and it names the query's inputs, its bootstrap provider and its state store, which no setting may do (a line of `choices.md`).
- **1.10 Delete the dead code** of section 7.6 that the compiler confirms.

A step that removes a name also changes the list of names in `xtask/src/bin/runtime-architecture/report.rs` and the lines of `lib/AGENTS.md` that describe it.

**Gate:**

- No name of the "goes" list is in the workspace. The gate's script is a list of greps that each print nothing.
- `make test`, `make clippy`, `cargo fmt -- --check`, `make check-code-names`, `python3 lib/spec/conformance.py`.
- `lib/AGENTS.md` no longer describes the query form, the pipeline, the ranked queue or the test query.
- The report says how many lines went.

### Stage 2. The call sites, on paper

No code. One page, `lib/spec/overhaul/call-sites.md`. The owner judges an API by how its example reads, so the page is examples, not prose. It is the contract for stages 5, 6 and 9.

**Today, as measured (section 7.2):** an author of a source implements 3 traits with 13 required methods and meets 8 to 10 context types. There are two authoring models, one inside the process and one for a plugin, and a proxy between them. A fact is stated up to three times (the claims: in the kind's lists, in the declaration, and on the instance). There are seven ways to hand a record to the graph on the source's side alone. The smallest source with a factory is about 650 lines in three files, of which about 250 carry no logic of the author.

**What the page must show**

1. **Writing a component.** The complete code, as an author will write it, of: the smallest source; the smallest continuous model; the smallest reaction; a bootstrap provider; a continuous model that keeps state; a source that looks at its readers before it pushes; a component with delayed work. For each: today's code beside it, with the line counts.
2. **Testing a component** with the kit: a test that puts the author's component into a small graph, sends records, and checks what comes out, in a few lines.
3. **The host.** The whole list of public methods of `DrasiLib`. Start from the 33 methods of `lib/src/lib_core/api.rs` with `builder`, `start`, `stop` and `shutdown`. For each of the other public methods (section 7.5): it goes, or it stays and why. The same for the methods of the builder.
4. **The definition.** In YAML: the choice between a memory graph and a logged graph; the way a component starts (B1 to B3); the settings of a port (its transforms, the size of its buffer) and the window of the join; a connection, which has no parts of its own (K2).
5. **The prior art** that each choice follows.
6. **What could not be settled**, as questions for the owner (section 3.8).

**What the contract of a component must meet.** Each line follows from a rule or from the owner's words.

1. One contract, the same inside the process and in a plugin. The boundary of a plugin is DrasiLib's business, not the author's.
2. An author writes the settings, the ports and the work. No fact is written twice.
3. A hook that has nothing to do is not written.
4. One way to send: push a record to an OUT port (C2). The answer comes back at once: accepted, or refused with the reason (F3, C3). The author never numbers, names, stamps or encodes a record (C9).
5. One way to receive: the component is given one record at a time, in the order of the join (C5), marked late when it is late. What it read, what it changed in its state and what it pushed are one transaction that the author does not manage (C6). An error undoes the step.
6. State through the step: a state store and an index store, or none (C7). The same code runs in a memory graph and in a logged graph.
7. Starting is the graph's work (B1 to B7). A component that can give its present state has one method for that. An author writes no protocol.
8. A sender can ask where each reader is, how fast it reads and what it is doing (S7), can change the size of a buffer (S8), and can check before a push whether a reader would lose its place (S9).
9. Delayed work: the component asks to be told at a time, and the notice arrives as a record through a port (C10).
10. Two times, by name: Source Time and Graph Time (C8).
11. The component never sets its state. It answers a hook with success or an error (P3).
12. The outside system is the component's own business. The most that the graph asks of a reaction is that it says when it has delivered.

**A sketch of the size to aim for.** It is not the design: the page of this stage is. It shows only how little an author should have to write.

```rust
#[derive(Settings)]                        // the settings, their schema and their defaults, once
struct Threshold { min_total: f64 }

struct BigOrders { min_total: f64 }

impl ContinuousModel for BigOrders {
    const KIND: &'static str = "example.continuous-model/threshold";
    type Settings = Threshold;

    fn ports(ports: &mut Ports) {
        ports.input("orders");
        ports.output("big");
    }

    fn build(settings: Threshold, _: &Build) -> Result<Self> {
        Ok(Self { min_total: settings.min_total })
    }

    // One record in, at most one record to each OUT port, one transaction (C6).
    async fn step(&mut self, record: Record, step: &mut Step<'_>) -> Result<()> {
        if record.number("total")? > self.min_total {
            step.push("big", record)?;     // refused at once if it does not fit the port (C3)
        }
        Ok(())
    }
}
```

**Gate:**

- A reviewer that did not write the page has checked each example against the rules and the twelve requirements, and its findings are closed.
- The points that the rules did not settle are lines of `choices.md`.
- The owner has the page. The work does not wait for his answer (section 2, rule 3): what he changes on the page becomes steps. He reviews the API and the form of a definition as a whole at Gate A, on running code, before any plugin is moved.

### Stage 3. The flow core, written from the models

New code. Nothing of the engine changes yet.

**What it is.** The flow of data as the models have it, and nothing else: the buffer of an OUT port with a position for each reader, the join, a step, what a reader does when its sender stops, fails or waits, a reader that loses its place, the three ways to start, the complete restart, the switch, and for a logged graph the one line of writes.

**How it is built.**

- **It mirrors the model.** One function for each action of `mcg.qnt` and `lcg.qnt`, with the same name and the same inputs. One state that can be compared with the model's world.
- **It has no clock, no tasks and no input or output.** The Graph Time is an argument. The store is an interface with a memory version. So a run of the model replays on it in microseconds, and its tests need no waiting.
- **It is a crate of its own**, small, that `drasi-lib` depends on: `drasi-graph-flow`, in `graph-flow/`. A change to one file of `drasi-lib` costs about a minute before a test can run (section 4.2). The flow core will be changed and tested thousands of times.
- **A record is stored once.** A buffer holds the record, and a reader holds a position (C2).
- **It records its actions.** Each call of an action can be written out as one event, with the values that the model's action takes. Stage 5 uses this for evidence C.

Steps:

- **3.8 What the joined models do not have yet, at the seam**: a component that changes the size of a buffer (S8, S9) passes through `GraphFlow` as the data step that it is in `mcg.qnt`; new OUT ports on a component that has no object. Each with rule tests. The joined models get the sizes in their instances when the owner agrees to that change of a model.
- **3.5 The logged graph**: in the flow core (one set of actions for both graphs, the log as a parameter; 18 of 18 actions; the model's runs replay, with wider graphs of the crate's own for the situations that the example graphs of the models cannot reach). An independent review found 11 points, and 8 are repaired. Open, for stage 7: a process cannot start from a store that has data, so L4 and A16 hold only inside one process; what a new process takes for the Graph Time, for what a source was told is accepted, and for the count of builds of a component (`born`) is in no model and no rule, and the owner decides it first; after a crash the caller gives the components that the definition has (`GraphFlow::crash`, LG5), and a host must not report a component as added again before the flow has accepted its removal (the model has no such step, and the code does not refuse it); the engine fills the list of reactions from the roles (a reaction that is left out is given records that the store does not have); L5 is refused by the engine (7.1); a store that fails, an object exchanged in one step, and adding or removing a component in a logged graph are in no model (the core refuses each); the runner's part for a logged graph (seven items in the engineer's report).
- **3.6 The properties of the models as checks in Rust**: done. Each property of the four data-flow models that is a statement about one state is a function with the model's name (`graph-flow/tests/flow/properties.rs`; a table test compares the list with the models), checked after every step of every recorded run and of random scripts with fixed seeds for the memory graph and the logged graph, alone and with the states (`random_scripts.rs`, `random_states.rs`; a campaign: `DRASI_FLOW_SCRIPTS=200 DRASI_FLOW_SEED=1000` in a release build, 17.6 million steps in about three minutes). Open: one property of `graph_flow.qnt` breaks in a case that no example graph has, and the code is as the model (two readers without bootstrap that began before the first object of their sender; the test is ignored with the finding until item 3.9 lands: the owner answered with rule G10); no property of a model names what the flow must follow after a crash, so a crash that forgets a component is caught by the comparison with the model's runs and not by a property; the two properties that count the user's requests are checked in the scripts only, because a recorded run does not name the requests; the runs of `unit_flow` get only the properties of the flow alone; the scripts have no store that fails, no exchanged object and no component that is added at run time.
- **3.9 Rule G10 in the models and in the code** (the owner, 2026-12-30, register line 104): a component that does not load from its inputs takes its place on them only when each of its senders has an object, and the graph names the sender that it waits for. The models, the rules page, the register and the broken-rule tests are changed, and they landed here together with parts 1 and 2 of the code as merge 57, after every model check was as expected on a copy. *Part 1, `graph-flow/`:* the guard in `GraphFlow::begin` and in `finish_load` of a component that loads from a provider, the question for which senders a component waits, the recorded runs of the three changed models made again, the lists that the tests compare with the models, and the ignored test as an ordinary one. Done (merge 57, brief `lib/spec/overhaul/briefs/rule-g10-part-1.md`): the new reason is `Reason::SenderHasNoObject`, and the question is `GraphFlow::senders_without_an_object`. It was started while the model checker still ran on the changed models, after the simulator had found nothing; the check of the first changed model has ended since, with all 164 checks as expected. *Part 2, `graph-runner/`:* a wait is no error in `settle`; a loaded component keeps its load as complete and takes its place later; `Runner::idle` returns during the wait; `ComponentFlow` names the senders without an object. Done (merge 57, brief `lib/spec/overhaul/briefs/rule-g10-part-2.md`): `ComponentFlow::senders_without_an_object`. *Part 3, `lib/`:* a host reads which sender a Running reader waits for, `DrasiLib::idle` returns during the wait, `lib/AGENTS.md`. Done (merge 58, brief `lib/spec/overhaul/briefs/rule-g10-part-3.md`): `ComponentInfo::waits_for_the_object_of`, and two lines of the component log. Its call site is question 29 of the page of call sites. One test is ignored for part 4: `g10_g6_a_reader_waits_for_a_sender_whose_data_stays` (`lib/tests/management/flow_at_a_component.rs`). *Part 4, done (merge 63; found in part 3; brief `lib/spec/overhaul/briefs/rule-g10-part-4.md`; the word is `Runner::object_gone_data_stays`; open: a test of a store that does not close at the dispose):* in a memory graph the controller does not tell the runner when an object goes and its data stays (a planned change whose component keeps its data, G6, on the path where the old object is disposed before the new one is built: `Wired::disposed` with `Leaves::ItsData`). When that build then fails or waits, the runner counts the sender as one that has an object, and a reader takes its place at once, against G10; no record is lost. The runner gets the word "the object is gone and its data stays" for a memory graph, and DrasiLib says it. The runner holds this state and the flow core does not, because the memory model has none for it. The draft of the three parts is `lib/spec/overhaul/briefs/drafts/rule-g10-code.md`.

**Gate:**

- Every action of `lcg.qnt` has its function, and the table test passes for both models (it passes for `mcg.qnt`: 16 actions).
- The replay tests pass for every example graph of `lcg.qnt` and of `graph_flow.qnt` (they pass for the 18 graphs of `mcg.qnt`).
- `python3 lib/spec/overhaul/rule_tests.py --check --groups C,S,B,F,M,L,A` passes, apart from the rules that need the contract of stage 5 (C3, C4, C7, C9, C10, F3, L5): the gate report names each.
- The crate depends on no async runtime.
- The whole test run of the crate takes seconds. Its time is in the report.

### Stage 4. The plumbing rules that changed

Changes in the code that exists: the controller, the compiler of a definition, the management.

The differences come from the headers of `component_state.qnt`, `graph_topology.qnt` and `dependency_wait.qnt`. Read them there: they name the functions. A survey of the code found more than the headers list, and each step below names what it found.

**When each step runs** (section 1.5): 4.1, the growth of the scripted components, the part of 4.5 that puts one state into the events, and the removals of 4.3 that the management still refuses do not touch the controller's data path, and they fill the gaps between other library steps. 4.2, 4.4, 4.6 and 4.7 change the files of the cut (`start.rs`, `stop.rs`, `drain.rs`, `launch.rs`, `compatibility.rs`, `dependencies.rs`) and follow step 5.0c.

**What the code holds back today, and why.** A start waits behind a producer that does not run only on a connection that gives starting data, because the old data path reads starting data from a running producer. A subscriber is not built, or is Blocked, while its producer is in the graph and not built, because a start needs a bound connection (no header lists this one). Both reasons end with the old data path: in the flow core a reader whose sender does not run waits in the flow, and its state is Running. So these holds are deleted after the cut, not worked around before it.

**The scripted components first.** Before the tests of this stage are written, the scripted components of `lib/tests/support/scripted.rs` learn to fail while they run, to record the stop mode and every published state, and to make a connection and a slot that do not fit.

- **4.1 Name the tests.** A surveyor maps the tests that exist to the rules P, K, T, D, V and W. A writer renames them. `rule_tests.py` then shows what has no test, and a test writer fills that list.
- **4.2 A producer that does not run changes nothing at its subscribers** (P4, W3, G2).
  - A start is no longer held back behind a producer that does not run (`decide_start_members` in `lib/src/graph/engine/controller/start.rs`, `ActivationCoupling::RequiresRunning`).
  - A failure of a producer is no longer put on its subscribers, and a failure of a subscriber no longer stops its producer (`propagate` in `controller/stop.rs`, `propagate_failure`, `fence_producer_on_failure`).
  - A producer no longer waits for its subscribers (`require_downstream_ready`, `waitForSubscribers`, `starts_after_subscribers`).
  - No order of builds, starts and stops between a producer and its subscriber is left.
  - `propagated_stop` also carries a component's own stop after its own failure: that half stays, under a name that says so.
  - Four source plugins declare `starts_after_subscribers`. The field stays in the contracts, read by nothing, until those plugins move.
- **4.3 A producer that leaves the graph** (P5, T3): each started subscriber finishes its work, is stopped with a drain and is Blocked. A removal is never refused. The removals that the header of `graph_topology.qnt` lists as still refused are accepted.
- **4.4 What does not fit is a wait** (P7, T2, D1 to D3): a connection that does not fit leaves the subscriber Blocked with a finding. It is not a failure that ends (`GraphError::Incompatible`, `BindingState::Failed`).
- **4.5 One state.** A component has one published state, the twelve of the model (P1). Today four types carry a state: `LifecycleState`, `ComponentStatus`, and `RealizationState` with `ComponentLifecycle`. One stays. The code takes the model's path at a retry: a retry of a failed creation goes to Creating, and a retry of a started component to Starting. `conformance.py` cannot see these two detours today, because each single change of state is in the model's table: the judgement of a record as a path (4.8) shows them.
- **4.5b What the graph does by itself after a failure** (P3, P8, P9, G9): the graph tries a failed `stop` and a failed `dispose` again, up to its limit; a start or a stop of a damaged component builds a new object; a stop that follows a failure is an abort, not a drain. No header lists these three, and the model has them.
- **4.6 What needs fixing** (P13, V1, V2, W4): the list of what needs fixing and the check of a change are one function. A results view of a producer that waits is started, not held back.
- **4.7 A reader in error** (G9), the plumbing side: a failure that the graph does not retry, that the list of what needs fixing names, and that a start request ends. The flow side comes in stage 5.
- **4.8 The record, judged as a graph** (evidence C, first part), and the replay of `component_state.qnt` with scripted components (evidence D).

**Gate:**

- The three headers have no entry left, apart from the ones that need stage 5: the claims at a port and the pipe of a connection (K2). The gate report names them.
- `python3 lib/spec/conformance.py` passes, with the new graph properties, and `lifecycle_differences.tsv` is empty.
- `python3 lib/spec/overhaul/rule_tests.py --check --groups P,T,D,V,W` passes.
- `make test` and `make clippy`.

### Stage 5. One contract, the engine on the flow core, the kit

The largest stage. It replaces the path that every record takes, and the way a component is written. Step 5.0 is the next step in the library. The contract (5.1) starts when the page of stage 2 has passed its review.

**5.0 The cut.** The old data path leaves `drasi-lib` before the flow core is plugged in (section 1.5 says why). One writer at a time in `lib/src`.

- **What the still graph showed (5.0a, done), for 5.0c and the wiring.** The plumbing takes three things from the data path that the still graph cannot give, and the runner must: the starting state that a `start` hook reads today from its context (it becomes the load of starting data, B1 to B7); the order of the clean-up at a shutdown, which today follows replay progress (it becomes the order of the connections, readers first); and the end of a finite source (a `run` that returns). The loop of a running component has no signal back to the controller but its end. A pipe that fails to bind, a connection that is refused for its claims, and the order rules "start after binds" and "readers start first" have no counterpart in the models and go (choice 21).
- **After 5.0b (done: 504 tests deleted, each with its line in `deleted-tests.tsv`; 1,610 tests of `drasi-lib` pass), open.** The Makefile targets that name a crate on the `exclude` list fail (`make test`, `make test-host-sdk`, `make test-doc`), and so will the workflows under `.github` and the discovery tests of `xtask` that name them: until stage 9 those gates are run for each crate. `make clippy` covers the workspace without the Host SDK; at stage 9 the three features of the Host SDK come back into `CLIPPY_FEATURES` of the Makefile. The benches `fast_path` and `core_workload` need real queries and are no targets until step 5.8. `components/host-sdk/tests/plugin_handled_branch_latency.rs` includes a deleted file (stage 9). The column "back" of the list was set by name patterns and is read line by line at Gate A.
- **5.0c to 5.0e The wiring, in ten slices.** The study `lib/spec/overhaul/surveys/controller-wiring.md` (kept beside the repositories) gives every state change with its place in the controller and the runner's call that belongs there, and the order of work. The answers to its questions are choice 27 of `choices.md`. One writer at a time in `controller/`.
  - *Slice 1, a running graph.* Open after 1b: its tests do not reach a pause of a working component, a drain that is withdrawn, or the answers of `stop()` and `shutdown()` after a panic in a step; the logs of `run` and of a step may not carry the component's scope (not tested); the runner keeps the old name of a component after a rename (slice 3).
  - *Slice 2, failures and ends.* Done. Open after it: the lines that a component logs in `run` and in a step do not reach its log, because the runner starts plain tasks (`Runner::runs`, and the piece that cannot be cut): the runner's `Options` needs a function of the caller that wraps each task of a component, in a joint step of the runner and `lib/` (one test is ignored until then); P8 says that the graph retries a failed `stop` or `dispose` by itself, and the code does not (a step of its own, test first); the keys `propagate_failure` and `fence_producer_on_failure` are still accepted in a definition and do nothing since the spread of a failure went (P4): they are refused, with the reason, in slice 4; after a change gives up its drain, the test shows that the component works on, not that the new setting is applied later (slice 3); `released_sends` is set and never read, and the `Activity` code of `feedback_shutdown` goes with the pipes (slices 8 to 10). The first point of "Where DrasiLib differs today" in the header of `component_state.qnt` (the spread of a failure) is no longer true: the header is corrected with the owner's yes.
  - *Slice 3, changes.* `add`, `connect`, `leaves`, `remove` at the commit; the planner's guard that refuses a change of a setting of a component with a continuous model downstream goes; an exchange of the object by what the change loses; a change of settings on a running object; the late binds go. From the second review of the contract: if the owner chooses it (question on the page, section 9), the caller names the form of `apply` (`Request::whole`, `Request::merge`) and a bare definition is not taken. From the review of slices 1a and 1b (findings 3 and 4): a reader that has run and gets another input, or loses one while its producer stays, is replaced, so that it reads its new senders; a producer that is removed and added again must not leave its reader Blocked (P5), although it gets a new id.
  - *Slice 4, starts and the settings of the flow.* Done and merged. Open after it: (1) a provider that comes late leaves a component with a reader CreationFailed: the runner has the call now (`Runner::replan`, `Start::FromMissingProvider`), and `lib/` uses it in the next step; (2) after the code took a stop of the switch during a drain (line 103 of the register, rule F2): the runner ignores "the switch is off already" for a stop that waited for a commit and finds the drain over, and no test tells that apart; (3) `validate` cannot tell that a store of a plugin has no archive while that store is closed: the kind of the store must declare it from its settings (stage 9, the plugin boundary); (4) the examples of the Host SDK were edited by hand where the two keys of the spread of a failure went, and are not compiled until stage 9. The switch has no key in a definition: it is an operation (`set_flow`), as choice 26 has it.
  - *Slice 5, stores and secrets.* Done in the copy of the tree (the real query runs inside DrasiLib; ports from the inputs; stores, identity, secrets), to be merged after slice 2. *5b* is done too (the graph said Settled too early; `validate`, `preview` and `apply` tell a need that is not met). Open after 5b: `enableArchive` on a store in memory is still ignored (slice 4); a store of a plugin that is not open is not asked about its archive by `validate`; no run shows the second cause of the early Settled alone, and the test `p12_g1_the_graph_is_changing_until_a_resume_has_returned` also passes without the repair, so it pins nothing and is repaired or removed in slice 7; a change that makes a running query wait leaves its reader Quiesced and the graph Changing for ever (slice 3, item 8 of its brief). *5c*: the state of a component on disk, written in the same transaction as its indexes (today the state stays in memory, and after a restart of the process the query begins again); it needs the runner's store of state to take part in the session of the index store. Garnet as a store was only compiled.
  - *Slice 6, the library's own components.* Done and merged: the program's input (`Entry::program_input()`, `core.input(name)?.send(..)`), a reaction that is a function of the program (`on_change`), the results view, `with_component_fn::<C>(..)` as the one way to give a component that the program builds, the topology source and the source of configuration changes (choice 35). Open after it: a results view asks every 5 ms for the end of its load (the runner gets the signal in the next step); a renamed reaction that is a function waits until the program gives the function under the new name, and no test shows it; the state of the two sources is in memory, so no test covers them after a restart of the process (5c); `lib/src/test_support/old_form.rs` keeps old-form components for tests until slice 10; outside the build, the Host SDK, the redb configuration store, `lib-integration-tests`, `examples/`, `lib/benches` and the stockroom guide still use calls that went (stages 9, 10 and 12), and four documents for people describe the old API (the list of 12.5).
  - *Slice 7.* The tests that still build old objects. A survey (`lib/spec/overhaul/surveys/old-path-removal.md`, kept beside the repositories) sorts every module and every test of `lib/` first, and gives the thirty steps of slices 7 to 10 in their order. Steps 1 and 2 (the kit of the tests) are done; step 7 in part (96 tests of the compiler still begin with `older::in_this_test()`, and go with steps 17 and 28); steps 3 to 6, 8 and 9 are done (moves of tests only); steps 11 to 16 are done; the rest of step 10 and step 19 are in work, and steps 17 and 18 beside them.
  - *Open after the seven repairs of the controller and the runner (done).* A lost resource was not tried for a component of an isolation group. The repairs of the store at a cut step and of the pruning recorder were not tried with the Garnet store. The pruner still stops after the graph has released its stores; no fault was seen from it.
  - *Open after the tests of fourteen rules of the plumbing and of the definition (`lib/tests/management/rules_{plumbing,definition,findings}.rs`: 57 tests, none ignored).* The repairs of the definition and of the plumbing are done (choices 42 to 44). K1 is done too: `graph()` is one picture (choice 47). Not reachable through the written form: the cause "a required slot that is not bound" of T1 (an entry that names no `stateStore` gets the store in memory), and a scope requirement that only the host can meet (no `Need` of the contract asks for one). Open after the repairs (done; choices 43 and 50): when a program opens a stored configuration and the plugin of a component is back, the instance matches the component once and stores the result as a new revision. The unit model gives a new instance the stored revision (U1), so the match must be used and not counted as a change (choice 50). The same holds for the older write at open that makes the stored form normal. It waits for step 28, which has the same files.
  - *Open after the repairs of the life of a component and of the plumbing (done; what a host sees is choices 41 and 44).* (1) A start of a component that failed after it began (a reader that lost its place) answers `OperationFailed` with the failure as text; a form with the typed failure is for the review of the API. (2) The model tries every failed `stop` and `dispose` again up to the limit; the code tries again only a failure that can pass (choice 44). The header of the model does not list this difference, and it is corrected only with the owner's yes. (3) Not run: two cases of the export without a plugin, which were only read in the code (item 14 of `lib/spec/overhaul/briefs/lib-findings-3.md`); the place and the data of a reader after a rename of its producer, by themselves; an input to a source with no OUT port, outside a preview. (4) `stores::a_value_of_the_environment_reaches_the_component` fails when the test program is run directly with many threads, and passes when each test has its own process (`cargo nextest`); the cause is not known. (5) The order of starts that holds a start behind a producer that does not run is left only in the older data path (inputs with the policy `RequiresRunning`), and goes with it. (6) Seen on the way: an `Entry` has no way to set a description; `core.components()` does not list a service; the kit's `Script` has no count of live objects. (7) For the documents for people, when they are updated: the reference of errors lists two refusals of the export that no longer exist.
  - *Open after the first part of step 15 (done).* The page of call sites has `Ended { last_on_disk }` and `add_plugins`, and the code has neither yet. `cargo doc` fails on links that were broken before the step. The crates that are out of the build until stage 9 (the Host SDK, the instance host, the bridge, the integration test programs, the examples) still call methods that are gone.
  - *Open after steps 14 to 16 (done).* (1) The counts of a component are merged (choice 46). Thirteen tests of the counts and the traces of a query itself wait for step 5.8 (their lines in `deleted-tests.tsv`). Through `DrasiLib` the rate of a reader is tested only within bounds, because the clock follows the system; the exact value is tested in `graph-runner`. Only tests call `Runner::readers` now. (2) `definition/compile/predictable.rs` and `HostFacts::with_predictable_component_ids` have no caller in production code. (3) Of `graph/query` three files are left for step 17 (`query.rs`, `bootstrap`, `scheduling`), and `GraphControl::output_catalogue` is left for step 25; only tests call it. (4) Not in the build, and they name what is gone: the two benchmarks of `lib/benches`, `lib/tests/fixtures/query_semantics.rs`, the Host SDK, the test programs of `lib-integration-tests`, the examples, and the program of the developer guide. Stage 9 and stage 12 have them. (5) `stores::a_value_of_the_environment_reaches_the_component` passes when each test has its own process and failed 6 of 6 times when the test program ran with 64 threads; the cause is not known. `shutdown_outcome_graph_resource_multi_thread` failed once in a copy and passed 100 of 100 runs in this tree.
  - *Open after the one picture of the graph (done; choice 47).* (1) The engine's own type of a graph is still public as `drasi_lib::graph::Graph`, beside `status::Graph`: about 20 test files build it. It leaves the public names with the older component form (step 20 and after). (2) Out of the build and not compiled: a test of the Host SDK lost its assertion on the merged schema; the report tool `xtask/src/bin/runtime-architecture` names the removed view in a text. (3) Documents for people that describe the removed view, the event log of components or `graph_schema()` are not changed (`lib/docs/runtime-architecture.md`, the maintainers guide, the remaining-work document, the program `lib/docs/developer-guide/stockroom`): stage 12.
  - *Open after steps 17 and 18 (done; choice 48).* The older spellings of section 4.6 of the page are refused with what to write (done; merge 21). Left from it: the examples of the Host SDK tests still write `as`, a port as part of a text, and `completion` (stage 9); `Entry::input` of the builder takes only a name, so a port is given in the written form or with the settings of the input (for the review of the API at Gate A); a bridge between isolation groups in a stored configuration is not looked at (stage 9). With no brief yet: (1) The key `graph` is an unknown key, so a logged graph cannot be declared, no text of a refusal names it, and `stateStore` is not refused in a logged graph (stage 7). (2) Steps 27 and 28 still read what the keys chose: the pipes, policies and recovery requirements of the engine, `readiness_required`, `input_merge`, the same fields in `configuration_change.rs`, and `Wait::WaitForSubscribers`; the compiler gives each connection of the older form a bounded pipe of 32. `AwaitedPart::Resource` is never made now. (3) Changed for the older form only: a source that must start after its readers, whose reader takes its starting state, is refused. (4) Not compiled: the redb configuration store and the other crates out of the build.
  - *Open after step 19 (done).* (1) The bench `core_resource_soak`, which now builds a whole instance for each cycle, fails now and then on two worker threads: in 1 of 16 runs of 1,024 cycles and in 2 of 2 runs of 16,384 cycles in an unoptimised build. The text of one failure at 16,384 cycles was read: "Tokio task count did not return to baseline". So a task of an instance is still alive for a moment after `shutdown` has returned; which task is not shown. A candidate, from reading: `DataFlow::close` in `controller/data_flow.rs` aborts the task that carries the events of the runner and does not wait until it has ended. The live memory did not grow in the runs that passed: 0 bytes in 11 runs whose numbers were read, 700 bytes in one, and no slope at 4,096 cycles. The bench passes on one thread. Repaired (merge 37): the task that reads the events of the runner was aborted and not awaited; `close` waits for it now. Still open: on many threads the bench fails now and then on memory, by one step of about 3,000 bytes that does not grow with the cycles, and the cause is not found; and, from reading only, the pruning takes its task handles out before it awaits them (`halt`), so a shutdown that is cancelled there and called again does not join them, and `start` aborts an earlier run without a join. No gate runs this bench. (2) Done with step 28: the key `feedbackShutdown` is refused from the table of removed keys. (3) `observe_resources` and `observe_plugin` have no caller outside tests (step 30). (4) A source of the contract gives no reader of its schema, so `component_schema(name)` has nothing to read for it: what a source of the contract says about its data is the schema of its OUT port in `graph()`; `component_schema` leaves with the older traits (step 23). (5) The crates out of the build still call the removed doors (stage 9).
  - *Open after step 20 (done; merge 23).* No code of the older component form runs. What is left of the older data path has no caller but its own unit tests, and steps 21 to 27 delete it (21 and 22 in work). `ComponentHandle::start` no longer waits to its deadline on a Blocked component that asked for downstream readiness: that readiness was of the older data path. The Host SDK, which is out of the build, still names `OutputCatalogue` (stage 9).
  - *Open after step 28 (done; merge 24).* (1) The refusal "persistent data needs a configuration store that keeps the component IDs" went with the claims, and nothing replaces it. The unit model keeps the data of a component of the builder's definition from one instance to the next, also when the configuration is not kept; the code gives such a component a new ID at each seed. What names the data of a component across processes is decided with the state of a component on disk (stage 7). (2) The engine's matcher (`controller/compatibility.rs`), `KindCapabilities`, `DerivedSetting` and `Rule::R1` still have the older form (step 29). (3) `management/isolation.rs` and `export::bridged` have no input until the compiler generates a bridge again (stage 9); a definition with a crossing between two isolation groups is refused, and a test says so. (4) A source with a bootstrap provider of the older form is refused; the flag `bootstrap_coordination` of the plugin SDK stays until the plugins that set it move (stage 11). (5) An unqualified secret reference in an isolation group with only a store of the program compiles and is refused at the build check. (6) The tests of the Host SDK and of the redb store, which are out of the build, still use removed calls (stages 9 and 10).
  - *Open after steps 21 and 22 (done; merge 25).* (1) The stored form has no `scheduling` entry any more: only the scheduled source of the older query answered it, and delayed work is part of the query component (choice 52). (2) The compiler still refuses the kind `drasi.source/query-scheduled` with a text that is no longer true; it moves to the table of removed kinds (step 23, in work). (3) The Host SDK and `lib-integration-tests`, which are out of the build, name deleted items (stages 9 and 10). (4) The technical reference still describes the scheduled source and the `scheduling` refusal: a document for people, left as it is.
  - *Open after step 26 (done; merge 29).* (1) The observations of a query that a plugin could send left with the values of a query transaction: only the stateful continuous model of the older SDK sent them, and the query component does not. A component that calls them gets "unsupported". (2) Two settings of `TelemetrySettings` (`with_handled_branch_latency`, `require_plugin_query_observations`) and the names of the lost series in the metric catalogue of the contracts have no effect any more. They go with step 8.6. (3) What a hook of a component can reach stays until the plugin boundary decides it (stage 9): the emitter of metrics of a plugin, the spans of a plugin, and the span that a component opens for a unit of its own work. (4) Whether `instance.telemetry` as a whole leaves the written form is for the owner (question 23 of the page): nine keys are left there, and the agreed page sets telemetry on the builder. (5) The technical reference, an example and two documents of the Host SDK still name what went: documents for people and crates out of the build, left as they are.
  - *Open after steps 23, 24 and 25 (done; merge 34).* (1) Left on purpose for step 27: `DataAvailability`, `dependencies::connecting`, and the places of `graph/pipe/qos` that lost their last caller. (2) The stored forms changed with no migration: the owner record of the pruning is a list of IDs, and the record of a change has no `recovery`, `waitForSubscribers` or `subscriptions`. (3) `DrasiLib::component_schema(name)` now gives the schema that each OUT port of the component declares, which `graph()` gives too (question 28 of the page). (4) Not compiled, and they name what is gone: `lib/benches/{core_workload,fast_path}.rs`, `lib/tests/fixtures/query_semantics.rs`, and a fixture of the Host SDK that expects the older text of the refusal of an internal kind (stages 9 and 12).
  - *Open after step 27 (done; merge 39).* (1) Every configuration that the older code stored is refused, also when nobody chose a pipe, because the older form wrote a pipe for each connection (choice 55). (2) `PipeRequirements`, `PipeCapability`, `PipeError` and `validate_reaction_completion` stay in `drasi-contracts`: plugins in the build use them, and they go when the plugins move (stages 10 and 11). (3) Not compiled, so not proven: the edits in `lib/benches/fast_path.rs` and `core_workload.rs` (they are no targets), and the test of `xtask/src/bin/runtime-architecture/report.rs`, which names more types that are long gone. (4) Code out of the build still names pipes: `examples/runtime`, `examples/lib/{observability,with-rocksdb-index}`, the stockroom of the developer guide, `host-sdk`, `bridge`, `instance-host`, `lib-integration-tests` (stages 9 to 12). (5) One method is left without a caller for step 29: `ComponentFactory::record_schemas`.
  - *Open after step 29 (done; merge 45).* (1) The registry holds `TypeDescription` (crate-private, one implementation over a type of the contract) with ten methods; `PluginSet::component_types` gives it, and the Host SDK and the instance host must follow at stage 9 (the list is `.overhaul/scratch/op-29/for-30.txt`, second part). (2) Declarations, claims, fingerprints, `Assessment` and `UpdateBoundary`, `KindSites`, `check_dependency`, `Incompatibility`, `InputBinding` and the port formats stay in `drasi-contracts`, because plugins and common crates of the build use them; they go when the plugins move (stage 10). (3) `drasi-lib` makes no `Rebootstrap` any more; the variant stays for the same reason. (4) `shutdown_outcome_graph_resource_multi_thread` failed once in a full run with "task 10 was cancelled" and passed in 60 repeats: a fault to find, with its own brief.
  - *Open after the repair of the shutdown test (merge 49).* (1) The bench `core_resource_soak` has another cause and is left: with the repair 2 of 8 runs of 1,024 cycles on several threads failed on memory, because the first sample is sometimes up to 1,120 bytes low and the limit is 1,024; every later sample is the same number. Why the first sample is low is not found. (2) When the `stop` of a component outlasts the limit of a shutdown, a later `shutdown()` is complete and still returns the first timeout as its error. No model covers a shutdown; decide at the review of stage 8. (3) The two owners of one supplied resource (`PendingComponents.resources` and `graph.rejected_resources`) go with `provide` and the batch at stage 6 step 11; the shared mark stays as the one place that keeps a successful cleanup from a second call.
  - *Open after step 30 (done; merge 48; the removal is complete).* (1) For the owner's review: `GraphCleanupError` no longer has a retry that a host could call, because nothing called it; an instance that failed to build and also failed to shut down is dropped with the error, and that path has no test. (2) Public names that left `drasi_lib` for `drasi_contracts`, or that are now only at `drasi_lib::observability`, `::schema`, `::config` and `::builder`, are listed in the report of the step (`.overhaul/scratch/op-30/`); the Host SDK and the instance host follow at stage 9 (`graph::ComponentState::open` is gone). (3) Kept for a later step and not unused: for stage 6 step 11 `ComponentConstruction::External`, `BindingToken`, `external_bindings`, `ComponentBatch`, `TopologyBindings`, `ChangeRequest::provide`; for step 10 `GraphBuilder::retry_limit`; for stage 9 three `ManagementError` variants and `with_plugin_span_collector`. (4) The worker traces and the setting `telemetry.linkLimits` have an effect only in tests with `otel-context`. (5) Documents for people still name deleted items (`managed-configuration.md` and `telemetry.md` of the reference; the architecture, maintainers, remaining-work and developer-guide files): they wait for the owner's update of those documents.
  - *Unused code that the compiler does not report.* `lib/src/lib.rs` allows unused code for the whole crate until the old data path is out, so a clean compile does not show it. On 2026-12-30, with the allowance overridden (`--force-warn dead_code --force-warn unused_imports --force-warn unused_variables`), the compiler names 297 places in 64 files: 145 unused variables and about 150 unused functions, methods, types and fields, most of them in the old data path (`graph/output/state_transfer`, `graph/engine/{flow, edge_delivery, reaction_delivery, reaction_batching, emissions}`, `graph/pipe/qos`). Each step of the removal compares the list before and after it and adds nothing; after step 20 the compiler names 292 places, after steps 21 and 22 it names 141, after step 26 it names 132, and after steps 23 to 25 it names 89. The allowance goes with the last step of the removal, and the count is then 0.
  - *Open after the repairs of the definition compiler (done).* On a host with no resolver for `configuration`, the list of what needs fixing names "resource configuration absent" and `validate` does not (V2): seen once, not yet traced. Results views and `on_change` without an input are refused by the same rule as a query, with no test of their own.
  - *Slices 8 to 10, what goes.* The old objects, traits, contexts and the data modules (about 32,000 lines); the registry holds types, and claims, fingerprints and assessment go; the pipes and the written form of a connection (5.4), about 16,000 lines. A definition that names a pipe is refused.
  - *Steps 11 to 13 of the survey (done: the time merge, the `retire` directive with the freeze, `graph/delivery*`; about 9,760 lines), open after them.* (1) A change of the state of a declared store that components use is still refused, with a text that tells the user to declare the store under another name, and no test covers it: T1 refuses only a fault that the entry itself decides, so decide it by P6 and P10 with a test, in the step that moves the resources (step 6 or 20). (2) No test covers the refusal of a change of the graph that does not come through DrasiLib. (3) The check of the recorded steps of a reconciliation (`test_support::reconciliation`) allows extra binds and restarts since `management/intents` went: it is exact again, or goes, with the pipes (step 27). (4) Left for their own steps: `freeze_for_retirement` of the bootstrap providers and of `core`, `SourceTimeMergeStorage`, `InputStreams`, the `delivery` key of a definition, `OutputBindingState::validate_unresolved`. (5) The tests of the Host SDK for the stored-procedure reactions and four pages for people still name `DeliveryRunner`: stage 9 decides what takes its place for a reaction that needs exactly-once delivery.

The five places where the flow core is plugged in by the slices of 5.3: the task of a running component (`controller/launch.rs`); a change of a component's state or object (`launch.rs`, `completion.rs`, `reconcile/commit.rs`); the end of a stop (`controller/drain.rs`); a connection made or removed (`reconcile/realize.rs`, `deploy.rs`, `reconcile/commit.rs`); and one clock with one channel back into the controller's loop (`event_loop.rs`). The state of the flow is one value of the graph. It is not a part of a component's object.

**5.1 The contract, what is left.** The contract is `drasi_contracts::contract`, behind the feature `component-contract`, with the macros of `drasi-contracts-macros`; every example of section 1 of the page of call sites compiles and runs against a stand-in for the graph's side (`contract::testing`). `python3 lib/spec/overhaul/page_examples.py --check` keeps the page and those tests in step. Left: Open for the query engine after the repairs of the contract (5.1f): its own sign for a group that has emptied is set for every item that leaves a group, so the query component counts the members of each group itself.

- tests of the messages that the two macros give for a wrong use (compile-fail tests);
- the plugin SDK exports the contract as its `prelude`, and a component in a crate that names only the SDK compiles (with the step that moves the SDK);
- `Credentials` and `CredentialRequest` move from the SDK to the contract in that same step;
- the feature goes, and the module is always built, when the engine uses it.

**5.2 The kit.** One set of test components, in two crates. `drasi-scripted-components` (`components/scripted/`) has the components and their scripts and needs only the contract, so it is written first (5.2a) and is used by the runner's tests, by the tests of `drasi-lib` and by a plugin alike. `drasi-test-graph` is what an author names: it runs a real DrasiLib around the component under test, so it is written when the library runs on the contract (5.2b). The scripted components are the first components written against the new contract: if they are not short, the contract is not good enough, and the stage stops for a talk with the owner.

The kit can:

- carry data: a source that sends the records of a script, a continuous model that passes, filters or keeps, a reaction that records what it got;
- script each hook of each component: succeed, fail in a way that can be retried, fail for good, hold until the test lets go;
- script a step: hold, fail at the n-th record, push or not;
- be slow: a reader that stops reading, so that a sender's buffer fills;
- use the tools of a sender: look at its readers, check before a push, change the size of a buffer;
- start in each of the three ways, with a bootstrap provider whose stream is a script;
- keep state in a store that can fail a write and can end the process at a chosen write;
- set the Graph Time by hand;
- build a small graph in a few lines and wait until it is settled.

It replaces every other set of test components (section 7.4): the scripted components of `lib/tests/support/scripted.rs`, which script hooks and carry no data; the components of `components/testing`, which carry data and script no hook; `graph_fixtures.rs`, `feed.rs`, `ReplayableSource`, `FailingSource`; the 16 private `TestSource` and 17 private `TestReaction` types in `lib/tests`; the two private `RecordingReaction` types; the four copies of `apply_desired` and the two of `eventually`; and the results views that exist only for tests.

**After the test graph (done for a graph that logs nothing; choice 49), open.** (1) With the logged graph (stage 7): `.logged()`, `restart()`, the store `test.state-store/scripted` that fails a write or ends the process at a chosen write. (2) Not tested: a drain of a component whose join holds a record back for its window, under a clock that stands still; from the code it ends only when the test moves the time. (3) For the documents (stage 12): a reaction with two inputs waits with both while a source far behind one of them is stopped, the list of what needs fixing is then empty by the rule (a stopped producer is no finding), and the activity of the reader names the sender that it waits for; a query gives the rows of one record in no fixed order. (4) A notice is in no count of `component_metrics`. (5) The public `RuntimeConfig` has the field `graph_clock`, a second place for what the builder takes: it leaves the public names with the inner types (step 30). (6) A component is Running a moment before its `run` is called; the kit waits for the call (`Script::wait_run`), and no rule gives a host that moment.

**After the second joint step (done), open.** `OutPortSpec::check` is still on the author's type, though only the graph's side calls it: it moves to `contract::graph_side` with the next step in the contract. `cargo doc -D warnings` of the contract fails on three links (`configuration_change.rs`, `definition.rs`, `testing.rs`), and the documentation of the runner has no clean run. Not shown by a test: a secret written out in plain text together with another wrong setting (are both named at once?), and several faults in one step entry or with a reference to the environment. A place in a refusal is `continuousModels.big-orders.config.<key>` today; the names of the written form change in slice 10, and there a refusal of a definition that came as text also gives the line of each fault. New settings that change the ports are a loss of the data (choice 26): slice 3.

**5.3 The engine on the flow core, in slices.** The work of the components is run by a crate of its own, `drasi-graph-runner` (`graph-runner/`), between the flow core and the controller (`choices.md`, choice 14): it calls a source's `run`, a step of a continuous model or a reaction and a provider's stream, gives them the graph's side of the contract over the flow core, and has the tasks and the clock. The controller reaches it only through the seam of step 3.7. Each slice is built there first, with the scripted components, and ends with its rule tests passing at that seam. That work runs beside the cut (5.0), with its own writer. Then one step wires the controller to the runner at the five places of step 5.0, and each slice's rule tests pass a second time through the public API of DrasiLib with the test graph. Slices A to G are done (a source pushes, a continuous model steps, a reaction receives; several readers; the switch; a slow reader in error; the sender's view and a change of size; the join with a real clock; the three ways to start; a sender that stops; notices for delayed work; the index store with a session around each step; the check of a record against its port; a graph that changes while data flows): 298 tests in the runner and the flow core. Open: a state store that fails after the index of a step is committed leaves the index one step ahead of the state (the runner then refuses the object, and the component begins again; one transaction for both is the answer, slice 5 of the wiring); a side of the graph that an old object kept can still read the state and resize a buffer; the transforms of a port, which need their design first; a state on disk, which must also keep the list of notices; the runner on several threads with notices. Open for the query engine (5.8): a `RETURN` that divides by zero for one order is skipped by the engine with a debug log, so the order gets no row, and an existing row keeps its old value and stays after the order is deleted (the test `an_order_whose_total_becomes_zero_loses_its_row` shows it and is ignored until the owner has decided what the query does); a function that does not exist is found only at the first step, not when the query is built. The repairs from the review of the runner (5.3 R) are done: 349 tests, each finding shown by a failing test first. The real query component runs in the real runner (5.3 Q, done: `graph-runner/tests/query/`, with scripted components around it: `orders` to `big-orders` to a query that reads `big-orders` to `email`, starts from inputs while `orders` pushes, a join, a count, delayed work, a failed step with a real index, a drain and a restart, a slow reader, and 20,000 changes on four threads compared record by record with a plain function). What a host does to give a query its index store is in the report of that step and becomes the glue of slice 5 of the wiring. The joint step over the contract, the kit, the scripted components, the query and the runner is done (5.3 J: the second review of the runner, 25 findings, and what had to change in several crates at once; 104, 55, 148 and 391 tests). Open after it: a guard against a call that is put off during a commit and then fails could not be shown by a test; an index store that never answers holds a forced stop and the close of the runner for ever, and only the status shows which component waits. 5.3 P, the runner's costs for each record: done for now. A benchmark is in `graph-runner/benches/speed/`, and five fixes are in the runner; two that showed no gain are out again (`choices.md`, choice 32). The numbers are in `lib/spec/overhaul/reports/runner-speed.md`, section "Second step". Records a second before any fix and at the end, on one thread: one hop 890,000 to 1,340,000, a chain of three hops 352,000 to 565,000, one port with 100 readers 14,800 to 26,000, two real queries 65,500 to 65,100; on four threads, where the runs were noisy beside other builds: 699,000 to 784,000, 82,700 to 275,000, 4,230 to 16,900 and 37,100 to 57,700. A join with a window that looked very slow was a fault of the benchmark, which is repaired: one source ran out and the join rightly waited its window for each record that was left (C5); seven tests prove the wakes with the clock standing still. Open: more threads help only a start with much covered data, and two real queries are slower on four threads than on one; the one lock of the graph limits the chain and the many readers (39 and 45 percent of the time is waiting for it) and not the real queries; `add` and `connect` grow with the size of the graph in the flow core (2 to 4 ms each at 10,000 components, 17 to 22 s to build such a graph). None of this is worked on before a host workload shows the need (choice 32). The runner still starts the tasks of a component as plain tasks, so the lines that a component logs in `run` and in a step reach no log of a component: `Options` gets a function of the caller that wraps each task (a step of its own, then three lines in `controller/data_flow.rs`).

| Slice | Rules | What it replaces |
|---|---|---|
| A. A source pushes, a reaction receives, through one buffer | C1, C2, C6, F1 to F3 | `Source::next`; the seven `admit` calls of `SourceAdmission` and the six of the Host; the return value of `transform` as the way to send |
| B. Several readers, positions, a slow reader in error | S3, S4, S7 to S9, G9 | Backpressure at a full queue; `BroadcastLagPolicy`; fixed capacities |
| C. The join in every component | C5 | The `inputMerge` setting; `drasi.continuous-model/source-time-merge` (`graph/continuous_models/time_merge*`) |
| D. Stop, fail, wait and come back | S1, S2, S5, S6, G1, G2, G4 | The switching of edges in `engine/edge_delivery.rs` |
| E. The three ways to start, the complete restart, epochs, the id of a record | B1 to B7, C9, A6 to A10 | The bootstrap edges, windows and relays of `graph/bootstrap/`; state lanes; `graph/incarnations.rs` |
| F. What a port carries, the stores of a step, delayed work | C3, C4, C7, C10 | The wake-up of a component by itself |
| G. A graph that changes while data flows | G3, G5, G6, G7, G8 | The unbinding of connections before a removed component stops (`unbind_retiring`), unread records that are erased with a connection (`erased_unread`) |

**5.4 A connection has no parts** (K2). The pipe of a connection and the claims at a port leave the definition and the contract: `PipeEntry`, `PipeKind`, `DesiredPipe`, `match_input`, and the capabilities that are claimed at a port.

**5.5 Sort the rest of the data path.** Before a module is deleted or kept, a surveyor puts each module of section 7.3 into one of three groups, and the primary takes the third group to the owner:

- the flow core replaces it: it is deleted with the slice that replaces it;
- the models do not cover it and the design keeps it: it moves onto the new contract with its behaviour unchanged (section 5.5);
- no rule gives it a place.

The built-in components are sorted the same way: the topology source and the configuration-changes source are components like any other and move onto the contract; the time merge is replaced by the join; `transactional-middleware` and `transaction` are to be sorted against C3, C4 and C6.

**5.6 The record of the flow** (evidence C, second part): the events of the core, written by the engine under `test-support`, and the script that replays a recorded run on the model.

**5.7 The defects as tests** (evidence E): the 36 defects that break a rule.

**5.8 The query component on the contract** (`components/continuous-models/query`). It implements the contract directly and DrasiLib's tests register its factory in the process: no plugin boundary is needed for that, and the export as a plugin comes back in stage 9.

- A query gets the same parts whether it is written in YAML, with `Query::cypher` or in a partial definition, and a test for each of the three shows it.
- Its state and its results go through the step (C6, C7), in a memory graph and in a logged graph.
- Its delayed work arrives as a due notice through a port (C10).
- Its inputs come through the join, like those of every component (C5).
- It starts in each of the three ways (B1 to B3).
- This is the first hard test of the contract. What was hard becomes a change of the contract now, as a line of `choices.md`, before stages 6 and 7 build on it.
- It is a crate of its own, so it runs beside slices of the engine once slice A is accepted.

**Gate:**

- The modules of the first group are gone. No type has `Pipe` in its name. One way to send and one way to receive are left.
- `python3 lib/spec/overhaul/rule_tests.py --check --groups K,C,S,B,F,M,A,G` passes. The rules that only a logged graph has are in stage 7.
- The headers of `mcg.qnt` and `graph_flow.qnt` have no entry left.
- The recorded runs of the rule tests replay on `graph_flow.qnt`.
- A real query runs in a graph of kit components, declared in each of the three ways, with one result.
- `make test`, `make clippy`, `python3 lib/spec/conformance.py`, for the crates that are in the build (section 1.5).
- The benchmarks, against stage 0 (section 4.6).
- The kit's components, in lines, against the sizes on the page of stage 2.

Between this gate and the gate of stage 7 the branch has no graph that logs its data. That is expected.

### Stage 6. DrasiLib as a unit, and one host API

The rules are the 61 of `../rules/drasilib-as-a-unit.md`, in the eight groups U1 to U8 of `drasilib_unit.qnt`. Tests exist for U1 to U4 and U8 (`lib/tests/management/drasilib_unit.rs`). U5, U6 and U7 have none, because the code has none of it.

- **6.1 Best effort or all-or-nothing** (U5): each definition says which. An all-or-nothing change is prepared apart from the running graph, has a time limit, can be withdrawn, and is put back as a new revision when a part fails.
- **6.2 The active and the staged object** (U6): a node holds up to two objects of its component. A switch keeps the object that it replaced until the change has ended, a damaged one too.
- **6.3 Objects that the program supplies** (U7).
- **6.4 The other differences** of the header of `drasilib_unit.qnt`: a later definition replaces the plan of an earlier one that is not complete; a snapshot is exported as a definition.
- **6.5 A change of a host while data flows** (UF1 to UF5).
- **6.6 One host API.** The public methods of `DrasiLib` and of its builder are the list of the agreed page. Every other one goes (section 7.5). One type for the status of the instance, one for the picture of the graph, one for the state of a component. The script `api_surface.py` compares the public methods in the code with the lists of sections 3.2 and 3.3 of the page, and the gate runs it with `--check`. Open today: `withdraw` (6.1) and `add_plugins` (stage 9) of `DrasiLib` and `with_graph` (stage 7) of the builder are on the page and not in the code; `apply_operations` is in the code and not on the page, and leaves at stage 9 (choice 36). `idle` and `with_graph_clock` are on the page and in work with the test graph (choice 49). The picture of the graph is one type (choice 47).
- **6.7 Replay** of `drasilib_unit.qnt` through the public API with the kit (evidence D).

**The steps, from a survey of the code on 2026-12-30.** Each is for one engineer, two to four hours. "Removal" names a step of the removal of the older form (stage 5).

Steps 1, 2, 3 and 7 are done; the other steps keep their numbers. From step 7: the future of the driver is large, and each later step that adds to the driver measures the stack border again (the largest debug test passes with 1,217 KiB and fails with 1,209; a test thread has 2,048). Open after step 7: a preview in flight with stores that a plugin opens was not tried; the maintainers guide and the remaining-work document still name `Driver::check_configuration` and `Driver::rehost`, which are on `Basis` now (documents for people, not edited).

4. *One plan for a change:* the answer of the component type is the plan; a later definition replaces the plan of an earlier one (6.4); the update that a stopped component retains goes. Done (merge 50). Open after it: (1) `older_words` and `loss_in` (`graph/engine/update_plan.rs`) give the plan in the words that the controller still reads; steps 5 and 6 remove both functions and those words. (2) Of the retained update, `rebuild_stopped_updates` and its wait went, and with them the command that prepared a rebuild of state, two fields of a start group and `begin_stop`, which had no other user; `held_updates` and `waiting_restarts` stay for step 6, each held by a test. Cascades of rebuilds between several updates were not tried. (3) Not confirmed, both by reading: when the load right after a successful commit fails, a closed operation may be confirmed as if it was carried out (`refresh_committed`); a changed resource is still refused when its user has an unfinished update that loses data. (4) The header of `drasilib_unit.qnt` still says that such a definition is refused; that line goes at step 14b, with the owner's yes. (5) The redb store still calls `journal::new_work`, which is gone (stage 10), and files of the Host SDK and the Plugin SDK name the older plan types (stage 9).
5. *Build beside the running object:* the second place of a node, a build that publishes no state, the store of a component opens at the switch and not at the build (unit rule 40). Done (merge 51). Open after it: (1) three items of `controller/staged.rs` carry an `allow` until step 6 calls them (`Operations::stage`, `InstanceSlot::take_staged`, `InstanceSlot::clear_failed_build`); (2) a staged build uses the resources, the component types and the graph side of the moment of its launch, `check_descriptor` is not run on it, and the reconciliation recorder does not record it (step 6); (3) the reason of a `dispose` after a failed `initialize` is only in a debug log, because the `dispose` of the contract gets only what happens to the state, so no test checks it; (4) no single test shows that a first object opens its store before its build in one time limit.
6. *The switch* (part (6) is done, merges 55 and 56, brief `lib/spec/overhaul/briefs/stage-6-step-6.md`)*:* stop, exchange, start as one operation, for a running and for a stopped component; the disposal of the object that waits. Needs steps 4 and 5. It is three steps, one engineer after the other in `controller/`. (6) The switch, the new order of a change, the disposal of the old object and the new problem in the list. A new object that cannot be built beside (its flow side changes, or a resource of it leaves or is replaced under its name) is disposed first and built again as a component without an object is built: one path, and the replacement with a second slot goes for every case. (6b) The older words of a plan leave `drasi-lib`, and an update in place of a component that is stopped is applied at once on its object (`updateDue` of `unit_change.qnt`), so no component retains an update. Needs 6. (6c) Build beside also when the flow side of the component changes (rule 43 says every update that needs a new object): the runner must change the plan and the connections of a component in place, so that a graph side that was given before the change still fits. Needs 6 and a free `graph-runner/`. Open after (6): a shutdown that cuts the switch between the exchange and the opening of the store is handled and has no test; for step 8: `OldObject` and `is_settled` of `controller/switch.rs` decide the disposal of the old object, and an open change must hold it there, for a damaged object too. 6b is done (merge 59, brief `lib/spec/overhaul/briefs/stage-6-step-6b.md`). Open after 6b: tests of an update in place in a stopped instance, of a component in Stopping whose `stop` failed, of a setting without a value at rest, and of a stop request during `settings_changed` at rest. 6c is drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-6c.md`) and comes after 6b and before step 8: an open change keeps every replaced object (rule 54), so a component whose ports or inputs change must get its new object beside too. For it the graph changes the ports and the inputs of a component in one step at the exchange. The joined models leave a change of the connections out on purpose (the header of `unit_flow.qnt`, "Abstracted away"), as they leave out the connection changes that the flow core has today; the rules in words say what must be true after the exchange (G6, B7, H2, P4, K6), and the tests hold the code to them. Whether a model gets this change is for the owner's review. It is two steps: the runner half first (brief `lib/spec/overhaul/briefs/stage-6-step-6c-runner.md`, done, merge 62), then the half in `lib/` (brief `lib/spec/overhaul/briefs/stage-6-step-6c-lib.md`, done, merge 66). Open after the half in `lib/`: (b) A change of a resource that a component uses still takes the older way (dispose first, build again, data kept), and one change that also gives the component other inputs or ports is refused before acceptance: make it one way. (c) No test reads through the public API the connection that is "not made yet" during a build with other inputs. Open after the runner half: tests of a reader whose state store cannot be emptied at the exchange, of a loss found during a load that is carried over the exchange, and of what the watcher is told of lost places after a port gets another number.
8. *An open change in the graph:* replaced objects are kept, a damaged one too; "waits for its change"; the notice of a failure with the new settings; the switch back. Needs step 6. Done (merge 70; brief `lib/spec/overhaul/briefs/stage-6-step-8.md`, made from the older draft, the corrections of a drafter in `.overhaul/scratch/bd8r/` and the picks in `choices.md`). The graph has the settings of the change only from the apply. Open after it: (a) step 11b tests an object of the program that an open change adds, removes or leaves alone, and no test has one that is damaged and gets a new object while a change is open; (b) a component that had failed before the apply and takes its update in place on the same object does not tell a later failure; (c) while the `stop` of a new object keeps failing, a put-back stays open and no other change can open; (d) by reading, not tested: when a part that only the new object uses leaves after the exchange, the kept object goes too, and the put-back builds a new one; (e) no test of this crate can build a logged graph.
9. *An open change in the driver:* prepare, ask, apply, end; the put-back as a revision; removals last; the time limit; the withdrawal; a new process. Needs steps 1, 7 and 8. Drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-9.md`); its open points are decided in `choices.md`. It is two steps, cut at what needs the graph: 9a, all of the driver that needs only the store (brief `lib/spec/overhaul/briefs/stage-6-step-9a.md`), is done (merge 68); 9b, after step 8, the preparation with the graph, the apply, the end, the removals and the notice of a failure. 9b is done (merge 74; brief `lib/spec/overhaul/briefs/stage-6-step-9b.md`). Open after 9b: no test of a start of the instance while a hook is held in the apply, and none of a new change while the graph refuses its own `end_change`. Found by 9b and a step of its own after it (9c): a new process does not empty the store of a component whose pending update loses its data, for a best-effort update and for the put-back of an all-or-nothing change alike; the test `u5_a_new_process_empties_the_store_of_a_component_that_begins_again` is ignored until then. A new process reads the pending entries in `Management::open` (`lib/src/management/runtime/handle.rs`) and erases only what a removal left; the graph erases only for a component that it removes, so 9c needs a change in the engine and comes after the engine repairs (plan 8.2). Open after 9a: (a) the redb configuration store is out of the build and needs the same three rules of the journal, and it accepts only generated request ids, so it would refuse the id of a put-back (stage 9); (b) a crash forgets the plan that a start made from new reference values while a change was open, and no test covers it; (c) two faults that 9a repaired in `runtime/prepare.rs` have no test (a supplied batch that is refused for a wrong revision was not cleaned up; a refusal could clean up the objects of an earlier request): their tests come with step 11. Three faults of today's code are tasks of 9a: `refresh_committed` would confirm updates that a put-back made void as carried out; the graph's own retries would carry an open change out as best effort; the pruning at a start spares removed components with a pending erasure, but not their resources.
10. *The words of the host:* `best_effort`, `all_or_nothing`, `withdraw`, `PutBack`, the two errors, `changeTimeLimitMs` and `instance.retryLimit` (the page has it and no code reads it), with the tests of U5 through the API. Needs steps 9a and 13. Drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-10.md`); its open points are decided in `choices.md`. Done (merge 69; brief `lib/spec/overhaul/briefs/stage-6-step-10.md`), with the tests that 9a alone lets pass; the tests of an applied change come with 9b. Open after it: (a) `settled` for a put-back whose entry the journal has dropped has no test (the code answers `Replaced`); (b) the crates out of the build still call `.revision()` as a method (stage 9).
11. *An object of the program:* `Entry::object` on the one request path; `provide` and the batch go. Needs steps 6 and 10. Drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-11.md`); its open points are decided in `choices.md`. Today no request can bring an object at all: `.provide(batch)` takes types and resources only, so this step builds the door. It is two steps: 11a, the door in an instance that keeps nothing on disk, the life of the object, what goes, and the tests of the two faults of `runtime/prepare.rs` (done: merge 73, brief `lib/spec/overhaul/briefs/stage-6-step-11a.md`; open after it: the second fault has no test inside `commit_prepared`, and the public API has no preview of an object); 11b, an all-or-nothing change that brings or removes such an object, and the all-or-nothing word for a host's own components, is done (merge 77; brief `lib/spec/overhaul/briefs/stage-6-step-11b.md`; 22 new tests, all pass). Open after 11b: no test has an object that has finished `initialize` and still waits for its change, and no test shows whether the time limit cuts a withdrawal during `start`. An instance that keeps its configuration on disk refuses an object until step 14.
12. *A change while data flows:* the tests of UF1 to UF5 through the public API, on a graph of six components. Drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-12.md`). 12a, a best-effort change, is done (merge 65; brief `lib/spec/overhaul/briefs/stage-6-step-12a.md`; 13 tests, all pass). 12b, the tests of a switch back and of an open change, is done (merge 76; brief `lib/spec/overhaul/briefs/stage-6-step-12b.md`; 17 tests, 16 pass, 1 is ignored for the fault of plan 8.2, point c5). Open after 12b: (a) when `big-orders` gets another input, its epoch goes up by 4 and no record has the epoch between, where one restart gives 2; no rule fixes the size of the step, and the test asserts what the code does: find out whether the component begins again twice; (b) a reader that was Failed before the apply and keeps its data has no test, because the words of rule 55 and the action of the model differ (for the owner); (c) the state of a component cannot be read once the change removes it, so the test of a removed reader waits for the open change to end.
13. *`replace`, `begin_again`, `preview.loses`.* Needs steps 4 and 6. Done (merge 61, brief `lib/spec/overhaul/briefs/stage-6-step-13.md`), with the four tests that 6b left open. Open after it: see step 6, (a); the crates out of the build still use `Directive` (stage 9); the library's own restart of a reader that a request makes wait (`waiting_restarts`) goes with a change in the controller; `begin_again` of a component whose creation failed for good; the words for an object of the program (step 11).
14. *The keeping ends* at a supplied object (U7); the replay of 6.7; the headers of the three models. Drafted (`lib/spec/overhaul/briefs/drafts/stage-6-step-14.md`; the picks on its open points are in `choices.md`, "The keeping ends at an object of the program"), as four steps. **14a, the keeping ends**: a request with the word is taken, nothing more is written to the store but the completion of an earlier update, `status().persistence` says `Ended { last_on_disk }` (question 38 of the page), a new instance starts from the revision before. Done (merge 85; brief `lib/spec/overhaul/briefs/stage-6-step-14a.md`): the word is `ChangeRequest::ending_persistence`, a preview says `Preview::ends_persistence`, and `lib/src/management/keeping.rs` moves every holder of the store to memory at the acceptance; while a change is open an object without the word is answered with `ChangeInProgress`. Open after it, for 14b: (1) a component that is added shortly before a shutdown is not erased by the next instance, because its owner is not recorded yet; (2) `watch()` does not tell the end of the orphan clean-up, so a test asks `status()` again and again; (3) no test has a journal on disk that has dropped entries, or more than 1,024 later entries in memory; (4) `components/host-sdk/examples/managed_instance.rs`, which is out of the build, still reads `status.persistent` (stage 9). **14b, the owner records**: the owner of the data of a component is recorded before the component can write, and with the revision at which its settings last changed, so that a next instance erases what it lacks and makes a component begin again whose stored settings are older than its data. After 14a. Drafted with three repairs that the replay found, and cut in three steps (`lib/spec/overhaul/briefs/drafts/stage-6-management-repairs.md`; the picks are in `choices.md`): **A, the requests** is done (merge 90; brief `lib/spec/overhaul/briefs/stage-6-management-a.md`; what it left open is in `lib/spec/overhaul/reports/management-a-and-engine-4a.md`, and the code for the second answer of decision 107, a request for what is already so, comes after the models hold that decision): a retry and a start after a refused update are refused with the way out (D4), a new component under the name of a kept removal is accepted and its change waits, and `watch()` tells the end of the orphan clean-up; **B, the owner first** is done (merge 88; brief `lib/spec/overhaul/briefs/stage-6-management-b.md`): the record is written before the graph gets a configuration. It leaves for C: the limit of 5 seconds for the write has no setting and its warning names no store, and a store on disk that the clean-up of a start has open when the graph opens it is not tested; **C, what begins again** (after A, B and the repairs in the engine, because it needs `lib/src/graph/component_stores.rs` and the controller): the revision in the record, step 9c, and D7 with its twin (a change back to the settings that the object has makes no update, for a Failed component and for a running one whose new object could not be built), which needs the preview of the reconciliation in the engine too. **14c, the replay of 6.7**: runs of `drasilib_unit.qnt` through the public API; new files only; drafted (`lib/spec/overhaul/briefs/drafts/stage-6-replay.md`; the picks are in `choices.md`), as three parts. Part 1 is done (merge 82; brief `lib/spec/overhaul/briefs/stage-6-replay-1.md`): the script `lib/tests/management/unit_runs/make_runs.py`, the driver `lib/tests/management/unit_replay.rs` and the three instances without a store (62 runs, 1,272 steps; 5 tests run and 9 are ignored). It found nine kinds of step that DrasiLib does not take as the model does, each with an ignored test; the second step of the repairs in the engine closed one (a retry of a failed creation in an instance that does not run started the component). Open, with `orders` and `email`: (D1) a stop of the instance makes a Failed `email` Stopped and its error is gone, where the model leaves it Failed; (D2) a stop of the instance builds the new object of `email` that could not be built before and disposes the old one, where the model keeps the old object and the problem; (D4) a retry request after an update that the object refused answers with the failure of the update as an internal error, where the model refuses the request; (D5) a start of the instance that the failed start of `orders` ends does not try the failed creation of `email` again; (D6) a component that a change adds after the stop of an instance without components is started, because the graph is not told of that stop; (D7) a change back to the settings that the object of a Failed `email` has already gives it a new object, which starts, where the model leaves it Failed; (D8) a put-back leaves a component whose object had refused an update Failed with its old object, where `putBack` of `drasilib_unit.qnt` builds it anew; (D9) a put-back leaves a component whose creation had failed as it is, as `unit_change.qnt` has it, where `drasilib_unit.qnt` builds it again: the two models differ, for the owner. D1, D2, D5 and D6 are repairs of the start and the stop of the instance in `lib/src/graph/runtime.rs` and the controller, after the third step of the repairs in the engine, which has that file; D4 and D7 are in `lib/src/management/` and `lib_core/api.rs`, after 14a; D8 is in `controller/open_change.rs`. The driver compares a run only up to the first such step, so what lies behind is not compared yet. Part 2 is done (merge 89; brief `lib/spec/overhaul/briefs/stage-6-replay-2.md`): what comes in the middle of a change, and the instance whose part waits. It found ten more differences, each with an ignored test (`lib/spec/overhaul/reports/replay-2-report.md`): eight are repairs of the code (a start after a failed update; a stop request for a Failed component whose new object could not be built; a stop of the instance during a start, during an update in place and while a component leaves; a part that leaves a component whose creation failed; an all-or-nothing change of a component that is not built and lacks its part; a start while the open change removes a component whose creation failed), and in two the models differed from each other (a shutdown with a removal that has not ended, where the unit model erases nothing; a part that leaves a component whose removal failed): the owner decided both as the code does them (register line 111), and the unit model changes. Each repair takes its `#[ignore]` and its row off the driver. One more belongs to them, found in the step 8.2-answers: after a stop of the instance during a removal the removal does not go on, and the status stays Changing, until the next request, although the `stop` of the component has succeeded (P12, T3; not checked whether an earlier step brought it). Part 3 has no runs of its own (`briefs/stage-6-replay-3.md`): each situation of the instances `store` and `snapshots` has a test, and one test takes the end of a process at every write. **14d, the headers of the three models and the "Today" sentence of unit rule 31**: no code; each sentence needs the owner's yes (the list: point 9 of the draft).
15. *How a change stops components* (register line 109, decided on 2026-12-31): a request says drain-then-stop, the default, or stop. With drain-then-stop a component that is removed finishes first, and then its readers; with stop they all stop at once. The models first (`lib/spec/overhaul/briefs/model-decision-109.md`), then the word on the page of call sites, then the code. The code does drain-then-stop this way already (run on 2026-12-31: `email` got every result of a removed `big-orders`, also in an all-or-nothing change and when `orders` left with it): before the stops, `controller/reconcile/execute.rs` drains the components of the change one after the other, senders first. So new are the word in the request and the plain stop, and the tests that hold both ways. After the repairs of plan 8.2, because it changes `controller/reconcile/execute.rs`, `controller/switch.rs` and `controller/open_change.rs`, and before stage 7, step 16b. The brief is `lib/spec/overhaul/briefs/decision-109-code.md`, in four parts; part 1, the tests that hold drain-then-stop, comes before 8.2-name. From the review of 8.2-answers: a running reader is not stopped when its sender is replaced by another kind with other ports (`controller/reconcile/preview.rs`), and runs on at the old one while that waits for a clean-up. That goes with 8.2-name, where the new component waits for its name, so its reader names a component that is not in the graph.

Steps 5, 6 and 8 write in the controller, which has one writer, so they are in sequence after the removal: with 9, 10, 11 and 14 they are the longest chain, about 24 hours of work.

*Three call sites of the page cannot be built as written, and go to the owner with the review of the page before steps 10 and 11:* `change.revision` is a method today and a field on the page; `Entry::object(..)` gives no settings, and `Component::ports` needs them; the builder has no place for `.ending_persistence()`.

*What the models do not decide, for the owner before the step that needs each:* a change of a supplied component other than its removal (step 11); whether the graph disposes a supplied object that it never initialized (step 11); the kind that a host reads for a supplied object (step 11); another kind under the same name in one change (step 9); new values of references that a start accepts as a revision of its own (U2 says that only a definition or a put-back moves the revision; choice 50 decides it for an open only; to keep them in memory as the open does, the driver needs a plan that is not in the journal, and a plan that resets data would repeat in every new process); isolation groups in an all-or-nothing change (stage 9); the switch in a logged graph (stage 7).

**Gate:** `rule_tests.py --check --groups U,UF`; the headers of `drasilib_unit.qnt`, `unit_change.qnt` and `unit_flow.qnt` have no entry left; the script of 6.6 passes; `make test`, `make clippy`, `conformance.py`.

### Stage 7. The logged graph

The flow core has the logged graph since stage 3. This stage puts it under the engine.

- **7.1 One choice for the whole graph** in the definition (M1). A logged graph refuses a component that the host hands over as an object (L5).
- **7.2 The line of writes** through the store: each step whole, in order (L1), and how far the store may be behind (L2).
- **7.3 The two edges**: a source's push is answered "accepted" only when the store has it, and a reaction is given a record only when the store has it (L3, A15). A push that would drop a record that the store does not have waits for the store (L6).
- **7.4 A crash**: the kit's store ends the process at a chosen write. A test runs a script once for each write of the script, with the crash at that write, and checks after the restart that the graph is as the store has it (L4, A16, LG1 to LG6).
- **7.5 Take out what it replaces**: durability chosen for each pipe and each component (`ComponentRecovery`, `SharedStorageGroup`, the progress records of `graph/recovery/`), where stage 5 has not removed it.

**The steps, from a survey of the code on 2026-12-30.** Each is for one engineer, two to four hours. What the flow core has: every action of the two models, for a graph that never changes, inside one process, with a store that answers at once, and for the flow only. What is missing is everything around it.

Steps 1, 2 and 3 are done; the other steps keep their numbers. Open after step 3: the runner does not use the four changes yet (step 9); the same place in two processes is not tested (step 4); the flow cannot see a component that is added again when its removal was never reported; at `stepsBehind` zero a crash in the middle of an action is tested for the erasure only. Not decided by the models and left as the memory form has it: a place that a component of another kind uses again begins as new; a rename was not met. Open after step 2: (1) a reader that starts needs the state of its sender as of one moment (B4), bytes and indexes together, and the interface promises no single moment across two reads; RocksDB can give both from one snapshot of its database once its index reads can read from one, Garnet has no snapshot, and the indexes in memory are changed in place. Decided for step 10: no view is added. The state bytes of a logged component are whole in memory, as in a memory graph, and each change of them is in the write of its step, so the snapshot is made from memory under the lock; the graph gives no snapshot of an index (`call-sites.md`, 1.5). (2) The type by which a store says what "stored" survives has only "the end of the process"; step 6 adds the loss of power, so that `status()` can show it (choice 54). (3) What leaves the older interface of a state store once the logged graph uses this one: `transaction_group`, `state_store_dependency`, and the checkpoint, the outbox, the live results and the domain of a bundle of indexes (step 20). (4) Read and not tried, for step 6: every component of a graph is in one database, so a `clear` of a whole column family becomes a delete by key prefix; a large erasure goes key by key into one transaction; a write that was cut must keep its transaction from a later rollback. For step 8: one hash tag for the graph, key order over raw bytes, the check of the number inside the transaction, an owner across processes. Open after step 1: Open after it: no model has a store that fails, or a crash between the two halves of an action at `stepsBehind` zero (after such a crash the data is without the step, and the count of builds and the switch of the user keep their new value, as they do at one or more: LG5; tested for the removal of a reader, not of a source); `crash` with a store that lacks even the first write answers `StoreFailed`, and the caller makes a new flow; the new form was not tried with a real store or with the runner.

4. *Flow core: begin from a store with data*; a definition that differs from the store. Done (merge 44): `GraphFlow::logged(graph, logging, &stored, graph_time, &in_graph)`, the same call for an empty store. Open after it, for step 13: the caller repeats each erase that was open before any other report of that component (the store cannot show the erase of a source or of a reader that never had its starting data); and what the models do not decide about a definition that differs from the store: ports that changed while the process was down, another size of a buffer, another `stepsBehind`, a rename, and a component that was removed and added again under its id while the store has its row.
5. *The stored form* of a record, its id and the caller's part of a write, with a version; the first epoch number and the count of loads come back from the store (A16). Done (merge 41): bincode after one version byte; the keys have lasting ids; the epochs of the outputs are the even numbers and those of the loads the odd ones, which repairs two records with one id where an input has the name of a port of notices. Open after it: (1) *a component that is removed and added again under its id gets the epochs of a new place*, so two different records can get one id (C9), and the stored form deletes the kept epoch when the new row is stored: a repair in `graph-runner` (`world.rs`, `world/epochs.rs`) with a failing test first, after the watcher is merged. (2) What the runner owes the stored form (step 9): the names of the moment at which the write went on the line, the session and the state changes appended to the write, a new read of the store after an error, and the count of loads stored no later than the first write of that load. (3) A component whose definition gains an OUT port gets no row for its buffer: not tried.
6. *RocksDB: one database for a logged graph*: the log and the state, the end of a commit, "stored up to". Done (merge 43). Open after it: nothing deletes the database of a graph, and the inventory of the store does not list it; `stored(n)` relies on the names of the log files of RocksDB, because the binding has no call that syncs them; on a Mac the `syncWrites` of the database of a component does not survive a loss of power (plain `fsync`), and the log does (choice 55).
7. *RocksDB: the indexes and the archive* of all components in that database, in one session with the log. Done (merge 46): a key of an index begins with the id of its component, and one step of a component is one RocksDB transaction with its write of the log. Open after it, for step 10: when a change of an index fails inside a step, the next write of that step answers "not applied" and ends the log, also when the caller ignored the failure; after a close or a failure the calls of an index are refused too. The outbox, the checkpoints and the live results of the older query path are not in this database, because the interface of the log has no place for them. A deletion of a graph must remove its folder `.drasi-graph-logs-v1/<storage key>`; nothing does yet. Slice 5c (the state of a component on disk in a memory graph) uses the same places and comes after this step.
8. *Garnet: one tag for the graph*, the log, the state, the answer "I do not know". Needs 2. Can wait for stage 10.
9. *Runner: the flow with a log*; one task takes the writes in order and stores them; every call that puts something on the line can answer "wait" and be asked again. Done (merge 52), with the repair of the epochs of a component that is removed and added again under its id. Open after it: (1) speed in a memory graph is not proven equal: the smallest case of the bench (`hop`) measured about 3% slower (about 28 ns a record; the runs overlap), with the same locks and allocations for each record. Measure all cases again in step 20; (2) a call of the controller asks for room on the line also when it would write nothing: simpler, sometimes a wait that is not needed; (3) no test for a panic of the log, a complete restart or a due notice at a full line, several threads with a log, or a change of size that would drop a record that the store does not have (step 19); (4) with a log, clippy refuses the closure of `with_room` for `built` and `runs` (a large error type): `lib/` needs the same `allow` that two tests have, or a smaller error (step 16); (5) for step 11: reactions are not told to the flow yet (`add_component(.., false)`), so they take records that the store does not have, and sources have no `accept`; (6) for step 12: the logged flow refuses `sender_is_back` for a reader that has run, and a `replan` to another flow definition after a run answers that the component is not erased; (7) for step 13: a log that has writes is refused; for a component that is only in the store the runner calls `Epochs::left` with what the store kept; the reading half of `stored_form` is under one `expect(dead_code)` for the whole module.
10. *Runner: one write for a step*: the flow decides the step first, then the index, the state, the notices and the write of the flow commit together, in the order of the flow. Today the order is the reverse, in three places. Needs 9, and 7 to end. Done (merge 53; brief `lib/spec/overhaul/briefs/stage-7-step-10.md`). The brief was drafted first (`lib/spec/overhaul/briefs/drafts/stage-7-step-10.md`; it gets the names that step 9 makes when step 9 is merged). Decided for it: the runner takes the state and the indexes of a logged component from the log of the graph, and a plan that brings a store of its own is refused (L5); the emptying of a component that begins again is a change in the write of that action and never a session of its own; a component that loads its starting data is refused by a logged runner until step 12; a step in which a change of the index failed is a failed step, whatever the component answers; the notices and the delayed work are in the write (register line 52); `StepEnded` tells no time of a commit in a logged graph. Done after it, as step 10b (2027-01-01; brief `lib/spec/overhaul/briefs/stage-7-step-10b.md`): *several writes in one answer of the store*. The graph goes on writing while the store syncs, and the next sync is for everything that is written by then. Open after it: (1) no test runs a runner over the RocksDB log: every test uses the scripted store (step 19); (2) in a memory graph each call of an index costs one more call through a trait and one box (`graph-runner/src/index.rs`); it is not measured (step 20); (3) one component has at most one step whose write the log has not applied: its next step waits for that, the other components go on. So it stays after 10b, but the next step waits for the write and no longer for a sync; (4) for step 12: `RunnerError::LoadsIntoALog` goes, and the loads still use the commit path of a memory graph; (5) for step 13: the rows of a component in the log are its state, its notices (by due time) and the position of its ports, and nothing reads them yet.
10b. *Runner: one sync of the disk is for every write that waits for it.* The graph writes on while `disk` syncs. Done (`status.md`, 7-10b; `cargo bench --locked -p drasi-lib --bench logged_graph`).
11. *Runner: the two edges*: a push waits for the store, a reaction is given a record only when the store has it, a buffer waits before it drops a record that the store does not have (L3, L6, A15). Needs 10. Done (merge 54; brief `lib/spec/overhaul/briefs/stage-7-step-11.md`; drafted first as `lib/spec/overhaul/briefs/drafts/stage-7-step-11.md`). It comes before rule G10, part 2, which changes the same two functions of the runner. A15 for a component that loads moves to step 12, because a logged runner refuses loads until then. Open after it: (1) the extra turn that a push gives after it waited for the store changes nothing that a test can see, because the answer of the store wakes the reader first: step 12 takes it out; (2) a call of the controller that waits at a line which several pushers keep full gets its place by chance, not in order; (3) the counts of what the store accepted and the entries of the pushes are not stored (step 13); (4) a component that loads does not wait for the store before it opens its streams (step 12); (5) in a memory graph a push and a step have a few more branches and no new lock, allocation or wait; not measured (step 20).
12. *Runner: the load, the erasure and the complete restart* on the line. Needs 11. Done (merge 57, brief `lib/spec/overhaul/briefs/stage-7-step-12.md`). Open after it: (1) step 13 reads the rows of a component: its state, its notices, the logs of its ports, the position that its starting data has, and an error that is kept for it; a component that the store has as loading has no rows of its load and loads again; (2) no run of a logged runner is replayed on the model (step 13); (3) loads ran only on the scripted store (step 19); (4) the state of a load is in memory twice until its end: one load of 100,000 changes took 142 MB in a debug build (step 20 measures). Decided for it: a load is one transaction, as the models have it (the choices of this stage).
13. *Runner: begin from the store*; a component comes with its data; the clock; events for a write, "accepted" and a crash, so that a recorded run replays on `graph_flow_logged.qnt`. Needs 4 and 12. Done (merge 60, brief `lib/spec/overhaul/briefs/stage-7-step-13.md`). Step 16 gives every plan (a provider before the component that names it) and every input, names each open erase from its journal, and then calls `built(.., true)` for each component through `with_room`, because every call waits until the first write is stored. Open after it: (a) the stored Graph Time is the clock at the beginning of the process plus one for each stop or drain, and not the latest time that the graph told. With a system clock that was set back, a new process can begin up to a whole process life earlier than the old one told; `lcg.qnt` keeps the time over a crash. The repair is in the runner, where a write goes onto the line: the row gets the later of the flow's count and the clock (step 13b, done, merge 67, brief `lib/spec/overhaul/briefs/stage-7-step-13b.md`, with points (c) and (d); open after it: no test tells the time at which the line takes a write from a time read a little later, and the text of a removal in `graph-runner/src/lib.rs` does not name readers that have run). (b) A new process over RocksDB: a test in `lib/`, which has both crates, with step 16. (c) A panic of the log during the first read has no test. (d) One row of the table of the calls in `graph-runner/src/lib.rs` ("the same in a logged graph, and the reader has run (K2)") tells a host to call `object_gone` and then `connect` or `disconnect`; by reading, the flow refuses that while the data of the reader stays, and the data must be erased first. Test it and correct the row. (e) Closed by reading: only `prepares` makes what `built_with` takes, and its refusal in a logged graph has a test.
14. *The key `graph`, `with_graph`*, the refusal of `stateStore` on a component of a logged graph, the schema. Until step 16 an instance refuses `kind: logged` and says why, so the step is merged by itself and no host gets a memory graph where it asked for a logged one. Done (merge 72; brief `lib/spec/overhaul/briefs/stage-7-step-14.md`, made from the draft `lib/spec/overhaul/briefs/drafts/stage-7-step-14.md` and the picks in `choices.md`). Open after it, for step 16: (a) the refusal of `kind: logged` goes (`Check::graph`), and the test `m1_a_logged_graph_is_refused_until_it_can_run` with it; (b) an instance whose store already has a configuration ignores `with_graph`, as it ignores the rest of the definition, so a program that asks for a logged graph over a kept memory configuration gets the memory graph and only `seed_outcome()` says so; (c) the refusal at the opening of a stored logged configuration is tested without a real store.
15. *DrasiLib: one store for the graph*, no store of its own for a component, its needs met by it; the engine opens the log after the store is there and before the first build, and makes the logged runner from the whole graph; the calls of a fresh graph (build, start, stop) wait for the store; a log that has data is refused until step 16. Done (merge 78; brief `lib/spec/overhaul/briefs/stage-7-step-15.md`; report `lib/spec/overhaul/reports/s7-15-report.md`; 21 new tests). Open after it, each for step 16: nine calls of the flow do not wait for the store yet; a restart returns before the store has the write; no test has a store that opens past its limit or panics while it opens, a removal of the store entry of the log, or a stop or dispose that waits long for the store; the scripted store cannot hold the owner record of the orphan pruning.
16. *DrasiLib: every follow can wait*; a start with data; the switches; a removal; orphans on the line; the state of the store in `status()`; the end of the refusal of `kind: logged`, the refusal of an object of the program (L5, needs stage 6 step 11), the text of the four removed keys, and what a change of the kind of a running instance does; a component of the definition that has no plan at the start keeps its data (the runner is told of it: a change in `graph-runner/`). Needs 13, 14, 15, stage 6 steps 9 and 13, and three answers (below; picked in `choices.md`). Drafted (`lib/spec/overhaul/briefs/drafts/stage-7-step-16.md`; the picks on its open points are in `choices.md`, "A logged graph with data"), as three steps, and `kind: logged` stays refused until the end of the third. **16a, a start with data.** Parts 1 and 2 are done (merges 80 and 83). Part 1, in the engine (brief `lib/spec/overhaul/briefs/stage-7-step-16a.md`): a log with data is begun on, every build of a logged graph keeps the data unless a change has lost it, and with data no runner is made while a component has no plan. Part 2, in `graph-runner/` (brief `lib/spec/overhaul/briefs/stage-7-step-16a-2.md`): the runner keeps a component without a plan as a place holder made from its stored rows (`WholeGraph::without_a_plan`, `Runner::gets_its_plan`, `Runner::inputs_not_connected`). Part 3, in the engine, is done (merge 87; brief `lib/spec/overhaul/briefs/stage-7-step-16a-3.md`; the picks are in `choices.md`): the engine names each component without a plan, so that it keeps its data and every other component runs, and the rule of part 1 is gone; a sender without a plan fails no reader. It leaves for 16b: a lost OUT port that nobody reads still begins again (G6); a removed place holder keeps its rows in the flow until a later start; a reader that was refused for its sender's port keeps its old cause until it is built again (read, not tested); the rename of a place holder and a removed place holder that comes back under the same ID were not confirmed. **16b, waits, new objects, removals** (after part 3 of 16a and the second part of the third engine repair, which all change `Places::follow`; drafted on 2026-12-31 in six parts, `lib/spec/overhaul/briefs/drafts/stage-7-step-16b-1.md` to `-5.md` with `-3b.md`: the first one has the order and says where each point of this list goes, and each part has its open points for the primary at its end, to be decided before that part starts): no wait is taken for a refusal; the switch of a component is kept by the configuration store, and `set_flow` of a component without a plan is recorded and not answered with an internal error; a plan that comes in the same process (`Runner::gets_its_plan`: another way to start or window needs a new call of the flow core of about 25 lines, other ports begin again, a reader that has run must be at rest, and what a host reads when the runner refuses the plan); a reader that has loaded goes on beside a bootstrap provider without a plan (K2: part 3 makes it wait); a start that only the logged runner refuses still begins nothing; the mark that a change lost the data of a component is kept on disk; other ports or inputs lose the data of the component, which leaves through the line and comes again; an erase that a crash cut; a removal. Its tasks on erases and pruning can be a step of their own. Found in part 1 of 16a and due here: a change that loses the data of a component (G6) only sets a mark in memory, which the next build reads; a crash before that build, or a change while the store is away and the graph has no runner, brings the old data back. The erase goes on the line when the change is accepted, or is kept with the open erases (LG3). Also found there, and in a memory graph too: a change whose settings lose the data, for a component that has no object now (its secret store is away), keeps the data, because a component that is not built is not asked what the change loses. The type is asked whenever the graph has data of the component (`choices.md`, "A component without an object is asked too"); the place is `management/runtime/update_planning.rs`, and the repair goes with stage 6, step 14b. **16c, what a host reads and declares**: the store of the log in `status()` and `needs_fixing`; a store that fails is a crash of the graph; a logged graph refuses an object of the program, needs an instance that keeps its configuration (question 39 of the page) and does not change its key `graph`; the end of the refusal of `kind: logged`. Also due here, found in the step 8.2-answers: in a logged graph the answer of the runner to a start waits for the store. (1) A start of the whole instance ends before that answer (`is_still_starting` in `controller/states.rs`), so it can say Ok for a reader that lost its place while it was stopped and is Failed right after. (2) A start of one component waits for it up to the limit of a start, and a retry waits without a limit. What each of the three says while the store does not answer is decided here. For 16c (the review of `gauges`, 2027-01-01): when the store of a logged graph fails, `Runner::gauges_of` refuses, so all five activities of each component are 0, as if it had left the graph; series 12 says `failed` then. **All of it is done** (`status.md`: 7-16b, parts 1 to 5, and 7-16c); what is left is in `later.md`.
17. *Kit: the scripted store*: fail a write, crash before or after a write, hold a write or the answer "stored", count the writes; it wraps the store in memory and passes the shared set. The words are on the page (section 2.2; choice 55). Done (merge 40): a crash keeps every write through the number that the store has called stored and loses every later one, as the crash of the logged model does.
18. *Kit: `.logged()` and `restart()`*; the recipe of a graph is kept, so it can be built twice; a configuration store that outlives the instance (the redb store is out of the build until stage 10, so no real new process can be tested before that). Needs 16, 17. Done (`status.md`, 7-18).
19. *The rule tests and the crash tests* (7.4), in three files with no overlap: the edges and the line; the states and the removal; the crash runs. Needs 18. Done (`status.md`, 7-19).
20. *Take out what is left of the older durability; replay, benchmarks, headers, gate.* Needs 19. Done (`status.md`, 7-20), but for the benchmarks, which need a quiet machine.

One writer at a time in `graph-runner/src/world.rs` (steps 9 to 13) and in `controller/data_flow.rs` (15, 16). Steps 1 to 13 and 17 can run beside the removal and stage 6. The longest chain has 11 steps: 1, 3, 9, 10, 11, 12, 13, 16, 18, 19, 20.

*The gate counts names.* The flow core already has tests named `l1_` to `l4_`, `l6_` and `lg1_` to `lg6_`, and only `l5_` has none. So `rule_tests.py --check --groups L,LG` says almost nothing about this stage: the tests of step 19, through the public API, are the gate.

*What the models do not decide, for the owner before the step that needs each:* what "the store has it" survives, the end of the process or also a loss of power (steps 6 and 8); the switch to a staged object when the component loses its data, whether `set_flow` returns before the line has the command, and what a host sees when the store fails (step 16). Later: a running graph that changes from memory to logged; the identity of a component's data in an instance with no lasting configuration store; a crash between the configuration store and the store of the log; a reaction whose step was not stored; a component in the middle that tells an outside system; a crash during a shutdown or an erasure; a store of the log that is changed or removed; isolation groups, each with a log of its own; whether each write of a load counts as a step.

**Gate:** `rule_tests.py --check --groups L,LG`; the headers of `lcg.qnt` and `graph_flow_logged.qnt` have no entry left; the recorded runs replay on `graph_flow_logged.qnt`; the benchmarks.

### Stage 8. Proof, the first sweep, and Gate A

- **8.1 The stories**: each story of `../background/tutorial-stories.md` as a test through the public API, with the graphs of `../tutorial_graphs.qnt` built from the query component and from kit sources and reactions. Done for a graph in memory (`lib/tests/management/stories/`: 64 tests; 4 wait for the logged graph of stage 7). The second pass is done, and so are the nine points of the logged graph (2027-01-02; `components/test-graph/tests/stories/` has them with the process ended at each write): 56 of the 58 numbered points are asserted exactly. One cannot be seen through the API (the Graph Time that a reader is told, story 16). Of three findings only the first is open, with its ignored test that says what the story says:
  - *Finding 1 (story 5; C5, C10).* A query with a window waits the whole window for each record, also when no input lags: the delay part of the query counts as an input that has given nothing. Two corrections were tried on scratch models. The owner decided the window of a record (register line 105, rule C5: a record waits at most one window from its arrival, in which the reader worked): the two models of the flow, the rules page and the code have it since merge 79. The delay part of a query as a sender stays as it is (register line 58; choice 19), so the ignored test of story 5 keeps its reason until the owner takes that point up. For the documents for users, when the owner has them updated: "A buffer must hold the records that `right` sends in one window, and one more. A smaller one loses its reader when `left` is quiet."
  - *Finding 2 (story 12; C9).* After a restart of the process on a kept configuration store, a memory graph begins its epochs at 1 again, so two records have one id. Repaired (merge 33; choice 52): the first epoch that a process gives is the Graph Time, in milliseconds, at which its runner was made. Open after it, both found by reading and not tested: (1) a component whose IN port and OUT port have one name could give one id to a record of its starting data and to a record that it sends, when the number of a load equals an epoch; it needs a test and a small repair in the runner. (2) An epoch can repeat if one process gives more epochs or loads than the milliseconds that it lived.
  - *Finding 3 (story 7): repaired (merge 30).* Open after it: (1) the tests of Garnet against a real server did not run, because they need a container; its repair ran against a small server in memory. (2) The three other reads that went around the step were real and are repaired (merge 36): the archive of RocksDB, the remembered due time of `ShadowedFutureQueue` (removed), and `clear` in Garnet. (3) Found with them and repaired in the third pass of the stores (merge 42), each with a failing test first. Open after that pass: no repair of Garnet has met a real server (the container tests compile and do not run here); a real Garnet should refuse a score that is not a number; RocksDB cuts the number of a slot to 16 bits; the hash of a result key does not include its kind; the memory store names a virtual relation `&join` and the two others `$join`; the setting `cache_size` of the Garnet store does nothing and goes with step 8. The stored forms of both stores changed, and no older data is read. What was found: RocksDB joins the id of a source and the id of an element with no separator, so the element "1x" of `orders` is found as the element "x" of `orders1` (shown by a probe); and, from reading only, the keys of Garnet are not apart when an id holds a colon, its archive keeps two versions of one time, and its order of numbers is wrong for negative fractions. `CachedElementIndex` and `CachedResultIndex` keep what a rolled-back step wrote, as the removed wrapper did (shown by probes); only tests use them, and they go. (5) The reads of the older output path in the stores (`live_results.rs`, `outbox.rs`, `checkpoint.rs`, and what forwards to them in `core/src/graph/`): the query component on the contract calls none; in `drasi-lib` nothing calls them since the pipes went (merge 39); only tests and crates out of the build call them, and they go with step 20 of stage 7. (4) One test of the shared suite (`redis_helpers::tests::test_setup_redis`) fails on a machine without a container; it is not ignored by default as the other container tests are.
- **8.2 Long random runs** on those graphs: scripts with fixed seeds that mix a host's changes, data, failures and slow readers, with the properties of stage 3 checked after each step, in a memory graph and in a logged graph. **Both halves are done** (2027-01-02; `status.md`): the second has a logged graph that ends at any write, and all-or-nothing changes, and it found the faults 37 to 53, of which 42, 46, 47, 50, 52 and 53 are lines of `later.md`. What follows is the first half, as it was. The first half, a memory graph, is done (merge 64; brief `lib/spec/overhaul/briefs/plan-8-2-memory.md`): a new test program `components/test-graph/tests/random_runs/`, five tutorial graphs of 6 to 12 components, a script made whole from its seed, the rules that a host can see checked after each line, and each fault as a small named test with `#[ignore]` in `findings.rs`. It found 20 faults of DrasiLib; on the newest stack 16 still fail (the list: `lib/spec/overhaul/reports/r82-findings.md`). The causes are found (`lib/spec/overhaul/reports/d82-causes.md`, with 15 trial repairs as patch files): four groups, and finding 19 is no fault (`choices.md`). Open: (a) the repairs in the data-flow runner and in the kit are done (merge 71; brief `lib/spec/overhaul/briefs/plan-8-2-repairs-runner.md`: finding 13, the two sightings there, the test of finding 19), and open after them: no test forces the race of the second sighting, a `present_state` call that goes on after its reader gave up the load is not counted as work (by reading), and the graph with a window has waits of 5 s in the runs that nobody traced; (b) the repairs in the engine (drafted: `lib/spec/overhaul/briefs/drafts/plan-8-2-repairs-engine.md` and `plan-8-2-repairs-engine-3.md`; their open points are decided in `choices.md`). Done: the first step (merge 75: "to run" is one fact for each component, `ObservedComponent::to_run`) and the second (merge 81; brief `lib/spec/overhaul/briefs/plan-8-2-repairs-engine-2.md`: a failure stays until its own way out, a component runs only while the instance runs, a failed clean-up is no error of the change, a removal whose clean-up failed for good is kept until a retry). The findings 1, 3 to 12, 14 and 17 pass. The third step is cut in two (`choices.md`). Its first part is done (merge 86; brief `lib/spec/overhaul/briefs/plan-8-2-repairs-engine-3.md`): a change that meets an operation that goes on (findings 2, 15, 18, 20, 22), the points (c4), (c5) and (c6) below, and the older check for `External` in the graph's `open`. Its follow-up is done too (merge 89): the test that failed now and then was wrong, the kit's `fix()` skips a cause that the graph names no more, and two limits of a drain are 5 seconds again. The random runs with the seeds 231 and 252 are explained and repaired (step 8.2-seeds; brief `lib/spec/overhaul/briefs/plan-8-2-seeds-231-252.md`; the picks are in `choices.md`): two checks of the kit were wrong, and an accepted setting could be lost when a component failed before its turn. The tests that failed under load are repaired too (step 8.2-unsteady). What longer runs found after it has four steps, in this order, each with its brief in `lib/spec/overhaul/briefs/`: *8.2-answers*, which is done (`plan-8-2-answers.md`: a start while the sender leaves, a start that answers too early, a retry that gets no answer, the seeds 1079 and 1256), *8.2-open*, for what the review of 8.2-answers found (`plan-8-2-open-change-and-removal.md`: an all-or-nothing change that comes while a removal waits for its clean-up), *8.2-name* (`plan-8-2-name-waits.md`: only the component whose name is taken waits, the seed 1010) and *8.2-late* (`plan-8-2-late-settings.md`: an all-or-nothing change is applied only when every object has its settings). The aim of the four: the seeds 1000 to 1299 pass on all seven graphs, and five runs of all tests under load pass. The fourth step is drafted in two parts (`lib/spec/overhaul/briefs/drafts/plan-8-2-repairs-engine-4.md`; the picks are in `choices.md`): part a, the instance beside a failed component, is done (merge 90; brief `lib/spec/overhaul/briefs/plan-8-2-repairs-engine-4a.md`; after it the rows D1, D2, D5 and D6 of the replay of the unit model and their ignored tests can go, `lib/spec/overhaul/reports/management-a-and-engine-4a.md`), and part b, the put-back that builds anew, a creation that had failed before the change, and the guard for Failed at rest, has its brief (`lib/spec/overhaul/briefs/plan-8-2-repairs-engine-4b.md`) and comes after 8.2-late. The second part of the third step has its brief (`lib/spec/overhaul/briefs/plan-8-2-repairs-engine-3b.md`) and comes after part b of the fourth: the reader that keeps its object each time its sender leaves and comes back (findings 16 and 21, the ignored test `p5_a_failed_reader_keeps_its_failure_each_time`, and the two checks of the kit for 16). After it comes *8.2-wider* (`lib/spec/overhaul/briefs/plan-8-2-wider.md`): the random runs get the words of a host that they lack, because a reviewer found by reading a fault that no run could meet: applying a snapshot, another kind under the same name in one change, a stop and a start of the whole instance, and an all-or-nothing change. It comes before stage 7, which changes the same code for a logged graph. The code of register line 106 is done, with its models (merge 84; brief `lib/spec/overhaul/briefs/failed-at-rest-code.md`): one function publishes the change from Stopped or Blocked to Failed (`publish_failed_at_rest`, `controller/completion.rs`). Open: (b0) five other places that publish Failed can come from a state of rest for another cause, by reading, and no test reaches one (`choices.md`, "Failed at rest in the code"): a check in the code under test that every such change comes through the one function, and a judgement of each place on the model, with the next step in `controller/completion.rs`; (b1) two new findings, each with an ignored test: 21, a reader whose new object for a sender that is back cannot be built runs on with the old object and reads nothing of that sender; 22, a stop that meets the exchange of the object fails with `StaleGeneration`, and the component goes on running; (b2) finding 16 also hits a running reader, so the check of the runs in `random_runs/checks.rs` skips a reader whose sender was added in the same window: the skip goes with the repair of finding 16; (b3) four checks of the runs are weaker since the second step (`random_runs/checks.rs`): a removal that is kept may still be in the graph (decided: `choices.md`); `Blocked` may name the clean-up of a sender that leaves (question 43 of the page); a slow reader is not followed after its sender is added back (it goes with the repair of finding 16) or after a live setting that gave it a new object (right: a Failed reader gets a new one); the component with a window may stop with `Abort` (its drain meets its limit); (b4) a new component under the name of a kept removal waits in a definition, and an `add_` request for that name is refused, where both should wait (`choices.md`): with the next step in `lib/src/management/`; (b5) the repeated run of `p12_a_graph_that_tries_a_component_again_is_not_settled` takes 117 s for 34 s of processor time, probably the wait of the graph before a retry: not measured; each repair takes the `#[ignore]` off its test and puts its case back into the runs (about 7 to 9% of the scripts end early at a known fault today); (c2) one failure of the test of finding 20 in 60 runs is not explained; (c4) the shutdown of the instance and the `dispose` of the graph each count the same limit from their own begin, so a millisecond decides which of the two a host reads; the test `shutdown_outcome_cleans_a_resource_once_multi_thread` accepts both texts until one limit is handed down; (c5) found by stage 6, step 12b, with an ignored test (`u5_uf5_a_place_lost_in_the_switch_puts_the_change_back`): in an all-or-nothing change, `big-orders` loses its place while its own switch runs and keeps its data; the change ends as applied, and only then does the graph fail `big-orders`, where the model sees the lost place before every step of the change and puts the change back (the smallest case: `orders` with a buffer of 2, the `stop` of the old object held, 4 orders pushed, the `stop` released; 100 of 100 runs); for the third step of the repairs in the engine; (c6) after a put-back the graph starts a reader that is in error in the flow; by reading, that start ends no error (it is the graph's own, G9) and the reader fails again, as the model has it, and only the line of the component log says "ends the error": the third step shows it with a test and corrects the line; (d) no graph of the runs has an absent resource, so the rule on Pending is not reached; (e) the logged graph, after stage 7.
- **8.3 The sweep** of `lib/`, `components/contracts` and the flow core: **Done** (`status.md`).
  - The compiler reports no unused code, and no `#[allow(dead_code)]` is left outside test support.
  - The list of section 7.6 is empty.
  - No word of the old design is left in a name: a grep list, kept in the gate script, for the names that stages 1, 5 and 7 removed.
  - Every public name of `drasi-lib` is on the agreed page or has a reason in the gate report.
- **8.4 `lib/AGENTS.md` is written again** for the code as it is. Most of its rules describe machinery that is gone. `lib/spec/README.md` (Status) and the root `AGENTS.md` are made true. **Done** (`status.md`).
- **8.5 The full model checks**, once: `python3 lib/spec/check.py --jobs 2`, `rules.py --check`, `pictures.py --check`. `status.md` says what has run on which text.

- **8.6 What an operator sees of the data.** **Done** but for the tables of the speed, which need a quiet machine (`status.md`). Step 26 of the removal took out the metric series and the spans that only the older loops fed. The new data path gives its counts through the API (`component_metrics`, `progress_metrics`), and no series and no span for a record. The survey is done (`lib/spec/overhaul/surveys/observation.md`). It proposes 20 series (18 of the framework, 2 that the query component emits itself) and 7 spans; of the 37 entries that have no counterpart today, 15 come back, and each of the others has its reason there (no pipe, no outbox, nothing confirms an output, a sender never waits). How it is built: the runner calls one watcher, given in its `Options`, at each boundary and always after its lock is open (a push accepted or refused, a step with its time and how it ended, a record taken and sent, a load, a commit, a notice, a reader that is slow, a place that is lost); one subscriber in `lib/src/observability/` feeds the series from handles that it makes when a component is wired, so no name is looked up for a record. The `Record` of the contract does not change: the context of a trace and the time of the push travel in the runner's own stored form. An author gets one new door, `Build::metrics()`. Decided for review (choice 55; questions 24 to 27 of the page): the time to the end of a reaction counts from when the graph accepted the push; every operator gets it at the basic profile; one trace leads from a push to each reaction, and a notice and a load begin a new one; a series names the sender of a connection by its ID. The briefs are ready since 2026-12-31, in eleven steps (`lib/spec/overhaul/briefs/stage-8-step-6-*.md`; the order and the common part are in `-catalogue.md`), and where they differ from the list below they count: a new first step, `moments`, because the watcher of O3 names components and ports and a name would be looked up for each record; about 300 lines go in O2 and not 1,000, because the plugin boundary holds the rest until stage 9; the kind of O5 is set in `controller/build.rs`; the benchmark is `graph-runner/benches/speed`. Found on the way: `progress_metrics` goes through every connection of the graph for each component, which is slow in a large graph (in the step `gauges`). The steps, with one writer at a time in `graph-runner/src/world.rs` (O3 and O9) and a few lines of `controller/data_flow.rs` (O4):
  - *O1.* The catalogue on the page: each name, unit and label, one line of a scrape for each series, the trace of one order, and `build.metrics()`. Before any code.
  - *O2.* The catalogue in the contracts (`contracts/telemetry*`): the names, the units, the labels and the error kind for a reader that was too slow; the names of the older loops, the two settings without an effect and the profile `persistence` go (about 1,000 lines out). Reaches the plugin SDK and the Host SDK, which is out of the build (stage 9).
  - *O3.* The watcher in the runner (a new file `graph-runner/src/watch.rs`), called at every boundary after the lock is open. Done (merge 47). Open after it: (1) the speed without a watcher is measured only in instructions (0.8 to 1.2 % more for a record) and in the best of 14 runs; the medians of the wall time moved by up to 3.4 % on a machine with a load of 36, where a case that runs none of this code moved 27 %. Repeat on a quiet machine: `.overhaul/scratch/o3/fine.sh`, then `fine.py`. (2) With a watcher that only counts, a hop is 17 % slower and a chain 33 %: O4 must count without a lock and without an allocation, and this number is its limit to beat. (3) `Taken` has no late mark, because a record is late or not only when it is next to process; the mark is on the begin of the step and counted once. (4) A lost place, a slow reader and the end of a load that was cut can come from the task of another component, so they have no order with the moments of the reader itself.
  - *O4.* The subscriber: the counters of records, changes, calls, failures, refused pushes, late records, restarts, notices, slow readers and lost places. After O2 and O3.
  - *O5.* The door for an author: `Build::metrics()` with the kind of the component (`contracts/contract/build.rs`, `controller/launch.rs`).
  - *O6.* The gauges, read once a second for a graph: what a component does, the records and the size of a buffer, how far each reader is behind. After O4.
  - *O7.* The query component: the time of its evaluation and its live rows, and the span of an evaluation. After O5.
  - *O8.* Measure with `benches/speed`: off, basic, and with a trace of 1 in 100. A loss of more than 2 in 100 with telemetry off is a fault. After O4.
  - *O9.* The time of the push and the context of the trace in the runner's stored form; the time from a source to the end of a reaction; the spans of a push, a step, a load and a commit. After O4 and O8.
  - *O10.* Measure again; correct the sentence of `lib/AGENTS.md` that forbids these series; take out what nobody calls.
  - *Tests.* 31, named in section 6 of the survey, through `DrasiLib` with the scripted components and a recorder of metrics; among them: the counters equal the numbers of `component_metrics`, a failed step and its retry are two calls and one record, a place lost while stopped is counted once, nothing is registered when telemetry is off, and a recorder that asks the graph does not hang.
  - *Not confirmed by the survey.* What enforces `requirePluginMetrics` for a component of the contract; that an emitter of metrics works in `build` or in a step of such a component; what a commit costs in each store when a step wrote nothing.

**Gate A, for the owner.** His instruction: no migration of the plugins before a thorough review that DrasiLib works correctly and that the API and the form of a definition are right. One page for that review:

- The table of `rule_tests.py`: for each group of rules, the rules, the rules with a test, the tests.
- Each model's header: no difference left, or which and why.
- The examples of the page of stage 2, built and run as they are written: writing a component, testing one, the host's methods, and a definition in YAML with real queries.
- The lines of `choices.md` that he has not seen.
- Lines of `lib/src` before and after. The public methods before and after.
- The benchmarks before and after.
- What an operator sees of the data: the series and the spans of step 8.6, and the list of what went with the older loops.
- The time of the stages against their budgets.
- What was not checked.

No plugin is changed until the owner says that plugins can start.

### Stage 9. The plugin boundary

The plugin SDK (50,193 lines), the plugin ABI (3,343), the Host SDK (51,458) and the contracts (50,417) carry today's second authoring model. After this stage an author of a plugin writes the same code as an author inside the process, and exports it.

- **9.1** The ABI carries the one contract. The proxies of the Host SDK are the only code that knows the boundary.
- **9.2** What the old model needed and the new does not goes: the handler traits, the alternatives beside them, the 37 fields of `Capabilities` that no rule asks for.
- **9.2c** *What of the older durability the crates outside the build still use, and that has no successor* (stage 7, step 20; its review). In the Host SDK `plugins/processing/` with its calls in the plugin SDK (`services/processing.rs`): checkpoint, outbox pages, live rows and reset go with 9.1 and 9.2 and are not carried over. `management.rs` and `management/plugin_services.rs`: shared journals and delivery reactions needed `TransactionGroup` and `state_store_dependency`; DrasiLib refuses these kinds already. The purpose `Checkpoint` of a resource has no successor. `management/memory.rs` is not needed. In `lib-integration-tests`, `qos/` goes, and `query_output_atomicity`, `input_crash_recovery`, `garnet_recovery` and `index_observation` have to look elsewhere than into rows of the store. `examples/lib/observability` and the Stockroom starter name `ResourcePurpose::Checkpoint` (stage 12).
- **9.2b** *A newer version of a plugin keeps the data of its components in a logged graph.* Today a component whose type has one OUT port more, or lacks one that nobody reads, begins again at the next start, although no host asked for it (`later.md`; `with_other_ports` in `graph-flow/src/log.rs`). It comes before a host runs a logged graph with plugins that are updated.
- **9.3** The conformance kits of the plugin SDK (`components/plugin-sdk/src/testing*`, 6,235 lines) are built on the kit of stage 5.

- **9.4** The Host SDK, the instance host and the bridge come back into the build. What changed while they were out and has to be made good there: the state of a plugin is in the scope `component-state.<graph>`, which does not name the instance, and the clean-up of a store finds only what has the instance in its scope (step 6-C1); and a child instance of an isolation group gets the beginning of each component with its share and sets none itself. The way in which a change stops (decision 109, part 3) has to go through the instance host: `instance-host/src/isolation.rs` (about 352), the message in `protocol.rs` (127) and `host.rs` (926); and three callers of `apply_operations` pass four arguments in place of five (`host-sdk/examples/managed_instance.rs`, `host-sdk/tests/common/management.rs`, `lib-integration-tests/src/lib.rs`).
  - *A partial start of a child instance is no failed start.* `components/instance-host/src/host.rs` (about 884) treats it as one. Since 2027-01-01 the error of a start names also a failed component with `autoStart: false`, so one of these is enough. The child also gets no `instance` section, so it has five retries and the time limits of DrasiLib, whatever the definition says (853 to 866).
- **9.5** *A wait for an answer ends when the one who would answer is gone* (found in 8.2-quick-updates, 2027-01-01). In tokio a message that is sent at the moment its receiver is dropped can stay in the channel while any sender lives, so the `oneshot` inside it is never dropped. DrasiLib waits through `answer::of` now. `request` in the Host SDK's `proxy/transaction.rs` can hang in the same narrow moment, and so can `ask` in `capture/subscribers.rs` of `sqlite-common` with a handle bound to its worker (stage 10).

**Gate:** each kit component and the query component, built as a plugin and loaded through the Host SDK, passes the same rule tests as inside the process. The rule tests of stage 5 run twice, once each way.

### Stage 10. The pilot plugins, and Gate B

A small set that tests the contract on real needs before 30 more plugins depend on it. The contract may still change here. After Gate B it does not.

- **10.1 One family with a hard outside system**: the Postgres source, its bootstrap provider and `postgres-common`. It has transactions, a position in the outside system and reading again after a restart.
- **10.2 One simple source and one simple reaction**: `counter` and `log`.
- **10.3 One reaction that delivers to an outside system**: `http`.
- **10.4 The stores**: the RocksDB and Garnet state stores and the redb configuration store, against the line of writes of a logged graph.
  - *The log of a logged graph on RocksDB was never tried with a real loss of power, with a disk that fails, or on Linux.* The store tells the host that what it has survives a loss of power. If that is wrong, accepted records are lost and nobody is told. The tests only imitate it: a write that is cut, a commit that fails, a write that RocksDB refuses (`rocksdb/src/graph_log/tests.rs`).
  - *The same log was never tried with hundreds of components in one database, or opened after `enableArchive` went from on to off.* Every large logged graph meets the first. The second comes only with a new process, because DrasiLib refuses a change of the store of the log (T4).
- **10.5 The stories of 8.1 again, with these plugins**, and `lib-integration-tests` back in the build.

For each plugin the report says: its lines before and after, what its author no longer writes, and what was hard. What was hard becomes a change of the contract now, with the owner's yes, or a reason why not.

**Gate B, for the owner:** the report, and the code of one moved plugin for him to read.

### Stage 11. The other plugins

Side by side, one writer for each family, because a family shares a `*-common` crate. Section 7.7 has the list.

Each brief is the same: move the plugin to the contract; delete what the contract made needless; its own tests, the conformance kit of its role and one story with the kit pass; report the lines before and after. A plugin that does the work of a part of DrasiLib (section 7.7 marks the ones to look at) is not moved: it goes to the owner.

**Gate:** every plugin of the workspace builds and passes; `make test`, `make clippy`, `make check-plugin-dependencies`, `make test-dynamic-plugins`.

### Stage 12. The rest of this repository, and the last sweep

- **12.1** The instance host, the bridge between instances and the HTTP delivery receiver.
- **12.2** The examples under `examples/`, the benchmarks, `lib-integration-tests`, the reports of `xtask`.
  - *No definition with the transform `jq` has run through DrasiLib in a build that has the feature `jq`.* Every host that offers `jq` meets it. The runner has a test (`c4_jq_makes_what_its_query_says`); DrasiLib has only the one for a build without the feature.
- **12.3 The sweep of stage 8.3, over the whole workspace.**
- **12.4** `components/legacy/` (89 crates, 195,954 lines, outside the workspace, not built) stays unless the owner says that it goes.
- **12.5 For the owner:** the list of what is no longer true in the documents written for people, by document and section. The first part is there: what step 6-C1 changes in `lib/docs/`, as a patch (`reports/6c1-documents.patch`; not applied, because those documents wait for stage 12), and what stage 7, step 16c, part 1, changes in `docs/reference/` (`reports/16c1-documents.patch`). Line 124 of `docs/reference/api.md` has the older answer of a start and a stop (decision 107).
- **12.6** Every `AGENTS.md` and `lib/spec/README.md`. This folder is deleted, apart from what the owner wants kept.

**Gate:** section 1.2.

## 7. What the code has today

Read on 2026-12-30 at commit `839af5104`, by text search and by reading. Nothing was built for it. Counts of uses include comments and imports, so each is an upper limit.

### 7.1 The ways to declare, create and control a query

| Way | Where | Uses in `lib/src` / `lib/tests` / `lib-integration-tests` / `components` |
|---|---|---|
| **A definition entry** (stays): YAML, a `GraphDefinition`, `with_continuous_model`, `add_continuous_model`, `Query::cypher`, `Query::gql` | `lib/src/builder/query.rs` | `Query::cypher` 4 / 26 / 10 / 4. `Query::gql` has no caller |
| The query form: `QueryConfig` and its builder | `lib/src/config/schema.rs`, `config/input.rs`, `config/continuous_model.rs`, `lib/src/builder.rs` | `QueryConfig` 118 / 14 / 0 / 5; `QueryConfigBuilder` 82 / 25 / 17 / 5 |
| Its three public methods | `lib/src/lib_core/ops/continuous_model_ops.rs` | `add_continuous_model_config` 12 / 3 / 0 / 0; `add_continuous_model_with_handle` 10 / 1 / 1 / 0; `update_continuous_model_by_name` 5 / 0 / 9 / 0 |
| Its assembly and update | `lib/src/graph/runtime/query_assembly*` (888 lines), `graph/runtime/graph_query*` (920 lines), `management/runtime.rs`, `management/runtime/prepare.rs` | Inside the crate |
| The pipeline builder | `lib/src/graph/query/pipeline.rs` (820 lines), `DrasiLib::pipeline` | 1 / 7 / 7 / 5 |
| The wrapper factory | `lib/src/graph/query.rs` (731 lines), `graph/query/construction.rs` (218), `components/host-sdk/src/plugins/factory/query.rs` (605) | `with_query_factory` 2 / 2 |
| A specification built by hand in a component batch | `with_components`, `with_component_batch_factory`, `Request::provide`; helpers in `lib/tests/support/query/` | 15 / 26 / 13 / 46, for every kind |
| The Host SDK's `create_component_with_processing` | `components/host-sdk/src/plugins/factory/creation.rs` | About 70 in the Host SDK's tests, 6 in `lib-integration-tests` |
| The test query | `lib/src/graph/query/fixture.rs` and `fixture/` (3,342 lines) | 23 files of `lib/src` |

Helpers that exist for one of these paths: the helper source for delayed work (`lib/src/graph/query/scheduling.rs`, 352 lines); the ranked queue (`graph/pipe/ranked.rs`, 482, and `ordered_heap.rs`, 199).

Ways to control or read a query apart from the graph's own: a separate start of queries before the other components (`Runtime::start_queries`); the public trait `queries::Query`; `ContinuousModelTestControl`, which binds in two ways; two different types named `ResultsView`; output metrics that refuse every continuous model that is not a query.

A query has four written forms today: a definition entry; the flat settings of a specification; the stored copy `queryConfig`; and `DrasiLibConfig.continuousModels`, which only a test fills.

Tests in files that name each path (files / tests in those files):

| Path | `lib/src` | `lib/tests` | `lib-integration-tests` | `components` |
|---|---|---|---|---|
| The query form | 19 / 337 | 13 / 73 | 4 / 21 | 7 / 44 |
| The pipeline builder | 2 / 61 | 5 / 23 | 1 / 8 | 5 / 31 |
| The test query | 17 / 305 | | | |

### 7.2 Writing a component

| | Inside the process | In a plugin |
|---|---|---|
| The component | `Component` (`lib/src/graph/component/contract.rs`): 24 methods, 8 required | `PluginComponent` (`components/plugin-sdk/src/component.rs`): 8 required, 4 more |
| The role | `Source` (`next`), `ContinuousModel` (`transform`, 8 more), `Reaction` (`completion`, `handle`, 5 more), `Service`, `BootstrapProvider` | `PluginSource`, `PluginContinuousModel`, `PluginReaction`, `PluginService`; nine handler traits; `ContinuousModelLogic` with 4 required and 17 more methods; three alternatives beside them |
| The factory | `ComponentFactory` (`lib/src/graph/engine/specification.rs`): 23 methods, 4 required | `Factory`: 4 required, 4 more; `BootstrapFactory` and two provider traits |
| Context types | 8 | 10 |
| For a source: traits / required methods | 3 / 13 | 3 / 13 |

- **Ways to send**: the graph pulls with `Source::next`; a model returns a list from `transform`; `SourceAdmission` has seven `admit` calls; the Host has six; an application pushes through a handle. An author numbers and encodes most outputs by hand.
- **Ways to receive**: `transform`, `handle`, `handle_batch`, with the port checked and the record decoded by the author; a separate set of types for starting data.
- **Stated more than once**: the claims (three places); `binds_inputs` (factory and instance); the descriptor (specification and instance); a setting (a schema field and a struct); what an update needs (three places); the settings are read in `declare` and again in `create`.
- **Two ways for one job**: `next` or admission; a reaction or a delivery handler; `PluginContinuousModel` or `ContinuousModelLogic`; `transform` or `transform_in_transaction`; a factory, an application constructor, or an object handed to the builder.
- **The smallest that exist**: a source with a factory, about 650 lines in three files (`components/mock`); a continuous model, 351 lines (`components/testing/src/map_filter.rs`); a reaction with a factory, 199 lines.

### 7.3 The data path

`lib/src/graph/` is 113,259 lines (81,747 without its test files). `lib/src` is 198,206.

| Part | Where | Lines |
|---|---|---|
| Pipes: bounded, broadcast, ranked, retained, their stores, budgets and feedback | `graph/pipe.rs`, `graph/pipe/*.rs` | 13,553 with the next row |
| The QoS channel: one journal and a cursor for each subscriber, with admission, replay and recovery | `graph/pipe/qos.rs`, `graph/pipe/qos/` | In the row above |
| Edges and positions | `graph/engine/edge_delivery.rs` (1,052), `port_progress.rs` (1,430), `input_progress.rs` (661), `position_binding.rs` (228), `flow.rs` (545), `emissions.rs` (493) | 4,409 |
| The node loop | `graph/engine/processing.rs` (611), `node.rs`, `run.rs`, `execution.rs` | 1,531 |
| Reactions: batches, retries, the delivery ledger | `graph/engine/reaction_batching.rs` (773), `reaction_delivery.rs` (289), `graph/delivery.rs` (807), `delivery/` | 2,964 with tests |
| Recovery | `graph/recovery.rs`, `graph/recovery/`, `graph/engine/recovery.rs`, `engine/retirement.rs` | About 3,700 |
| Bootstrap | `graph/bootstrap.rs`, `graph/bootstrap/` (13 files) | 5,946 |
| State lanes and outputs | `graph/engine/state_lane.rs`, `graph/output/` | About 3,900 |
| Built-in models | `graph/continuous_models/`: time merge (2,319), transaction (1,445), middleware (2,380) | 6,207 |

Against the rules:

| Rules | Today |
|---|---|
| C2 | Each connection has a pipe of its own, of four kinds. The QoS channel is the nearest to one buffer with positions, and it is opt-in |
| C3, C4 | The schema of an output is checked before it is sent. A port has no transforms: transforms are separate components |
| C5 | Three ways to order inputs, all optional. Only the time merge waits for a sender, and its late record fails, goes to another port or is dropped |
| C6 | A transaction is opt-in. A step can send many outputs |
| C10 | A source component over the query's queue of delayed work |
| S1, S2, S6 | An edge is switched off and on with its subscriber. No notice with the Graph Time, no finish and then wait |
| S3 | The opposite: a full queue makes the sender wait, and one slow subscriber can hold its siblings |
| S4, S7 to S9 | Counters of a pipe only. A capacity is fixed in the settings |
| B1 to B3 | Bootstrap edges, providers and state lanes. No one choice of three |
| F1 to F3 | No switch apart from the lifecycle |
| M1, L1 to L6 | Durable or not is chosen for each pipe and each component. No common order of writes, no crash point of the whole graph |
| G5 | Connections are unbound first, and what was not read is erased |

### 7.4 Test components

| Where | Lines | Gives | Can script |
|---|---|---|---|
| `components/testing` | 3,756 | A sequence source and its bootstrap provider, two models, three reactions | Data, step by step. No failing hook, no slow reader |
| `components/mock` | 2,179 | A source and a bootstrap provider | Generated data |
| `lib/tests/support/scripted.rs` | 783 | A source, two models, four reactions | Every hook and update. No data |
| `lib/tests/support/graph_fixtures.rs`, `feed.rs` | 658 | A source, a model, a reaction | Fixed outputs |
| `lib/tests/support/persistent_faults.rs` | 233 | A state store with faults, child processes to end | Storage faults, crashes |
| `lib/src/test_fixtures*`, `lib/src/test_support*` | 4,638 | Builders, waits, a replayable source, a failing source, clock control, results | Replays, physical time |
| `components/plugin-sdk/src/testing*` | 6,235 | Conformance kits for each role | Doubles of the host's services |
| Private copies in `lib/tests` | | 16 `TestSource`, 17 `TestReaction` | |

No set has both data and scripted hooks. `apply_desired` is defined four times and `eventually` twice. There are four results views.

### 7.5 The public methods of `DrasiLib`

64 public methods. 33 are the change API in `lib/src/lib_core/api.rs`:

`apply`, `preview`, `validate`, `receipt`, `add_source`, `add_continuous_model`, `add_reaction`, `add_results_view`, `update_component`, `remove_component`, `apply_snapshot`, `settled`, `start_component`, `stop_component`, `retry_component`, `component_entry`, `configuration`, `save_snapshot`, `snapshots`, `snapshot`, `export_snapshot`, `delete_snapshot`, `status`, `needs_fixing`, `components`, `component`, `component_schema`, `component_metrics`, `progress_metrics`, `watch`, `logs`, `id`, `settings`.

The other 31:

- `lib/src/lib_core.rs`: `builder`, `start`, `stop`, `shutdown`, `seed_outcome`, `provider_registry`, `supply_application_component`, `telemetry`, `component_logging`.
- `lib/src/management.rs`: `remove_component_by_id`, `create_managed_components`, `configuration_is_persistent`, `apply_operations`, `export_definition`, `normalize_definition`, `definition_schema`, `reconcile_desired_state`, `register_component_factory`, `configuration_changes`.
- `lib/src/graph/instance/ops.rs`: `create_components`, `graph_control`, `output_catalogue`, `inspect_inventory`, `add_component`, `pipeline`, `inspect_graph`, `graph_info`.
- `lib/src/lib_core/ops/`: `add_continuous_model_config`, `add_continuous_model_with_handle`, `update_continuous_model_by_name`, `graph`.

More than one way for one job today: seven ways to add a component after the build and nine on the builder; two ways each to update and to remove; five ways to register a factory, in three registries; two request types; two status reports (`InstanceStatus`, `ManagementStatus`); two public types named `GraphSnapshot` and two named `GraphState`; five methods that read the graph; four error types, with two ways to say that a component is missing.

### 7.6 Dead code and leftovers

- `DependencyStoppedError` (`lib/src/error.rs`) is never returned.
- `DrasiLibConfig.continuous_models`: the builder always writes an empty list.
- No other use anywhere, by name: `QueryConfigBuilder::with_recovery_policy` and `with_bootstrap_timeout_ms`; `get_events_by_id`, `get_dependents_by_id`, `get_dependencies_by_id` in `lib/src/component_graph/graph.rs`; `with_trace_link_limits` and `operation_filter` in `lib/src/observability/telemetry.rs`.
- A doc link to `Self::apply_configuration`, which does not exist (`lib/src/management.rs`).
- 98 public names of `lib/src` have no use outside tests, by a search by name. The compiler must confirm each (step 1.10).
- `#[allow(dead_code)]` outside tests: `lib/src/lib_core/inspection.rs`, `components/contracts/src/configuration_change.rs`, `components/plugin-sdk/src/lifecycle.rs`.
- Two one-variant enums: `NewComponentDefinition`, `ComponentUpdateDefinition`.
- The docs of `lib/src/lib.rs` say that there is no event history, and `lib/src/component_events.rs` keeps one.

### 7.7 The plugins

37 crates carry plugin metadata: 104,942 lines. None depends on `drasi-lib`: each uses the plugin SDK. With the two state stores and the configuration store, 40 crates and 123,029 lines.

| Family | Crates | Lines |
|---|---|---|
| Postgres | source 7,527, bootstrap provider 964, stored-procedure reaction 1,757, `postgres-common` 8,647 | 18,895 |
| MySQL | source 2,220, bootstrap provider 506, stored-procedure reaction 1,505, `mysql-common` 14,095 | 18,326 |
| SQL Server | source 4,797, bootstrap provider 524, stored-procedure reaction 2,245, `mssql-common` 8,391 | 15,957 |
| SQLite | source 6,120, bootstrap provider 1,482, `sqlite-common` 6,696 | 14,298 |
| GitHub | source 9,774, bootstrap provider 111, identity provider 1,479, `github-common` 10,847 | 22,211 |
| HTTP | source 4,647, bootstrap provider 4,111, reaction 4,393, the delivery receiver 895, `network-common` 6,556 | 20,602 |
| gRPC | source 1,869, reaction 4,185 | 6,054 |
| Single | sources `otel` 6,258 and `counter` 1,036; reactions `sse` 3,547, `log` 2,475, `capture` 692, `profiler` 670; `storedproc-common` 4,149; secret store `file` 451; identity `test-fixture` 490; `mock` 2,179 | |
| Continuous models | `query` 2,250, `optimizer` 5,268, `scheduler` 4,876, `policy` 3,737, `geometry` 3,359, `view` 1,878, `middleware` 1,091, `arithmetic` 713 | 23,172 |
| Stores | RocksDB 8,147, Garnet 6,930, `state-stores/common` 1,969, redb configuration store 3,010 | 20,056 |

To look at before it is moved, because it may do the work of a part of DrasiLib: `middleware` (the transforms of a port, C3 and C4), `scheduler` (delayed work, C10), `view` (a results view), `mock` (the kit).

Outside the plugins: the plugin SDK 50,193 lines, the contracts 50,417, the Host SDK 51,458, the instance host 4,640, the bridge 7,638, the plugin ABI 3,343.

### 7.8 Building and testing

- 76 workspace members. The profiles `test-plugins`, `test-host`, `test-host-otel` and `test-host-base` each have a build folder of their own, so `make test` builds much of the workspace more than once.
- `make test` runs, in order: the tests of four foundation crates; one `cargo build` for each of the 37 plugins; the workspace without the Host SDK; the Host SDK three times with different features; the doctests twice.
- `.config/nextest.toml`: as many test threads as processors; two groups of tests that run one at a time; a slow-test limit of 60 seconds.
- Tests: 1,123 in `lib/src`, 910 in `lib/tests`, 259 in `lib-integration-tests`.
- The tests of `drasi-index-garnet` and one test of `shared-tests` need a container runtime.
- No workflow runs for a branch without a pull request. Run the gates here.

## 8. What was checked for this plan, and what was not

Checked:

- The inventory of section 7, by four read-only surveys of the working tree at `839af5104`.
- The reference numbers of section 4.2: run on the machine named there, through `timed.py`.
- `timed.py` and `rule_tests.py`: run on that machine. `rule_tests.py` reports 111 rules, 5 with a test.
- The names of the actions and example graphs of `mcg.qnt`: read from the model.

Not checked:

- Nothing in section 7 was confirmed by a build. A count by name is an upper limit.
- The export of runs by the simulator was tried on one example graph of `mcg.qnt` (section 5.3 D). A driver that replays a run on Rust code was not built (step 3.1).
- Which modules of the data path the models do not cover and the design keeps (step 5.5).
- Whether `make clippy` and a plain check share a build cache (section 4.2).
- `make test`, `make clippy` and the model checks were not run for this plan: no code and no model changed.
- The typos check: the tool was not on the machine.
