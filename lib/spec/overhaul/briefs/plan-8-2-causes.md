# Plan 8.2: the causes of the faults that the random runs found

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vx/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `d82`. The primary agent is `main` (SendMessage, to: "main"). Your
tree is not merged.

Other engineers work in other copies at the same time:
- One engineer (`s6-6cl`) changes `lib/src/graph/engine/controller/`; one (`s6-9a`) changes
  `lib/src/management/`; one (`s6-12a`) writes a new test file. Your tree is not merged, so you may change
  any file in it to find a cause; your report and your page are what counts.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rt/` is `lib/src/management/runtime/`. Example
graph: `orders` -> `big-orders` -> `email`.

## What this step is

An engineer wrote long random runs of whole graphs (`components/test-graph/tests/random_runs/`: `main.rs`,
`graphs.rs`, `script.rs`, `run.rs`, `checks.rs`, `findings.rs`). They found 20 faults of DrasiLib. Each has a
test in `findings.rs` that says what is right, with `#[ignore]`. The list with one line for each is
`<work>/.overhaul/reports/r82-findings.md`: read it first. In your tree (which is newer than the one of the
random runs) 4 of the 20 pass and 16 fail:
- pass now: `g9_a_place_lost_during_a_live_change_is_told`, `p12_a_live_setting_of_a_blocked_reader_comes_to_a_rest`,
  `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest`, `t1_a_live_setting_of_a_failed_component_is_accepted`.
- fail: the other 16.
**You find the cause of each fault and prove it. You do not deliver a repair.** Your tree is NOT merged:
two other engineers change `ctl/` and `rt/` right now, and the repairs are made after their work has landed.
What you deliver is one page that lets an engineer repair each fault in an hour instead of a day.

## Tasks

1. **The four that pass.** Run each 50 times (`--stress-count 50`, with `--run-ignored ignored-only`). One
   that fails once is not repaired: it is a fault of timing, and you treat it as one of the others. For one
   that passes 50 times, find which change repaired it if you can in ten minutes (the steps since then: an
   update of a component at rest, the words `replace` and `begin_again`, rule G10; `lib/AGENTS.md` and
   `lib/spec/overhaul/status.md` name them), and say so.
2. **Each fault that fails: the cause.** Run its test alone, read what it prints, and follow the code. Use
   the component log and the journal of the graph, and add prints in your tree as you need. The cause is a
   function and a decision in it ("`X` in `ctl/y.rs` does A when the component is in state S; the rule says
   B"), not a symptom. Name the rule of `lib/spec/rules/computation-graph.md` or
   `lib/spec/rules/drasilib-as-a-unit.md` that the code breaks, and the action or property of the model that
   says what is right (`component_state.qnt`, `dependency_wait.qnt`, `drasilib_unit.qnt`, `unit_flow.qnt`,
   `mcg.qnt`). Read the model's action before you write what it allows.
3. **Is the test right?** For each fault check the expectation of its test against the rules page and the
   model. If the test asks for something that no rule says, or that a rule or a line of
   `lib/spec/overhaul/choices.md` decides the other way, say so with the words of the source: then it is no
   fault of the code. If neither the rules nor the model decide it, say that; do not decide it.
4. **Prove the cause with a trial repair** where the repair is small (up to about 40 lines): make it in your
   tree, run the test of the fault 20 times, then run `cargo nextest run --locked -p drasi-lib -p
   drasi-test-graph --no-fail-fast` once for all trial repairs together and name each test that they break.
   Keep each trial repair as its own patch file in your scratch folder (`diff -u` of the file before and
   after, one fault or one cause for each patch; keep a copy of each file before you change it). A repair
   that is larger: describe it in five lines at most, and do not build it.
5. **Group the faults by cause.** Faults that one repair ends are one group. For each group: the files and
   functions that the repair changes, and whether it needs `ctl/`, `rt/`, `graph-runner/` or the kit.
6. **The three sightings that were not explained** (the last lines of the list). Give each at most fifteen
   minutes with its seed; say what you found, or that you found nothing.
7. **The page.** Write `<work>/.overhaul/reports/d82-causes.md`: for each fault its number, the cause in two
   lines, the rule and the model's action, "test is right" or what is wrong with it, the repair (patch file,
   or the description), its group. Then the groups, in the order in which you would repair them, with the
   files of each. At most 200 lines.

## Decided for you

- A fault is a fault of the code only when a rule or a model says what is right. "the model gets the answer
  first" (`AGENTS.md`): where neither decides, it goes to `main` as a question, with the smallest case.
- A user's stop is kept: "start and stop can be called at any time and will set the components dataflow to
  either on or off, but it will not have an effect until the component is running" (the owner; rule F2 and
  the register `lib/spec/rules/decisions.md`). A change of the graph never starts what a user stopped (P9).
- A failure is told until a person acts: a reader that falls off is Failed "until a start request" (G9), and
  the cause of a failure stays readable (P13, G7).
- `settled` answers only when the graph has nothing left to do for that revision (P12; `choices.md`, search
  "settled").

## Not in this step

A repair that is merged. A change of a test of another file than `findings.rs` (and there only an `#[ignore]`
text, if you find a better cause). Any change of a model, a property or a rule. The model checker.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` into your tree first; zsh does not split unquoted variables. Time every
  run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label d82-<what> -- <command>`. Script files, patches and notes of
  your own go in `<work>/.overhaul/scratch/d82/`. If a run's wall time is more than three times its processor
  time and no test in it waits on its own limit, tell `main` at once.
- A finding alone: `cargo nextest run --locked -p drasi-test-graph --test random_runs --run-ignored ignored-only -E 'test(/<name>/)' --no-capture`.
- No test passes by trying again or by a fixed sleep. Never weaken a test.
- Never start TLC, `check.py`, `mutants.py` or `simulate.py`. Commit nothing, push nothing, install nothing,
  no `sudo`. Write nothing outside your tree, your scratch folder and the one page.
- Report only what you ran or read yourself, and say plainly what you could not confirm.

## Report (final message, at most 30 lines)

The path of the page. The groups in one line each: the cause, the faults it ends, the files. Each test that
is wrong or that no rule decides, in one line. Each fault whose cause you did not find. The summary line of
the run of all trial repairs together, and the tests that they break.

Budget: 200 minutes.
