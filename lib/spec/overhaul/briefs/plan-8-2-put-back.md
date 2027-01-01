# Plan 8.2, the put-back: what an all-or-nothing change says is true

STEP 8.2-put-back: an all-or-nothing change is applied only when every object has its settings; when it is put back,
nothing of it stays, and it ends also when a component cannot be stopped; what was removed is erased, also by a shutdown.

It is one step made of the tasks that the plan needs from two older briefs. The logged graph builds on it (stage 7, step 16b,
part 3b), and it holds the owner's decisions 110 and 111. **The other tasks of the two briefs are not yours**: they are in
`../later.md`. A fault that you meet beside your tasks is one line in your report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run every
cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo
command at a time.

## Read first

- `lib/spec/AGENTS.md`, and the rules and functions of the models that the two briefs name for your tasks.
- `plan-8-2-late-settings.md`, the tasks 1, 2, 3 and 7.
- `plan-8-2-repairs-engine-4b.md`, the tasks 1, 2, 7 and 8.

The texts there are from before the joint step, 8.2-engine-3b and 8.2-quick-updates: look for each name again, and look first
whether the fault is still there. A task whose fault is gone gets its test and nothing else.

## The tasks, in this order

| | What is true afterwards | Where it is described |
|---|---|---|
| 1 | A change ends as applied only when each object has its settings. A refusal that comes late puts it back at once | late, 1, and of late, 3 the refusal |
| 2 | A component that had refused a setting before the change gets a new object at the put-back, with the settings from before it | 4b, 1 |
| 3 | A component that could not be built before the change is built again with its settings from before (decision 110). With 2, because both are one mistake in `plans_the_way_back` | 4b, 2 |
| 4 | A put-back ends when only a person can go on: the graph is Settled, and `needs_fixing` names the clean-up. Until it has ended the graph carries out no later change at all, so this one gets the most time | 4b, 7 |
| 5 | A removed component is told to erase its data, also by a shutdown after a failed `stop` (decision 111) | 4b, 8, the failed `stop` |
| 6 | A live setting can get the graph's first `${env:…}` | late, 7 |
| 7 | A setting whose values come late is tried again by the graph, up to its retry limit | late, 2 |

If the time does not allow all, 7 is left, and then 6. Cut on 2027-01-01 after its engineer had read the code, and in
`../later.md`: 4b, 10; of late, 3 the failure after the apply began; of 4b, 8 the shutdown before any pass has begun the
removal, which 8.2-erase leaves to the next program.

## Done means

fmt; clippy of `drasi-lib` and `drasi-test-graph` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
`python3 lib/spec/conformance.py` once, 0 known differences, 0 not allowed; each new or changed test 50 times with 16 at
once (`repeat.py`). The long random runs are the primary's.

150 minutes. Stop then and report where you are. The report: what changed, each new test with what it said before, your
decisions, and one line for each thing that you found and left.
