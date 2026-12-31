# lib/spec - Computation Graph specification

[README.md](README.md) is the specification's guide for everyone. It covers
the specification's purpose and scope, its authority, how a model is built,
how to run the checks and how to contribute. It binds agents exactly as it
binds people. This file adds only how an agent works here, and repeats
nothing from README.md. If the two ever seem to disagree, stop and report
the conflict instead of choosing between them.

## Before you change anything

1. Read README.md in full.
2. Read the header comment, the properties and the instances of every model
   the task touches.
3. Run `git status` in drasi-core. Leave alone every change you did not make,
   because other sessions may be working in the same checkout.

## The model comes first

An accepted model is the rule for the behavior that it defines. A change of
that behavior has one order, and no step is skipped:

1. The user agrees to the change of the model.
2. Change the model, and every model that imports it and no longer holds.
   Run their checks.
3. Change DrasiLib's code and its tests to follow the model.
4. Run the checks that compare the code with the model.

Never change model-defined code or behavior first and the model afterward,
and never leave the two apart at the end of a change. When a defect shows
that the model has no answer, the model gets the answer first. When a check
of an importing model fails after your change, that is a finding: report it,
and change what that model's property means only with the user's agreement.

## The rules pages and the record of decisions

`rules/` holds the design in words: `computation-graph.md` (the rules of the
plumbing, of the data flow and of the two together, on one page),
`drasilib-as-a-unit.md` (the rules of DrasiLib as a host sees it) and
`decisions.md` (the decisions behind the rules, in the words of the owner of
the design, with their dates, and what was replaced). "The owner" in those
pages is the user.

- `rules/decisions.md` is the only place a decision lives. The owner's words
  stand as written: never shorten a decision and then work from the
  shortened form, and never correct the typing of a quote.
- Read `rules/decisions.md` before you answer a question about the design,
  and give it whole to any agent that drafts a model. Each rule in a draft
  points at a line of its Part 1, or is marked as an addition.
- When the user decides something, three things happen in the same turn: the
  user's words go into Part 1 of `rules/decisions.md`, every older line on
  the same subject is marked REPLACED or FOLDED, and the rules page changes.
  Nothing else changes Part 1. Then the models change to match the page, as
  "The model comes first" says, and `python3 lib/spec/rules.py` must report
  that the page and the models agree.
- Never propose again what Part 2 of `rules/decisions.md` lists as replaced.
  Never work from a replaced model, cite one or bring one back.
- Before you report a problem, find the line of Part 1 that it breaks. A
  problem that breaks only an addition (Part 3, or a rule that the rules
  page marks with †) is not a choice for the user: tell it in one sentence,
  with the fix that you ask for. The fix is still a change of a model, so
  the user agrees to it first.
- Put one issue to the user at a time, from the basics, with the names of
  the running example written out (`orders`, `big-orders`, `email`). State
  the current rule whole and in plain words, without line numbers, and never
  give an older line as a reason beside a newer rule.
- `mutants/<model>.json` lists the broken-rule tests of a model. With a new
  rule and its check, add a test that breaks the rule, and run
  `python3 lib/spec/mutants.py <model>`. A test that "still holds" is a
  finding: no check tests that rule.
- `rules/component-states.svg` and `rules/component.svg` are the two pictures
  of the design, and `pictures.py` writes them. Never change a picture by
  hand. After a change to the table `TRANSITIONS` of `component_state.qnt`,
  or to a rule that a picture shows, change `pictures.py` to match, run it,
  and look at the picture that it wrote. `python3 lib/spec/pictures.py
  --check` fails when the state picture and the table differ, when a picture
  names a rule that the rules page does not have, and when a picture in
  `rules/` is not what the script writes.
- `background/` holds dated records, and none of it is a rule. Do not change
  a dated record to match a later decision.
- `overhaul/` holds the plan of the code changes that bring DrasiLib to the
  models, and its tools. It is a plan, not a rule. `overhaul/plan.md` lists
  only the work that is not done: a finished step is deleted from it in the
  commit that finishes it. Read its sections 2 to 5 before you change code
  for the overhaul: they say how the agents work, how each build, test run
  and model check is timed (`overhaul/timed.py`) and what stops the work when
  a run is slow, and how the models guide the code and judge it.
  `overhaul/rule_tests.py` lists which rules have a test in the code that is
  named after them. `overhaul/page_examples.py` checks that each example
  of section 1 of `overhaul/call-sites.md` is the text of a test of the
  component contract (`components/contracts/tests/contract/`): change the
  page and that test together. `overhaul/choices.md` records each choice that the
  primary agent made where the rules were silent, for the owner's review:
  such a choice is not a rule until the owner confirms it.
  `overhaul/call-sites.md` shows the API and the YAML form that the code is
  taken to, and it is a proposal until the owner has reviewed it.
  `overhaul/status.md` says where the work stands.

## Decisions that need the user

Ask the user before you do any of the following. Once the user agrees,
follow README.md's process for it.

- Accept a model, set or change the specified value of a behavior switch, or
  change what a property of an accepted model means.
- Change a rule of a page in `rules/`, or mark a line of Part 1 of
  `rules/decisions.md` as replaced.
- Change DrasiLib's code, its tests or its documents to match a model, or a
  model to match the code.
- Add or change an entry in the backlog
  (`lib/docs/computation-graph-remaining-work.md`).
- Model anything outside the scope README.md defines.
- Add a tool or a dependency to the checks.

## Integrity

- A failing check means the model, the property or the code is wrong. Find
  which, and report it with the counterexample. Never hide a failure
  instead, by any of these means:
  - weakening, removing or renaming a property;
  - shrinking an instance's bounds;
  - changing a check's expectation;
  - changing how `check.py` judges a result, or how `conformance.py` judges
    a record;
  - adding a line to `lifecycle_differences.tsv`. A state change of the code
    that the accepted model does not have is a defect of the code: fix the
    code, or ask the user for a change of the model.
- Report only results you produced: the command you ran and the runner's
  summary line. Never call a property proved unless its proof check passed.
- Ground every statement about DrasiLib in the code. Name the file and the
  symbol, and open them to confirm.
- When the working tree holds changes that are not yours, model the
  committed code (`git show HEAD:<path>`).
- Say plainly what you could not confirm.
- Report every finding to the user, with the check that shows it.

## Working beside other agents

- Give each agent its own model files, and each concurrent run its own
  `--port` range.
- Run checks through `check.py`. After you run `quint verify` by hand, stop
  every process it started.
- `mutants.py` gives each test its own server port, from 9700 (`check.py`
  starts at 8830): give two runs of `mutants.py` at the same time different
  `--port` values.
- `conformance.py` runs DrasiLib's tests with Cargo, which builds in the
  shared `target` directory: run one at a time in a checkout.

## When you finish

Meet README.md's definition of done (Contributing, "Done when"). Then report:

- what changed, and why;
- each check command you ran, with its summary line;
- each finding and divergence;
- anything you could not verify.
