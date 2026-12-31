# Two corrections of the join's window, tried on scratch models

YOUR FOLDER: `<work>/.overhaul/scratch/mw1/`. It holds a copy
of the design models, `spec/` (from `drasi-core/lib/spec`). Work ONLY there. Change no file of any tree
under `.overhaul/trees/` and nothing under `<work>/drasi-core`.
Your name is `mw1`; the primary agent is `main` (SendMessage, to: "main").

## Why

The owner of the design decides every change of a model, a property or a rule. Two things about the window
of the join are "known and not good", and a test of a tutorial story has now shown the first one on a real
query. Before the owner is asked, each correction is tried on a scratch copy of the models, so that the
question comes with what the models say. You change nothing that is accepted: you produce patches and
results.

Words: every component has a join in front of it. It takes the records of all inputs in the order of their
Source Time. With a window set (`reorderWindowMs`), it waits up to that long for an input that has given
nothing, so that a record that is a little late still comes in order; what comes after the wait is
delivered, marked late. The running example: `left` and `right` are read by `joined`; `audit` also reads
`left`.

The two points:

1. **The delay part counts as an input that lags.** A query does delayed work (`drasi.trueLater`): its delay
   part sends it a due notice through a port of its own, and the notice passes through the join as every
   input does. With a window set, the join therefore waits a whole window for the delay part whenever no
   notice is waiting, which is nearly always. Seen on a real query: two inputs, a window of 60 seconds, one
   record on each input, and nothing comes out until 60 seconds have passed. Correction to try: the join
   never waits for the delay part; a due notice takes its place by its time when it comes.
2. **The wait starts again for each record.** With a window of 200 milliseconds and a quiet `left`, `joined`
   takes five records a second from `right`, falls behind, and loses its place in the buffer of `right`.
   Correction to try: a window costs each record at most its length, counted from when the record arrived at
   the join.

Read first: `spec/AGENTS.md` (the working rules: integrity, what you may not do); `spec/README.md` (the
tools); `spec/rules/computation-graph.md` (the rules of the join, of delayed work and of a slow reader: find
them by their words, and give their codes in the report); `spec/rules/decisions.md` (search "window", "late",
"delay", "due notice", "join": the owner's words; never propose again what was replaced);
`spec/overhaul/choices.md` choices 19 and 23; `spec/mcg.qnt`, `spec/graph_flow.qnt` and
`spec/tutorial_graphs.qnt`; the notes on other systems under `spec/background/`.

## What to find out

A. **Where the models have each point.** Is the delay part in a model as a sender, or only in comments and in
   the rules page? Is the wait of the window in a model, and from when is it counted? Quote the lines. If a
   point is in no model, say so plainly: then the correction changes only words of the rules page, and that
   is a different question for the owner.
B. **Each correction as a patch** against the scratch copy (`patches/1.patch`, `patches/2.patch`,
   `patches/both.patch`; keep an untouched copy to diff against). Smallest change that states the correction.
   Change no property to make a run pass. If a property must change BECAUSE the correction changes what is
   true, say which and why, and keep it as a separate patch.
C. **Runs, with the simulator only** (`quint run`, or `python3 simulate.py` as the README says; one run at a
   time; fixed seeds; write the command and the last line of each run to `log/`). Never start TLC, `check.py`
   or `mutants.py`: they take every processor of the machine. For today's model and for each patch:
   - every invariant of the instances that have a join with two senders, with a buffer of ONE record and of
     TWO records;
   - the sustained case: `left` quiet, `right` busy, `audit` slow on `left`; many steps. Does `joined` keep
     up with `right`, fall behind, or lose its place? Does a record ever come out of order without its late
     mark? Does anything stop for good that should go on?
   - a witness for each correction: a run in which today's model waits and the patched one does not.
   Say how many runs and steps each line stands for. A simulator tries many orders, not every order: say so.
D. **What moves.** For each correction: the rules of the page and the lines of the register whose words
   would change, with the new words proposed in plain English (short sentences, the running example); the
   properties and witness lines of the models that would change; the tests of the code that pin today's
   behavior (search `graph-flow/` and `graph-runner/` of
   `<work>/.overhaul/trees/base-m25/drasi-core`, read only,
   for "window").
E. **Other systems at this point**, from the notes under `spec/background/` and from what you know (mark
   what is from memory): what a stream processor does with an input that gives nothing when it orders by
   time (an idle source, a watermark that does not move), and how it bounds the wait for one record. Two or
   three systems, two lines each.
F. **A price for each choice**, one sentence, so that the owner can choose: keep today's rule, correction 1,
   correction 2, both.

## Rules of the work

- Report only results you produced: the command you ran and the summary line of the runner. Say plainly what
  you could not confirm. Never weaken or rename a property, shrink an instance or change how a check judges.
- Tools: `quint` is on the PATH. Nothing is installed, nothing is committed, no `sudo`.
- The shell is zsh: `cd` into your folder in every command and quote globs.

## Report (final message, at most 40 lines)

First the answer to A in two lines. Then for each of the four choices: whether the invariants held (runs,
steps, buffer of one and of two), the sustained case in one line, and its price. Then what would move (D),
shortest form, with the file in your folder that has the full words. Then E in six lines. Then what you
could not confirm. Budget: 150 minutes.
