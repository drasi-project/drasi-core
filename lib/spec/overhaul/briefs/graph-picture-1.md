# One picture of the graph, with ports, slots and resources (rule K1)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tu/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `k1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-17` takes the keys of the older data path out of the written form: `components/contracts/src/definition*`,
  `lib/src/definition/*`, `lib/src/management/{apply,change,findings,isolation,journal,record,references}.rs`.
- `op-19` removes every way to hand an object of the older component form to the graph: `lib/src/graph/engine/*`
  (with `controller/`), `lib/src/graph/component/*`, `lib/src/graph/runtime/managed.rs`, and the tests that build such objects.
- `mx1` gives the new data path its counts: `graph-runner/`, the two metrics methods of `lib/src/lib_core/api.rs`,
  `lib/src/metrics*`, a new test file under `lib/tests/management/`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

Rule K1 (`lib/spec/rules/computation-graph.md`): "A graph is made of components, connections and resources. A
component has a role and a kind. A resource is a state store, a secret store or an identity provider. A
component has ports, each with a direction and a kind, and slots, each of which binds it to a resource.
Every part has a name of its own." The owner: "we must ensure the graph provides excellent and accessible
information about why a graph is not working"; one way to do a thing; DrasiLib "easier to program against".

Today `DrasiLib::graph()` gives components and connections only: no ports, no slots, no resources, and a
connection does not say which ports it joins. The one test of the rules that is still ignored says so:
`k1_the_graph_names_the_ports_the_slots_and_the_resources` in `lib/tests/management/rules_definition.rs`.
And the graph exists as data three times (the survey's question 10): `component_graph`,
`graph::GraphInspection`, and the topology of the engine.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; rules K1 to K6, T2, D1 to D3 and W3 of the rules page;
`lib/spec/overhaul/call-sites.md`, the table "Read the graph" and what the page shows of `graph()`,
`components()`, `component()` and `needs_fixing()`; `lib/spec/overhaul/choices.md`, choices 42 to 44;
`lib/src/lib_core/api*` (`graph`), `lib/src/component_graph*`, `lib/src/graph/inspection*`, `lib/src/status.rs`.

## What to do

1. **List first**: the three views (who builds each, who reads each in production code and in tests, which
   fields each has), and what `graph()` returns today. Send `main` ONE table and the value you propose for
   `graph()` as ONE code block with a call site, then go on without waiting. The design that `main` wants:
   - ONE value, in `drasi_lib::status` beside `ComponentStatus`: components (name, ID, role, kind, state,
     and its ports: name, direction, kind of data, and for an OUT port its schema when it has one; its
     slots: name, the kind of resource, the name of the resource it is bound to or none), connections
     (from component and OUT port, to component and IN port, and whether it is in use or waits, with the
     same words as the findings of `needs_fixing`), resources (name, role, kind, who uses it).
   - A connection that waits (T2, P7: the producer is absent, or has no such port) IS in the picture,
     marked as waiting: an author must see what was declared. The picture is what the accepted
     definition says, joined with what runs.
   - A component whose plugin is missing or that is not built has its declared inputs and slots; its
     ports are those the definition names for it.
   - The call site an author writes:
     ```rust
     let graph = core.graph().await?;
     for c in &graph.components { for p in &c.ports { println!("{}.{} {:?} {}", c.name, p.name, p.direction, p.kind); } }
     for e in &graph.connections { println!("{}.{} -> {}.{} {}", e.from, e.from_port, e.to, e.to_port, e.state); }
     for r in &graph.resources { println!("{} ({}) used by {:?}", r.name, r.kind, r.used_by); }
     ```
     Take the field names from the types that `status.rs` and the definition already use.
2. **Build it**, and take the ignore off the K1 test. Make the test assert the VALUE (ports of `orders` with
   their direction, the connection `orders.refunded -> email.mail`, the slot of `audit` bound to `disk`, the
   resource `disk` used by `audit`), not only that a text contains the names.
3. **One view.** Of the three views, the ones that production code no longer needs after step 2 go, with
   their tests moved to the one value or deleted as `said-twice` (tsv group header: "The thirteenth group
   left when the graph became one picture (K1):"). A view that code of a later removal step still reads
   (the topology of the engine, the controller) stays: say which and why. Do not change `graph/engine/*`.
4. New tests in `lib/tests/management/rules_definition.rs`, named after the rule:
   `k1_a_connection_that_waits_is_in_the_picture_and_says_so`,
   `k1_a_component_that_is_not_built_has_its_declared_parts`,
   `k1_the_picture_follows_a_change` (a merge that adds a reader and one that removes a port).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label k1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/k1/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The table of step 1 and the final value as one code block. Which views went and which stay, with the reason. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
