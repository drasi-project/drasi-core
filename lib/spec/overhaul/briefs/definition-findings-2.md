# The written form says what to write, and four open findings of the definition

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tv/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `df2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-19` removes every way to hand an object of the older component form to the graph: `lib/src/graph/engine/*`
  (with `controller/`), `lib/src/graph/component/*`, and the tests that build such objects.
- `k1` makes `graph()` name ports, slots and resources: the graph read of `lib/src/lib_core/api*`,
  `lib/src/component_graph*`, `lib/src/component_events*`, `lib/src/graph/inspection*`, `lib/src/status.rs`,
  `lib/tests/management/rules_definition.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner will review "that DrasiLib is working correctly and the API and config syntax is correct" before
any plugin is moved, and wants DrasiLib "easier to program against": "we must ensure the graph provides
excellent and accessible information about why a graph is not working. There should be a way of giving a
graph definition to drasilib and asking it to validate it, in which case it can tell me what is wrong with
the definition." A definition has exactly the keys of the page `lib/spec/overhaul/call-sites.md`, section 4.
The keys of the older data path are gone and are refused from ONE table, `REMOVED_KEYS` in
`components/contracts/src/definition/removed.rs`, with what to write now. Some older spellings are not in
that table yet, and four findings of the definition are open.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; the page of call sites, sections 4.4 to 4.6 and 3 (the host
API: `with_component_fn`, `with_plugins`); rules T1 to T4, K2, K4, K5, D1 to D3, W3 of
`lib/spec/rules/computation-graph.md`; `lib/spec/overhaul/choices.md`, choices 42 to 45;
`components/contracts/src/definition/removed.rs` and how `check_structure` and `lib/src/management/removed.rs`
use it; `lib/tests/management/rules_definition.rs` and `rules_findings.rs`.

## Part 1: every row of section 4.6 of the page is refused with what to write

For each row of 4.6, a definition that writes the older spelling is refused at its place (T1), and the text
says what to write, in the words of the page. A text never names a key that no code reads yet (the key
`graph` is not read yet: say "take it out", as the table does today). Today:

1. **`producer.port` as one text** (`inputs: [orders.out]`, `from: orders.out`) is still accepted and in use.
   Section 4.5 of the page: "A plain text is always the name of a component, dots included." So a plain
   text is the name of a component and nothing else; the port is written in the map form
   (`{ from: orders, port: out }`). `inputs: [orders.out]` then waits for a component named `orders.out`,
   like every absent producer (T2): one rule, no special case and no hint for the older spelling. Tests
   that write the text form change to the map form, with every assertion kept; the export writes the map
   form.
2. **`as` on an input**: refused, "write `toPort`". An older kind that still reads `as` loses it.
3. **`pipeline` in the `config` of an input, `middleware` of a query**: refused, "write
   `ports.<in>.transforms`". **`nodes`, `relations` in the `config` of an input**: refused, "write
   `config.labels.<in>` of the query". Where the query component (`components/continuous-models/query`) gives
   the refusal, it gives this text.
4. **A kind `drasi.continuous-model/application`, `drasi.bootstrap-provider/application`,
   `drasi.service/application`**: the refusal of the kind says "give the type with `with_component_fn`"
   (the page, 4.6 last row). `drasi.source/application` and `drasi.reaction/application` stay.
5. **`completion`, `controlInputs`** and the rest of the table: already there; keep them.
Do it in the ONE table where the place of the key allows it, and extend the one test that walks the table
(`t1_a_key_of_the_older_form_is_refused_with_what_to_write`); for a refusal that cannot come from the table,
say why and add its own `t1_…` test in `lib/tests/management/rules_definition.rs`.
A stored configuration (`lib/src/management/removed.rs`): today two cases are not caught when an instance
opens it: a plain bounded pipe of another capacity, and a stream name that only the stored topology holds.
Catch both with the same refusal by name, or say exactly why one cannot be told from a valid record.

## Part 2: four findings

- **(10) T1, T2.** `email` waits for `orders`, and the plugin of `email` is no longer installed. A partial
  definition that adds `orders` is refused at `reactions.email.kind`. The entry with the fault is not in the
  change, and "a plugin that goes away after its components were accepted is such an absent part" (T2). So
  the change is accepted, `email` goes on waiting for its plugin, and `needs_fixing` says so. The compiler
  must connect an input of a component that has no plugin from what the definition declares.
- **(11)** The refusal of a change of the kind of a store that stays bound to a built component ("declare the
  changed resource under another name") names no place in the definition. It names the store's entry
  (`stateStores.disk.kind`).
- **(12)** `disk` changes between memory and another kind while the plugin of its user `audit` is absent: the
  change is accepted and `audit` keeps its old binding. Write the test for what happens when the plugin
  comes back; the rule is the same as for a present plugin (T4: a change that would lose data is refused;
  choice 43). Repair what the test shows.
- **(13)** A preview does not know whether a store that a plugin has yet to open keeps an archive. Say in the
  preview that it is not known (a field or a wording that an author can read), never a guess.
Each gets a test named after its rule in `rules_definition.rs` or `rules_findings.rs`, written first and seen
to fail. Send `main` one line for each finding with the test's name once it fails for the right reason.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label df2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/df2/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

One table: each row of 4.6, where it is refused and with which text. For each finding: the test, what was wrong, what you changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
