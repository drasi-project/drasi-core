# Survey for stage 6: DrasiLib as a unit, against the code of today

You are `s6`. You READ and you write ONE file: `<work>/.overhaul/surveys/stage-6.md`.
You change no other file, build nothing, run no test, commit nothing, install nothing, never run `sudo`,
never start TLC, `check.py` or `mutants.py`. Budget: 90 minutes.

Read the tree `<work>/.overhaul/trees/base-m21/drasi-core` (a frozen copy with no `.git`). Other engineers
change other copies at the same time; do not read their copies.

## Why

The owner wants `drasi-lib` "fully in line with the new models", "both more powerful/capable and easier to
program against", with one way for everything and no old code left. The models of DrasiLib as a unit are the
rule (`lib/spec/drasilib_unit.qnt`, `lib/spec/unit_change.qnt`, `lib/spec/unit_flow.qnt`; the same in words:
`lib/spec/rules/drasilib-as-a-unit.md`, 61 rules in the groups U1 to U8). The code has no all-or-nothing
change, no put-back, one object for each node, and no test for U5, U6 or U7. Stage 6 of
`lib/spec/overhaul/plan.md` builds this. Engineers will get one step each, in a copy of the tree, with one
writer for each set of files. They need a step list that is true to the code. That list is your product.

## Read first

1. `lib/spec/rules/drasilib-as-a-unit.md` (all), and the headers of the three models above: each header
   lists where DrasiLib differs today. `lib/spec/rules/decisions.md` for the owner's words where a rule is
   not clear (never propose again what a line of it replaced).
2. `lib/spec/overhaul/plan.md`: stage 6 (steps 6.1 to 6.7), stage 5 (the findings under 5.2 and 5.3 that
   name the unit rules), section 7.5. `lib/spec/overhaul/choices.md`: choices 36, 38, 43, 44, 49, 50.
3. `lib/spec/overhaul/call-sites.md`, section 3 (the host): the agreed call sites. The owner's rule is "show
   the call site before building an API": each new method is built as that page has it.
4. The code: `lib/src/lib_core/api.rs` and `lib/src/lib_core/`; `lib/src/management/` (the driver in
   `runtime/`, `apply.rs`, `change/`, `store`, the journal, snapshots, `hosted.rs`);
   `lib/src/graph/engine/controller/` (reconcile, `update_plan`, `data_flow.rs`);
   `lib/src/graph/component_type.rs`; `graph-runner/src/` only where a switch of objects needs it.
   Tests that exist: `lib/tests/management/drasilib_unit.rs`, `drasilib_api.rs`, `rules_*.rs`.
5. `<work>/.overhaul/surveys/old-path-removal.md`, section 4.2: the removal steps 20 to 30 that are still to
   come change some of the same files. Say for each of your steps which removal steps must be before it,
   which can run beside it, and which it should wait for to avoid work that is thrown away.

## What the survey says

For each of: U5 (best effort or all-or-nothing, the time limit, `withdraw`, the put-back as a new revision),
U6 (the active and the staged object of a node, the switch, the kept object, a damaged one), U7 (objects that
the program supplies, and what stops being stored then), UF1 to UF5 (a change of a host while data flows),
each other difference in the header of `drasilib_unit.qnt` and `unit_change.qnt`, and choice 50 (an open
moves no revision):

- **The rule**, in one or two plain sentences, with its rule numbers.
- **Today**: what the code does, with file and function. Say "nothing" where there is nothing. Say where code
  of the older form does something close that must NOT be kept (for example the update boundaries
  `InPlace`/`Restart`/`Recreate`, a retained update, `ChangeRequest::provide`), and what of it can be the
  base of the new code.
- **The gap**, as a list of things to build, change and remove.
- **The call site**: the lines of section 3 of the page that a host writes for it. If the page's call site
  cannot be built as written, or a method that the rule needs is not on the page, say so exactly.
- **Tests**: the names of the rule tests to write (`u5_…`, `u6_…`, `u7_…`, `uf1_…`), each in one line,
  through the public API with the scripted components (`components/scripted/`), and which action or
  property of the model each one follows.

Then:

- **Steps.** A table: step, what it does, files it writes (a set that no other step of the same round
  writes), rough size (lines, tests), what must be before it, what can run beside it. A step is work for one
  engineer for two to four hours. Say which step is first and why.
- **What the models do not decide.** Each open point in one paragraph, with the answer that follows from the
  models or the owner's recorded words where there is one, and "no answer in the models" where there is none.
  Do not invent an answer, and do not propose a change of a model: a model changes only with the owner's yes.
- **What I could not confirm.** Plainly.

## Form

Plain English, short sentences, no line numbers of code in running text (file and function names instead),
at most 500 lines. Use the names of the running example where an example helps (`orders`, `big-orders`,
`audit`, `email`, `disk`). Report only what you read: for each claim about the code, the file and the
function. Your final message is at most 25 lines: the first step you propose, the number of steps, the three
largest risks, and the open points by name.
