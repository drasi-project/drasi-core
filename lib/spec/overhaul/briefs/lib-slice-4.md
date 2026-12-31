# Wiring, slice 4: the three ways to start, and the settings of the flow

YOUR TREE IS A COPY: `<work>/.overhaul/trees/s4/drasi-core`. Work, build and test ONLY there. The tree
`<work>/drasi-core` belongs to an engineer who is changing the
controller and the reconcile code right now (changes of a running graph). The primary merges your tree into that
one later, so: stay inside "Your files"; in the controller touch only what this brief names, as few lines as you
can; never reformat code you do not change; list every file you touched outside "Your files".

Read first, in your tree: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/rules/computation-graph.md` sections 5 to 7 and 10 (S3, S4, S7 to S9; B1 to B7; F1 to F3; G3, G9);
`lib/spec/mcg.qnt` (the three ways to start); `lib/spec/overhaul/plan.md` stage 5 (slice 4), `choices.md` choices
27, 30, 31 and 33, and `call-sites.md` sections 3.2 (the host's methods), 4.1, 4.3 (the three ways to start), 4.4
(ports and the join) and 4.6; `graph-runner/src/plan.rs` and the controller's list at the top of
`graph-runner/src/lib.rs`; beside the repositories: `.overhaul/surveys/controller-wiring.md` section 6.2.
Nothing is committed and you commit nothing. New files: `git add -N`.

## The goal

Today DrasiLib refuses starting data at `build()` ("Write `bootstrap: none`"), so every component starts empty,
and no setting of the flow is read from the definition. After this step the default is the rule (B2): a
component that is not a source starts from the present state of its inputs.

**Milestone test** (through the public API; write it FIRST and see it fail): a scripted source `orders` that has
three orders and gives its present state, the REAL query `big-orders`
(`MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total`) and a scripted reaction `email`, with
no `bootstrap` key anywhere. `email` gets the rows of the two big orders that were there before the query
started, then the row of a new order. Then `audit` is added by a merge while the graph runs: it gets the present
rows of `big-orders`, then the changes, each once.

## The parts, in this order

1. **`bootstrap`** on a component, as the page has it (4.3): absent means from its inputs (B2); `none` (B1); the
   name of a bootstrap provider in the graph (B3; the provider is a component, K2). It becomes `Start` in the
   plan of the component. The refusal of starting data goes, with its tests. A source has no `bootstrap`. A
   provider that is not in the graph: the component waits, with a finding (T2). Tests: each way with scripted
   components and with the real query; a sender whose port gives no present state adds nothing (B2); the stream
   ends with the position (B4) and no order is seen twice or lost between the starting data and the changes that
   follow; `history` gives `big-orders` its first data, and that data is not transformed.
2. **The settings of the flow from the definition** (4.4 of the page; choice 31): the size of the buffer of an OUT
   port (`buffer`, with `defaults.buffer`), `reorderWindowMs` (with `defaults.reorderWindowMs`), and whether the
   switch is on at first. A wrong value is refused with its place. Tests: a buffer of 2 and a reader that does
   not read (the scripted slow reader): the reader is Failed for its lost place (G9), the list of what needs
   fixing names it, the input and the key of the sender's buffer, `orders` and its other reader go on, and a
   start by a person ends the error and the reader starts completely (B6).
3. **The switch** (F1 to F3, G3): the host's call of the page (3.2) sets the switch of a component in any state;
   off means that it takes nothing new and finishes nothing more than the rule says; it stays as the user set
   it over a stop, a failure and a new start. Tests through the public API.
4. **What the status says** (S4, S7, P13): for each reader of a port, where it is and what it does (it
   processes, it loads, it waits for another sender, it is stopped or has failed), and the readers that the
   graph calls slow; the status of ONE component says what needs fixing for it.
5. **What a preview warns of**: a component that starts from a provider and keeps no state; a reader that asks
   for labels that the schema of the sender's port does not have.
6. **Two keys that do nothing now**: `propagate_failure` and `fence_producer_on_failure` are still accepted in a
   definition, and since a failure changes no other component (P4) they have no effect. A definition that has
   one is refused, with its place and that reason, and the fields go.

7. **Two small things left by the step before**: `enableArchive: false` on a store in memory is ignored today
   without a word. It is honoured, or the definition is refused with its place; a first try that let DrasiLib
   resolve the stores in memory itself broke the test `own_resolver_takes_precedence_over_with_plugins`, so keep
   the host's own resolver first. And `validate` does not yet tell that a store of a plugin has no archive when
   that store is not open: say in the report what would be needed, and build it only if it is small.

A host waits for `DrasiLib::settled(revision)` before a push that must arrive: Running, or the return of `start()`,
is not enough (`lib/tests/management/settled.rs` shows the form, and why). The whole `drasi-lib` suite has 1,691
tests that pass and 9 skipped before you start.

If the budget ends early, stop after a part with everything green, and report the rest as open.

## Your files

`lib/src/graph/component_type.rs`, `lib/src/graph/component_stores.rs`, `lib/src/definition.rs` and
`lib/src/definition/`, `lib/src/status.rs`, `lib/src/lib_core.rs` and `lib/src/lib_core/`, the inspection code
that makes the status; in `lib/src/graph/engine/controller/data_flow.rs` only the call that hands the runner a
command for the switch and what the status needs to read from the runner (new small functions; do not change
`follow` or the work of a component); new test files under `lib/tests/management/` with their `mod` lines.
The contract, the runner, the query crate and the scripted components are NOT yours: if one lacks something,
stop that part and report the exact missing item.

## Rules of the work

- Model first. You change no model, property or rule, no expectation of a check. If the rules give no answer,
  do not invent one: report the question with your recommendation. Open with the owner, so build the rule as it
  stands and do not decide them: what a reader gets from a sender that keeps no state (B2 says: nothing); the
  time of starting data that has none (B2 says: Source Time 0); one way to start for a component, not one for
  each input.
- Test first, through the public API of DrasiLib, waiting until the graph is Settled before a push that must
  arrive. A test may not pass by trying again. No scenario that no host can reach.
- No adapter, no second way to do one thing, nothing left behind `#[allow(dead_code)]`; temporary code names the
  slice that removes it.
- Builds: `. "$HOME/.cargo/env"`; `cd` to YOUR tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label s4-<what> -- <command>`. The first build in your tree builds
  everything once. `cargo check -p drasi-lib --tests` takes one to three minutes after a change of the library.
  If a run's wall time is more than twice its processor time and no test in it waits on its own limit, tell
  `main` at once with the line.
- Once at the end: `cargo nextest run --locked -p drasi-lib --no-fail-fast` (the primary tells you the count
  before you), `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
  `python3 lib/spec/overhaul/rule_tests.py`, and the conformance record as `lib/spec/AGENTS.md` describes it.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

What a host writes now for each way to start and each setting (the YAML or Rust), and what it sees; what waits
and what the findings say; every file you touched outside "Your files"; what is temporary; questions the rules
did not answer, with your recommendation; the summary line of each final run; timer warnings. Say plainly what
you could not confirm.

Budget: 240 minutes. After 120 minutes send `main` one line: which parts are done.
