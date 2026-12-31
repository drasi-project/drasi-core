# The removal of the old data path: what every step has in common

The map is `<work>/.overhaul/surveys/old-path-removal.md`
(read only). It sorts every module and every test of `drasi-lib` and gives 30 steps in an order. Your brief
names your steps: the rows of its section 4 are your task, and its sections 1 to 3 tell you about your files.
The survey is a map and not a proof: its author did not read the bodies of most tests (its section 6), and its
line counts are estimates. The compiler and the tests are the judge.

## Your tree

A COPY of the repository, named in your brief (no `.git`; nothing is committed and you commit nothing). Work,
build and test ONLY there, with the `CARGO_TARGET_DIR` that your brief names. Other engineers work at the same
time in the main tree and in other copies, and the primary merges all of it file by file. So: touch only the
files of your steps; do not reformat or reorder lines that you do not change; do not rename what your step does
not name. If your step needs a change in a file of another step, make the smallest one and name it in the
report.

## Read first

Root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); the survey (its head, the three
rules of section 4, your rows, and the parts of sections 1 to 3 about your files); `lib/spec/overhaul/plan.md`
sections 1.4, 1.5 and 3.7; `lib/spec/rules/computation-graph.md` and `lib/spec/rules/drasilib-as-a-unit.md` for
each rule that a test of yours names; `lib/spec/overhaul/call-sites.md` where your step touches the public API
or the written form (the page is the rule for both); the tests on the new path
(`lib/tests/management/{new_data_path,real_query,starting_data,running_changes,failures_and_ends,settled,stores,flow_at_a_component}.rs`)
and `components/scripted/` (the scripted components on the contract).

## The rules of the work

1. **This is exchange and removal. No new behaviour, and no change of a behaviour that stays.** You change no
   model, property or rule, and no document for people. `lib/AGENTS.md`: correct only a sentence that your step
   makes untrue.
2. **A test of a rule is on the new path before the old code under it goes.** A test that you exchange keeps
   its name and everything that it asserts; only the components change (the scripted components of
   `drasi-scripted-components` on the contract, the real query, the program's own components) and it goes
   through the public API where the old one did. No test passes by trying again or by a fixed sleep: wait for
   `settled(revision)` or for a state.
3. **Before you delete a test as "said twice", read both bodies.** It is said twice only when the test on the
   new path asserts the same thing. Each deleted test gets a line in `lib/spec/overhaul/deleted-tests.tsv`, in
   the form of the lines that are there: the test, and why (the module it tested is gone; or the name of the
   test that says the same on the new path; or the rule or choice by which the behaviour is gone).
4. **A test that should pass on the new path and does not is a finding.** Keep it, failing, with
   `#[ignore = "finding <n>: <one line>"]`, and report it with what a user would see and the rule. Do not
   weaken what it asserts, and do not repair the library outside your step.
5. **A deletion is checked by the compiler.** Before you delete a module, find its callers yourself. From step
   11 on: take the `allow(dead_code, ...)` at the top of `lib/src/lib.rs` out in your copy, build, read the
   warnings for your own files and for what your deletion left without a caller, delete that too, and put the
   `allow` back before you finish.
6. **No rule loses its last test.** Run `python3 lib/spec/overhaul/rule_tests.py` before you start and at the
   end, and compare the lists, not only the counts.
7. Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
   "bootstrapper", "consumer", and no `v1` module.

## Builds and time

`. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time every
run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
`python3 lib/spec/overhaul/timed.py --label <your name>-<what> -- <command>`. Keep script files in a folder of
your own name in the scratch folder `<scratch>`. The library is one
large crate: `cargo check -p drasi-lib --tests` takes one to four minutes after a change of the library, and the
first build in your tree takes longer. Run only the tests that your change can reach while you work
(`cargo nextest run --locked -p drasi-lib --test <program> <filter>`, or `--lib <module path>`). If a run's wall
time is more than twice its processor time and no test in it waits on its own limit, tell `main` at once with
the line of the timer.

Once at the end of each step: `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
`cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`,
`cargo test --locked --doc -p drasi-lib` if you changed a documented public item, and the conformance record as
`lib/spec/AGENTS.md` describes it if you changed a test that changes states.

## Report (final message, at most 22 lines)

For each step: the tests exchanged, deleted (and for which of the three reasons) and new; the production lines
that went; the findings, worst first; what the survey had wrong. For the merge: every file you changed, added
and deleted (three lists, paths from the root of the tree). The summary line of each final run, and the two
lists of `rule_tests.py` compared. Say plainly what you could not confirm.
