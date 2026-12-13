# developer-guide

The drasi-lib developer guide: the book that takes Rust developers from a first working application to full command of drasi-lib. `README.md` is the book; `stockroom/` is its companion starter, the running example that readers copy and extend; `check_book.py` and `network_smoke.py` check both. Follow this file for any change to them, and follow its update procedure whenever the guide is brought in line with code changes.

## Purpose and scope (read first; do not drift)
- This is **the definitive developer guide for drasi-lib**. It teaches everything a Rust developer needs to build on drasi-lib *and to extend it*: building, composing, operating and recovering applications; **using the plugins** that connect a graph to external systems; and **writing plugins of every type** (source, reaction, continuous model, bootstrap provider, service, and the secret-store, identity and index/state-store providers), through testing, packaging, signing and publishing.
- Audience: Rust developers new to Drasi, whether they build applications, plugins, or both. Plugin authors are readers of this book, not of a separate guide.
- Every capability is taught on the Stockroom path with code that runs: Stockroom uses real plugins in its lessons and writes its own plugins of each type in Part V.
- **It is not a reference.** Field-by-field formats, settings tables, data schemas and the data model, capability tables, error and refusal catalogues, telemetry names, the ABI and wire format, and plugin catalogues belong in the technical reference (`docs/reference/` at the repository root); the book links to them. When a change would add reference material here, put it in the reference and link to it instead.
- The per-type standards beside the plugin code (`components/<type>/STANDARD.md`) are the checklists a plugin must meet; each Part V chapter ends by linking its type's standard. They are not lessons, and lessons do not live there.
- The plan this scope comes from is CW-168 in `lib/docs/computation-graph-remaining-work.md`.

## What the book is
- A book, not a reference or a website: one linear, logically ordered path from a first working example, through the machinery, to a capstone. A site can be generated from it later, so its structure must already work as that site's architecture
- It teaches all of drasi-lib - maintaining state, detecting and reacting to change, custom processing, continuous queries, composition, recovery, configuration, lifecycle, plugins and process isolation - not only queries. Readers are Rust developers new to Drasi; the aim is a source they can start with, learn from and use to master drasi-lib, at the standard of The Rust Programming Language
- Lessons from the books it is modelled on:
  - The Rust Programming Language: no concept catalog up front; a whole working program early, then concepts in the order the reader needs them, and the hardest material as the capstone rather than an appendix. The book is the path; rustdoc is the catalog
  - Pro Git: parts a reader can stop after, diagrams of the model before the commands, and a summary at the end of every chapter
  - Learn You Some Erlang for Great Good!: carry the reader past the tutorial into the advanced machinery, and keep the far end current, because a book that covers everything goes stale there first
  - Crafting Interpreters: one artifact runs through the whole book; each chapter adds one capability that works before the next chapter starts, and opens by saying what the reader will have at its end
  - The Racket Guide and Reference: a guide and a reference cross-link but are different texts; never dump every signature into the narrative

## Structure
- The opening says what drasi-lib is and what it enables: maintaining state and detecting and notifying change, with continuous queries as a key use case, and plugins that detect changes in external systems (including joins across sources) and deliver notifications to many external systems without custom code. Next it says what the guide covers, then introduces Stockroom as the way it teaches. Don't tell newcomers what they don't need
- Five parts, each a place where a reader can stop: Part I, Build a working application; Part II, Compose and operate, which ends by connecting external systems through a graph definition; Part III, Make processing recoverable, which ends with the capstone; Part IV, Build a deployable application; and Part V, Extend drasi-lib with plugins, one chapter per plugin type, each ending with a link to its `components/<type>/STANDARD.md`. Then come Appendix A (vocabulary), B (API and example navigation), C (query-language essentials) and D (settings reference)
- Chapters are numbered consecutively from 1 across the parts (`### N. Title`), and the Contents lists each one. Each chapter opens by saying what the reader will have at its end, gives the reader something to run or change ("Try it") and shows the result, and ends with exactly one `**Summary.**` paragraph
- Chapter 1: readers copy `stockroom/` beside their drasi-core checkout and run it (no `cargo new`, no hand-edited `Cargo.toml`), then make a change and see the application respond. A lesson never ends with the reader only watching log output
- Stockroom grows chapter by chapter, and each capability works before the next chapter starts. Put new material where a reader needs it on that path, never in an "updates" section. Introduce every name before using it, and keep Chapter 1's first code as simple as the lesson allows
- The number of chapters follows the material. Add a chapter, or split one, when a capability needs its own working step on the path; reference material belongs in an appendix or the API docs instead. Prefer adding a chapter at the end of the part it belongs to. Renumbering changes chapter anchors, so in the same change update the Contents, every cross-reference in the book and the links from other documents
- Optional branches are marked **Alternative** or **Host profile**; the main path never depends on them
- Explain why and how, show the calls each lesson needs, and send readers to Appendix B, rustdoc and the component READMEs for the rest. Keep heading anchors stable where you can, because other documents link to them

## Scope
- The guide covers the current plugin model only. Leave out the retired crates in components/legacy/, and don't sort plugins into "native", "legacy" or "ordinary"
- Integration tables list the plugins that exist (components/PLUGINS.md and the plugin source), with accurate inputs and outputs
- Prerequisites are accurate, not overstated. Linux and macOS steps are tested; label Windows and PowerShell steps as untested unless they have been tested

## Language
- Plain language a Rust developer is comfortable with. Rust and Cargo vocabulary is fine; internal jargon isn't. Define each Drasi term where it first appears and in Appendix A
- Use the code's current names for types, methods, crates, component roles, configuration keys and kinds, and follow every rename through the prose, tables, diagrams and starter (the output role is a Reaction; a bootstrap provider is never a "bootstrapper")
- Describe current behavior only: no history or dates, no "now", "no longer" or "previously" comparisons, no migration notes, no plan, decision or backlog IDs in the narrative, and no commentary on how the guide was written
- Prefer positive, direct instructions; use "don't" or "must not" only where a reader would otherwise cause damage. Write short sentences in the active voice, with concrete Stockroom examples
- One name per concept in the prose and the starter code (for example, one instance-scope constant used everywhere)

## Companion code and the checker
- stockroom/ is a standalone crate: an empty `[workspace]` table, `../drasi-core/...` path dependencies, its own `Cargo.lock`, and a `rust-toolchain.toml` that pins Rust 1.95.0. Lessons select the features `normalize`, `persistence`, `plugins`, `management` and `callbacks`. The `plugins` feature links the integrations Chapter 9 uses and Stockroom's own plugin in `src/extensions/`; `definition <file>` runs any of the lesson definitions (`connect.yaml`, `feed.yaml`, `notify.yaml`, `priority.yaml`), and a starter test compiles each of them
- Every Rust fence in the book has a marker. `<!-- excerpt: stockroom/src/<file>.rs#<anchor> -->` shows exactly the code between `// ANCHOR: <anchor>` and `// ANCHOR_END: <anchor>` in the starter, and `check_book.py --sync-excerpts` refreshes it. `<!-- illustration: <id> -->` code compiles inside the starter's test build, using the context declared for it in `compile_contexts()` in check_book.py; every new illustration needs one
- Every `cargo run`, `test`, `doc` or `build` line in the book uses `--locked`; JSON fences must parse; local links and anchors must resolve
- check_book.py also checks the book's shape: chapters numbered 1, 2, 3 and so on in order, a Contents entry with the heading's title for each chapter, and exactly one `**Summary.**` per chapter
- `check_book.py --test` copies the starter beside a link to the repository (the reader's layout), checks formatting, compiles every illustration, and runs the starter's tests with default features and with all five features. `--network` also builds the HTTP source and the SSE and HTTP reaction plugins, and runs network_smoke.py against the real Stockroom binary. Update both scripts when crate names, features or plugin packages change
- check_book.py builds in the repository's target/ unless `CARGO_TARGET_DIR` is set; reuse one build folder rather than creating one per run

## Done means (any change to the book or the starter)
- `python3 lib/docs/developer-guide/check_book.py --test --network` passes
- The starter builds without warnings: in a copy laid out as check_book.py lays it out, `cargo clippy --locked --all-targets --features normalize,persistence,plugins,management,callbacks -- -D warnings` passes
- Every command you added or changed runs exactly as written from a reader's copy, and every printed output the book shows matches what the program prints
- The test workflow (`.github/workflows/test.yml`) runs the check above, and `make check-code-names` covers the starter's code. If either has been suspended (see the remaining-work backlog), restoring it is part of bringing the guide up to date

## Bringing the guide up to date with code changes
1. Find the baseline: `git log -1 --format='%H %ad %s' -- lib/docs/developer-guide`. Read every commit since then (breaking ones are marked `!`) and the diff of lib, core, components (except components/legacy), middleware, Cargo.toml, Makefile, ci and .github. Then read the current public API for everything the guide teaches, not only the diff
2. Collect leads and verify each against the code before acting on it: the guide's entries in the remaining-work backlog (lib/docs/computation-graph-remaining-work.md), any review reports you were given, and check_book.py run without options (broken links and drifted excerpts)
3. Keep an inventory outside the repository, with one row per change that affects the guide: renamed, moved or removed APIs, crates, modules and files; configuration keys, kinds and defaults; behavior, errors and printed output; plugins added, removed or renamed; and new capabilities. Give each row its evidence, the chapters, excerpts and starter files it affects, and the planned change. Mark each row done, or dropped with the reason
4. Update the starter first: it builds without warnings and passes its tests against the current code, each lesson keeps its behavior, and the commands readers type stay stable where possible. Keep the excerpt anchors, run `check_book.py --sync-excerpts`, then reread the prose around every excerpt
5. Update the book chapter by chapter, in order: names, paths, configuration keys, kinds, defaults, errors and printed output; illustrations, tables and diagrams; the appendices and the maintenance note at the end of Appendix B; links to moved files. Remove whatever describes code that no longer exists, and leave no notes about what changed. When the work is split between agents, give each one this file and its chapters, then make one consistency pass over the whole book (terms, constants, cross-references and claims chapters make about each other)
6. If a heading changes, update links to its anchor in other documents (`grep -rn 'developer-guide/README.md#'`), except under components/legacy/
7. Validate: everything under "Done means"; run every lesson as a reader would from a fresh copy and compare each printed output with the book; run the capstone's resume and Ctrl-C path at least 40 times without a hang; check that each complete JSON or YAML definition the book shows deserializes into its current Rust type (add a starter test where none does); and run `git diff --check`
8. Review as a reader: have someone other than the author (a separate review agent is fine) read the book in order as a Rust developer new to Drasi, and report statements that are wrong against the code, steps that fail, unexplained terms, contradictions between chapters, places that rely on something not yet taught, missing capabilities, history or narration, and hard sentences. Fix them and rerun the affected checks
9. Don't change library or plugin code to make the guide work. Report each defect or missing API with file:line evidence, and record it in the remaining-work backlog when asked
10. Report what changed by part and chapter, the new capabilities covered, the inventory's counts, the validation results with numbers, the defects found, statements you couldn't verify, and documents outside the guide that are now stale
