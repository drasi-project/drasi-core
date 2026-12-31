# Survey: what of `drasi-lib` goes with the old data path, in what order, and what happens to its tests

You READ ONLY, in the frozen copy `<work>/.overhaul/trees/base-m4/drasi-core`
(the main tree as it is now; no `.git`). You build nothing and change nothing there. You write ONE file:
`<work>/.overhaul/surveys/old-path-removal.md`. Scripts and
notes of yours go in a folder of your own name in the scratch folder
`<scratch>`.

## Where the work stands

`drasi-lib` (`lib/`, 188,000 lines of source, 53,000 of tests) is being moved onto a new design. The new data
path is in place and is the only one that a program reaches through the public API: a pure flow core
(`graph-flow/`), a runner of components (`graph-runner/`), one contract for every component
(`components/contracts/src/contract`), the real query component on it (`components/continuous-models/query`),
scripted test components (`components/scripted/`), and in `lib/` the wiring of the controller to the runner
(`lib/src/graph/engine/controller/data_flow.rs`, `lib/src/graph/component_type.rs`,
`lib/src/graph/component_stores.rs`) and the library's own components (`lib/src/application/`). The OLD data
path is still in the crate beside it: the old component traits, objects and contexts, the pipes, the edges,
the bootstrap edges and relays, the delivery, recovery and progress code, the registry of factories with
claims, fingerprints and assessment, and their tests. The owner's order: no duplicate code, no dead code, one
way to do each thing. The plugins (sources, reactions, stores outside `lib/`) are NOT moved yet and are out of
the build: do not judge code by whether an unmoved plugin uses it; say so where one does.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md`; `lib/spec/overhaul/plan.md` (sections
1.5, stage 5 with the ten slices, 5.4, 5.5, stages 6 to 8, and section 7 "What the code has today");
`lib/spec/overhaul/choices.md` (choices 7 to 11, 14, 27, 32 to 35);
`<work>/.overhaul/surveys/controller-wiring.md` and
`data-path-seam.md` beside it (earlier studies; check them against the code as it is now, they are older);
`lib/spec/rules/computation-graph.md` and `lib/spec/overhaul/call-sites.md` (the agreed API and written form).

## What the file must give

1. **Every module of `lib/src`** (each file or folder down to where the answer is one word), with its lines, in
   one of three groups: *stays* (the new path or what both need), *goes* (only the old path reaches it), *is
   cut* (stays, with named items that only the old path uses: list the items). Evidence for "goes": who calls
   it, traced from the public API and from the new path, not guessed from names. Use the compiler's view where
   you can read it (`pub(crate)` uses, `mod` trees), and `grep` for the rest.
2. **Every test** (each test program under `lib/tests`, each `tests` module in `lib/src`, by file), in one of:
   *stays* (it tests the new path or what stays); *goes with its module* (it tests the machinery of a module
   that goes: name the module); *tests a rule through old-form components* (name the rule of the rules page or
   the unit rules, and say whether a test on the new path already checks the same thing: name it; if none
   does, it must be written again on the new path before the old one is deleted). Count the tests of each
   group. `lib/spec/overhaul/deleted-tests.tsv` shows the form of the record that a deletion needs.
3. **The public API**: every public item of `drasi-lib` (types, methods, re-exports, features) that exists only
   for the old path or that is a second way to do what the agreed page gives one way for.
4. **The order.** Steps that each leave the crate compiling and its tests passing, each small enough for one
   engineer in about two hours, with the files, the lines that go, the tests that go or are written again, and
   what each step needs from the step before. Say which steps can run at the same time in copies of the tree
   because their files do not meet.
5. **What you could not decide**: code where you cannot tell whether the new design still needs it (give the
   file, what it does, and the question in one line each).

Keep the file dense: tables, not prose. No history. At most 600 lines.

## Report (final message, at most 20 lines)

The totals: lines that stay, go and are cut; tests in each group; the number of steps and the first three.
The five largest surprises. What you could not decide. Say plainly what you did not read.

Budget: 120 minutes.
