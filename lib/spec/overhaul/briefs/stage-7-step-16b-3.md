# Stage 7, step 16b, part 3: the log says whose data it has, and lost data does not come back

STEP 7-16b-3: the log keeps a record with the data of each component, and the engine compares it with the configuration
before an object gets that data. So data that a change lost never comes back, wherever a crash falls.

It counts over `drafts/stage-7-step-16b-3.md` and `-3b.md`, which were written before 6-C1. Part 3b is in this part:
with the record it is three tests. The step begins when 6-C1 (the record in a store on disk)
and part 1 of 16b are in your checkout. A host is refused `kind: logged` until the end of 16c, so these are tests of the
engine and of the runner. A fault that you meet beside your tasks is one line in your report.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Run
every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`,
one cargo command at a time. Written on 2027-01-01 by reading: nothing here was run.

## Read first

- `lib/spec/AGENTS.md`; the rules L1, L4, LG2 to LG5, G6, P10 and P12 in `lib/spec/rules/computation-graph.md`, and the
  unit rules 34, 54, 56 and 61 in `drasilib-as-a-unit.md` there.
- `born`, `keeps`, `follow`, `begunAgain` and `crash` in `lib/spec/graph_flow_logged.qnt`.
- The heads of `lib/src/graph/component_stores/made_with.rs` and `lib/src/management/beginnings.rs`, and `Record::open`,
  `goes_on_from` and `record_after` in the first.
- In `graph-runner/src/`: `World::built`, `reports`, `is_erased` and `goes_with`, and the table at the top of
  `stored_form/component.rs`. `Wired::built` in `controller/data_flow.rs`.

## What is wrong

`orders` -> `big-orders` -> `email`, logged in the store `disk`. `big-orders` has counted 100 orders. A change gives it
`setting: 2`, and its kind says that this loses its data. The configuration has the change, so the count must begin at
1, whatever happens next. Today the next order is number 101 in each of these cases (read):

| What happens | Why |
|---|---|
| The new object is not built yet (`vault` is away, or `initialize` fails), and the process ends | The journal has closed the update at once. Only a mark in memory says that the data is lost (`Mailbox::begins_again`) |
| It is built, and the process ends before `disk` has the erase | The update is closed in the journal as soon as the object is built |
| The same in an all-or-nothing change | The updates are closed when the apply begins |
| `big-orders` was removed and `apply_snapshot` brought it back with its ID, and the process ends before `disk` has the erase | Nothing tells its data from that of the one before |
| `disk` is away when the change comes, and is there later. No crash | There is no runner, so there is not even the mark |

**The way out** is the model's. `born` is the epoch with which a component began. A crash does not take it back, and a
new object goes on only when `disk` has that beginning (`keeps`). Since 6-C1 the configuration has the beginning as a
name. The log gets the same name, in a record with the entry and the inputs. So nobody waits until `disk` has an erase:
a crash before that leaves the old record, and the next process sees that it does not fit.
- `settled()` waits until each call is on the line (part 1), and for nothing more. No update stays open for the store.
- Nothing is compared at the start of a process, and `WholeGraph::open_erases` stays empty. In the model too, `follow`
  begins again when there is a new object, and not before. Until then the readers read what the component had sent.

## The tasks, in this order

**1. Ports that nobody can read are not other ports** (G6, unit 61). First, because the comparison would erase without
it. A newer plugin of `big-orders` refuses the stored `size: 0`. The definition gets `size: 1`, which keeps the data.
`plan_by_loss` (`engine/update_plan.rs`) cannot read the ports for the old settings, calls them other ones, and says
`Loss::Data`. After it `plan_by_loss` leaves such ports out, and the word of the type counts. `other_ports` itself stays:
the preview of the engine asks it for the place in the flow.

**2. The runner keeps a record for each component** (L1, LG3): bytes that it never reads. The new names are a proposal.
   - One more row of the component in `stored_form/component.rs` (first byte 5, no name). `StoredData` has it, and
     `gets_its_data` (`world/from_store.rs`) puts it into the node, also for a place holder.
   - `Runner::built` takes it as one more argument (eight calls in tests and docs). `Runner::record_of` gives the one of
     the node. `Runner::has_record` is for an object that goes on: it changes the node, and never waits for the store.
   - **It is in the write of the new beginning, never in the one of the erase.** A loss makes two writes: the component
     leaves, and begins. With the record in the first, a crash between the two leaves a source whose record fits and whose
     epoch is the old one: it goes on, and its readers do not restart. The place is `is_erased` with `stays`.
   - **Each beginning writes it again**, because each erases all rows of the component: a complete restart (B6), a sender
     that is back (`world/sender_back.rs`), a new object. Otherwise the next process finds no record and erases what was
     counted since. So only `built`, `has_record` and `leaves` change the record of the node, and an erase does not.
   - A record that changes while the data stays goes with the next write of its component: `goes_with` adds it, before
     its early return. So it is on `disk` in the same write as the first thing that the object does with its new settings,
     and no write and no wait is added.

**3. The engine compares before an object is given to the runner** (LG2, LG3, G6).
   - `Wired::built` gets the `Configured` of the component from its three calls in `controller/launch.rs` (`take_place`,
     and two in the arm Create). In a logged graph it asks `record_of`. `Configured` answers whether the data stays, and
     with which record: one function in `made_with.rs`, which `Record::open` uses too. Without a record nothing stays.
   - `Mailbox::begins_again` decides nothing in a logged graph any more. In a memory graph it stays as it is.
   - A component whose plugin is missing gets no object, so it is not compared, and a change around it erases nothing (T1).

**4. New settings and a start bring the new record** (G6). `has_record` stands where 6-C1 tells the store: in the arms
Reconfigure and Start of `launch.rs`, and in `give_settings` (`reconcile/realize.rs`), before the object hears of it.
Nothing is compared here: when an input is another one, the runner has erased the data by itself (LG3).

**5. A preview says the loss also for a component without an object** (unit 61). `loss_on_disk`
(`management/runtime/update_planning.rs`) asks for the store that the component names, and in a logged graph it names none.
The log counts as a store on disk there (`log` of the topology). About three lines.

**6. The words**: the heads of `made_with.rs`, `controller/data_flow/logged.rs` and `stored_form/component.rs`; "An erase is
done when" in `graph-runner/src/lib.rs`; `Mailbox::begins_again`; `lib/AGENTS.md`.

If the time does not allow all, 5 is left, and you say so.

## What is not in this step

- Other ports and inputs: `built_with` and `gets_its_plan` get the record in part 5. What a start keeps of a place
  holder, the rename and the pruning: part 4. `open_erases` stays in the runner, without a caller.
- A newer plugin gives a component other ports: the runner begins it again in the first write of the process, without a
  record, so its first object begins once more. That costs a second restart and loses nothing.
- `graph-flow/`, the models and the rules pages. No new setting, and no new public name of `drasi-lib`.

## The tests

In a new file `controller/tests/logged/losses.rs`, with `Shop::that_counts`. `setting` loses the data, and `keptSetting`
does not. Each fails before its repair, or the report says why it passes.

| Test | What it shows |
|---|---|
| `lg3_a_loss_holds_over_a_crash_at_each_write` | `setting: 2`, and a crash at each write of the change and after each (`crash_at_write`, `crash_after_write`), with 0 and 2 steps behind: the next process counts from 1, and the one after it goes on. With `keptSetting: 2` each goes on. Once more with `begin_again("orders")`: its readers restart, also when the crash is between its two writes |
| `lg3_a_loss_without_an_object_holds_over_a_crash` | `vault` is away. `setting: 2`, then `keptSetting: 1`, then a crash: from 1 |
| `lg3_a_loss_while_the_store_is_away_holds` | `OpensBadly`, and no crash |
| `lg2_new_settings_are_on_disk_with_what_they_made` | `keptSetting: 2` for an object that works: the write of the next order has the record with it, and no write before |
| `lg2_a_reader_whose_sender_came_back_goes_on` | `orders` leaves and comes back, one more order, a crash: the count goes on |
| `g6_a_setting_that_the_type_refuses_now_loses_nothing` | task 1, with `Picky` in the last process |
| `g6_a_preview_tells_the_loss_without_an_object` | task 5 |
| `u56_a_loss_in_an_all_or_nothing_change_holds_over_a_crash` (3b) | A crash at each write of the change. The next process has the settings from before, and goes on only when `disk` has nothing of the loss. After the end of the change: from 1 |
| `u61_a_put_back_after_a_loss_begins_again` (3b) | The switch is made, `email` fails, and the change goes back: from 1, with the old settings. And the other way round: a component that the change took out without a loss has its rows after the put-back (by reading it loses them today) |
| `lg3_an_id_that_comes_back_begins_again` (3b) | The fourth case of the table, with `with_external_ids`. Also without a crash, when it is back while the line is full: the test of task 4 of part 1, if it is not there yet |

In `graph-runner/tests/runner/begins_from_store.rs`: `lg3_a_record_is_in_the_write_of_the_beginning` (each way of
beginning again, and a removal) and `lg2_a_new_record_goes_with_the_next_write_of_its_component`. Two tests count the
rows of a component, and get one more: `lg4_a_load_that_was_cut_begins_again` and `stored_of_a_step`.

## Done means

fmt; clippy of `drasi-lib`, `drasi-test-graph` and `drasi-graph-runner` with `--all-targets -- -D warnings`;
`python3 ci/check_code_names.py`; the tests of `drasi-graph-runner`; the whole judged run
`python3 lib/spec/conformance.py` once, 0 known differences, 0 not allowed; each new or changed test 50 times with 16 at
once (`repeat.py`). The long random runs are the primary's.

150 minutes. Stop then and report where you are. Stop before that when the flow core would have to change. The report:
for each row of the first table what the next process does now; what changed; each new test with what it said before;
your decisions; and one line for each thing that you found and left.
