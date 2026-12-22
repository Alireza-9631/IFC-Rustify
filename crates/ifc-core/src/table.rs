//! A table of elements: columns of data or calculated quantities, in groups with totals.

use crate::edit::Edit;
use crate::model::Model;
use crate::props::single_value;
use crate::quantity::Quantity;
use crate::query::{self, Field, NO_VALUE};
use crate::step::Value;
use rayon::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Measure {
    Length,
    Area,
    Volume,
    Weight,
}

impl Measure {
    pub const ALL: [Measure; 4] = [
        Measure::Length,
        Measure::Area,
        Measure::Volume,
        Measure::Weight,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Measure::Length => "3D length",
            Measure::Area => "3D area",
            Measure::Volume => "3D volume",
            Measure::Weight => "3D weight",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Measure::Length => "m",
            Measure::Area => "m²",
            Measure::Volume => "m³",
            Measure::Weight => "kg",
        }
    }

    pub fn of(self, q: &Quantity) -> f64 {
        match self {
            Measure::Length => q.length,
            Measure::Area => q.area,
            Measure::Volume => q.volume,
            Measure::Weight => q.weight,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Column {
    Data(Field),
    /// Calculated from the 3D shape.
    Shape(Measure),
}

impl Column {
    /// An attribute or property as in [`Field::parse`], or e.g. `3D weight` (a unit may follow).
    pub fn parse(s: &str) -> Column {
        let low = s.trim().to_lowercase();
        let shape = Measure::ALL.into_iter().find(|m| {
            let rest = low.strip_prefix(&m.name().to_lowercase());
            rest.is_some_and(|r| r.is_empty() || r.starts_with(" ("))
        });
        shape.map_or_else(|| Column::Data(Field::parse(s)), Column::Shape)
    }

    /// The title of the column; [`Column::parse`] understands it.
    pub fn title(&self) -> String {
        match self {
            Column::Data(f) => f.text(),
            Column::Shape(m) => format!("{} ({})", m.name(), m.unit()),
        }
    }
}

/// A number for reading: `digits` decimals, or more if it is small.
pub fn number_text(v: f64, digits: usize) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let small = if v == 0.0 { 0.0 } else { -v.abs().log10() };
    let digits = digits.max((small.floor() + 3.0).clamp(0.0, 9.0) as usize);
    let s = format!("{v:.digits$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// The values of a column, per product.
pub struct Cells {
    /// The different values, sorted.
    pub texts: Vec<String>,
    /// Index in `texts`, or [`NO_VALUE`].
    pub of: Vec<u32>,
    /// NaN: not a number. Empty if the column does not hold numbers.
    pub numbers: Vec<f64>,
}

impl Cells {
    pub fn text(&self, product: u32) -> &str {
        let i = self.of[product as usize];
        self.texts.get(i as usize).map_or("", |s| s)
    }

    pub fn number(&self, product: u32) -> Option<f64> {
        let n = self.numbers.get(product as usize).copied();
        n.filter(|n| !n.is_nan())
    }

    /// Numbers that can be added up?
    pub fn adds_up(&self) -> bool {
        !self.numbers.is_empty()
    }
}

/// Does the file hold numbers under this name (and not texts that look like numbers)?
pub(crate) fn holds_numbers(m: &Model, field: &Field) -> bool {
    let Field::Prop { name, .. } = field else {
        return false;
    };
    fn number(v: &Value) -> Option<bool> {
        match v {
            Value::Typed(_, v) => number(v),
            Value::Null => None,
            v => Some(matches!(v, Value::Int(_) | Value::Real(_))),
        }
    }
    let first = (0..m.len() as u32).into_par_iter().find_map_first(|i| {
        let t = m.type_name(i);
        let fits = t.starts_with("IFCPROPERTY") || t.starts_with("IFCQUANTITY");
        if !fits || !query::first_string_is(m, i, name) {
            return None;
        }
        number(&single_value(m, i)?)
    });
    first.unwrap_or(false)
}

/// `quantities`: per product, for the calculated columns (without them these stay empty).
pub fn cells(m: &Model, c: &Column, edits: &[Edit], quantities: &[Quantity]) -> Cells {
    match c {
        Column::Data(f) => {
            let v = query::values(m, f, edits);
            let mut numbers = Vec::new();
            if holds_numbers(m, f) {
                let of_text: Vec<f64> = v
                    .texts
                    .iter()
                    .map(|t| t.parse().unwrap_or(f64::NAN))
                    .collect();
                let number = |&i: &u32| of_text.get(i as usize).copied().unwrap_or(f64::NAN);
                numbers = v.of.iter().map(number).collect();
            }
            Cells {
                texts: v.texts,
                of: v.of,
                numbers,
            }
        }
        Column::Shape(s) => {
            let mut numbers: Vec<f64> = quantities.iter().map(|q| s.of(q)).collect();
            numbers.resize(m.products.len(), f64::NAN);
            let digits = if *s == Measure::Weight { 2 } else { 3 };
            let texts = numbers.par_iter();
            let texts = texts.map(|&n| (!n.is_nan()).then(|| number_text(n, digits)));
            let v = query::sort_values(texts.collect());
            Cells {
                texts: v.texts,
                of: v.of,
                numbers,
            }
        }
    }
}

/// Elements with the same values.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// 0 for the outermost.
    pub level: usize,
    pub name: String,
    /// Its elements in [`Groups::order`].
    pub from: usize,
    pub to: usize,
    /// Index of the next group that is not inside this one.
    pub next: usize,
    /// Per column: the sum, and how many elements have a number. None if it does not add up.
    pub sums: Vec<Option<(f64, usize)>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Groups {
    /// Products, sorted by group.
    pub order: Vec<u32>,
    /// Each group is followed by those inside it.
    pub groups: Vec<Group>,
}

pub fn sums(products: &[u32], columns: &[&Cells]) -> Vec<Option<(f64, usize)>> {
    let sum = |c: &&Cells| {
        c.adds_up().then(|| {
            let numbers = products.iter().filter_map(|&p| c.number(p));
            numbers.fold((0.0, 0), |(s, n), x| (s + x, n + 1))
        })
    };
    columns.iter().map(sum).collect()
}

/// Groups `products` by the values of `by`, outermost first, with sums of `columns`.
pub fn group(products: &[u32], by: &[&Cells], columns: &[&Cells]) -> Groups {
    let mut order = products.to_vec();
    let key = |p: u32, c: &Cells| c.of[p as usize];
    // (Elements without a value come last: NO_VALUE is the largest number.)
    order.par_sort_by(|&a, &b| {
        let mut of = by.iter().map(|c| key(a, c).cmp(&key(b, c)));
        of.find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut groups: Vec<Group> = Vec::new();
    // The open group of each level.
    let mut open: Vec<usize> = Vec::new();
    for i in 0..=order.len() {
        let changed = if i == 0 || i == order.len() {
            0
        } else {
            let differs = |c: &&Cells| key(order[i], c) != key(order[i - 1], c);
            by.iter().position(differs).unwrap_or(by.len())
        };
        let next = groups.len();
        for g in open.drain(changed.min(open.len())..) {
            groups[g].to = i;
            groups[g].next = next;
        }
        if i == order.len() {
            break;
        }
        for (level, c) in by.iter().enumerate().skip(changed) {
            let k = key(order[i], c);
            open.push(groups.len());
            groups.push(Group {
                level,
                name: if k == NO_VALUE {
                    "(no value)".into()
                } else {
                    c.texts[k as usize].clone()
                },
                from: i,
                to: i,
                next: 0,
                sums: Vec::new(),
            });
        }
    }
    groups
        .par_iter_mut()
        .for_each(|g| g.sums = sums(&order[g.from..g.to], columns));
    Groups { order, groups }
}
