# Wiring: use the runner's four new calls, and one fault in `replace`

Tree: `<work>/drasi-core` (branch `main-cg`; nothing is committed
and you commit nothing; no `git stash`, `checkout`, `restore`, `reset`). You are its only writer in `lib/` and in
`graph-runner/`. Do not change `graph-flow/` (another engineer repairs it in a copy): if it lacks something,
report the exact item. Do not reformat lines you do not change.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); the controller's list at
the top of `graph-runner/src/lib.rs` (it now has `replan`, `renamed` and `Options::task_scope`);
`graph-runner/src/world/replan.rs` and `graph-runner/tests/runner/{replan,scope}.rs`;
`lib/src/graph/engine/controller/data_flow.rs` (`Running::new`, `follow`), `lib/src/graph/component_stores.rs`
(`plan`), `controller/event_loop.rs` (the handler of `Command::Rename`); the tests
`lib/tests/management/{failures_and_ends,starting_data,running_changes}.rs`;
`lib/spec/rules/computation-graph.md`, the rules B3, T2, T4, K2, G6, P10.

The runner got four things that three engineers found missing. Each item here: first a test through the public
API that fails, then the code. The running example: `orders`, `big-orders`, `email`, `audit`, `history`.

1. **The log of a component has the lines of its work.** The runner starts the task of a component with a
   function of the caller around it (`Options::task_scope`). Give it DrasiLib's scope of the component, so that
   a line that a component logs in `run` or in a step is in that component's log. The runner's engineer wrote
   these lines for `Running::new` and did not compile them:
   ```rust
   let task_scope: TaskScope = Arc::new(|_, work| {
       let scope = crate::observability::WorkerTelemetry::capture();
       Box::pin(async move { scope.scope(work).await })
   });
   let options = Options { task_scope: Some(task_scope), ..Options::default() };
   let (runner, events) = Runner::new(runtime.clone(), options)?;
   ```
   Check that the scope that is captured is the scope of THAT component in every call of `runs` (also a start
   by the graph's own retry, and a start in a group of many), then take the `#[ignore]` off
   `the_log_of_a_component_has_the_lines_of_its_work`. Add: a line of a step of `big-orders` is in the log of
   `big-orders` and not in the log of `orders`.
2. **A bootstrap provider that comes late, with a reader behind.** `big-orders` names `history`, which is not
   in the graph; `email` reads `big-orders`; a later merge adds `history`. Today `big-orders` is CreationFailed.
   The runner now has `Start::FromMissingProvider` (the flow has the component as one that starts from a
   provider from the beginning, and `runs` answers that it waits for the provider) and `Runner::replan(plan)`
   (another plan for a component that has never run, with its connections kept). In `component_stores::plan`
   a provider that is not there gives `Start::FromMissingProvider`; in `follow`, a member with the same ports,
   another start, and that has never run gets `replan`, with the index store that it has (a new index store
   under a built object is refused); such a member must not be sent to the members that go. Run this before
   the removals (a provider that leaves) and again after the adds (one that comes). Tests: the case above
   (`big-orders` waits with the finding that names `history`; after the merge it loads from `history`, `email`
   gets its rows once); a provider that leaves and comes back; a provider that never comes and a
   `bootstrap: none` that is written later.
3. **A rename.** After a rename the runner's messages keep the old name. Call `Runner::renamed` where the
   rename is handled, and in `follow` for members that stay. Test: after a rename a failure of the component,
   and the entry of what needs fixing, name the new name.
4. **A fault that the last merge found and did not repair.** A `replace` directive for a component that waits
   and has never run gives no new object, not even after it starts (one object before and after). It also
   happens with a sender that is absent and no provider. Test first; find by the rules whether a `replace` of a
   component that has no object yet is a new object at its first build (then the count of builds is the
   evidence) or is nothing to do; the unit rules (`lib/spec/rules/drasilib-as-a-unit.md`) and P10 decide. If
   they do not, report the case and do not invent a behaviour.

5. **The end of a load, as something to wait for.** `ResultsView::rows()` (`lib/src/application/results.rs`)
   looks again every 5 ms until the view has its starting data, because the runner says nothing when a
   component has loaded. Polling is a hack. Give the runner what is missing (an event, or a state that can be
   awaited: read how the runner reports `runs`, a failure and an end, and choose the form that fits them; the
   flow core has the step `loaded` and the phase Ready), with a test in `graph-runner/tests`, and let `rows()`
   wait for it. A view whose component is stopped, failed or removed while `rows()` waits answers with that,
   and does not wait for ever: test each.

NOT in this step: a stop of the switch during a drain (`set_flow(Off)` answers `InvalidState`); it waits for
the owner, because two models disagree.

## Rules of the work

- You change no model, property or rule. A test waits for `DrasiLib::settled(revision)` and pushes one record
  that must arrive; no test may pass by trying again.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label lrc-<what> -- <command>`. Keep script files in a folder of your own
  name in the scratch folder. `cargo check -p drasi-lib --tests` takes one to three minutes after a change of
  the library. If a run's wall time is more than twice its processor time and no test in it waits on its own
  limit, tell `main` at once with the line.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner -p drasi-graph-flow --no-fail-fast`
  (read the numbers before you start from one run of the same command; one of the skipped tests is the log
  test), `cargo clippy --locked -p drasi-lib -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo test --locked --doc -p drasi-lib`, `cargo fmt -p drasi-lib -p drasi-graph-runner -- --check`,
  `make check-code-names 2>&1 | grep -c "^OK"` (prints 1), `python3 lib/spec/overhaul/rule_tests.py`, and the
  conformance record as `lib/spec/AGENTS.md` describes it.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 20 lines)

For each item: what a host sees now, the test that failed first, the lines you changed. Item 4: the rule and
your ruling. The summary line of each final run. Say plainly what you could not confirm.

Budget: 120 minutes.
