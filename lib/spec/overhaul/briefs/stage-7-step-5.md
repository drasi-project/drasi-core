# Stage 7, step 5: the stored form of the flow, of a record and of its id

YOUR TREE IS A COPY: `<work>/.overhaul/trees/us/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/runner`.
Your name for messages and labels is `s7-5`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `o3` writes in `graph-runner/src/{watch.rs (new), world.rs, side.rs, work.rs, work/load.rs, world/notices.rs, shared.rs, runner.rs}`.
  You write NONE of those files. If you need a type of `world.rs` to be visible to your module, change only its
  visibility (`pub(crate)`) or add a small read-only function beside it, and name each such line in your report.
- `s7-4` writes in `graph-flow/` (a flow that begins from a store with data: it takes the `Stored` that you read back).
- `s7-17` writes in `components/scripted/`; `op-27` deletes the pipes of the older data path in `lib/src`.
You write: `graph-runner/src/stored_form.rs` (new) with `graph-runner/src/stored_form/` for its tests, the line
in `graph-runner/src/lib.rs` that names the module, `graph-runner/src/world/epochs.rs`, `graph-runner/Cargo.toml` if you
must, and `graph-runner/tests/runner/process.rs` for one test.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph keeps every step in ONE store, whole and in order (rules L1 to L6, A14 to A16, C9 of
`lib/spec/rules/computation-graph.md`). Two halves exist and nothing joins them:

- The flow core gives each step out as a value: `Write<P, T>` (`graph-flow/src/stored.rs`; read all of that
  file), and takes the whole graph back as `Stored<P, T>`. Its ids are PLACES: `ComponentId(usize)`, a port
  as a place in a list. They are numbers of one process, and mean nothing in the next one.
- The store takes bytes: `GraphWrite { number, session, changes: Vec<LogChange> }` with `Put`, `Delete`,
  `DeletePrefix` and `Erase` in the parts `LogPart::Flow` and `LogPart::Component(id)`
  (`core-types/src/interface/graph_log.rs`; read ALL of its documentation, it is the contract), with a store
  in memory (`drasi_core::in_memory_index::in_memory_graph_log::InMemoryGraphLogStore`).

Between them there are no bytes and no keys: none for a record of the runner (`Stored` in
`graph-runner/src/world.rs`: the id, the changes, the position in the log of the outside system), none for
the id of a record (`RecordId`, `components/contracts/src/contract/record.rs`: a chain of component, port,
epoch and number back to the change of the source, C9), none for the rows of the flow. This step makes them.
It is pure: functions from values to bytes and back, with no store call, no task and no lock. The runner
uses them in the next step (it takes the writes of the flow in order and stores them).

Read first: the root `AGENTS.md`; the two files named above; `graph-runner/src/world.rs` (the types `Stored`,
`Node`, `World`; read, do not change); `graph-runner/src/world/epochs.rs`; the written forms of a change in
`components/contracts/src/contract/data.rs` (the head comment of `Change`: in the state of a component each
value keeps its type, everywhere else it is plain JSON; you need the form that keeps the type);
`<work>/.overhaul/surveys/stage-7.md`, sections 2.5, 2.7, 3.1 and 5.9; the report of the engineer of the
store interface: `<work>/.overhaul/scratch/s7-2/call-site.md`; choice 52 of `lib/spec/overhaul/choices.md`.

## First, one repair (a test that fails first)

`Epochs::of_output(epoch, n)` and `Epochs::of_load(load, n)` (`world/epochs.rs`) both make a position from
`before_the_first + count`. The id of an output record is (component, OUT port name, that position); the id
of a record of starting data is (reader, IN port name, that position) (`World::record_of_starting_data`,
`world/load.rs`). A component may declare an IN port and an OUT port with one name. Then a load whose number
equals the count of the epoch gives two different records ONE id (C9 broken). This is read from the code
and not shown. Write `c9_a_record_of_starting_data_and_an_output_record_never_have_one_id` in
`graph-runner/tests/runner/process.rs` (or as a unit test, if no test through the runner can reach equal
numbers); if it fails, repair it in `epochs.rs` only: the numbers of loads and of epochs come from two sets
that never meet (even and odd, for example), and the first number of a process is spaced so that two
processes of a memory graph still never meet (choice 52: today it is the Graph Time in milliseconds at
which the runner was made; say what it is after your change, `main` corrects the choice). If the test
cannot fail (say exactly why), change nothing and report it.

## What to build (`graph-runner/src/stored_form.rs`, `pub(crate)`)

1. **Keys with lasting ids.** Every key of `LogPart::Flow` names a component by its lasting `ComponentId`
   (`drasi_core_types::ComponentId`) and a port by its NAME, never by a place. The caller gives the map
   between places and lasting names (a small trait or two closures; the world has it: `Node::id`, the ports
   of a node, `in_ports`). Each key is made of its parts with their lengths, so that two different ids are
   never one key and none is the beginning of another (a fault of exactly this kind was just found in the
   RocksDB store: the element "1x" of `orders` was read as the element "x" of `orders1`). The rows:
   the graph (the version of the form, the Graph Time, the first epoch number of this graph, the count of
   loads); one component (`StoredComponent`); the epoch of a component that left (`Stored::epochs`); one
   buffer (its size and base) and one row for EACH record of it, keyed so that the raw byte order of the
   keys is the order of the buffer (epoch, then number, big-endian); the position of one reader at one input
   (`StoredReading`); the caller's part of one component (`Part<T>`).
2. **A write to bytes.** From a `Write<Stored, T>` of the flow and the number that the caller gives (the
   numbers of the store go on after a restart and those of the flow do not: the runner counts from
   `stored_through()`) to a `GraphWrite`. `removed_components` drops every row of the component and keeps its
   epoch, and erases its own part (`LogChange::Erase`) in the same write; `removed_readings` drops the
   position; a buffer that begins again drops its records; a base that moved drops the records that left.
   The caller's part is bytes here (`T` is bytes, or a trait with two functions: choose the smaller); the
   step that puts the state and the index of a component into a write decides what is in it.
   The store has `Delete` of one key and `DeletePrefix`, and no delete of a range. Do NOT change the store
   interface. If a base that moves costs one `Delete` for each record, say what a range would save, in
   numbers.
3. **Bytes to the whole graph.** From all rows of `LogPart::Flow` (an iterator of key and value, as `scan`
   gives them in pages) and the map of the definition as it is now, to a `Stored<Stored, T>` in the places
   of the new process, and beside it what the definition does not have: the rows of each component and
   each connection that the store has and the map lacks, by their lasting ids. You decide nothing about
   them: `s7-4` builds how the flow takes them, and the runner joins the two.
4. **A record.** Its id as the whole chain; its changes in the written form that keeps each type; the
   position in the log of the outside; and what `Record<P>` of the flow has beside the payload. A record is
   stored ONCE, in the buffer of its OUT port; a reader has a position and never a copy (the owner's rule:
   zero copy). A version number is the first thing in every value. A version that this code does not know
   is an error that names both versions, never a guess. There are no users yet, so there is no migration:
   one version, refused when it is another.
   The encoding: measure before you choose. JSON is what a `Change` has today and `serde_json` is the only
   serializer of this crate; `rmp-serde` and `bincode` are in the workspace already (`core-types`). For a
   record of one change with ten properties, and for a chain of 1, 3 and 10 links: bytes and nanoseconds to
   write and to read, for JSON and for one binary form. Choose by the numbers and give them. No crate that
   is not in `Cargo.lock` already.
5. **The first epoch number comes back from the store.** In a logged graph a crash begins no epoch, and a
   record that is made again has its OLD id (A16). `Epochs::new(made_at)` takes the time of this process,
   which is right for a memory graph only. Give `Epochs` a second constructor from the stored numbers (the
   first epoch number, the count of loads) and what it must give to be stored; the world does not call it
   yet. Test: the same stored numbers give the same ids in two processes.

## Tests (unit tests in `graph-runner/src/stored_form/tests.rs`)

- Every row and a record go to bytes and back unchanged, over many generated values: typed values of every
  kind that a change can hold, no change, a long chain, a notice, a record of starting data.
- The raw order of the record keys of a buffer is the order of its numbers, across an epoch too.
- Two ids of which one is the beginning of the other, and ids with every byte value, are different keys.
- A version that is not known is refused, with both versions in the text.
- **The one that matters most:** run a small logged flow (`GraphFlow::logged` of `drasi-graph-flow`, five
  components, pushes, steps, a component that leaves, a buffer that begins again, a base that moves; `ahead`
  0 and 2), give each `Write` to the store in memory through your form, and after EVERY write read all rows
  back: the `Stored` that you read is equal to the one that `Stored::apply` makes from the same writes. Then
  the same with the map of a new process in which the places have another order.
- `a16_a_record_has_the_same_id_in_a_new_process` and `c9_two_different_records_never_have_one_id` (the names
  count for `rule_tests.py`).

Nothing in `lib/`, `graph-flow/`, `components/`. No clock, task or lock in the new module.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-5-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-5/`. While you work use `cargo check --locked -p drasi-graph-runner --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -- --check`,
  `cargo check --locked -p drasi-lib --tests` (drasi-lib uses the runner), `python3 lib/spec/overhaul/rule_tests.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The repair: the failing output before, or why the test cannot fail; the first number of a process now. The layout of the keys, one line for each row. The numbers of the encodings and your choice. What a range delete would save. The two functions as the runner will call them, each in one line. What the next step must put into the caller's part. Each line of `world.rs` that you changed. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 210 minutes.
