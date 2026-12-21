# IFC-Rustify

Fast tools for viewing and editing very large IFC files, written in Rust.

- Opens multi-gigabyte IFC files in seconds: a 2 GB, 30-million-entity file opens in about 4 s
  on a 4-core machine.
- Deletes elements correctly: removes them from relationships, deletes their openings, parts,
  placements, geometry and the property sets only they used, so the result stays valid.
- Edits attributes such as Tag, Name or Description.
- Saves to a new file. Everything you didn't change is copied byte for byte.
- Supports IFC2X3, IFC4 and IFC4X3.

Status: Phase 1 done (desktop app without 3D, command-line tool). Next: the 3D view
(see [Roadmap](#roadmap)).

## Download (Windows)

Every push builds Windows executables: open the repository's **Actions** tab, pick the latest
green **build** run, and download **IFC-Rustify-windows** from its artifacts. It contains:

- `IFC-Rustify.exe`, the desktop app
- `ifc-rustify.exe`, the command-line tool

## Desktop app

Open a file with **Open…**, by dropping it on the window, or by passing it on the command line.

- **Left panel:** the spatial structure (click a storey to show only its elements) and the
  classes in the model (tick classes to filter, for example `IfcFurniture`).
- **Middle:** every element, with Class, Name, Tag, Container and GlobalId. Search by name, tag,
  GlobalId or class. Click to select; Ctrl+click and Shift+click select several.
- **Right panel:** the selected element's attributes and property sets (including those from its
  type), and an editor for text attributes (Tag, Name, Description, ObjectType, …) that applies
  to every selected element.
- **Select by GlobalId…:** paste GlobalIds copied from BIMvision or Trimble Connect.

Deleting and editing only change the list of pending changes; the bottom bar shows how many
records will be removed. Nothing is written until **Save as…**, which always writes a new file.

| Shortcut | Action |
|---|---|
| Ctrl+O | Open |
| Ctrl+S | Save as |
| Ctrl+Z | Undo the last change |
| Ctrl+A | Select all elements shown |
| Delete | Delete selected elements |
| Esc | Clear selection |

## Command-line tool

```bash
# What's in the file
ifc-rustify info model.ifc
ifc-rustify tree model.ifc

# Delete all furniture (subtypes included) and save a new file
ifc-rustify delete model.ifc model_no_furniture.ifc --class IfcFurnishingElement

# Delete specific elements by GlobalId
ifc-rustify delete model.ifc out.ifc --guid 2O2Fr$t4X7Zf8NOew3FLOH --guid 1hOSvn6df7F8_7GcBWlRGQ

# Apply a list of changes
ifc-rustify edit model.ifc out.ifc --changes changes.txt

# Check that no reference points to a missing entity
ifc-rustify check out.ifc
```

`changes.txt` holds one change per line. Copy GlobalIds from any viewer, such as BIMvision or
Trimble Connect:

```
DELETE 2O2Fr$t4X7Zf8NOew3FLOH
TAG    3cUkl32yn9qRSPvBJVyWX5 NEW-TAG-123
SET    3cUkl32yn9qRSPvBJVyWX5 Name Kitchen table
```

Before writing, the tool shows how many records will be removed and asks for confirmation.
Add `-y` to skip the question.

## How it works

| Step | What happens |
|---|---|
| Open | The file is memory-mapped and scanned once to find where each `#id=...;` record is. Nothing is parsed yet. |
| Link | All cores scan the records for `#id` references and build an inverse index (who references whom). |
| Elements | Products and the spatial structure (project, site, building, storey, space) are read in parallel. |
| Delete | Removes the element, detaches it from relationships, cascades to openings and aggregated parts, then removes data whose reference count drops to zero (materials and type objects are kept). |
| Save | Streams the original file to a new one: untouched records are copied, deleted ones skipped, changed ones rewritten. |

The schema tables in `crates/ifc-core/schema/` are generated from IfcOpenShell's schema
definitions with `tools/gen_schema.py`. That is a dev-only step; the app has no Python dependency.

## Building from source

```bash
cargo build --release
cargo test --release
```

## Roadmap

**Phase 1: data**
- [x] Fast STEP parser, index and inverse references
- [x] Spatial tree, products and property sets
- [x] Delete (with cascade and cleanup), set attributes, save as a new file
- [x] Command-line tool
- [x] Desktop app: element table, filters, properties panel, delete and edit, undo, save

**Phase 2: 3D viewer**
- [ ] Placements, extrusions, triangulated meshes, faceted B-reps
- [ ] Instanced IfcMappedItem geometry
- [ ] Orbit, pan and zoom, click to select (synced with the table), hide and isolate, colour by class

**Phase 3: more geometry and polish**
- [ ] Boolean cuts (openings), swept solids, curves
- [ ] Box select, bulk property editing
- [ ] Rendering performance work for huge models

## Development helpers

```bash
pip install ifcopenshell
python tools/gen_schema.py                    # regenerate schema tables
python tools/make_test_model.py test.ifc      # create a test model
```
