# The headers of the models: what they say about the code

STEP model-headers: every sentence about the code in the comments of `lib/spec/*.qnt` is true today.

Each model has a header. It says what the design is, and two lists say what the code has: "What DrasiLib has today" and
"Where DrasiLib differs today". Most of both is from 2026-12-28 and before. Since then the old data path, the old hooks,
the pipes and the older durability were taken out, and DrasiLib runs on the flow core (`graph-flow/`, `graph-runner/`).
So the lists name files and types that are gone, say "No code follows this design yet", and call closed differences
open. Workers read these headers before they change code, and the overhaul is done only when no difference is left
(`../plan.md`, section 1.2).

This is reading. Nothing is built, no test is run, no checker, no simulator.

## The place

- Read the code in the commit that the primary names, with `git show <commit>:<path>` and `git grep <word> <commit>`.
  The checkout has unfinished work of another step: do not take a fact from it.
- The text that you change is `lib/spec/*.qnt` as it stands in the checkout (it has changes that are not committed, and
  they stay). Copy the 11 files to a folder of your own, change them there, and hand over one patch with paths
  `spec/…`. You change no file of the repository.

## What to do

1. List every sentence in a comment that says something about the code: a file, a type, a function, a test, "today", "in
   the code", "DrasiLib has", "no code". In the headers and inside the modules.
2. For each one look at the code:
   - **closed**: the code does what the model says. Take the entry out.
   - **still so**: keep it, with the names and files of today.
   - **partly**: say what is still different, in one or two sentences, with the names of today.
   - **not to decide by reading**: leave the sentence, and name it in the report with what would decide it.
   An entry is closed only when you have read the code that does it. A test with a name that fits is a pointer, not a
   proof: read it.
3. The heading stays when its list becomes empty, with the words "Nothing is known." and the date of the reading.
4. A difference that you find on the way and that no list names: do not add it. Put it in the report with file, line and
   an example with `orders` -> `big-orders` -> `email`. The primary decides.
5. A sentence that explains the design with the name of a Rust symbol gets the name of today.

## The rules for the text

- Only comments change. Show it: take the comments and the empty lines out of the old and the new file, and the two are
  the same, for each of the 11 files. The script for it is in your report.
- `python3 lib/spec/rules.py --check` and `python3 lib/spec/pictures.py --check` pass on your copy, if they can run there.
- Short sentences and simple words, for people who do not read English as their first language, and only the words of the
  product for its parts: source, continuous model, query, reaction.
- No path of a machine, no name of a step, a brief or a worker. A date is fine: "Read in the code on 2027-01-01."
- Do not write about what the code was before.

## The report

A table for each model: the entry in a few words, the verdict, the file and line (or the test) that shows it. Then what
you could not decide, then the differences that no list names. Then the script and its output.
