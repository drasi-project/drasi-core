# Wiring, slice 6: the library's own components on the contract

YOUR TREE IS A COPY: `<work>/.overhaul/trees/s4/drasi-core`
(with all the uncommitted work, and with the step before yours: the three ways to start). Work, build and test
ONLY there. The tree `<work>/drasi-core` belongs to an engineer
who is changing the controller and the reconcile code (`lib/src/graph/engine/controller/`, `reconcile/`,
`update_plan.rs`) right now, and the primary merges your tree into that one later. So: do not change those
files; if a line there must change, make it one small addition, and list it. Never reformat code you do not
change. Nothing is committed and you commit nothing (no `git stash`, `checkout`, `restore`, `reset`).

Read first, in your tree: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/overhaul/call-sites.md` sections 1.12, 3.1, 3.2, 3.3, 4.6 and the signatures of section 5 that name
`Entry`, `on_change`, `ResultsView` and `with_component_fn` (this page is the agreed call site: build what it
shows, as it shows it); `lib/spec/overhaul/plan.md` stage 5 (slice 6) and section 7.5; `choices.md` choices 25,
27 and 33; `lib/src/application/` (2,800 lines), `lib/src/management/change_source.rs`,
`lib/src/graph/inspection.rs`; `lib/src/graph/component_type.rs` (how a type of the contract comes in today);
`components/scripted/src` (the smallest components on the contract; yours should be as short);
beside the repositories: `.overhaul/surveys/controller-wiring.md`, the line of slice 6 and section 6.

## The goal

DrasiLib has components of its own that are still objects of the OLD component traits: the program's input (a
source that the program sends changes into), the program's reaction (a function of the program for each
change), the results view, the topology source, and the source of configuration changes. After this step each
is a component of the contract (`drasi_contracts::contract`), run by the runner as every other component, and
the old versions and what only they used are gone.

**Milestone test** (through the public API; write it FIRST and see it fail): the program sends orders into
`orders` (`Entry::program_input()`, `core.input("orders")?.send(..)`), the REAL query `big-orders` reads them, a
function of the program gets each row (`on_change(..)`), and a results view `dashboard` over `big-orders` gives
the rows as they are now and then each change. No scripted component and no old object is in this graph.

## The parts, in this order

0. **Three leftovers of the step before** (small): `pipe` and `policy` on an input of a component of the
   contract are accepted today and do nothing: refuse them with their place (the page, 4.6); `gives_state` on an
   OUT port and the warning "starts empty from" of a preview are on the page (4.3, 4.4) and not built: build
   them, or say what blocks you.
1. **The program's input**: `drasi.source/application` as a component of the contract; `Entry::program_input()`;
   `core.input(name)?.send(change)` answers "accepted" or refuses with the reason (the switch is off, the
   component does not run); a change is pushed once, and nothing is copied (the record is stored once).
2. **The program's reaction**: `drasi.reaction/application`; `on_change(function).input(..).bootstrap(..)`;
   `with_reaction(name, ..)` on the builder and `add_reaction` on the instance. After a restart the entry comes
   from the store, and without the function the reaction waits with a finding that says that its function is
   missing (the page, 3.1).
3. **The results view**: `drasi.reaction/results-view`; `add_results_view`, `results_view(name)`, `.rows()`,
   `.changes::<T>()`. It starts from the present state of its inputs like every reader (B2).
4. **`with_component_fn::<C>(function)`** on the builder: the program gives the way to build a component of its
   own type from the settings; `with_application_component` goes.
5. **The topology source and the source of configuration changes** on the contract, with their public tests.

Each part: test first through the public API, then the code, then the old version and what only it used goes
in the same part (the study expects about 4,000 lines to go). If the budget ends early, stop after a part with
everything green and report the rest as open. An object that the program built itself (`Entry::object`,
`.ending_persistence()`) is NOT this step.

## Rules of the work

- The page is the call site. If you cannot build what it shows, or you find a better form, do not build your
  own: report it with the example as you would write it. Model first: you change no model, property or rule.
- A test waits for `DrasiLib::settled(revision)` before a push that must arrive, and pushes once. No test may
  pass by trying again. No scenario that no host can reach.
- No adapter between the old traits and the contract, no second way to do one thing, nothing left behind
  `#[allow(dead_code)]`; temporary code names the slice that removes it.
- The contract, the runner, the query crate and the scripted components are not yours: if one lacks something,
  stop that part and report the exact missing item.
- Builds: `. "$HOME/.cargo/env"`; `cd` to YOUR tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label s6-<what> -- <command>`. `cargo check -p drasi-lib --tests`
  takes one to three minutes after a change of the library. If a run's wall time is more than twice its
  processor time and no test in it waits on its own limit, tell `main` at once with the line.
- Run only tests your change can reach while you work. Once at the end:
  `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,713 pass and 9 are skipped before you),
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1; new files need
  `git add -N`), `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  and the conformance record as `lib/spec/AGENTS.md` describes it.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

For each part: what the program writes now (the Rust, as on the page) and what it sees; where your code differs
from the page and why; what went (lines) and what is temporary; every file you touched in the controller or
outside `lib/`; questions with your recommendation; the summary line of each final run; timer warnings. Say
plainly what you could not confirm.

Budget: 240 minutes. After 120 minutes send `main` one line: which parts are done.
