#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Write runs of the models of the flow, which the tests of this crate replay on the code.

The models are lib/spec/mcg.qnt and lib/spec/lcg.qnt (the flow alone, of the
memory graph and of the logged graph), and lib/spec/graph_flow.qnt,
lib/spec/unit_flow.qnt and lib/spec/graph_flow_logged.qnt (the flow with the
states of the components, the last one of the logged graph). The
committed runs are the files beside this script, one for each example graph. A
test run reads only them and needs no Quint. Write them again after a change of
a model:

    python3 graph-flow/tests/runs/make_runs.py

A long campaign writes many fresh runs to a folder outside the repository, and
the same test replays them:

    python3 graph-flow/tests/runs/make_runs.py --out /tmp/runs --samples 300 --seed 0x100 --all
    DRASI_FLOW_RUNS=/tmp/runs cargo nextest run --locked -p drasi-graph-flow -E 'test(/^replay::/)'

The example graphs are those of the models, and the wider ones of
`wide_graphs.qnt` beside this script. When Quint fails for one graph, the script
ends with an error code and changes no file.

What the script adds to a model. Quint reads a copy of the model in a
temporary folder. The copy has two more variables, which only read the world:
`given`, the constants of the example graph, and `seen`, what the guards and
the questions of the model (S4, S7, S9) say about the state before each step.
So the test builds the example graph from the model's own constants, and it
also checks that the code refuses an action exactly when the model does. The
steps are the model's own: the action `step`, unchanged. For the models
with states, `seen` also says what the flow sees of each component: its state
(`reports`), what the model's `follow` has to do for it (`events`), and whether
its `stop` may return. `says` has what the properties of a removal ask of the
states beside that, a list of words for each component (P5), and `due` whether
the model's flow has still to hear that a component leaves or is paused.

In a run of the models with states, `do` is `state` for a step of the
states, `follow` for the step of the flow after it, and else the name of the
action. `joint` has the fields of the joint state `g` that differ.

In a run of the two models of the logged graph, a step also has what differs of
`disk` (its fields, as in `set`) and of `accepted`, and `line`, how many steps
are on the line of writes. The script checks that the line holds the worlds
after the steps that were put on it, so their number says what the line is.

The form. Quint's ITF form is about ten times too large to commit. A file is
one JSON object: `graph`, `given`, `seed`, and `runs`. A run is a list of steps.
Each step has `do` (the action, `init` for the first), `picks` (the values it
picked), `set` (the fields of the world that differ from the state before, each
whole) and `seen` (what the model says about the state after this step, again
only the fields that differ; the last step of a run has none, because the model
says it one step later). A map with the keys 0 to N - 1, a set and a tuple are
lists; any other map is a list of [key, value] pairs.

Which runs. Quint makes `--samples` random runs with the seed, and the script
drops the ones that are there twice. It asks for every run: when it asks for
fewer, Quint hands over the longest, and those are the runs in which no reader
loses its place. Without `--all` the script first keeps, for each situation of a
removal (`removals`), the run that has it most often. Then it keeps, one after
the other, the run that adds the most kinds of steps that no kept run has (a
kind is the action, its picks and what every component was doing), up to `--keep`.
A step of the states alone is no kind: the flow does nothing in it.
Of runs that add the same number it takes the longest. For the steps that a
random run seldom takes it also makes runs with a part of the steps (`LATE`,
`IN_A_DRAIN`, `REMOVALS`).
Of a wider graph it first keeps, for each situation that the graph is there
for (`situations`), the run that has it most often.
"""

import argparse
import collections
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
SPEC = HERE.parents[2] / "lib" / "spec"
WIDE = "wide_graphs.qnt"
MODELS = ("mcg", "graph_flow", "unit_flow", "lcg", "graph_flow_logged")
SAMPLES = {"mcg": 1000, "graph_flow": 300, "unit_flow": 300, "lcg": 300, "graph_flow_logged": 150}
JOINED_MODELS = ("graph_flow", "unit_flow", "graph_flow_logged")
LOGGED_MODELS = ("lcg", "graph_flow_logged")

# The guards are the model's own, with the bounds of the instance in them.
ADDED = """
  var given: { n: int, connections: Set[Conn], size: Port -> int, grows: Set[int], sizes: Set[int], maxResizes: int, maxStarts: int,
    noBootstrap: Set[int], fromProvider: Set[int], window: int, readAhead: int, changes: int -> int, time: (int, int) -> int,
    skips: Set[(int, int, int)], offAtFirst: Set[int], targets: Set[int], commands: Set[str], maxCommands: int,
    maxFailures: int, maxRestarts: int }
  type Seen = { create: Set[int], take: Set[Conn], process: Set[int], hold: Set[int], begin: Set[int], openStreams: Set[int],
    finishLoad: Set[int], restart: Set[int], finishDrain: Set[int], recover: Set[int], tick: bool, command: Set[(int, str)],
    failure: Set[int], restartProcess: bool, startAgain: Set[int], resize: Set[(Port, int)],
    doing: int -> str, slow: Set[Conn], toProcess: Conn -> int, wouldLose: Set[Conn] }
  var seen: Seen
  pure def seenIn(x: World): Seen = {
    create: ALL.filter(c => canCreate(x, c)), take: CONNECTIONS.filter(k => canTake(x, k)),
    process: ALL.filter(c => canProcess(x, c)), hold: ALL.filter(c => canHold(x, c)),
    begin: ALL.filter(c => canBegin(x, c)), openStreams: ALL.filter(c => canOpen(x, c)),
    finishLoad: ALL.filter(c => canFinishLoad(x, c)), restart: ALL.filter(c => canRestart(x, c)),
    finishDrain: ALL.filter(c => canFinishDrain(x, c)), recover: ALL.filter(c => canRecover(x, c)), tick: canTick(x),
    command: tuples(ALL, Set("start", "stop", "drain")).filter(((c, what)) => canCommand(x, c, what)),
    failure: ALL.filter(c => canFail(x, c)), restartProcess: canRestartProcess(x),
    startAgain: ALL.filter(c => canStartAgain(x, c)),
    resize: tuples(PORTS, SIZES).filter(((p, n)) => canResize(x, p, n)),
    doing: ALL.mapBy(c => doing(x, c)), slow: slow(x),
    toProcess: x.placed.mapBy(k => toProcess(x, k)), wouldLose: PORTS.map(p => wouldLose(x, p)).flatten() }
  action initSeen = all { init, seen' = seenIn(FIRST), given' = {
    n: N, connections: CONNECTIONS, size: PORTS.mapBy(p => SIZE.get(p)), grows: GROWS, sizes: SIZES, maxResizes: MAX_RESIZES,
    maxStarts: MAX_STARTS, noBootstrap: NO_BOOTSTRAP, fromProvider: FROM_PROVIDER, window: WINDOW, readAhead: READ_AHEAD,
    changes: ALL.mapBy(c => CHANGES.get(c)),
    time: tuples(ALL, 1.to(10)).filter(((c, i)) => i <= CHANGES.get(c)).mapBy(k => TIME.get(k)),
    skips: SKIPS, offAtFirst: OFF_AT_FIRST, targets: TARGETS, commands: COMMANDS, maxCommands: MAX_COMMANDS,
    maxFailures: MAX_FAILURES, maxRestarts: MAX_RESTARTS } }
  action stepSeen = all { step, seen' = seenIn(w), given' = given }
"""

# For the two models with states. `F` is `mcg` there. The model's own guards and
# events, with the bounds of the instance only where `mcg` has them.
JOINED = """
  var given: { n: int, connections: Set[(int, int, int)], size: (int, int) -> int, grows: Set[int], sizes: Set[int],
    noBootstrap: Set[int], fromProvider: Set[int], window: int, readAhead: int, changes: int -> int, time: (int, int) -> int,
    skips: Set[(int, int, int)], offAtFirst: Set[int], keeps: Set[int] }
  type Seen = { create: Set[int], take: Set[(int, int, int)], process: Set[int], hold: Set[int], begin: Set[int], openStreams: Set[int],
    finishLoad: Set[int], restart: Set[int], finishDrain: Set[int], tick: bool, command: Set[(int, str)],
    reports: int -> (str, bool, bool), events: int -> (str, str, str), due: int -> Set[str], says: int -> Set[str], mayReturn: Set[int] }
  var seen: Seen
  def seenNow: Seen = {
    create: ALL.filter(c => inStep and F::canCreate(F::w, c)), take: CONNECTIONS.filter(k => inStep and F::canTake(F::w, k)),
    process: ALL.filter(c => inStep and F::canProcess(F::w, c)), hold: ALL.filter(c => inStep and F::canHold(F::w, c)),
    begin: ALL.filter(c => inStep and not(waitsForAnObject(c)) and F::canBegin(F::w, c)), openStreams: ALL.filter(c => inStep and F::canOpen(F::w, c)),
    finishLoad: ALL.filter(c => inStep and not(waitsForAnObject(c)) and F::canFinishLoad(F::w, c)), restart: ALL.filter(c => inStep and F::canRestart(F::w, c)),
    finishDrain: ALL.filter(c => inStep and F::canFinishDrain(F::w, c)), tick: inStep and F::canTick(F::w),
    command: @COMMAND@,
    reports: ALL.mapBy(c => (@STATE@, @ABORT@(c), @OBJECT@)),
    events: ALL.mapBy(c => (flowEvent(c), objectEvent(c), @ERROR@)),
    due: ALL.mapBy(c => Set(("leaves", leavingChange(c)), ("pause", @PAUSE@)).filter(x => x._2).map(x => x._1)),
    says: ALL.mapBy(c => @SAYS@.filter(x => x._2).map(x => x._1)),
    mayReturn: ALL.filter(c => @STATE@ == "Stopping" and flow(c) == "Off") }
  action initSeen = all { init, given' = {
    n: N, connections: CONNECTIONS, size: CONNECTIONS.map(k => (k._1, k._2)).mapBy(p => SIZE.get(p)), grows: Set(), sizes: Set(),
    noBootstrap: NO_BOOTSTRAP, fromProvider: @PROVIDER@, window: WINDOW, readAhead: 1, changes: ALL.mapBy(c => CHANGES.get(c)),
    time: tuples(ALL, 1.to(10)).filter(((c, i)) => i <= CHANGES.get(c)).mapBy(k => TIME.get(k)),
    skips: Set(), offAtFirst: @OFF@, keeps: @KEEPS@ },
    seen' = { create: Set(), take: Set(), process: Set(), hold: Set(), begin: Set(), openStreams: Set(), finishLoad: Set(), restart: Set(),
      finishDrain: Set(), tick: false, command: Set(), reports: Map(), events: Map(), due: Map(), says: Map(), mayReturn: Set() } }
  action stepSeen = all { step, seen' = seenNow, given' = given }
"""
FILL = {
    "graph_flow": {
        "COMMAND": """tuples(ALL, Set("start", "stop", "drain")).filter(((c, what)) => inStep and comp(c).state != L::NotInGraph
      and (if (what == "start") not(g.on.contains(c)) else (g.on.contains(c) or (what == "stop" and flow(c) == "Draining"))))""",
        "STATE": "comp(c).state", "ABORT": "aborted", "OBJECT": "comp(c).object", "ERROR": "errorEvent(c)",
        "PAUSE": "pauseChange(c)",
        "SAYS": """Set(("removed", isRemoved(c)), ("active", L::isActive(comp(c).state)), ("blocked", comp(c).state == L::Blocked),
      ("paused", isAtPause(c)), ("aborts", comp(c).aborts), ("stalled", comp(c).stalled),
      ("onItsWay", L::isOnItsWay(L::s.components, c) or L::waitsForOneOnItsWay(L::s.components, c)),
      ("excused", comp(c).failure != L::NoFailure or isGivenUp(c) or comp(c).aborts or L::s.shutdown or not(comp(c).toRun)),
      ("restartWaits", restartWaits(c)), ("wasStarting", L::s.before.get(c) == L::Starting), ("wasPaused", L::s.before.get(c) == L::Quiesced))""",
        "PROVIDER": "FROM_PROVIDER", "OFF": "OFF_AT_FIRST", "KEEPS": "Set()",
    },
    "unit_flow": {
        "COMMAND": "Set()",
        "STATE": 'if (not(U::inGraph(c))) "NotInGraph" else if (runs(c)) "Running" else if (U::stops(c)) "Stopping" else "AtRest"',
        "ABORT": "U::stoppedAtOnce", "OBJECT": "U::hasObject(c)", "ERROR": 'if (errorDue(c)) "fail" else ""',
        "PAUSE": "false", "SAYS": 'Set(("removed", U::isRemoved(c)), ("stalled", U::stopHasFailed(c)), ("restartWaits", restartWaits(c)))',
        "PROVIDER": "Set()", "OFF": "Set()", "KEEPS": "KEEPS",
    },
}
FILL["graph_flow_logged"] = dict(FILL["graph_flow"], COMMAND="""tuples(ALL, Set("start", "stop", "drain")).filter(((c, what)) =>
      inStep and comp(c).state != L::NotInGraph
      and (if (what == "start") not(g.on.contains(c)) else (g.on.contains(c) or (what == "stop" and flow(c) == "Draining")))
      and (not(runs(c)) or room))""")
JOINT = ("on", "live", "fresh", "born", "errors")

# What the actions of the logged graph ask beside the guards of the shared part (L2, L3, L6, A15). `F::` is what the model with
# states calls `lcg`, and nothing in `lcg` itself.
LOGGED_GUARDS = {
    "canCreate": "room and not(F::waitsForDiskToPush(c))",
    "canTake": "F::mayTake(k)",
    "canProcess": "room and not(F::waitsForDiskToPush(c))",
    "canBegin": "room and F::mayTakeItsPlace(c)",
    "canOpen": "(not(F::fromInputs(c)) or F::mayTakeItsPlace(c))",
    "canFinishLoad": "room and (not(FROM_PROVIDER.contains(c)) or F::mayTakeItsPlace(c))",
    "canRestart": "room",
    "canFinishDrain": "room",
    "canCommand": "room",
    "canStartAgain": "room",
    "canResize": "room and not(F::aReduceWouldDropWhatDiskLacks(p, n))",
}
LOGGED_SEEN = """store: F::line != [],
    accept: ALL.filter(c => F::isSource(c) and F::accepted.get(c) < F::disk.made.get(c)), """
# For the model with states: whether the step `follow` waits for the store.
FOLLOWS = """{ val c = F::least(behind, N) not(inStep) and (room or (flowEvent(c) == "" and errorEvent(c) != "end" and objectEvent(c) != "erased"
      and not(objectEvent(c) == "new" and not(keeps(c))))) }"""

# In a random run the user's requests mostly come before there is data, and a crash ends what they began. So for this graph the
# script also makes runs with a part of the model's steps: no crash, and a request only when the graph has failed a component for
# its error, a component has read a record, or the source has pushed all its changes.
LATE = ("graph_flow_logged_stop",)
# No random run of these two graphs had a stop in a drain (F2): both commands come before `big-orders` has something to process.
# So the script also makes runs in which the commands come only when it has.
IN_A_DRAIN = ("graph_flow_drain_stop", "graph_flow_logged_drain_stop")
STEP_IN_A_DRAIN = """
  def hasToProcess: bool = ALL.exists(c => flow(c) != "Off" and (F::w.inside.get(c) != [] or F::inputsOf(c).exists(k => F::canTake(F::w, k))))
  action stepInADrain = all { @STEP@, seen' = seenNow, given' = given }
"""
# Nor does a random run often remove a component that has still something to do (P5, G5). For these graphs the script also makes runs
# in which a request and a failure come only when a component has a record to process, or a component works for a removal already.
REMOVALS = ("graph_flow_pause", "graph_flow_pause_chain", "graph_flow_remove_retry", "graph_flow_remove_drain", "graph_flow_two_senders",
            "graph_flow_short_cut", "graph_flow_ways", "graph_flow_ways_chain", "graph_flow_ways_join", "graph_flow_diamond_remove_together",
            "graph_flow_logged_ways", "graph_flow_logged_remove_failure", "graph_flow_logged_short_cut")
STEP_REMOVAL = """
  def hasWork: bool = hasToProcess or ALL.exists(c => L::worksForARemoval(L::s.components, c))
  def isDraining: bool = inStep and hasToProcess and ALL.exists(c => isRemoved(c) and flow(c) == "Draining")
  action stepRemoval = all { @REMOVAL@, seen' = seenNow, given' = given }
"""
STEP_LATE = """
  def isLate: bool = or {
    g.errors != Set(), ALL.exists(c => F::w.inside.get(c) != []), ALL.forall(c => F::w.made.get(c) == CHANGES.get(c)) }
  action stepLate = all {
    if (not(inStep)) any { follow, all { diskStep, L::s' = L::s, g' = g } }
    else any {
      all { if (isLate) any { stateStep, request } else stateStep, F::inMemory(F::w, F::notes), g' = noted },
      all { dataStep, L::s' = L::s },
      command,
    },
    seen' = seenNow, given' = given }
"""

STEP_OF = {
    "graph_flow": """if (not(inStep)) follow else any {
      all { stateStep, F::w' = F::w, g' = noted }, all { dataStep, L::s' = L::s }, all { hasToProcess, command } }""",
    "graph_flow_logged": "if (g.stopped != Set()) step else stepWithoutACrash(hasToProcess)",
}
REMOVAL_OF = {
    "graph_flow": """if (hasWork or not(inStep)) any { step, all { isDraining, L::stopFails, F::w' = F::w, g' = noted } }
      else any { ownStep, all { L::requestAdd, F::w' = F::w, g' = noted } }""",
    "graph_flow_logged": """if (isDraining) any { step, all { L::stopFails, F::inMemory(F::w, F::notes), g' = noted } }
      else if (ALL.exists(c => isRemoved(c))) step else if (hasWork or not(inStep)) stepWithoutACrash(hasWork)
      else any { ownStep, all { L::requestAdd, F::inMemory(F::w, F::notes), g' = noted } }""",
}

# The same for the wider graphs. A random run takes the crash early, before there is anything to lose. Each of these is a part of
# the model's steps too: the crash, the requests and the commands come only at the moments that the graph is there for.
STEPS_OF_WIDE_GRAPHS = {
    "logged_deep": ("stepSeen", "stepWithLateRecords"),
    "graph_flow_logged_removals": ("stepErased", "stepBehind", "stepRebuilt"),
    "graph_flow_logged_wide": ("stepFar", "stepInError", "stepCutShort"),
}
FIRST_WIDE = 6
STEP_DEEP = """
  // `disk` has a component with late records.
  action stepWithLateRecords = all {
    if (ALL.exists(c => disk.lates.get(c) > 0)) step
    else any { create, take, process, hold, begin, openStreams, finishLoad, restart, finishDrain, recover, startAgain, store, accept },
    seen' = seenIn(w), given' = given }
"""
STEP_WIDE = """
  action stepWithoutACrash(more: bool): bool =
    if (not(inStep)) any { follow, all { diskStep, L::s' = L::s, g' = g } }
    else any {
      all { if (more) any { stateStep, request } else stateStep, F::inMemory(F::w, F::notes), g' = noted },
      all { dataStep, L::s' = L::s },
      all { more, command },
    }
  // A component left the graph after it had lost its object, and the flow has not followed that.
  def isErasedLate: bool = ALL.exists(c => objectEvent(c) == "erased")
  action stepErased = all { if (isErasedLate) any { crash, follow } else stepWithoutACrash(true), seen' = seenNow, given' = given }
  // A reader has its starting data. The crash comes when the flow has not followed a state after that.
  def isLoaded: bool = ALL.exists(c => not(F::isSource(c)) and F::w.phase.get(c) == "Ready")
  action stepBehind = all { if (isLoaded and not(inStep)) step else stepWithoutACrash(isLoaded), seen' = seenNow, given' = given }
  // A component has a new object after a reader had its starting data, and the flow has not followed that.
  def isRebuilt: bool = isLoaded and ALL.exists(c => objectEvent(c) == "new")
  action stepRebuilt = all { if (isRebuilt) any { crash, follow } else stepWithoutACrash(isLoaded), seen' = seenNow, given' = given }
  // Three components have data.
  def isFar: bool = ALL.filter(c => F::w.steps.get(c) > 0 or not(F::isSource(c)) and F::w.phase.get(c) == "Ready").size() >= 3
  action stepFar = all { if (isFar) step else stepWithoutACrash(false), seen' = seenNow, given' = given }
  // `disk` has a reader that is in error.
  action stepInError = all {
    if (F::disk.off != Set()) step else stepWithoutACrash(isFar), seen' = seenNow, given' = given }
  // The graph must fail a component for its error, or has stopped one at once, and the flow has not followed that.
  def isCutShort: bool = ALL.exists(c => flowEvent(c) == "stop" or errorEvent(c) == "fail")
  action stepCutShort = all { if (isCutShort) any { crash, follow } else stepWithoutACrash(isFar), seen' = seenNow, given' = given }
"""

# The fields of the world that say what each component is doing.
DOING = ("flow", "phase", "mode", "failed", "lost", "off")


def logged(added, joined):
    """The two added variables for a model of the logged graph."""
    for guard, more in LOGGED_GUARDS.items():
        added, found = re.subn(rf"((?:F::)?{guard}\((?:F::w|x), [^()]*\))", rf"\1 and {more}", added)
        if found != 1 and not (joined and guard in ("canCommand", "canStartAgain", "canResize")):
            sys.exit(f"the guard {guard} is there {found} times")
    added = "  def room: bool = AHEAD == 0 or F::line.length() < AHEAD\n" + added.replace(
        "readAhead: int,", "readAhead: int, ahead: int, reactions: Set[int],").replace("maxResizes: MAX", "ahead: AHEAD, reactions: REACTIONS, maxResizes: MAX")
    if joined:
        added = added.replace("readAhead: 1,", "readAhead: 1, ahead: AHEAD, reactions: REACTIONS,")
        added = added.replace("type Seen = {", "type Seen = { store: bool, accept: Set[int], crash: bool, mayFollow: bool,")
        added = added.replace("def seenNow: Seen = {", "def seenNow: Seen = { " + LOGGED_SEEN
                              + "crash: g.crashes < MAX_CRASHES and not(L::s.shutdown) and not(L::s.resourceLeaving), mayFollow: " + FOLLOWS + ",")
        added += STEP_LATE + STEP_WIDE
        return added.replace("seen' = { create: Set()", "seen' = { store: false, accept: Set(), crash: false, mayFollow: false, create: Set()")
    added = added.replace("restartProcess: bool", "store: bool, accept: Set[int], crash: bool")
    added = added.replace("restartProcess: canRestartProcess(x)", LOGGED_SEEN + "crash: x.used.restarts < MAX_RESTARTS")
    # The guards read `disk` and the line, so `seen` is not a function of the world alone. The first value is never read.
    added = added.replace("pure def seenIn(x: World)", "def seenIn(x: World)").replace("seen' = seenIn(FIRST)", "seen' = " + """{
    create: Set(), take: Set(), process: Set(), hold: Set(), begin: Set(), openStreams: Set(), finishLoad: Set(), restart: Set(),
    finishDrain: Set(), recover: Set(), tick: false, command: Set(), failure: Set(), store: false, accept: Set(), crash: false,
    startAgain: Set(), resize: Set(), doing: Map(), slow: Set(), toProcess: Map(), wouldLose: Set() }""")
    return re.sub(r"F::", "", added) + STEP_DEEP


def model_copy(model):
    """The model with the two variables at the end of its first module, and the names of its example graphs."""
    text = (SPEC / f"{model}.qnt").read_text(encoding="utf-8")
    added = ADDED
    if model in FILL:
        added = re.sub("@([A-Z]+)@", lambda name: "(" + FILL[model][name.group(1)] + ")", JOINED)
        added = added.replace("(aborted)(c)", "aborted(c)").replace("(U::stoppedAtOnce)(c)", "U::stoppedAtOnce(c)")
    if model in LOGGED_MODELS:
        added = logged(added, model in FILL)
    if model in STEP_OF:
        added += STEP_IN_A_DRAIN.replace("@STEP@", STEP_OF[model]) + STEP_REMOVAL.replace("@REMOVAL@", REMOVAL_OF[model])
    end = text.index("\n}\n", text.index(f"\nmodule {model} {{"))
    graphs = [name for name in re.findall(r"^module (\w+) \{", text, re.M) if name != model]
    return text[:end] + "\n" + added + text[end:], graphs


def plain(value):
    """A value of ITF in the small form."""
    if isinstance(value, list):
        return [plain(item) for item in value]
    if not isinstance(value, dict):
        return value
    if "#bigint" in value:
        return int(value["#bigint"])
    if "#tup" in value:
        return [plain(item) for item in value["#tup"]]
    if "#set" in value:
        return sorted(plain(item) for item in value["#set"])
    if "#map" in value:
        pairs = sorted(([plain(key), plain(item)] for key, item in value["#map"]), key=lambda pair: pair[0])
        if pairs and all(isinstance(key, int) for key, _ in pairs):
            if [key for key, _ in pairs] != list(range(len(pairs))):
                sys.exit(f"a map whose keys are not 0 to {len(pairs) - 1}: {pairs}")
            return [item for _, item in pairs]
        return pairs
    return {key: plain(item) for key, item in value.items()}


def picked(picks):
    """The values that the action picked: only the ones that it has."""
    return {name: plain(value["value"]) for name, value in picks.items() if value["tag"] == "Some"}


def changed(before, after):
    return {key: value for key, value in after.items() if key not in before or before[key] != value}


def named(state, name):
    """The value of a variable, whatever instance it is in."""
    return next(value for key, value in state.items() if key == name or key.endswith("::" + name))


def has(state, name):
    return any(key == name or key.endswith("::" + name) for key in state)


def unaged(world):
    """C5, A14: the age of a record is not stored, so on the line of writes it is 0. The model's `unaged`."""
    return {**world, "buf": [[port, [{**record, "age": 0} for record in records]] for port, records in world["buf"]]}


def small(states):
    """One run in the small form, and the constants of its graph."""
    worlds = [plain(named(state, "w")) for state in states]
    seen = [plain(named(state, "seen")) for state in states[1:]]
    joints = [plain(named(state, "g")) if any(key.endswith("::g") for key in state) else None for state in states]
    logs = [{name: plain(named(state, name)) for name in ("disk", "line", "accepted")} if has(state, "line") else None for state in states]
    line = []
    joints = [joint and {key: joint[key] for key in JOINT if key in joint} for joint in joints]
    run = []
    for at, state in enumerate(states):
        name = state["mbt::actionTaken"] if at else "init"
        if at and joints[at] is not None:
            if name in ("store", "accept", "crash"):
                pass
            elif any(any(events) for events in seen[at - 1]["events"]) or any(seen[at - 1]["due"]):
                name = "follow"
            elif worlds[at] == worlds[at - 1] and name != "command":
                name = "state"
        step = {"do": name}
        picks = picked(state["mbt::nondetPicks"]) if at and name not in ("follow", "state") else {}
        if picks:
            step["picks"] = picks
        step["set"] = changed(worlds[at - 1] if at else {}, worlds[at])
        if joints[at] is not None:
            step["joint"] = changed(joints[at - 1] if at else {}, joints[at])
        if logs[at] is not None:
            # The line is what the steps before it left there, and at its end the world after this step.
            if name == "crash":
                line = []
            elif name == "store":
                line = line[1:]
            elif len(logs[at]["line"]) > len(line):
                line = line + [unaged(worlds[at])]
            if line != logs[at]["line"]:
                sys.exit(f"step {at}, `{name}`: the line of writes is not the steps in their order")
            step["disk"] = changed(logs[at - 1]["disk"] if at else {}, logs[at]["disk"])
            step["line"] = len(line)
            if not at or logs[at - 1]["accepted"] != logs[at]["accepted"]:
                step["accepted"] = logs[at]["accepted"]
        if at < len(seen):
            step["seen"] = changed(seen[at - 1] if at else {}, seen[at])
        run.append(step)
    return run, plain(named(states[0], "given"))


def kinds(run):
    """Each step as the action, its picks and what every component was doing before it."""
    found, now, seen, line = set(), {}, {}, 0
    for step in run:
        if step["do"] != "state":
            found.add(json.dumps([step["do"], step.get("picks"), seen.get("events"), [now.get(field) for field in DOING], line], sort_keys=True))
        now.update(step["set"])
        line = step.get("line", 0)
        seen.update(step.get("seen", {}))
    return found


def on_disk(disk, now, port, number):
    """`has` of `lcg.qnt`: `disk` has the record with this number on the port, of the present epoch."""
    base, buffer = (dict((tuple(key), value) for key, value in disk[field]) for field in ("base", "buf"))
    return disk["epoch"][port[0]] == now["epoch"][port[0]] and number <= base[port] + len(buffer[port])


def situations(run, given):
    """How often the run has each situation that the wider graphs are there for. The replay counts them again, from the code."""
    found = collections.Counter()
    now, disk, seen, joint, line = {}, {}, {}, {}, 0
    for step in run:
        name = step["do"]
        if name == "crash":
            due = {event for events in seen.get("events", []) for event in events if event}
            found.update(f"a crash while {event} is due" for event in due)
            found["a crash that takes a step back"] += line > 0
            found["a crash with a Source Time"] += any(disk["passed"])
            found["a crash with late records"] += any(disk["lates"])
            found["a crash with a reader in error"] += bool(disk["off"])
            found["a crash after a failure for an error"] += bool(joint.get("errors"))
        elif name in ("command", "begin", "tick"):
            found[name] += 1
        elif name == "follow":
            erased = next((events[1] for events in seen["events"] if any(events)), "") == "erased"
            found["a removal takes records out of a buffer"] += erased and "base" in step["set"]
        now.update(step["set"])
        disk.update(step["disk"])
        joint.update(step.get("joint", {}))
        seen.update(step.get("seen", {}))
        line = step["line"]
        if "seen" not in step or given["ahead"] and line >= given["ahead"]:
            continue
        size, base, buffer = (dict((tuple(key), value) for key, value in now[field]) for field in ("size", "base", "buf"))
        for port in size:
            full = len(buffer[port]) >= size[port]
            c = port[0]
            normal = now["flow"][c] != "Off" and now["phase"][c] == "Ready" and now["mode"][c] == "Working" and c not in now["failed"]
            if full and normal and now["inside"][c] and c not in seen["process"] and not on_disk(disk, now, port, base[port] + 1):
                found["process waits"] += 1
            for n in given["sizes"]:
                cut = len(buffer[port]) - n
                if cut > 0 and [list(port), n] not in seen["resize"] and not on_disk(disk, now, port, base[port] + cut):
                    found["a reduce waits"] += 1
    return +found


def removals(run):
    """In how many states of the run a removal, or a change that stops a component at once, is in the middle of something (P5, G4, G5)."""
    found = collections.Counter()
    now, joint, seen = {}, {}, {}
    for step in run:
        now.update(step["set"])
        joint.update(step.get("joint", {}))
        seen.update(step.get("seen", {}))
        if "says" not in seen or "seen" not in step:
            continue
        states, says = [report[0] for report in seen["reports"]], seen["says"]
        base, buffer, done, read = (dict((tuple(key), value) for key, value in now[field]) for field in ("base", "buf", "done", "read"))
        placed = [tuple(k) for k in now["placed"]]
        more = [k for k in placed if done[k] < base[k[:2]] + len(buffer[k[:2]])]

        def leaves(c):
            senders = {k[0] for k in done if k[2] == c}
            return any("removed" in says[d] or states[d] == "NotInGraph" for d in senders | {c})

        def taken_since(k, time):
            return k in placed and done[k] < read[k] and buffer[k[:2]][read[k] - base[k[:2]] - 1]["at"] >= time

        for k in done:
            sender, _, reader = k
            removed, flow = "removed" in says[reader], now["flow"]
            found["a removed component drains"] += removed and flow[reader] == "Draining" and k in more
            found["a removed component stops at once"] += removed and "aborts" in says[reader] and k in more
            found["a removed component is given up"] += removed and "stalled" in says[reader] and states[reader] == "Stopping" and k in more
            found["a removed component is switched off"] += (
                removed and states[reader] == "Stopping" and reader not in joint.get("on", [reader]) and k in more)
            found["a component leaves from its pause"] += seen["events"][reader][0] == "finish" and k in more
            found["a reader is Blocked with a record"] += states[sender] == "NotInGraph" and "blocked" in says[reader] and k in more
            found["a component starts with a record to process"] += seen["events"][reader][0] == "start" and "wasStarting" in says[reader] and k in more
            drains = "removed" in says[sender] and states[sender] == "Stopping" and flow[sender] == "Draining"
            found["a reader runs on while its sender drains"] += drains and states[reader] == "Running" and taken_since(k, now["drainAt"][sender])
            for other in done:
                after = other[2] == reader and leaves(sender) and flow[sender] == "Off" and taken_since(other, now["since"][sender])
                found[f"a reader goes on after a sender, with one that {'leaves' if leaves(other[0]) else 'stays'}"] += after
    return +found


def chosen(runs, keep, given=None):
    """The runs that together have the most kinds of steps. First one run for each situation: of a removal, and with `given` of a wider graph."""
    left = [(kinds(run), run) for run in runs]
    have, kept = set(), []
    counts = [removals(run) + (situations(run, given) if given else collections.Counter()) for run in runs]
    for name in sorted({name for count in counts for name in count}):
        most = runs[max(range(len(runs)), key=lambda at: counts[at][name])]
        if most not in kept:
            kept.append(most)
            have |= kinds(most)
    left = [(kind, run) for kind, run in left if run not in kept]
    while left and len(kept) < keep:
        best = max(range(len(left)), key=lambda at: len(left[at][0] - have))
        new, run = left.pop(best)
        have |= new
        kept.append(run)
    return kept


def simulate(graph, step, seed, copy, args, folder, model=None):
    """The different runs that Quint makes with one of the added steps, and the constants of the graph."""
    model = model or copy.stem
    joined = model in JOINED_MODELS
    # A run of a model with states, or of the logged graph, is so large that Quint has no memory for many of them.
    samples = args.samples or SAMPLES[model]
    steps = args.max_steps or (60 if joined else 40)
    command = ["quint", "run", str(copy), "--main", graph, "--init", "initSeen", "--step", step, "--mbt",
               "--n-traces", str(samples), "--max-samples", str(samples), "--max-steps", str(steps),
               "--seed", seed, "--verbosity", "0", "--out-itf", str(folder / (graph + "_{seq}.itf.json"))]
    # Quint keeps all runs of a graph in its memory, and with four components that is more than Node takes by itself.
    done = subprocess.run(command, capture_output=True, text=True, check=False, env={**os.environ, "NODE_OPTIONS": "--max-old-space-size=8192"})
    if done.returncode != 0:
        sys.exit(f"{' '.join(command)}\n{done.stdout}{done.stderr}")
    runs, given, seen = [], None, set()
    paths = [path for path in folder.glob(graph + "_*.itf.json") if re.fullmatch(r"_\d+\.itf\.json", path.name[len(graph):])]
    for path in sorted(paths, key=lambda path: int(path.name.split("_")[-1].split(".")[0])):
        run, given = small(json.loads(path.read_text(encoding="utf-8"))["states"])
        path.unlink()
        same = json.dumps(run, sort_keys=True)
        if same not in seen:
            seen.add(same)
            runs.append(run)
    if len(paths) != samples:
        sys.exit(f"{' '.join(command)}\nmade {len(paths)} runs, not {samples}")
    return runs, given


def make(graph, seed, copy, args, folder, model, made_in):
    """The file of one example graph, in the folder `made_in`."""
    keep = args.keep or (6 if model in JOINED_MODELS else 10)
    wide = copy.name == WIDE
    made, kept = 0, []
    more = [step for step, graphs in (("stepLate", LATE), ("stepInADrain", IN_A_DRAIN), ("stepRemoval", REMOVALS)) if graph in graphs]
    for step in STEPS_OF_WIDE_GRAPHS.get(graph, ("stepSeen", *more)):
        runs, given = simulate(graph, step, seed, copy, args, folder, model)
        made += len(runs)
        kept += runs if args.all else chosen(runs, keep, given if wide else None)
    lines = ",\n".join(json.dumps(run, separators=(",", ":"), sort_keys=True) for run in kept)
    head = json.dumps({"graph": graph, "seed": seed, "given": given}, separators=(",", ":"))
    file = made_in / f"{graph}.json"
    file.write_text(f'{head[:-1]},"runs":[\n{lines}\n]}}\n', encoding="utf-8")
    lengths = [len(run) - 1 for run in kept]
    print(f"{graph}: {len(kept)} runs ({made} different ones made), {sum(lengths)} steps, the longest {max(lengths)}, "
          f"{file.stat().st_size // 1024} KB", flush=True)
    total = sum((removals(run) + (situations(run, given) if wide else collections.Counter()) for run in kept), collections.Counter())
    if total:
        print("   ", ", ".join(f"{name}: {count}" for name, count in sorted(total.items())), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=pathlib.Path, default=HERE, help="the folder to write to")
    parser.add_argument("--keep", type=int, help="the most runs to keep of each graph (10, or 6 of a model with states)")
    parser.add_argument("--samples", type=int, help=f"how many random runs Quint makes ({SAMPLES})")
    parser.add_argument("--max-steps", type=int, help="the longest run (40, or 60 of a model with states)")
    parser.add_argument("--seed", default="0x1")
    parser.add_argument("--all", action="store_true", help="keep every run, without choosing")
    parser.add_argument("--model", action="append", choices=MODELS, help="only this model")
    parser.add_argument("--graph", action="append", help="only this example graph")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    wide_text = (HERE / WIDE).read_text(encoding="utf-8")
    with tempfile.TemporaryDirectory() as folder:
        folder = pathlib.Path(folder)
        made_in = folder / "made"
        made_in.mkdir()
        for model in args.model or MODELS:
            # The models import each other by their file names. Only the first module of this one is changed.
            inside = folder / model
            inside.mkdir()
            for path in SPEC.glob("*.qnt"):
                shutil.copy(path, inside)
            text, graphs = model_copy(model)
            copy = inside / f"{model}.qnt"
            copy.write_text(text, encoding="utf-8")
            wide = inside / WIDE
            wide.write_text(wide_text.replace("../../../lib/spec/", "./"), encoding="utf-8")
            files = [(at, copy, graph) for at, graph in enumerate(graphs)]
            # The wider graphs count from a number of their own: a new example graph in a model does not change their runs.
            wider = re.findall(rf"^module (\w+) \{{\n  import {model}\(", wide_text, re.M)
            files += [(at, wide, graph) for at, graph in enumerate(wider, FIRST_WIDE)]
            for at, file, graph in files:
                # Some example graphs of a model with states are the same graph, so each has a seed of its own.
                seed = args.seed if model not in JOINED_MODELS else hex(int(args.seed, 0) + at)
                if not args.graph or graph in args.graph:
                    make(graph, seed, file, args, inside, model, made_in)
        # Only now, when every graph has its runs.
        for path in sorted(made_in.iterdir()):
            shutil.move(path, args.out / path.name)


if __name__ == "__main__":
    main()
