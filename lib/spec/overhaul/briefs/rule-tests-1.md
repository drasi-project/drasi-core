# Tests for the rules of the plumbing and of the definition that have none

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tm/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Your name for messages and labels is `rt1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Three other engineers work in other copies at the same time: one repairs faults in
`lib/src/graph/engine/controller/`, one adds transforms of ports in `graph-runner/` and the compiler, one removes
second ways from `DrasiLib` and its builder. So: YOU CHANGE NO PRODUCTION CODE of `drasi-lib`, the runner, the
flow or the contracts. You add test files, and one `mod` line for each in `lib/tests/management/main.rs`. A small
addition to the test kit (`components/scripted/`, `lib/tests/support/`) is allowed when a test needs it: name
each in the report.

## Why

`python3 lib/spec/overhaul/rule_tests.py` says: "111 rules: 92 with a test, 19 without". The owner reviews
DrasiLib before any plugin is moved, and the models and their rules are the judge. A rule without a test is a
rule that nobody has seen the code follow. You write the tests for fourteen of them, through DrasiLib's
public API only, as a host uses it. Where the code does not do what the rule says, that is a finding: the
most useful thing you can bring back.

## The rules (read each on the page first: `lib/spec/rules/computation-graph.md`, sections 1 and 2)

P7, P9, K1, K5, T1, T4 (it has a test or not: check, and add if it has none), D1, D2, D3, V2, W1, W2, W3, W4.
Not yours: P11, U5, U6, U7 (the all-or-nothing change is not in the code yet), L5 (the logged graph), C4
(another engineer).

The models behind them: `lib/spec/component_state.qnt` (P), `lib/spec/graph_topology.qnt` (K, T, D, V),
`lib/spec/dependency_wait.qnt` (W). Read the header of each, with its list of where DrasiLib differs today:
a difference that the header names is a finding you can expect. `python3 lib/spec/rules.py --header <model>`
prints which property checks which rule.

Read also: the root `AGENTS.md`, `lib/AGENTS.md` (the paragraphs on design models and on the black-box
tests), and in `lib/spec/overhaul/call-sites.md` the sections on `apply`, `preview`, `status`, `component`,
`components`, `graph` and the list of what needs fixing. Look at `lib/tests/management/drasilib_unit.rs`,
`drasilib_api.rs`, `new_data_path.rs` and `lib/tests/support/scripted_instance.rs` for how a test builds an
instance with `drasi-scripted-components` and reads it.

## What each test is

- Its name begins with the rule in small letters (`p7_…`, `w3_…`; a test of two rules begins with both), so
  that `rule_tests.py` counts it. The rest of the name says the behaviour in plain words.
- It uses only the agreed public API of `DrasiLib` (the page of call sites): a definition that is applied or
  previewed, the shortcuts, `start`/`stop` of the instance and of one component, `retry`, `settled`, and the
  reads `status`, `component`, `components`, `graph` and what needs fixing. Nothing below `DrasiLib`. NOT
  these, which are being removed: `create_components`, `create_managed_components`, `add_component`,
  `add_components`, `register_component_factory`, `provider_registry`, `remove_component_by_id`,
  `normalize_definition`, `configuration_is_persistent`, `pipeline`, `inspect_inventory`, `inspect_graph`,
  `graph_info`, `graph_control`, `reconcile_desired_state`, `telemetry`, `component_logging`, and on the builder
  `with_components`, `with_component_batch_factory`, `with_default_state_store`, the `with_*_timeout_ms`
  methods, `with_priority_queue_capacity`, `with_feedback_shutdown`.
- It uses the running example where it can: `orders` (a source), `big-orders` and `rush-orders` (continuous
  models that read `orders`), `audit` and `email` (reactions), `disk` (a state store).
- It waits on what the API says (`settled`, a watch of the status, a hook that the kit holds), never on a
  sleep, and it passes or fails the same way every time.
- No scenario that no host can reach.

At least these cases (add what the rule's text needs and I missed):

- **P7**: a connection whose two ports do not fit is accepted; the reader is Blocked and the list of what
  needs fixing names the connection; the producer runs and its other reader gets data; when the reader or
  the producer is changed so that they fit, the reader starts (this is also T4).
- **P9**: a stop for a Blocked component calls no hook and is remembered: when the missing part comes, the
  component is built or freed and stays stopped; a start then runs it. The same for a component that is not
  built yet (Pending). After a failed creation a start and a stop are refused (`RequestRefused`) and a retry
  is the valid request. One request that the table of `component_state.qnt` does not list for a state is
  refused there (take two or three pairs of state and request from the table).
- **K1**: `graph()` names every part: each component with its role and kind, its ports with direction and
  kind, its slots with the resource each binds, each connection, each resource with its role.
- **K5**: a slot is matched against the resource bound to it (a store that lacks what the slot requires:
  the component waits, with a finding at the slot); a component is matched against its scope.
- **T1**: one test for each cause in the rule's list, and each asserts that the refused change changed
  nothing (the revision and the components are as before). One more: a change is not refused for what
  another component requires (remove `orders` while `big-orders` reads it: accepted).
- **T4**: a requirement is matched again when a part that decides it changes: the store is replaced by one
  that has what the slot requires, and the component is built without another request for it.
- **D1**: in a graph with three different faults, every component that is Pending or Blocked has a finding,
  and every component without one runs.
- **D2**: a finding names the component that waits, what is wrong, the other part, what that part must
  provide and does not, and whether the component cannot be built or cannot start. Assert each field.
- **D3**: a change of a component that the finding does not name leaves the finding exactly as it was; a
  change of a part that it names takes it away.
- **V2**: the findings that `preview` gives for a definition are the findings that the instance lists as
  what needs fixing after the same definition is applied.
- **W1, W4**: for one graph with a fault of each kind, the state of each component (Pending, Blocked,
  Running) and the list of what needs fixing say the same thing about the same parts.
- **W2**: a component with a finding that holds its build is Pending; a start request for it does not start
  it; no hook of it is called.
- **W3**: a component with a finding that holds its start is Blocked, and every Blocked component has such
  a finding; a producer that is in the graph and stopped is no finding, and its reader is Running, not
  Blocked; the same for a producer that cannot be built.

Files: `lib/tests/management/rules_plumbing.rs` (P), `rules_definition.rs` (K, T), `rules_findings.rs` (D, V, W).

## When the code does not do what the rule says

Do not change production code and do not bend the test. Keep the test as the rule says it, mark it
`#[ignore = "finding <n>: <one line that says what the code does instead>"]`, and go on. First make sure that
it is the code and not your reading: read the rule again, the model's property, and `lib/spec/overhaul/choices.md`
for a recorded answer (search it for the rule's id). If the API has no way to see what the rule says (for
example a field that D2 requires and a finding does not have), that is a finding too: write the test up to
that point and say what is missing. Send `main` one line for each finding when you find it.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label rt1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/rt1/`. Run only your own test
  modules while you work (`cargo nextest run --locked -p drasi-lib --test management rules_`). If a run's
  wall time is more than three times its processor time and no test in it waits on its own limit, tell
  `main` at once.
- Never start TLC, `check.py` or `mutants.py`. No model, property or rule changes, and no file under
  `lib/spec/`. `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no
  "sink", "consumer", "computation" in identifiers.
- Once at the end: each new module 20 times (`--stress-count 20`) and its summary line;
  `cargo nextest run --locked -p drasi-lib --test management --no-fail-fast`;
  `cargo clippy --locked -p drasi-lib --tests -- -D warnings`; `cargo fmt -p drasi-lib -- --check`;
  `python3 lib/spec/overhaul/rule_tests.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md`, an `AGENTS.md` or a document for people.

## Report (final message, at most 25 lines)

For each rule: the number of tests, and passed or finding. Each finding in one line: the rule, what the
rule says, what the code does, the test. What the API cannot show. Additions to the kit. Two lists for the
merge: added, changed. The summary line of each final run, with the new line of `rule_tests.py`. Say plainly
what you could not confirm.

Budget: 150 minutes. Send `main` one line after each of the three files.
