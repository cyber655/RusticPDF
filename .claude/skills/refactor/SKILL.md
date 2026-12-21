---
name: refactor
description: Refactor this PDF editor's Rust code without changing what it does, using the parts of "Clean Code" (Robert C. Martin) that fit Rust, egui and byte-exact PDF editing. Use it whenever the user wants code cleaned up, simplified, split, renamed, deduplicated or made easier to read or test, asks which code is the messiest, or mentions Clean Code or code smells. German requests count too - "refactoring", "refaktorieren", "aufräumen", "Code verbessern", "Funktion ist zu lang", "aufteilen", "umbenennen". Also use it when a feature is hard to add because the existing code is in the way. Not for bug hunting, new features or formatting alone.
---

# Refactoring the PDF editor

Refactoring means the structure changes and the behaviour does not. Here "behaviour" includes
the exact bytes written into a user's PDF, because the editor's promise is that everything
the user did not touch stays as it was. So the work is: prove the behaviour, change one
small thing, prove it again.

The rules in brackets, like [G5], are the numbers from chapter 17 of the book. They are explained,
with what they mean in this code, in `references/heuristics.md`. Read its sections on functions,
duplication, names and hidden order before choosing what to change, plus the ones for the area
you work in: types, errors, threads or tests. The last section lists the advice that does not
fit here, so that nobody "fixes" good Rust into Java.

## 1. Pick the target

- The user named a function or type: work on that and what it directly forces you to touch.
- The user named a file or area: measure, but only choose within it.
- The user asked for cleanup in general: measure, read the top candidates, then propose up to
  three with one sentence each on what is hard about them. Start with the best one unless
  the user wants to choose. One target per round keeps the diff reviewable.

If the right home for a piece of code is another file, moving it there is fine as long as only the
target uses it. If that would change other callers, too, report it as the next step instead.

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # cargo is often not on the PATH
CLIPPY_CONF_DIR=.claude/skills/refactor/scripts cargo clippy --lib -- \
  -W clippy::too_many_lines -W clippy::cognitive_complexity \
  -W clippy::too_many_arguments -W clippy::fn_params_excessive_bools 2>&1 \
  | grep -A1 -E 'too many|cognitive|bools' | grep -E '^warning|-->'
```

These numbers say where to look, not what is wrong. A flat `match` over PDF operators is
long and easy to read; 40 lines that mix pointer input, layout and undo are not. Most functions
here are short, so the few long ones stand out.

## 2. Secure the behaviour first

1. `git status` and `git diff --stat`. If there is uncommitted feature work in the files you
   are about to change, say so: the two will be mixed in one diff. Offer to commit it first,
   but commit only if the user agrees. If files change that you did not touch, another session
   is working here; stop and tell the user instead of building on a moving target.
2. Run `cargo test` and `cargo clippy --all-targets`, and keep both results for the comparison
   at the end. If a test is already red, report it and do not refactor the code it covers.
3. Find out what the tests really cover. List what the target does, one line per behaviour,
   starting with the rules of section 5 that apply to it. Then break them one at a time (flip a condition,
   drop a call), see whether a test fails, and undo each. One break is not enough: in a
   long function the obvious paths are tested and the rare ones are not.
4. Close the gaps before changing anything [T1]. Behaviour a user would notice gets a permanent
   test that passes on the old code. For combinations of inputs, an extra case in the
   fingerprint below is enough. What is impractical to test is moved unchanged and named in the report.
5. Take a stricter "before" picture. Do it after step 4, because new tests can add new pictures:

| You change | Before/after check |
|---|---|
| `lexer`, `scene`, `edit`, `document`, `font`, `flow`, `sysfont`, `picture` | Saved bytes: copy `scripts/same_output.rs` to `tests/zz_same_output.rs`, then `FINGERPRINT=<file> cargo test --test zz_same_output` before and after, and `diff` the two files. The output is deterministic, so any difference is a change in behaviour. It covers replacing, line breaking, turning, coloring and deleting, but not adding text or pictures and not page operations: put in calls for those if you change them. |
| `src/app/` | Screenshots: `SHOTS=<existing dir> cargo test --test ui`, compared with `cmp`. Some vary without any change: the history shows the time of day, and a few with a text cursor differ from run to run. So take the "before" three times into separate folders. Only a shot that matches none of them needs a look. |
| `pdfium`, `print`, `snap` | `cargo test --test print` and `--test snap`, plus the pixel tests in `editing`. |

Keep the results outside the repository. `tests/zz_same_output.rs` stays until after the very last edit,
then it is deleted.

## 3. Understand before moving code [G21]

Read the whole function, its callers and the types it uses. Then say in one sentence what it does.
If the sentence needs an "and", you have found the first cut. Comments that explain a *why*
(a quirk of PDF viewers, of macOS, of egui) mark knowledge that was expensive to get:
they move along with the code they explain.

## 4. Change in small steps

Work in this order, because each step makes the next one easier:

1. Delete what is dead or redundant [G9, F4, C3].
2. Rename until the code says what it means [N1-N7].
3. Name intermediate values, conditions and numbers [G19, G28, G25].
4. Remove duplication [G5].
5. Extract functions so that each stays on one level of detail [G30, G34].
6. Move functions and data to the type or module they belong to [G14, G17].
7. Shrink argument lists and flags [F1, F3].

Not every target needs all seven. After each step run `cargo test` and the before/after check; both take
seconds once built.
If it goes red, undo that step and take a smaller one, rather than patching forward: that
is how a cleanup turns into a rewrite. A later step may undo an earlier one, which is normal.

Do not run `cargo fmt`. There is no `rustfmt.toml`, and the code is laid out more
compactly than the default, so it would rewrite hundreds of unrelated places. Match the lines around you.

## 5. What must survive every refactoring

- **Untouched bytes stay untouched.** `edit` replaces byte ranges of single operators.
  Do not turn that into "parse everything, write everything back".
- **All changes to an open document go through `Pdf`** (`set`, `add`, `touch`, `commit_about`,
  `rollback`). Writing into `doc.objects` directly is invisible to undo.
- **One user action is one undo step, and a failed one leaves nothing behind.** Keep the
  pairing of `commit_about` and `rollback` on every path, including early returns.
- **`finish_edits` comes before actions that depend on the document.** That order is a real
  dependency even though the compiler does not see it [G31].
- **Two interpreters agree.** `Scene::build` and `State::at` in `edit` both follow the graphics
  state (`q`, `Q`, `cm`, clips). Change one, check the other.
- **Order within a frame matters.** Shortcuts are consumed longest first, and dropped files are
  handled after the panels. An extra `ui.scope` or a new child `Ui` also changes automatic
  widget ids and layout; extracted UI functions take the same `&mut Ui`.
- **The core does not know the interface.** Modules directly in `src/` do not use `egui` or `app`.
- **PDFium stays in `pdfium.rs` on its own thread**, reached only through `Engine`. Every `unsafe`
  block keeps a `SAFETY` comment that is still true.
- **Texts are behaviour.** Labels and messages are seen by users and checked by tests.

## 6. Know when to stop

Stop when a reader finds pretty much what they expect from each name, not when no function could
be split further. An extraction is only worth it if its name says more than the code did.
If you would need five parameters or a struct that only carries arguments, leave it
in place or look for a better cut. In order of priority: tests pass, no duplication, intent is clear, few parts.

Bugs you find on the way are findings, not refactorings. Report them and fix them separately if
the user wants, otherwise nobody can tell which change altered the behaviour.

## 7. Finish

- `cargo test`, and Clippy with no new warnings compared to before.
- The before/after check shows no difference.
- Read the full diff once as a reviewer: leftovers, comments that no longer fit, module docs in
  `src/lib.rs` if a module was added or its job changed.
- Temporary files are gone.

Then tell the user, in their language: what was hard to read and what is better now, how it was
checked, and what you noticed but left alone. If a check was not run, say that. Commit only when asked,
and keep refactoring and feature changes in separate commits.
