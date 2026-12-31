# Survey: what an operator sees of the data, on the new data path

You are `ob1`. You READ and you write ONE file: `<work>/.overhaul/surveys/observation.md`.
You change no other file, build nothing, run no test, commit nothing, install nothing, never run `sudo`,
never start TLC, `check.py` or `mutants.py`. Budget: 90 minutes.

Read the tree `<work>/.overhaul/trees/m27-try/drasi-core` (a frozen copy with no `.git`). Other engineers
change other copies at the same time; do not read their copies.

## Why

`drasi-lib` runs a graph of components: sources, continuous models (a Continuous Query is one) and
reactions. The data between them moves on a new data path (`graph-runner/` over `graph-flow/`), which follows
formal design models. The older loops that moved the data are deleted, and with them went the metric series
and the spans that only they fed. The list of what went is
`<work>/.overhaul/scratch/op-26/lost-observation.md`:
49 entries, 37 with no counterpart today (10 metric series and 16 spans among them).

Today an operator gets, for the data: the counts of `DrasiLib::component_metrics` and `progress_metrics`
through the API, the log lines of `controller/component_log.rs` (a failure, a retry, a slow reader, a lost
place, a wait), the metrics around the six hooks (calls, time, errors, `drasi.component.up`, `.info`), and
what a component's own code emits (the emitter of metrics of a plugin, its spans, the span for a unit of its
own work). No series and no span tells of a record.

The owner's words that bind this work:
- "we must ensure the graph provides excellent and accessible information about why a graph is not working".
- On a reader that is too slow: "we must ensure it is logged, because the operators may want to create a
  second source to connect the slower receivers to." A sender can find out where each reader is in its
  buffer and how many records it handles each second; the graph finds slow readers.
- DrasiLib must be "both more powerful/capable and easier to program against". No hacks, one way to do each
  thing, no old code kept for compatibility: everything is a breaking change.
- "We should avoid taking responsibility in the framework for external obligations beyond our control": what
  an outside system did is the component's to tell, through its own emitter.
- An API is shown at its call site before it is built. Here the "call site" is what an operator sees: the
  name of a series, its unit, its labels, one example line of what a scrape or a trace shows.

The plan has this as step 8.6 (`lib/spec/overhaul/plan.md`): the runner tells its events, and ONE subscriber
in `drasi-lib` feeds the series and opens one span for a step. Your survey says exactly what to build.

## Read first

1. The list of what went (above), all of it.
2. `lib/AGENTS.md` (the lines on telemetry, metrics, logs and roles: "one owner per actual boundary",
   "never derive counters from coalesced inspection watches", the labels `component_role` and
   `component_kind`); `lib/spec/overhaul/call-sites.md` (search "telemetry", "metrics", "watch", "logs",
   "component_metrics", "progress_metrics": what a host and an author write today, and question 23 at the
   end); `lib/spec/rules/computation-graph.md` (the parts of a component: the join, a step as one
   transaction, the buffer of an OUT port and the position of each reader, a lost place, the tools of a
   sender G-rules, Source Time and Graph Time, "late").
3. The code: `graph-runner/src/observed.rs` and every place that makes one of its events; what
   `graph-runner` already counts (`component_metrics`, the rates of the readers); how
   `lib/src/graph/engine/controller/data_flow.rs` reads the runner's events (one task for each graph);
   `lib/src/observability/` as it is now (`telemetry.rs`, `operations.rs`, `worker.rs`,
   `plugin_telemetry.rs`, the metric registration context); the metric catalogue of the contracts
   (`components/contracts/src`, search "drasi.queue", "drasi.component", "drasi.pipeline", "drasi.query");
   `TelemetrySettings` and the keys under `instance.telemetry` (profile, tracing, metrics, excludeMetrics,
   sampling, traceDirectives, linkLimits); how a record carries a trace context today, if it does (the
   contract's record, its id chain, `otel-context`); the query component
   (`components/continuous-models/query/src`): what it emits itself today.
4. `docs/reference/telemetry.md` (read only; it describes the OLDER series: it shows what an operator was
   promised, and it is not edited).

## What the survey says

1. **The boundaries.** Each moment of the new data path at which something an operator cares about happens,
   with the file and function that is its one owner: a push of a source (accepted, refused, why), a record
   taken by a join, a record marked late, a step of a component (begins, ends, fails; how many records it
   sent), a record sent on an OUT port, a transform or a schema that refuses a record, a place lost, a
   buffer resized, the load of starting data (begins, ends, how many rows), a begin again, a due notice, a
   reaction's step, and for the logged graph later a write of the store. For each: is there an event of the
   runner today, and what does it carry.
2. **The catalogue, as an operator sees it.** A table of series: name, kind (counter, histogram, gauge),
   unit, labels, the boundary that feeds it, and one example line. A table of spans: name, what starts and
   ends it, its parent or its link, its attributes. Rules for it:
   - Start from what an operator needs to answer five questions: is data flowing; where is it slow; who is
     behind and by how much; what was dropped or refused and why; how long from a source to the end of a
     reaction. Then check the 37 entries that have no counterpart: each is in the catalogue, or has one line
     why not (for example: it was a detail of a mechanism that is gone).
   - A series that keeps its meaning keeps its name from the old catalogue. One that changes its meaning
     gets a new name, never an old name with a new meaning.
   - Labels are bounded: a component, its role and kind, a port. Never the id of a record, a row or a key.
   - Counts that `component_metrics` already has are the SAME numbers, fed from the same place, never a
     second count beside it.
   - The cost when telemetry is off, and at the default profile, for one record: say it for each entry
     (nothing, one atomic add, one clock read, an allocation). The fast path of a record must not pay for
     spans that nobody samples.
   - What the query component should emit itself through the emitter of a plugin (the time of its
     evaluation, of its commit; its rows), and what the framework can know without it.
   - The time from a source to the end of a reaction: from which time (Source Time of the record, or the
     Graph Time at which the push was accepted) to which, and how a record that fans out and joins is counted.
     Give the choices with their price; recommend one.
   - Traces: how the context of the change that a source accepted reaches the step of a reaction, through the
     id chain of a record or beside it; one span for a step, linked to what started it; what a batch of
     records does to that. Say what exists and what must be added to the contract's record, if anything.
3. **What leaves.** The names of the old catalogue that get no series, the two settings of
   `TelemetrySettings` without effect, each key under `instance.telemetry` with what it does on the new path
   (works as before, works differently, has no effect).
4. **Steps.** A table as in the other surveys: step, what it does, files it writes, rough size, what must be
   before it, what can run beside it. One writer at a time in `graph-runner/src/world.rs` and in
   `controller/data_flow.rs`: other engineers are in those files now, so say which of your steps need them
   and which do not. The first step is the page: the catalogue as section of `lib/spec/overhaul/call-sites.md`.
5. **Tests.** How each series and span is tested through the public API with the scripted components
   (`components/scripted/`) and the test graph (`components/test-graph/`): the names of the tests, one line each.
6. **What is the owner's to decide**, as short questions with lettered choices and your recommendation, in
   plain words with the running example (`orders` is read by `big-orders` and `audit`; `email` reads
   `big-orders`). Only real choices of what an operator gets, never a question of how to build.
7. **What I could not confirm.** Plainly.

## Form

Plain English, short sentences, no line numbers of code in running text (file and function names instead),
at most 400 lines. Report only what you read: for each claim about the code, the file and the function. Your
final message is at most 20 lines: the number of series and spans you propose, how many of the 37 come back,
the first step, the three largest risks, and the questions for the owner by name.
