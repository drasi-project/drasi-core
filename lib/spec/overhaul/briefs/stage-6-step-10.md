# Stage 6, step 10: the words of the host for a change

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vz/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-10`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/graph/engine/controller/` (the graph's half of an AoN change). You change
  nothing there.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "The page" is `lib/spec/overhaul/call-sites.md`.
"AoN" is all-or-nothing.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A host gives
`big-orders` a new setting and removes `email`, and wants both or none.
**Today** a host has no word for that, `settled` knows two ends (`Applied`, `Replaced`), and no change can be
withdrawn. Step 9a made the inside of all this.
**The design**: rules 11, 12, 16, 18 to 23, 28, 33, 34, 52 to 61. Read them first, and in the models:
- `drasilib_unit.qnt`: `answer` (its order: repeated, fault, revision, in progress, unchanged, accepted),
  `putBack`, `timeLimit`, `withdraw`, `newInstance`, `changing` (Changing while a change is open).
- `unit_change.qnt`: `timeLimit`, `withdraw`, `aWithdrawalPutsTheChangeBack`.
**The call site** (the page, 3.1; follow it word for word):
```rust
let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;
match core.settled(change.revision).await?.ended {
    ChangeEnd::Applied => println!("in use"),
    ChangeEnd::PutBack { revision, reason } => println!("back as before, at {revision}: {reason}"),
    ChangeEnd::Replaced { by } => println!("a later change took its place: {by}"),
}
core.withdraw(change.revision).await?;        // returns the revision that put it back
core.apply_snapshot("before-sale").all_or_nothing(Duration::from_secs(60)).await?;
```
**This step** makes these words, two errors, two limits of an instance and the tests of U5 that the driver's
half lets pass. It changes nothing in the driver or in the graph. Step 11 brings an object of the program.
**The graph's half of an AoN change is not built yet.** So today an AoN change of a host is accepted, stays in
its preparation, and ends only in a put-back (the limit, a withdrawal, a new process). Say so wherever the
text of an item would promise more.

## What is there
- `lib/src/management/request.rs`: `ChangeRequest<'a, T>` has the words `request_id`, `expected_revision`,
  `replace`, `begin_again`, `options`, `provide`, and none for AoN. The field `mode` of `RequestOptions` is
  whole definition or merge.
- `lib/src/management/apply.rs`: `ApplyOptions { mode, request_id, expected_revision, replace, begin_again }`.
  `ApplyOutcome { receipt, change, findings }`, with `revision()` as a METHOD, made in `ApplyOutcome::new`.
- `.revision()` is on 89 lines of `lib/src`, `lib/tests` and `lib/benches`, 81 in `lib/tests/management/`.
- `lib/src/lib_core/api.rs`: `DrasiLib::carry_out` sends a request on three ways: `Management::accept_found`
  (a supplied batch), `restore_snapshot`, `apply_definition` (all others). `preview_action` calls
  `preview_definition`. All end in `DrasiError::answer_for`.
- `DrasiLib::settled` (same file) waits until the graph is Settled and no accepted update is pending. Then it
  says `Replaced { by }` when a later revision is accepted, else `Applied`. It never looks at the journal or
  at `CommittedConfiguration::open_change()`. An open change that only adds `audit` has no pending update.
- `status_of` (same file) makes `InstanceStatus::change` from the graph and from `ManagementStatus::applied`.
- `lib/src/status.rs`: `ChangeEnd::{Applied, Replaced { by }}`. `PutBackReason` is exported from here already,
  with its four values and with `Display` (`components/contracts/src/configuration_change.rs`).
- The journal has all that `settled` needs: `ConfigurationChange::{mode, reverses, reason}`, read with
  `Management::configuration_changes(after)`. The entry that reverses is the next one (`reversal` in
  `journal.rs`, `onlyAllOrNothingIsPutBack`). The memory store keeps 1,024 entries
  (`MEMORY_JOURNAL_RETENTION`); for older ones it answers `ManagementError::ChangesNotRetained`.
- `ManagementError::{ChangeInProgress { revision }, ChangeNotOpen { revision }}` exist (`store.rs`).
  `DrasiError::answer` (`lib/src/error.rs`) has no case for them, so a host would read `DrasiError::Store`.
- The limits of an instance: `InstanceSettings` (`components/contracts/src/definition/entries.rs`) has six;
  `Settings::instance` (`lib/src/definition/settings.rs`) resolves their references by a list of keys;
  `runtime_settings` in `lib/src/builder.rs` copies them to `RuntimeConfig` (`lib/src/config/runtime.rs`),
  which a host reads with `core.settings()`; `RuntimeConfig::validate` refuses zero and what no clock can
  hold. All are read at the build of the instance. Neither `changeTimeLimitMs` nor `retryLimit` is there.
- Two schemas are generated and compared by tests: `components/contracts/schemas/graph-definition.schema.json`
  and `configuration-change.schema.json` (`DRASI_UPDATE_SCHEMAS=1` writes them).
- `lib/tests/support/kept_store.rs`, `KeptStore::snapshot` saves `load()`, with the open change in it.
  `StoredConfiguration::snapshot` leaves it out: a snapshot never has an open change (`choices.md`).
- `lib/spec/overhaul/api_surface.py` compares only names of methods of `DrasiLib` and its builder. Today:
  `withdraw`, `add_plugins` and `with_graph` missing, `apply_operations` too many. This step takes `withdraw`
  off that list. It sees no words of a request, errors or fields.

*What step 9a made (the driver and the store; read `lib/src/management/runtime/open_change.rs` first).*
- An all-or-nothing change that is open is a state of the driver. Its entry and its mark are one write of
  the store. While it is open the graph goes on with the configuration from before it, every other
  definition is refused with `ManagementError::ChangeInProgress`, and `ManagementError::ChangeNotOpen` answers
  a withdrawal of another revision.
- It ends today only in a put-back: the time limit (from acceptance, also while the instance is stopped), a
  withdrawal, or a new process. The put-back is a revision of its own, with `PutBackReason`.
- `Driver::prepare_and_apply` is empty: the graph's half is not built. So no all-or-nothing change is
  applied yet, and no test of this step may expect one.
- `KeptStore::snapshot` (`lib/tests/support/kept_store.rs`) saves no open mark.
- Tests of the driver for all of this: `lib/src/management/runtime/tests/open_change/`, and two through
  the public API in `lib/tests/management/open_change.rs`. Put your tests beside those two.

## Tasks
1. **A request says which of the two it is** (rule 18). `.best_effort()`, `.all_or_nothing(limit: Duration)`
   and `.all_or_nothing_default()` are words of `ChangeRequest`, for every `T`; the last one counts. The
   default is best effort.
2. **Every way of `carry_out` passes it on**: `apply`, the four `add_` methods, `update_component`,
   `remove_component` and `apply_snapshot` (rule 28), through the entries of the driver, which take a `RequestMode`
   (`RequestMode { all_or_nothing: Some(limit) }`; the default is best effort):
   `Management::apply_definition(request, expected, request_id, mode)` and
   `Management::restore_snapshot(name, expected, request, mode)` (`lib/src/management/runtime/handle.rs`). No way drops the word silently. A supplied batch (`.provide(batch)`), a
   host's own components (`Request::host`) and "make permanent" refuse the word before acceptance, with the
   word named, until an object of the program is there (step 11).
3. **A preview takes the words too** (rule 12: "a preview does all of this and stores nothing"). It gives the
   refusals that the request would get, its `change.mode` is the one asked for, and it opens nothing. It goes through
   `Management::preview_definition`, which takes the same four arguments as `apply_definition`.
4. **`.options(options)` can say it.** The page: "the same choices as one value, for a host that reads them
   from data". `ApplyOptions` gets two fields: `change_mode: Option<ChangeMode>` (the stored word of
   `drasi_contracts`; none leaves the word as it is) and `time_limit: Option<Duration>` (none: the limit of
   the instance). A limit together with best effort is refused before acceptance.
5. **`ApplyOutcome::revision` is a public field**, and the method goes. Correct every caller in the build.
6. **The default limit of an instance** (rule 52). `instance.changeTimeLimitMs` is a setting like the other
   limits: in `InstanceSettings`, with references, in `RuntimeConfig`, refused when zero, in the generated
   schemas. Omitted, it is 60000. `.all_or_nothing_default()` uses it. The value at the build of the instance counts,
   as for the other limits: a definition that changes it later changes nothing before the next build.
   **`instance.retryLimit`** (rule P8; the page, 4.4) is made the same way, next to it: today only the
   constant `DEFAULT_RETRY_LIMIT` (`lib/src/graph/component/lifecycle.rs`) and `GraphBuilder::retry_limit`
   are there, and no setting reaches them. Omitted, it is that constant.
7. **`core.withdraw(revision) -> Result<u64>`** calls `Management::withdraw(revision)` and returns
   the revision that put the change back. After a shutdown it is `ShutDown`.
   `Management::withdraw` and its command are `#[cfg(test)]` today, because only tests called them: take that
   away.
8. **The two errors.** `DrasiError::ChangeInProgress { open: u64 }`, with the revision of the open change, and
   `DrasiError::NoOpenChange`. `DrasiError::answer` makes them from the two of `ManagementError`, so every
   request, and a withdrawal of another revision or a second one, gets them. The text of each says what the
   host can do, and the texts of `DrasiError`, `apply` and `withdraw` list them.
9. **An open change is Changing** (rule 16; `changing`, `anOpenChangeDoesNotWaitWithoutEnd`). While
   `open_change()` is there, `status().change` is Changing and `settled` waits, also when the graph has
   nothing to do and no update is pending. `idle` waits too: it waits until the graph is Settled (`choices.md`).
   Read it from what the driver publishes (`ManagementStatus::open_change`, the
   revision of the open change); do not poll.
10. **`settled` says that a change was put back**: `ChangeEnd::PutBack { revision, reason }`, with the
    revision that did it. It comes from the journal, so it is the same after a restart and after later
    changes. Today `settled` of the revision of an open change answers `Applied` at once, because
    `ManagementStatus::revision` is that of the open change while `applied`, `reconciling` and
    `topology_converged` speak of the configuration from before: correct that with
    `ManagementStatus::open_change`. It returns when the graph is Settled. For every other change `settled` answers as today (`Applied`, or
    `Replaced { by }` when a later one is accepted), also for a change whose entry the journal has dropped.
11. **The text** no longer says that every change is best
    effort: the top of `request.rs`, `apply`, `lib/AGENTS.md`. Without 9b it says that none is applied yet.

## Decided for you
- Best effort is the default; the words, their arguments, the two errors: the page, 3.2.
- "`instance: { retryLimit: 5, changeTimeLimitMs: 60000 }`" (the page, 4.4). The limit "counts from its
  acceptance, by the clock, also while the instance is stopped" (`choices.md`).
- "The words `replace` and `begin_again` stay refused inside an all-or-nothing change, before acceptance and
  with the word named"; "another kind under one name is refused" there (`choices.md`). Step 9a refuses them.
- "`settled` must still give it [the reason] after a restart" (`choices.md`).
- An error of a type's `loses` refuses the request before acceptance (`choices.md`), and opens nothing.
- "A staged build that waits for a part holds its change open" (`choices.md`; rules 33, 59).

- `.all_or_nothing(Duration::ZERO)`, or a limit that no clock can hold, is refused before acceptance, like the
  setting.
- `add_results_view(..).all_or_nothing(..)` has no answer of its own: the host reads the open revision from
  `status()`, or uses `apply`. Add no field for it.
- The function of `on_change` stays after a put-back, as it does today after a removal.
- `ApplyOutcome::revision` is a field, as on the page.

## Not in this step
Any change of the logic of the driver, of `lib/src/graph/engine/controller/` or of the stored form. An object
of the program, `.ending_persistence()` and its errors (11). Data that flows during a change (12).
`add_plugins`, `with_graph`, `apply_operations`. A logged graph. Crates out of the build.

## Tests
New file `lib/tests/management/unit_change.rs`, with one `mod` line in `main.rs` (public API, scripted
components, gates, no sleep). **A change that must stay open names a part that is absent**, as in
`active_and_staged.rs` (a secret store `vault` that no entry gives): step 9b applies any other.
- `u5_a_request_says_which_of_the_two_it_is`: the mode in the journal for each word and for none (18).
- `u5_every_kind_of_request_can_be_all_or_nothing`: an addition, an update, a removal, a snapshot (18, 28).
- `u5_a_preview_of_an_all_or_nothing_change_opens_nothing` (12): and it gives the same refusals.
- `u5_another_definition_is_refused_while_a_change_is_open`: `ChangeInProgress` names the open revision; stop
  and start of `email` are taken (53, `aRefusalHasItsCause`).
- `u5_an_open_change_is_changing`: also when it only adds `audit` (16, `anOpenChangeDoesNotWaitWithoutEnd`).
- `u5_a_withdrawal_is_told_to_the_host`: the revision, `PutBack` with `Withdrawn`, the entry that reverses,
  the old definition in the export; a second withdrawal and another revision are `NoOpenChange` (22, 52,
  `putBackRestoresTheConfiguration`).
- `u5_the_time_limit_is_told_to_the_host`: `PutBack` with `TimeLimit`; the test moves the clock (33, 52).
- `u5_the_default_limit_is_the_one_of_the_instance`: `everyOpenChangeHasATimeLimit`.
- `u5_a_new_process_tells_why_a_change_was_put_back`: shutdown, a second instance on the same `KeptStore`:
  `NewInstance` (56, `newInstanceStartsFromItsConfiguration`).
- `u5_a_put_back_is_told_after_later_changes`: the same end when two more revisions are accepted.
- `u5_a_put_back_erases_nothing`: the change removes `email`; no `stop` or `dispose` of it (34).
- `u5_a_refusal_names_its_word`: `replace` and `begin_again`; an error of `loses`; nothing is opened (7, 23).
- `u5_best_effort_puts_nothing_back`: a build fails; one revision (19, `onlyAllOrNothingIsPutBack`).
- In `lib/src/config/tests.rs`, `a_time_limit_is_positive` gets the new limit.
- `p8_the_retry_limit_of_the_instance_is_used`: a build that fails in a way that can pass is tried as often as
  `instance.retryLimit` says, and the default is the constant (P8).
- `u5_a_word_is_refused_where_no_definition_is_sent`: `.provide(batch)`, `Request::host`, "make permanent".
- `u5_a_limit_of_zero_is_refused`; `u5_a_limit_with_best_effort_is_refused`.
**Not in this step:** the tests of an applied change, of a failure that puts a change back and of the removals
(they come with the graph's half).
- Of the tests of today, only the callers of `.revision()` change: the default stays best effort.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-10-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-10/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`, and `cargo nextest run --locked -p drasi-contracts --features schema`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/unit_change/)' --stress-count 20`.
  The generated schemas: `DRASI_UPDATE_SCHEMAS=1` writes them; say in the report which keys are new.

## Report (final message, at most 30 lines)

The call site first: one all-or-nothing request with a limit, its end read with `settled`, and a withdrawal, as a host writes them. What you built for each task, in one line each. The final form of the two fields of `ApplyOptions`, of `ChangeEnd` and of the two errors. For each test of the brief: passes, or what it needs that is not there. What `api_surface.py` counts now. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 220 minutes.
