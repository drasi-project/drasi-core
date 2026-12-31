# The life of a component: the faults that the moved tests found

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tj/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
You are the one engineer who writes under `lib/src/graph/engine/controller/` now. Do not reformat lines that
you do not change. The primary merges your files afterwards, so your report lists them.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/rules/computation-graph.md` rules P1 to P14, T1 to T4, W1 to W4, G5, G6;
`lib/spec/rules/drasilib-as-a-unit.md` rules 10, 17, 26; `lib/spec/component_state.qnt` (the table of states,
the hooks and the requests that are valid in each state: it is the rule, and
`lib/src/graph/component/lifecycle/model.rs` holds the same tables); `lib/spec/overhaul/choices.md` choices 13,
27, 37 and 38.

Each item names a test that is in the tree and is marked `#[ignore = "finding ..."]`. For each: take the ignore
off, see it fail, find the cause, repair the code toward the rule, and leave the test with every assertion it
has. If a test asserts something that the rules do not say, do not change it: tell `main`. If the repair of an
item needs a change of a model, a property or a rule, stop that item and tell `main`. The running example:
`orders`, `big-orders`, `email`, with the store `disk`.

## A. A hook that fails at the end of a component's life (P8, P13, P14)

In your tree a store now waits for the jobs of a cut step before it closes, and a clean-up whose store did not
close is done at the second call (`p6_p8_a_clean_up_whose_store_did_not_close_is_done_at_the_second_call`):
read that repair first, the items below are what it did not reach.

1. After `dispose` of a removed component failed, the hook is not called again: not by the graph's own
   retries (P8), not at a shutdown. So `shutdown` fails and leaves the object
   (`reconciliation::controller::a_failed_dispose_stays_in_disposing_and_is_tried_again`).
2. After a failed `dispose`, a start request never returns, and a retry request is refused as not needed
   (`lifecycle::component_object_lifecycle::failed_disposal_retains_owner_and_blocks_activation_until_removal_retries`).
   The table of requests says what is valid in Disposing; a request that is not valid is refused at once, and
   the request that P13 names for the failure is valid.
3. After the clean-up of a resource failed, the list of what needs fixing is empty while its user stays in
   Disposing (`reconciliation::resource_dependencies::a_failed_cleanup_is_in_the_list_of_what_needs_fixing`).
4. A `stop` that fails: `lifecycle::component_object_lifecycle::failed_stop_cannot_reactivate_or_release_its_owner_before_retry`.

## B. Requests in states where they are not valid (P9)

5. A start request after a failed creation is accepted
   (`reconciliation::reconciliation::start_and_stop_requests_are_refused_after_a_failed_creation`).
6. A start request for a component in Stopping calls `stop` again and starts it.
7. A stop request during a build gives CreationFailed, and the next change builds and starts the component
   (`reconciliation::addition_control::pending_construction_does_not_block_additions_and_can_be_stopped`): a
   stop for a component that is not built yet calls no hook and records that the component is not to run.
8. A stop request for a Stopped component answers `Internal`. Write the test: the answer is the refusal of a
   request that is not valid (`RequestRefused`), or what the table says.

## C. Panics (T3, P14)

9. A component whose `initialize` panicked cannot be removed (`lifecycle::task_execution`, the test of a
   removal after a panic).
10. A panic in the destructor of an object escapes `shutdown` into the program, and a removal of such a
    component does not report its failure (`lifecycle::task_execution::synchronous_callback_and_destructor_faults`).

10a. A failure of a destructor in a removal is told nowhere but in a log line: not by `settled`, not in the
    status of the management, not in the picture of the graph
    (`lifecycle::task_execution::a_destructor_failure_in_a_removal_is_told`, finding 15; the engineer names
    `management/runtime/driver.rs`, about line 925, which uses the failures of a report only when it is not
    committed). P13: the graph can say what failed.
10b. After a construction ran out of time, the component is CreationFailed before its `dispose` has returned,
    and `settled` returned too early in 5 of 100 runs (finding 16; the test of the initialization timeout in
    the same file now waits for the `dispose` call). The table of `component_state.qnt` says in which state the
    clean-up of a failed creation runs: the published state follows it, and `settled` waits for it.

## D. What needs fixing while the graph changes (P13, W3)

11. While one producer of a reader is being built, the reader names only that producer as what it waits for,
    and the list of what needs fixing is empty although its other producer is absent
    (`graph::runtime::tests`, `pending_initialization_does_not_block_addition_or_removal`). W3: a producer that
    is in the graph and is not built yet is no finding and blocks nothing; the absent producer is the finding.

## E. A change that the program did not finish (unit rule 17, G6)

12. The worst one. A change of a setting that the running object takes is accepted, and the program ends
    before the store has the confirmation. The next program builds the object with the OLD value and marks
    the update complete, while the configuration has the new value
    (`management::managed_identity::updates`, `restart_recovery_retains_original_update_identity_and_compatible_state`;
    the engineer who found it names `controller/launch.rs`, "An object of the contract was built with them").
    A new object is built from the accepted configuration.

## F. Names, the picture and the export (unit rules 10 and 26)

13. A producer that is renamed with its `id` gives each reader that names it another port and a new object
    (`management::host_components::an_authors_removal_leaves_and_a_rename_keeps_the_input_a_host_component_reads`).
    Rule 10: it is only a rename. The reader keeps its object, its place and its data.
14. The export is refused after a restart without the plugin of a component
    (`management::reconstruction_definitions::an_unavailable_implementation_is_in_the_export`). Choice 38: rule 26
    holds, the entry is exported from the stored form (kind, version, settings with their references as
    written). The test `a_component_export_tells_no_entry_from_a_refusal` asserts the old refusal: change it to
    the rule and name the change in your report. No secret value may reach the export: find how the stored form
    marks a secret, and if a value can be secret only by the type's schema, tell `main` before you go on.
15. `graph()` gives no query text for a Continuous Query of the contract (`runtime/snapshot.rs` adds it for
    the older query nodes only; two tests in `lib_core`, ignored as finding 2 of the runtime step), and a
    `drasi.continuous-model/query` of the contract is not marked as a Continuous Query, so `is_continuous_query`
    is false (`graph::graph_entities::continuous_query_declaration_is_independent_of_construction_and_survives_import`).

## G. The answer of a start for a reader in error

16. A start of a reader that lost its place while it was stopped now ends with the failure, as G9 says, and the
    answer is `DrasiError::Internal` with the cause (the engineer before you had no form for it). Give it the
    form that the change API has for a request that ended in a failure of the component which the caller can
    act on: read `lib/src/error.rs` and `DrasiError::answer`, and use an existing variant if one says it
    (`RequestRefused` does not: the request was valid). If none does, tell `main` the two forms you would
    choose between, and leave the code as it is.

(The test `the_log_of_a_component_has_the_lines_of_no_other` and the shutdown fault of story 8 are repaired:
they are in your tree.)

## H. One finding that is none (choice 38, last point)

17. `lifecycle::component_object_lifecycle::initialized_once_across_restart_and_temporary_pause` is ignored as
    finding 9 ("no `pause` before and no `resume` after a change of settings"). It is no fault: a change of a
    `live` setting calls `settings_changed` on the object that runs, with no `pause` and no `resume`, and the
    component stays Running (`component_state.qnt`: an update in place leaves the state as it is). Make the
    test say that: one `initialize` across a restart and a change of a live setting, the hooks in their order,
    no `pause` and no `resume`, and take the ignore off. Tests only.

NOT in this step: the older form of components, the definition compiler, the flow core and the runner beyond
what an item needs.

## Rules of the work

- You change no model, property or rule, and no file under `lib/spec/` except `overhaul/deleted-tests.tsv` if a
  test goes (it should not). No test passes by trying again or by a fixed sleep.
- The record of state changes: every change of a published state that the tests make must be in the model's
  table. Run `python3 lib/spec/conformance.py` at the end; a change that the model does not allow is a fault of
  your change, never a new line in `lifecycle_differences.tsv`.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label lf3-<what> -- <command>`. Keep script files in
  `<work>/.overhaul/scratch/lf3/`. Run only the tests that your
  change can reach while you work. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner --no-fail-fast` (read the
  numbers before you start from one run of the same command), `cargo clippy --locked -p drasi-lib
  -p drasi-graph-runner --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-graph-runner -- --check`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `python3 lib/spec/conformance.py`. Each test whose ignore you took off: run it 50 times
  (`--stress-count 50`) and give the count.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

For each item: done or not, what a host sees now, the cause in one line, the files. An item you could not
finish: what you found, and the test stays ignored. Three lists for the merge: changed, added, deleted. The
summary line of each final run. Say plainly what you could not confirm.

Budget: 240 minutes. Order: E (12), A, C (with 10a and 10b), B, D, F, G, H. After each group send `main` one line.
