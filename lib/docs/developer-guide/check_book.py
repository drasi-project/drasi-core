"""Check book links/excerpts and optionally exercise the copied starter.

Run from any directory:
    python3 lib/docs/developer-guide/check_book.py --test --network

The test copy uses the same sibling layout as the book. The repository itself
is linked, never cloned or modified by this checker.
"""

import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import textwrap
import unicodedata


BOOK = Path(__file__).resolve().parent
REPOSITORY = BOOK.parents[2]
RUST_BLOCK = re.compile(
    r"<!-- (excerpt|illustration): ([^\n]+) -->\s*```rust\n(.*?)\n```", re.S
)


def rust_blocks(text):
    blocks = list(RUST_BLOCK.finditer(text))
    if len(blocks) != len(re.findall(r"^```rust$", text, re.M)):
        raise SystemExit("Every Rust fence needs an excerpt or illustration marker.")
    return blocks


def source_excerpt(reference):
    filename, anchor = reference.split("#", 1)
    path = (BOOK / filename).resolve()
    if not path.is_relative_to(BOOK / "stockroom"):
        raise SystemExit(f"Excerpt must come from the compiled starter: {reference}")
    source = path.read_text()
    start = f"// ANCHOR: {anchor}\n"
    end = f"// ANCHOR_END: {anchor}"
    if source.count(start) != 1 or source.count(end) != 1:
        raise SystemExit(f"Missing or duplicate source anchor: {reference}")
    return textwrap.dedent(source.split(start, 1)[1].split(end, 1)[0]).strip()


def sync_excerpts():
    path = BOOK / "README.md"
    text = path.read_text()
    rust_blocks(text)
    def replace(match):
        if match[1] == "illustration":
            return match[0]
        return f"<!-- excerpt: {match[2]} -->\n```rust\n{source_excerpt(match[2])}\n```"
    path.write_text(RUST_BLOCK.sub(replace, text))


def outside_fences(text):
    """The text with fenced code blanked, keeping one line per original line."""
    lines = []
    fenced = False
    for line in text.splitlines():
        if line.startswith("```"):
            fenced = not fenced
            lines.append("")
        else:
            lines.append("" if fenced else line)
    return "\n".join(lines)


def anchors(path):
    text = path.read_text()
    found = set(re.findall(r'<a\s+id="([^"]+)"', text))
    occurrences = {}
    for line in outside_fences(text).splitlines():
        if not re.match(r"^#{1,6} ", line):
            continue
        title = re.sub(r"^#+ ", "", line).strip().lower()
        title = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", title)
        slug = "".join(
            char for char in title
            if char in "-_ " or unicodedata.category(char)[0] not in "PS"
        ).replace(" ", "-")
        count = occurrences.get(slug, 0)
        occurrences[slug] = count + 1
        found.add(slug if count == 0 else f"{slug}-{count}")
    return found


def check_book():
    path = BOOK / "README.md"
    text = path.read_text()
    failures = []
    links = 0
    if sum(line.startswith("```") for line in text.splitlines()) % 2:
        failures.append("unbalanced fenced code blocks")
    for match in re.finditer(r"(?<!!)\[[^\]]+\]\(([^)]+)\)", text):
        link = match[1]
        if re.match(r"^[a-zA-Z]+:", link):
            continue
        destination, _, fragment = link.partition("#")
        target = path.parent / destination if destination else path
        links += 1
        if not target.exists():
            failures.append(f"missing local link: {link}")
        elif fragment and target.suffix == ".md" and fragment not in anchors(target):
            failures.append(f"missing local anchor: {link}")
    chapters = check_shape(outside_fences(text), failures)
    for index, value in enumerate(re.findall(r"^```json\n(.*?)\n```", text, re.M | re.S), 1):
        try:
            json.loads(value)
        except json.JSONDecodeError as error:
            failures.append(f"invalid JSON example {index}: {error}")
    for command in re.findall(r"^cargo (?:run|test|doc|build)[^\n]*", text, re.M):
        if "--locked" not in command:
            failures.append(f"Cargo commands must use the tracked lockfile: {command}")
    excerpts = [block for block in rust_blocks(text) if block[1] == "excerpt"]
    for block in excerpts:
        if source_excerpt(block[2]) != textwrap.dedent(block[3]).strip():
            failures.append(f"excerpt drift: {block[2]}; run with --sync-excerpts")
    if failures:
        raise SystemExit("\n".join(failures))
    print(f"Checked {links} local links, {chapters} chapters, and {len(excerpts)} source-linked excerpts.", flush=True)


def check_shape(prose, failures):
    """Chapters are numbered 1, 2, 3, ... in order, each is listed in the
    Contents and each ends with one summary; their number can grow."""
    headings = list(re.finditer(r"^### (\d+)\. (.+)$", prose, re.M))
    chapters = [(int(match[1]), match[2].strip()) for match in headings]
    numbers = [number for number, _ in chapters]
    if not numbers or numbers != list(range(1, len(numbers) + 1)):
        failures.append(f"chapters must be numbered 1, 2, 3, ... in order: {numbers}")
    inside = 0
    for index, match in enumerate(headings):
        end = headings[index + 1].start() if index + 1 < len(headings) else len(prose)
        body = prose[match.end():end]
        section = re.search(r"^## ", body, re.M)
        if section:
            body = body[:section.start()]
        summaries = body.count("**Summary.**")
        inside += summaries
        if summaries != 1:
            failures.append(f"chapter {match[1]} needs exactly one **Summary.** paragraph")
    if prose.count("**Summary.**") != inside:
        failures.append("**Summary.** paragraphs belong only in numbered chapters")
    contents = re.search(r"^## Contents$(.*?)^## ", prose, re.M | re.S)
    listed = re.findall(r"^(\d+)\. \[([^\]]+)\]\(#[^)]+\)$", contents[1], re.M) if contents else []
    if [(int(number), title) for number, title in listed] != chapters:
        failures.append("the Contents must list every numbered chapter, in order, with its heading's title")
    return len(chapters)


def compile_contexts(project):
    """Compile named illustrations; exact excerpts compile in the real starter."""
    blocks = rust_blocks((BOOK / "README.md").read_text())
    illustrations = {block[2]: block[3] for block in blocks if block[1] == "illustration"}
    if len(illustrations) != sum(block[1] == "illustration" for block in blocks):
        raise SystemExit("Illustration IDs must be unique.")
    provider = "state_store: Arc<dyn drasi_core::graph::StateStore>"
    query = "query: PluginQuery"
    batch = "mut batch: ComponentBatchBuilder"
    contexts = {
        "component-members": f"inventory: Inventory, {query}, alerts: Alerts",
        "input-edge": batch,
        "readiness": "core: DrasiLib, readiness: QueryReadiness",
        "quantity-patch": "items",
        "synthetic-join": "",
        "live-results": "",
        "source-pipeline": "expression",
        "print-graph": "items",
        "continuation-chunk": "items",
        "byte-pipe": "expression",
        "state-store-plugin": "",
        "delivery-tracking": query,
        "sqlite-bootstrap": f"{query}, mut source: ComponentSpecification, bootstrap: ComponentSpecification, source_factory: Arc<dyn ComponentFactory>, bootstrap_factory: Arc<dyn ComponentFactory>",
        "bootstrap-binding": f"{query}, {batch}, bootstrap_provider: Arc<dyn SubscriberBootstrapProvider>",
        "channel-definition": "items",
        "envelope-codec": "items",
        "source-admission": provider,
        "admission-contract": "admission-method",
        "admission-retry": "admission: Arc<SourceAdmission>, input: ChangeEnvelope",
        "admission-wait": "admission: Arc<SourceAdmission>, producer: ProducerSession, next: ChangeEnvelope",
        "journal-binding": f"journal: Arc<QosChannel>, {batch}",
        "external-handler": "items",
        "source-transaction": "items",
        "transaction-container": f"definition: TransactionModelDefinition, registry: Arc<TransactionalContinuousModelRegistry>, {provider}",
        "shared-pipe": "channel: Arc<QosChannel>, journal_resource_id: ResourceId, group_resource_id: ResourceId",
        "query-factory": "",
        "provider-resource": f"{provider}, {batch}, indexes: ResourceId, specification: ComponentSpecification, factory: Arc<dyn ComponentFactory>",
        "state-owner-inventory": "items",
        "provider-instances": "secrets_file: &Path",
        "secret-reference": "",
        "credential-request": "service: drasi_plugin_sdk::CredentialService",
        "apply-configuration": "items",
        "restart-preview": "core: &DrasiLib",
        "relationship-policy": batch,
        "owned-worker": "items",
        "quantity-validator": "items",
        "application-channel": "",
        "component-selection": "core: &DrasiLib",
        "late-query-entry": "core: &DrasiLib",
        "component-references": "items",
        "state-partition": "items",
        "query-plugin-host": "items",
        "builder-entries": "",
        "external-state-inventory": "items",
        "delivery-guarantee": "items",
        "live-management": "items",
        "reread-check": "items",
        "control-readiness": "items",
        "batched-reaction": "items",
        "input-bindings": "items",
    }
    missing = illustrations.keys() - contexts.keys()
    if missing:
        raise SystemExit(f"Missing illustration contexts: {sorted(missing)}")
    common = """#![allow(dead_code, unused_imports, unused_variables, unused_mut, unused_assignments)]
use crate::*;
use crate::persistence::INSTANCE;
use drasi_core::interface::FailureMode;
use std::num::NonZeroUsize;
"""
    # These shared helper functions are also taken directly from their fences.
    common += illustrations["channel-definition"] + "\n" + illustrations["envelope-codec"] + "\n"
    modules = [common]
    for name, code in illustrations.items():
        if not re.fullmatch(r"[a-z][a-z0-9-]*", name):
            raise SystemExit(f"Invalid illustration ID: {name}")
        context = contexts[name]
        if context == "items":
            body = code
        elif context == "admission-method":
            body = "struct Admitted { admission: Arc<SourceAdmission> }\nimpl Admitted {\n" + code + "\n}"
        elif context == "expression":
            body = "fn excerpt() -> anyhow::Result<()> { let _value = " + code + ";\nOk(())\n}"
        else:
            body = f"async fn excerpt({context}) -> anyhow::Result<()> {{\n{code}\nOk(())\n}}"
        modules.append(f"mod {name.replace('-', '_')} {{\nuse super::*;\n{body}\n}}\n")
    (project / "src/book_fragments.rs").write_text("\n".join(modules))
    with (project / "src/main.rs").open("a") as source:
        source.write(
            '\n#[cfg(all(test, feature = "normalize", feature = "persistence", '
            'feature = "plugins", feature = "management", feature = "callbacks"))]\nmod book_fragments;\n'
        )
    print(f"Compiling {len(illustrations)} illustrations and the source for {len(blocks)-len(illustrations)} exact excerpts.", flush=True)


@contextlib.contextmanager
def reader_layout(work):
    """Yields one fixed directory for the reader's layout, emptied of the last run.

    The same path every run keeps the dependencies' package paths, and so their
    build artifacts, the same: a random directory would rebuild every drasi-core
    crate on each run and fill the build folder.
    """
    root = work / "book-reader"
    root.mkdir(exist_ok=True)
    link = root / "drasi-core"
    if link.is_symlink() or link.is_file():
        link.unlink()
    shutil.rmtree(root / "stockroom", ignore_errors=True)
    yield str(root)


def test_starter(test, network):
    environment = dict(os.environ)
    environment.setdefault("CARGO_TARGET_DIR", str(REPOSITORY / "target"))
    environment["RUST_LOG"] = "error"
    # The reader's copy lives in the build folder, so a run writes nothing
    # into the repository's target/ when another build folder is chosen.
    work = Path(environment["CARGO_TARGET_DIR"]).resolve()
    environment["CARGO_TARGET_DIR"] = str(work)
    work.mkdir(parents=True, exist_ok=True)
    with reader_layout(work) as directory:
        root = Path(directory)
        (root / "drasi-core").symlink_to(REPOSITORY, target_is_directory=True)
        project = root / "stockroom"
        shutil.copytree(BOOK / "stockroom", project, ignore=shutil.ignore_patterns("target"))
        subprocess.run(["cargo", "fmt", "--", "--check"], cwd=project, env=environment, check=True)
        if test:
            compile_contexts(project)
            for arguments in [
                ["test", "--locked", "--quiet"],
                ["test", "--locked", "--quiet", "--features", "normalize,persistence,plugins,management,callbacks"],
            ]:
                subprocess.run(["cargo", *arguments], cwd=project, env=environment, check=True)
        if network:
            build = subprocess.run([
                "cargo", "build", "--locked", "--quiet", "--features", "plugins",
                "--message-format=json",
            ], cwd=project, env=environment, stdout=subprocess.PIPE, text=True)
            if build.returncode:
                print(build.stdout, file=sys.stderr)
                build.check_returncode()
            executable = None
            for line in build.stdout.splitlines():
                message = json.loads(line)
                if (message.get("reason") == "compiler-artifact"
                        and message["target"]["name"] == "stockroom"
                        and message.get("executable")):
                    executable = Path(message["executable"])
            if executable is None:
                raise SystemExit("Cargo did not report the Stockroom executable.")
            # Stockroom links the HTTP reaction as a dependency. That build
            # writes a library without the plugin export to the same paths,
            # so remove it and build the loadable libraries afterwards.
            for directory in [executable.parent, executable.parent / "deps"]:
                for extension in ["so", "dylib", "dll"]:
                    for name in ["libdrasi_reaction_http", "drasi_reaction_http"]:
                        (directory / f"{name}.{extension}").unlink(missing_ok=True)
            subprocess.run([
                "cargo", "build", "--locked", "--quiet",
                "-p", "drasi-source-http",
                "-p", "drasi-reaction-sse",
                "-p", "drasi-reaction-http",
                "--features", "dynamic-plugin",
            ], cwd=REPOSITORY, env=environment, check=True)
            # Stockroom's own plugin as a loadable library (Chapter 25).
            subprocess.run([
                "cargo", "build", "--locked", "--quiet",
                "--manifest-path", "plugin/Cargo.toml", "--features", "dynamic-plugin",
            ], cwd=project, env=environment, check=True)
            subprocess.run([
                sys.executable, str(BOOK / "network_smoke.py"),
                "--binary", str(executable),
                "--libraries", str(executable.parent),
            ], cwd=project, env=environment, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test", action="store_true", help="also compile and test the complete starter")
    parser.add_argument("--network", action="store_true", help="build plugins and smoke-test the network lessons (Linux/macOS)")
    parser.add_argument("--sync-excerpts", action="store_true", help="refresh marked excerpts from source")
    options = parser.parse_args()
    if options.sync_excerpts:
        sync_excerpts()
    check_book()
    if options.test or options.network:
        test_starter(options.test, options.network)


if __name__ == "__main__":
    main()
