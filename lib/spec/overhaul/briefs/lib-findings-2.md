# The definition compiler: six faults that the tests on the new kit found

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tf/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Another engineer repairs the controller and the runner in the main tree at the same time: you change nothing
under `lib/src/graph/engine/controller/`, `graph-runner/` or `graph-flow/`, and you do not reformat lines that
you do not change. The primary merges your files afterwards, so your report lists them.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/rules/computation-graph.md` (K1 to K6, T1 to T4, V1, V2, P13) and
`lib/spec/rules/drasilib-as-a-unit.md` (rule 7: every fault with its place);
`lib/spec/overhaul/call-sites.md` sections 1.11 and 4 (the written form), and `choices.md` choices 27, 33 and 37.

Each item: first the test with its ignore off (or a new test through the public API) that fails, then the code.
The running example: `orders`, `big-orders`, `email`.

1. **A refused cycle does not say where it is** (`stories::getting_started::a_cycle_is_refused_at_its_place`,
   ignored as finding 1). The user gets an empty place and a text about graph topology. The refusal names the
   components of the cycle in the order in which they read each other, and its place is the entry and the input
   that closes the cycle. A component that reads itself is the same case. `validate` gives the same fault (V1).
2. **A number that comes from the environment refuses the whole definition when the variable is not set**
   (`definition::compile::tests::references::references_are_stored_unresolved_with_their_secret_flag`, ignored).
   For a component of the contract, `port: ${env:PGPORT}` with `PGPORT` unset is refused with "invalid type:
   string ..., expected i64". Numbers and booleans fail, text does not. The engineer who found it names the
   cause: `ComponentTypeFactory::known_settings` ignores `CheckedValues::incomplete`. A reference is stored
   unresolved; a definition with a value that is not there yet is accepted, and the component is checked when
   it is built: it waits with the cause that names the setting and the reference (T2), and the list of what
   needs fixing has it.
3. **A number that can be left out takes no value from the environment**
   (`...references::an_environment_value_fills_a_number_that_can_be_left_out`, ignored). An `Option<i64>` setting
   refuses `${env:X}` and `${env:X:-7}` even with `X=42`; `${env-json:X}` and a required `i64` work. Likely
   cause: the type of a schema with two types is not found, so the text is not converted. Test every form of
   a setting that the schema of a contract type can give: a number, a boolean, each of them optional, with a
   default, and inside a list.
4. **The refusal of a value from a reference names the setting and not the reference**
   (`apply_definition::a_reference_to_a_value_the_plugin_refuses_is_refused_at_its_setting`, ignored as
   finding 4). The place stays the setting; the text also names the reference that gave the value, and never
   the value of a secret.
5. **A query without an input is accepted, and then its creation fails** with a text about roles and ports.
   No test yet: write it. This is a fault of the entry that the entry alone decides (T1), so it is refused,
   by `validate` too, with the place `continuousModels.<name>.inputs` and a text that says that a query needs
   an input. The kind says it in `ports`, where a component describes its ports from its settings; find how a
   refusal of `ports` reaches the user today and give it its place. Look for the same hole in the other
   kinds of the library (a reaction without an input; a results view without an input).
6. **The need for an identity** (three tests, ignored as finding 3: `isolated_scope::
   a_member_that_requires_identity_runs_with_an_identity_provider_it_does_not_name`, `isolated_scope::
   a_member_that_requires_identity_waits_for_an_identity_provider`, `drasilib_api::
   a_kind_that_requires_identity_of_its_scope_waits_for_an_identity_provider`). This is not a fault of the
   code: choice 37. A component gets its identity from the provider that its entry names with `identity`, or
   that `defaults.identity` names; a provider that the scope has and nobody names gives nothing. So the three
   tests change, and each change is named in your report: the first becomes "runs with the identity provider
   that the default names" (rename it); the other two name the provider (`identity: corp` or the default),
   the provider is absent, the component waits in Pending with the cause that names the absent provider and
   the fix `ProvideResource`, and a merge that declares it builds and starts the component. If the cause of a
   provider that is named and absent is not that today, that is the fault to repair (T2, P13).

NOT in this step: the keys of the old form that the compiler must refuse (a later step of the removal), the
claims and fingerprints, the 96 tests that start with `older::in_this_test()`.

## Rules of the work

- You change no model, property or rule. No test passes by trying again or by a fixed sleep.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label lf2-<what> -- <command>`. Keep script files in a folder of your own
  name in the scratch folder. Run only the tests that your change can reach while you work. If a run's wall
  time is more than twice its processor time and no test in it waits on its own limit, tell `main` at once.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-contracts --no-fail-fast` (read the numbers
  before you start from one run of the same command), `cargo clippy --locked -p drasi-lib -p drasi-contracts
  --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 20 lines)

For each item: what a user sees now (the exact text of the refusal or the cause), the test that failed first,
the files you changed. Three lists for the merge: changed, added, deleted. The summary line of each final run.
Say plainly what you could not confirm.

Budget: 150 minutes. After 75 minutes send `main` one line: items done.
