#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Write the two pictures of the design.

- rules/component-states.svg: the states of a component and every change of
  state. The script reads the table `TRANSITIONS` of component_state.qnt, and
  each arrow of the picture names the changes of state that it stands for.
- rules/component.svg: the inside of a component and the rules of its data,
  in the words of sections 4 to 6 and 8 of rules/computation-graph.md.

The script fails, and writes nothing, when the pictures and their sources do
not agree:

- the state picture has a state or a change of state that the table of the
  model does not have, or the table has one that the picture does not have;
- a picture names a rule that is not on the rules page.

    python3 pictures.py           # write the two pictures
    python3 pictures.py --check   # write nothing; fail too when a picture in
                                  # rules/ is not what this script writes

Never change a picture by hand: change this script and run it. It runs no
model checker.
"""

import argparse
import html
import pathlib
import re
import sys
import textwrap

HERE = pathlib.Path(__file__).resolve().parent
PAGE = HERE / "rules" / "computation-graph.md"
STATE_MODEL = HERE / "component_state.qnt"
OUT = HERE / "rules"

FONT = "-apple-system, Helvetica Neue, Helvetica, Arial, sans-serif"
INK = "#111827"
MUTED = "#52606d"
LINE = "#374151"
PANEL = ("#fafafa", "#9ca3af")
RULE_ID = re.compile(r"(?<![A-Za-z0-9])(?:LG|UF|[PKTDVWCSBFMLAG])\d+(?![A-Za-z0-9])")
PAGE_RULE = re.compile(r"^- \*\*(?:† )?((?:LG|UF|[A-Z])\d+)[.,]", re.M)


class Picture:
    """The parts of one SVG picture, and every rule that its text names."""

    def __init__(self):
        self.parts = []
        self.named = set()

    def add(self, part):
        self.parts.append(part)

    def text(self, x, y, s, size=12, fill=INK, anchor="middle", weight="normal", style="normal", halo=False):
        self.named.update(RULE_ID.findall(s))
        extra = ' stroke="#ffffff" stroke-width="4" paint-order="stroke" stroke-linejoin="round"' if halo else ""
        self.add(f'<text x="{x}" y="{y}" font-size="{size}" fill="{fill}" text-anchor="{anchor}" '
                 f'font-weight="{weight}" font-style="{style}"{extra}>{html.escape(s, quote=False)}</text>')

    @staticmethod
    def wrap(width, s, size):
        """The lines of `s` in a column `width` wide, by an estimate of the width of a letter."""
        columns = max(8, int(width / (size * 0.535)))
        return [line for part in s.split("\n") for line in (textwrap.wrap(part, columns) or [""])]

    def lines(self, x, y, width, s, size=12, fill=INK, anchor="middle", weight="normal", step=None):
        """Wrapped text. `y` is the baseline of the first line. Returns the baseline after the last line."""
        step = step or round(size * 1.3)
        for line in self.wrap(width, s, size):
            self.text(x, y, line, size, fill, anchor, weight)
            y += step
        return y

    def rect(self, x, y, w, h, colours, dash=None, rx=8, stroke=1.5):
        dashes = f' stroke-dasharray="{dash}"' if dash else ""
        self.add(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}" fill="{colours[0]}" '
                 f'stroke="{colours[1]}" stroke-width="{stroke}"{dashes}/>')

    def box(self, x, y, w, h, title, body="", colours=PANEL, dash=None, size=12, title_size=13):
        """A box with a title and a body, both centred in it."""
        self.rect(x, y, w, h, colours, dash)
        step, title_step = round(size * 1.3), round(title_size * 1.3)
        titles = len(self.wrap(w - 14, title, title_size)) if title else 0
        bodies = len(self.wrap(w - 14, body, size)) if body else 0
        total = titles * title_step + bodies * step + (4 if titles and bodies else 0)
        at = y + (h - total) / 2 + title_size * 0.85
        if title:
            at = self.lines(x + w / 2, at, w - 14, title, title_size, INK, weight="600", step=title_step) + 4
        if body:
            first = at if title else y + (h - bodies * step) / 2 + size * 0.85
            self.lines(x + w / 2, first, w - 14, body, size, MUTED)

    def path(self, d, colour=LINE, stroke=1.6, marker="a", dash=None):
        dashes = f' stroke-dasharray="{dash}"' if dash else ""
        self.add(f'<path d="{d}" fill="none" stroke="{colour}" stroke-width="{stroke}"{dashes} marker-end="url(#{marker})"/>')

    def arrow(self, x1, y1, x2, y2, colour=LINE, stroke=1.6, marker="a"):
        self.path(f"M{x1},{y1} L{x2},{y2}", colour, stroke, marker)

    def panel(self, x, y, w, title, items, size=13):
        """A box of notes, one paragraph for each item. Returns the y of its lower edge."""
        step = round(size * 1.5)
        count = sum(len(self.wrap(w - 28, item, size)) for item in items)
        h = 40 + count * step + (len(items) - 1) * 5 + 8
        self.rect(x, y, w, h, PANEL, rx=10, stroke=1)
        self.text(x + 14, y + 26, title, 14, INK, "start", "700")
        at = y + 50
        for item in items:
            at = self.lines(x + 14, at, w - 28, item, size, INK, "start", step=step) + 5
        return y + h

    def cards(self, x, y, w, heading, cards, numbered=0, gap=14, size=12, widths=None):
        """A heading and a row of cards, each with a title and a text. The first
        `numbered` cards are steps: an arrow joins each to the next. Returns the y
        of the lower edge of the row."""
        self.text(x, y, heading, 16, INK, "start", "700")
        widths = widths or [(w - gap * (len(cards) - 1)) / len(cards)] * len(cards)
        step = round(size * 1.35)
        title_step = 18
        need = 0
        for (title, body), width in zip(cards, widths):
            titles = len(self.wrap(width - 24, title, 13.5))
            need = max(need, 14 + titles * title_step + 6 + len(self.wrap(width - 24, body, size)) * step + 6)
        top = y + 16
        at = x
        for index, ((title, body), width) in enumerate(zip(cards, widths)):
            self.rect(at, top, width, need, ("#f6f7f9", "#44546a"))
            baseline = self.lines(at + 12, top + 24, width - 24, title, 13, INK, "start", "700", step=title_step)
            self.lines(at + 12, baseline + 4, width - 24, body, size, MUTED, "start", step=step)
            if index + 1 < numbered:
                self.arrow(at + width + 1, top + need / 2, at + width + gap - 1, top + need / 2, "#44546a")
            at += width + gap
        return top + need

    def svg(self, width, height, markers):
        defs = "".join(
            f'<marker id="{name}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" '
            f'orient="auto-start-reverse"><path d="M0,0 L10,5 L0,10 z" fill="{colour}"/></marker>'
            for name, colour in markers)
        head = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" '
                f'height="{height}" font-family="{FONT}">')
        return "\n".join([head, f"<defs>{defs}</defs>", f'<rect width="{width}" height="{height}" fill="#ffffff"/>',
                          *self.parts, "</svg>"]) + "\n"


# ---------------------------------------------------------------------------
# The states of a component
# ---------------------------------------------------------------------------

NOT_IN_GRAPH = "NotInGraph"
STATE_W, STATE_H = 136, 46

# How a state is drawn: the fill and the line of its box.
KINDS = {
    "wait": ("#eef2f7", "#5b6b82"),
    "rest": ("#ffffff", "#1f2937"),
    "started": ("#e7f6ec", "#1f7a3d"),
    "hook": ("#fff4e0", "#a15c00"),
    "failed": ("#fdecec", "#b42318"),
}

# Each state of the picture: the centre of its box, and how it is drawn.
STATES = {
    "Pending": (100, 250, "wait"),
    "Creating": (300, 250, "wait"),
    "Blocked": (300, 122, "wait"),
    "CreationFailed": (300, 385, "wait"),
    "Stopped": (620, 250, "rest"),
    "Starting": (1090, 250, "started"),
    "Running": (1420, 120, "started"),
    "Quiescing": (1275, 255, "started"),
    "Quiesced": (1420, 390, "started"),
    "Stopping": (770, 400, "hook"),
    "Failed": (700, 545, "failed"),
    "Disposing": (460, 545, "hook"),
}

CANNOT_START = ("Pending", "Creating", "Blocked", "CreationFailed")
STARTED = ("Starting", "Running", "Quiescing", "Quiesced")

# Each arrow of the picture: the changes of state that it stands for, its
# label, its path, and where the label is (x, y, anchor). An arrow from a
# group of states stands for one change of state from each state that it
# names. The labels are the comments of the model's table, shortened where
# the picture has no room.
ARROWS = [
    ([(NOT_IN_GRAPH, "Pending")], "added", "M-26,250 L30,250", (-6, 241, "middle")),
    ([("Pending", "Creating")], "create", "M168,250 L230,250", (199, 242, "middle")),
    ([("Creating", "Blocked")], "built, dependency missing", "M300,227 L300,147", (292, 190, "end")),
    ([("Creating", "CreationFailed")], "creation fails", "M314,273 L314,360", (322, 322, "start")),
    ([("CreationFailed", "Creating")], "create again", "M286,360 L286,273", (278, 322, "end")),
    ([("Creating", "Stopped")], "built, can start", "M368,250 L550,250", (486, 243, "middle")),
    ([("Blocked", "Stopped")], "dependency met", "M368,134 L560,226", (419, 222, "start")),
    ([("Stopped", "Blocked")], "dependency lost", "M575,227 C575,140 470,110 372,110", (505, 112, "start")),
    ([("Stopped", "Starting")], "start", "M688,250 L1020,250", (905, 242, "middle")),
    ([("Starting", "Running")], "ready", "M1142,227 L1350,128", (1235, 168, "end")),
    ([("Starting", "Quiescing")], "pause", "M1158,243 L1205,245", (1181, 237, "middle")),
    ([("Quiescing", "Starting")], "withdrawn", "M1207,264 L1160,262", (1170, 291, "start")),
    ([("Running", "Quiescing")], "pause", "M1382,145 L1302,230", (1330, 183, "end")),
    ([("Quiescing", "Running")], "withdrawn", "M1326,232 L1404,147", (1376, 208, "start")),
    ([("Quiescing", "Quiesced")], "at a boundary", "M1300,280 L1382,365", (1356, 318, "start")),
    ([("Running", "Quiesced")], "held", "M1450,145 L1450,365", (1444, 262, "end")),
    ([("Quiesced", "Running")], "resume", "M1472,365 L1472,145", (1479, 262, "start")),
    ([("Starting", "Quiesced")], "held", "M1112,275 L1350,386", (1247, 322, "start")),
    ([("Quiesced", "Starting")], "resume before ready", "M1352,400 L1070,277", (1215, 374, "end")),
    ([(state, "Stopping") for state in STARTED], "stop, failure or\ndependency lost", "M990,400 L840,400",
     (908, 391, "middle")),
    ([("Stopping", "Stopped")], "stopped", "M748,377 L668,274", (718, 322, "start")),
    ([("Stopping", "Blocked")], "stopped, dependency missing",
     "M790,377 L790,125 C790,62 600,68 480,68 C400,68 352,74 345,97", (610, 60, "middle")),
    ([("Stopping", "Failed")], "stopped after a failure", "M760,423 L728,520", (752, 476, "start")),
    ([("Failed", "Starting")], "start again", "M768,553 C930,602 1045,520 1045,279", (880, 598, "middle")),
    ([("Failed", "Stopped")], "stop request", "M665,522 L628,274", (641, 422, "end")),
    ([("Failed", "Blocked")], "start or stop request, dependency missing",
     "M768,535 C900,535 972,520 972,450 L972,110 C972,30 700,36 480,36 C380,36 322,50 318,97",
     (610, 28, "middle")),
    ([(state, "Disposing") for state in ("Pending", "CreationFailed", "Blocked")], "dispose", "M380,430 L425,520",
     (394, 482, "end")),
    ([("Stopped", "Disposing")], "dispose", "M592,273 L492,520", (577, 330, "start")),
    ([("Stopped", "Failed")], "fails at rest", "M642,273 L684,522", (665, 366, "start")),
    ([("Blocked", "Failed")], "fails at rest", "M352,145 L640,522", (459, 273, "start")),
    ([("Failed", "Disposing")], "dispose", "M632,538 L530,538", (581, 530, "middle")),
    ([("Disposing", NOT_IN_GRAPH)], "removed", "M460,568 L460,647", (468, 612, "start")),
    ([("Disposing", "Pending")], "replaced or shut down", "M392,548 C230,548 104,470 102,275", (176, 514, "end")),
]

# A hook that fails leaves the state as it is, so the table has no change of
# state for it. The picture shows the two as loops.
LOOPS = [
    ("stop fails: retry", "M822,423 C838,459 778,459 790,426", (836, 452, "start")),
    ("dispose fails: retry", "M500,568 C514,606 566,598 530,562", (548, 603, "start")),
]

STATE_NOTES_LEFT = [
    "Pending: the component cannot be built yet, because a part that it is built with is missing (P1, W2).",
    "Blocked: the component is built, and it cannot start: a producer that it reads is not in the graph, "
    "or a connection does not fit (P1, P7, W3).",
    "A dependency in this picture is a producer of the component. It is missing when it is not in the graph. "
    "A producer that is in the graph and does not run is not missing: it changes nothing in the state of its "
    "subscribers (P4).",
    "Started, then dependency lost: the component finishes its work and is stopped. It is then Blocked. "
    "It did not fail (P5).",
    "A failure of a started component stops it at once, without a drain. It is then Failed (P3). The graph "
    "fails a reader that has lost its place at a full buffer in the same way (G9).",
    "fails at rest: the object of a Stopped or Blocked component refuses a new setting, or its damaged object "
    "comes back when a change is put back. No hook runs (P3).",
    "Failed, then stop request: no hook runs. The failure leaves the record, and the graph no longer starts "
    "the component by itself. The component is Blocked if a dependency is missing.",
    "Failed, then start request: the failure leaves the record. If a dependency is missing, no hook runs, and the "
    "component is Blocked. The graph starts it when the dependency is there (P9).",
]

STATE_NOTES_RIGHT = [
    "dispose: for a removal, a replacement or a shutdown, and for a resource that goes away (P6). A started "
    "component is stopped first. In Creating the creation ends first. From Pending and CreationFailed there is "
    "a dispose only for a removal.",
    "replaced or shut down: the node stays, without an object (P14). So does the node of a component whose "
    "resource went away: it waits in Pending (P6).",
    "stop fails, dispose fails: the state stays. The graph tries the hook again, up to the number of retries. "
    "Then it waits for a request (P8).",
    "withdrawn, resume: the component goes back to Starting if it was not ready yet.",
    "An update in place leaves the state as it is. A restart is an update that needs a stop. A replacement is "
    "an update that needs a new object.",
    "Data flows through a component only while it is Running and its switch is on (F1, G1). In every other "
    "state its readers wait (S1, S6).",
]

LEGEND = [
    ("wait", "Cannot start yet: not built, or a dependency is missing"),
    ("rest", "Built and able to start, not started"),
    ("started", "Started: Starting, Running, Quiescing or Quiesced"),
    ("hook", "The stop hook or the dispose hook is running"),
    ("failed", "Failed: stopped after a failure, or failed at rest"),
]


def model_table():
    """The states and the changes of state of component_state.qnt."""
    text = STATE_MODEL.read_text()
    states = set(re.findall(r'^  pure val (\w+): ComponentState = "\1"$', text, re.M))
    table = re.search(r"^  pure val TRANSITIONS: Set\[\(ComponentState, ComponentState\)\] = Set\((.*?)^  \)", text, re.M | re.S)
    if not states or table is None:
        sys.exit("pictures.py: cannot read the states or the table TRANSITIONS of component_state.qnt")
    return states, set(re.findall(r"^\s*\((\w+), (\w+)\),", table.group(1), re.M))


def state_problems():
    """Where the picture and the table of the model differ."""
    states, changes = model_table()
    problems = []
    drawn_states = set(STATES) | {NOT_IN_GRAPH}
    for state in sorted(states - drawn_states):
        problems.append(f"the model has the state {state}, which the state picture does not have")
    for state in sorted(drawn_states - states):
        problems.append(f"the state picture has the state {state}, which the model does not have")
    drawn = [pair for pairs, _, _, _ in ARROWS for pair in pairs]
    for pair in sorted(set(pair for pair in drawn if drawn.count(pair) > 1)):
        problems.append(f"the state picture has two arrows for {pair[0]} to {pair[1]}")
    for before, after in sorted(changes - set(drawn)):
        problems.append(f"the model has the change of state {before} to {after}, which the state picture does not have")
    for before, after in sorted(set(drawn) - changes):
        problems.append(f"the state picture has the change of state {before} to {after}, which the model does not have")
    return problems, len(states - {NOT_IN_GRAPH}), len(changes)


def states_picture():
    problems, state_count, change_count = state_problems()
    p = Picture()
    p.text(30, 38, "The states of a component", 22, INK, "start", "700")
    p.text(30, 60, f"The {state_count} states and the {change_count} changes of state of the table TRANSITIONS "
           "of lib/spec/component_state.qnt.", 13, MUTED, "start")
    p.add('<g transform="translate(70,52)">')

    p.rect(20, 58, 430, 372, ("#f8fafc", "#5b6b82"), dash="7 5", rx=14)
    p.text(36, 82, "Cannot start yet", 14, "#5b6b82", "start", "600")
    p.rect(990, 58, 540, 394, ("#f6fbf7", "#1f7a3d"), dash="7 5", rx=14)
    p.text(1006, 80, "Started", 14, "#1f7a3d", "start", "600")

    p.add('<circle cx="-36" cy="250" r="9" fill="#111827"/>')
    for _, label, d, (x, y, anchor) in ARROWS + [(None, *loop) for loop in LOOPS]:
        p.path(d)
        for index, line in enumerate(label.split("\n")):
            p.text(x, y + index * 26, line, 12.5, LINE, anchor, halo=True)
    for name, (cx, cy, kind) in STATES.items():
        p.rect(cx - STATE_W / 2, cy - STATE_H / 2, STATE_W, STATE_H, KINDS[kind], rx=10, stroke=2)
        p.text(cx, cy + 5.5, name, 16, INK, "middle", "600")
    p.add('<circle cx="460" cy="660" r="11" fill="#ffffff" stroke="#111827" stroke-width="2"/>')
    p.add('<circle cx="460" cy="660" r="6" fill="#111827"/>')

    left = p.panel(20, 590, 400, "Notes", STATE_NOTES_LEFT)
    right = p.panel(520, 650, 590, "More notes", STATE_NOTES_RIGHT)

    lx, ly, lw = 1140, 536, 390
    lh = 44 + len(LEGEND) * 23 + 2 * 23 + 30
    p.rect(lx, ly, lw, lh, PANEL, rx=10, stroke=1)
    p.text(lx + 14, ly + 26, "Legend", 14, INK, "start", "700")
    at = ly + 36
    for kind, words in LEGEND:
        p.rect(lx + 14, at, 26, 16, KINDS[kind], rx=4, stroke=1.6)
        p.text(lx + 50, at + 13, words, 13, INK, "start")
        at += 23
    p.add(f'<circle cx="{lx + 27}" cy="{at + 8}" r="7" fill="#111827"/>')
    p.text(lx + 50, at + 13, "Start: the graph adds the node", 13, INK, "start")
    at += 23
    p.add(f'<circle cx="{lx + 27}" cy="{at + 8}" r="8" fill="#ffffff" stroke="#111827" stroke-width="1.6"/>')
    p.add(f'<circle cx="{lx + 27}" cy="{at + 8}" r="4" fill="#111827"/>')
    p.text(lx + 50, at + 13, "End: the graph deletes the node", 13, INK, "start")
    at += 23
    p.text(lx + 14, at + 16, "held: the pause completed in one step", 13, INK, "start")

    bottom = max(left, right, ly + lh)
    p.add("</g>")
    foot = bottom + 52 + 28
    p.text(30, foot, "Written by lib/spec/pictures.py, which fails when the picture and the table of the model differ. "
           "The rules in brackets are on lib/spec/rules/computation-graph.md.", 12, "#6b7280", "start")
    return p, p.svg(1630, foot + 22, [("a", LINE)]), problems


# ---------------------------------------------------------------------------
# Inside a component
# ---------------------------------------------------------------------------

SYSTEM = ("#e3eefb", "#2f6fb7")
OWN = ("#fdf0d5", "#b7791f")
STORE = ("#e4f4e7", "#2f855a")
OTHER = ("#ffffff", "#8a94a3")
FLOW = "#44546a"
RED = "#c53030"
PURPLE = "#6b46c1"

SINGLE_RULE = [
    ("1  The graph tells the readers",
     "The graph tells each reader of that sender the Graph Time at which the sender ceased processing."),
    ("2  Finish what came before",
     "The component processes every available record that was logged before that Graph Time."),
    ("3  Reset, wait, pass it on",
     "It puts its position in each input buffer back to the record that it must process next, and drops its "
     "inside buffer. Then it waits. The same now happens to its own readers."),
    ("4  Work again",
     "It works again only when all its IN ports show normal operation (S2). The rule applies when a component "
     "is not Running, or waits because of the rules of the flow (S6)."),
    ("Two times (C8)",
     "Source Time is the time in a change. Graph Time is the current time: each record has the Graph Time "
     "of its push († A1)."),
]

SLOW_READER = [
    ("1  The oldest record goes",
     "A sender pushes onto a full buffer, and the oldest record goes. No reader holds it back: not one that is "
     "slow, that waits, that is stopped or has failed, or that still loads (S3)."),
    ("2  The reader is in error",
     "A reader that was not past that record has lost its place. The error says that it was too slow to keep up "
     "with its inputs, and the graph shows which input caused it. The component is Failed (G9), and its own "
     "readers wait (S1)."),
    ("3  A person starts it again",
     "The graph never starts it again by itself. A start request ends the error, and the component then starts "
     "completely (B6)."),
    ("What a sender can do",
     "Find out, for each reader, its position in the buffer, its records a second and what it is doing (S7). "
     "Make a buffer larger or smaller at any time (S8). Check before a push whether a reader would lose its "
     "place (S9)."),
    ("The graph finds slow readers",
     "It compares the rate of a sender with the rates of its readers, and it finds the readers whose positions "
     "stay toward the end of a buffer (S4). An operator can give a slow reader a source of its own."),
]

STARTING = [
    ("No bootstrap (B1)",
     "The component starts empty and processes what its inputs send from then on."),
    ("From its inputs, the default (B2)",
     "The component asks each sender for its current state and pulls it as a stream, through the transforms of "
     "the IN ports. The stream gives the position in the sender's buffer that matches the state (B4). The "
     "changes from there come the normal way."),
    ("From a bootstrap provider (B3)",
     "The user names the provider and is responsible for the data, which is not transformed. The component is "
     "ready to be sent data only after this."),
    ("A complete restart (B6, B7)",
     "The component throws away all its state and starts again by its way, from all its inputs. Its output "
     "begins again, and each of its readers restarts completely too."),
    ("Memory graph or logged graph",
     "One choice for the whole graph. A memory graph logs none of the data that flows (M1). In a logged graph "
     "each step goes to the store whole (L1), and a push that would drop a record that the store does not have "
     "waits for the store (L6). That is no wait for a reader."),
]


def component_picture():
    p = Picture()
    width = 1640
    p.text(20, 36, "Inside a component", 24, INK, "start", "700")
    p.text(20, 60, "The rules of sections 4 to 6 and 8 of lib/spec/rules/computation-graph.md. "
           "The example is joined, which reads left and right.", 13, MUTED, "start")
    lx = 850
    for colours, dash, label in [(SYSTEM, None, "provided by the system, in every component"),
                                 (OWN, None, "the component's own code"), (STORE, "6 4", "optional"),
                                 (OTHER, None, "another component")]:
        p.rect(lx, 24, 22, 14, colours, dash, rx=3)
        p.text(lx + 28, 36, label, 12, MUTED, "start")
        lx += 46 + len(label) * 6.4

    p.rect(240, 84, 1160, 540, ("#f6f7f9", FLOW), rx=14, stroke=2)
    p.text(262, 112, "A component (C1)", 15, INK, "start", "700")

    def cells(x, y, n, w=18, h=16, filled=0):
        for i in range(n):
            fill = "#9cc3ee" if i < filled else "#ffffff"
            p.add(f'<rect x="{x + i * w}" y="{y}" width="{w}" height="{h}" fill="{fill}" stroke="#2f6fb7" stroke-width="1"/>')

    # The senders.
    for y, name in [(176, "left"), (346, "right")]:
        p.rect(20, y, 180, 118, OTHER)
        p.text(110, y + 22, f"OUT port of {name}", 13, INK, "middle", "600")
        cells(47, y + 36, 7, filled=5)
        p.add(f'<path d="M{47 + 18 * 3 + 9},{y + 66} l-5,9 l10,0 z" fill="{INK}"/>')
        p.text(110, y + 90, "its buffer, with the", 11.5, MUTED)
        p.text(110, y + 105, "position of joined", 11.5, MUTED)
    p.text(110, 322, "an IN port subscribes", 11.5, MUTED)
    p.text(110, 336, "to one OUT port", 11.5, MUTED)

    # The IN ports.
    for y, n in [(170, 1), (340, 2)]:
        p.rect(262, y, 190, 130, SYSTEM)
        p.text(357, y + 22, f"IN port {n}", 13, INK, "middle", "600")
        p.box(276, y + 34, 162, 82, "chain of transforms", "for the records that come in. Optional (C4)",
              SYSTEM, dash="6 4", size=11.5, title_size=12)
        p.arrow(200, y + 65, 260, y + 65, FLOW)

    # The join.
    p.box(492, 180, 170, 280, "The join (C5)",
          "Takes the next record from across the IN ports.\nKeeps the order of each sender.\n"
          "Waits up to a window, which can be set, for a sender that lags.\n"
          "A late record is still delivered, marked late and counted.", SYSTEM)
    p.arrow(452, 235, 490, 262, FLOW)
    p.arrow(452, 405, 490, 378, FLOW)

    # The inside buffer.
    p.rect(702, 222, 120, 200, SYSTEM)
    p.text(762, 246, "One inside", 13, INK, "middle", "600")
    p.text(762, 263, "buffer", 13, INK, "middle", "600")
    for i in range(4):
        fill = "#9cc3ee" if i > 0 else "#ffffff"
        p.add(f'<rect x="732" y="{276 + i * 18}" width="60" height="18" fill="{fill}" stroke="#2f6fb7"/>')
    p.lines(762, 370, 110, "the records of all IN ports, in order", 11.5, MUTED)
    p.arrow(662, 320, 700, 320, FLOW)

    # The logic and the stores.
    p.box(862, 200, 180, 240, "The component's logic",
          "Processes strictly from the inside buffer, one record at a time.\n"
          "For each record in, it sends zero or one record to each OUT port, by its own logic (C6).", OWN)
    p.arrow(822, 320, 860, 320, FLOW)
    p.box(852, 486, 96, 62, "State store", "optional (C7)", STORE, dash="6 4", size=11.5, title_size=12.5)
    p.box(956, 486, 96, 62, "Index store", "optional (C7)", STORE, dash="6 4", size=11.5, title_size=12.5)
    for x in (900, 1004):
        p.add(f'<line x1="{x}" y1="442" x2="{x}" y2="484" stroke="#2f855a" stroke-width="1.6" '
              'marker-end="url(#s)" marker-start="url(#s)"/>')

    # OUT port 1, with its parts.
    p.rect(1082, 150, 296, 172, SYSTEM)
    p.text(1230, 172, "OUT port 1 (C2, C3)", 13, INK, "middle", "600")
    p.box(1092, 182, 88, 104, "chain of transforms", "optional", SYSTEM, dash="6 4", size=11.5, title_size=12)
    p.box(1188, 182, 88, 104, "check", "against the schema of the port, after the transforms", SYSTEM,
          size=11, title_size=12)
    p.rect(1284, 182, 84, 104, SYSTEM)
    p.text(1326, 204, "buffer", 12, INK, "middle", "600")
    cells(1293, 214, 4, w=16, h=14, filled=3)
    p.lines(1326, 246, 80, "a position for each reader", 11, MUTED)
    p.arrow(1180, 232, 1187, 232, FLOW)
    p.arrow(1276, 232, 1283, 232, FLOW)
    p.lines(1230, 301, 284, "The schema is optional. Every reader gets the record in the same form.", 11.5, MUTED)
    p.arrow(1042, 262, 1090, 232, FLOW)

    # A record that does not match.
    p.path("M1232,322 L1232,360 L1046,360", RED, 1.8, "r")
    p.text(1070, 352, "does not match:", 12, RED, "start", "600")
    p.text(1070, 380, "An error, at once.", 12, RED, "start", "600")
    p.text(1070, 397, "The component must fail or send the", 12, RED, "start")
    p.text(1070, 414, "record in the right form. The record", 12, RED, "start")
    p.text(1070, 431, "does not go onto the buffer.", 12, RED, "start")

    # OUT port 2.
    p.rect(1082, 448, 296, 88, SYSTEM)
    p.text(1230, 470, "OUT port 2", 13, INK, "middle", "600")
    p.lines(1230, 490, 270, "the same parts: transforms, check, buffer. The component decides for each port "
            "what it sends.", 11.5, MUTED)
    p.path("M1042,440 L1058,440 L1058,492 L1080,492", FLOW)

    # The readers.
    for y in (150, 212, 274):
        p.rect(1440, y, 180, 48, OTHER)
        p.text(1530, y + 29, "IN port of a reader", 12.5, INK, "middle", "600")
        p.arrow(1378, 232, 1438, y + 24, "#8a94a3", 1.4, "g")
    p.rect(1440, 468, 180, 48, OTHER)
    p.text(1530, 497, "IN port of a reader", 12.5, INK, "middle", "600")
    p.arrow(1378, 492, 1438, 492, "#8a94a3", 1.4, "g")
    p.lines(1530, 350, 176, "An OUT port can have many subscribers. Each has its own position in the buffer. "
            "A record leaves the buffer when every reader is past it.", 11.5, MUTED)

    # One step.
    p.add(f'<path d="M702,568 L702,578 L1378,578 L1378,568" fill="none" stroke="{PURPLE}" stroke-width="1.8"/>')
    p.text(1040, 596, "One step is one transaction (C6)", 13, PURPLE, "middle", "700")
    p.text(1040, 613, "The component reads one record, changes its state and sends to its OUT ports, "
           "all together or not at all.", 12, PURPLE, "middle")

    widths = [296, 296, 296, 296]
    widths.append(width - 40 - sum(widths) - 14 * 4)
    at = p.cards(20, 664, width - 40, "The single rule (S1): when a sender of the component stops, fails or waits",
                 SINGLE_RULE, numbered=4, widths=widths)
    at = p.cards(20, at + 44, width - 40, "A sender never waits for a reader (S3)", SLOW_READER, numbered=3)
    at = p.cards(20, at + 44, width - 40, "How a component that is not a source starts, and the two graphs",
                 STARTING)
    p.text(20, at + 32, "† Claude added A1 to make the rules complete (section 9 of the rules page). "
           "The owner accepted the models that hold it.", 12, MUTED, "start", style="italic")
    p.text(20, at + 52, "Written by lib/spec/pictures.py, which fails when the picture names a rule that the rules "
           "page does not have.", 12, MUTED, "start", style="italic")
    return p, p.svg(width, at + 72, [("a", FLOW), ("r", RED), ("g", "#8a94a3"), ("s", "#2f855a")])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true",
                        help="write nothing; fail too when a picture in rules/ is not what this script writes")
    args = parser.parse_args()

    page_rules = set(PAGE_RULE.findall(PAGE.read_text()))
    states, states_svg, problems = states_picture()
    component, component_svg = component_picture()
    pictures = {"component-states.svg": (states, states_svg), "component.svg": (component, component_svg)}
    for name, (picture, _) in pictures.items():
        for rule in sorted(picture.named - page_rules):
            problems.append(f"rules/{name} names the rule {rule}, which is not on rules/computation-graph.md")
    if not problems:
        for name, (_, text) in pictures.items():
            path = OUT / name
            if not args.check:
                path.write_text(text)
            elif not path.exists() or path.read_text() != text:
                problems.append(f"rules/{name} is not what this script writes: run python3 lib/spec/pictures.py")

    for name, (picture, _) in pictures.items():
        print(f"rules/{name}: names {len(picture.named)} rules of the page")
    if problems:
        for problem in problems:
            print(f"  problem: {problem}")
        print(f"{len(problems)} problems; no picture was written")
        return 1
    print("the pictures agree with the model and the rules page" + ("" if args.check else "; both were written"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
