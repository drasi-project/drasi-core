# Plan 8.2: a setting that the object takes late

STEP 8.2-late: an all-or-nothing change is applied only when every object has its settings, a refusal that comes
late puts it back at once, and a setting whose values come late is not lost.

It comes after the step 8.2-name (`plan-8-2-name-waits.md`). The engineer and the reviewer of 8.2-seeds found
these points. The points 1 and 3 are read in the code and compared with the model, and point 2 is only read. Three
more points of that list are done or have their own step: a refusal of an earlier setting (8.2-seeds) and the two
tests that fail under load (`plan-8-2-unsteady-tests.md`).

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules 20, 21, 33, 52 and 55 in `lib/spec/rules/drasilib-as-a-unit.md`, and P12, UF4 and UF5 in
  `lib/spec/rules/computation-graph.md`.
- `applied`, `endChangeDue`, `failsTheChange` and `updateDue` in `lib/spec/unit_change.qnt`.
- The tests `p12_uf4_…` in `lib/tests/management/settled.rs`, and `a_step_outlasts_the_change` there.

The example: `orders` -> `big-orders` -> `email`.

## Tasks

1. **An all-or-nothing change is applied when every object has its settings.** `big-orders` works on one order for
   longer than `constructionTimeoutMs`. An all-or-nothing change gives it a live setting. Today the change can end
   as Applied while the object still has the old setting: `is_applied` in
   `lib/src/graph/engine/controller/open_change.rs` does not ask whether it took it. If `big-orders` then fails,
   its next start runs with the old setting, and nothing needs fixing. In the model a component is applied only
   when no update of it is left and its object is the one of the accepted configuration (`applied`). So the change
   stays open until the object has the setting. When the time limit passes first, the change is put back (rules 33
   and 52). When the component fails first, it has none of the change yet: it gets a new object with the setting
   (`needsNew`), and only a failure of that one puts the change back (rule 55; point 3b). A test for each of the
   three, and each fails before your change or the report says why it passes.
   One more way to the same untruth (the review of 8.2-quick-updates, ran): a live setting whose `settings_changed` is cut by a
   stop counts as applied, although the object never took it.
2. **A setting whose values come late.** `give_settings` in
   `lib/src/graph/engine/controller/reconcile/realize.rs` resolves the values of a setting (a secret, for example)
   within a limit. When they come later, the error is recorded and the component goes on with its old setting. By
   reading, nothing gives it the setting before the next change, and since 8.2-seeds the graph then says Changing
   for as long. Show it with a secret store of the kit that holds its answer. Then the rule: the graph works
   toward the newest accepted definition, so it tries again by itself, as for a failure that can pass (P8), up to
   its retry limit. After that the component runs with its old setting, the list of what needs fixing names it
   with the cause, and the graph is Settled (P12, P13). If a rule or the page of call sites says something else
   for this case, or if no problem of `needs_fixing` fits it, stop and report: do not add a public name.
3. **In an open all-or-nothing change.** (a) `give_settings` waits a few seconds and then goes on, and an object that
   refuses later answers nobody. That refusal is a failure of the change and puts it back at once (rules 20 and 55),
   not only at its time limit. (b) A component that fails after DrasiLib began to apply the change and before it
   has its settings: `failsTheChange` in `unit_change.qnt` does not name it, because it has none of the change yet.
   It gets a new object with the settings (`needsNew`), and only a failure after that puts the change back. The code
   puts the change back at once (`open_change.rs`, near `lost`). Show with a failure that is no lost place (a step
   that fails for good) what the code does. When it differs from the model, follow the model. A lost place ends in
   the put-back in both, because the new object keeps it (UF5).

4. **A preview that says too little.** The object of `big-orders` has refused a setting, and its `stop` failed for good
   after that. The next setting comes with a new object, because an object that refused is not used again (U4). The
   planner (`lib/src/management/runtime/update_planning.rs`, near `needs_new`) asks `update_failed()`, and the failure
   on record is the one of the `stop`. So a preview can say that nothing is lost, although a new object comes. Only
   read. The slot knows it since 8.2-seeds (`InstanceSlot::has_refused_one`): the publication must say it too. The same
   question for each other place in `lib/src/management/` and `lib/src/lib_core/` that asks `update_failed()`.
5. **One sentence.** The documentation of a commit in `lib/src/management/store.rs` (near "A `change` that changes a
   component whose earlier update is incomplete") says when an update is closed. Since 8.2-seeds a change that removes
   the component closes it too.
6. **A word of an earlier change is forgotten** (by reading, the review of 8.2-open; U3). Change 1, best effort, removes
   `orders`, whose `stop` fails and is tried again, and says `begin_again` for `email`. Change 2, all-or-nothing, comes
   meanwhile and gives `email` a setting; it is applied. The planner does not take over the loss of a word without new
   settings (`runtime/update_planning.rs`), and the end of change 2 closes it (`journal.rs`). So `email` keeps its data,
   although an accepted change said that it throws it away. What change 1 said of `email` and is not carried out yet goes
   with change 2, as an earlier setting does since 8.2-open; `replace` the same.
7. **A live setting that gets the graph's first `${env:…}`** (found in 8.6, ran). `big-orders` runs with `liveSetting: 1`. A
   change gives it `liveSetting: ${env:LIMIT}`, and no other component of the graph has a reference of this kind. The change
   is refused: "conflicting update and replacement/removal for …" (`reconcile/preview.rs`, about 984), because the place
   that gives these values comes new into the graph with this change. T1 does not have such a refusal, and the same change
   is accepted when another component has such a reference already. The object takes the setting as every live one. Look at
   the last reference that goes, and at a secret store in place of the environment.
8. **A live setting in a change that takes the sender away** (found in the review of 3b, ran; UF4). One all-or-nothing change
   takes `orders` out and gives `big-orders` a live setting. `big-orders` is stopped and started again for the setting,
   while `orders` is still there. No data is lost, but a live setting needs no stop (UF4), and when that `stop` fails, the
   whole change is put back for a hook that it did not need. The object takes the setting while it runs, as in a best-effort
   change.

9. **A call of `settings_changed` that never returns** (found in 8.6, ran). On an object at rest the call ends at the limit of a
   hook, and the component fails. On one that works it has no limit: `big-orders` processes nothing meanwhile, because no
   step runs beside it, and the graph says Changing until a person stops the component (the stop cuts the call after 10 s).
   The same limit holds in both: after it the call is cut, the object counts as damaged, and the component is Failed with
   the hook as its cause.

You may change: files under `lib/src/graph/engine/controller/` and `lib/src/management/runtime/`,
`lib/src/management/store.rs` (point 5), `lib/src/graph/engine/registry.rs`, `lib/src/lib_core/`, tests under
`lib/tests/management/`, `components/scripted/` if the kit has no way to hold the answer of a secret store, a line of `lib/AGENTS.md` that your change makes untrue, and
`lib/spec/overhaul/deleted-tests.tsv`. Nothing else, and never a model or a rules page.

## Done means

`cargo fmt -- --check`; clippy for `drasi-lib`, `drasi-scripted-components` and `drasi-test-graph` with
`--all-targets -- -D warnings`; all tests of these three crates; each new or changed test 20 times; `stress.py` with
the seeds 231 (500 runs) and 252 (60 runs) as in `plan-8-2-seeds-231-252.md`, 0 failed;
`python3 lib/spec/conformance.py`, 0 known differences, 0 not allowed.

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a
warning of `timed.py`. Stop after 90 minutes of wall time and report where you are. The form of the report is in
`plan-8-2-seeds-231-252.md`.
