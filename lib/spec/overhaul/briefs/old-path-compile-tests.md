# Old path, step 7: the tests of the definition compiler use types of the contract

Your name: `op-compile`. Your tree: `<work>/.overhaul/trees/tc/drasi-core`.
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.

Read `<work>/.overhaul/briefs/old-path-common.md` first: it is
part of this brief.

Your step is row 7 of section 4.1 of the survey: the `Fixture` of `lib/src/definition/compile/tests` (and what
`definition/**/tests`, `management/change/tests` and `management/journal/tests` take from it) registers
old-form factories with claims. It becomes component types of the contract (`ComponentType`, as
`DrasiLibBuilder::with_component::<C>()` registers them), so that the 116 tests keep their text and what they
assert while the compiler under them is asked through the form that stays. The survey expects three examples
of the export to change: show each with its old and new text in the report, and say by which rule or choice the
new text is right.

This step prepares steps 17 and 28 (the compiler refuses the keys that go; it asks `ComponentType` for ports,
needs and settings). Do not do those steps: where a test of yours is about a key or a claim that goes with
them, leave the test as it is and list it.

Budget: 150 minutes. After 75 minutes send `main` one line (SendMessage): what is done, findings so far.
