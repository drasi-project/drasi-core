# Old path, step 3 (and step 4 when its turn comes): hosts with parts of their own

Your name: `op-hosts`. Your tree: `<work>/.overhaul/trees/td/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/s4/drasi-core/target`.

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is part of this brief.

Your steps are rows 3 and 4 of section 4.1 of the survey. Steps 1 and 2 are done and are in your tree: the
old test kit `support/scripted.rs` is gone, the tests of the unit rules and the host API run on
`drasi-scripted-components`, and a small old-form module `lib/tests/management/older_form.rs` (passive, no
script) serves the tests that later steps exchange. Read how `drasilib_api.rs` and `apply_definition.rs`
were exchanged before you start: do it the same way.

- **Step 3.** `management/{component_creation_identity, configuration_batch_identity, public_component_selectors,
  component_api_parity, reconstruction_definitions}` and `telemetry_scope`: 22 tests by the survey's count.
  Each runs on components of the contract and through the public API. Where a test uses `older_form`, it
  stops using it.
- **Step 4, only after step 3 is reported to `main` and `main` says go.** `management/{host_components,
  instance, configuration_snapshot, managed_identity*, reconciliation_order}`: 30 tests. It waits because
  another engineer changes `test_support/reconciliation`, which `reconciliation_order` uses.

Take care with: a host that hands in a part of its own (a store, a provider, a component type) uses the calls
of the page of call sites (`with_component::<C>()`, `with_component_fn`, `with_state_store`, ...). A test
that hands in an OBJECT of the old form is about step 19 and stays, listed in your report. Identities that are
the same on every run are for tests: use what the test support gives, and do not add a public method.
Six tests in the tree are ignored as findings (their reason starts with "finding"): leave them.

Budget: 150 minutes for step 3. Then send `main` one line (SendMessage) with the counts and the findings, and
wait for the answer before step 4. If no answer comes in 10 minutes, write your report for step 3 and end.
