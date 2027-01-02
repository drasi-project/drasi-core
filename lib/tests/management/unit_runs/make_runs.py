#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Write runs of lib/spec/drasilib_unit.qnt, which `unit_replay.rs` makes on a real DrasiLib.

The committed runs are the files beside this script, one for each instance of
the model in `INSTANCES`. A test run reads only them and needs no Quint. Write
them again after a change of the model:

    python3 lib/tests/management/unit_runs/make_runs.py

A long campaign writes many fresh runs to a folder outside the repository, and
the same tests replay them:

    python3 lib/tests/management/unit_runs/make_runs.py --out /tmp/runs --seed 0x100 --all
    DRASI_UNIT_RUNS=/tmp/runs cargo nextest run --locked -p drasi-lib -E 'test(/runs_of/)'

The same seed gives the same files. When Quint fails for one instance, the
script ends with an error code and changes no file.

What the script adds to the model. Quint reads a copy of the model in a
temporary folder, and the copy has more: three variables that no step of the
model reads, and one step, `stepToRest`. While the graph has a step of its own
to take (`busy`), `stepToRest` takes one of those (`OF_THE_GRAPH`), and seldom
one that comes from outside meanwhile (`BETWEEN`). At rest it takes any step of
the model. So each run is a run of the model, and it comes to rest before the
host asks for the next thing of another kind. DrasiLib takes its own steps by
itself and in an order of its own, so a state at rest is what a test can compare.

A request for a component whose update has failed is seldom in such a run. So
`best_effort` has a second sample, a fifth as large, whose step is `stepToAnError`:
at rest the host starts the instance and sends definitions until a component is in
error, and then it makes requests only.

At each state at rest the copy first looks: the variable `seen` gets what a host
reads there (`needsFixing`, `graphStatus`, `failedComponents`). The look changes
nothing of the model, and the script takes it out of the run. `given` has the
constants of the instance.

The form. A file is one JSON object: `instance`, `seed`, `given` and `runs`. A
run is a list of steps. Each step has `do` (the action, `init` for the first),
`picks` (the values it picked), `outcome` (the one of `last`), `set` (the fields
of the state that differ from the state before, each whole, without `last` and
the monitor `broken`), and `seen` when the state after it is at rest. A map with
the keys 0 to N - 1, a set and a tuple are lists. A run ends at a state at rest.

Which runs. Quint makes `--samples` random runs with the seed, and the script
drops the ones that are there twice. Without `--all` it first keeps, for each
situation that is seldom in a run and that a campaign showed to matter
(`situations`), the run that comes to it first, or all of them when they are at
most `FEW`. Then it keeps, one after the
other, the run that adds the most kinds of steps that no kept run has, until the
kept runs have every kind of the sample. A kind is the action, `ok`, the outcome,
and the state and the failure of the component before the step.
"""

import argparse
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
SPEC = HERE.parents[2] / "spec"
MODEL = "drasilib_unit"
INSTANCES = ("best_effort", "requests", "memory", "all_or_nothing", "wait")
# The seed of the committed runs of each: with it the sample has every situation.
SEEDS = {"best_effort": "0x100", "requests": "0x100", "memory": "0x10000", "all_or_nothing": "0x10000", "wait": "0x10000"}

# A situation that no more runs of a sample have keeps them all: a test can leave a run before it.
FEW = 3

# The steps that the graph takes by itself.
OF_THE_GRAPH = ("build", "stage", "ask", "beginApply", "update", "switch", "startComponent", "discard", "remove", "endChange")

# What comes from outside while the graph is at work.
BETWEEN = ("fails", "stop", "shutdown", "withdraw", "timeLimit")

ADDED = """
  var given: { n: int, first: int -> int, autoStart: Set[int], uses: Set[int], persistent: bool }
  var seen: { needsFixing: Set[Cause], graphStatus: GraphStatus, failed: Set[int] }
  var looked: bool
  action initToRest = all { init, looked' = false, seen' = { needsFixing: Set(), graphStatus: Changing, failed: Set() },
    given' = { n: N, first: FIRST, autoStart: AUTO_START, uses: USES, persistent: PERSISTENT } }
  action look = all { s' = s, looked' = true, seen' = { needsFixing: needsFixing, graphStatus: graphStatus, failed: failedComponents } }
  action ofTheGraph = any { @OF_THE_GRAPH@ }
  action stepToRest = all { given' = given,
    if (busy) all { any { @OFTEN@, any { @BETWEEN@ } }, looked' = false, seen' = seen }
    else if (not(looked)) look
    else all { step, looked' = false, seen' = seen } }
  val inError: bool = COMPONENTS.exists(c => node(c).failure == Update or (node(c).state == Failed and node(c).stale))
  action stepToAnError = all { given' = given,
    if (busy) all { ofTheGraph, looked' = false, seen' = seen }
    else if (not(looked)) look
    else if (inError) all { any { requestStart, requestStop, requestRetry }, looked' = false, seen' = seen }
    else all { any { start, apply }, looked' = false, seen' = seen } }
"""


def model_copy():
    """The model with the added step at the end of its first module."""
    text = (SPEC / f"{MODEL}.qnt").read_text(encoding="utf-8")
    end = text.index("\n}\n", text.index(f"\nmodule {MODEL} {{"))
    return text[:end] + "\n" + ADDED.replace("@OF_THE_GRAPH@", ", ".join(OF_THE_GRAPH)).replace("@BETWEEN@", ", ".join(BETWEEN)).replace("@OFTEN@", ", ".join(["ofTheGraph"] * 12)) + text[end:]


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
        return sorted((plain(item) for item in value["#set"]), key=lambda item: json.dumps(item, sort_keys=True))
    if "#map" in value:
        pairs = sorted(([plain(key), plain(item)] for key, item in value["#map"]), key=lambda pair: pair[0])
        if [key for key, _ in pairs] != list(range(len(pairs))):
            sys.exit(f"a map whose keys are not 0 to {len(pairs) - 1}: {pairs}")
        return [item for _, item in pairs]
    return {key: plain(item) for key, item in value.items()}


def named(state, name):
    """The value of a variable, whatever instance it is in."""
    return next(value for key, value in state.items() if key == name or key.endswith("::" + name))


def small(states):
    """One run in the small form, up to its last state at rest, and the constants of its instance."""
    run, before = [], {}
    for at, state in enumerate(states):
        now = plain(named(state, "s"))
        last = now.pop("last")
        if now.pop("broken"):
            sys.exit(f"step {at} breaks a rule of the model")
        if named(state, "looked"):
            if now != before:
                sys.exit(f"step {at}: a look changed the state")
            run[-1]["seen"] = plain(named(state, "seen"))
            continue
        step = {"do": state["mbt::actionTaken"] if at else "init"}
        picks = {name: plain(value["value"]) for name, value in state["mbt::nondetPicks"].items() if value["tag"] == "Some"} if at else {}
        if picks:
            step["picks"] = picks
        step["outcome"] = last["outcome"]
        step["set"] = {key: value for key, value in now.items() if key not in before or before[key] != value}
        run.append(step)
        before = now
    while run and "seen" not in run[-1]:
        run.pop()
    return run, plain(named(states[0], "given"))


def kinds(run):
    """The action, `ok`, the outcome, and the state and the failure of the component before it, of each step."""
    found, nodes = set(), []
    for step in run:
        picks = step.get("picks", {})
        node = nodes[picks["c"]] if "c" in picks else {}
        found.add((step["do"], picks.get("ok"), step["outcome"], node.get("state"), node.get("failure")))
        nodes = step["set"].get("nodes", nodes)
    return found


def situations(run):
    """The seldom situations of a run, each with the first step that has it."""
    found, state, emptied, begun = {}, {}, None, 0
    for at, step in enumerate(run):
        nodes, picks = state.get("nodes", []), step.get("picks", {})
        if at and "seen" in run[at - 1]:
            begun = at
        rest = next(end for end in range(at, len(run)) if "seen" in run[end])
        first, is_open = run[begun]["do"], at > 0 and state["change"]["phase"] != ""
        if at > begun and step["do"] in BETWEEN:
            phase = state["change"]["phase"] if at else ""
            found.setdefault(f"`{step['do']}` while `{first}` is at work, {phase}", at)
            if step["do"] == "stop" and first == "start" and any(node["state"] == "CreationFailed" for node in started):
                found.setdefault("a stop during a start with a failed creation", at)
            if step["do"] == "stop" and any(node["leaving"] and node["state"] == "Running" for node in nodes):
                found.setdefault("a stop while a component leaves", at)
            if step["do"] == "stop" and any(node["update"] == "InPlace" and node["state"] != "Failed" for node in nodes):
                found.setdefault("a stop during an update on the same object", at)
            if any(earlier["do"] in ("build", "update") for earlier in run[begun:at]) and any(node["state"] == "Pending" or node["update"] == "InPlace" for node in nodes):
                found.setdefault("a step between two builds or updates", at)
            if step["do"] != "stop" and any(earlier["do"] == "stop" for earlier in run[begun + 1:at]) and any(node["leaving"] for node in nodes):
                found.setdefault("a step after a stop, while a component leaves", at)
        elif at == begun:
            started = nodes
        if step["do"] in ("requestStart", "requestStop") and nodes[picks["c"]]["state"] == "Failed" and nodes[picks["c"]]["stale"]:
            found.setdefault(f"`{step['do']}` of a Failed component with settings that could not be built", at)
        if step["do"] in ("requestStart", "requestRetry") and nodes[picks["c"]]["state"] in ("Failed", "CreationFailed", "Running"):
            found.setdefault(f"`{step['do']}` of a component: {nodes[picks['c']]['state']} {nodes[picks['c']]['failure']}", at)
        if step["do"] == "requestStop" and nodes[picks["c"]]["state"] == "Stopped" and not nodes[picks["c"]]["toRun"]:
            found.setdefault("a stop of a component that is stopped", at)
        if step["do"] == "shutdown":
            for node in nodes:
                if node["leaving"] and node["active"]:
                    found.setdefault(f"a shutdown while a component leaves, {node['failure']}", at)
        if step["do"] in ("partLeaves", "partArrives") and is_open:
            found.setdefault("the part moves while a change is open", at)
        elif step["do"] == "partLeaves":
            found.setdefault(f"the part leaves a component: {nodes[1]['state']} {nodes[1]['failure']}", at)
        if "seen" in step and {**state, **step["set"]}["change"]["phase"] == "Applying":
            found.setdefault("an apply waits for the part", at)
        if step["do"] == "start" and is_open and any(was != 0 == now for was, now in zip(state["change"]["previous"], state["config"])):
            found.setdefault("a start while the open change removes", at)
        if step["outcome"] == "PutBack":
            for later in run[at + 1:rest + 1]:
                if later.get("picks", {}).get("ok") is False:
                    found.setdefault(f"a `{later['do']}` that fails after a put-back, {state['change']['phase']}", at)
        if step["do"] == "start":
            others = {c for c, node in enumerate(nodes) if node["state"] != "CreationFailed"}
            if len(others) < len(nodes) and any(
                    later["do"] == "startComponent" and not later["picks"]["ok"] and later["picks"]["c"] in others for later in run[at:rest + 1]):
                found.setdefault("a start with a failed creation, and another start fails", at)
        if step["do"] == "requestRetry" and state["life"] == "NotRunning" and nodes[picks["c"]]["state"] == "CreationFailed" and run[at + 1]["picks"].get("ok"):
            found.setdefault("a retry builds a component in an instance that does not run", at)
        if step["do"] == "stop":
            if any(node["stale"] and node["state"] == "Running" for node in nodes):
                found.setdefault("a stop while a component runs with old settings", at)
            if all(node["state"] == "NotInGraph" for node in nodes):
                emptied = at
        elif step["do"] in ("start", "newInstance"):
            emptied = None
        if step["outcome"] == "Accepted":
            if emptied is not None and any(step["picks"]["target"]) and run[at + 1]["do"] == "build" and run[at + 1]["picks"]["ok"]:
                found.setdefault("a component is added after the stop of an empty instance", at)
            if any(node["state"] == "Failed" and node["stale"] and node["active"] == picks["target"][c] for c, node in enumerate(nodes)):
                found.setdefault("a change back to the settings of a Failed object", at)
        if step["outcome"] == "PutBack":
            changed = [node for c, node in enumerate(nodes) if 0 != state["config"][c] != state["change"]["previous"][c] != 0 and c != picks.get("c")]
            if step["do"] != "ask" and any(node["state"] == "CreationFailed" for node in changed):
                found.setdefault("a put-back before the apply of a change of a failed creation", at)
            for c in state["change"]["notBuilt"]:
                has = "with its new object" if nodes[c]["active"] else "without an object"
                found.setdefault(f"a put-back builds a failed creation again, {has}", at)
            if state["change"]["phase"] == "Applying" and any(node["state"] == "Failed" for node in changed):
                found.setdefault("a put-back while a Failed component is switched", at)
            if any(node["failure"] == "Update" for node in changed):
                found.setdefault("a put-back of a change of a failed update", at)
        state.update(step["set"])
    return found


def chosen(runs):
    """Runs that together have every kind of step of all of them."""
    have, kept = set(), []
    seldom = [situations(run) for run in runs]
    for name in sorted({name for found in seldom for name in found}):
        having = sorted((found[name], at) for at, found in enumerate(seldom) if name in found)
        for _, at in having if len(having) <= FEW else having[:1]:
            if runs[at] not in kept:
                kept.append(runs[at])
                have |= kinds(runs[at])
    left = [(kinds(run), run) for run in runs if run not in kept]
    while left:
        best = max(range(len(left)), key=lambda at: len(left[at][0] - have))
        new, run = left.pop(best)
        if new <= have:
            break
        have |= new
        kept.append(run)
    return kept


def make(instance, copy, args, folder, made_in):
    """The file of one instance, in the folder `made_in`."""
    seed = args.seed or SEEDS[instance]
    runs, given, same = [], None, set()
    for step, samples in (("stepToRest", args.samples), ("stepToAnError", args.samples // 5)):
        if step == "stepToAnError" and instance != "best_effort":
            continue
        command = ["quint", "run", str(copy), "--main", f"{MODEL}_{instance}", "--init", "initToRest", "--step", step, "--mbt",
                   "--n-traces", str(samples), "--max-samples", str(samples), "--max-steps", str(args.max_steps),
                   "--seed", seed, "--verbosity", "0", "--out-itf", str(folder / (instance + "_{seq}.itf.json"))]
        done = subprocess.run(command, capture_output=True, text=True, check=False)
        if done.returncode != 0:
            sys.exit(f"{' '.join(command)}\n{done.stdout}{done.stderr}")
        paths = list(folder.glob(f"{instance}_*.itf.json"))
        if len(paths) != samples:
            sys.exit(f"{' '.join(command)}\nmade {len(paths)} runs, not {samples}")
        for path in sorted(paths, key=lambda path: int(re.findall(r"\d+", path.name)[-1])):
            run, given = small(json.loads(path.read_text(encoding="utf-8"))["states"])
            path.unlink()
            text = json.dumps(run, sort_keys=True)
            if run and text not in same:
                same.add(text)
                runs.append(run)
    kept = runs if args.all else chosen(runs)
    lines = ",\n".join(json.dumps(run, separators=(",", ":"), sort_keys=True) for run in kept)
    head = json.dumps({"instance": instance, "seed": seed, "given": given}, separators=(",", ":"))
    file = made_in / f"{instance}.json"
    file.write_text(f'{head[:-1]},"runs":[\n{lines}\n]}}\n', encoding="utf-8")
    lengths = [len(run) - 1 for run in kept]
    print(f"{instance}: {len(kept)} runs ({len(runs)} different ones made), {sum(lengths)} steps, the longest {max(lengths)}, "
          f"{len(set().union(*map(kinds, kept)))} kinds of steps, {file.stat().st_size // 1024} KB", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=pathlib.Path, default=HERE, help="the folder to write to")
    parser.add_argument("--samples", type=int, default=1000, help="how many random runs Quint makes of each instance (1000)")
    parser.add_argument("--max-steps", type=int, default=40, help="the longest run, with its looks (40)")
    parser.add_argument("--seed", help="the seed for every instance (else the one of `SEEDS`)")
    parser.add_argument("--all", action="store_true", help="keep every run, without choosing")
    parser.add_argument("--instance", action="append", choices=INSTANCES, help="only this instance")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        folder = pathlib.Path(folder)
        made_in = folder / "made"
        made_in.mkdir()
        copy = folder / f"{MODEL}.qnt"
        copy.write_text(model_copy(), encoding="utf-8")
        for instance in args.instance or INSTANCES:
            make(instance, copy, args, folder, made_in)
        # Only now, when every instance has its runs.
        args.out.mkdir(parents=True, exist_ok=True)
        for path in sorted(made_in.iterdir()):
            shutil.move(path, args.out / path.name)


if __name__ == "__main__":
    main()
