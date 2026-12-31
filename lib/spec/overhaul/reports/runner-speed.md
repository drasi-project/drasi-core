# The speed of the runner (step 5.3 P)

> **Read "Second step" at the end first. It replaces the numbers and verdicts above it where they differ.** Rows of the first report that compared one program with itself (the files of that time are gone, so this is concluded from the speeds, not proven):
> - Fix 3, "nothing at rest", both rows (1 and 4 threads, two sets, v0, v2 and v3). True numbers on 4 threads: v0 36,600, v2 44,700, v3 56,500. The first report has 55,700 to 58,700 for all three.
> - "Case g ... before any change: 58,500 (1 thread) and 55,700 (4 threads)": that program had fixes 1 to 3.
> - The rows for fixes 1 and 2 (v0, v1, v2) and for fix 3 beside 1,000 at rest came from programs that differed: the true programs show the same differences.
> - The two rows "join, window 10 ms" of the first table measure the runner only when no source ran out first (see "Second step", 1).

State on 2026-12-30, 08:30. The baseline and the costs are measured. Seven fixes are in the tree. Fixes 1 to 3 have numbers of their own, and 4 to 7 only a first look at two cases. The final table over all seven is **not taken yet**: see "Left to measure".

## The machine and the load

Apple M5 Pro, 18 processors, macOS, `--release` (LTO, one codegen unit). Other engineers built at the same time, and the scanner of the system (`XprotectService`, `syspolicyd`) used 1 to 3 processors at times. The load average is beside each set. The floor (a plain `tokio` channel) is the check of a set: about 4,600,000 a second on a quiet machine. A set with a floor below 4,000,000 is not used.

The benchmark is `graph-runner/benches/speed/`: `cargo bench -p drasi-graph-runner`, and `-- --locks` to count the takes of the lock.

- Its components do almost nothing, so it measures the runner. They are not the scripted test components, which note every call. Two cases with the scripted ones are there for comparison.
- A source lets no reader fall more than 500 records behind, so no buffer drops a record.
- One round is thrown away, five are measured, one is counted.

## Each case before any change

The middle of 5 runs, load 2.0 at the start and 5.9 at the end. Records a second. "Locks" is the takes of the graph's lock for one record. The floor is 4,825,000 (1 thread) and 4,775,000 (4 threads).

| Case | 1 thread | of the floor | 4 threads | of the floor | Locks | Allocations |
|---|---:|---:|---:|---:|---:|---:|
| a. One hop | 862,000 | 18 % | 701,000 | 15 % | 9.0 | 18 |
| b. Chain of three hops | 364,000 | 7.5 % | 81,500 | 1.7 % | 23.2 | 40 |
| c. 1 reader | 861,000 | 18 % | 649,000 | 14 % | 9.0 | 18 |
| c. 10 readers | 149,000 | 3.1 % | 43,900 | 0.9 % | 63 | 45 |
| c. 100 readers | 14,600 | 0.3 % | 4,260 | 0.09 % | 605 | 315 |
| d. Join of 2, no window | 897,000 | 19 % | 455,000 | 9.5 % | 9.0 | 18 |
| d. Join of 10, no window | 802,000 | 17 % | 370,000 | 7.8 % | 9.0 | 18 |
| d. Join of 2, window 10 ms | 805,000 | 17 % | 461,000 | 9.7 % | 9.1 | 18 |
| d. Join of 10, window 10 ms | 782,000 | 16 % | 369,000 | 7.7 % | 9.3 | 19 |
| e. Chain beside 0 at rest | 380,000 | 7.9 % | 86,200 | 1.8 % | 23.2 | 40 |
| e. Chain beside 1,000 at rest | 373,000 | 7.7 % | 85,100 | 1.8 % | 23.2 | 40 |
| e. Chain beside 10,000 at rest | 366,000 | 7.6 % | 82,000 | 1.7 % | 23.2 | 40 |
| f. Writes one of 10 keys | 492,000 | 10 % | 140,000 | 2.9 % | 16.1 | 34 |
| f. Writes one of 100,000 keys | 438,000 | 9.1 % | 154,000 | 3.2 % | 16.1 | 34 |
| g. Two real queries (2.48 steps a change) | 62,500 | 1.3 % | 38,900 | 0.8 % | 27 to 29 | 308 |
| Hop, scripted components | 774,000 | 16 % | 386,000 | 8.1 % | | |
| Chain, scripted components | 267,000 | 5.5 % | 74,500 | 1.6 % | | |

- One reader with 100 readers beside it: a record is 100 deliveries, so 14,600 records are 1,460,000 deliveries a second.
- The spread was below 5 % of the middle, but for: chain with 4 threads (79,900 to 92,800), 100,000 keys with 4 threads (126,000 to 156,000), one run of "join of 2, window 10 ms" (17,700 on 1 thread, 8,300 on 4 threads). There the join waited its window when a sender lagged. That is the rule (C5) and no cost of the runner.
- Case g was changed later: its source now waits for its reader as in the other cases. With that, before any change: 58,500 (1 thread) and 55,700 (4 threads), load 5.0.

**h. A start with 100,000 rows** while the sender goes on, and 50,000 records that the starting data covers already:

| | 1 thread | 4 threads |
|---|---:|---:|
| Time until it follows, nothing covered | 10 ms | 22 ms |
| Time until it follows, 50,000 covered (it waits for these records first) | 350 ms | 172 ms |
| The longest turn of another source, nothing covered | 2.5 ms | 2.6 ms |
| The same, 50,000 covered | 3.7 ms, worst 3.9 | 7.9 ms, worst 9.6 |
| The same before the load (it sleeps 1 ms between two pushes) | 2.5 ms | 2.5 ms |

**i. Build.** Each call grows with the graph, so a graph of n components costs n times n:

| Components there | `add`, chain | `connect`, chain | `add`, star | `connect`, star |
|---:|---:|---:|---:|---:|
| 100 | 0.010 ms | 0.007 ms | 0.012 ms | 0.009 ms |
| 1,000 | 0.17 ms | 0.13 ms | 0.19 ms | 0.14 ms |
| 5,000 | 0.94 ms | 0.72 ms | 1.08 ms | 0.80 ms |
| 10,000 | 2.60 ms | 1.96 ms | 2.41 ms | 1.74 ms |

In all: 0.15 to 0.19 s for 1,000 and 19 s for 10,000. With objects and starts, 10,000 components at rest took 13 s (they are pairs).

## Where the time goes

Measured with a copy of the runner that times its lock by the place that takes it (one run each, load 4.5 to 4.8; the timing itself costs 20 to 35 %), and with `sample`.

| | Cost | Share |
|---|---|---|
| 1 | **Waiting for the one lock, 4 threads.** A wait was about 1,400 ns for a hold of about 170 ns: a thread that sleeps on the lock is woken by the system, and macOS hands the lock on in turn, so all queue up. | 56 % of the time of the 4 threads in the chain, 68 % with 100 readers, 28 % in the join of 10 |
| 2 | **A commit looked at every component and woke all of them** (`commit_ended` called `settle`): each step of a component with an index store. | beside 1,000 components at rest, two real queries fell from about 56,000 to 3,500 changes a second (1 thread) |
| 3 | **Clock.** Two readings for each take of the lock and each step. | about 30 % of the samples in the chain on 1 thread, after fix 2 |
| 4 | **Wakes under the lock.** A wake of a component on another thread is a call to the system. | 15 % of the time of the chain, about 25 % of the time of two real queries (4 threads, after fix 2) |
| 5 | **Allocations.** 18 for a hop, 6 of them are the change itself. | about 17 % of the samples in the chain on 1 thread |

What does **not** matter: the pass over all components in each millisecond (2 to 5 % with 10,000 at rest); a state of 100,000 keys against 10 (11 % on 1 thread, a deeper tree). No wake a second was measured on its own. **Copies of changes: none.** Every reader in the chain and of 1, 10 and 100 readers got the contents at the same address as the source made them (the benchmark stops if not).

All records that starting data covers were passed over in one hold of the lock: 50,000 records held it for 5.8 to 6.3 ms.

## The seven fixes in the tree

All are inside `graph-runner/src`. No public item, no test and nothing in `graph-flow` changed. Each row has the version that the numbers belong to (`v0` is before any change; the programs are in `.overhaul/scratch/runner-5.3p/speed.v0` to `speed.v7`).

| | Fix | Where | Numbers |
|---|---|---|---|
| 1 (v1) | A thread tries the lock 50 times, a few microseconds, before it sleeps. 200 tries were no better. | `shared.rs` | below |
| 2 (v2) | Fewer takes of the lock: a push 2 and not 3, a step 2 and not 6. | `side.rs`, `work.rs`, `world.rs` | below |
| 3 (v3) | A commit that put nothing off looks at no other component and wakes none. | `world/commit.rs` | below |
| 4 (v4) | After 100 records that the starting data covers, the lock is opened. | `world.rs`, `work.rs` | its own case is not measured yet |
| 5 (v5) | The wakes come after the lock is open. It costs one allocation more for each hop. | `world.rs`, `shared.rs` | first look below |
| 6 (v6) | A step that never waits is done without a watcher beside it. | `work.rs` | first look below |
| 7 (v7) | The clock of the system is read once in a millisecond of the runtime's clock. The clock of a host is read as before. | `shared.rs` | first look below |

**Fixes 1 and 2**, 3 runs each. Load 3.6 to 4.3 for v0 and v1, 3.5 to 4.5 for v2. 4 threads:

| Case | v0 | v1 | v2 | v2 against v0 |
|---|---:|---:|---:|---:|
| One hop | 631,000 | 639,000 | 747,000 | 1.2 |
| Chain of three hops | 78,000 | 168,000 | 226,000 | 2.9 |
| 1 reader | 667,000 | 625,000 | 666,000 | 1.0 |
| 10 readers | 44,500 | 80,100 | 99,200 | 2.2 |
| 100 readers | 4,670 | 8,100 | 16,200 | 3.5 |
| Join of 2 | 480,000 | 507,000 | 607,000 | 1.3 |
| Join of 10 | 390,000 | not kept | 530,000 | 1.4 |
| Writes one of 10 keys | 140,000 (first table) | not taken | 337,000 | 2.4 |

1 thread (v0 from the first table; fix 1 has no part there):

| Case | v0 | v2 | v2 against v0 | Locks before and after |
|---|---:|---:|---:|---|
| One hop | 862,000 | 1,008,000 | 1.2 | 9.0 and 4.0 |
| Chain of three hops | 364,000 | 496,000 | 1.4 | 23.2 and 8.1 |
| 10 readers | 149,000 | 220,000 | 1.5 | 63 and 22 |
| 100 readers | 14,600 | 21,500 | 1.5 | 605 and 204 |
| Join of 2 | 897,000 | 1,177,000 | 1.3 | 9.0 and 4.0 |
| Join of 10 | 802,000 | 985,000 | 1.2 | 9.0 and 4.0 |
| Writes one of 10 keys | 492,000 | 614,000 | 1.2 | 16.1 and 6.1 |

**Fix 3**, two real queries, changes a second, 3 runs:

| | v0 | v2 | v3 |
|---|---:|---:|---:|
| beside 1,000 at rest, 1 thread (load 4 to 7) | not taken | 3,540 | 43,200 |
| beside 1,000 at rest, 4 threads (load 4 to 7) | not taken | 4,040 | 45,500 |
| nothing at rest, 1 thread, two sets (load 4.4 to 5.3) | 58,500 and 61,100 | 60,800 and 59,900 | 60,000 and 55,100 |
| nothing at rest, 4 threads, two sets | 55,700 and 59,300 | 58,700 and 56,500 | 58,600 and 52,300 |

- Beside 1,000 components fix 3 is 11 to 12 times faster. These two rows were taken before the source of case g waited for its reader.
- With nothing at rest one set shows no difference and the other shows v3 8 % slower. Two earlier sets on 1 thread, with the source that did not wait, showed it 9 % and 19 % slower. So a small loss in a small graph is possible, and it is **not settled**.
- Fixes 1 and 2 give two real queries nothing that the numbers show: the query itself is nearly all of the time.

**Fixes 4 to 7, a first look**, two sets of 3 runs, load 5.9 to 8.2. The machine was too busy for a verdict: the floor of v5 was 3,900,000 and 3,700,000, so its two rows do not count, and the two sets of one version differ by up to a third.

| | Chain, 1 thread | Chain, 4 threads | Hop, 1 thread | Hop, 4 threads |
|---|---:|---:|---:|---:|
| v3 | 522,000 and 506,000 | 232,000 and 237,000 | 1,112,000 and 1,111,000 | 819,000 and 708,000 |
| v4 | 524,000 and 387,000 | 222,000 and 183,000 | 1,125,000 and 879,000 | 732,000 and 618,000 |
| v5 (does not count) | 498,000 and 379,000 | 229,000 and 146,000 | 1,066,000 and 848,000 | 717,000 and 486,000 |
| v6 | 507,000 and 483,000 | 244,000 and 254,000 | 1,112,000 and 997,000 | 704,000 and 644,000 |
| v7 | 557,000 and 545,000 | 258,000 and 274,000 | 1,253,000 and 1,199,000 | 930,000 and 614,000 |

What it suggests: all of 4 to 7 together are better than v3 in the chain (about 7 % on 1 thread, 13 % on 4), most of it from fix 7. Fixes 5 and 6 have shown no gain of their own yet.

### What the reviewer of these fixes must know

- **Fix 7 is the nearest to a change of behaviour.** When the clock of the system jumps, the Graph Time follows up to 1 ms later than before. With a clock of the runtime that stands still, each look reads the clock of the system, as before. If that 1 ms is not wanted, take out only `Outside::System` in `shared.rs`.
- Fix 6: when another thread takes the record back in the moment between the take of a record and the first call of its step, the step now begins. Its result is refused as before.
- Fix 2: the ports are looked up once for all steps of one work, and not at each push of a step.

## What was not changed, and why

1. **One lock for the graph** (a design change, for the owner). After fixes 1 and 2 the chain does 226,000 records on 4 threads and 496,000 on 1. Two real queries give about the same on 4 threads (58,700) as on 1 (60,800). So more threads gave these cases nothing. How much of that is the lock was measured for the runner's own cases and not for the real queries: a chain in which one query does most of the work can gain little in any design.
   - For it: a lock for each component, or for each OUT port with its readers, would let steps of components that are not connected go on side by side. That is where the 56 to 68 % of waiting was before the fixes.
   - The risk: the flow core is one state machine that follows the models step for step, and its rules look at several components in one moment (S1 a sender ceases, B4 a place and a state together, G9 a lost place). With several locks each of these needs an order of locks, and the replays of the models no longer show that the code is right.
   - A smaller step: measure again after all seven fixes. They were written to shorten the time that the lock is held, which is the limit now.
2. **`add` and `connect` build the graph of the flow anew.** 19 s for 10,000 components, 0.15 s for 1,000. A change of `Graph` in `graph-flow` with a test that compares old and new is possible. Not done: no graph of that size is known, and there was no time.
3. **Allocations.** Most come from the contract: a boxed future for each push and step, and the name of the port as a new text. The contract is not in this step.

## Checks of the tree with all seven fixes

- `cargo nextest run --locked --offline -p drasi-graph-runner -p drasi-graph-flow`: `391 tests run: 391 passed, 0 skipped`
- `cargo clippy --locked --offline -p drasi-graph-runner -p drasi-graph-flow --all-targets -- -D warnings`: exit 0
- `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -- --check`: exit 0
- `make check-code-names`: 1 line `OK`

## Left to measure

`S=<work>/.overhaul/scratch/runner-5.3p`. The programs `$S/speed.v0` to `$S/speed.v7` are built from one frozen copy of the repository, so only `graph-runner/src` differs between them. Start each once with the argument `zzz` and throw that away. A set counts only when its floor is near 4,600,000.

| Missing | Command |
|---|---|
| The final table: every case, before and after all seven | `$S/speed.v0` and `$S/speed.v7` (about 7 minutes each, or less) |
| The takes of the lock after all seven | `$S/speed.v7 --runs 1 --locks` |
| Fix 4: the longest turn of another source | `zsh $S/ab.sh v3 v4 -- "50000 covered"` |
| Fix 5 | `zsh $S/ab.sh v4 v5 -- "hop," chain readers "window 0" real` |
| Fix 6 | `zsh $S/ab.sh v5 v6 -- "hop," chain readers "window 0" real` |
| Fix 7 | `zsh $S/ab.sh v6 v7 -- "hop," chain readers "window 0" real` |
| Fix 3 beside 1,000 at rest against the state before any change | `zsh $S/ab.sh v0 v3 v7 -- "real queries"` |
| Fixes 1 and 2 on every case, side by side | `zsh $S/ab.sh v0 v1 v2 -- "hop," chain readers join keys real` |

`ab.sh` runs the versions in turn, twice, with the floor beside them. A fix of 4 to 7 that gives no clear gain should go out again: `$S/graph-runner.v3` to `$S/graph-runner.v7` have the sources after each fix.

## Final numbers (after the scanner fix)

Taken by `speed-numbers`, 2026-12-30, 08:40 to 09:38. No code was changed or built. The raw outputs are in `.overhaul/scratch/runner-5.3p/final/`.

### Read this first: `speed.v0` is not the state before the fixes

- `speed.v0`, `speed.v1`, `speed.v2` and `speed.v3` are **the same file, byte for byte** (`cksum` 2185400528). All four contain fixes 1 to 3: the program takes the lock 4.0 times for a hop (before the fixes: 9.0) and does 41,800 changes a second beside 1,000 components at rest. The likely cause: the source folders for v0 to v3 have file times older than the build before them, so cargo built nothing new. `speed.v4` to `speed.v7` differ from each other, and their sources are newer than the build before each.
- So "before" here is **`speed.base`**, the program of the first table (built 07:42). It takes the lock 9.03 times for a hop and 23.2 times for the chain, as in that table.
- `speed.base` has the older form of case g (two real queries): its source does not wait for its reader. **Case g has no valid "before".**
- Any earlier row of this report that compared these files v0 to v3 with each other compared one program with itself. I cannot tell which rows those are. The two sets of fix 3 "with nothing at rest" may be among them.

### How the takes were made

- Each take is 3 runs of each case, with the floor first. Versions in turn, two takes each. The table gives the mean of the two middles, and the slowest and fastest of all runs.
- Another engineer built during much of the time. A take counts only if both floors are 4,200,000 or more and on average at most 1.5 compilers ran beside it. The rule looks at the floor and the compilers, never at the result of a case. It was made stricter once, at 09:12, after v6 and v7 had floors of 2,300,000 to 3,850,000 with no compiler running; all earlier takes were judged again by it. The refused takes are kept as `*.noisy.txt`.
- **Load.** The first takes of the hop, the chain and some of the reader cases began at a load of 6 to 12, left over from a build that had just ended. By the rule "load above 6" they are noisy. Their floors were good, so they are used. The second takes had a load of 2.6 to 6.1, and they alone give the same verdicts, but for the one place named under fix 5.

### The final table

Records a second. The floor in these takes: 4,430,000 to 4,670,000 (1 thread) and 4,540,000 to 4,920,000 (4 threads).

| Case | Threads | Before (`base`) | After all seven (`v7`) | After / before | After, of the floor |
|---|---:|---:|---:|---:|---:|
| One hop | 1 | 850,000 (822,000 to 871,000) | 1,230,000 (1,189,000 to 1,303,000) | 1.45 | 27 % |
| | 4 | 698,000 (665,000 to 741,000) | 785,000 (654,000 to 910,000) | 1.12, inside the spread | 17 % |
| Chain of three hops | 1 | 364,000 (352,000 to 377,000) | 551,000 (525,000 to 581,000) | 1.51 | 12 % |
| | 4 | 90,000 (81,300 to 97,400) | 268,000 (251,000 to 282,000) | 2.98 | 5.7 % |
| 1 reader | 1 | 821,000 (791,000 to 861,000) | 1,178,000 (1,123,000 to 1,229,000) | 1.43 | 25 % |
| | 4 | 631,000 (587,000 to 667,000) | 815,000 (788,000 to 848,000) | 1.29 | 17 % |
| 10 readers | 1 | 156,000 (154,000 to 157,000) | 254,000 (248,000 to 261,000) | 1.63 | 5.5 % |
| | 4 | 47,300 (46,200 to 50,200) | 151,000 (142,000 to 159,000) | 3.19 | 3.2 % |
| 100 readers | 1 | 15,400 (15,000 to 15,500) | 24,300 (24,000 to 24,900) | 1.58 | 0.5 % |
| | 4 | 6,170 (4,640 to 7,910) | 17,600 (16,100 to 18,900) | 2.85 | 0.4 % |
| Join of 2, no window | 1 | 850,000 (806,000 to 890,000) | 1,244,000 (1,198,000 to 1,292,000) | 1.46 | 27 % |
| | 4 | 459,000 (443,000 to 467,000) | 738,000 (702,000 to 767,000) | 1.61 | 16 % |
| Join of 10, no window | 1 | 768,000 (736,000 to 799,000) | 1,054,000 (1,018,000 to 1,103,000) | 1.37 | 23 % |
| | 4 | 362,000 (356,000 to 375,000) | 653,000 (623,000 to 700,000) | 1.80 | 14 % |
| Writes one of 10 keys | 1 | 456,000 (438,000 to 473,000) | 658,000 (616,000 to 685,000) | 1.44 | 14 % |
| | 4 | 146,000 (141,000 to 153,000) | 346,000 (337,000 to 357,000) | 2.36 | 7.4 % |
| Writes one of 100,000 keys | 1 | 441,000 (421,000 to 457,000) | 628,000 (604,000 to 657,000) | 1.42 | 14 % |
| | 4 | 144,000 (140,000 to 146,000) | 342,000 (328,000 to 355,000) | 2.38 | 7.3 % |
| Chain beside 1,000 at rest (**one take**) | 1 | 336,000 | 497,000 | 1.48 | 12 % |
| | 4 | 81,600 | 256,000 | 3.14 | 6.0 % |
| Two real queries | 1 | no valid number | 62,800 (61,200 to 63,900) | | 1.4 % |
| | 4 | no valid number | 63,100 (61,500 to 65,600) | | 1.4 % |

`base` with its other source gave 62,800 (1 thread) and 38,700 (4 threads) in case g. Do not read the second as a gain of 1.6: the benchmark differs.

### More threads, after all seven fixes

| Case | 4 threads / 1 thread, before | After |
|---|---:|---:|
| One hop | 0.82 | 0.64 |
| Chain of three hops | 0.25 | 0.49 |
| 10 readers | 0.30 | 0.59 |
| 100 readers | 0.40 | 0.72 |
| Join of 2 / of 10 | 0.54 / 0.47 | 0.59 / 0.62 |
| Writes one of 10 keys | 0.32 | 0.53 |
| Two real queries | no valid number | 1.01 |

More threads **help no case**. They hurt every case of the runner's own and make no difference to two real queries. The fixes made the loss smaller, but for the single hop. How much of the rest is the wait for the one lock and how much is the wake of another thread was **not** measured after the fixes.

### The takes of the lock after all seven (for one record; 1 and 4 threads)

| Case | Before | After |
|---|---:|---:|
| One hop, 1 reader | 9.0 | 4.0 and 4.0 |
| Chain of three hops | 23.2 | 8.1 and 8.1 |
| 10 readers | 63 | 22.2 and 22.6 |
| 100 readers | 605 | 203 and 204 |
| Join of 2, join of 10 | 9.0 | 4.0 and 4.0 |
| Writes one of 10 or 100,000 keys | 16.1 | 6.1 and 6.0 |
| Two real queries | 27 to 29 (older source) | 13.4 and 13.6 |

This was one run while a build ran. The counts agree with those of a quiet moment for the hop, the chain and 100 readers.

### The seven fixes

| Fix | Verdict | Numbers |
|---|---|---|
| 1. Tries before it sleeps | **Gain in the chain, loss in the hop**, 4 threads | `base` to `speed.spin50`: chain 90,000 to 158,000; hop 698,000 to 559,000 (no overlap). That `spin50` is fix 1 alone I take from its name and the text above; its source is not kept. |
| 2. Fewer takes of the lock | **Clear gain** | `spin50` to `v3`: hop 832,000 to 1,105,000 (1 thread) and 559,000 to 792,000 (4); chain 356,000 to 509,000 and 158,000 to 232,000. Fix 3 is in `v3` too, but these cases have no index store, so it should have no part. |
| 3. A commit wakes no other | **Large gain in a large graph; loss in a small one not measurable** | See below. |
| 4. Opens the lock after 100 covered records | **No clear gain** | See below. |
| 5. Wakes after the lock is open | **Loss** | `v4` to `v5`: hop, 1 thread, 1,121,000 to 1,049,000 (-6 %); chain, 1 thread, 511,000 to 481,000 (-6 %); hop, 4 threads, 738,000 to 668,000 (-10 %): no overlap in these three. 100 readers, 4 threads, -7 %. Chain, 4 threads: worse in take 1, slightly better in take 2. 10 readers and two real queries: no difference. A gain in no case. |
| 6. No watcher for a step that never waits | **Clear gain over v5** | `v5` to `v6`: hop +5 % (1 thread) and +21 % (4); chain +7 % and +14 %, no overlap. No clear loss. But `v6` is about equal to `v4`: fix 6 wins back what fix 5 loses. |
| 7. The clock once a millisecond | **Clear gain** | `v6` to `v7`: hop, 1 thread, +11 %; 10 readers, 1 thread, +11 %; 100 readers, 1 thread, +7 %; chain, 4 threads, +11 %: no overlap. Chain, 1 thread, +7 % (the spreads touch). Hop, 10 and 100 readers on 4 threads: inside the spread. No clear loss. |

**Fix 3.** Beside 1,000 components at rest, two real queries now do 41,800 and 43,700 (`v3`) and 42,900 and 44,800 (`v7`) changes a second on 1 and 4 threads (one run each, beside a build). The number without fix 3 (3,540 and 4,040) is from the earlier table: no program that is left has this case without fix 3. So "11 to 12 times" holds only as far as that earlier number does. For the same reason the **loss in a small graph cannot be measured now**. It needs a true `v2`.

**Fix 4.** Its own case, 50,000 records covered, two takes, 4 threads. The longest turn of another source, middle / worst:

| | Take 1 | Take 2 | Follows after (100,000 rows, mean) |
|---|---|---|---:|
| `base` | 2.90 / 8.30 ms | 8.05 / 9.42 ms | 141 ms |
| `v3` | 3.08 / 8.46 ms | 2.52 / 2.64 ms | 141 ms |
| `v4` | 2.92 / 3.04 ms | 2.63 / 2.89 ms | 166 ms |
| `v7` | 3.09 / 8.15 ms | 2.79 / 3.12 ms | 171 ms |

The worst turn of `v4` was low in both takes, but `v3` was as low in one and `v7` was high in one. With 1 thread there is no difference (worst 3.7 to 4.6 ms in all). The time until it follows may be longer; the spreads overlap widely.

**Which I would take out: fix 5.** It costs 6 to 10 % in the hop and in the chain on 1 thread, one allocation for each hop, and it gained in no case. One caution: 6 and 7 were measured only on top of 5. Nobody has measured all but 5, so measure that before it goes. Fix 4 has shown no clear gain either; its reason is a bound on how long the lock is held, and that is a decision and not a speed.

### Noisy or not measured

- **v6 with 10 and 100 readers on 4 threads: noisy.** Its floor was 11 % below that of `base` (18 % in take 2). No verdict rests on it.
- **v5, hop and chain, 4 threads, take 2:** its floor was about 10 % below that of `v4` and `v7`. The verdict on fix 5 rests on 1 thread first.
- In take 1 of the hop and the chain the floors of the versions differ by up to 12 %.
- **Join with a window of 10 ms: not measured.** With `speed.v0` (which is v3) the join of 2 on 1 thread took 46 s a round in all 5 runs (983 records a second; the first table has 805,000, with one run of 17,700). I stopped it there. The report explains one such run by the waiting window (C5). Here it was every run, so somebody should look at whether that is still only the rule. I have not looked at `base` or `v7` in this case.
- **Not taken again:** 10,000 components at rest, a start with nothing covered, `add` and `connect`, the scripted components.

## Second step

By `runner-p2`, 2026-12-30, 09:40 to 11:50, in the copy `.overhaul/trees/p2/drasi-core`. The programs, their sources (`src/`), the scripts and every take, refused ones too, are in its folder `target-p2` (`out/*.tsv`).

**How the programs were built.** One copy of the repository of today, in which only `graph-runner/src` is exchanged, a target folder for each program, and `md5` of all programs compared: no two are equal, and the scripts refuse two equal ones. "Before" is `graph-runner.v0/src`, which equals `graph-runner.before/src`, with the later renames (`reorder_window`, the reading traits) applied as a patch. All programs have the benchmark of today, so two real queries have a valid "before" now.

### 1. The suspect: the benchmark, and no missing wake

- **It comes by chance and no fix brings it.** I saw it with only fix 1 (which has no part on 1 thread) and with all seven, not in v0 itself; the first report has a slow run of this case before any change (17,700 a second). The program with only fix 1 did 951 records a second in one launch, and v0, v2, v3 and v7 did 929,000 to 1,083,000. In 12 traced launches of v7 (up to 6 rounds each) one round took 6.6 s and one launch was still in a slow round when it was stopped; the others took 0.04 s.
- **What happens.** Each of 2 sources had 25,000 records and the reader did 45,000. Nothing keeps the two sources side by side. When one is done and still runs, it lags for ever, so the join waits its window for each record of the other (C5: the wait begins again with each record, as `c5_the_join_waits_its_window_for_each_record_while_a_sender_has_none` has it). The trace of the slow round: `orders0` was done when 19,456 of `orders1` were done, so 544 records were left, at 12 ms each: 6.6 s. The stopped launch had 16,384 done, so about 3,600 were left: 44 s. That is the "46 s and 983 a second". The full 46 s round was not traced itself.
- **The case is repaired** (`benches/speed/cases.rs`): each source has as many records as the reader does, so none is done first. 18 launches, 72 rounds that count: none slow.
- **Missing wakes.** All waits of the runner were read against what ends them: the join, the switch, a sender that ceases or starts, a drain, a commit, a load, an ask, a notice. None is missing. Six new tests in `tests/runner/wakes.rs` and one in `tests/runner/index.rs` let the component wait and then do the thing it waits for while the clock stands still, with a window of an hour, of zero, a drain, a notice, a load and a commit. With the wake of a push taken out 5 of the 6 fail, with the wake of `settle` taken out 2 fail. Two wakes are covered by `settle` in these situations, so no test fails without them: the one of an ask, and the one at the end of a commit. They stay.

### 2. What went out and what stays

Sets: one case, all programs in turn, a floor before and after each. A set is "good" when all floors are within 10 % of each other, the load is below 8 and at most 4 compilers run (2 in the sets of this section, 4 in the table of section 3: the rule was widened because other engineers built all the time; it looks at the machine and never at a result). Two sets of runs were stopped and not used, `main.tsv` and `fin0.tsv`; they are kept. `no45` is all but 4 and 5.

| Fix | Verdict | Numbers |
|---|---|---|
| 5. Wakes after the lock is open | **Out** | All seven to all but 5: hop, 1 thread, 1,166,000 to 1,271,000 (+9 %, 3 good sets, no overlap). 4 threads, nearly all sets noisy: hop better in 11 of 12 sets, chain in 4 of 5 |
| 4. Opens the lock during a long load | **Out: a trade, not a clear gain** | The number the brief asks for shows no gain: the longest wait of any task for the lock, 4 threads, 15 runs each, has a middle of 6.1 ms with it and 5.5 ms without, though the longest hold falls from 5.3 to 8.3 ms to 0.1 to 0.2 ms. The thread that opens the lock seems to take it again at once. **For the other source it is mixed** (14 takes of 9 runs each, 4 threads, `out/fix4turn.txt`). Its longest turn, middle of a take: 2.7 to 3.8 ms with it; without it 9 takes had 2.6 to 3.2 and 5 takes had 5.5 to 7.7. Its longest push, worst of a take: 1.7 to 6.9 ms in 10 of 14 takes with it, never above 0.1 without. So it makes the usual turn steadier and the push worse. Whoever cares more for the turn can bring it back |
| 1. Tries before it sleeps | **Stays, 50 tries** | Without 5 it does not lose in the hop any more. With it against without, 4 threads: hop better in 12 of 12 sets (11 of them noisy), chain 5 of 5 (230,000 and 149,000), 100 readers 16,300 and 8,000, join of 2 849,000 and 480,000, two real queries 59,200 and 55,700. 8 tries are not better: chain equal, 100 readers 12,900. On 1 thread it has no part. 50 tries last 23 microseconds on this Mac, and the comment in `shared.rs` said "a few": corrected |
| 3. A commit wakes no other | **Stays** | Beside 1,000 at rest: 5,100 without, 67,600 with it (1 thread). **Its cost in a small graph is real on 1 thread: -6 to -7 %** (two pairs of programs in the same sets, 68,600 to 64,100 and 64,900 to 60,400, slower in 11 of 11 comparisons). I did not find why. On 4 threads it is a gain of 27 % |
| 6. No watcher for a step that never waits | **Stays** | On top of all but 4 and 5: chain, 1 thread, 535,000 to 573,000 (+7 %; better in all 5 sets, 2 of them good). 100 readers, 4 threads: 13,400 to 15,000 in 2 good sets, no gain in the noisy third. Hop, 1 thread: inside the spread |
| 7. The clock once a millisecond | **Stays** | On top of all but 4 and 5: chain, 1 thread, 518,000 to 573,000 (+11 %; better in all 5 sets, 2 of them good), hop, 1 thread, +7 % (1 good set), 100 readers, 4 threads, 12,400 to 15,000. The caution of the first report on the 1 ms still holds |

The final tree is fixes 1, 2, 3, 6 and 7.

### 3. The true table: before any fix, and the final tree

Records a second: the mean of the middles of the sets (slowest and fastest of all runs). 3 runs in each set, half the records of the first report. **1 thread: 3 good sets for each case. 4 threads: noisy**, 5 sets each (3 for 10,000 at rest), all shown and none picked: at most one of them was good. The reason is not only the machine: the floor beside the final program was about 10 % lower than the one beside "before" in nearly every set on 4 threads, also with no compiler and a load of 3, and I do not know why (three takes of the floor alone show no difference between the programs). So 4-thread differences below about 15 % say nothing.

| Case | Threads | Good sets | Before | Final | Final / before | Floor beside each (M) | Load |
|---|---:|---:|---:|---:|---:|---:|---:|
| hop | 1 | 3 of 3 | 890,000 (880,000 to 906,000) | 1,340,000 (1,310,000 to 1,360,000) | 1.50 | 4.87 and 4.82 | 5.8 to 6.6 |
| chain of three hops | 1 | 3 of 4 | 352,000 (345,000 to 367,000) | 565,000 (545,000 to 589,000) | 1.60 | 4.52 and 4.57 | 5.0 to 5.3 |
| one source, 100 readers | 1 | 3 of 4 | 14,800 (14,100 to 15,400) | 26,000 (24,500 to 27,600) | 1.76 | 4.76 and 4.76 | 4.3 to 4.7 |
| two real queries beside 0 at rest | 1 | 3 of 4 | 65,500 (61,600 to 67,400) | 65,100 (64,000 to 66,400) | 0.99 | 4.65 and 4.65 | 3.6 to 4.2 |
| hop | 4 | 1 of 5 | 699,000 (643,000 to 738,000) | 784,000 (706,000 to 1,020,000) | 1.12 | 4.68 and 4.39 | 2.8 to 3.5 |
| chain of three hops | 4 | 0 of 5 | 82,700 (75,100 to 193,000) | 275,000 (232,000 to 311,000) | 3.33 | 4.59 and 3.73 | 2.9 to 4.7 |
| one source, 100 readers | 4 | 0 of 5 | 4,230 (4,010 to 4,400) | 16,900 (15,200 to 17,800) | 3.99 | 4.45 and 4.00 | 4.9 to 5.3 |
| two real queries beside 0 at rest | 4 | 0 of 5 | 37,100 (35,600 to 38,300) | 57,700 (42,200 to 59,100) | 1.56 | 4.29 and 3.86 | 4.6 to 5.3 |
| join of 2, window 0 ms | 1 | 3 of 3 | 865,000 (808,000 to 889,000) | 1,260,000 (1,160,000 to 1,280,000) | 1.45 | 4.61 and 4.57 | 4.7 to 5.3 |
| join of 2, window 0 ms | 4 | 1 of 5 | 410,000 (381,000 to 434,000) | 761,000 (685,000 to 862,000) | 1.86 | 4.31 and 4.16 | 4.6 to 4.9 |
| one source, 10 readers | 1 | 3 of 3 | 141,000 (134,000 to 148,000) | 245,000 (239,000 to 256,000) | 1.74 | 4.47 and 4.53 | 4.0 to 4.4 |
| one source, 10 readers | 4 | 0 of 5 | 41,200 (32,700 to 44,900) | 151,000 (141,000 to 168,000) | 3.66 | 4.47 and 3.86 | 3.9 to 4.3 |
| join of 10, window 0 ms | 1 | 3 of 3 | 784,000 (765,000 to 800,000) | 1,120,000 (1,050,000 to 1,160,000) | 1.43 | 4.63 and 4.70 | 3.7 to 4.1 |
| join of 10, window 0 ms | 4 | 0 of 5 | 346,000 (302,000 to 368,000) | 627,000 (577,000 to 664,000) | 1.81 | 4.46 and 3.85 | 3.6 to 4.1 |
| one source, 1 readers | 1 | 3 of 3 | 804,000 (772,000 to 858,000) | 1,220,000 (1,160,000 to 1,300,000) | 1.52 | 4.57 and 4.57 | 4.1 to 4.4 |
| one source, 1 readers | 4 | 0 of 5 | 646,000 (592,000 to 668,000) | 819,000 (662,000 to 1,080,000) | 1.27 | 4.57 and 4.21 | 4.1 to 4.4 |
| a step that writes one of 10 keys | 1 | 3 of 4 | 469,000 (441,000 to 486,000) | 704,000 (678,000 to 733,000) | 1.50 | 4.64 and 4.66 | 3.7 to 4.2 |
| a step that writes one of 10 keys | 4 | 1 of 5 | 128,000 (91,400 to 153,000) | 350,000 (248,000 to 402,000) | 2.74 | 3.79 and 3.66 | 3.6 to 6.3 |
| a step that writes one of 100000 keys | 1 | 3 of 3 | 438,000 (431,000 to 445,000) | 659,000 (652,000 to 674,000) | 1.50 | 4.67 and 4.60 | 6.0 to 6.2 |
| a step that writes one of 100000 keys | 4 | 0 of 5 | 140,000 (133,000 to 149,000) | 408,000 (387,000 to 430,000) | 2.92 | 4.50 and 4.15 | 5.8 to 5.9 |
| join of 2, window 10 ms | 1 | 3 of 3 | 956,000 (937,000 to 974,000) | 1,440,000 (1,290,000 to 1,510,000) | 1.51 | 4.84 and 4.74 | 5.6 to 5.8 |
| join of 2, window 10 ms | 4 | 0 of 5 | 416,000 (394,000 to 433,000) | 804,000 (755,000 to 849,000) | 1.93 | 4.52 and 4.21 | 5.6 to 5.8 |
| join of 10, window 10 ms | 1 | 3 of 3 | 769,000 (741,000 to 793,000) | 1,080,000 (1,010,000 to 1,140,000) | 1.40 | 4.78 and 4.82 | 5.2 to 5.6 |
| join of 10, window 10 ms | 4 | 0 of 5 | 332,000 (324,000 to 341,000) | 596,000 (537,000 to 627,000) | 1.80 | 4.90 and 4.31 | 5.1 to 5.5 |
| two real queries beside 1000 at rest | 1 | 3 of 3 | 4,890 (4,750 to 5,100) | 64,400 (62,800 to 67,200) | 13.19 | 4.63 and 4.68 | 4.9 to 5.3 |
| two real queries beside 1000 at rest | 4 | 0 of 5 | 3,830 (3,600 to 4,330) | 59,500 (58,200 to 60,700) | 15.54 | 4.24 and 3.82 | 4.9 to 6.5 |
| a chain beside 0 at rest | 1 | 3 of 3 | 355,000 (351,000 to 364,000) | 563,000 (537,000 to 578,000) | 1.59 | 4.59 and 4.51 | 5.7 to 6.4 |
| a chain beside 0 at rest | 4 | 0 of 5 | 87,300 (83,000 to 90,800) | 233,000 (203,000 to 285,000) | 2.67 | 4.62 and 4.01 | 5.7 to 6.0 |
| a chain beside 1000 at rest | 1 | 3 of 5 | 372,000 (361,000 to 378,000) | 601,000 (586,000 to 627,000) | 1.62 | 4.78 and 4.79 | 5.9 to 6.4 |
| a chain beside 1000 at rest | 4 | 0 of 5 | 86,900 (84,800 to 88,700) | 307,000 (283,000 to 321,000) | 3.53 | 4.87 and 4.36 | 5.2 to 5.9 |
| hop, scripted components | 1 | 3 of 4 | 737,000 (704,000 to 777,000) | 1,060,000 (939,000 to 1,110,000) | 1.44 | 4.75 and 4.76 | 4.7 to 5.1 |
| hop, scripted components | 4 | 0 of 5 | 370,000 (363,000 to 377,000) | 814,000 (716,000 to 1,010,000) | 2.20 | 4.92 and 4.28 | 4.5 to 4.8 |
| chain, scripted components | 1 | 3 of 5 | 261,000 (243,000 to 277,000) | 377,000 (355,000 to 408,000) | 1.45 | 4.63 and 4.62 | 4.1 to 4.4 |
| chain, scripted components | 4 | 0 of 5 | 70,400 (64,800 to 73,300) | 102,000 (99,200 to 105,000) | 1.45 | 4.88 and 4.31 | 4.1 to 4.2 |
| a start with 100000 rows, 0 covered | 1 | 3 of 5 | 8,800,000 (5,780,000 to 9,980,000) | 8,850,000 (6,150,000 to 10,000,000) | 1.01 | 4.87 and 4.79 | 3.7 to 4.1 |
| a start with 100000 rows, 0 covered | 4 | 1 of 5 | 3,190,000 (2,590,000 to 3,820,000) | 3,990,000 (2,400,000 to 5,140,000) | 1.25 | 4.54 and 4.28 | 3.6 to 3.7 |
| a start with 100000 rows, 50000 covered | 1 | 3 of 3 | 280,000 (276,000 to 284,000) | 281,000 (273,000 to 286,000) | 1.00 | 4.70 and 4.60 | 3.4 to 3.7 |
| a start with 100000 rows, 50000 covered | 4 | 0 of 5 | 501,000 (480,000 to 572,000) | 554,000 (382,000 to 626,000) | 1.11 | 3.70 and 3.40 | 3.3 to 7.0 |
| a chain beside 10000 at rest | 1 | 3 of 5 | 348,000 (305,000 to 365,000) | 580,000 (540,000 to 603,000) | 1.66 | 4.71 and 4.66 | 5.6 to 8.0 |
| a chain beside 10000 at rest | 4 | 0 of 3 | 82,200 (80,000 to 85,000) | 274,000 (207,000 to 315,000) | 3.33 | 4.64 and 4.07 | 4.7 to 5.7 |

- A start with 100,000 rows is rows a second until the reader follows.
- 10,000 components at rest took 13.6 s to build and start.

**`add` and `connect`**, one take each (the difference of the two programs is noise: nothing of it was changed). Last hundred calls:

| Components there | `add`, chain, before and final | `connect`, chain | `add`, star | `connect`, star |
|---:|---:|---:|---:|---:|
| 1,000 | 0.18 and 0.21 ms | 0.13 and 0.16 ms | 0.21 and 0.16 ms | 0.14 and 0.12 ms |
| 10,000 | 2.8 and 2.2 ms | 2.1 and 1.5 ms | 3.7 and 2.1 ms | 2.2 and 1.4 ms |

In all: 0.14 to 0.20 s for 1,000 and 17 to 22 s for 10,000.

**Takes of the lock** in the final tree, for one record: hop and join of 2 4.0, chain 8.1, 100 readers 203, two real queries 13.4 to 13.5. A hop has 18 allocations (19 with fix 5).

### 4. More threads

More threads help one case only, a start whose starting data covers 50,000 records (about twice as fast). Every other case is slower on 4 threads than on 1, two real queries by about 11 %.

Where the time of the 4 threads goes in the final tree (`sample`, 5 s, one take each; before any fix in brackets):

| | Waits for the graph's lock | Wakes threads | Idle | Work |
|---|---:|---:|---:|---:|
| Hop | 17 % (10) | 0 % (4) | 51 % (64) | 33 % (22) |
| Chain of three | 39 % (52) | 0 % (15) | 22 % (14) | 39 % (19) |
| 100 readers | 45 % (62) | 0.5 % (16) | 1 % (0) | 53 % (21) |
| Two real queries | 1 % (11) | 0.3 % (4) | 62 % (45) | 37 % (41) |

- "Waits" is nearly all tries on the processor now, and was sleep before. It can hold a little of the clock reading, and a try that the compiler put into its caller counts as work, so it is a lower bound.
- A second way, the runner with timers around its lock, gives for the waits 34 % (chain), 70 % (100 readers) and 3 % (two real queries), and for the calls that wake 0.5 to 1.5 %. The timers themselves make the holds longer, so the 70 % is too high.
- For two real queries the lock is not the limit: the threads are idle, because nearly all the work is in one query, and a component does one step at a time.

### 5. Checks of the final tree

- `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow`: `399 tests run: 399 passed, 0 skipped`
- `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow --all-targets -- -D warnings`: exit 0
- `cargo fmt -p drasi-graph-runner -- --check`: exit 0; `cargo bench -p drasi-graph-runner --no-run`: exit 0
- The name gate needs git and was not run in the copy.
