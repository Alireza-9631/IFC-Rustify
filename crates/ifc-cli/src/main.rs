//! `ifc-rustify` command-line tool.

use clap::{Parser, Subcommand};
use ifc_core::{model::flags, save_as, Edit, Model, Value, NONE};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "ifc-rustify-cli",
    version,
    about = "Fast tools for very large IFC files"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show schema, entity counts and element classes.
    Info { file: PathBuf },
    /// Show the spatial structure (project, site, building, storeys) with element counts.
    Tree { file: PathBuf },
    /// Delete elements by class (subtypes included) and/or GlobalId, and save a new file.
    Delete {
        input: PathBuf,
        output: PathBuf,
        /// Class to delete, e.g. IfcFurnishingElement. Repeatable.
        #[arg(long = "class")]
        classes: Vec<String>,
        /// GlobalId to delete. Repeatable.
        #[arg(long = "guid")]
        guids: Vec<String>,
        /// Delete elements matching all these conditions, e.g. "Pset_X.Status = Demolish".
        /// Repeatable (all must match). See `find --help`.
        #[arg(long = "where")]
        conds: Vec<String>,
        /// Don't ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// List elements matching conditions (all must match). Examples:
    ///   "Class = IfcBeam"   "Name ~ HEA"   "Tag exists"
    ///   "Pset_WallCommon.FireRating = EI60"   "*.Length >= 6000"
    /// Operators: = != ~ (contains) !~ ^= (starts with) > >= < <= exists missing
    Find {
        file: PathBuf,
        conditions: Vec<String>,
        /// Print every matching element (GlobalId, class, name, tag).
        #[arg(long)]
        list: bool,
    },
    /// Set a property on elements and save a new file. Elements that share the property set but
    /// are not chosen keep their value.
    Set {
        input: PathBuf,
        output: PathBuf,
        /// Property to set, as Pset.Property, e.g. "Pset_WallCommon.FireRating".
        #[arg(long)]
        prop: String,
        /// New value (it keeps the property's value type).
        #[arg(long, required_unless_present = "empty", conflicts_with = "empty")]
        #[arg(allow_hyphen_values = true)]
        value: Option<String>,
        /// Add the property to elements that don't have it. Its type: text, integer, number,
        /// boolean, length, area, volume, mass, angle or an IFC value type such as IfcLabel.
        /// Without a type: that of the standard property, else text.
        #[arg(long, num_args = 0..=1, default_missing_value = "auto", conflicts_with = "empty")]
        add: Option<String>,
        /// Remove the value instead.
        #[arg(long)]
        empty: bool,
        /// Class to change, e.g. IfcBeam. Repeatable.
        #[arg(long = "class")]
        classes: Vec<String>,
        /// GlobalId to change. Repeatable.
        #[arg(long = "guid")]
        guids: Vec<String>,
        /// Change elements matching all these conditions. Repeatable. See `find --help`.
        #[arg(long = "where")]
        conds: Vec<String>,
        #[arg(short, long)]
        yes: bool,
    },
    /// List the different values of an attribute or property, with how many elements have them.
    Values {
        file: PathBuf,
        /// For example Class, Name or Pset_WallCommon.FireRating.
        field: String,
    },
    /// Give elements a colour and save a new file.
    Color {
        input: PathBuf,
        output: PathBuf,
        /// Red, green and blue as in "#FF8000".
        #[arg(long)]
        color: String,
        /// In percent: 0 is solid, 100 invisible.
        #[arg(long, default_value_t = 0.0)]
        transparency: f64,
        /// Class to colour, e.g. IfcBeam. Repeatable.
        #[arg(long = "class")]
        classes: Vec<String>,
        /// GlobalId to colour. Repeatable.
        #[arg(long = "guid")]
        guids: Vec<String>,
        /// Colour elements matching all these conditions. Repeatable. See `find --help`.
        #[arg(long = "where")]
        conds: Vec<String>,
        #[arg(short, long)]
        yes: bool,
    },
    /// Apply a changes file and save a new file. Lines:
    ///   DELETE <GlobalId>
    ///   TAG <GlobalId> <new tag>
    ///   SET <GlobalId> <Attribute> <new text>
    ///   PROP <GlobalId> <Pset.Property> = <new value>
    ///   ADD <GlobalId> <Pset.Property> = <value>   (also if the element does not have it)
    Edit {
        input: PathBuf,
        output: PathBuf,
        #[arg(long)]
        changes: PathBuf,
        #[arg(short, long)]
        yes: bool,
    },
    /// Write a table of elements for Excel (.xlsx) or as CSV, with totals.
    ///
    /// Columns: Class, Name, Tag, Material, Storey, Pset.Property, ... and, calculated from the
    /// 3D shapes: "3D length", "3D area", "3D volume" and "3D weight".
    Table {
        file: PathBuf,
        /// The table, ending in .xlsx or .csv. Without it: only the totals on the screen.
        output: Option<PathBuf>,
        /// A column. Repeatable.
        #[arg(long = "column")]
        columns: Vec<String>,
        /// Group by this column. Repeatable, outermost first.
        #[arg(long = "group")]
        groups: Vec<String>,
        /// Only elements matching all these conditions. Repeatable. See `find --help`.
        #[arg(long = "where")]
        conds: Vec<String>,
    },
    /// Change attributes and properties to the values of a table (.xlsx, .ods or .csv) that has a
    /// GlobalId column, and save a new file.
    Import {
        input: PathBuf,
        output: PathBuf,
        table: PathBuf,
        /// An empty cell removes the value.
        #[arg(long)]
        clear: bool,
        #[arg(short, long)]
        yes: bool,
    },
    /// Save some elements as a file of their own, or split the file into several.
    Split {
        input: PathBuf,
        /// The new file; with --by: the folder for the new files.
        output: PathBuf,
        /// Only elements matching all these conditions. Repeatable. See `find --help`.
        #[arg(long = "where", conflicts_with = "by", required_unless_present = "by")]
        conds: Vec<String>,
        /// A file for each value of this: Storey, Class, Material, Pset.Property, ...
        #[arg(long)]
        by: Option<String>,
    },
    /// Show the build sequence (tasks, dates, elements), or make one with a step for each value
    /// of a property, and save a new file.
    Schedule {
        input: PathBuf,
        /// A step for each value of this: "Tekla Commun.Phase", Storey, Class, ...
        #[arg(long, requires = "output")]
        by: Option<String>,
        /// First day, e.g. 2027-01-04. Default: today.
        #[arg(long)]
        start: Option<String>,
        /// Days for each step.
        #[arg(long, default_value_t = 5)]
        days: u32,
        /// Work on Saturdays and Sundays too.
        #[arg(long)]
        weekends: bool,
        /// Show how many elements are built on this date.
        #[arg(long)]
        on: Option<String>,
        /// The new file; without --by: the list as .xlsx or .csv.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// List the groups of elements in a file, or make one.
    ///
    /// The status of elements is the property Construction.Status: see `values` and `set`.
    Groups {
        input: PathBuf,
        /// Make a group with this name; needs --where and --output.
        #[arg(long)]
        add: Option<String>,
        /// The elements for it: those matching all these conditions. Repeatable. See `find --help`
        #[arg(long = "where", value_name = "COND")]
        conds: Vec<String>,
        /// The new file
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Show what changed between two versions of a model.
    Compare {
        old: PathBuf,
        new: PathBuf,
        /// Save the list, as .xlsx or .csv.
        output: Option<PathBuf>,
        /// Compare only the shapes, not names and properties.
        #[arg(long)]
        shapes: bool,
        /// Smaller movements don't count, in millimetres.
        #[arg(long, default_value_t = 1.0)]
        moved: f64,
    },
    /// Write the 3D shapes as a glTF file (.glb).
    Gltf { file: PathBuf, out: PathBuf },
    /// Check a file against rules in an IDS file (Information Delivery Specification).
    Rules {
        file: PathBuf,
        ids: PathBuf,
        /// Print every element that fails, not only the first ten of each rule.
        #[arg(long)]
        all: bool,
    },
    /// Find elements that run into each other.
    Clash {
        /// One file, or two to check against each other.
        #[arg(required = true, num_args = 1..=2)]
        files: Vec<PathBuf>,
        /// Save the list, as .xlsx or .csv.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Elements less than this inside each other don't count, in millimetres.
        #[arg(long, default_value_t = 1.0)]
        tolerance: f64,
        /// Elements of the first file to check, matching all these conditions. Repeatable.
        #[arg(long = "where")]
        conds: Vec<String>,
        /// What to check them against. Repeatable.
        #[arg(long = "against")]
        against: Vec<String>,
        /// Also check the parts of the same assembly against each other.
        #[arg(long)]
        assemblies: bool,
    },
    /// Merge files into one, in the units of the first.
    Merge {
        output: PathBuf,
        /// The files; the first one gives the project and the units.
        #[arg(required = true, num_args = 2..)]
        inputs: Vec<PathBuf>,
        /// Move and turn a file: its number (from 1), X, Y and Z in metres and, if needed, degrees
        /// about X, Y and Z, e.g. "2 10 0 0" or "2 10 0 0 0 0 90". Repeatable.
        #[arg(long = "place", allow_hyphen_values = true)]
        places: Vec<String>,
        /// Keep sites, buildings and storeys apart, also if they are the same.
        #[arg(long)]
        apart: bool,
    },
    /// Check a file for references to missing entities.
    Check { file: PathBuf },
    /// Build the 3D geometry and print statistics (and optionally per-element bounds as CSV).
    Geom {
        file: PathBuf,
        #[arg(long)]
        bounds_csv: Option<PathBuf>,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

fn open(path: &Path) -> Result<Model, String> {
    let last = std::sync::Mutex::new(String::new());
    let m = Model::open(path, &|stage, _| {
        let mut l = last.lock().unwrap();
        if *l != stage && stage != "Done" {
            eprintln!("  {stage}...");
            *l = stage.to_string();
        }
    })?;
    eprintln!(
        "Opened {} in {:.1}s: {} entities, schema {} ({})",
        path.display(),
        m.load_seconds,
        m.len(),
        m.schema_id,
        m.schema.name
    );
    Ok(m)
}

fn find(m: &Model, conds: &[String]) -> Result<Vec<bool>, String> {
    let c: Vec<ifc_core::query::Cond> = conds
        .iter()
        .map(|s| ifc_core::query::Cond::parse(s))
        .collect::<Result<_, _>>()?;
    let t = Instant::now();
    let hits = ifc_core::query::matches(m, &c, &[], &|_| {});
    eprintln!(
        "Searched {} in {:.1}s",
        c.iter().map(|c| c.text()).collect::<Vec<_>>().join(" AND "),
        t.elapsed().as_secs_f32()
    );
    Ok(hits)
}

/// A property to add. `kind`: a type as the user writes it.
fn new_prop(
    m: &Model,
    pset: &str,
    name: &str,
    kind: &str,
    value: &str,
) -> Result<ifc_core::NewProp, String> {
    let kind = match kind.to_ascii_lowercase().as_str() {
        "auto" => ifc_core::templates::kind_of(m, pset, name).unwrap_or("IfcLabel"),
        "text" => "IfcLabel",
        "integer" => "IfcInteger",
        "number" => "IfcReal",
        "boolean" => "IfcBoolean",
        "length" => "IfcLengthMeasure",
        "area" => "IfcAreaMeasure",
        "volume" => "IfcVolumeMeasure",
        "mass" => "IfcMassMeasure",
        "angle" => "IfcPlaneAngleMeasure",
        _ => kind,
    };
    ifc_core::NewProp::parse(kind, value)
}

/// Elements of the given classes, with the given GlobalIds, or matching all the conditions.
fn select(
    m: &Model,
    classes: &[String],
    guids: &[String],
    conds: &[String],
) -> Result<Vec<u32>, String> {
    let mut targets = Vec::new();
    for c in classes {
        let e = m
            .schema
            .entity(c)
            .ok_or_else(|| format!("unknown class {c} in {}", m.schema.name))?;
        targets.extend(
            m.products
                .iter()
                .filter(|p| m.entity(p.rec).is_some_and(|pe| m.schema.is_a(pe, e)))
                .map(|p| p.rec),
        );
    }
    for g in guids {
        match m.product_by_guid(g) {
            Some(p) => targets.push(m.products[p as usize].rec),
            None => eprintln!("Warning: GlobalId {g} not found"),
        }
    }
    if !conds.is_empty() {
        let hits = find(m, conds)?;
        targets.extend(
            hits.iter()
                .enumerate()
                .filter(|(_, &h)| h)
                .map(|(i, _)| m.products[i].rec),
        );
    }
    targets.sort_unstable();
    targets.dedup();
    Ok(targets)
}

fn split_prop(s: &str) -> Result<(&str, &str), String> {
    match s.split_once('.') {
        Some((p, n)) if !p.trim().is_empty() && !n.trim().is_empty() => Ok((p.trim(), n.trim())),
        _ => Err(format!("\"{}\" is not Pset.Property", s.trim())),
    }
}

fn confirm(question: &str) -> bool {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush().ok();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).ok();
    matches!(s.trim(), "y" | "Y" | "yes")
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Info { file } => {
            let m = open(&file)?;
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for p in &m.products {
                *counts.entry(m.class_name(p.class).to_string()).or_default() += 1;
            }
            let mut v: Vec<_> = counts.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            println!("{:>10}  class", "count");
            for (c, n) in v {
                println!("{n:>10}  {c}");
            }
        }
        Cmd::Tree { file } => {
            let m = open(&file)?;
            fn show(m: &Model, n: u32, depth: usize) {
                let node = &m.spatial[n as usize];
                println!(
                    "{}{} \"{}\"  ({} elements)",
                    "  ".repeat(depth),
                    m.class_name(node.class),
                    node.name,
                    node.count
                );
                for &c in &node.children {
                    show(m, c, depth + 1);
                }
            }
            for r in m.spatial_roots() {
                show(&m, r, 0);
            }
            let orphans = m
                .products
                .iter()
                .filter(|p| {
                    p.container == NONE
                        && m.flags(p.rec) & flags::PRODUCT != 0
                        && m.flags(p.rec) & flags::SPATIAL == 0
                })
                .count();
            if orphans > 0 {
                println!("({orphans} elements not in any spatial container)");
            }
        }
        Cmd::Delete {
            input,
            output,
            classes,
            guids,
            conds,
            yes,
        } => {
            let m = open(&input)?;
            let targets = select(&m, &classes, &guids, &conds)?;
            finish(&m, vec![Edit::Delete(targets)], &output, yes)?;
        }
        Cmd::Set {
            input,
            output,
            prop,
            value,
            add,
            empty: _,
            classes,
            guids,
            conds,
            yes,
        } => {
            let (pset, name) = split_prop(&prop)?;
            let m = open(&input)?;
            let targets = select(&m, &classes, &guids, &conds)?;
            let e = match (add, value) {
                (Some(kind), Some(v)) => {
                    Edit::add_prop(targets, pset, name, new_prop(&m, pset, name, &kind, &v)?)
                }
                (_, v) => Edit::set_prop(&m, targets, pset, name, v.as_deref()),
            };
            finish(&m, vec![e], &output, yes)?;
        }
        Cmd::Find {
            file,
            conditions,
            list,
        } => {
            let m = open(&file)?;
            let hits = find(&m, &conditions)?;
            let mut counts = std::collections::BTreeMap::<String, usize>::new();
            for (i, _) in hits.iter().enumerate().filter(|(_, &h)| h) {
                let p = &m.products[i];
                *counts.entry(m.class_name(p.class).to_string()).or_default() += 1;
                if list {
                    println!(
                        "{}\t{}\t{}\t{}",
                        p.guid,
                        m.class_name(p.class),
                        p.name,
                        p.tag
                    );
                }
            }
            let total: usize = counts.values().sum();
            eprintln!("{total} matching element(s):");
            for (c, n) in counts {
                eprintln!("{n:>10}  {c}");
            }
        }
        Cmd::Values { file, field } => {
            let m = open(&file)?;
            let field = ifc_core::query::Field::parse(&field);
            let t = Instant::now();
            let v = ifc_core::query::values(&m, &field, &[]);
            let mut counts = vec![0; v.texts.len()];
            let mut without = 0;
            for &i in &v.of {
                match counts.get_mut(i as usize) {
                    Some(c) => *c += 1,
                    None => without += 1,
                }
            }
            eprintln!(
                "{} different values in {:.1}s",
                counts.len(),
                t.elapsed().as_secs_f32()
            );
            for (t, n) in v.texts.iter().zip(counts) {
                println!("{n:>10}  {t}");
            }
            println!("{without:>10}  (no value)");
        }
        Cmd::Color {
            input,
            output,
            color,
            transparency,
            classes,
            guids,
            conds,
            yes,
        } => {
            let hex = color.trim().trim_start_matches('#');
            let rgb = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
            let rgb = rgb.ok_or_else(|| format!("{color} is not a colour such as #FF8000"))?;
            let rgb = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
            let m = open(&input)?;
            let chosen = select(&m, &classes, &guids, &conds)?;
            let targets = ifc_core::color::colorable(&m, &chosen);
            eprintln!(
                "{} elements to colour; {} have no shape.",
                targets.len(),
                chosen.len() - targets.len()
            );
            let e = Edit::SetColor {
                targets,
                color: ifc_core::color::pack(rgb, transparency / 100.0),
            };
            finish(&m, vec![e], &output, yes)?;
        }
        Cmd::Merge {
            output,
            inputs,
            places,
            apart,
        } => {
            use ifc_core::{merge, position::Position};
            let mut positions = vec![Position::default(); inputs.len()];
            for p in &places {
                let n: Option<Vec<f64>> = p.split_whitespace().map(|x| x.parse().ok()).collect();
                let n = n.filter(|n| n.len() == 4 || n.len() == 7);
                let n = n.ok_or_else(|| format!("cannot read the place \"{p}\""))?;
                let to = positions.get_mut((n[0] as usize).wrapping_sub(1));
                let to = to.ok_or_else(|| format!("there is no file {}", n[0]))?;
                to.at = [n[1], n[2], n[3]];
                if let [_, _, _, _, x, y, z] = n[..] {
                    to.turn = [x, y, z];
                }
            }
            let models: Vec<Model> = inputs.iter().map(|f| open(f)).collect::<Result<_, _>>()?;
            let plan = |m| ifc_core::plan(m, &[]);
            let plans: Vec<_> = models.iter().map(plan).collect::<Result<_, _>>()?;
            let parts: Vec<merge::Part> = models
                .iter()
                .zip(&plans)
                .zip(positions)
                .map(|((model, plan), position)| merge::Part {
                    model,
                    plan,
                    position,
                })
                .collect();
            let t = Instant::now();
            let options = merge::Options { join: !apart };
            let r = merge::save(&parts, options, &output, &mut |_| {})?;
            for w in &r.warnings {
                eprintln!("Warning: {w}");
            }
            println!(
                "Saved {} in {:.1}s: {} sites, buildings and storeys joined, {} elements got a new GlobalId",
                output.display(),
                t.elapsed().as_secs_f32(),
                r.joined,
                r.renewed
            );
        }
        Cmd::Table {
            file,
            output,
            columns,
            groups,
            conds,
        } => {
            use ifc_core::{quantity, sheet, table};
            let m = open(&file)?;
            let hits = if conds.is_empty() {
                vec![true; m.products.len()]
            } else {
                find(&m, &conds)?
            };
            let products: Vec<u32> = (0..m.products.len() as u32)
                .filter(|&p| hits[p as usize] && quantity::is_element(&m, p))
                .collect();
            let columns = if columns.is_empty() {
                vec!["Class".into(), "Name".into(), "Tag".into()]
            } else {
                columns
            };
            let parse = |l: &[String]| -> Vec<table::Column> {
                l.iter().map(|c| table::Column::parse(c)).collect()
            };
            let (columns, by) = (parse(&columns), parse(&groups));
            let mut all = columns.iter().chain(&by);
            let q = if all.any(|c| matches!(c, table::Column::Shape(_))) {
                eprintln!("  Calculating...");
                quantity::calculate(&m)
            } else {
                Vec::new()
            };
            let cells = |c: &table::Column| table::cells(&m, c, &[], &q);
            let data: Vec<_> = columns.iter().map(cells).collect();
            let by_data: Vec<_> = by.iter().map(cells).collect();
            let refs: Vec<&table::Cells> = data.iter().collect();
            let g = table::group(&products, &by_data.iter().collect::<Vec<_>>(), &refs);
            let line = |name: String, n: usize, sums: &[Option<(f64, usize)>]| {
                let mut s = format!("{n:>8}  {name}");
                for (c, sum) in columns.iter().zip(sums) {
                    if let Some((sum, known)) = sum {
                        s += &format!("  | {}: {}", c.title(), table::number_text(*sum, 3));
                        if *known < n {
                            s += &format!(" ({known} of {n})");
                        }
                    }
                }
                println!("{s}");
            };
            for x in &g.groups {
                let name = format!("{}{}", "    ".repeat(x.level), x.name);
                line(name, x.to - x.from, &x.sums);
            }
            line(
                "Total".into(),
                products.len(),
                &table::sums(&products, &refs),
            );
            if let Some(path) = output {
                let t = sheet::Table {
                    columns: columns.into_iter().zip(&data).collect(),
                    products: &products,
                    groups: (!by.is_empty()).then_some((by, &g)),
                };
                let start = Instant::now();
                for n in sheet::export(&m, &t, &path)? {
                    eprintln!("Note: {n}");
                }
                let s = start.elapsed().as_secs_f32();
                eprintln!("Saved {} in {s:.1}s", path.display());
            }
        }
        Cmd::Split {
            input,
            output,
            conds,
            by,
        } => {
            use ifc_core::{query::Field, split};
            let m = open(&input)?;
            let start = Instant::now();
            let saved = if let Some(by) = by {
                std::fs::create_dir_all(&output)
                    .map_err(|e| format!("cannot create {}: {e}", output.display()))?;
                let parts = split::by_value(&m, &Field::parse(&by), &[], &|_| false);
                let stem = input.file_stem().unwrap_or_default().to_string_lossy();
                split::save_parts(&m, &[], &parts, &output, &stem, &|_| {})?
            } else {
                let hits = find(&m, &conds)?;
                let chosen: Vec<u32> = (0..m.products.len() as u32)
                    .filter(|&p| hits[p as usize])
                    .collect();
                if chosen.is_empty() {
                    return Err("no element matches".into());
                }
                vec![split::save(&m, &[], &chosen, &output, &mut |_| {})?]
            };
            for s in &saved {
                println!("{:>10.1} MB  {}", s.size as f64 / 1e6, s.path.display());
                for w in &s.warnings {
                    eprintln!("Note: {w}");
                }
            }
            eprintln!(
                "{} file(s) in {:.1}s",
                saved.len(),
                start.elapsed().as_secs_f32()
            );
        }
        Cmd::Schedule {
            input,
            by,
            start,
            days,
            weekends,
            on,
            output,
        } => {
            use ifc_core::query::Field;
            use ifc_core::schedule::{date_text, parse_time, read, save_table};
            use ifc_core::schedule::{Schedule, State, Timeline, Tree, DAY};
            use ifc_core::split;
            let m = open(&input)?;
            let mut all = read(&m);
            let day = |s: &str| parse_time(s).ok_or(format!("not a date: {s} (2027-01-31)"));
            if let Some(by) = &by {
                let first = match start {
                    Some(s) => day(&s)? / DAY,
                    None => {
                        let now = std::time::SystemTime::now();
                        let now = now.duration_since(std::time::UNIX_EPOCH);
                        now.map_or(0, |d| d.as_secs() as i64) / DAY
                    }
                };
                let parts = split::by_value(&m, &Field::parse(by), &[], &|_| false);
                if parts.len() > Schedule::MOST {
                    let n = parts.len();
                    return Err(format!(
                        "{n} different values of {by} are too many for steps"
                    ));
                }
                let mut s = Schedule::new("Build sequence");
                s.add_parts(&m, &Tree::new(&m), parts, first, days as i64, !weekends);
                if s.steps.is_empty() {
                    return Err(format!("no element has a value for {by}"));
                }
                all.push(s);
            }
            for s in &all {
                println!("{}", s.name);
                for (k, x) in s.steps.iter().enumerate() {
                    let day = |t: i64| date_text(t.div_euclid(DAY));
                    let dates = match (x.days(), s.span(k)) {
                        (Some([a, b]), _) => format!("{}  {}", date_text(a), date_text(b)),
                        (None, Some((a, b))) => format!("{}  {}", day(a), day(b - 1)),
                        _ => format!("{:22}", "no dates"),
                    };
                    let indent = "  ".repeat(x.level as usize);
                    println!("  {dates}  {:>8}  {indent}{}", x.elements.len(), x.name);
                }
                if let Some(on) = &on {
                    let line = Timeline::new(&m, &Tree::new(&m), s);
                    let states = line.states(&line.when(day(on)? + DAY / 2));
                    let n = |f: &dyn Fn(&State) -> bool| states.iter().filter(|s| f(s)).count();
                    println!(
                        "On {on}: {} built, {} active, {} later, {} removed, {} in no step",
                        n(&|s| matches!(s, State::Built(_) | State::There)),
                        n(&|s| matches!(s, State::Active(_) | State::Leaving(_))),
                        n(&|s| *s == State::Later),
                        n(&|s| *s == State::Gone),
                        n(&|s| *s == State::Free),
                    );
                }
            }
            if all.is_empty() {
                println!("No build sequence in this file.");
            }
            match output {
                Some(o) if by.is_some() => {
                    let edits = [Edit::Schedules(std::sync::Arc::new(all))];
                    save_as(&m, &ifc_core::plan(&m, &edits)?, &o, &mut |_| {})?;
                    eprintln!("Saved {}", o.display());
                }
                Some(o) => {
                    let s = all.first().ok_or("no build sequence to export")?;
                    save_table(s, !weekends, &o)?;
                    eprintln!("Saved {}", o.display());
                }
                None => {}
            }
        }
        Cmd::Groups {
            input,
            add,
            conds,
            output,
        } => {
            use ifc_core::groups;
            let m = open(&input)?;
            let mut all = groups::read(&m);
            if let Some(name) = &add {
                let output = output.ok_or("--add needs --output for the new file")?;
                if conds.is_empty() {
                    return Err("--add needs --where: which elements?".into());
                }
                let hits = find(&m, &conds)?;
                let list = (0..).zip(hits).filter(|x| x.1).map(|x| x.0);
                let list: Vec<u32> = list.collect();
                let mut g = groups::Group::new(name);
                g.change(&m, &list, true);
                all.push(g);
                let edits = [Edit::Groups(std::sync::Arc::new(all.clone()))];
                save_as(&m, &ifc_core::plan(&m, &edits)?, &output, &mut |_| {})?;
                eprintln!("Saved {}", output.display());
            }
            for (t, g) in groups::titles(&all).iter().zip(&all) {
                println!("{:>8}  {t}", g.elements.len());
            }
            if all.is_empty() {
                println!("No groups in this file.");
            }
        }
        Cmd::Compare {
            old,
            new,
            output,
            shapes,
            moved,
        } => {
            use ifc_core::{compare, geometry};
            let (a, b) = (open(&old)?, open(&new)?);
            let (ga, gb) = (geometry::build(&a, &|_| {}), geometry::build(&b, &|_| {}));
            let version = |model, geometry| compare::Version {
                model,
                geometry,
                edits: &[],
                gone: &|_| false,
            };
            let start = Instant::now();
            let options = compare::Options {
                values: !shapes,
                moved: moved / 1000.0,
            };
            let c = compare::compare(&version(&a, &ga), &version(&b, &gb), options, &|_| {});
            eprintln!("  Compared in {:.1}s", start.elapsed().as_secs_f32());
            for (k, name) in [
                (compare::Kind::Added, "added"),
                (compare::Kind::Removed, "removed"),
                (compare::Kind::Changed, "changed"),
            ] {
                println!("{:>8}  {name}", c.count(k));
            }
            println!("{:>8}  the same", c.same);
            if c.renamed > 0 {
                println!("{:>8}  recognised by shape and place", c.renamed);
            }
            if let Some(path) = output {
                compare::save(&c, &a, &b, &path)?;
                eprintln!("Saved {}", path.display());
            } else {
                for d in c.differences.iter().take(40) {
                    let (m, p) = match (d.new, d.old) {
                        (Some(p), _) => (&b, p),
                        (_, Some(p)) => (&a, p),
                        _ => continue,
                    };
                    let p = &m.products[p as usize];
                    println!("{}  {}  {}", p.guid, p.name, d.text());
                }
            }
        }
        Cmd::Gltf { file, out } => {
            let m = open(&file)?;
            let g = ifc_core::geometry::build(&m, &|_| {});
            let part = ifc_core::gltf::Part {
                model: &m,
                geometry: &g,
                place: Default::default(),
                colors: g.product_colors.iter().map(|c| Some(*c)).collect(),
            };
            let n = ifc_core::gltf::write(&out, &[part], g.unit, g.origin, &|_| {})?;
            println!(
                "{} elements, {} triangles, {:.1} MB",
                n.elements,
                n.triangles,
                n.bytes as f64 / 1e6
            );
        }
        Cmd::Rules { file, ids, all } => {
            let m = open(&file)?;
            let rules =
                ifc_core::rules::read(&ids).map_err(|e| format!("{}: {e}", ids.display()))?;
            let found = ifc_core::rules::check(&m, &rules.rules, &[], &|_| {})?;
            let mut bad = 0;
            for (r, o) in rules.rules.iter().zip(&found) {
                if let Some(why) = &o.skipped {
                    println!("-    {}: not checked, {why}", r.name);
                    continue;
                }
                let failed = o.failed().len();
                let state = if o.passed() { "OK  " } else { "FAIL" };
                bad += !o.passed() as usize;
                println!(
                    "{state} {}: {} elements, {failed} fail",
                    r.name,
                    o.about.len()
                );
                if o.presence {
                    let none = o.about.is_empty();
                    println!(
                        "       there must be {} elements",
                        if none { "such" } else { "no such" }
                    );
                }
                let show = if all { usize::MAX } else { 10 };
                for (rec, need, why) in o.fails.iter().take(show) {
                    println!(
                        "       #{} {} | {} | {}",
                        m.id(*rec),
                        m.type_name(*rec),
                        r.must[*need as usize].text(),
                        o.reasons[*why as usize]
                    );
                }
                if o.fails.len() > show {
                    println!("       … and {} more", o.fails.len() - show);
                }
            }
            if bad > 0 {
                return Err(format!("{bad} of {} rules are not met", rules.rules.len()));
            }
        }
        Cmd::Clash {
            files,
            output,
            tolerance,
            conds,
            against,
            assemblies,
        } => {
            use ifc_core::{clash, geometry, measure, position, quantity, split};
            let models = files
                .iter()
                .map(|f| open(f))
                .collect::<Result<Vec<_>, _>>()?;
            let shapes: Vec<_> = models.iter().map(|m| geometry::build(m, &|_| {})).collect();
            let indices: Vec<_> = shapes.iter().map(measure::Index::new).collect();
            let space = position::Space {
                unit: 1.0,
                origin: [0, 1, 2].map(|k| shapes[0].origin[k] * shapes[0].unit),
            };
            let parts: Vec<clash::File> = shapes
                .iter()
                .zip(&indices)
                .map(|(geometry, index)| clash::File {
                    geometry,
                    index,
                    place: position::Position::default().matrix(
                        space,
                        geometry.unit,
                        geometry.origin,
                    ),
                })
                .collect();
            let choose = |f: usize, conds: &[String]| -> Result<Vec<clash::Elem>, String> {
                let m = &models[f];
                let hits = match conds {
                    [] => vec![true; m.products.len()],
                    c => find(m, c)?,
                };
                Ok((0..m.products.len() as u32)
                    .filter(|&p| hits[p as usize] && quantity::is_element(m, p))
                    .filter(|&p| {
                        !m.type_name(m.products[p as usize].rec)
                            .starts_with("IFCSPACE")
                    })
                    .map(|p| (f as u32, p))
                    .collect())
            };
            let a = choose(0, &conds)?;
            let b = choose(files.len() - 1, &against)?;
            let whole: Vec<_> = models.iter().map(split::assemblies).collect();
            let of = |e: clash::Elem| match whole[e.0 as usize][e.1 as usize] {
                NONE => e,
                w => (e.0, w),
            };
            let skip = |x: clash::Elem, y: clash::Elem| !assemblies && of(x) == of(y);
            let start = Instant::now();
            let stop = std::sync::atomic::AtomicBool::new(false);
            let found = clash::find(&parts, &a, &b, &skip, tolerance / 1000.0, &|_| {}, &stop)
                .unwrap_or_default();
            eprintln!("  Checked in {:.1}s", start.elapsed().as_secs_f32());
            println!("{} clash(es)", found.len());
            let models: Vec<&Model> = models.iter().collect();
            if let Some(path) = output {
                clash::save(&found, &models, space.origin, &path)?;
                eprintln!("Saved {}", path.display());
            } else {
                for c in found.iter().take(40) {
                    let name = |e: clash::Elem| {
                        let p = &models[e.0 as usize].products[e.1 as usize];
                        format!("{} {}", p.guid, p.name)
                    };
                    println!(
                        "{:>8.1} mm  {}  |  {}",
                        c.depth * 1000.0,
                        name(c.a),
                        name(c.b)
                    );
                }
            }
        }
        Cmd::Import {
            input,
            output,
            table,
            clear,
            yes,
        } => {
            use ifc_core::sheet;
            let sheet = sheet::read(&table)?;
            let m = open(&input)?;
            let c = sheet::changes(&m, &sheet, &[], &|_| false, clear);
            eprintln!(
                "{} rows; {} with an unknown GlobalId, {} with a repeated one.",
                c.rows, c.unknown, c.repeated
            );
            for x in &c.columns {
                eprintln!(
                    "  {}: {} changed, {} added, {} emptied, {} skipped {}",
                    x.title, x.changed, x.added, x.emptied, x.skipped, x.note
                );
            }
            finish(&m, c.edits, &output, yes)?;
        }
        Cmd::Edit {
            input,
            output,
            changes,
            yes,
        } => {
            let m = open(&input)?;
            let text = std::fs::read_to_string(&changes)
                .map_err(|e| format!("cannot read {}: {e}", changes.display()))?;
            let mut edits = Vec::new();
            let mut deletes = Vec::new();
            for (ln, line) in text.lines().enumerate() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                    continue;
                }
                let mut parts = line.splitn(2, char::is_whitespace);
                let cmd = parts.next().unwrap_or_default().to_ascii_uppercase();
                let rest = parts.next().unwrap_or_default().trim();
                let mut rp = rest.splitn(2, char::is_whitespace);
                let guid = rp.next().unwrap_or_default();
                let tail = rp.next().unwrap_or_default().trim();
                let Some(p) = m.product_by_guid(guid) else {
                    eprintln!("Line {}: GlobalId {guid} not found, skipped", ln + 1);
                    continue;
                };
                let rec = m.products[p as usize].rec;
                match cmd.as_str() {
                    "DELETE" => deletes.push(rec),
                    "TAG" => edits.push(Edit::SetAttr {
                        targets: vec![rec],
                        attr: "Tag".into(),
                        value: Value::string(tail),
                    }),
                    "SET" => {
                        let mut tp = tail.splitn(2, char::is_whitespace);
                        let attr = tp.next().unwrap_or_default().to_string();
                        let val = tp.next().unwrap_or_default().trim();
                        edits.push(Edit::SetAttr {
                            targets: vec![rec],
                            attr,
                            value: Value::string(val),
                        });
                    }
                    "PROP" | "ADD" => {
                        let parsed = tail.split_once('=').ok_or("no \"=\"".to_string());
                        match parsed.and_then(|(p, v)| Ok((split_prop(p)?, v.trim()))) {
                            Ok(((pset, name), v)) if cmd == "ADD" => {
                                match new_prop(&m, pset, name, "auto", v) {
                                    Ok(p) => edits.push(Edit::add_prop(vec![rec], pset, name, p)),
                                    Err(e) => eprintln!("Line {}: {e}, skipped", ln + 1),
                                }
                            }
                            Ok(((pset, name), v)) => {
                                edits.push(Edit::set_prop(&m, vec![rec], pset, name, Some(v)))
                            }
                            Err(e) => eprintln!("Line {}: {e}, skipped", ln + 1),
                        }
                    }
                    other => eprintln!("Line {}: unknown command {other}, skipped", ln + 1),
                }
            }
            edits.push(Edit::Delete(deletes));
            finish(&m, edits, &output, yes)?;
        }
        Cmd::Geom { file, bounds_csv } => {
            let m = open(&file)?;
            let g = ifc_core::geometry::build(&m, &|_| {});
            println!(
                "Geometry in {:.1}s: {} elements with geometry, {} triangles, {} shared meshes, {} instances, {} inline meshes",
                g.seconds,
                g.products_with_geometry,
                g.triangles,
                g.shared.len(),
                g.instances.len(),
                g.inline.len()
            );
            println!("Origin {:?}, bounds {:?}", g.origin, g.bounds);
            for (t, n) in g.unsupported.iter().take(15) {
                println!("  not supported yet: {t} ({n})");
            }
            let mut by_color: std::collections::BTreeMap<u32, usize> = Default::default();
            for &c in &g.product_colors {
                if c != ifc_core::geometry::NO_COLOR {
                    *by_color.entry(c & 0xffffff).or_default() += 1;
                }
            }
            if !by_color.is_empty() {
                let list: Vec<String> = by_color
                    .iter()
                    .map(|(c, n)| {
                        format!(
                            "#{:02x}{:02x}{:02x} ({n})",
                            c & 255,
                            c >> 8 & 255,
                            c >> 16 & 255
                        )
                    })
                    .collect();
                println!("  colours from the file: {}", list.join(", "));
            }
            if let Some(path) = bounds_csv {
                // Volume of each product's inline mesh (instanced geometry not counted).
                let mut volume = vec![0.0f64; m.products.len()];
                for (pi, mesh) in &g.inline {
                    volume[*pi as usize] += mesh
                        .indices
                        .chunks_exact(3)
                        .map(|t| {
                            let v = |k: usize| {
                                let q = mesh.positions[t[k] as usize];
                                [q[0] as f64, q[1] as f64, q[2] as f64]
                            };
                            let (a, b, c) = (v(0), v(1), v(2));
                            (a[0] * (b[1] * c[2] - b[2] * c[1])
                                - a[1] * (b[0] * c[2] - b[2] * c[0])
                                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                                / 6.0
                        })
                        .sum::<f64>();
                }
                let mut out = String::from("guid,class,minx,miny,minz,maxx,maxy,maxz,volume\n");
                for (i, b) in g.product_bounds.iter().enumerate() {
                    if b[0].is_nan() {
                        continue;
                    }
                    let p = &m.products[i];
                    let o = g.origin;
                    out.push_str(&format!(
                        "{},{},{},{},{},{},{},{},{}\n",
                        p.guid,
                        m.class_name(p.class),
                        b[0] as f64 + o[0],
                        b[1] as f64 + o[1],
                        b[2] as f64 + o[2],
                        b[3] as f64 + o[0],
                        b[4] as f64 + o[1],
                        b[5] as f64 + o[2],
                        volume[i]
                    ));
                }
                std::fs::write(&path, out).map_err(|e| e.to_string())?;
            }
        }
        Cmd::Check { file } => {
            let m = open(&file)?;
            let d = m.count_dangling_refs();
            if d == 0 {
                println!("OK: no references to missing entities");
            } else {
                println!("{d} references point to missing entities");
                std::process::exit(2);
            }
        }
    }
    Ok(())
}

fn finish(m: &Model, edits: Vec<Edit>, output: &Path, yes: bool) -> Result<(), String> {
    let requested: usize = edits
        .iter()
        .map(|e| match e {
            Edit::Delete(t) => t.len(),
            _ => 0,
        })
        .sum();
    let sets: usize = edits
        .iter()
        .map(|e| match e {
            Edit::SetAttr { targets, .. } => targets.len(),
            _ => 0,
        })
        .sum();
    let preview = ifc_core::plan(m, &edits)?;
    for w in &preview.warnings {
        eprintln!("Warning: {w}");
    }
    let props = preview.props_changed;
    eprintln!(
        "{requested} elements to delete, {sets} attribute changes, {props} property changes."
    );
    eprintln!(
        "Records removed in total (with their geometry, openings, unused property sets): {}",
        preview.deleted_count()
    );
    for (c, n) in preview.deleted_by_class(m).iter().take(12) {
        eprintln!("  {n:>9}  {c}");
    }
    if requested == 0 && sets == 0 && props == 0 && preview.colors_changed == 0 {
        return Err("nothing to change".into());
    }
    if !yes && !confirm(&format!("Write {}?", output.display())) {
        return Err("cancelled".into());
    }
    let t = Instant::now();
    save_as(m, &preview, output, &mut |_| {})?;
    eprintln!(
        "Saved {} in {:.1}s",
        output.display(),
        t.elapsed().as_secs_f32()
    );
    Ok(())
}
