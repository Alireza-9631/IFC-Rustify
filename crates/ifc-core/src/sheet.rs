//! Tables of elements as Excel (.xlsx) and CSV files, and changing the model from them.

use crate::edit::Edit;
use crate::model::{Model, Prop};
use crate::props::{self, NewProp};
use crate::query::{self, Field};
use crate::step::Value;
use crate::table::{Cells, Column, Groups, Measure};
use rayon::prelude::*;
use rust_xlsxwriter::{Format, FormatBorder, IgnoreError, Workbook, Worksheet};
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;
use std::io::Write;
use std::path::Path;

/// Rows in an Excel sheet.
const EXCEL_ROWS: usize = 1_048_576;
/// Characters in an Excel cell.
const EXCEL_TEXT: usize = 32_767;

const ID: &str = "GlobalId";

/// What to write.
pub struct Table<'a> {
    pub columns: Vec<(Column, &'a Cells)>,
    /// Products, if there are no groups.
    pub products: &'a [u32],
    /// The columns to group by, and the groups with the sums of `columns`.
    pub groups: Option<(Vec<Column>, &'a Groups)>,
}

impl Table<'_> {
    fn rows(&self) -> &[u32] {
        self.groups.as_ref().map_or(self.products, |g| &g.1.order)
    }

    fn has_id(&self) -> bool {
        let id = Column::parse(ID);
        self.columns.iter().any(|c| c.0 == id)
    }
}

fn is_csv(path: &Path) -> bool {
    let e = path.extension().unwrap_or_default().to_ascii_lowercase();
    e == "csv" || e == "txt" || e == "tsv"
}

/// Writes the table: as CSV if the name ends in .csv, else for Excel. The GlobalId is always
/// there, because it tells which element a row is about. Returns notes for the user.
pub fn export(m: &Model, t: &Table, path: &Path) -> Result<Vec<String>, String> {
    if is_csv(path) {
        write_csv(m, t, path)?;
        return Ok(Vec::new());
    }
    write_excel(m, t, path)
}

fn write_excel(m: &Model, t: &Table, path: &Path) -> Result<Vec<String>, String> {
    let rows = t.rows();
    if rows.len() >= EXCEL_ROWS {
        return Err(format!(
            "an Excel sheet holds {} rows at most, and this table has {}. Filter the table, or \
             save it as CSV",
            EXCEL_ROWS - 1,
            rows.len()
        ));
    }
    let mut book = Workbook::new();
    let bold = Format::new()
        .set_bold()
        .set_border_bottom(FormatBorder::Thin);
    let mut long = 0;
    let mut write = || -> Result<(), rust_xlsxwriter::XlsxError> {
        let s = book.add_worksheet().set_name("Elements")?;
        let id = (!t.has_id()).then_some(ID);
        let titles = t.columns.iter().map(|c| c.0.title());
        for (k, title) in titles.chain(id.map(String::from)).enumerate() {
            s.write_string_with_format(0, k as u16, title, &bold)?;
        }
        for (k, (c, cells)) in t.columns.iter().enumerate() {
            let k = k as u16;
            let format = number_format(c);
            let mut width = c.title().chars().count();
            for (r, &p) in (1..).zip(rows) {
                let text = cells.text(p);
                if let Some(n) = cells.number(p) {
                    s.write_number_with_format(r, k, exact(n), &format)?;
                } else if text.len() > EXCEL_TEXT && text.chars().count() > EXCEL_TEXT {
                    long += 1;
                } else if !text.is_empty() {
                    s.write_string(r, k, text)?;
                }
                width = width.max(text.chars().count());
            }
            s.set_column_width(k, (width as f64 + 3.0).clamp(9.0, 60.0))?;
        }
        if id.is_some() {
            let k = t.columns.len() as u16;
            for (r, &p) in (1..).zip(rows) {
                s.write_string(r, k, &*m.products[p as usize].guid)?;
            }
            s.set_column_width(k, 26.0)?;
        }
        let last = t.columns.len() as u16 - id.is_none() as u16;
        s.set_freeze_panes(1, 0)?;
        s.autofilter(0, 0, rows.len() as u32, last)?;
        // Texts such as "3024" stay texts, as in the model.
        s.ignore_error_range(
            0,
            0,
            rows.len() as u32,
            last,
            IgnoreError::NumberStoredAsText,
        )?;
        if let Some((by, groups)) = &t.groups {
            let s = book.add_worksheet().set_name("Totals")?;
            write_totals(s, t, by, groups, &bold)?;
        }
        book.save(path)
    };
    write().map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let mut notes = Vec::new();
    if long > 0 {
        notes.push(format!(
            "{long} text(s) are too long for Excel: their cells are empty."
        ));
    }
    Ok(notes)
}

/// Without the noise of the last digits.
fn exact(n: f64) -> f64 {
    format!("{n:.12e}").parse().unwrap_or(n)
}

fn number_format(c: &Column) -> Format {
    Format::new().set_num_format(match c {
        Column::Shape(Measure::Volume) => "#,##0.0000",
        Column::Shape(Measure::Weight) => "#,##0.00",
        Column::Shape(_) => "#,##0.000",
        Column::Data(_) => "General",
    })
}

fn write_totals(
    s: &mut Worksheet,
    t: &Table,
    by: &[Column],
    groups: &Groups,
    bold: &Format,
) -> Result<(), rust_xlsxwriter::XlsxError> {
    let adding: Vec<usize> = (0..t.columns.len())
        .filter(|&k| t.columns[k].1.adds_up())
        .collect();
    let first = by.len() as u16;
    for (k, c) in by.iter().enumerate() {
        s.write_string_with_format(0, k as u16, c.title(), bold)?;
        s.set_column_width(k as u16, 28)?;
    }
    s.write_string_with_format(0, first, "Elements", bold)?;
    for (k, &c) in (first + 1..).zip(&adding) {
        let title = t.columns[c].0.title();
        s.set_column_width(k, (title.chars().count() as f64 + 3.0).clamp(12.0, 60.0))?;
        s.write_string_with_format(0, k, title, bold)?;
    }
    if groups.groups.len() + 1 >= EXCEL_ROWS {
        s.write_string(1, 0, "There are too many groups for an Excel sheet.")?;
        return Ok(());
    }
    let mut path: Vec<&str> = Vec::new();
    let mut r = 1;
    for g in &groups.groups {
        path.truncate(g.level);
        path.push(&g.name);
        // The totals of outer groups are bold.
        let outer = g.level + 1 < by.len();
        let text = if outer {
            Format::new().set_bold()
        } else {
            Format::new()
        };
        for (k, name) in path.iter().enumerate() {
            let name: String = name.chars().take(EXCEL_TEXT).collect();
            s.write_string_with_format(r, k as u16, name, &text)?;
        }
        let count = (g.to - g.from) as f64;
        s.write_number_with_format(r, first, count, &text)?;
        for (k, &c) in (first + 1..).zip(&adding) {
            if let Some((sum, 1..)) = g.sums[c] {
                let f = number_format(&t.columns[c].0);
                let f = if outer { f.set_bold() } else { f };
                s.write_number_with_format(r, k, exact(sum), &f)?;
            }
        }
        r += 1;
    }
    s.set_freeze_panes(1, 0)?;
    let last = first + adding.len() as u16;
    let types = IgnoreError::NumberStoredAsText;
    s.ignore_error_range(0, 0, r - 1, last, types)?;
    Ok(())
}

/// A cell of a simple list.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Text(String),
    Number(f64),
}

impl From<String> for Item {
    fn from(s: String) -> Item {
        Item::Text(s)
    }
}

impl From<&str> for Item {
    fn from(s: &str) -> Item {
        Item::Text(s.into())
    }
}

/// Writes a simple list: as CSV if the name ends in .csv, else for Excel.
pub fn save_list(path: &Path, titles: &[&str], rows: &[Vec<Item>]) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("cannot write {}: {e}", path.display());
    if is_csv(path) {
        let mut out = String::from("\u{feff}");
        let titles: Vec<_> = titles.iter().map(|t| quoted(t)).collect();
        out += &(titles.join(",") + "\r\n");
        for r in rows {
            let cells: Vec<Cow<str>> = r
                .iter()
                .map(|c| match c {
                    Item::Text(s) => quoted(s),
                    Item::Number(n) => Cow::Owned(exact(*n).to_string()),
                })
                .collect();
            out += &(cells.join(",") + "\r\n");
        }
        return std::fs::write(path, out).map_err(|e| failed(&e));
    }
    if rows.len() >= EXCEL_ROWS {
        return Err(failed(&format!(
            "an Excel sheet holds {} rows at most. Save it as CSV",
            EXCEL_ROWS - 1
        )));
    }
    let run = || -> Result<(), rust_xlsxwriter::XlsxError> {
        let mut book = Workbook::new();
        let s = book.add_worksheet();
        let bold = Format::new()
            .set_bold()
            .set_border_bottom(FormatBorder::Thin);
        let mut width: Vec<usize> = titles.iter().map(|t| t.chars().count()).collect();
        for (k, t) in titles.iter().enumerate() {
            s.write_string_with_format(0, k as u16, *t, &bold)?;
        }
        for (r, row) in (1..).zip(rows) {
            for (k, c) in row.iter().enumerate() {
                match c {
                    Item::Text(t) => {
                        let t: String = t.chars().take(EXCEL_TEXT).collect();
                        width[k] = width[k].max(t.chars().count());
                        s.write_string(r, k as u16, t)?;
                    }
                    Item::Number(n) if n.is_finite() => {
                        s.write_number(r, k as u16, exact(*n))?;
                    }
                    Item::Number(_) => {}
                }
            }
        }
        for (k, w) in width.iter().enumerate() {
            s.set_column_width(k as u16, (*w as f64 + 3.0).clamp(9.0, 60.0))?;
        }
        let last = (rows.len() as u32, titles.len() as u16 - 1);
        s.set_freeze_panes(1, 0)?;
        s.autofilter(0, 0, last.0, last.1)?;
        s.ignore_error_range(0, 0, last.0, last.1, IgnoreError::NumberStoredAsText)?;
        book.save(path)
    };
    run().map_err(|e| failed(&e))
}

fn quoted(s: &str) -> Cow<'_, str> {
    if s.contains([',', ';', '\t', '"', '\n', '\r']) {
        Cow::Owned(format!("\"{}\"", s.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(s)
    }
}

fn write_csv(m: &Model, t: &Table, path: &Path) -> Result<(), String> {
    let run = || -> std::io::Result<()> {
        let mut w = std::io::BufWriter::new(std::fs::File::create(path)?);
        // (The mark tells Excel that this is UTF-8.)
        write!(w, "\u{feff}")?;
        let id = !t.has_id();
        let titles: Vec<String> = t.columns.iter().map(|c| c.0.title()).collect();
        let titles = titles.iter().map(|s| s.as_str()).chain(id.then_some(ID));
        let titles: Vec<_> = titles.map(quoted).collect();
        write!(w, "{}\r\n", titles.join(","))?;
        for &p in t.rows() {
            for (k, (_, cells)) in t.columns.iter().enumerate() {
                if k > 0 {
                    write!(w, ",")?;
                }
                match cells.number(p) {
                    Some(n) => write!(w, "{}", exact(n))?,
                    None => write!(w, "{}", quoted(cells.text(p)))?,
                }
            }
            if id {
                if !t.columns.is_empty() {
                    write!(w, ",")?;
                }
                write!(w, "{}", m.products[p as usize].guid)?;
            }
            write!(w, "\r\n")?;
        }
        w.flush()
    };
    run().map_err(|e| format!("cannot write {}: {e}", path.display()))
}

// ----- reading -------------------------------------------------------------------------------

/// A table from a file: titles and rows, from the row with the title "GlobalId" on.
#[derive(Debug, Clone, PartialEq)]
pub struct Sheet {
    pub titles: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// The column with the GlobalIds.
    id: usize,
}

/// Reads an Excel, OpenDocument or CSV file.
pub fn read(path: &Path) -> Result<Sheet, String> {
    let e = |e: &dyn std::fmt::Display| format!("cannot read {}: {e}", path.display());
    let missing = || e(&"there is no column with the title GlobalId");
    if is_csv(path) {
        let bytes = std::fs::read(path).map_err(|x| e(&x))?;
        return sheet_of(csv_rows(&text_of(&bytes))).ok_or_else(missing);
    }
    use calamine::{Data, Reader};
    let mut book = calamine::open_workbook_auto(path).map_err(|x| e(&x))?;
    for name in book.sheet_names() {
        let range = book.worksheet_range(&name).map_err(|x| e(&x))?;
        let cell = |c: &Data| match c {
            Data::Empty | Data::Error(_) => String::new(),
            Data::String(s) => s.clone(),
            Data::Float(f) => format!("{f}"),
            Data::Int(i) => i.to_string(),
            Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            Data::DateTime(d) => {
                let (y, mo, d, h, mi, s, _) = d.to_ymd_hms_milli();
                if (h, mi, s) == (0, 0, 0) {
                    format!("{y:04}-{mo:02}-{d:02}")
                } else {
                    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")
                }
            }
            Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        };
        let rows = range.rows().map(|r| r.iter().map(cell).collect());
        if let Some(s) = sheet_of(rows.collect()) {
            return Ok(s);
        }
    }
    Err(missing())
}

fn sheet_of(mut rows: Vec<Vec<String>>) -> Option<Sheet> {
    let is_id = |s: &String| s.trim().eq_ignore_ascii_case(ID);
    let at = rows.iter().take(50).position(|r| r.iter().any(is_id))?;
    let mut rows = rows.split_off(at);
    let titles = rows.remove(0);
    let id = titles.iter().position(is_id)?;
    Some(Sheet { titles, rows, id })
}

/// UTF-8, UTF-16 or else the Western European encoding of older programs.
fn text_of(b: &[u8]) -> String {
    let wide = |f: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    if b.starts_with(&[0xff, 0xfe]) {
        return wide(u16::from_le_bytes);
    }
    if b.starts_with(&[0xfe, 0xff]) {
        return wide(u16::from_be_bytes);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
        Err(_) => {
            // Windows-1252: like Latin-1 but for 0x80 to 0x9f.
            const HIGH: [char; 32] = [
                '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}',
                'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›',
                'œ', '\u{9d}', 'ž', 'Ÿ',
            ];
            let of = |&c: &u8| match c {
                0x80..=0x9f => HIGH[c as usize - 0x80],
                c => c as char,
            };
            b.iter().map(of).collect()
        }
    }
}

fn csv_rows(s: &str) -> Vec<Vec<String>> {
    // Excel separates with semicolons where the comma is the decimal sign.
    let head = s.lines().find(|l| l.contains(ID)).unwrap_or_default();
    let count = |c: char| head.matches(c).count();
    let by = [',', ';', '\t']
        .into_iter()
        .max_by_key(|&c| (count(c), c == ','));
    let by = by.unwrap_or(',');
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            c if quoted => cell.push(c),
            '"' if cell.is_empty() => quoted = true,
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c if c == by => row.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

// ----- changing the model --------------------------------------------------------------------

/// What a column of the file changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    pub title: String,
    /// Elements that get another value.
    pub changed: usize,
    /// Elements that get the property.
    pub added: usize,
    pub emptied: usize,
    /// Cells that cannot be used.
    pub skipped: usize,
    /// Why cells or the whole column are left out.
    pub note: String,
    /// An example: GlobalId, old and new value.
    pub example: Option<[String; 3]>,
}

#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub edits: Vec<Edit>,
    pub columns: Vec<Change>,
    /// Rows of the file whose element was found.
    pub rows: usize,
    /// Rows with a GlobalId that is not in the model (or deleted).
    pub unknown: usize,
    /// Rows left out because their GlobalId occurs more than once, there or in the model.
    pub repeated: usize,
    /// Elements that change.
    pub elements: usize,
}

/// A text that is plainly a number (not "007" or "+3").
fn number(s: &str) -> Option<f64> {
    let plain = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+');
    let digits = s.trim_start_matches('-');
    let zeros = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
    let s = (!zeros && s.chars().all(plain) && !s.starts_with('+')).then_some(s)?;
    s.parse().ok()
}

/// The same value, however it is written?
fn same(old: &str, new: &str) -> bool {
    let (old, new) = (old.trim(), new.trim());
    if old == new {
        return true;
    }
    if let (Some(a), Some(b)) = (number(old), number(new)) {
        return (a - b).abs() <= 1e-9 * a.abs().max(b.abs());
    }
    // Excel writes TRUE and FALSE where the model has T and F.
    let word = |s: &str| match s.to_ascii_uppercase().as_str() {
        "TRUE" => Some("T"),
        "FALSE" => Some("F"),
        _ => None,
    };
    match (word(old), word(new)) {
        (Some(a), Some(b)) => a == b,
        (None, Some(b)) => old == b,
        _ => false,
    }
}

/// The kind of property (see [`NewProp::parse`]) that `p` is.
fn kind_of(m: &Model, p: &Prop) -> Option<String> {
    if p.rec == crate::model::NONE {
        return None;
    }
    let t = m.type_name(p.rec);
    if let Some(q) = t.strip_prefix("IFCQUANTITY") {
        let (first, rest) = q.split_at_checked(1)?;
        return Some(format!("#{first}{}", rest.to_ascii_lowercase()));
    }
    if let Some(l) = props::choices(m, p.rec) {
        return Some(format!("={}", l.join("|")));
    }
    match props::single_value(m, p.rec)? {
        Value::Typed(t, _) => Some(t),
        _ => None,
    }
}

/// What to do with one cell.
enum Cell {
    Attr(String),
    /// Property set and name as in the model.
    Set(String, String),
    Add(String, String),
    Skip(String),
}

/// Compares the table with the model as it is after `edits` and makes the edits that bring it
/// to the values of the table. `gone`: records that are deleted. `clear`: an empty cell removes
/// the value (else it means nothing).
pub fn changes(
    m: &Model,
    sheet: &Sheet,
    edits: &[Edit],
    gone: &(dyn Fn(u32) -> bool + Sync),
    clear: bool,
) -> Changes {
    let mut out = Changes::default();
    let mut product: FxHashMap<&str, Option<u32>> = FxHashMap::default();
    for (i, p) in (0..).zip(&m.products) {
        let e = product.entry(&p.guid);
        e.and_modify(|x| *x = None).or_insert(Some(i));
    }
    let id = |r: &Vec<String>| r.get(sheet.id).map_or("", |s| s.trim()).to_string();
    let mut times: FxHashMap<String, usize> = FxHashMap::default();
    for r in &sheet.rows {
        *times.entry(id(r)).or_default() += 1;
    }
    // Rows and their products.
    let mut rows: Vec<(&Vec<String>, u32)> = Vec::new();
    for r in &sheet.rows {
        let g = id(r);
        if g.is_empty() {
            continue;
        }
        match product.get(&*g) {
            Some(Some(p)) if !gone(m.products[*p as usize].rec) => {
                if times[&g] > 1 {
                    out.repeated += 1;
                } else {
                    rows.push((r, *p));
                }
            }
            Some(None) => out.repeated += 1,
            _ => out.unknown += 1,
        }
    }
    out.rows = rows.len();
    let mut touched: FxHashSet<u32> = FxHashSet::default();
    let mut done: Vec<Column> = Vec::new();
    for (k, title) in sheet.titles.iter().enumerate() {
        let title = title.trim();
        let column = Column::parse(title);
        if k == sheet.id || title.is_empty() || done.contains(&column) {
            continue;
        }
        done.push(column.clone());
        let mut c = Change {
            title: title.to_string(),
            ..Default::default()
        };
        let Column::Data(field) = &column else {
            continue;
        };
        let writable = match field {
            Field::Attr(a) => {
                let text = ["Name", "Tag", "ObjectType", "Description", "LongName"];
                text.contains(&&**a)
            }
            Field::Prop { .. } => true,
            _ => false,
        };
        if !writable {
            continue;
        }
        let now = query::values(m, field, edits);
        let text = |p: u32| {
            let i = now.of[p as usize] as usize;
            now.texts.get(i).map_or("", |s| s.as_str())
        };
        let numeric = crate::table::holds_numbers(m, field);
        let is = |old: &str, new: &str| {
            // (A decimal comma, where the model has a number.)
            same(old, new) || numeric && new.contains(',') && same(old, &new.replace(',', "."))
        };
        let different: Vec<(u32, &str)> = rows
            .par_iter()
            .filter_map(|&(r, p)| {
                let new = r.get(k).map_or("", |s| s.trim());
                let empty = new.is_empty() && !clear;
                (!empty && !is(text(p), new)).then_some((p, new))
            })
            .collect();
        if different.is_empty() {
            continue;
        }
        // The value type for elements that don't have the property.
        let mut kind = "IfcLabel".to_string();
        if let Field::Prop { pset, name } = field {
            let of = now.of.iter().position(|&v| v != query::NO_VALUE);
            let in_file = of.and_then(|p| {
                let sets = m.property_sets(m.products[p].rec);
                let fits = |n: &str| pset.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(n));
                let mut props = sets.iter().filter(|s| fits(&s.name)).flat_map(|s| &s.props);
                let p = props.find(|p| p.name.eq_ignore_ascii_case(name))?;
                kind_of(m, p)
            });
            let standard = pset
                .as_ref()
                .and_then(|s| crate::templates::kind_of(m, s, name));
            let mut cells = different.iter().filter(|d| !d.1.is_empty());
            kind = match in_file.or(standard.map(String::from)) {
                Some(k) => k,
                None if cells.all(|d| number(d.1).is_some()) => "IfcReal".into(),
                None => kind,
            };
        }
        let decide = |&(p, new): &(u32, &str)| -> Cell {
            let rec = m.products[p as usize].rec;
            let (pset, name) = match field {
                Field::Attr(a) => {
                    return match m.attr_index(rec, a) {
                        Some(_) => Cell::Attr(a.clone()),
                        None => Cell::Skip(format!("no {a} there")),
                    }
                }
                Field::Prop { pset, name } => (pset, name),
                _ => return Cell::Skip(String::new()),
            };
            let sets = m.property_sets(rec);
            let mut found = sets
                .iter()
                .filter(|s| {
                    pset.as_ref()
                        .is_none_or(|n| n.eq_ignore_ascii_case(&s.name))
                })
                .flat_map(|s| s.props.iter().map(move |p| (s, p)))
                .filter(|(_, p)| p.name.eq_ignore_ascii_case(name))
                .collect::<Vec<_>>();
            // Of several, the one whose value is shown.
            found.sort_by_key(|(_, p)| p.value.trim() != text(m.product_of[&rec]));
            if let Some((s, p)) = found.first() {
                let Some(old) = props::single_value(m, p.rec) else {
                    return Cell::Skip("it holds several values".into());
                };
                if !new.is_empty() {
                    if let Err(e) = props::convert(&old, None, new) {
                        return Cell::Skip(e);
                    }
                }
                return Cell::Set(s.name.clone(), p.name.clone());
            }
            let Some(pset) = pset else {
                return Cell::Skip(
                    "not every element has it (title it Set.Property to add it)".into(),
                );
            };
            if new.is_empty() {
                return Cell::Set(pset.clone(), name.clone());
            }
            match NewProp::parse(&kind, new) {
                Ok(_) => Cell::Add(pset.clone(), name.clone()),
                Err(e) => Cell::Skip(e),
            }
        };
        let cells: Vec<Cell> = different.par_iter().map(decide).collect();
        // One edit for each different value.
        let mut order: Vec<(bool, String, String, &str)> = Vec::new();
        let mut of: FxHashMap<(bool, String, String, &str), Vec<u32>> = FxHashMap::default();
        for (&(p, new), cell) in different.iter().zip(cells) {
            let key = match cell {
                Cell::Attr(a) => (false, String::new(), a, new),
                Cell::Set(s, n) => (false, s, n, new),
                Cell::Add(s, n) => (true, s, n, new),
                Cell::Skip(why) => {
                    c.skipped += 1;
                    if c.note.is_empty() {
                        c.note = why;
                    }
                    continue;
                }
            };
            match (key.0, new.is_empty()) {
                (true, _) => c.added += 1,
                (_, true) => c.emptied += 1,
                _ => c.changed += 1,
            }
            if c.example.is_none() {
                let guid = m.products[p as usize].guid.to_string();
                c.example = Some([guid, text(p).to_string(), new.to_string()]);
            }
            touched.insert(p);
            let l = of.entry(key.clone()).or_insert_with(|| {
                order.push(key);
                Vec::new()
            });
            l.push(m.products[p as usize].rec);
        }
        for key in order {
            let mut targets = of.remove(&key).unwrap_or_default();
            targets.sort_unstable();
            let (add, pset, name, new) = key;
            let value = (!new.is_empty()).then_some(new);
            out.edits.push(match field {
                Field::Attr(_) => Edit::SetAttr {
                    targets,
                    attr: name,
                    value: value.map_or(Value::Null, Value::string),
                },
                _ if add => match NewProp::parse(&kind, new) {
                    Ok(v) => Edit::add_prop(targets, &pset, &name, v),
                    Err(_) => continue,
                },
                _ => Edit::set_prop(m, targets, &pset, &name, value),
            });
        }
        out.columns.push(c);
    }
    out.elements = touched.len();
    out
}
