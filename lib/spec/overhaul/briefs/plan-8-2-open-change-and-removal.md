# Plan 8.2: a removal that waits, and an all-or-nothing change that comes meanwhile

STEP 8.2-open: a removal that waits for its clean-up keeps its erase, and a put-back its P5, when an all-or-nothing change
comes meanwhile; and two starts that wait too long get their answer.

It comes after the step 8.2-answers (`plan-8-2-answers.md`). The reviewer of that step found the four points by reading.
The primary has followed them in the code. Nobody has shown one: each begins with a test that fails.

You work in the one checkout, `<checkout>`, branch `main-cg`. You are the only writer of code in it. Nothing is committed
by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. The primary may edit files under
`lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time. `repeat.py` and `stress.py` are in `lib/spec/overhaul/`.

## Read first

- `lib/spec/AGENTS.md`, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- P5, P8, P9, P10 and P12 in `lib/spec/rules/computation-graph.md`; the rules 20, 33, 34, 52 to 55 and 58 in
  `lib/spec/rules/drasilib-as-a-unit.md`.
- `controller/open_change.rs`: `open`, `applies`, `commits`, `plans_the_way_back`, `keeps_the_change`, and what is around
  them; `Operations::leaving`, `kept`, `stay` and `leave_again`.

The example: `orders` -> `big-orders` -> `email`. Short: `ctl/` is `lib/src/graph/engine/controller/`.

## Tasks

1. **A pass that commits nothing changes the open change** (P10; the rules 20 and 55). `orders` is removed, its `stop` is
   busy, and the graph is to try again. An all-or-nothing change gives `email` another setting, and its new object takes
   long to build. The next pass comes during that. `keeps_the_change` takes `orders` out of `open.before` and
   `open.target` while the pass is still planned; then the `stop` fails again and nothing is committed. So `orders` is in
   the graph and not in the change. What follows:
   - The apply removes `orders` itself, with an empty list of erases (`commits`), so it is disposed with `Data::Keep`.
     When nothing else differs, the store then records the erase as done, and the data of `orders` stays. When the change
     removes a component itself, each later pass is refused with "state removal requires an explicitly removed member",
     and no later change is carried out until a new process starts.
   - A put-back after such a pass loses the erase in the same way.
   - A change that brings `orders` back is applied without it: `big-orders` is Blocked, so the change ends as applied, and
     a failure of `big-orders` with its new setting puts nothing back.
   - The same lines can write an earlier setting that is not carried out yet over the setting of the change. The reviewer
     did not follow that to its end: do it.
   The way out that he names: `open.before` and `open.target` change only by what a pass has committed, and a pass never
   takes out of the target what the change itself has.
   The test: hold `Initialize` of the new `email` until after the first try of the graph, let the `stop` of `orders` fail
   until then, and look with which word `orders` was disposed. The paused clock hides this in the tests of today, because
   the apply comes before the first try.
2. **After a put-back a reader runs on without its sender** (P5). The clean-up of `orders` was given up, so its connection
   is gone and `big-orders` is Blocked. An all-or-nothing snapshot brings `orders` back and gives `email` another setting.
   `big-orders` starts during the open change. `email` fails, and the change is put back. `big-orders` has kept its object
   and its inputs differ, so `plans_the_way_back` puts it into `stay`; the plan skips those when it looks for readers that
   lose a sender (`ctl/reconcile/preview.rs`). The commit takes the connection away, and `big-orders` stays Running with
   no sender, and nothing says so. The older way to the same: the change adds `orders` after it had left completely.
   In the put-back each started reader that loses a connection is stopped with a drain and is Blocked.
3. **A start of a damaged component and its old object wait for each other** (P9, P12). `big-orders` gets a new object,
   which panics in its `start`, while the removal of `orders` waits for that `start`. The removal begins before the old
   object is disposed. A person starts `big-orders` while `orders` leaves: the start waits for another object
   (`AnotherObject`). The old object is kept because a start is queued (`is_settled` in `ctl/switch.rs`), the next one is
   not built because the old one is there, and the start waits for that next one, up to the limit of a start (600 s).
   `is_settled` must not count a start that waits for another object.
4. **A start of a component that leaves can wait up to that limit** (P9). `orders` leaves, and a person starts it, so the
   start waits until it has left. (a) Its `dispose` fails for good meanwhile: the start is refused with the fix Retry, as
   every start of such a component. (b) The instance is stopped during the removal: the start answers
   `InstanceNotRunning`, and a start of the instance after it does not hang behind it.

You may change: files under `lib/src/graph/engine/controller/`, `lib/src/graph/runtime.rs`,
`lib/src/management/runtime/`, tests under `lib/tests/management/` and the unit tests beside the code, a line of
`lib/AGENTS.md` that your change makes untrue, and `lib/spec/overhaul/deleted-tests.tsv`. Nothing else, and never a model
or a rules page. No new setting and no new public name.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times, and 400 runs of `repeat.py` with 24 at once | 0 failed |
| `random-stress` | the seeds 231, 252, 1079, 1249 and 1256 as in the step before | 0 failed |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs | only the seed 1010 fails |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, or a test that you would have to weaken. Stop after
90 minutes of wall time and report where you are. The report: what changed, the summary lines, what each new test said
before the change, your own decisions, the pieces that no test sees, and what you found and did not repair.
