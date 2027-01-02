# Brief: stage 8, step 1: the stories of a restart, when the process ends at any write

STEP 8.1-logged: the stories 8, 9 and 10 with the real query in a logged graph, in which the process ends at each write,
and what story 7 can be there.

**What step 19 has already, and what is left.** Task 5 of step 19 runs `story_8_…`, `story_9_…` and `story_10_…` over
RocksDB with an orderly end, and has the numbered points 8.1 to 8.5, 9.1, 9.2 and 16.4. They are not here. Two things
are left:

- *The process ends* (8, point 2). The models checked both stories with a crash at any moment (`tutorial-stories.md`,
  "Checked"). In step 19 only a scripted model meets that, and it keeps one number in its state. A real query keeps
  elements, results and timers in indexes, and in a logged graph these are in the log too. No test has a real query in a
  logged graph that crashes (looked for on 2027-01-01).
- *Story 7*, whose test cannot pass any more as it is written.

It waits for the kit (step 18) and for part 3 of step 16b in the checkout. It can run beside step 19: the two share one
file, `getting_started.rs`, and no function of it.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time.
Written on 2027-01-01 by reading: nothing was run. A fault beside your tasks is one line in your report.

**Read first:** the stories 7 to 10 in `lib/spec/background/tutorial-stories.md`; the rules L1, L3, L4, A16 and LG4;
`lib/tests/management/stories/` (`host.rs`, and the three tests above); in `components/test-graph/tests/test_graph/`,
`logged.rs` from `a_crash_at_each_write` on, and `larger.rs` for a real query in the kit.

## The tasks, in this order

1. **A new test program, `components/test-graph/tests/stories/`**, with `main.rs` and one file for the three graphs. The
   definitions are the files of `lib/tests/fixtures/stories/` with `-logged` in their name, read by their path, with one
   change in the text: the store `durable` is of the kind `test.state-store/scripted`. So a story has one definition.
2. **The outside sends again what was not accepted** (A16). A table presents its rows with `present_state_as_of`, as
   `Database` in `host.rs` does, and sends its row `k` with `push_as_of("out", k, row)`. Ok means that the graph has it.
   After an error, when `disk.crashed()` says so, the next process begins (`graph.restart()`), and the table looks whether
   `sent` of its source is one more than it was before the push. If so, the store had the row and nobody heard it. If not,
   the row is sent again. Do not send it again to find out: the graph takes two pushes with the same position, as two parts
   of one commit, so the row would come twice. `location-tracker` is the input of the program and knows no position: its
   row is simply sent again, and the same row twice changes no result.
3. **One helper for the three stories.** It runs the script of a story once without a crash and keeps what came out.
   Then, for each write `n` of it, it runs the script with `crash_at_write(n)`, and with `crash_after_write(n)`. It
   compares at the end, with the story and `n` in the message:
   - each query has the same rows as without a crash (one results view over all queries, added at the end). Columns with
     a time are left out: each new process begins a few milliseconds later;
   - each reaction got the same changes, in the same order at each of its inputs. A record that comes twice has the same
     ID, and comes only right after the crash;
   - every component runs, `needs_fixing` is empty, and no component has loaded again that had finished its load.
4. **The three stories.**

| Test | The script | What only a real query shows |
|---|---|---|
| `story_8_the_server_ends_at_any_write` | Getting Started: the four rows load, Brian's place comes, row 5 comes, row 6 comes | the join of two sources, and `message-counts`, which counts |
| `story_9_the_server_ends_at_any_write` | Building Comfort: 13 rows load, two rooms break, one is fixed | averages over a chain of queries |
| `story_10_the_server_ends_while_a_timer_is_pending` | Curbside Pickup, with the reaction `alerts` on `delay`: a driver waits, `graph.advance` passes the one second of `delay`, his order gets ready | the timer: the alert comes once, and not before its time |

5. **Story 7** (`lib/tests/management/stories/getting_started.rs`). `story_7_the_whole_graph_moves_to_disk` sends the
   logged definition to an instance with a memory graph. Since 16c-1 that is refused, and the answer names the way out:
   a new instance. So the test does what a host does: the request is refused and nothing changes; then the program ends,
   and begins with `step-8-logged.yaml` and a new configuration. Every query loads again (7.2) and begins a new epoch
   (7.3), and the next restart goes on. Its `#[ignore]` goes, also when step 19 has given it another reason meanwhile:
   it is the last of the four.

When a test takes more than 60 seconds, take every second write, and say so in the test.

## What is not in this step

- The other stories in a logged graph. Their text says nothing of a log, and the plan does not ask for them.
- A store that fails (16c, part 2), random runs (the one step of random runs at stage 8), and a process that really ends
  with its configuration on disk (stage 10).
- A repair. A test that finds a fault of DrasiLib is not made softer: make its script as short as you can, keep it with
  `#[ignore = "..."]` and the fault in words, and go on. The primary decides.

## Done means

fmt; clippy of `drasi-test-graph` and `drasi-lib` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
all tests of `drasi-test-graph`, and of `drasi-lib` those of `stories`; `python3 lib/spec/conformance.py` once, 0 known
differences, 0 not allowed; `story_7_…` 50 times with 16 at once (`repeat.py`), and each test of task 4 five times. No
long runs.

90 minutes. Stop then and report where you are; story 10 is the one to leave. The report: for each story how many writes
it has and how long its test takes; each difference between a run with a crash and the one without, with its script;
your decisions; and one line for each thing that you found and left.
