# IFC-Rustify

**View and edit very large IFC files on Windows, without waiting.** Free and open source, written in
pure Rust.

[**Download for Windows**](https://github.com/Alireza-9631/IFC-Rustify/releases/latest) ·
[What it can do](#desktop-app) · [Support the project on Ko-fi](https://ko-fi.com/alireza74353)

![The window of IFC-Rustify with a small building, its grid lines and a road](docs/window.jpg)

IFC is the open file format for building models. IFC-Rustify opens the exports of Tekla, Revit and
other programs, also when they are too large for the usual viewers. Look at the model, find and select
elements, change or delete them, check them, and save a new IFC file. Your original stays as it is.

- Opens multi-gigabyte IFC files in seconds: a 2 GB, 30-million-entity file opens in about 4 s
  on a 4-core machine.
- Deletes elements correctly: removes them from relationships, deletes their openings, parts,
  placements, geometry and the property sets only they used, so the result stays valid.
- Edits attributes such as Tag, Name or Description.
- Saves to a new file. Everything you didn't change is copied byte for byte.
- Supports IFC2X3, IFC4 and IFC4X3.

- Cuts sections, measures, compares versions, finds clashes, checks rules (IDS), keeps notes (BCF), and
  makes PDF and DXF drawings, Excel tables and glTF files.
- Is made to be used without a course: plain words, a name on every button, and help for the usual tasks.

This is an early version (0.1). What is not drawn yet is listed under [3D geometry](#3d-geometry), and
what comes next in the [roadmap](#roadmap). Please report what goes wrong under
[Issues](https://github.com/Alireza-9631/IFC-Rustify/issues).

## Download (Windows)

Download the zip file from the [latest release](https://github.com/Alireza-9631/IFC-Rustify/releases/latest),
unpack it, and start `IFC-Rustify.exe`. There is nothing to install. The program is not signed, so Windows
may warn you at the first start: **More info**, then **Run anyway**. The zip file contains:

- `IFC-Rustify.exe`, the desktop app
- `ifc-rustify-cli.exe`, the command-line tool

## Desktop app

Open a file with **Open…**, by dropping it on the window, or by passing it on the command line.
**Recent** has the files opened before. **Help** (F1) explains the usual tasks and lists all keys.

The window has a simple order: **left** you find elements and choose what is shown, in the
**middle** is the model, and **right** is what you can do with the selected elements. **At the top**
are files and undo, always in the same place, and everything else in four tabs:

| Tab | What is there |
| --- | --- |
| **Home** | Select (Select box, Assemblies, By conditions…, More), Look closer (Zoom to fit, Section, Measure, Walk), Remember (Saved views, Notes) |
| **View** | Labels, File colours, Fade others, Rooms, Grids and axes, Lines and texts; Best shading, Parallel, Light background; Table, Type objects, Light window |
| **Check** | Check rules…, Clash check…, Compare versions…, Build sequence… |
| **Export** | Excel tables; Picture…, Drawing…, 3D file…; Split into files…, Merge files…, Write quantities… |

- **Find a command…** (top right): type what you want, for example `pdf`, `weight` or `cut`, and click
  the command or press Enter. The list also says in which tab it is.
- Every button has an icon and its name; rest the mouse on it to see what it does and its key. The
  choices of a tool that is on (Section, Measure, Labels, Walk) are above the 3D view, with a cross to
  close it.
- **View > Light window** changes between a light and a dark window. Until you choose, it follows the
  setting of Windows.

- **Left panel:**
  - **Search** by name, tag, class or GlobalId. A pasted list of GlobalIds (from BIMvision or
    Trimble Connect) works too. **Advanced search…** combines conditions.
  - **Organise by** structure, class, material, name, phase, or with **More…** any property. Every
    group shows how many elements it has. Open one with its triangle to see them.
  - **A click on a group** shows only it, fades the others, or selects it: choose which. Tick
    several groups to combine them.
  - Choose something else to organise by, and what you chose before goes on filtering: first a
    phase, then a material, then a name.
  - **Colours** gives each group its own colour in 3D, only for viewing.
  - Right-click a group to hide it, zoom to it, or add it to the selection.
  - **Select them** selects everything that is found; **Show everything** takes all filters away.
- **The line above the 3D view** tells what is filtered, hidden or faded. Click one to take it away.
- **Right panel:** zoom to, hide, show only, colour, move, copy or delete the selected elements, or select
  similar ones (same class, name, material, storey, tag or phase). **Select similar > Choose what must
  match…** lists all data of the element: tick one or more, for example Profile and Length, to select
  every element with the same values. The last five choices stay in the menu. Below are the attributes and
  property sets (including those from the type). Type a new name, tag or other text and **Apply** it
  to every selected element.
- **Right-click an element** in 3D or in the table for the same actions.
- **3D view:** the model in its colours from the file (styles of the shapes, or of their
  materials), else coloured by class. Drag to turn the view around the point you press, right-drag
  (or Shift+drag) to move it, scroll to zoom, click to select (Ctrl+click adds to the selection).
  Click a side, an edge or a corner of the **view cube** to look from there, or drag it; what a click
  chooses lights up, and the names on it can always be read.
  Transparent colours in the file (glass) are shown transparent. Only what can be seen is drawn. If
  a huge model still turns slowly, small elements are left out while the view moves, and come back
  when it rests. The **View** tab has:
  - light or dark background, which is remembered;
  - best shading (Q): better light, soft shadows and edge lines, whatever the size of the model.
    Turn it off for slow graphics cards;
  - parallel projection (P), as in drawings;
  - colours from the file, or by class;
  - fade everything but the selection (T): you can still click the faded elements;
  - rooms (spaces), the table, and type objects in the lists.
- **Colour… (C):** gives the selected elements a colour and transparency. It is written into the IFC
  file on saving. Parts that share a shape with others are given their own record, so the others
  keep their colour.
- **Move, turn, copy… (G):** moves the selected elements, or copies them once or several times. Type how
  far in metres, or measure from a point of the element to where it should go and click **As
  measured**. Parts of assemblies, openings, and the doors and windows in them go along; everything
  else stays, also if it was placed relative to a moved element. In the file, elements get a new
  `IfcLocalPlacement`. **Turn** in the same window turns the selected elements by an angle, around
  their middle or the first point of the last measurement, and around the upright, X or Y axis. A copy
  is a new element with its own GlobalId, in the same storey, assembly and groups, with the same type,
  property sets, material, colour and data. It is there at once like any other element: select, count,
  colour, change, move or copy it. After copying, the copies are selected.
- **Picture… (Ctrl+P):** saves the 3D view as a PNG, up to 12,000 pixels wide, with the
  measurements if you want.
- **Several files:** **Add file…** (or dropping files on the window) shows more IFC files together.
  The list at the top left shows or hides each one, and chooses which one is edited: that is also
  the one whose elements the table lists and **Save as…** saves. Clicking an element in 3D switches
  to its file. **Position…** moves a file (origin X, Y, Z in metres) and turns it (degrees about X,
  then Y, then Z, around its own zero point). Units may differ. **Save as…**
  does not move a file; merging does.
- **Point clouds:** **Add file…** (or drop it on the window) also shows a laser scan together with the
  model: LAS, LAZ, E57, PLY, XYZ, PTS or CSV. Up to 20 million points are shown; larger scans are
  thinned out evenly.
  - **Look** chooses the colours (of the scan, its brightness, by height, or one) and the size of the
    points. Sections cut the scan too, and **Measure** finds its points, for example to see how far a
    column stands from where it should be.
  - Scans in map coordinates are put in the right place when the model says where it is on the map
    (`IfcMapConversion`). If not, **Place… > Put it on the model** brings it near. Then measure from a
    point of the scan to the same point of the model and click **Place… > Move as measured**. The
    place is remembered for each scan.
  - A scan is only for viewing: it is not saved in the IFC file and not in PDF or DXF drawings.
- **Merge into one file…** (under the list of files, or **Export > Merge files…**) saves the open files as one IFC, each where you
  placed it, with the changes you have not saved yet. The open files stay as they are.
  - The first file gives the project and the units; lengths, areas, angles and so on of the others
    are converted. All files must have the same IFC version.
  - Sites, buildings and storeys with the same GlobalId, or the same name and height, become one.
    They keep the properties of the first file. Switch this off to keep them apart.
  - Elements whose GlobalId another file uses already get a new one.
- **Section (X):** cuts the model open. **Click a face** of an element (it lights up) and everything in
  front of it is cut away. Then **drag the scissors** to move the cut; the distance is shown next to
  them. When you look straight at a cut, drag up to go deeper. Right-click the scissors to **Flip** (show
  the other side), **Look** (turn the view straight at the cut) or **Remove** it.
  - **Add a cut** makes another one, up to six together. If the scissors go out of sight, they come back
    to the middle of the view.
  - **Other cuts…** has a cut **At a height**, like a floor plan, **Across X** or **Across Y**, and a
    **Box** that shows only what is inside, with a field for each side. They start at the selected elements,
    else in the middle of the model.
  - The field above the 3D view is for an exact place, in the coordinates of the file.
  - Cut surfaces are filled in the element's colour, with an outline, and can be clicked to select it.
    Sections change only the view, never the file.
- **Columns and totals…** (above the table) chooses what the table shows: attributes, material,
  storey, any property, and the length, area, volume and weight calculated from the 3D shapes
  (holes are taken off). Group the table by one or more of them, for example material and then name:
  every group shows how many elements it has and the totals of the columns with numbers. Click a
  group to select its elements. With elements selected, their totals are shown above the table.
  - *3D length* is the longest side of each element; *3D area* its whole surface. *3D weight* is
    volume × density: that of the file, else the usual one for steel, concrete, aluminium, timber or
    glass recognised by the name of the material; no weight is shown for other materials. Values
    the file has itself (such as `NetWeight`) can be added as columns next to them.
- **Export > Export table…** saves it for Excel (`.xlsx`, with a second sheet for the totals of the groups)
  or as CSV. **Import changes…** takes over what you changed there: Name, Tag, Description and other texts,
  and properties. Rows are matched by their `GlobalId` column, so they can be sorted or removed. A
  new column titled `Set.Property` adds that property. You see what changes before it is applied, and
  one Undo takes it all back.
- **Export > Split into files…** saves the selected elements as an IFC of their own, or a file for
  each storey, class, material or value of any property. Every file has the project, building and
  storeys around its elements, their types, materials and properties, and your unsaved changes.
  The open file stays as it is, and files that are there already are not replaced.
- **Check > Build sequence…** plans the order of construction and shows the model on any date.
  Select a group of elements and click **New step** (phase 1), then the next group (phase 2), or
  make all steps at once from a property such as the Tekla phase. Each step has a start, a number
  of days, and the steps it comes after; those move along when dates change. The slider and the
  play button show what stands on a date, with what is being built in orange. A step can also
  remove elements. Schedules that other software has put into the file can be read and edited too.
  Everything is saved in the standard IFC way: `IfcWorkSchedule`, `IfcTask` with its dates,
  `IfcRelSequence`, and `IfcRelAssignsToProcess` (for new elements in IFC4:
  `IfcRelAssignsToProduct`).
- **Check > Compare versions…** shows what was added (green), removed (red) and changed (yellow)
  between two open files, and faintly what stayed the same. Elements are recognised by their
  GlobalId, else by shape and place. Click one to see it, with its old and new values; **Export…**
  saves the list for Excel. Positions given with *Position…* and colours are not compared.
- **Export > Write quantities…** adds the calculated length, surface, volume and weight to
  the elements, for programs that only read them. They become standard IFC quantities
  (`Qto_BeamBaseQuantities`, or `BaseQuantities` in IFC2X3), and a set *Calculated quantities* for
  what has no standard name. Quantities that the file has already are never changed.
- **Check > Clash check…** finds elements that run into each other: all, or for example the selected
  ones against a class or another open file. Elements that only touch are never a clash, and parts
  of the same assembly are left out unless you ask for them. Click a clash to see the two in red and
  green; **Export…** saves the list with depths and places.
- **Check > Check rules…** finds what is missing or wrong: choose which elements a rule is for and what
  they must have (a name, a material, a property with a certain value …). Those that fail turn red;
  **Select them** to correct them together, or save the list for Excel. Your rules stay for the next
  models. Rules of clients come as standard **IDS** files: **Open IDS…**; yours can be saved as one.
- **Export > 3D file…** writes what is shown, selected or everything as glTF
  (`.glb`), for PowerPoint, Blender, web pages, game engines and VR headsets.
- **Walk (W):** go through the model like a person. Click a floor or a step to stand on it, drag to look
  around, and walk with the arrow keys (or W, A, S, D; Shift is faster). Stairs and ramps are followed;
  switch **Stay on the floor** off to fly. Walls do not stop you. Esc ends it.
- **Grids and axes** (in the View tab): the lines of the grids in the file (`IfcGrid`) and the axes of
  roads and railways (`IfcAlignment`), with their names. A name stands at the end of its line, or where
  the line leaves the picture, so it stays in sight when you zoom in. Lines behind something else are
  faint. Sections cut them, and saved pictures, notes and saved views have them too. To hide or delete
  one grid, choose it in the list on the left. The app remembers whether they are on; a file with
  nothing but such lines shows them at once.
- **Lines and texts** (in the View tab): the lines, dots, coloured areas and texts of annotations
  (`IfcAnnotation`), where they are in the model, with their size and colour. Black and white ones
  become grey, so that they can be seen on a dark and on a light background. Click one to select it, and
  hide, move, colour or delete it like an element (the colour goes into its line, text or area style;
  widths, fonts and patterns stay). Sections cut them, and saved pictures, notes and saved views
  have them too. The app remembers whether they are on; a file with nothing else shows them at once.
- **Labels (L):** writes the name, tag, status or any other property on the elements, on one or two
  lines. Only elements that can be seen get a label, and labels never cover each other: zoom in for
  more. **Only selected** and **Once per assembly** keep it readable. They also go into a picture.
- **Drawing…:** a section, a side view, or the view as it is turned, drawn with lines: what is hidden
  is left out. Save it as **PDF** to scale (A4 to A0, with a title and a scale bar) or as **DXF** at
  full size in millimetres, with layers for each class. It can carry the labels, and what you
  measured with **Measure** as dimensions (in millimetres; in DXF as lines and texts on the layer
  `DIMENSIONS`). Drag a corner of the window for a larger preview.
- **Saved views (V)** keeps the camera, sections, colours, hidden and selected elements under a name, to
  go back to with a click. They are kept next to the model in `name.views.json`: pass it on with the
  model to share them.
- **Notes (N):** turn the view, draw arrows, circles, boxes, lines and texts on it, and write what it is
  about. A note has a status, comments and as many views as you like, and brings its view back:
  camera, sections, hidden and selected elements. Notes are kept next to the model as
  `<model>.notes.bcf`; **Save as BCF…** and **Open BCF…** exchange them with Trimble Connect,
  BIMcollab, Solibri and others (reads BCF 2.0, 2.1 and 3.0, writes 2.1).
- **Go on where you stopped:** when you open a model again, a line above the 3D view offers the last
  view, sections, measurements, labels, selection, hidden elements and the other files that were
  open. This is kept in the settings folder. Changes to the model are only kept by **Save as…**.
- **Measure (M):** measures between points, lines and surfaces. What a click would take lights up
  under the cursor, with its name and its length, diameter or area; after the first click the distance is
  shown there too. **Automatic** takes the nearest corner, else a line, else the whole surface.
  **Points** (corners, middles of lines, any place), **Lines** and **Surfaces** look only for those.
  **Centres** finds the centre of a round edge, and the axis of a tube or hole.
  - From a point to a line or a flat surface, and between parallel lines or surfaces: at a right
    angle. A dashed line shows where the line or surface would have to go on.
  - Otherwise the shortest distance, with the angle between lines or flat surfaces.
  - Clicking the same one twice gives its size: the length of a line, the diameter (or radius) of a
    round edge, tube or hole, and the area of any other surface. Round edges and tubes count as one.
  - **Angle** takes three points and gives the angle at the second.
  - Above the view: the last distance and its differences in X, Y and height. Esc cancels a started
    measurement. Cut surfaces of a section can be measured too.
  **Coordinates** shows X, Y and Z of a point as in the file; **Copy coordinates** puts all of them
  on the clipboard for Excel. **Horizontal** and **Vertical** measure only that part of a distance.
- **Table (below the 3D view):** the elements that are shown, with Class, Name, Tag, Container and
  GlobalId. Click to select; Ctrl+click and Shift+click select several.
- **Assemblies (A):** while it is on, a click selects the whole assembly, in 3D and in the table;
  Ctrl+click and the box work the same way. Assemblies in other assemblies count as one. Parts that
  are hidden or filtered out are not selected; the bottom line tells so. The right panel shows the
  data of the assembly and its parts: click a part to select only that one. A new name, tag or
  property goes to the assembly only, unless **Also the parts** is ticked. With Assemblies off,
  right-click an element for **Select whole assembly**.
- **Groups:** keep a set of elements under a name, such as "Lot 1". Select elements, then
  **Group > New group…** on the right or in the right-click menu. **Organise by Groups** on the left
  lists them: click one to show, fade or select, right-click it to add elements, rename or delete it.
  An element can be in several groups. They are saved as standard IFC groups (`IfcGroup`); zones and
  systems in the file are listed too.
- **Status:** mark elements as Fabricated, Delivered, Erected, Checked, Problem, or with a word of
  your own. **Organise by Status** shows the model in these colours, with the number of elements of
  each. It is saved as the property `Construction.Status`, which other software shows as well.
- **Documents:** attach drawings, photos or web pages to the selected elements with **Document** on the
  right, and open them there with a click. They are saved as standard IFC links
  (`IfcRelAssociatesDocument`). Files in the folder of the model (or below) are linked relative to it,
  so pass them on together. **Organise by > More… > Document** shows which elements have one.
- **Select box (B):** turn it on in the **Home** tab, then drag a box. Dragging to the right selects
  elements fully inside the box (hidden ones behind included); dragging to the left also selects
  visible elements the box touches. Hold Ctrl to add to the selection, Alt to remove.
- **Advanced search… (Ctrl+Shift+F):** combine conditions on Class, Name, Tag, ObjectType, Description,
  GlobalId, any property, or **Anything** (every attribute and property at once), then **Select**, **Add to selection**, **Remove from selection** or
  **Show only these** (filters the table and 3D view). Properties are written `Pset.Property`
  (`Pset_WallCommon.FireRating`), `*.Property` or just `Property` for any property set; the **…**
  button lists the properties in the model. Text comparisons ignore case; `>` and `<` compare
  numbers; a type's property values count for its instances. Searches see unsaved changes, and
  **Home > More > What I changed** (or the field **Changed**) finds the elements you changed.
- **Right-click a value** in the Properties panel to select (or show only) every element with the
  same value, a different value, or that has the property at all, or to organise the left panel by it.
- **Double-click a property** (or right-click, **Edit value…**) to change it on every
  selected element. The value keeps its type (text, number, true/false, …), and selected elements
  without the property are skipped. Elements that share the property set but are not selected keep
  their value. A value that comes from the element's type is overridden on the element; the type
  does not change. Values marked "(edited)" are not saved yet.

- **Add property…** gives every selected element a property: **Your own** (property set, name, type
  and value), or one of the **Standard IFC** ones that buildingSMART defines for those elements in
  the file's IFC version. To add it by class, name or any other data, select on the left or with
  **Advanced search…** first. Elements that have the property already get the new value.

Nothing is written until **Save as…**, which always writes a new file. Until then every change can be
undone and redone, and the app asks before unsaved changes would be lost. If the app or the computer
stops before you saved, open the same file again and click **Bring them back**: unsaved changes are
kept in the settings folder while you work.

| Shortcut | Action |
|---|---|
| Ctrl+O | Open |
| Ctrl+S | Save as |
| F1 | Help |
| Ctrl+Z | Undo the last change |
| Ctrl+Y | Do it again |
| Ctrl+A | Select all elements shown |
| Delete | Delete selected elements |
| Esc | Clear selection |
| F | Fit the selection (or everything) in the 3D view |
| H | Hide selected in 3D |
| I | Show only the selected elements |
| Shift+H | Show everything: no filters, nothing hidden |
| B | Select box on/off |
| A | Select whole assemblies on/off |
| X | Section on/off: click a face, then drag the scissors |
| M | Measure on/off |
| V | Saved views |
| N | Notes |
| L | Labels |
| W | Walk through the model |
| T | Fade everything but the selection on/off |
| P | Parallel projection on/off |
| Q | Best shading on/off |
| C | Colour the selected elements |
| Ctrl+F | Search |
| Ctrl+Shift+F | Advanced search |
| Ctrl+P | Save a picture |

## Command-line tool

```bash
# What's in the file
ifc-rustify-cli info model.ifc
ifc-rustify-cli tree model.ifc

# Delete all furniture (subtypes included) and save a new file
ifc-rustify-cli delete model.ifc model_no_furniture.ifc --class IfcFurnishingElement

# Find elements by data (all conditions must match)
ifc-rustify-cli find model.ifc "Class = IfcBeam" "Pset_BeamCommon.Span > 6000" --list

# Delete elements matching conditions
ifc-rustify-cli delete model.ifc out.ifc --where "Pset_Status.Phase = Demolish"

# Set a property on elements (chosen with --class, --guid or --where)
ifc-rustify-cli set model.ifc out.ifc --prop "Pset_Status.Phase" --value 2 --where "Name ~ HEA"

# The same, and add the property to the elements that don't have it
ifc-rustify-cli set model.ifc out.ifc --prop "My data.Zone" --value A --add text --class IfcBeam

# List the values of a property, and colour elements
ifc-rustify-cli values model.ifc "Pset_Status.Phase"
ifc-rustify-cli color model.ifc out.ifc --color "#FF8000" --where "Pset_Status.Phase = 2"

# Delete specific elements by GlobalId
ifc-rustify-cli delete model.ifc out.ifc --guid 2O2Fr$t4X7Zf8NOew3FLOH --guid 1hOSvn6df7F8_7GcBWlRGQ

# Apply a list of changes
ifc-rustify-cli edit model.ifc out.ifc --changes changes.txt

# Check that no reference points to a missing entity
ifc-rustify-cli check out.ifc

# Total weight per material and name, also as an Excel file
ifc-rustify-cli table model.ifc weights.xlsx --column "3D weight" --group Material --group Name

# Take over the changes made in an exported table
ifc-rustify-cli import model.ifc changed.ifc table.xlsx

# Save some elements as their own file, or a file for each storey into a folder
ifc-rustify-cli split model.ifc beams.ifc --where "Class = IfcBeam"
ifc-rustify-cli split model.ifc storeys --by Storey

# Show the build sequence of a file, what stands on a date, or make a step for each phase
ifc-rustify-cli schedule model.ifc --on 2027-03-15
ifc-rustify-cli schedule model.ifc --by "Tekla Commun.Phase" --start 2027-01-04 --days 5 -o planned.ifc

# Make a group; list the groups; count the elements of each status
ifc-rustify-cli groups model.ifc --add "Lot 1" --where "Class = IfcBeam" -o new.ifc
ifc-rustify-cli groups new.ifc
ifc-rustify-cli values new.ifc Construction.Status

# What changed between two versions; which elements run into each other by more than 2 mm
ifc-rustify-cli compare old.ifc new.ifc changes.xlsx
ifc-rustify-cli clash steel.ifc pipes.ifc --tolerance 2 -o clashes.xlsx

# Merge files; the second one is moved 10 m along X and turned 90 degrees about Z
ifc-rustify-cli merge merged.ifc steel.ifc pipes.ifc --place "2 10 0 0 0 0 90"

# Build the 3D geometry and print statistics (and element bounds)
ifc-rustify-cli geom model.ifc --bounds-csv bounds.csv
```

`changes.txt` holds one change per line. Copy GlobalIds from any viewer, such as BIMvision or
Trimble Connect:

```
DELETE 2O2Fr$t4X7Zf8NOew3FLOH
TAG    3cUkl32yn9qRSPvBJVyWX5 NEW-TAG-123
SET    3cUkl32yn9qRSPvBJVyWX5 Name Kitchen table
PROP   3cUkl32yn9qRSPvBJVyWX5 Pset_Status.Phase = 2
ADD    3cUkl32yn9qRSPvBJVyWX5 My data.Zone = A
```

Conditions are `Field Op Value`. Fields: `Class` (subtypes included), `Name`, `Tag`, `ObjectType`,
`Description`, `GlobalId`, `LongName`, `PredefinedType`, or a property (`Pset.Property`,
`*.Property`, `Property`), or `Anything`. Operators: `=`, `!=`, `~` (contains), `!~`, `^=` (starts with), `>`,
`>=`, `<`, `<=`, `exists`, `missing`.

Before writing, the tool shows how many records will be removed and asks for confirmation.
Add `-y` to skip the question.

## How it works

| Step | What happens |
|---|---|
| Open | The file is memory-mapped and scanned once to find where each `#id=...;` record is. Nothing is parsed yet. |
| Link | All cores scan the records for `#id` references and build an inverse index (who references whom). |
| Elements | Products and the spatial structure (project, site, building, storey, space) are read in parallel. |
| Delete | Removes the element, detaches it from relationships, cascades to openings and aggregated parts, then removes data whose reference count drops to zero (materials and type objects are kept). Presentation layers and styles don't keep geometry alive: they are trimmed or removed with it. The project is never deleted, nor is a site, building or storey that still holds an element that stays. Assemblies (IfcElementAssembly, and other elements with parts) follow the selection of their parts: deleting an assembly alone deletes its parts; if some of its parts are selected and others not, only the selected parts go and the assembly stays. |
| Save | Streams the original file to a new one: untouched records are copied, deleted ones skipped, changed ones rewritten, new ones added at the end. |
| Properties | A property set or property that only the chosen elements use is changed in place. One that others share is copied for the chosen elements, which move to the copy. |

The lists of standard property sets in `crates/ifc-core/src/psets/` are made with
`tools/gen_psets.py`. The schema tables in `crates/ifc-core/schema/` are generated from IfcOpenShell's schema
definitions with `tools/gen_schema.py`. That is a dev-only step; the app has no Python dependency.

## 3D geometry

`ifc-core::geometry` turns IFC shapes into triangles on all CPU cores. Shared geometry
(`IfcMappedItem`) is built once and drawn many times by the GPU. Coordinates are stored relative to
a model origin, so georeferenced models keep their precision. Triangles that meet at a small angle
are shaded as one round surface; flat surfaces get their shading from the screen, so they need no
normals and can share vertices. Clicking renders element
ids to an off-screen buffer and reads back the pixel under the cursor.

On a 2 GB test file (1 million elements, 11.5 million triangles) the geometry is ready about 2 s
after the file opens.

Openings (`IfcRelVoidsElement`) are cut out of their host, and boolean results (differences,
including Tekla's cut and bolt-hole chains, half-space clipping, intersections and unions) are
computed with a built-in BSP solid modeller (`ifc-core::csg`). Faces split by a cut are merged back
afterwards, so a plate with a hole stays a few dozen triangles. A cut is about 0.1 ms; an operand
with more than 20,000 triangles is shown uncut. Circles get more sides the larger they are (at most
0.3 mm from the true circle), so large pipes look round and small bolts stay light.

Mirrored and tapered shapes, hollow pipes, hollow spaces in B-reps and sloping flanges are drawn as
they are. Elements can be placed on the axes of a grid (`IfcGridPlacement`) or along a line, such as
the axis of a road with its transition curves and slopes (`IfcLinearPlacement`). Profiles can be swept
along a curve, held by a direction or a surface, and sections can change along the axis of a bridge
(`IfcSectionedSolidHorizontal`) or a spine. Between two sections, corners are matched in their order;
names of corners (tags) are not used.

Surfaces that are no part of a solid are drawn too: flat, curved, swept and NURBS surfaces, whole or
with a border (`IfcCurveBoundedPlane`, `IfcCurveBoundedSurface`, `IfcRectangularTrimmedSurface`), and
the top of a road (`IfcSectionedSurface`). They have an area but no volume. A plane or a cylinder
without a border has no end, so it is not drawn.

Not drawn yet:
- Lines that are the shape of another element than an annotation, such as those of a structural
  analysis model; and spatial zones.
- A road that has only a table of its bends and slopes, and no line.
- Of annotations: patterns (hatching) and pictures in areas, line types, arrows and other symbols of
  IFC2X3, and the font. Texts written from right to left are not joined and turned around.

Rounded inner corners of rolled steel profiles are drawn sharp. `ifc-rustify-cli geom` lists the
shape types in your file that aren't supported yet (not lines, texts and zones).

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
- [x] Placements, extrusions (parametric, arbitrary and composite profiles, with holes), revolved
  solids, swept disks, blocks, cylinders, triangulated and polygonal face sets, faceted B-reps,
  surface models, bounding boxes. Checked against IfcOpenShell in the tests.
- [x] Instanced IfcMappedItem geometry
- [x] Orbit, pan and zoom, click to select (synced with the table), hide and isolate, colours from the file or by class

**Phase 3: more geometry and polish**
- [x] Boolean cuts: openings, differences, half-space clipping, intersections, unions
- [x] Advanced B-reps: faces on cylinders, spheres, tori, swept and NURBS surfaces, with NURBS edges
- [x] Mirrored and tapered shapes, hollow pipes, places on a grid and along a road axis
- [x] Swept profiles, changing sections (bridges, roads), crane rails, trapezium, offset curves
- [x] Grid lines and road axes with their names in 3D
- [x] Loose surfaces, annotations and text in 3D
- [x] Box select, find and filter by class, attributes and property values
- [x] Bulk property editing, adding properties (own and standard ones)
- [x] Transparency
- [x] Section planes with filled cut surfaces
- [x] Quantities from the 3D shapes; table columns, groups with totals; Excel and CSV export and import
- [x] Moving and copying elements; calculated quantities written as IFC quantities
- [x] Measuring between points, lines and surfaces; diameters, centres, areas and angles
- [x] View cube, parallel projection, better shading, pictures in high resolution
- [x] Colouring elements, lists of values, several files together
- [x] Merging files into one
- [x] Splitting files; comparing versions; clash check; saved views
- [x] Build sequences (IFC work schedules) with a time slider
- [x] Selecting whole assemblies
- [x] Labels in 3D; sections and side views as PDF and DXF
- [x] Coordinates of points; horizontal and vertical distances
- [x] Notes with drawings on the view, as BCF files
- [x] Going on with the last work session
- [x] Named groups (IFC groups), and the status of elements
- [x] Everything to find elements in one panel, actions with a right-click, help, redo
- [x] Faster drawing of huge models: what is off screen, cut away, hidden or smaller than a pixel
  is not drawn

## Development helpers

```bash
pip install ifcopenshell
python tools/gen_schema.py                    # regenerate schema tables
python tools/make_test_model.py test.ifc      # create a test model
```

### Troubleshooting

The app writes a log to `%TEMP%\IFC-Rustify.log` (on Linux `/tmp/IFC-Rustify.log`): each save, the file chosen, the result and any crash. Send it along with a bug report.

## Support

IFC-Rustify is free. If it saves you time, you can support its development with a donation:
**[ko-fi.com/alireza74353](https://ko-fi.com/alireza74353)**. Thank you!

## License

Copyright (C) 2026 Alireza-9631. IFC-Rustify is free software under the
[GNU Affero General Public License, version 3](LICENSE) (AGPL-3.0). You may use it for free, also at work,
and change it. If you pass it on, changed or not, or let others use a changed version over a network, you
must give them its source code under the same license. It comes without any warranty.

The licenses of the libraries and fonts in the program are in
`THIRD-PARTY-LICENSES.txt` in the zip file of each release.
