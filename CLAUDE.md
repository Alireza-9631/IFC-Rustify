# IFC-Rustify

A desktop app to view and edit very large IFC files, in pure Rust. The original need: open a 2 GB Tekla
export (IFC2X3), select or delete elements, change their data, save, without waiting or freezing.
`README.md` describes every feature.

## Wishes that always hold

- **Easy without a guide.** People who never had a course must manage. Use plain words, few buttons,
  hints that say what to do next. Finding and organising is on the left, acting on the selection on the
  right. At the top are files and undo, and all other commands in four tabs (Home, View, Check, Export)
  with named groups. Put a new feature where people would look for it, not in a new corner. Every button
  has an icon and its name; never an icon alone, but for a cross or in a very small window.
- **Stay on the IFC standard.** Save data as standard IFC entities and property sets, so that other
  programs understand it. Use open formats next to it (BCF, IDS, glTF).
- **Fast on huge models.** Long work runs in the background with a progress bar; the window never freezes.
- **Never lose data.** Save as… writes a new file, the original stays as it is. Only change what was
  asked: deleting must not take along elements that were not selected.
- Pure Rust, no C++ geometry libraries.
- Commit and push straight to `main`, without pull requests.
- A new feature also gets its lines in `README.md` and in the help window (`TASKS` and `KEYS` in
  `crates/ifc-app/src/start.rs`).

## Parts

- `crates/ifc-core`: everything without a window: reading, geometry, edits, saving, all file formats.
- `crates/ifc-app`: the desktop app (eframe/egui and wgpu), builds `IFC-Rustify.exe`.
- `crates/ifc-cli`: the command line, builds `ifc-rustify-cli`.

Each source file starts with a line that says what it is for. How things work together:

- What is read of a file never changes. Changes are a list of `Edit`s (`edit.rs`); saving writes the
  old records with the edits applied. After a change call `edits_changed()`, which raises
  `doc.generation`, so that everything calculated from the model is renewed.
- Copies are the exception: `place::with_copies` gives a new `Model` that shares what was read and has the
  records and products of the copies after it (`grow.rs`). Numbers stay valid when it grows. `doc.model` has
  them, `doc.file` does not; `App::regrow` changes the model, the lists per element and the 3D view together.
  `ifc_core::plan` needs the model with the copies.
- The buttons at the top are the list `TABS` in `ribbon.rs`: a new command is a `Cmd`, a line there, and its
  place in `run`, `can` and (for a switch) `is_on`. Then the search for commands finds it too. Icons are
  lines on a grid of 24 x 24 in `icons.rs`; colours, letters and distances are in `look.rs`, for the
  dark and the light window.
- Section: `cuts.rs` has the cuts, their scissors in the 3D view and the box. Cuts change only the view.
- Background work: `App::work(what, run, done)`. The result comes back as
  `Msg::Do(Box::new(move |app| …))`, which must set `app.busy = None`.
- The 3D view uses the unit of the first file, relative to `space.origin`. Metres in the world are
  `(p + origin) * unit`. `Position` in `position.rs` places files and point clouds.
- The depth buffer is reversed: nearer is greater, and it is cleared to 0.
- The alpha of the 3D picture is not transparency: it says how solid a surface is for shadows and edge
  lines. Alpha 0 means none, as for point clouds.
- Settings are in `%APPDATA%\IFC-Rustify`.

## Build and test

```bash
cargo build --release
cargo test --release --workspace
cargo fmt --check
```

- Close IFC-Rustify before building on Windows, or the build fails with "Accès refusé" (access denied).
  Ask for it; do not kill the program, there may be unsaved work.
- Do not start the app from a command that waits for it to end: it stays open.
- GitHub Actions builds the Windows version, but does **not** run the tests of `ifc-app`. Run those locally.
- Tests that need a real file, or measure speed, are ignored by default:

```bash
IFC_FILE=model.ifc cargo test --release -p ifc-core --test merge -- --ignored --nocapture
CLOUDS=folder cargo test --release -p ifc-core --test cloud -- --ignored --nocapture
cargo test --release -p ifc-app -- --ignored --nocapture how_fast
```

  The first one also works with `color`, `measure`, `props` and `section`.
- Compare results with an independent program where there is one (IfcOpenShell for IFC, ifctester for IDS,
  the Khronos validator for glTF, laspy for LAS), and look at changes in the running app.

## Not tested yet (December 2026)

- The newest features on the 2 GB model. The largest model tried with them had 300,000 elements.
- Point clouds from a real scanner. The test scans were made from a small model.
- Grids and road axes from a real program. The test file was made by hand.
- Annotations and loose surfaces from a real program. The test files were made by hand.
- Attached documents: opening one with a click.
- Curved shapes (advanced B-reps, NURBS) from a real program. The test bodies were made by hand.
- Calculated quantities, compared with an independent program. Dimensions in a DXF, in a CAD program.
- Moving elements, turning and copying them while several files with different positions are open.
