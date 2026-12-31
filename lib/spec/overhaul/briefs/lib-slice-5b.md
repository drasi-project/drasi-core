# Wiring, slice 5b: a record that may be lost, and four small repairs

YOUR TREE IS THE COPY `<work>/.overhaul/trees/s5/drasi-core`.
Work, build and test ONLY there. The tree `<work>/drasi-core`
belongs to an engineer who is changing the controller right now (failures and ends: `launch.rs`, `completion.rs`,
`drain.rs`, `stop.rs`, `start.rs`, `shutdown.rs`, `handle_requests.rs`, `data_flow.rs` except `follow`). The
primary merges your tree into that one later, so every line you change in those files is a possible conflict:
change them only where this brief needs it, as few lines as you can, never reformat, and list each one in your
report.

The engineer before you in this tree made the real query run inside DrasiLib (slice 5: ports from the inputs of
the definition, stores, identity, secrets; new tests `lib/tests/management/real_query.rs` and `stores.rs`; 1,665
tests of `drasi-lib` pass). Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules),
the brief of that step `.overhaul/briefs/lib-slice-5.md` (beside the repositories), and the two test files.
Nothing is committed and you commit nothing.

## Part A, first: is a record lost?

What was seen: after a merge or an `apply` made a waiting query build (`big-orders` waited for its store, the
store came, it was built and started), an order that the test pushed at once sometimes never reached `email`.
Once this happened when all three components were already reported Running. The tests were then written to push
until one order arrives, so they do not guard it. The cause was not found.

What the model says (read it yourself: `lib/spec/mcg.qnt`, `canBegin`, `begun`, and the property
`aReaderThatIsNotReadyHasNoPosition`; `graph-flow/src/flow.rs`, `begin`; `lib/spec/graph_flow.qnt`; rules B1, G1,
P12 of `lib/spec/rules/computation-graph.md`):
- These tests use `bootstrap: none`, because starting data is still refused. A reader that starts empty has NO
  position until the flow begins it; it is then placed at the END of each sender's buffer (B1: it processes what
  its inputs send from then on). Nothing is kept for it before.
- The flow follows the state in a step of the graph's own. Until the flow has followed, the graph has a step to
  take, so its status is Changing and not Settled (P12).
So by the model: a host that waits until the graph is Settled and then pushes ONE order must see it delivered. A
host that only waits for the state Running of each component may push before the flow has begun the reader, and
with `bootstrap: none` that order is not for this reader. That is the rule, not a fault, if and only if the
status says Changing during that time.

Do this:
1. Find what the tests wait for before they push, and whether the status of the graph (what `settled` or its
   like gives a host) stays Changing until the runner has answered `runs` for every component that was published
   as Running (also for one that was resumed, and one that was built late). Read the code; do not guess.
2. Write the test that decides it, FIRST: wait for Settled, push exactly ONE order, expect it at `email` within a
   time limit; 300 rounds each for (a) a plain start of the three, (b) a query that waits for its store and is
   built when the store comes, (c) a query added by a merge while `orders` runs. No retry, no push in a loop.
3. If a round fails because the graph said Settled too early: that is the fault. Repair it where the status is
   made, with the smallest change, so that Settled is true only when the flow has followed the states (the model
   has it so). Say exactly which lines of the controller you changed.
4. If a round fails although the flow had followed (the reader had begun before the push): that is a lost record,
   a real fault. Find where it is lost (the controller's order of `add`, `connect`, `built`, `runs`; the runner).
   Repair it if it is in `lib/`. If it is in `graph-runner/`, do NOT change the runner: give the exact path, and
   a test in `lib/tests` that shows it.
5. If no round fails in 300: say so, say what the earlier tests waited for, and what a host must wait for.
6. In every case: the tests of `real_query.rs` and `stores.rs` that push until a record arrives are rewritten to
   wait for Settled and push once. A test may not pass by trying again.

## Part B, small repairs (after A)

1. **What a change will leave waiting is told before it is applied.** The answers of `validate` (the preview) and
   of `apply` list a need that is not met (`NeedNotMet`: a store without an archive, a store on disk that is
   asked for and not named, an identity that is not named) as what will wait, with the key and the way out, in
   the same words as the list of what needs fixing. Test first.
2. **No setting is ignored without a word.** `enableArchive` on a store in memory: it is honoured (false gives no
   archive, and a query that needs one waits, with its line), and the default of a memory store stays "with an
   archive". `defaults.stateStore` applies only to components that keep something: a component that uses no store
   is not refused because of the default (test it); `stateStore` written on such a component stays refused, with
   its place.
3. **A secret that its store does not have** stays as it is (decided by the primary): the build fails, the
   component is CreationFailed, the list of what needs fixing names the secret and the store, and the request
   that fixes it is to create again. The graph cannot see a secret arrive, so a wait would never end by itself.
   Check only that the message names the secret's NAME and the store and never a value, and that a retry by the
   graph (P8) happens up to the number of retries.
4. **The record of deleted tests.** Two tests of `new_data_path.rs` were deleted because what they pinned is no
   longer refused. Enter each in `lib/spec/overhaul/deleted-tests.tsv` in the form of its other lines.
5. **The mark for the state that stays in memory** names its step: "slice 5c: the state of a component on disk, in
   one transaction with its indexes".
6. Run what the step before you did not run: the tests of the crates it touched outside `lib/` that need no
   outside service (the core crate and the RocksDB state store; Garnet needs a server, so compile and clippy
   only), and the conformance record of the modules `real_query`, `stores` and `new_data_path` as
   `lib/spec/AGENTS.md` describes it. Report each summary line.

## Rules of the work

- Model first. You change no model, property or rule, no expectation of a check, no line of
  `lifecycle_differences.tsv`. If the code and a model disagree, say which is wrong and show the case.
- Test first for every behaviour; through the public API of DrasiLib; no scenario that no host can reach.
- Builds: `. "$HOME/.cargo/env"`; `cd` to YOUR tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label s5b-<what> -- <command>`. While you edit: `cargo check -p drasi-lib --tests`
  (its first run after a change of the library takes one to three minutes: it is one thread over a large crate,
  not a fault). If a run's wall time is more than twice its processor time and no test in it waits on its own
  limit, tell `main` at once with the line.
- At the end, once: `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,665 passed, 8 skipped before you),
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
  `python3 lib/spec/overhaul/rule_tests.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document.

## Report (final message, at most 25 lines)

Part A: what the tests waited for, what the status said, whether a record was lost, the cause, the repair, and the
rounds that pass now; what a host must wait for before it pushes, in one sentence. Part B: each item in one line.
Every line you changed in the controller's files. The summary line of each final run. What you could not confirm.

Budget: 100 minutes. If Part A is not decided after 50 minutes, send `main` one line with what you know.
