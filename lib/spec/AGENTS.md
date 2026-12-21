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

## Decisions that need the user

Ask the user before you do any of the following. Once the user agrees,
follow README.md's process for it.

- Accept a model, set or change the specified value of a behavior switch, or
  change what a property of an accepted model means.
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
- `conformance.py` runs DrasiLib's tests with Cargo, which builds in the
  shared `target` directory: run one at a time in a checkout.

## When you finish

Meet README.md's definition of done (Contributing, "Done when"). Then report:

- what changed, and why;
- each check command you ran, with its summary line;
- each finding and divergence;
- anything you could not verify.
