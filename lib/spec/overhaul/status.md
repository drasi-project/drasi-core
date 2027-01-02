# Status of the overhaul

Overwritten by the primary, never appended to. Read [START-HERE.md](START-HERE.md) first, then this; [plan.md](plan.md) has the stages.

Written: 2027-01-01, 18:20, on the second machine. What was here before (each step of the first machine up to merge 90, and the long form of the rows below) is in git: `git show b85156708:lib/spec/overhaul/status.md`. Where another document names a row that is not here, it is there.

## What is done and committed

Every step of the stages 1 to 6, and of stage 7 the steps 1 to 15 and 16a: up to merge 90, in the first commits on `main-cg`. Since then, on the second machine, each one checked by the primary and read by an independent reviewer:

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
| 8.6, six of eleven | `moments`, `catalogue`, `author` with `counters`, `query`, `gauges` | 71bb09fa9, 926c30638, 4b6449cbc, 8c2d96acc, ed8b1b1ee |

## What is built, and in its last check

They lie together in `line-v` (`files/stack-1/` in the folder of the session; START-HERE.md, section 6), on b85156708. Two judged runs of 2,094 tests were clean at 18:10, one of them with 30 tests at once.

| Step | What it gives | Open |
|---|---|---|
| 7-16b, part 3 | the log says whose data it has, so what a change gave up never comes back | its reviewer found one lost order; repaired |
| 7-18, the kit | `kind: logged` is open for hosts; `.logged()` and `restart()` for a component author | two small repairs of its reviewer |
| 8.6, `end-to-end` | each reaction says how long ago the graph took the push | a reviewer reads it. A graph without a watcher needs 0.5 to 0.8 in 100 more instructions, and the limit is 0.3: `trace` tries again |
| 8.2-name, part 2a, the last point | a component comes back while its `dispose` has begun | a reviewer reads it |
| 109-code, part 2 | `.drain_then_stop()` and `.stop_at_once()` on each request | its engineer puts it on the text of the others; a reviewer reads it |
| 109-flow, with the text of the models for the decisions 109 to 111 | a sender that leaves for good holds no reader back | in the checkout; the model checker and the broken-rule tests of what the last correction concerns (below) |

## What is in work

| Step | Brief | Copy |
|---|---|---|
| 7-16b, part 4: other ports and inputs in a running logged graph, the runner | `stage-7-step-16b-4.md` | the checkout, on 109-flow and part 3 |
| 7-16b, part 5: the same, the engine | `stage-7-step-16b-5.md` | `line-d` |
| 8.2-put-back: an all-or-nothing change says what is true | `plan-8-2-put-back.md` | `line-b` |
| 7-16c, part 2: a store that fails | `stage-7-step-16c-2.md` | `review-3b` |
| 7-19: the rule tests and the crash tests of the logged graph | `stage-7-step-19.md` | `line-e` |
| 7-20: what is left of the older durability goes | `stage-7-step-20.md` | `line-g` |
| 8.6, `trace`, then `spans` | `stage-8-step-6-trace.md`, `-spans.md` | `line-f` |

## What has not begun

| Step | Brief | It waits for |
|---|---|---|
| 109-code, part 3: all-or-nothing, a new object beside the old one, isolated components | `decision-109-code.md` | the put-back |
| the replay of the unit model after the decisions 107 and 109 to 111 | `stage-6-replay-107.md` | 109-code, part 3 |
| the stories of a restart, when the process ends at any write | `stage-8-stories-logged.md` | a free writer |
| one step of random runs: the logged graph, all-or-nothing, the words of 109 | in work | the put-back |
| 8.6, `speed` and `last` | `stage-8-step-6-speed.md`, `-last.md` | a quiet machine, and `spans` |
| several writes in one answer of the store (`plan.md`, stage 7, step 10) | none yet | part 4 of 16b; before `speed` measures a logged graph |
| the sweep (8.3), `lib/AGENTS.md`, one full check of every model | | all code |

## The checks of the models

Text: decision 107 is committed; the decisions 109 to 111 are final in the checkout, and uncommitted.

- On the final text, each as expected: 22 instances that the last correction cannot touch, and since 17:40 the ones with a removal, the smallest first. Then 36 broken-rule tests, then the rest. One full check of everything comes when all code is in.
- `mcg` 86 of 86 and `lcg` 39 of 39, with their broken-rule tests (55 and 16), and `drasilib_unit` 371 of 371 with 76: from the text of decision 107.

## What waits for the owner

Nothing holds the work back now. He decided four points on 2026-12-31 (`../rules/decisions.md`, lines 109 to 111), and that each accepted step is committed and pushed to `main-cg`. On 2027-01-01 he agreed to `lib/spec/trace.py`, with which `check.py` names the property that a run has found violated.

1. **The running logged graph (stage 7, step 16b): three answers, asked on 2027-01-01, 12:01. None of them holds work back**, because each has an answer until he says otherwise, and each can still be changed at Gate A. (a) The switch of `email` is off, `email` is removed, and a snapshot brings it back under its old ID. It stays off, as in the models (G3: only a command of the user changes it). (b) To keep the switches over a restart, a configuration store gets one more call, `set_switch`, and the record that it loads names the components that are switched off. Whoever brings a configuration store of his own must write that call (`briefs/stage-7-step-16b-2.md`). (c) A change gives `big-orders` only another window or another way to start. It loses its data, as it does now.
2. At Gate A: his review of [choices.md](choices.md) and of section 9 of [call-sites.md](call-sites.md). No plugin other than the query component is changed before it.
3. At Gate A too: **rule T1 and what the code refuses.** T1 lists the faults for which a change is refused. The code refuses three more: a partial definition that gives a name to another kind; a change of a store that would lose the data of a component that uses it (`disk` gets another kind while `big-orders` has its index there); and in an all-or-nothing change another kind under the same name, or a change of a resource that a component uses. And it accepts one that T1 names: a required slot that is not bound (the component waits and says so). Recommended: keep the code, and T1 gets the four.
4. At Gate A too: **a stop over a restart.** A person stops `orders`, and the program restarts. He decided on 2026-12-19 that a stop is an operation and is not stored, so `orders` runs again when its entry has `autoStart` (unit rule 6), and the code does that. Rule LG5 and the model of the logged graph say that which components are to run outlives a crash; that half of LG5 is marked as an assumption. Recommended: his decision stands, and LG5 and the model get its words (only the switch and the definition outlive a crash).

## The machine

Apple M5, 10 processors, 32 GB of memory, the repository on the internal disk. Rust 1.95.0, cargo-nextest, Quint 0.35.0, Java 27. The first machine had 18 processors and 64 GB: its reference numbers are in plan.md, section 4.2.

| Label | Wall time here, when the machine is quiet |
|---|---|
| build of the tests of `drasi-lib` from nothing / after a change | 98 s / 3 to 15 s |
| `lib-tests`, `lib-and-kit-tests`, `conformance` | 20 s, 37 to 41 s, 28 to 32 s |
| `clippy` from nothing / after a change | 118 s / 20 s |
| `mcg.qnt`, `lcg.qnt`; their broken-rule tests | 664 s, 414 s; 122 s, 40 s (the model checker with 3 processors) |

With seven engineers and the model checker the load is 30 to 60, and everything takes three to five times as long; a limit of 5 s in a test can pass then without a fault.

The disk on 2027-01-01, 18:05: all build folders 80 GB, 424 GB free. `disk.py --watch` sweeps what was not used for half an hour.

**The Mac crashed twice on 2027-01-01, at 09:24 and at 15:00, each time in the same way:** the GitHub Copilot app (1.8.0) closes a network socket, and the kernel of macOS 27.3.1 meets a pointer that is not valid any more (both reports are in `/Library/Logs/DiagnosticReports/panic-full-2027-01-01-*.panic`). It has nothing to do with our programs, the memory or the disk. No file was damaged either time. Since then each engineer keeps a note of his state on the disk, and what is accepted is committed at once (START-HERE.md, section 6).
