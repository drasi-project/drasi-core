# Plan 8.2, first half: the 20 findings of the random runs (engineer r82, tree `vj` = m55-try; 2026-12-31)

Each has an `#[ignore]`d test in `components/test-graph/tests/random_runs/findings.rs`. None is repaired.
Example graph: `orders` -> `big-orders` -> `email`. Seeds are from before the case was left out of the runs.

| # | Rule | Finding | Test |
|---|---|---|---|
| 1 | P9 | a stop of `orders` during a change is accepted, then the graph starts it again | `p9_a_stop_during_a_change_is_carried_out` |
| 2 | T3 | a removal during another change is accepted and never carried out; `settled` errs for good | `t3_a_removal_during_a_change_is_carried_out` |
| 3 | T3 | `stop` of `email` fails in its removal; after the retry it stays in the graph | `t3_a_removal_goes_on_after_a_stop_that_failed` |
| 4 | P13 | `big-orders` failed and its `stop` failed too; after the retry it is Stopped with nothing to fix | `p13_a_failure_is_still_told_after_a_stop_that_failed` |
| 5 | P13/G9 | failed `big-orders` forgets its failure when `orders` leaves and returns | `p13_a_failure_is_still_told_after_the_sender_left_and_came_back` |
| 6 | T1 | a live setting of a failed (or starting) component is refused with an internal error | `t1_a_live_setting_of_a_failed_component_is_accepted` |
| 7 | W3 | a stop of Blocked `big-orders` (it ran before) makes it Stopped; nothing names the missing `orders` | `w3_a_reader_without_its_sender_is_blocked_after_a_stop` |
| 8 | P12 | a live setting of Blocked `big-orders`: the graph never settles | `p12_a_live_setting_of_a_blocked_reader_comes_to_a_rest` |
| 9 | P9 | a stop of `big-orders` after a panic answers Ok and changes nothing | `p9_a_stop_of_a_damaged_component_is_carried_out` |
| 10 | P12 | `settled` answers while the graph still tries `big-orders` again | `p12_a_graph_that_tries_a_component_again_is_not_settled` |
| 11 | P5 | a reader whose two senders left in two changes stays Stopped when both are back; never settles | `p5_a_reader_starts_again_when_both_senders_are_back` |
| 12 | UF5 | `big-orders` loses its place while it gets a new object: Stopped, nothing to fix (timing: passed 2 of 5) | `uf5_a_place_lost_in_a_switch_is_told` |
| 13 | G9 | stopped `email` lost its place, both senders left and returned: no start ever works ("the graph has no ComponentId") | `g9_a_stopped_reader_can_start_after_its_senders_came_back` |
| 14 | P9 | the `stop` the user asked for panicked; a later setting change starts `big-orders` | `p9_a_change_does_not_start_what_the_user_stopped` |
| 15 | P5 | new `big-orders` cannot be built and `orders` leaves in the same change: the old object keeps running | `p5_a_reader_that_keeps_its_old_object_is_blocked` |
| 16 | P5, choice 37 | stopped `big-orders` gets a new object the second time `orders` returns (found by a probe, no seed) | `p5_a_stopped_reader_keeps_its_object_each_time` |
| 17 | P9 | if that new object fails once in a way that can pass, stopped `big-orders` is started | `p9_a_second_build_does_not_start_what_the_user_stopped` |
| 18 | G9 | `big-orders` loses its place while a live setting waits: no start works, `fix` says ChangeDefinition | `g9_a_place_lost_during_a_live_change_is_told` |
| 19 | P12 | `settled` answers before the graph has seen that a `run` ended at once | `p12_a_graph_whose_run_has_ended_is_not_settled` |
| 20 | P12 | as 18, but the start works and then the graph never settles (38 of 50 tries) | `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest` |

r82's numbers on its tree: all 39 passed, 20 skipped; clippy and fmt exit 0; stress x10 and x30 passed; judge of states:
37783 changes, 24 of the model's 36 kinds, 0 not allowed. 40 seeds x 60 lines, 5 to 8 s per test in debug.
About 7 to 9% of scripts end early at a known finding, nearly all at finding 4.
Not confirmed by r82 (seen once, not explained): a hook after a rest that no line named (Small 23797); a start of a
damaged object (Small 21111); "reconciliation did not reach its processing or cleanup boundary before the deadline"
(Small 10988; OTel 2130/41).
By hand: `DRASI_RANDOM_SEED=1000 DRASI_RANDOM_SCRIPTS=2000 cargo test --locked -p drasi-test-graph --test random_runs observability -- --nocapture`
