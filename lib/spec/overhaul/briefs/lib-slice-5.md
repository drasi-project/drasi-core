# Wiring, slice 5 (with one part of slice 4): the real query runs inside DrasiLib

YOUR TREE IS A COPY: `<work>/.overhaul/trees/s5/drasi-core`.
Work, build and test ONLY there (`cd` there in every command; its own `target/`). The tree
`<work>/drasi-core` belongs to another engineer who is changing
the controller at this moment (failures and ends): never write there, never build there. The primary merges your
files into that tree when you are done, so:
- Stay inside the files listed under "Your files". If you must touch another file, keep the change to a few lines
  and list it in your report with the reason.
- Do NOT reformat or reorder code you do not change. Every needless line of difference is a merge conflict.
- Do not touch `lib/src/graph/engine/controller/` except the one place in `data_flow.rs` where the plan of a
  component is made (`ComponentPlan::new(..)` in `follow`): change it to call ONE function of yours in
  `lib/src/graph/component_type.rs` or `component_stores.rs` that returns the finished plan, and, in that same
  function `follow`, the repair of finding 12 below. Nothing else there.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); in
`lib/spec/overhaul/`: `plan.md` stage 5 (the wiring slices), `choices.md` choices 26, 27, 30, 31, and
`call-sites.md` sections 1.5 (state), 1.11 (what a component needs: state store, index store, archive, identity,
and how secrets reach it), 1.12, 4.1, 4.2 (the table for `stateStore`), 4.4 (ports) and 4.7 (the settings of a query); the study `.overhaul/surveys/controller-wiring.md` section 6 (beside the
repositories); `graph-runner/src/plan.rs` (`ComponentPlan`, `IndexStore`, `ComponentPlan::lacks`) and the top of
`graph-runner/src/lib.rs`; the glue that the runner's tests use for the real query: `graph-runner/tests/query/
index_store.rs` and `graph.rs`. Nothing is committed and you commit nothing. New files: `git add -N`.

## The goal

Today DrasiLib refuses, at `build()`, a component of the new contract that takes its IN ports from the inputs of
the definition, and one that declares a need (`lib/src/graph/component_type.rs`, `fn ports`). The real query
component (`drasi.continuous-model/query`, crate `drasi-continuous-model-query`) does both, so it cannot run in
DrasiLib yet. After this step it does.

**Milestone test** (new file `lib/tests/management/real_query.rs`, through the public API only, registered with
`with_component`): a scripted source `orders`, the REAL query `big-orders`
(`MATCH (o:Order) WHERE o.total > 100 RETURN o.id AS id, o.total AS total`, `bootstrap: none`, because starting
data is still refused) and a scripted reaction `email` that records. Order 7 with a total of 150 arrives at
`email` as an added row. Order 8 with 50 gives nothing. Order 7 changed to 50 arrives as a removed row. Then: the
same graph stopped and started again goes on (order 9 with 200 arrives once, and the row count of the query is
right: use a `count` query in a second test). Write this test FIRST and see it fail for the two refusals.

## The parts, in this order

1. **Ports from the inputs of the definition.** A component whose `ports` says "my IN ports are the inputs of the
   definition" gets them from the names of its inputs in the definition (`graph_side` has the reading call
   `in_ports_for`; the joint step moved the reading calls of the port types there). The compiler and the factory
   know the inputs: carry them to where the ports are asked for. The refusal goes. Tests: the query with one input
   and with two (`orders` and `customers`, a join by `joins` in its settings); an input that the settings name
   (`labels`, `joins`) and the definition lacks is refused with its place; a component with fixed IN ports whose
   definition names another input is refused with its place.
2. **Needs become things the graph gives, or waits for** (K4, P6, P13; choice 31).
   - `Need::StateStore`, `Need::IndexStore`, `Need::Archive`: `stateStore` of a component (or `defaults.stateStore`)
     names ONE store for everything that the component keeps. Without it, in a memory graph: the state in memory,
     with an index and an archive in memory. With it: the store of that name, which the host gave
     (`with_state_store`) or the definition declares. Build the runner's `IndexStore` (handle and session) from
     the store, as the test glue of the runner does for memory; put that glue into the library ONCE (new
     `lib/src/graph/component_stores.rs`) and make the runner's tests use it only if that needs no new dependency
     of the runner on the library (it must not: leave the test glue where it is otherwise, and say so).
   - A component that needs an index store or an archive and whose named store cannot give one WAITS (it is
     Pending or Blocked as the model says for a resource that is missing), and the list of what needs fixing names
     the store and the key `stateStore`. It is not refused at `build()`: P7 and the owner's rule "accept and wait".
     When the store is there, it builds by itself.
   - The store of state on disk for the runner (`StateStore` of the runner over a `stateStore` of the library): do
     it only if a store of the library can commit the state and the indexes of one step together (one
     transaction). If not, the state stays in memory for now: say exactly what is missing, and add no half
     solution. A logged graph is NOT in this step.
   - `Need::Identity`: the component gets the identity of the name in its entry; a missing one waits, with a line
     in the list of what needs fixing.
3. **The milestone test passes**, with the real query. Then the same test with `count` and a group
   (`RETURN o.customer AS customer, count(o) AS orders`), and a query that uses a function over the past, which
   asks for an archive: it runs with the memory default.
4. **Secrets and other references in the settings** (`${secret:..}`, `${env:..}`; refused today in `fn ports` /
   `specification_from_config`). The rule of the page (1.11): a component sees a secret only as a value of the
   type `Secret` in its settings, already put in; `ports(&settings)` is asked BEFORE secrets are put in, so the
   ports may not depend on a setting that is a secret, and a type whose ports read such a setting is refused with
   that reason. Tests: a setting with `${secret:mail-password}` reaches `email` as the value; the value never
   appears in a status, an export, a log line or an error (search the outputs in the test); a secret that the
   store does not have makes the component wait, with a line in the list of what needs fixing.

Also yours, from the review of the two steps before you (`.overhaul/reports/review-lib-1b.md`; its line numbers
are those of a frozen copy):
- Finding 12: when the runner refuses `add` for a component, `follow` keeps the reason; at the next change the
  ports are equal, the reason is cleared and `add` is not called again, so the next build says that the graph has
  no such component. With your step the runner can refuse an `add` for what the plan lacks, so this becomes real.
  Keep in the member whether the runner has it, and call `add` again when it has not. Test first.
- Finding 15, second half: the temporary code in `lib/src/graph/component_type.rs` ("for a time only") and in
  `lib/src/definition/compile/inputs.rs` (the refusal between the two forms of components, and the isolation
  groups) gets a mark that names the slice that removes it (slices 8 to 10).

If the budget ends before part 4, stop after part 3 with everything green and report part 4 as open.

## Your files

`lib/src/graph/component_type.rs`, new `lib/src/graph/component_stores.rs`, `lib/src/state_stores/`,
`lib/src/definition/compile/inputs.rs` (only for part 1), `lib/src/graph/engine/specification.rs` (only the fields
you need), `lib/src/builder.rs` (only if `with_state_store` needs it), the one place in `data_flow.rs` named
above, `lib/Cargo.toml` (a dev-dependency on the query crate, if `make check-publish-cycles` still says no
cycles), `Cargo.lock`, new `lib/tests/management/real_query.rs` and `stores.rs` with their `mod` lines.
The contract, the runner, the query crate and the scripted components are NOT yours: if one of them lacks
something, stop that part and report the exact missing item.

## Rules of the work

- Model first. The rules are `lib/spec/rules/computation-graph.md` (K4, P4, P6, P7, P13, M1, C7) and the models in
  `lib/spec`. A change of a model, a property or the rules page is the owner's. If the rules give no answer, do
  not invent one: report the question with your recommendation.
- For each behaviour: the test first, seen failing, then the code. Tests go through the public API of DrasiLib.
  No test of a scenario that no host can reach.
- No adapter for the older form of components, no second way to do one thing, no `#[allow(dead_code)]` left
  behind. Mark anything temporary with the slice that removes it.
- The retired name of the continuous-model role must not appear in any file, and code files must not contain the
  words the name gate refuses (`make check-code-names` tells you).
- Builds: `. "$HOME/.cargo/env"`; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s5-<what> -- <command>`. The first build in your tree builds
  everything once (some minutes). After that: if a run's wall time is more than twice its processor time, or a
  test program waits before its first test, tell `main` at once with the numbers.
- While you edit: `cargo check -p drasi-lib --tests`. Run only the tests your change can reach
  (`cargo nextest run --locked -p drasi-lib --test management real_query stores new_data_path`). The full run
  (`cargo nextest run --locked -p drasi-lib --no-fail-fast`, 1,644 passed and 8 skipped before you) once at the
  end, with `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
  `make check-publish-cycles`, `python3 lib/spec/overhaul/rule_tests.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

What a host can do now that it could not (with the YAML or Rust it writes); what waits and what the list of what
needs fixing says; every file you changed outside "Your files", with the reason; what is temporary and which
slice removes it; questions the rules did not answer, with your recommendation; the summary line of each final
run; timer warnings. Say plainly what you could not confirm.

Budget: 180 minutes. After 90 minutes send `main` one line: which parts are done.
