# The written form has only the keys of the page (steps 17 and 18 of the removal)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tr/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `op-17`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

One other engineer works in another copy at the same time, and its work is merged before yours: it removes
the older query form in one piece (`QueryConfig` and everything under it: `lib/src/config*`,
`lib/src/graph/runtime*`, `lib/src/graph/query*`, `lib/src/queries*`, `lib/src/channels*`, `lib/src/builder*`,
`lib/src/lib_core*`, `lib/src/management.rs`, `lib/src/test_support*`, and about 40 files under `lib/tests/` where
they call `graph_control`). In a file or folder of that list change only the lines that name what you
remove (do not reformat, reorder or rename there), and name each such file in your report.

## Why

The owner: "ensuring we dont have outdated duplicate code", "making sure we have consistency and not old dead
code left after the updates", "the API and config syntax is correct". Everything is a breaking change: no
backward compatibility, no migration, no deprecation, no adapter, no alias.

The agreed written form is `lib/spec/overhaul/call-sites.md`, section 4 (the reference of the keys) and its
section 4.6, "What happens to the keys of today". A definition has exactly the keys of that page. Today the
types of the written form (`components/contracts/src/definition*`), the compiler, the export, the change and the
stored records still carry keys of the older data path. They go.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; section 4 of the page of call sites, with 4.6;
`lib/spec/overhaul/choices.md`, choices 36, 39 and 40; and the survey
`<work>/.overhaul/surveys/old-path-removal.md`: section 3.3
("The written form"), the rows marked step 17 and step 18 in sections 1 and 2, section 1.5 ("Places that a
deletion must not miss"), and the rows of steps 17 and 18 in section 4.2. Line numbers of the survey are
older than the tree, so search by name. Steps 14 and 15 are done, and the first part of step 16 too: the
kinds `transactional-middleware` and `transaction` and the key `steps` are gone already.

## What goes

The keys (section 3.3 of the survey; 4.6 of the page says what the author writes now):
- on an input: `pipe`, `policy`, `initialState`;
- on a component: `publication`, `admission`, `delivery`, `snapshots`, `recovery`, `inputMerge`,
  `waitForSubscribers`, `streams`;
- `bootstrap.provider.pipe`;
- `defaults.{pipeCapacity, bootstrapPipeCapacity, pipeRequirements, snapshots}`, `instance.feedbackShutdown`.

For each key, in this order:

1. **Step 17, the compiler.** The key leaves the types of the written form and the schemas
   (`components/contracts/src/definition*`, `components/contracts/schemas/*.json`: made again by the crate's own
   means, never edited by hand). A definition that writes one of these keys is then refused like every key
   that is not on the page: an unknown key, with its place (T1). Where 4.6 of the page names what the author
   writes now, the text of the refusal says it (for example "write `ports.<port>.buffer` at the producer").
   Do it in ONE place for all the keys, as a small table of key and text, not key by key in the compiler.
   With the keys go: `lib/src/definition/compile/recovery.rs` and `compile/generated.rs` (the scheduled source
   that the compiler put beside a query: the query component asks for its own wake-ups), the pipe half of
   `compile/inputs.rs`, the journal half of `compile/slots.rs`, and in `compile.rs` the pipe capability, the
   recovery, the input merge and the time roles. Until step 27 takes the pipes out, a connection of the
   older data path gets one fixed inner pipe: no key chooses it.
2. **Step 18, everything that carried the same keys after the compiler:** `lib/src/definition/settings.rs`,
   `definition/export.rs` (the export never writes one of these keys), `lib/src/management/{apply, change,
   findings, isolation, journal, record, references}.rs`. The stored form: say in your report what happens
   when an instance opens a stored configuration that holds one of these keys (it must be a refusal with a
   clear text, never a silent drop and never a panic), and add its test.

NOT yours (later steps have them; leave them): `lib/src/graph/pipe*` and `DesiredPipe` (step 27), claims and
fingerprints in the compiler (step 28), everything under `lib/src/graph/engine/`, `graph-runner/`, `graph-flow/`.
If a key cannot leave a type because something of a later step still reads the field, keep the field
`pub(crate)` and out of the written form (no serde name, not in the schema), say so, and go on.

## How

1. List first, for each key: where the type has it, where the compiler reads it, where the export, the
   change, the references and the records carry it, and which tests write it (`lib/src`, `lib/tests`,
   `components/contracts`, doc comments, doc tests, `lib/AGENTS.md`). Send `main` one table: key, places in
   production code, test files, what you will do, and the text of its refusal. Then go on without waiting.
2. A test whose subject is something else and that only wrote such a key: take the key out, or write what
   4.6 names, with every assertion kept. If the test then no longer shows what it asserts, tell `main`.
3. A test whose subject is the key itself, or what the key chose on the older data path (a pipe, a policy,
   a journal, the order of starts, the generated scheduled source), is deleted with one line in
   `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes; add a group header "The
   eleventh group left with the keys of the written form that are not on the page (steps 17 and 18 of the
   removal of the older form):"). Add ONE test of the refusal that goes through every removed key and
   asserts the place and the text, named `t1_a_key_of_the_older_form_is_refused_with_what_to_write`.
4. The examples of `call-sites.md` must still compile: `python3 lib/spec/overhaul/page_examples.py --check`.
5. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something you removed, in the same
   change. No other document.

No test passes by trying again or by a fixed sleep. No model, property or rule changes, and no file under
`lib/spec/` except `overhaul/deleted-tests.tsv`.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op17-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-17/`. While you work use
  `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and the tests of the files you touch. If a
  run's wall time is more than three times its processor time and no test in it waits on its own limit,
  tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-contracts --all-features --no-fail-fast`
  for the contracts and without `--all-features` for `drasi-lib` (take the numbers before you start from one
  run of the same commands), `cargo clippy --locked -p drasi-lib -p drasi-contracts --all-targets -- -D warnings`,
  `cargo fmt -p drasi-lib -p drasi-contracts -- --check`, `cargo test --locked --doc -p drasi-lib -p drasi-contracts`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `python3 lib/spec/conformance.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

## Report (final message, at most 30 lines)

The table of step 1 with what happened to each key (gone from the type, refused with which text; or kept
`pub(crate)` and why). Lines of production code removed. Tests: changed, deleted (each has its tsv line),
new. What an instance does with a stored configuration that holds a removed key. What of the older data
path still reads something that these keys chose, and which later step takes it. Each file of the other
engineer that you changed. Three lists for the merge: changed, added, deleted (also as a file, one path on
each line, in your scratch folder). The summary line of each final run. Say plainly what you could not
confirm.

Budget: 240 minutes. Send `main` one line after step 17 and one after step 18.
