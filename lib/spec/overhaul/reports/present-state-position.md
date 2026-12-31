# Which position goes with the present state of a source with an outside database

A scratch model, checked with the simulator only. Files: `.overhaul/scratch-models/present-state/` (`present_state.qnt`, `runall.py`, `counts.tsv`). No repository file was changed.

## 1. The verdict

- **A and B break.** With A, `big-orders` applies changes twice. With B it loses changes, and it also applies changes twice.
- **C and D hold** as the brief has them: no view was wrong. But a start often ends in error, because the record that `big-orders` needs has left the buffer: `audit` passed it, and nobody knew that `big-orders` was coming.
- **One addition repairs most of that: the graph holds the reader's place from the moment it asks.** From the call of `present_state` on, no record leaves the buffer because it was passed. A push at a full buffer still drops the oldest record (S3).
- **Take D with the hold ("DH").** The source says one number, its log position, on each push and on the present state. The graph does the rest.
- **The price:** every record of such a source carries its log position, and that position must be one number that only goes up.

C with the hold ("CH") also holds. It is the choice if the graph must never compare log positions. Then the source keeps a table of places, waits for `run`, and must note log positions that carry no order (break 5).

## 2. The table

Each cell is for buffer 1 / buffer 2, with 3 × 20 000 runs for each size. The database makes 5 changes. "Reached" counts the runs in which the case happened. For the first two cases, `big-orders` had also finished its start and processed at least one record. For "gone", the start had ended, in error or not.

| Choice | `run` behind S | ahead, record still there | ahead, record gone |
|---|---|---|---|
| A at the call | **breaks**: wrong in 13 682 / 18 118 runs; reached 16 522 / 21 854 | buffer 1 no break seen, buffer 2 **breaks**: wrong in 0 / 834; reached 1 564 / 3 663 | not reached: the reader is pushed off first, and is in error |
| B at the end of the stream | **breaks**: wrong in 4 894 / 6 114; reached 12 009 / 15 011 | **breaks**: wrong in 5 165 / 7 953; reached 3 050 / 5 705 | **breaks every time**: 20 966 / 18 283 |
| C place named by the source | holds, it waits for `run`; reached 10 584 / 14 985 | holds; reached 1 868 / 5 360 | holds, in error; reached 9 443 / 6 413 |
| D log position S | holds; reached 15 435 / 20 587 | holds; reached 1 128 / 2 837 | holds, in error; reached 4 989 / 3 866 |
| CH (C and the hold) | holds; reached 10 486 / 14 770 | holds; reached 5 332 / 9 756 | holds, in error; reached 3 054 / 613 |
| **DH (D and the hold)** | holds; reached 15 495 / 20 091 | holds; reached 2 613 / 5 193 | holds, in error; reached 1 818 / 447 |

For B, "wrong" can be more than "reached", because a view can be wrong before a record is processed.

"Holds, in error" means that the start fails, the graph says so, and the view is never wrong. In no run of C, D, CH or DH did `big-orders` go on after the record was gone.

**The sustained case** (the database never stops within the run: 17 changes, 40 steps). The verdicts are the same: A and B break, and C, D, CH and DH have no wrong view in 60 000 runs for each size.

**How often a start ends in error**, as runs of 60 000 with at least one such start (buffer 1 / buffer 2):

| | C | CH | D | DH |
|---|---|---|---|---|
| 5 changes: all causes | 18 413 / 9 550 | 14 262 / 4 621 | 12 692 / 6 408 | 10 866 / 3 918 |
| 5 changes: record gone when the place is fixed | 9 443 / 6 413 | 3 054 / 613 | 4 989 / 3 866 | 1 818 / 447 |
| sustained: all causes | 27 866 / 15 057 | 23 939 / 10 743 | 18 451 / 8 970 | 16 505 / 6 543 |

What is left with DH is a buffer too small for the load: the price of S3 that every loading reader pays. These buffers are tiny on purpose, so read the numbers as a comparison and not as a rate.

**No hang.** I checked it as an invariant: when the database has stopped and neither `run`, `big-orders` nor a user's start request has anything left to do, `big-orders` is running with the right view. With 5 changes every run of 40 steps came to that point (60 000 of 60 000), for every choice. A, C, D, CH and DH passed. (B passed the "running" part; its view is wrong.) A failed start counts as "something left to do": the user starts it again.

## 3. The breaks, in words

These are the shortest runs that I found by lowering the number of steps.

1. **A, `run` behind S.** The database changes order o2 (log 1). `run` has not read it. `big-orders` asks: the position is 0. The snapshot is as of 1 and has the change. `run` pushes log 1. `big-orders` processes it. **It has change 1 twice.**
2. **A, `run` ahead, record there (buffer 2).** The same, and the database makes change 2. `run` pushes 1 and 2 before the load begins. `big-orders` starts at position 0. **It has change 1 twice.**
3. **B, `run` behind S.** Change 1 is in the snapshot. The stream ends before `run` pushes it, so the position is 0. `run` pushes log 1. **`big-orders` has change 1 twice.**
4. **B, `run` ahead (there or gone).** The snapshot is as of 0. The database makes change 1, and `run` pushes it while the stream is read. The stream ends, and the position is after that record. **`big-orders` never gets change 1.** Whether `audit` has passed the record makes no difference.
5. **C, when `run` notes only the changes of `orders`.** The last change of the database is in another table. The snapshot is as of 5, and the last place that the source noted is for log 3. **The start waits for ever.** Seen in 11 476 / 7 323 of 60 000 runs for C, and 9 722 / 5 002 for CH. D cannot do this: it does not wait.

Two parts of the design that I took out, to see that they are needed (both on D):

- **The check "has a record after S left the buffer?"** Without it `big-orders` goes on with a gap: 343 of 20 000 runs with the hold (buffer 1), 1 197 without the hold (buffer 2).
- **When the hold is judged.** If a push that drops a held record fails the start at once, before S is known, starts fail that need not: in 12 270 / 4 189 of 60 000 runs for DH and 23 617 / 10 671 for CH. So the graph judges when it knows S.

## 4. What the author writes, and what the graph does

Not compiled. The names are proposals. This replaces `run` and `present_state` of section 1.6. The field `places`, the wait, the limit of 10 000 and "too late" all go.

```rust
async fn run(&self, out: &Outputs) -> Result<()> {
    let from: u64 = out.state().get("log").await?.unwrap_or(0);
    let mut log = self.db()?.log_after(from).await?;
    while let Some(commit) = log.next().await {
        let commit = commit?;
        out.push("orders", commit.changes).as_of(commit.end).with_state("log", commit.end).await?;
    }
    Err(Error::retryable("the log of the database ended"))
}

async fn present_state(&self, _: &str, _: &StateView) -> Result<Present> {
    let table = self.db()?.read_all().await?; // one read, as the table is at `table.at` in the log
    Ok(Present::as_of(table.at, table.rows))
}
```

The graph:

1. When it calls `present_state`, it puts the reader at the end of the buffer. From then on no record leaves because the other readers passed it. A push at a full buffer still drops the oldest record, and the reader's place moves up with it.
2. For each buffer it remembers the log position of the last record that left.
3. When it gets S: if a record after S has left, the reader has lost its place (S3). If not, the reader starts at the first record after S.
4. Records at or before S count as passed for this reader, also those that `run` pushes later.
5. From then on B5 and S3 hold as they are.

**Is section 1.6 right as it stands?** Its data is right: it is choice C. Three things are not:

- The page does not say that the graph holds the place during the call. Without that, "too late" is common even with a large buffer: with only fast readers the buffer is almost empty.
- The wait hangs if `log_after` leaves out commits of other tables. The page does not say that it must give them.
- The limit of 10 000 places is not tied to the size of the buffer. With a larger buffer a start can fail although the record is still there.

If you keep `Present::at`, the code can stay, with the hold in the graph, the sentence about other tables, and the limit tied to the buffer. `Present::from` is right for a state that the graph keeps (1.5). For a source with an outside database it is choice A, and it breaks without an error.

## 5. Other systems at this join

General knowledge, not looked up.

| System | How it lines up the snapshot and the changes | Closest to |
|---|---|---|
| PostgreSQL logical replication | Creating the slot gives a snapshot and the log position that matches it. The slot keeps the log from there. | D and the hold |
| Debezium, snapshot then streaming | It notes the log position with the snapshot, then streams from that position. The database must still have the log. | D |
| Netflix DBLog, Debezium incremental snapshots | It writes a low and a high watermark into the log around each chunk. Rows of the chunk that also changed between the two are dropped. | D in spirit, done in the log stream itself. It relies on whole rows by key. |
| Flink CDC hybrid source | Each chunk has a low and a high log position. Afterwards, changes at or before the chunk's high position are filtered out. | D: the same passing over |

## 6. What I did not check

- Simulator only: no proof. Buffers of 1 and 2, two orders, one starting reader, one other reader.
- The seeds are far apart on purpose. With 0x1, 0x2 and 0x3 the counts were almost the same, so those seeds seem to repeat the same samples.
- An old snapshot (from a read replica) was run with 5 changes: CH and DH had no wrong view; a start that needed a record that had left ended in error (DH: 29 431 / 14 778 runs). Not covered: a source whose log begins in the middle, with a snapshot from before that point. The graph never saw those changes and cannot notice the gap.
- One commit that is split over several pushes, and a snapshot in the middle of a commit.
- A log position that is not one number, such as one for each partition. DH as written does not cover it. CH might.
- The join and Source Time (S1), a restart of `run` or of `orders` during a load, the switch, a resize, and the logged graph, where the log position and S must be stored too.
- Whether a start that keeps failing under a constant stream ever succeeds. It depends on the size of the buffer and the speed of the load.
- That the model's full-row updates in real use would hide some double changes of A. The model adds amounts, so that every double change shows.
