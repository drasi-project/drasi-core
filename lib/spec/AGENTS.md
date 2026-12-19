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
  - changing how `check.py` judges a result.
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

## When you finish

Meet README.md's definition of done (Contributing, "Done when"). Then report:

- what changed, and why;
- each check command you ran, with its summary line;
- each finding and divergence;
- anything you could not verify.
