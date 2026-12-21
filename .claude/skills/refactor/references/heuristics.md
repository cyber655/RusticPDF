# Clean Code, filtered for this project

The numbers are those of chapter 17 in "Clean Code" (Robert C. Martin, 2008), so a rule can be
looked up there. Everything else is about what the rule means in this code. The names of functions
are examples from the time of writing; check that they still exist before relying on them.

Contents:
[Functions](#functions) · [Duplication](#duplication) · [Names](#names) ·
[Expressions and numbers](#expressions-and-numbers) · [Types and modules](#types-and-modules) ·
[Hidden order](#hidden-order) · [Errors](#errors) · [Boundaries and threads](#boundaries-and-threads) ·
[Comments and layout](#comments-and-layout) · [Tests](#tests) · [Left out on purpose](#left-out-on-purpose)

## Functions

**One thing, one level of detail [G30, G34].** A function's steps should all sit one level below its name.
Mixed levels are the most common problem in the long functions here. Typical cuts:

- *Interface code* often does four things in one body: read input, lay out, paint, then act on the
  document. Cut it in that order. Let the drawing part return what happened and act afterwards:

  ```rust
  /// What the user did in the page list during this frame.
  #[derive(Default)]
  struct ListInput { clicked: Option<ObjectId>, delete: bool, drop_at: Option<usize> }

  let input = self.draw_pages(ui, &pages);
  self.apply_list_input(input, &pages);
  ```

  This also ends most fights with the borrow checker, since nothing is changed while `self.open` is
  borrowed for drawing. If a part needs only `self.textures`, pass that field, not all of `self`.
- *Interpreters* (`Scene::build`, `State::at`) are one flat `match` per operator. Keep the table, because
  it reads like the PDF specification. Move an arm out once it has logic of its own.
- *Edits* run in phases: compare, choose glyphs, embed fonts, compute positions, write. A blank line
  followed by a comment that announces the next phase is a function waiting for its name.

Extract if the new name says more than the code did. `handle_part_two` does not.

**Few arguments [F1].** Three or fewer are easy to follow. `pdf`, `scene` and what is selected are a
natural set here, so four can be fine. With more, look for values that always travel together and
give them a struct with a name from the domain, as `Part`, `Planned` and `StreamEdit` do. An
`#[allow(clippy::too_many_arguments)]` is a good candidate. If most arguments are fields of one type, the
function wants to be a method of it.

**No flags [F3, G15].** `finish_text_editor(false)` does not tell a reader what happens. Prefer two functions
(`keep_text`, `discard_text`) or an enum with two named values. A `bool` that is plain data, like `is_error`
in a struct, is fine.

**Do or answer, not both.** A method should change something or tell something. Exceptions that are
well established: `commit` returning whether there was anything to commit, `take`, `insert`, and
in egui a function that draws and returns what the user did with it.

**Dead code [G9, F4].** This is a library crate with `pub` modules, so the compiler does **not** warn
about unused `pub` functions. Search for callers in `src` and `tests`. If only a test uses it, ask whether
it exists for that test (`is_idle` does, and says so) or is a leftover.

## Duplication

**[G5] is the most valuable rule in the book.** Duplicated knowledge is worse than duplicated lines. Look for:

- The same formula in two places. The width of a glyph (size, character space, word space, horizontal
  scale) is the classic here: if two copies drift apart, the cursor and the letters no longer match.
- The same sequence on every path, such as `open.pdf.rollback(); self.error(e);`. An inner function that returns
  `Result`, with one place that rolls back and reports, is shorter and cannot forget a path. `add_picture`
  and `try_add_picture` show the pattern.
- The same `match` on `Selection` in many functions. A method on `Selection` or `Scene` answers it once.
- The same conversion between page and screen coordinates written out by hand.

Two pieces of code that look alike but change for different reasons are not duplication. Leave them.
The two interpreters are a borderline case: they collect different things from the same operators.

## Names

**Say what it is [N1], without surprises [N4], including side effects [N7].** If a function also commits,
clears the selection or rolls back, the name or at least its doc comment says so.

**Length follows scope [N5].** Short names are right for two or three lines and for formulas (`x0`, `dx`, `m`).
They are wrong for something that lives through 80 lines, where `g`, `e`, `k` or `ri` have to be decoded each time.

**Use the vocabulary that exists [N3].** Terms from the PDF specification stay as they are: `ctm`, `Tj`, `BBox`,
advance, rise. So do the project's own words, each with one meaning:

| Word | Means |
|---|---|
| run | text shown by one operator |
| unit | smallest selectable piece, a glyph or a gap |
| line | runs next to each other on one baseline |
| flow | the lines a text continues on while typing |
| scene | an interpreted page |
| adjust | a move, turn, resize or recolor in progress |

Do not introduce a second word for one of these (`span`, `chunk`, `box`) or use one for something else.

**No encodings [N6]**, no `Manager`, `Data`, `Info`, `Helper`, `Util`. **Functions say what they do [G20]**:
`then`, `around` and `in_space` in `geom` read well at the place they are used, which is where a name has to work.

## Expressions and numbers

**Explain with variables [G19] and small predicates [G28].** A condition with three parts gets a name:
`let after_space = ...`. Local closures are common here and good for this as long as they are short.

**Positive conditions [G29].** `if visible` before `if !hidden`. Early returns with `let ... else` keep the main path flat.

**Named numbers [G25].** `1e-6` as "did not move" and `1e-9` as "has no length" appear in several files; a named
constant says which of the two is meant. Repeated layout sizes get a constant with a unit in its comment. A one-off in a
painting call (`add_space(6.0)`) needs no name, and neither do numbers from the specification next to a comment.

**Limits in one place [G33].** Ranges of units are half-open, carets have one more entry than characters, and
`range.end - 1` fails on an empty range. If `+ 1`, `- 1` or `checked_sub(1)` for the same limit shows up more than once,
compute it once under a name.

## Types and modules

**Data or object, not half of each (ch. 6).** `Scene`, `Line` and `Run` are data: public fields, many functions
work on them, and that is fine. `Pdf` is an object: it protects undo and page versions, so its state changes only through
its methods. Do not add getters to the first group or public fields to the second.

**Put code where a reader looks for it [G17, G14].** A free function that mostly reads the fields of one type belongs in that
type's `impl`. Questions about a page go to `Scene`, line breaking to `Flow`, matrices to `geom`, anything about the open
file to `Pdf`. Drawing and input stay in `app`.

**Do not reach through [G36].** `a.b.c.do_it()` across module borders ties the caller to the whole path. One method on the
nearest type hides it. Plain field access into data is no problem.

**Cohesion decides about splitting (ch. 10).** If some fields are used by only some methods, they are a type of their own.
`CanvasState` and `SidebarState` were taken out of `App` this way. Follow that when `App` grows: group the fields that are
always reset together.

**Let the compiler enforce it [G27].** Two things are easy to mix up here because their types are the same:

- Indices: streams, operators, runs, lines and units are all `usize`, and `ri` (place in the line) is not `run_index`
  (place in the scene).
- Coordinates: page, display, text and screen space are nearly all `(f64, f64)`.

A newtype prevents that mistake for good. It touches many lines, so propose it as a refactoring of its own.
Until then, name the space or the index in the variable.

**Enums over repeated `if` [G23, adapted].** The book wants polymorphism. In Rust an enum with an exhaustive `match`
gives the same safety: a new variant makes every place that forgot it fail to compile. So avoid `_ =>` for the project's own
enums where a new variant would need a decision.

**Keep the surface small [G8].** Prefer private, then `pub(super)` or `pub(crate)`. Some things are `pub` because the tests in
`tests/` drive the app through them. That is a valid reason.

## Hidden order

**Show temporal coupling [G31].** Several things must happen in order: finish the edit in progress, roll back the preview,
apply, commit, look the selection up again in the new scene. Where possible let one step return what the next one needs.
Otherwise keep the steps together in one function whose name covers all of them. A comment is the last resort.

**No surprising side effects.** A function that sounds like a question must not change the document.

**Settings and limits stay near the top [G35].** Constants such as `MAX_UNDO` belong at the top of their module, not inside
a function three calls down.

## Errors

The chapter is about exceptions, but the intent carries over:

- Normal flow stays readable: `?` in an inner function, handled once outside.
- An error says what was attempted, in words a user understands (`.context("The font could not be embedded")`). It ends up on screen.
- Anything that comes from a file can be broken. No `unwrap`, indexing or unchecked arithmetic on it. `unwrap` is fine for what
  the code itself has just made sure of; if that is not visible within a few lines, use `expect` with the reason.
- Avoid special cases: an empty `Vec` or a `Default` often makes the check unnecessary. `Option` is right when absence means something.
- No error gets lost. `let _ =` needs an obvious reason, such as a receiver that is gone.

## Boundaries and threads

**Wrap foreign code (ch. 8).** `pdfium.rs` exposes `Engine`, `View` and `Image`, and no PDFium type gets out. Keep it that way.
`lopdf` types are used throughout, which is a deliberate choice; the `Resolve` trait holds the awkward parts (references,
filters), so extend that instead of repeating `as_reference` and `get_object` chains. Behaviour of a library that the code relies
on deserves a small test, so that an update cannot change it unnoticed.

**Keep threading separate (ch. 13).** Only `Engine` and `Textures` know about threads. Jobs get their own copy of the data and send
the result back over a channel. Do not add shared state behind a lock. Late results are recognized by `generation` and `version`,
so both must survive any change. A test that fails only sometimes is a finding, not noise.

## Comments and layout

**Comments explain why.** The code here has good ones ("Text pushed out of a clip rectangle would become invisible"). Keep
them, move them along, and correct them if they stop being true [C2]. Delete those that repeat the code [C3], old code in
comments [C5], and history that git knows [C1]. If a comment explains *what* a block does, try a function with that name first.

Doc comments on types and fields state units and spaces ("in points along the baseline"). That is information the type does not
carry, so they stay. The module header (`//!`) says what the module is for in one or two lines.

**Read from top to bottom (ch. 5) [G10].** Callers above callees, helpers right below their first use, related things close
together. The `// ---- name ----` dividers are a convention of this code [G24]. When a file needs many of them, it may
be two modules: 200 to 500 lines read well, and `edit.rs` and `canvas.rs` are beyond that.

**Do similar things the same way [G11].** If there are two styles for one thing, use the more common one.

## Tests

- Test code gets the same care as the rest (ch. 9). Both big test files have their own small language: `open`, `scene`, `find`,
  `replace`, `shot` and `diff` in `editing.rs`, and `start`, `click`, `drag`, `word` and `settle` in `ui.rs`. Use and extend it.
- Set up, act, check. One idea per test, not one assert per test. The name states the behaviour:
  `letters_without_a_width_do_not_pile_up`.
- Positions in UI tests are looked up (`word`, `screen_pos`, `page_rect`), not guessed. Where there is no such function,
  save a `shot` first and read the position from it.
- Fast and independent [T9]. The suite takes seconds, and that is what makes small steps possible. Wait with `settle`, not with a
  fixed sleep.
- Limits [T5]: empty selection, first and last letter, a line with one unit, rotated pages, ligatures, spaces without a space
  character, damaged files.
- Bugs come in groups [T6]. Where one was found, test the surroundings.
- A refactoring does not change what a test expects. Updating calls after a rename is fine. If an assertion has to change, the
  behaviour has changed.

## Left out on purpose

| In the book | Here |
|---|---|
| Functions of two to four lines, at most one or two indents | Size is a hint. A flat 40-line `match` beats ten functions that have to be read together. |
| Polymorphism instead of every `switch` | Enums and `match`. A trait only when there really are several implementations. |
| No output arguments [F2] | `&mut self` and `out: &mut Vec<u8>` are idiomatic. The writers in `edit` build one buffer and avoid copies. |
| Exceptions, checked or unchecked; never return null | `Result` and `Option` already solve this. |
| Turn local variables into fields to save arguments | Hides the data flow and fights the borrow checker. Use a small struct or pass values. |
| Prefer methods over static functions [G18] | Free functions are normal in Rust. Decide by [G14]. |
| "Every comment is a failure" | The PDF format is full of facts that no name can express. |
| Wildcard imports, constants through inheritance, Javadoc [J1-J3] | Java only. J3 (enums over number constants) applies anyway. |
| Dependency injection, factories, aspects (ch. 11) | Too much machinery for one desktop app. The useful part is there: `main` starts the engine and hands it to `App`, and `print_dialog` can be replaced in tests. |
| Strict test-first in 30-second cycles | Not needed for refactoring. Needed is a test that exists *before* the change. |
