# Status of the overhaul

Overwritten by the primary, never appended to. Read [START-HERE.md](START-HERE.md) first, then this; [plan.md](plan.md) has the stages.

Written: 2027-01-02, 02:00, on the second machine. What was here before (each step of the first machine up to merge 90, and the long form of the rows below) is in git: `git show b85156708:lib/spec/overhaul/status.md`. Where another document names a row that is not here, it is there.

## What is done and committed

Every step of the stages 1 to 7, and of stage 8 all but what the next table names. Up to merge 90 it is in the first commits on `main-cg`. Since then, on the second machine, each one checked by the primary and read by an independent reviewer:

| Step | What is true since then | Commit |
|---|---|---|
| decision 107, the models | a request for what is already so succeeds, in the models and the rules | 71c22f633 |
| 8.2-seeds | an accepted setting reaches a component that fails or is busy | 4aecbbede |
| 8.2-unsteady | nine tests that failed under load do not | 00008accb |
| 8.2-answers | each start and each retry gets a true answer | 11f33fdc3 |
| 8.2-query | an all-or-nothing change can change a query, and add one | 880cc235c |
| 7-plans-repair | a call of a logged graph that is refused changes nothing | 11cf7ab32, d4757487b |
| 8.2-wider, part 1 | the random runs have a host's words | 166dae1e5 |
| 8.2-open, 8.2-name part 1 | a removal that waits holds back only what wants its name | 1b3350b62 |
| 109-code, part 1 | seven tests hold how a change drains what it removes | ab8e3b674 |
| 8.2-engine-3b, 8.2-quick-updates | a reader keeps its object when its sender returns; quick updates end | 61bb1d5a2 |
| 6-C1 | a component reads only data that its configuration of now made | 1b233e681 |
| 8.2-name, part 2a, three points | an accepted change is never lost | dc7cf29da |
| 8.2-erase | what a removed component has outside is erased, also later | 91c9a10b0 |
| decision 107, the code | a request for what is already so succeeds | 99b7bad50 |
| 7-16b, part 1 | a change of a logged graph goes on as soon as its store has caught up | 1a84f55b3 |
| 7-16b, part 2 | a switch is as the user left it, also after a restart | d1a7551aa |
| 7-16c, part 1 | a logged graph says at the door what it cannot have | b85156708 |
| 7-16b, part 3 | the log says whose data it has, so what a change gave up never comes back | a03ff89a7 |
| 7-18, the kit | a host can have a logged graph; `.logged()` and `restart()` for a component author | 52f48e2ce |
| 8.2-name, part 2a, the last point | a component comes back while its `dispose` has begun | 0b8c7852c |
| 109-code, part 2 | `.drain_then_stop()` and `.stop_at_once()` on each request | c259f009b |
| 8.2-put-back | an all-or-nothing change says what is true, and its put-back always ends | 8d028a705 |
| 7-19 | the rules of a logged graph have tests, with a crash at each write | b46773c82 |
| decisions 109 to 111, the models, with 109-flow | what leaves the graph finishes first, and holds no reader back | 819c557c8 |
| 7-16b, parts 4 and 5 | a component of a running logged graph can get other ports and inputs | 295ad3da1, 355bd65a9 |
| 7-20 | a store keeps indexes and the log of a graph, and nothing else | 9047f767d |
| 7-16c, part 2 | a logged graph survives a store that fails | 4cb4aa590 |
| 109-code, part 3 | a whole change, a new object and an isolated component stop at once too | cf4c326fa |
| 7-10b | one sync of the disk is for all writes that wait for it | 2c3e0a52c |
| 8.1, the stories of a restart | three tutorials, with the process ended at each write | 4173adee0 |
| the replay of the unit model | 16 rows less where DrasiLib differs; a stop and a start in the middle of a change | c803b2c45, b645e3395, 05532ed50 |
| 8.2, the second half | random runs of a logged graph and of all-or-nothing changes. They found the faults 37 to 54: 11 are repaired, and 42, 46, 47, 50 and 52 to 54 are lines of [later.md](later.md) | 11cacf81e, 317d1dfd1, 0fe2bb4bf |
| 8.3, the sweep | a host sees what the page names, and the graph under it is no API | 24099f80d, e1e819242 |
| 8.4 | `lib/AGENTS.md` for the code as it is | c1bb7c533 |
| 8.6, all parts | series and traces of the data, and what they cost | 71bb09fa9, 926c30638, 4b6449cbc, 8c2d96acc, ed8b1b1ee, 92087b607, 82a5ba32c, e73065b7c, aa599a3ea |
| the page | each of its 61 examples runs in a test as it is written | 658d82145 |

## What is in work

The texts are in the copies under `computation-graph-wt/`, on top of the newest commit here.

| Step | What | Where |
|---|---|---|
| 55 | the controller panics after two quick changes of `orders` and its removal, and the whole graph is dead. The cause is known (`discard_staged`, `controller/reconcile/waits.rs`) | line H |
| 56 | an all-or-nothing change ends as applied although a part that it adds could not be built, in a graph with real queries | line D |
| the turns at the line | who waits for a place on the line of a logged graph gets it in the order in which it came. Built and reviewed; one hole is being closed | line C |
| the checks of the random runs | three ends of the long runs that are the check and not the graph | line G |

## What is left before Gate A

| What | Where |
|---|---|
| The speed of the runner, of a logged graph and of telemetry, on a quiet machine | `briefs/stage-8-step-6-speed.md`, `-last.md`; `cargo bench -p drasi-lib --bench logged_graph` |
| One full check of every model (8.5) | `python3 lib/spec/check.py` |
| The paper for the owner | `gate-a.md` |

## The checks of the models

Text: the decisions 107 and 109 to 111 are in.

- On the final text, each as expected: 92 checks in 16 instances, all with a removal among them. `graph_flow_logged_short_cut` has never ended on this machine: more than two hours were not enough, and the run can go on from its last state.
- The broken-rule tests that the last correction touches: 28 of 32 are noticed. The other 4 need `graph_flow_logged_short_cut`, and gave no answer in 40 minutes each.
- `mcg` 86 of 86 and `lcg` 39 of 39, with their broken-rule tests (55 and 16), and `drasilib_unit` 371 of 371 with 76: from the text of decision 107.

## What waits for the owner

Gate A, with the paper. Nothing else holds work back. What he is asked there, and what he has not answered yet:

1. Ten questions, the first two of them about the API before the plugins move; the questions of section 9 of [call-sites.md](call-sites.md) are in them.
2. His review of [choices.md](choices.md), of which the paper names the ones that he may want otherwise.
3. Two sentences of the rules that the code makes more exact: T1 (for which faults a change is refused; the code refuses four more), and unit rule 57 (an added component gets its place at once; when its name is not free yet, it gets it when the name is).
4. What is known and not repaired: [later.md](later.md).

No plugin other than the query component is changed before his yes.

## The machine

Apple M5, 10 processors, 32 GB of memory, the repository on the internal disk. Rust 1.95.0, cargo-nextest, Quint 0.35.0, Java 27. The first machine had 18 processors and 64 GB: its reference numbers are in plan.md, section 4.2.

| Label | Wall time here, when the machine is quiet |
|---|---|
| build of the tests of `drasi-lib` from nothing / after a change | 98 s / 3 to 15 s |
| `clippy` from nothing / after a change | 118 s / 20 s |
| all tests of `drasi-lib` and the test graph, judged (`conformance.py`) | 70 s |
| `mcg.qnt`, `lcg.qnt`; their broken-rule tests | 664 s, 414 s; 122 s, 40 s (the model checker with 3 processors) |

With seven engineers and the model checker the load is 30 to 60, and everything takes three to five times as long; a limit of 5 s in a test can pass then without a fault.

RocksDB is the one library whose build takes an hour on a full machine. A copy gets it finished from another one: `cp -c -R -p` of `build/librocksdb-sys-<hash>` and `.fingerprint/librocksdb-sys-<hash>` in the build folder, and `touch build/librocksdb-sys-<hash>/output` when cargo still wants to build it.

**The Mac crashed twice on 2027-01-01, at 09:24 and at 15:00, each time in the same way:** the GitHub Copilot app (1.8.0) closes a network socket, and the kernel of macOS 27.3.1 meets a pointer that is not valid any more (both reports are in `/Library/Logs/DiagnosticReports/panic-full-2027-01-01-*.panic`). It has nothing to do with our programs, the memory or the disk. No file was damaged either time. Since then each engineer keeps a note of his state on the disk, and what is accepted is committed at once (START-HERE.md, section 6).
