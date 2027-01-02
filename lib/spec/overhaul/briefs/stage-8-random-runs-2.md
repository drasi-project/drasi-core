# Stage 8, the last random runs before Gate A: a logged graph, all-or-nothing, and how a change stops

STEP 8-random-2: the random scripts of `components/test-graph/tests/random_runs/` also run on a logged graph whose
process ends at any moment, send all-or-nothing changes, and say how a change stops components.

Tests only. It is one step of three points in a fixed order, and it can stop after each of them:

| Point | Minutes | Needs before it |
|---|---|---|
| 1. A logged graph, and the process ends | 80 | the kit (stage 7, step 18); the parts 3 to 5 of 16b; part 2 of 16c, which changes what an instance does whose store is gone; step 19, with its crash runs green; the runs with snapshots without their `#[ignore]` (8.2-name, task 6) |
| 2. All-or-nothing changes | 60 | `plan-8-2-put-back.md` |
| 3. `.drain_then_stop()` and `.stop_at_once()` | 25 | `decision-109-code.md`, parts 2 and 3 |
| "Done means" and the report | 15 | |

Point 1 is first because no random run has ever met a logged graph, and the plan asks for it by name (8.2). Point 2 is
code that only tests of single cases have met with data. Point 3 costs least, and its words stand on the requests of
point 2. When something that a point needs is not there, stop before that point and report.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time. You
change files under `components/test-graph/tests/random_runs/` and nothing else. If the kit or `lib/` needs a change, name
the line and stop.

Written on 2027-01-01, 18:00, by reading: nothing was built or run. The kit was read in `files/718-final/`.

**Read first:** all files of the test program; `logged` and `restart` in the kit, and the words of its store
(`components/scripted/src/script.rs`, from `fail_write` on); L1 to L6, LG1 to LG6, A15, A16, C5, C6, G6, G9 and S5 in
`lib/spec/rules/computation-graph.md`; 5, 20, 22, 33, 34, 52 to 59 and 62 in `drasilib-as-a-unit.md` ("unit" below). The
example is `orders` -> `big-orders` -> `email`, and the log is in `disk`.

## What holds for all three points

- **The old scripts stay, line for line.** A new run takes the script of the same seed with snapshots
  (`script(graph, seed, 60, Words::Snapshots)`) and puts something around its lines. Each point draws from a `Random` of
  its own, made from the seed and another constant, and draws for every line, used or not. So no old seed changes, and a
  later point moves nothing of an earlier one. The seed 17 of a new run is the seed 17 of the run with snapshots, with more
  in it: when it fails, the old test with that seed says whether the fault needs the new part.
  `the_old_seeds_keep_their_scripts` stays as it is, and `one_seed_gives_one_script` gets the new scripts.
- **Two new families**, one test for each of the seven graphs, from the seed 1:
  `l3_l4_lg5_random_runs_with_crashes_of_<graph>` (logged), and `u5_random_runs_with_all_or_nothing_of_<graph>` (in
  memory, from point 2 on). Point 2 gives all-or-nothing to both, and point 3 gives the words to both.
- **Each new check has one small test that shows that it can fail**, in the form of `checks/can_fail.rs`: the same lines
  on the example, once as they are and once through a `Lens` that makes one thing wrong. A check without one is not done.
- **A fault of the graph** is not repaired, and nobody searches for its cause. Give it 10 minutes: is the kit wrong or the
  graph, and by which rule? Its shortest script goes into the report. If a state shows it without doubt, the script ends
  there as `finding <n>`, from 37 on, with a limit in `known`. If not, the test gets `#[ignore = "<the fault in words>"]`.
  Never choose a seed or a number of scripts because it passes. When more than 1 script in 5 ends at a known finding, stop.
  The findings 32 and 34 end scripts of the new families too, so each of those tests has limits of its own for them.

## Point 1: a logged graph, and the process ends

**The graph.** `Graph` gets `is_logged`, and a const function makes the logged form of each of the seven, so no signature
changes. The first definition and each full one (`define`) have `graph: {kind: logged, stateStore: disk}` and
`stateStores: {disk: {kind: test.state-store/scripted}}`. That is what `.logged()` writes. But it writes it only into the
first one, and a full definition without it is refused (`not_as_stored` in `definition/compile/whole_graph.rs`).

**The lines**, a new `Line::End`. One comes after a line with a chance of 3, 6 or 10 in 100, which the seed draws:

| Of 8 | The line | What the run does |
|---|---|---|
| 2 | the process ends | `restart()` at once, in the middle of whatever goes on: a clean end |
| 3 | it ends at write n from here | `disk.crash_at_write(n)`: the store does not have that write |
| 3 | it ends after write n from here | `disk.crash_after_write(n)`: the store has it, and nobody heard |

`n` is one of 1, 1, 2, 3, 5, 8, 13, 21. One crash in four gets a second one, 1 to 12 writes after it, which mostly falls
into the start of the next process. The log does not change between two writes, so a crash at a write is one at any moment.

**How the run notices it.** `at_once`, and the loops of `told`, `begins_to_run` and `the_runs_have_ended`, get one wait in
common, which also ends when `disk` has crashed. The waits of the kit (`start`, `settled`) do that already, with an error.
Their `unless_it_crashes` (the kit's `graph.rs`) is the pattern: the answer first, and only the `Ok` of `wait_crash`, which
gives up after 20 s. The run's wait returns a `Finding` with a rule of its own, which goes up through every `?`, and so
does `comes_to_rest` after a crash. After each line, and in `end`, the run asks `crashed()` and goes to the next process.
What the line said in that moment is not judged; what holds of the calls is. `end` begins again from its top after a crash
in it, because a crash that is still armed can come there too.

**The next process** (a new file, `run/process.rs`):

1. Release what is held: else the drain of the old instance waits 5 s.
2. `restart()`, and again while `disk` has crashed. Its error is right only when `needs_fixing` is not empty, or when a
   line of the script let a hook fail.
3. What was asked and not answered. A change was accepted when the revision has moved, and then `accepted` books it. A
   switch is the old or the new one. A push is in the graph when `sent` of its source is one more than before it. Else it
   goes into `not_told` and is sent again (A16), also when the source has begun again and `sent` is 0. Do not send it again
   to find out: the graph takes two pushes with the same position, as two parts of one commit, so the row would come twice
   (`PortLog::require` in `graph-runner`). A save without an answer is forgotten.

| The run remembers | After the end of a process |
|---|---|
| `there`, `settings`, the IDs, the snapshots, `flow` | as they were (LG5) |
| `to_run`, `wanted` | true for each that is there: the code does not keep a stop by a person (unit 6). LG5 says that it is kept, and the owner decides that at Gate A (`status.md`), so it is no finding |
| `slow`, `owe_an_error`, `owe_a_setting`, `have_run` | as they were: they belong to the data (LG2, LG6) |
| `left` | each removal is carried out. Where the check of the records asks for `erased`, this moment counts as the erase (LG3) |
| `since`, `before` | as after `begin`: empty, with the mark after the calls of the start |
| `arms`, `panics`, `commands`, `refused`, the rows outside | as they were: they go by the name and the call, and the kit goes on counting |
| `gate`, `will_wait`, `state_before` | none |
| new | where the calls of each process begin, and how the one before it ended; the revision and `desired` of the last answer; `sent` of the source before each push |

**Two of today's checks would be blind or wrong**, all others stay as they are:

- `each_record_comes_once_and_in_order`: each `Build` and `Start` allows a reader with `bootstrap: none` a new beginning.
  So after every crash a lost record of `discord-alerts` would pass. Those of a new process count for a new epoch only,
  never for a missing number. And after a crash the last record of a reader may come again once. After a clean end none
  may, unless the `stop` before it was an `Abort` (S5, A11, A16).
- `object_of`, `not_disposed` and `each_object_has_one_end` look at the calls of this process only. (The kit's old
  instance calls `stop` and `dispose` also after a crash, because it is a part of the test program.) For a slow reader the
  end of a process is as `Kept`: a new object that keeps the data.

**The new checks:**

| # | What must hold | Rules |
|---|---|---|
| 1 | The configuration and its revision are those of the last answer, or those of the request that got none | LG5, unit 5 |
| 2 | Each accepted push is there. A component that no line has named since the last rest, nor one above it, goes on from its place: `sent` and each `position` are not smaller than at that rest, and it loads no starting data | L3, L4, A16, LG2, LG4 |
| 3 | No failure outlives the process: at the first rest each Failed component has lost its place, or a hook of it has failed since. Each that is to run runs, or has its cause | LG4, LG6, P13 |
| 4 | **In all families, the old ones too.** The records that a scripted model sends in one epoch have each another cause (`RecordId::cause`), and the causes from one sender go up by one. So no record was taken twice, and none was taken without its result: never a half | C6, C9, L1, L4 |
| 5 | A record that comes again is the same one: its id and its rows | A16, S5 |

The other rules of a logged graph: the switch (LG5), the settings, and the rows at the end (B2, B4) have their checks
today, and so has C5: nothing is held back when the Graph Time is past the window. LG1, L5 and L6 have tests in step 19.
At 0 steps behind, L2 says only that one step at most comes again, and A15 shows a host nothing.

## Point 2: all-or-nothing

Part 2 in the tables of `plan-8-2-wider.md` holds ("The lines", "What the run remembers", "The checks that are there", and
"The new checks", 6 to 9), with these changes:

- **Where the words come.** A line that sends a change (`Change`, `Define`, `Apply`) gets `.all_or_nothing(limit)` in one
  of two cases, but not when the next line sends one too: that keeps the group of a return whole. The limit is 3 s in 6 of
  10, else 1, 3 or 20 ms. (Not 60 s: a change that waits for a name would stay open longer than the kit waits for a rest.)
  In 4 of 10 the next `build`, `initialize`, `start`, `stop` or step of one of its components fails. In 3 of 10 a
  withdrawal comes directly after it, in 3 of 10 a second change. A wrapper, `Line::With(how, line)`, leaves every test
  that writes a `Change` as it is.
- **One function says what became of a change**: at its end, after a lost answer, and in a new process. It reads the
  journal after the revision before it (`configuration_changes`). Nothing there: not accepted. One entry: accepted. A
  second one that `reverses` it: put back. `NewInstance` is a right reason only when the process has ended meanwhile (unit
  56).
- **One check more, from the table of the put-back step**: in the moment in which a change has ended as applied, and not
  only at the next rest, each object that it changes has its settings (its row 1). Check 9 allows one thing more: a
  component that had refused a setting, or could not be built, before the change has a new object after the put-back, with
  the settings from before it (rows 2 and 3). Row 4 is that every rest ends.
- A change with another kind or another ID under a name is refused at `<section>.<name>.kind` or `.id`, and opens nothing.
- First repair the kit for the seeds 1422 and 1733 (`plan-8-2-wider.md`, "a repair of the kit"): the long runs meet them.

Left out of that part: a change while a step is held. Single tests have it.

## Point 3: how a change stops

Part 4 of `decision-109-code.md`, in the two new families. A line that sends a change says `.stop_at_once()` in one of
three cases, `.drain_then_stop()` in one of six, else nothing.

| # | What must hold | Rules |
|---|---|---|
| 10 | Each `stop` was told what its change said, `Abort` or `Drain`, also by the put-back. After a failure it was `Abort`, for a person `Drain`. Not judged: a component that two lines since the last rest could have stopped, the join with a window (its drain can reach its limit), and the end of a process | P3, P5, unit 62 |
| 11 | With drain-then-stop, and without a word: a removed component has taken every record that its senders had sent when the change was sent, and the last record that each scripted reader got of it has the last of those as its cause. Not when something of it, above it or after it is armed or switched off | P5, G5, UF6 |
| 12 | `each_record_comes_once_and_in_order` gets stricter: a record comes twice only after a `stop` with `Abort`, a crash, or a command of the switch. Today each `stop` allows it | G4, A11 |

That `.stop_at_once()` on an update loses nothing is check 4. Left out: that it does not wait for a held step, which
`p5_g5_a_removal_with_stop_waits_for_no_step` shows.

## A run that fails, made again

- **The crash is a line**, and its number counts from that line, not from the start of the script. So the seed gives it
  again, and the search for a shorter script can take away the lines before it. `DRASI_RANDOM_LINES` counts the old lines.
  (Take one line more before you cut, because a word looks at the next line.)
- The text of a failure says for each process that ended: in which line, at which write of the store (`disk.writes()`), and
  the ten calls before it. The command under it is the one of today. Keep the form of its first line: `stress.py` reads it.
- **What the seed does not fix** is whose step write 3 is. An even seed runs on one thread, and there it should nearly
  always be the same one. When it does not come again, `stress.py <out> 50 7 <seed> <test>` says how often it does.
- To keep it, write the shortest script as a list of lines (`holds` in `findings.rs`). When the moment matters, hold a step
  or a write there (`hold_step`, `hold_write`) and crash at write 1.

## How many scripts

Measured on 2027-01-01: a script of today costs 0.3 s of processor time, and 4,800 of them took 338 s with seven at once
(05:51). This evening 1,400 took 40 minutes: two at once, each seed twice, on a full machine, where a script lasts 3.4 s.
**So the number at once and the hour count more than the number of scripts.** A logged script costs about 0.8 s. That is a
guess from the tests of the kit, where one end of a process with three components needs about 40 ms: measure it first.

**The normal run.** Each new test takes at most 15 s beside the others.

| Scripts for each graph | Today | With this step |
|---|---|---|
| old words, in eight tests (`b2_b4_a_reaction_has_the_rows_of_its_sources` is one) | 40 | 20 |
| with snapshots | 20 | 10 |
| all-or-nothing, in memory | | 10 |
| logged | | 10 |

That is about 150 s of processor time, as today with the snapshots; the two new families are 80 s of it, 8 s of the ten
processors. The new runs have every old word in them. What must be reached (`TO_REACH`) counts more than this table: where
20 or 10 scripts do not reach it, the number stays higher.

**The long runs, which the primary starts**, for this step and for each later one: one run of each seed, seven at once.

| In this order, seven graphs each | Today | With this step |
|---|---|---|
| logged | | 200 scripts for each graph |
| all-or-nothing, in memory | | 150 |
| with snapshots | 50, twice | 50 |
| old words | 50, twice | 25 |
| the seeds 231, 252, 1249, 1079, 1256 | 300, 60, 100, 20, 20 runs | 50, 20, 20, 10, 10 |

Calculated from the numbers above, that is about 45 minutes on a machine as full as this evening, and 5 to 10 on a free
one. A second run of the same seeds goes, because new seeds find more. These lines begin nothing after 55 minutes, and say
what they left out (bash; tried with stand-ins for both programs: 124 runs, and none after the end):

```sh
# After the head of wide-g4.sh: $F, CARGO_TARGET_DIR with the copied program, and the folder.
export S=lib/spec/overhaul OUT=$F/wide-random-2 END=$(($(date +%s) + 3300)); mkdir -p $OUT
P=$(ls -t $CARGO_TARGET_DIR/debug/deps/random_runs-* | grep -v '\.d$' | head -1)
blocks() { for t in $($P --list | sed -n 's/: test$//p' | grep -E "$1"); do
  for i in $(seq 0 $(($2 - 1))); do echo "$t $((7000 + 25 * i)) 1 25"; done; done; }
one() { if [ "$(date +%s)" -lt "$END" ]; then python3 $S/stress.py "$OUT/$1" "$3" 1 "$2" "$1" 60 "$4"
  else echo "left out: $*"; fi; }; export -f one
{ blocks '^l3_l4_lg5' 8; blocks '^u5_random' 6; blocks '^u8_p5' 2; blocks '^(g7|c5)_.*random_runs' 1
  echo "g7_s3_c2_random_runs_of_curbside_pickup 231 50 1"
  echo "g7_s3_c2_random_runs_of_high_risk_containers 252 20 1"
  echo "g7_s3_c2_random_runs_of_getting_started 1249 20 1"
  echo "g7_c2_random_runs_with_real_queries 1079 10 1"
  echo "g7_c2_random_runs_with_real_queries 1256 10 1"; } | xargs -P 7 -L 1 bash -c 'one "$@"' _
```

After each point you tell the primary, so that he can start the long runs of its family while you go on.

## Not in this step

- A port or a provider that goes, a stop and a start of the instance, other graphs (`later.md`). The stories with a crash
  have a brief of their own (`stage-8-stories-logged.md`).
- `stepsBehind` above 0. The kit's store answers at once, so the graph is never ahead unless a write is held, and the run
  waits for each answer. The crash runs of step 19 have it, with 3.
- A write that fails (`fail_write`): the tests of 16c, part 2.
- C5 in the first moment after a restart. The report of the kit says that a record that waits in the join comes at once in
  the next process, and the rule gives it one window more. At the next rest both are the same, so these runs do not see
  it. It needs a test of its own.

## Done means

fmt; clippy of `drasi-lib` and `drasi-test-graph` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
`python3 lib/spec/conformance.py` once, 0 known differences, 0 not allowed (it judges the new runs too); each new or
changed test that is no random run 50 times with 16 at once (`repeat.py`). The long random runs are the primary's.

180 minutes. Stop then and report where you are. After 80 and after 140 minutes, look whether the next point still fits.
The report: what changed; each new check with its test; how often each new line and each kind of end came; the processor
time of a script of each new family, and the time of each new test; each fault with its rule and its shortest script; your
decisions; and one line for each thing that you found and left.

## Not confirmed

No test was run. By reading only: that `sent` and `position` at a rest are what `disk` has; that a graph of queries and
one with a window run as logged graphs; that the calls of a crashed instance end, or can be left; that `conformance.py`
allows every state change of a new process; the time of a logged script.
