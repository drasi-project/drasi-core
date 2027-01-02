#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Refuse retired plugin-model words and transitional names in code.

Code (identifiers, file and module names, configuration keys, wire names,
messages, scripts and CI) must not say "native", "legacy" or "ordinary".
Rust identifiers and Rust file names must not say "computation", and Rust
paths must not use a "v1" module namespace: one plugin model exists, so its
modules have topic names. They must not say "sink" for the output role (it is
"reaction"), "bootstrapper" (it is "bootstrap provider") or "consumer" (a
component that receives another's output is a subscriber); a few reviewed
names use "sink" or "consumer" in another sense. String literals keep persisted format identifiers
(such as "drasi.computation.schema/v1"), and prose may name the
ComputationGraph feature. Comments and documentation may use any of these
words, while the transition is described. The retired crates under
components/legacy/ are kept for reference only and are not checked. Only
files tracked by git are checked, so untracked build output (such as
target-* folders) is ignored.

The state store role must not be named by its earlier names: "index plugin",
"index backend" or "index provider", in any case and with a space, hyphen,
underscore or nothing between the words, in code and strings of every
checked file and in file names. A store keeps indexes; it is not one
(docs/glossary.md, "State store"). The query engine's own trait for a store
that creates a query's indexes keeps its reviewed name (STORE_ROLE_ALLOWED).

Rust names and Rust file names of the library and of the graph's crates
(REMOVED_IN) must not have a word of the design before the graph runner, such
as "pipe", "outbox" or "admission" (REMOVED_PARTS). Strings keep them: they are
the keys that a definition must not have.

"transformer" is retired everywhere outside components/legacy/: the role is a
continuous model (docs/glossary.md). It is refused, in any case, in the names
and contents of every tracked text file: identifiers, serialized names,
strings, comments and documents alike, except the reviewed occurrences in
RETIRED_ROLE_ALLOWED.
"""

import ast
import io
import pathlib
import re
import subprocess
import sys
import tokenize

WORD = re.compile(r"native|legacy|ordinary", re.IGNORECASE)
# A word part is a camelCase/PascalCase/UPPER/lowercase run inside an identifier.
PART = re.compile(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+|[0-9]+")

# Reviewed English words that contain a checked word but mean something else.
ALLOWED_PARTS = {
    "alternative",
    "alternatives",
    "alternatively",
    "extraordinary",
}

# Reviewed third-party names and references to the reference directory.
ALLOWED = [
    # The native-tls crate and Tiberius's feature of the same name
    # (re-exported by the SQL Server crates).
    re.compile(r"native[-_]tls", re.IGNORECASE),
    # The rustls-native-certs crate and its loader of the system trust store.
    re.compile(r"rustls[-_]native[-_]certs|load_native_certs"),
    # MySQL's authentication plugin, as named by the protocol crate.
    re.compile(r"MysqlNativePassword"),
    # The retired crates' reference directory itself.
    re.compile(r"components/legacy\b"),
    # drasi-server's example directory, which the GPU cluster lab image copies.
    re.compile(r"native-sse-client"),
]

# Word parts refused in Rust identifiers and file names (case-insensitive).
TRANSITIONAL_PARTS = {
    "computation",
    "computations",
    "sink",
    "sinks",
    "bootstrapper",
    "bootstrappers",
    "consumer",
    "consumers",
}
# Reviewed Rust names that use "sink" in its general sense (a destination for
# values), not as the output component role.
TRANSITIONAL_ALLOWED_IDENTIFIERS = {
    # MySQL replication's readiness callback.
    "StatusSink",
    "status_sink",
    # The bootstrap session's reply-state channel.
    "ReplyStateSink",
    "state_sink",
    # The query's future-queue consumer: the worker that takes due items off
    # the future queue (a work-queue consumer, not a subscriber).
    "FutureQueueConsumer",
    "AutoFutureQueueConsumer",
    "auto_future_queue_consumer",
    "TestFutureConsumer",
    "set_future_consumer",
    "terminate_future_consumer",
    "future_consumer_shutdown_request",
}
# Reviewed Rust names that are allowed only in one file.
TRANSITIONAL_ALLOWED_IN_FILE = {
    # OpenTelemetry's CONSUMER span kind.
    ("components/sources/otel/src/config.rs", "Consumer"),
    # The future-queue consumer passed to the query's timer loop.
    ("core/src/query/continuous_query.rs", "consumer"),
    # A fixture module that consumes re-exported types.
    ("xtask/src/bin/runtime-architecture/report.rs", "consumer"),
}
# The future-queue consumer's module file.
TRANSITIONAL_ALLOWED_FILES = {"core/src/query/auto_future_queue_consumer.rs"}
# Words of the design before the graph runner. The stages 1, 5 and 7 of the overhaul
# (lib/spec/overhaul/plan.md) removed what they named.
REMOVED_PARTS = {
    "admission", "admissions", "assess", "assessment", "assessments", "backpressure",
    "checkpoint", "checkpoints", "claim", "claims", "delivery", "deliveries", "fingerprint",
    "fingerprinted", "fingerprints", "frontier", "frontiers", "ingress", "lane", "lanes",
    "outbox", "pipe", "pipes", "qos", "ranked", "rebootstrap", "recovery", "relay", "relays",
    "transactional", "watermark", "watermarks",
}
REMOVED_IN = (
    "lib/src/", "lib/tests/", "graph-flow/", "graph-runner/",
    "components/contracts/src/contract", "components/contracts/src/definition",
    "components/scripted/", "components/test-graph/",
)
# Not in the build. What they test follows at its stage.
REMOVED_LEFT_OUT = ("lib/tests/fixtures/query_semantics.rs", "lib/tests/handled-branch-ownership/")
# Types and a function of the contract that the plugins use, until they move (stages 10 and 11).
REMOVED_UNTIL = {
    "PipeRequirements", "PipeCapability", "RankedEventOrder", "Backpressure",
    "DeliveryBatchIdentity", "DeliveryScope", "Claim", "InstanceClaims", "claims",
    "state_store_claims", "Fingerprint", "fingerprint", "Relay",
}
# Another sense: the standard library, the query engine, and the plain English of three tests.
REMOVED_ALLOWED = {
    "BrokenPipe", "RecoveryRequired", "recovery_required", "relay_the_pods",
    "story_11_a_reaction_tries_its_delivery_again", "story_11_a_failed_delivery_is_in_the_log",
}
# The tables of the removed keys.
REMOVED_ALLOWED_IN_FILE = {
    ("lib/src/management/removed.rs", "recovery"),
    ("lib/src/management/removed/tests.rs", "pipe"),
}
# The standard library's discarding writer.
SINK_ALLOWED = re.compile(r"\bio::sink\b")
# A "v1" module path segment, as in `computation::v1::Graph` or `mod v1`.
V1_SEGMENT = re.compile(r"(?<![\w])v1\s*::|::\s*v1\b|\bmod\s+v1\b")
# Generated protocol modules (OpenTelemetry's OTLP packages) are versioned by
# their own package names: paths into them, and the file declaring them.
V1_ALLOWED = re.compile(r"\bproto::(?:[a-z_]+::)*v1\b")
V1_ALLOWED_FILES = {"components/sources/otel/src/otlp.rs"}
IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")

EXCLUDED_PREFIXES = ("components/legacy/",)
# This checker and its test necessarily spell the checked words.
EXCLUDED_FILES = {"ci/check_code_names.py", "ci/test_code_names.py"}
NAMES = {"Makefile", "Cargo.toml"}
SUFFIXES = {".rs", ".py", ".sh", ".toml", ".yml", ".yaml", ".mk", ".proto"}


def checked(path, head=b""):
    """Whether a tracked file is code; `head` is the start of its contents.

    Dockerfiles (`Dockerfile*` and `*.Dockerfile`) are code, and so is a file
    without a suffix that starts with "#!" (a script).
    """
    path = pathlib.PurePosixPath(path)
    text = str(path)
    if (
        text.startswith(EXCLUDED_PREFIXES)
        or text in EXCLUDED_FILES
        or path.name.endswith(".lock.yml")
    ):
        return False
    if (path.name in NAMES or path.name.startswith("Dockerfile")
            or path.name.endswith(".Dockerfile")):
        return True
    if not path.suffix:
        return head.startswith(b"#!")
    return path.suffix in SUFFIXES


def rust_code(text):
    """Blank Rust comments, keeping doc-test code inside fenced doc blocks."""
    out = []
    i, n = 0, len(text)
    fenced = in_fence = False
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end == -1 else end
            line = text[i:end]
            doc = re.match(r"//[/!]\s?", line)
            if doc and not line.startswith("////"):
                body = line[doc.end():]
                if body.lstrip().startswith("```"):
                    fence = body.lstrip()[3:].strip()
                    # A closing fence ends any block; only Rust blocks are code.
                    fenced = not in_fence and fence in ("", "rust", "no_run", "ignore",
                                                        "should_panic", "compile_fail",
                                                        "edition2021", "rust,no_run",
                                                        "rust,ignore")
                    in_fence = not in_fence
                    out.append(" " * len(line))
                elif fenced:
                    out.append(" " * doc.end() + body)
                else:
                    out.append(" " * len(line))
            else:
                out.append(" " * len(line))
            i = end
            continue
        if text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            out.append(re.sub(r"[^\n]", " ", text[i:j]))
            i = j
            continue
        raw = re.match(r'b?r(#*)"', text[i:i + 300])
        if raw and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            close = '"' + raw.group(1)
            j = text.find(close, i + raw.end())
            j = n if j == -1 else j + len(close)
            out.append(text[i:j])
            i = j
            continue
        if c == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            out.append(text[i:j + 1])
            i = j + 1
            continue
        if c == "'":
            # A char literal, not a lifetime or label.
            literal = re.match(r"'(\\(x..|u\{[0-9a-fA-F]+\}|.)|[^\\'])'", text[i:i + 12])
            if literal:
                out.append(literal.group(0))
                i += literal.end()
                continue
        out.append(c)
        i += 1
    return "".join(out)


def python_code(text):
    """Blank Python comments and docstrings."""
    lines = text.splitlines(keepends=True)
    blank = []
    try:
        for token in tokenize.generate_tokens(io.StringIO(text).readline):
            if token.type == tokenize.COMMENT:
                blank.append((token.start, token.end))
        for node in ast.walk(ast.parse(text)):
            body = getattr(node, "body", None)
            if isinstance(body, list) and body and isinstance(body[0], ast.Expr):
                value = body[0].value
                if isinstance(value, ast.Constant) and isinstance(value.value, str):
                    blank.append(((value.lineno, value.col_offset),
                                  (value.end_lineno, value.end_col_offset)))
    except (SyntaxError, tokenize.TokenError):
        return hash_code(text)
    chars = [list(line) for line in lines]
    for (start_line, start_col), (end_line, end_col) in blank:
        for line in range(start_line, end_line + 1):
            row = chars[line - 1]
            first = start_col if line == start_line else 0
            last = end_col if line == end_line else len(row)
            for col in range(first, last):
                if row[col] != "\n":
                    row[col] = " "
    return "".join("".join(row) for row in chars)


def hash_code(text):
    """Blank `#` comments in shell, Make, TOML, YAML and Dockerfiles."""
    out = []
    for line in text.splitlines(keepends=True):
        quote = None
        cut = None
        for index, c in enumerate(line):
            if quote:
                if c == "\\" and quote == '"':
                    continue
                if c == quote:
                    quote = None
            elif c in "'\"":
                quote = c
            elif c == "#" and (index == 0 or line[index - 1] in " \t"):
                cut = index
                break
        if cut is None:
            out.append(line)
        else:
            out.append(line[:cut] + re.sub(r"[^\n]", " ", line[cut:]))
    return "".join(out)


def code_of(path, text):
    suffix = pathlib.PurePosixPath(path).suffix
    if suffix == ".rs":
        return rust_code(text)
    if suffix == ".py":
        return python_code(text)
    if suffix == ".proto":
        return re.sub(r"//[^\n]*", lambda m: " " * len(m.group(0)), text)
    return hash_code(text)


# One token of Rust code. A name is one token, so that the "r" at the end of a name or a string
# begins no raw string.
LITERAL = re.compile(
    r'''b?r(?P<h>#*)".*?"(?P=h)|"(?:[^"\\]|\\.)*"|'(?:\\.[^'\n]*|[^\\'\n])'|[A-Za-z_]\w*|.''',
    re.S,
)


def rust_without_strings(code):
    """Blank string and char literal contents in Rust code without comments."""
    def blank(match):
        text = match.group(0)
        literal = re.match(r'''b?r#*"|"|'.''', text)
        return re.sub(r"[^\n]", " ", text) if literal else text
    return LITERAL.sub(blank, code)


def transitional_violations(path, code):
    """Transitional names in Rust identifiers, module paths and file names."""
    if not path.endswith(".rs"):
        return []
    code = V1_ALLOWED.sub(lambda m: " " * len(m.group(0)), rust_without_strings(code))
    code = SINK_ALLOWED.sub(lambda m: " " * len(m.group(0)), code)
    found = []
    for number, line in enumerate(code.splitlines(), 1):
        for match in IDENTIFIER.finditer(line):
            word = match.group(0)
            if (word in TRANSITIONAL_ALLOWED_IDENTIFIERS
                    or (path, word) in TRANSITIONAL_ALLOWED_IN_FILE):
                continue
            if any(part.group(0).lower() in TRANSITIONAL_PARTS
                   for part in PART.finditer(word)):
                found.append((number, word))
        if path not in V1_ALLOWED_FILES and V1_SEGMENT.search(line):
            found.append((number, "v1"))
    if path not in TRANSITIONAL_ALLOWED_FILES and any(
            part.lower() in TRANSITIONAL_PARTS for part in re.split(r"[/._-]", path)):
        found.insert(0, (0, path))
    return found


def removed_violations(path, code):
    """A word of the design before the graph runner, in a Rust name of the library or a path."""
    if (not path.endswith(".rs") or not path.startswith(REMOVED_IN)
            or path.startswith(REMOVED_LEFT_OUT)):
        return []
    found = []
    for number, line in enumerate(rust_without_strings(code).splitlines(), 1):
        for match in IDENTIFIER.finditer(line):
            word = match.group(0)
            if (word in REMOVED_UNTIL or word in REMOVED_ALLOWED
                    or (path, word) in REMOVED_ALLOWED_IN_FILE):
                continue
            if any(part.group(0).lower() in REMOVED_PARTS for part in PART.finditer(word)):
                found.append((number, word))
    if any(part.lower() in REMOVED_PARTS for part in re.split(r"[/._-]", path)):
        found.insert(0, (0, path))
    return found


# The state store role under its earlier names.
STORE_ROLE = re.compile(r"index(?:es)?[ _-]?(?:backend|plugin|provider)s?", re.IGNORECASE)
# Reviewed names that keep the phrase.
STORE_ROLE_ALLOWED = [
    # The query engine's trait for a store that creates a query's indexes, and
    # its module (core/src/interface/index_backend.rs).
    re.compile(r"\bIndexBackendPlugin\b"),
    re.compile(r"\bindex_backend\b"),
]
STORE_ROLE_ALLOWED_FILES = {"core/src/interface/index_backend.rs"}


def store_role_violations(path, code):
    """An earlier name of the state store role, in code, strings or a path."""
    found = []
    for pattern in STORE_ROLE_ALLOWED:
        code = pattern.sub(lambda m: " " * len(m.group(0)), code)
    for number, line in enumerate(code.splitlines(), 1):
        for match in STORE_ROLE.finditer(line):
            start, end = match.start(), match.end()
            while start and (line[start - 1].isalnum() or line[start - 1] == "_"):
                start -= 1
            while end < len(line) and (line[end].isalnum() or line[end] == "_"):
                end += 1
            found.append((number, line[start:end]))
    if path not in STORE_ROLE_ALLOWED_FILES and STORE_ROLE.search(path):
        found.insert(0, (0, path))
    return found


RETIRED_ROLE = re.compile(r"transformer", re.IGNORECASE)
# Reviewed occurrences of "transformer", by file, each with its reason.
RETIRED_ROLE_ALLOWED = {
    # The glossary names the word it retires.
    "docs/glossary.md": re.compile(r'Not "transformer"'),
}
# A path into the retired crates' reference directory, which keeps the word.
LEGACY_PATH = re.compile(r"components/legacy/[\w./-]*")


def retired_role_violations(path, text):
    """The word "transformer" in a tracked file's name or contents."""
    found = []
    allowed = RETIRED_ROLE_ALLOWED.get(path)
    for number, line in enumerate(text.splitlines(), 1):
        line = LEGACY_PATH.sub(lambda m: " " * len(m.group(0)), line)
        if allowed:
            line = allowed.sub(lambda m: " " * len(m.group(0)), line)
        for match in RETIRED_ROLE.finditer(line):
            start, end = match.start(), match.end()
            while start and re.match(r"[\w-]", line[start - 1]):
                start -= 1
            while end < len(line) and re.match(r"[\w-]", line[end]):
                end += 1
            found.append((number, line[start:end]))
    if RETIRED_ROLE.search(path):
        found.insert(0, (0, path))
    return found


def violations(path, text):
    code = code_of(path, text)
    transitional = transitional_violations(str(path), code)
    transitional += removed_violations(str(path), code)
    transitional += store_role_violations(str(path), code)
    for pattern in ALLOWED:
        code = pattern.sub(lambda m: " " * len(m.group(0)), code)
    found = []
    for number, line in enumerate(code.splitlines(), 1):
        for match in WORD.finditer(line):
            start, end = match.start(), match.end()
            while start and (line[start - 1].isalnum() or line[start - 1] == "_"):
                start -= 1
            while end < len(line) and (line[end].isalnum() or line[end] == "_"):
                end += 1
            word = line[start:end]
            offset = match.start() - start
            part = next(
                (p.group(0) for p in PART.finditer(word)
                 if p.start() <= offset < p.end()),
                word,
            )
            if part.lower() not in ALLOWED_PARTS:
                found.append((number, word))
    if any(WORD.search(part) and part.lower() not in ALLOWED_PARTS
           for part in re.split(r"[/._-]", str(path))):
        found.insert(0, (0, str(path)))
    return sorted(found + transitional, key=lambda item: item[0])


def tracked(root):
    listed = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=root, check=True, capture_output=True,
    ).stdout.decode().split("\0")
    return sorted(path for path in listed if path and (root / path).is_file())


def leading_bytes(root, path):
    """The first bytes of a file without a suffix, which may be a script."""
    if pathlib.PurePosixPath(path).suffix:
        return b""
    with open(root / path, "rb") as handle:
        return handle.read(2)


def files(root):
    return [path for path in tracked(root) if checked(path, leading_bytes(root, path))]


def text_files(root):
    """Every tracked text file outside the reference directory."""
    found = []
    for path in tracked(root):
        if path.startswith(EXCLUDED_PREFIXES) or path in EXCLUDED_FILES:
            continue
        data = (root / path).read_bytes()
        if b"\0" not in data:
            found.append((path, data.decode("utf-8", errors="replace")))
    return found


def main(argv):
    root = pathlib.Path(argv[1]) if len(argv) > 1 else pathlib.Path.cwd()
    failures = 0
    for path in files(root):
        text = (root / path).read_text(encoding="utf-8", errors="replace")
        for number, word in violations(path, text):
            location = path if number == 0 else f"{path}:{number}"
            print(f"{location}: {word}")
            failures += 1
    for path, text in text_files(root):
        for number, word in retired_role_violations(path, text):
            location = path if number == 0 else f"{path}:{number}"
            print(f"{location}: {word}")
            failures += 1
    if failures:
        print(f"{failures} retired or transitional name(s); "
              "see ci/check_code_names.py", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
