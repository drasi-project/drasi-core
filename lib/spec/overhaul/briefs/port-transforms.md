# The transforms and the schema of a port (rules C3 and C4)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tk/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `pt1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Two other engineers work in other copies at the same time. To keep the merges small, do NOT change files under
`lib/src/graph/engine/controller/`, `lib/src/management/`, `lib/src/lib_core/` or `lib/src/builder*`. If your
work needs a line there, tell `main` which line and why, and go on with the rest.

## What is to be true at the end

The rules page (`lib/spec/rules/computation-graph.md`):

- C3: an OUT port can have a schema and a chain of transforms. The component creates the data, the transforms
  run, and the result is checked against the schema. Every reader of the port gets the record in that form. A
  record that does not match does not go onto the buffer. The component gets the error at once, and must fail
  or send the record in the right form.
- C4: an IN port can have a chain of transforms for the records that come in.

The written form and the API are section 4.4 of `lib/spec/overhaul/call-sites.md` ("Ports and the join"), with
the points on `Step::push` and `OutPortSpec::check` in its section on the graph's side, and rows 32 and 33 of
its table of answers (`Query::transforms(input, [..])` writes `ports.<input>.transforms`; a schema in the
definition wins over the one in the code). Read all of 4.4 before anything else. In short:

```yaml
sources:
  orders:
    ports:
      orders:                        # an OUT port
        transforms:
          - { kind: relabel, config: { labelMappings: { purchase: Order } } }
        schema: { nodes: [{ label: Order, properties: [{ name: total, dataType: float }] }] }
continuousModels:
  big-orders:
    inputs: [orders]
    ports:
      in:                            # an IN port
        transforms:
          - { kind: promote, config: { mappings: [{ path: $.price.total, targetName: total }] } }
```

The transforms are a fixed list of DrasiLib: `decoder`, `jq`, `map`, `parseJson`, `promote`, `relabel`,
`unwind`. Their code is the crate `drasi-middleware` (`middleware/`); do not write them again.

Today (the table of differences in `lib/spec/overhaul/plan.md` says it): "The schema of an output is checked
before it is sent. A port has no transforms: transforms are separate components." Find out first what the
compiler, the contract (`components/contracts/src/contract/`), the runner (`graph-runner/`) and
`lib/src/graph/component_type.rs` already have of `ports.<name>.{buffer, schema, transforms}`.

## Decided already (do not reopen)

- Where they run: on the graph's side, in the runner. OUT: inside the push of a step, after the component
  gave the record and before the check against the schema, so that a refusal reaches the author at once and
  the step can be undone. IN: when the graph takes a record for the component, after the join, before the
  component sees it. A component never calls a transform.
- One record in can give none, one or several records out (`unwind`). All of them belong to the same step and
  the same Source Time, and the positions of the buffer count the records that go onto it.
- A transform that fails on a record of an IN port fails the step: the component is Failed with the transform
  and the port in the cause, as for any failure of a step (no record is dropped silently). On an OUT port the
  push is refused and the author gets the error.
- A change of the transforms of a port is a change that loses the data (`Loss::Data`, the page says so): the
  component begins again. `Planned::transforms_changed` names the ports.
- A kind that is not on the list, or a `config` that the transform refuses, refuses the definition with its
  place (`…ports.<port>.transforms[<n>]`), by T1. A port that the kind does not have is refused with its place.
- `jq` needs a system library and is a feature of `drasi-middleware` that is off by default. Give `drasi-lib`
  (and the runner, if it holds the dependency) a feature `jq` that passes it on. Without the feature a
  definition that names `jq` is refused with a text that says the build has no `jq`.
- A transform that needs to remember something (find out which do: `unwind` may) gets it from the stores of
  the step of its component when the component has an index store; say in your design note what each
  transform needs. If one cannot work on an OUT port of a component without a store, the definition is
  refused with its place and the reason. Do not add a store of its own for a port.
- No model changes. No file under `lib/spec/` changes, except that you may tell `main` a sentence of
  `call-sites.md` that the code cannot follow.

## The design note comes first

Before you write production code, send `main` a note of at most 25 lines:
1. where the dependency on `drasi-middleware` sits (which crate), and that no publish cycle follows
   (`make check-publish-cycles` must stay clean; `drasi-middleware` depends on the query engine);
2. the type that a transform works on, and how a record of the contract becomes that type and back, for a
   port of graph changes and for a port of rows (a result of a query): which transforms can run on rows, and
   what happens with one that cannot (refused at the definition, with its place);
3. what each of the seven needs besides the record (a store, an index, a clock);
4. the names of the types and functions you add to `drasi_contracts::contract` and to the runner;
5. anything on the page that the code cannot do as written.
Then go on at once with what does not depend on an answer (the written form in the compiler and its
refusals). `main` answers while you work.

## Tests first

Name each test after its rule (`c3_…`, `c4_…`) so that `python3 lib/spec/overhaul/rule_tests.py` counts it; C4
has no test today. Through DrasiLib's public API with `drasi-scripted-components`, in a new file
`lib/tests/management/port_transforms.rs`, with the running example (`orders`, `big-orders`, `audit`):
- c3: `orders` pushes a `purchase`; with `relabel` on its OUT port both readers get an `Order`.
- c3: a record that does not match the schema after the transforms is refused in the push, the author's
  step sees the error, and nothing is on the buffer (no reader gets it).
- c3: a schema in the definition takes the place of the one in the code.
- c4: `big-orders` gets the promoted property and `audit`, on the same port without a transform, does not.
- c4: one record in, several out (`unwind`), in order.
- c4: a transform that fails on a record fails the component, with the port and the transform in the cause.
- t1: an unknown kind, a refused `config`, a port that the kind does not have, `buffer` at an IN port: each
  refused with its place.
- g6: a definition that changes the transforms of a port makes the component begin again.
Tests of the runner alone go in `graph-runner/tests/runner/`. Also make the example of 4.4 one of the page
examples that `python3 lib/spec/overhaul/page_examples.py` compiles, if it is not.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label pt1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/pt1/`. Run only the tests that
  your change can reach while you work. If a run's wall time is more than three times its processor time and
  no test in it waits on its own limit, tell `main` at once.
- Never `cargo clippy --all-features` (the bundled jq build is flaky). Do not install anything. No `sudo`.
- No panics in library code, every `unsafe` with `// SAFETY:` (root `AGENTS.md`). `make check-code-names` words:
  no "native", "legacy", "ordinary" in code; no "sink", "consumer", "computation" in identifiers.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner -p drasi-contracts
  -p drasi-scripted-components -p drasi-middleware --no-fail-fast` (take the numbers before you start from one
  run of the same command), `cargo clippy --locked -p drasi-lib -p drasi-graph-runner -p drasi-contracts
  --all-targets -- -D warnings`, `cargo fmt -- --check` for the crates you changed, `cargo test --locked --doc`
  for them, `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `cargo xtask check-publish-cycles` or `make check-publish-cycles` (say which worked).
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people. Correct in
  `lib/AGENTS.md`, `components/AGENTS.md` and the root `AGENTS.md` only the sentences that this step makes untrue
  (for example "DrasiLib has no middleware features").

## Report (final message, at most 25 lines)

What a user writes and what a component author sees now, in four lines. Each test list item: done or not. What
the old `transactional-middleware` and `transaction` components still do that a port with transforms does
not (this decides whether they can be deleted next). Three lists for the merge: changed, added, deleted. The
summary line of each final run. Say plainly what you could not confirm.

Budget: 240 minutes. Send `main` one line when the design note is out, and one after each of: the written
form, the OUT port, the IN port.
