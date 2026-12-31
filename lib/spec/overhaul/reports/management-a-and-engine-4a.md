# Management repairs, step A, and the fourth engine repair, part a: what the engineers reported (2026-12-31)

Both are in the tree since merge 90. The briefs: `lib/spec/overhaul/briefs/stage-6-management-a.md` and
`lib/spec/overhaul/briefs/plan-8-2-repairs-engine-4a.md`. The judgements are the engineers', not the owner's.

## Step A: the requests

What a host reads now:

- A retry or a start after a refused update: `RequestRefused { state: Failed, fix: ChangeDefinition }`, no
  hook is called, and the cause stays in `needs_fixing`. A retry still goes through when a later object
  could not be built or an old one could not be disposed. A damaged object is still replaced by a start
  or a retry.
- A new component under the name of a kept removal (a shortcut, a merge, a definition): accepted. The old
  one stays Stopping with `CleanUpFailed` and the fix `Retry`, `change` is Settled and
  `applied_revision` is none. After `retry_component(name)` the new one runs.
- `watch()` gives a status for each change of the orphan clean-up.
- One more repair in `DrasiLib::settled` (`lib/src/lib_core/api.rs`): it never returned when the waiting
  change also had an update of another component (P12). The random runs found it.

Open or not confirmed:

- `settled()` says `ended: Applied` for a change that still waits for a name, while `applied_revision`
  is none. Older behaviour, not changed.
- Only `DrasiLib::apply_operations` reaches `check_new_component` with a kept removal (by reading).
  `apply_snapshot` does not check: run once, it was accepted.
- An all-or-nothing change that adds a component under a kept name is accepted, then put back at once,
  with the failure "component name already belongs to …". It does not wait.
- By reading: with `allowExternalComponentIds`, a definition that gives the ID of the kept component
  itself is still refused ("the graph already has a component").
- An object of the program (`Entry::object`) added under a kept name was not tried.
- Random runs with the seeds 1000 to 1399, stopping a graph at five failures: nine seeds fail, and the
  same nine fail with the code from before the step. Building Comfort 1220; High Risk 1010; Queries 1079
  and 1256; with a window 1010, 1044, 1142, 1145 and 1157. Their causes were not looked for.
- One new warning of unused code: `changed` in the third `tokio::select!` branch of `watch()`.

Tests: new `u4_a_component_that_a_panic_damaged_in_its_update_is_built_anew` and
`p12_a_change_that_waits_for_a_name_holds_an_update_back`, with the four of the brief. Renamed, with its
line in `deleted-tests.tsv`: `u4_a_start_request_after_a_refused_update_is_refused`. The test of finding
23 in `components/test-graph/tests/random_runs/findings.rs` is not ignored any more, and its case is back
in the runs.

## Part 4a: the instance beside a failed component

What a host reads now:

- `stop()` of the instance answers Ok. A Failed `email` stays Failed with the same failure and is still
  to run, also when its `stop` hook was still running. `stop_component("email")` still ends the error. A
  shutdown still ends failures.
- After `stop()`, a component whose new object could not be built is Stopped with its old object and
  `UpdateNotBuilt`. The next start starts that object and builds nothing.
- A stop of an empty instance reaches the graph: what is added later stays Stopped until the next start.
- When `orders` fails to start, the failed creation of `email` is still tried again and the orphan
  clean-up begins. The answer is `PartialStart`, each failed component named once.
- `start()` starts no Failed component and replaces no damaged object; it names them. A start or a retry
  request for that one component does both.
- The graph retries no Failed component while the instance does not run, and is Settled. For a failure
  that can pass, the next `start()` tries once more, within the retry limit and with the old count.
- `stop_component` of a Failed component with `UpdateNotBuilt` builds the new object: Stopped, and the
  problem is gone.

Two points where `start()` differs from the unit model, kept as the code has them:

- It is no error when only components with `autoStart: false` are failed (two older tests require this).
- It tries a failed creation again only if the failure can pass; the model tries each one.

For the replay of the unit model: with the ignored tests switched on, the five `u1_` tests on the stop,
the start and the retry of the instance passed, so their `#[ignore]` and their rows (D1, D2, D5, D6) can
go. Still failing then: `u4_a_retry_after_a_failed_update_is_refused` (step A repaired it since),
`u4_a_change_back_…`, and the two `u5_a_put_back_builds_…`.

Tests whose assertion changed: `p3_a_start_of_the_instance_leaves_a_damaged_component_failed` (the old
name has its line in `deleted-tests.tsv`), `early_query_activation_failure_…`, and
`u6_a_start_of_the_instance_waits_for_the_exchange_of_a_damaged_object` (the new object now comes from a
change of the settings while the instance is stopped).

Seen once on code that the step did not touch: `findings::p5_a_start_while_the_sender_leaves_ends_in_blocked`
failed.
