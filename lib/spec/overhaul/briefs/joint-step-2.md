# The second joint step: the contract, the runner and the lines of `lib/` that use them, one writer

You are the only writer in these files until you report: `components/contracts` (the contract and its kit),
`components/contracts-macros`, `components/scripted`, `components/continuous-models/query` (its modules for the
contract), `graph-runner` (src, tests, benches), and in `lib/`: `lib/src` and `lib/tests/management/new_data_path.rs`
(only the lines this step needs). `graph-flow/src/flow.rs` does not change. A reviewer reads a frozen copy
elsewhere, and a measurer runs prebuilt benchmark programs: neither touches your files.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (the integrity rules), the paragraph "The second
joint step" in `lib/spec/overhaul/plan.md` (stage 5), and choices 26, 30 and 31 of `lib/spec/overhaul/choices.md`.
`git status` first; leave alone every change you did not make. Nothing is committed in this checkout and you commit
nothing. New files: `git add -N`.

These are changes of names and places, with two small changes of behaviour (5 and 6). No new feature. If an item
turns out to need a design decision, do not make it: report it.

## The items

1. **Calls that only the graph makes leave the author's types.** The reading calls of the port types move behind
   `contract::graph_side`, in the same way the first joint step moved `Record::new`, `Build::new` and the like:
   `InPort::name`, `InPort::wanted_labels`, `OutPortSpec::name`, `OutPortSpec::schemas`, `OutPortSpec::gives_state`,
   `Ports::in_ports_for`, `Ports::in_ports`, `Ports::has_inputs_of_definition`, `Ports::out_ports`,
   `Ports::notice_ports`, `Ports::needed`, `Ports::accepted`. An author who writes `ports.` must be offered only
   what an author calls. Add one compile-fail test beside the existing ones for the graph's side (the one with
   `E0599`). Users today: `graph-runner/src` (`plan.rs`, `side.rs`, `world.rs`, `world/*.rs`, `work/load.rs`),
   `lib/src` (`graph/component_type.rs`, `graph/engine/controller/data_flow.rs`, `definition/compile/inputs.rs`,
   `graph/engine/specification.rs` if it reads the contract's types), the kit, the query's tests.
2. **`ComponentPlan::join_window` becomes `reorder_window`** (runner src, tests, benches, and `lib/`). The words
   "join window" in the runner's documentation become "the window in which the join puts records back in order"
   or shorter; the written key is `reorderWindowMs` (choice 31). Nothing in `lib/` reads that key yet: that is
   slice 4 of the wiring, not this step.
3. **`ChangeStream::new` goes** (it is `doc(hidden)` now). Its users: `graph-runner/src/work/load.rs` (two) and
   `graph-runner/tests/runner/start.rs` (one). They use `ChangeStream::from(..)` or a call of the graph's side.
4. **The scripted components take the one written form of a schema.** `ScriptedSettings.schemas` becomes a map to
   `Schemas`, the form of the page (`nodes: [{ label, properties: [{ name, dataType }] }]`, with `relations` and
   `rows`). The tests that write the old form follow: `components/scripted/tests/scripted/sender.rs`,
   `graph-runner/tests/runner/start.rs`, `lib/tests/management/new_data_path.rs`.
5. **A refusal of settings reaches the host with every fault and its place.** `settings_error` in
   `lib/src/graph/component_type.rs` reads `error.faults()` of the contract's error and no longer the text between
   backticks. FIRST a test in `new_data_path.rs` that fails today: `big-orders` with two wrong settings is refused
   at `build()` (or at `apply`), and the refusal names both, each with its path in the definition
   (`components.big-orders.settings.<key>`). Use the form in which DrasiLib's validation already reports several
   faults; invent no new error type if one fits.
6. **`StateRead::entries` gives the keys in key order**, in the runner as in the kit. The documentation in
   `graph-runner/src/state.rs` promises it, and a test pins it for each state store that the runner's tests use.
   If a store does not keep that order today, FIRST the failing test, then the fix.
7. Afterwards search for what the moves made dead (`#[allow(dead_code)]` that you added, a re-export nobody uses,
   a hidden item with no user) and remove it. No item stays `doc(hidden)` because of this step.

NOT in this step: a change of ports as a loss of the data (slice 3 of the wiring); reading `reorderWindowMs` or
any other flow setting from the definition (slice 4); the seven speed fixes in `graph-runner/src` (leave them as
they are; a measurer is judging them); any plugin; any model, property or rules page.

## Builds and tests

- cargo needs `. "$HOME/.cargo/env"`. zsh does not split unquoted variables. Always `cd` first:
  `cd <work>/drasi-core`.
- Time every build and test run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label j2-<what> -- <command>`. If a run's wall time is more than
  twice its processor time, or a test program waits before its first test, stop and tell `main` at once with the
  numbers. (A fault of that kind was repaired today; say so if it is back.)
- The crates outside `lib/` build into `CARGO_TARGET_DIR=<work>/.overhaul/targets/runner`.
  `drasi-lib` builds into the repository's own `target/` (unset the variable for it).
- While you edit: `cargo check`. Run only tests your change can reach. Each of these once at the end, and report
  the summary line of each:
  - `cargo nextest run --locked -p drasi-contracts --features component-contract,test-support --test contract` (130 today)
  - `cargo nextest run --locked -p drasi-contracts-macros -p drasi-scripted-components` (55)
  - `cargo nextest run --locked -p drasi-continuous-model-query` (155, 1 skipped)
  - `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow` (391)
  - `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,643, 8 skipped; about 140 s)
  - `cargo test --locked --doc -p drasi-contracts --features component-contract,test-support` (14) and `--doc -p drasi-lib` (52)
  - clippy with `--all-targets -- -D warnings` for: the contract (with its two features), macros and scripted; the
    query, the runner and the flow core; `drasi-lib`. `cargo bench -p drasi-graph-runner --no-run` must still build.
  - `cargo fmt -- --check` for the crates you touched; `make check-code-names 2>&1 | grep -c "^OK"` prints 1;
    `python3 lib/spec/overhaul/page_examples.py --check` (0 different); `python3 lib/spec/overhaul/rule_tests.py`.
- `lib/spec/overhaul/call-sites.md`: change it only where a name of this step stands on it, and keep its examples
  in step with the tests. Do not edit `plan.md`, `choices.md`, `status.md` or any human-targeted document.
  `lib/AGENTS.md` and the root `AGENTS.md`: correct a sentence that this step makes untrue, nothing else.

## Report (your final message, at most 25 lines)

What changed for an author and for the controller (before → after, by name); the two behaviour items with the
test that failed first; anything you found dead and removed; anything you did not do and why; the summary line of
each final run; timer warnings, if any. Say plainly what you could not confirm.

Budget: 90 minutes. If after 60 minutes item 1 is not done in all crates, tell `main` in one line where you are.
