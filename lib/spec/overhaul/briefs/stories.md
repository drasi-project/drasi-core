# Step 8.1: the tutorial stories as tests through the public API

YOUR TREE IS A COPY: `<work>/.overhaul/trees/st/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/s5/drasi-core/target`
(a warm folder that nobody else uses now). Another engineer changes `lib/src` in the main tree at the same
time, and the primary merges your files later. So:

- **You write NEW files only**: tests under `lib/tests/management/stories/` with one `mod stories;` line in
  `lib/tests/management/main.rs`, the definitions under `lib/tests/fixtures/stories/`, and helpers in a file of
  your own under `lib/tests/management/stories/`. You change no line of `lib/src`, of another crate, or of an
  existing test or helper. If a helper lacks something, write your own beside your tests.
- **A story that DrasiLib does not do right is a finding, not a task.** Keep the smallest failing test with
  `#[ignore = "finding <n>: <one line>"]` and go on with the next story. Do not repair the library.

## Why this step

The owner reviews DrasiLib before any plugin is moved. He wants to see the graph work with test components on
real graphs, and he wants to judge the API and the written form of a definition. These tests are what he will
read. So each test reads as a host program would be written: the definition as a file in the written form, the
calls of the public API, and nothing below `DrasiLib`.

## Read first

Root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md`; `lib/spec/background/tutorial-stories.md` (the 17
stories: your list); `lib/spec/tutorial_graphs.qnt` (the graphs); `lib/spec/overhaul/call-sites.md` (the agreed
API and the written form: use exactly these); `lib/spec/rules/computation-graph.md` and
`lib/spec/rules/drasilib-as-a-unit.md` for what each story must show; the tests
`lib/tests/management/{new_data_path,real_query,starting_data,running_changes,failures_and_ends,settled,stores,flow_at_a_component}.rs`
and their helpers (how a test builds a graph today, waits for `settled(revision)` and reads what arrived);
`components/scripted/` (the scripted source, continuous model, reaction and bootstrap provider);
`lib/src/application/` (the program's input, the program's reaction `on_change`, the results view).

## What to build

One test file for each tutorial (Getting Started, Curbside Pickup, High Risk Containers, Building Comfort,
Trading, and one for the stories that no tutorial has), with a test for each of the 17 stories, named
`story_<n>_<what>`. For each story:

1. **The graph is a definition file in the written form** (`lib/tests/fixtures/stories/<tutorial>/<step>.yaml`),
   with the names of the tutorial (`my-postgres`, `all-messages`, `log-reaction`, …). A source of an outside
   system is the scripted source or the program's input (`Entry::program_input()`); a query is the REAL query
   component (`drasi.continuous-model/query`) with the tutorial's query text where the query engine can run it
   on test data, and where it cannot (a function that needs an outside system), the nearest query that keeps
   the shape of the graph: say which in a comment; a reaction is the scripted reaction, a program's reaction or
   a results view.
2. **The steps of the story are calls of the public API**: a whole definition, a partial one (merge), or a
   shortcut (`add_reaction`, `remove_component`, `update_component`, `start_component`, `stop_component`,
   `set_flow`, …), each followed by `settled(revision)` before data that must arrive is pushed.
3. **The test checks what the story says a user sees**: the rows and changes that arrive (exact values, in
   order where the rules give an order), the state of each component, what needs fixing, and that nothing
   arrives twice or is lost across the change. A story about a restart of the process (8, 10, 12) closes the
   instance and opens a new one on the same stores.
4. **No test passes by trying again**, sleeps for a fixed time, or looks below `DrasiLib`.

Some stories need what DrasiLib does not have yet (the state of a component on disk across a restart of the
process is in memory today; a logged graph is not under the engine). Write the test as the story says it,
mark it `#[ignore = "waits for <what>"]`, and list it. Where the design differs from the tutorial (stories 7,
8, 11, 13) the test follows the DESIGN, as the stories page says.

While you write: note every place where the API or the written form made the test awkward, long or
surprising (a call that needs three lines where one is natural, a key whose name misleads, an error that does
not say what to do, two ways to do one thing). This list is as valuable as the tests.

## Rules of the work

- You change no model, property or rule, and no document outside your new files.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label st-<what> -- <command>`. Keep script files in a folder of your
  own name in the scratch folder. The first build in your tree takes several minutes; a later build of the
  test program after a change of a test file takes about one minute. Run only your tests while you work:
  `cargo nextest run --locked -p drasi-lib --test management stories`. If a run's wall time is more than twice
  its processor time and no test in it waits on its own limit, tell `main` at once with the line.
- Your tests together stay under 30 seconds; each runs 20 times in a row without a failure before you report.
- Once at the end: `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`.

## Report (final message, at most 30 lines)

A table: story, test, result (passes / ignored and what it waits for / finding). The findings, worst first,
each with what a user would see and the rule it breaks. The list of awkward places in the API and the written
form, most painful first, each with the lines as they are and as you would expect them. Every file you
added. The summary line of each final run. Say plainly what you could not confirm.

Budget: 180 minutes. After 90 minutes send `main` one line: stories done, findings so far.
