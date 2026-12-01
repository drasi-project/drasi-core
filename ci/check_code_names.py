#!/usr/bin/env python3
# Copyright 2026 The Drasi Authors.
# Licensed under the Apache License, Version 2.0.

"""Refuse retired plugin-model words in code.

Code (identifiers, file and module names, configuration keys, wire names,
messages, scripts and CI) must not say "native", "legacy" or "ordinary".
Comments and documentation may, while the transition is described. The
retired crates under components/legacy/ are kept for reference only and are
not checked. Only files tracked by git are checked, so untracked build output
(such as target-* folders) is ignored.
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
]

EXCLUDED_PREFIXES = ("components/legacy/",)
# This checker and its test necessarily spell the checked words.
EXCLUDED_FILES = {"ci/check_code_names.py", "ci/test_code_names.py"}
NAMES = {"Makefile", "Cargo.toml"}
SUFFIXES = {".rs", ".py", ".sh", ".toml", ".yml", ".yaml", ".mk", ".proto"}


def checked(path):
    path = pathlib.PurePosixPath(path)
    text = str(path)
    if (
        text.startswith(EXCLUDED_PREFIXES)
        or text in EXCLUDED_FILES
        or path.name.endswith(".lock.yml")
    ):
        return False
    if path.name in NAMES or path.name.startswith("Dockerfile"):
        return True
    return path.suffix in SUFFIXES


def rust_code(text):
    """Blank Rust comments, keeping doc-test code inside fenced doc blocks."""
    out = []
    i, n = 0, len(text)
    fenced = False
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
                    fenced = not fenced and fence in ("", "rust", "no_run", "ignore",
                                                      "should_panic", "compile_fail",
                                                      "edition2021", "rust,no_run",
                                                      "rust,ignore")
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


def violations(path, text):
    code = code_of(path, text)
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
    return found


def files(root):
    listed = subprocess.run(
        ["git", "ls-files", "-z"],
        cwd=root, check=True, capture_output=True,
    ).stdout.decode().split("\0")
    return sorted(path for path in listed if path and checked(path)
                  and (root / path).is_file())


def main(argv):
    root = pathlib.Path(argv[1]) if len(argv) > 1 else pathlib.Path.cwd()
    failures = 0
    for path in files(root):
        text = (root / path).read_text(encoding="utf-8", errors="replace")
        for number, word in violations(path, text):
            location = path if number == 0 else f"{path}:{number}"
            print(f"{location}: {word}")
            failures += 1
    if failures:
        print(f"{failures} retired plugin-model name(s) in code; "
              "see ci/check_code_names.py", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
