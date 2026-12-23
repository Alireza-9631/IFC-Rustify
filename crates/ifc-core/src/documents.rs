//! Documents that belong to elements: files and web pages (`IfcRelAssociatesDocument`).

use crate::edit::{Edit, SavePlan};
use crate::model::{flags, Model};
use crate::schedule::{reference, related, Writer};
use crate::step::Value;
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Document {
    /// The record, if it is in the file.
    pub rec: Option<u32>,
    pub name: String,
    /// A web address, or the path of a file, as it is written in the model.
    pub location: String,
    /// Product indices, sorted.
    pub elements: Arc<Vec<u32>>,
}

/// Where a document is.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    Web(String),
    File(PathBuf),
}

fn text(m: &Model, r: u32, attr: &str) -> Option<String> {
    let t = m.attr(r, attr)?.as_str()?;
    (!t.trim().is_empty()).then_some(t)
}

/// The records that link the document to something.
fn relations(m: &Model, doc: u32) -> Vec<u32> {
    let mut rels = m.referrers(doc).to_vec();
    rels.sort_unstable();
    rels.dedup();
    rels.retain(|&r| {
        m.type_name(r) == "IFCRELASSOCIATESDOCUMENT"
            && reference(m, r, "RelatingDocument") == Some(doc)
    });
    rels
}

/// The document that a record stands for, and the record that says where it is.
fn place_of(m: &Model, r: u32) -> Option<u32> {
    if text(m, r, "Location").is_some() {
        return Some(r);
    }
    let there = |r: &u32| text(m, *r, "Location").is_some();
    let to = reference(m, r, "ReferencedDocument").filter(there);
    to.or_else(|| {
        // Older files list the places in the description of the document.
        let Some(Value::List(l)) = m.attr(r, "DocumentReferences") else {
            return None;
        };
        let refs = l.iter().filter_map(|v| m.idx_of(v.as_ref_id()?));
        refs.into_iter().find(there)
    })
}

/// The documents in a file that belong to something, in the order of the file.
pub fn read(m: &Model) -> Vec<Document> {
    let is = |t: &String| t == "IFCDOCUMENTREFERENCE" || t == "IFCDOCUMENTINFORMATION";
    let kinds: Vec<bool> = m.type_names.iter().map(is).collect();
    if !kinds.contains(&true) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for r in (0..m.len() as u32).filter(|&r| kinds[m.recs[r as usize].ty as usize]) {
        let rels = relations(m, r);
        if rels.is_empty() {
            continue;
        }
        let all = rels.into_iter().flat_map(|rel| related(m, rel));
        let mut list: Vec<u32> = all.filter_map(|e| m.product_of.get(&e).copied()).collect();
        list.sort_unstable();
        list.dedup();
        let info = reference(m, r, "ReferencedDocument");
        let place = place_of(m, r).and_then(|p| text(m, p, "Location"));
        let names = ["Name", "Identification", "ItemReference", "DocumentId"];
        let both = [Some(r), info];
        let mut names = both
            .iter()
            .flatten()
            .flat_map(|&r| names.iter().filter_map(move |n| text(m, r, n)));
        let location = place.unwrap_or_default();
        let name = names.next().unwrap_or_else(|| file_name(&location));
        out.push(Document {
            rec: Some(r),
            name,
            location,
            elements: Arc::new(list),
        });
    }
    out
}

/// The documents after some edits, if they change them.
pub fn edited(edits: &[Edit]) -> Option<Arc<Vec<Document>>> {
    edits.iter().rev().find_map(|e| match e {
        Edit::Documents(d) => Some(d.clone()),
        _ => None,
    })
}

/// The documents with `edits` applied.
pub fn current(m: &Model, edits: &[Edit]) -> Arc<Vec<Document>> {
    edited(edits).unwrap_or_else(|| Arc::new(read(m)))
}

/// Can this product have a document?
pub fn can_have(m: &Model, p: u32) -> bool {
    // (The project may, since IFC4 only.)
    m.flags(m.products[p as usize].rec) & flags::PROJECT == 0
}

impl Document {
    pub fn new(name: &str, location: &str) -> Document {
        Document {
            rec: None,
            name: name.trim().into(),
            location: location.trim().into(),
            elements: Default::default(),
        }
    }

    pub fn has(&self, p: u32) -> bool {
        self.elements.binary_search(&p).is_ok()
    }

    /// Links products or unlinks them. How many that changes.
    pub fn change(&mut self, m: &Model, products: &[u32], add: bool) -> usize {
        let before = self.elements.len();
        let mut list = self.elements.to_vec();
        if add {
            list.extend(products.iter().filter(|&&p| can_have(m, p)));
            list.sort_unstable();
            list.dedup();
        } else {
            let gone: FxHashSet<u32> = products.iter().copied().collect();
            list.retain(|p| !gone.contains(p));
        }
        self.elements = Arc::new(list);
        self.elements.len().abs_diff(before)
    }
}

/// The names of the documents of each product.
pub(crate) fn names(m: &Model, edits: &[Edit]) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = vec![None; m.products.len()];
    for d in current(m, edits).iter() {
        for &p in d.elements.iter() {
            match &mut out[p as usize] {
                Some(t) => {
                    *t += ", ";
                    *t += &d.name;
                }
                none => *none = Some(d.name.clone()),
            }
        }
    }
    out
}

/// The last part of a path or address.
pub fn file_name(location: &str) -> String {
    let t = location.trim_end_matches(['/', '\\']);
    decode(t.rsplit(['/', '\\']).next().unwrap_or(t))
}

/// Does this say what kind of address it is (`https:`)? Not the drive of a path.
fn scheme(s: &str) -> Option<&str> {
    let (a, _) = s.split_once(':')?;
    let mut c = a.chars();
    let ok = a.len() > 1
        && c.next().is_some_and(|c| c.is_ascii_alphabetic())
        && c.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    ok.then_some(a)
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut k) = (Vec::with_capacity(b.len()), 0);
    while k < b.len() {
        let hex = b.get(k + 1..k + 3).filter(|_| b[k] == b'%');
        let hex = hex.filter(|h| h.iter().all(|c| c.is_ascii_hexdigit()));
        let hex = hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(b[k]));
        k += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| s.into())
}

/// How to write the path of a file in this model. Files next to the model, or in a folder there,
/// are written from there on, so that they are found after moving all of them together.
pub fn location_of(m: &Model, file: &Path) -> String {
    let near = m.path.parent().filter(|d| !d.as_os_str().is_empty());
    let near = near.and_then(|d| file.strip_prefix(d).ok());
    let path = near.unwrap_or(file).to_string_lossy().replace('\\', "/");
    if m.schema.name == "IFC2X3" {
        return path;
    }
    // Since IFC4 it is an address.
    let mut out = String::new();
    for c in path.chars() {
        match c {
            ' ' | '%' | '#' | '?' | '"' | '<' | '>' | '[' | ']' | '{' | '}' | '|' | '^' | '`' => {
                out += &format!("%{:02X}", c as u32)
            }
            c => out.push(c),
        }
    }
    match (near.is_some(), out.starts_with("//")) {
        (true, _) => out,
        (_, true) => format!("file:{out}"),
        _ if out.starts_with('/') => format!("file://{out}"),
        _ => format!("file:///{out}"),
    }
}

/// Where a location of this model leads to.
pub fn place(m: &Model, location: &str) -> Option<Place> {
    let t = location.trim();
    if t.is_empty() {
        return None;
    }
    let path = match scheme(t).map(str::to_ascii_lowercase).as_deref() {
        Some("http" | "https" | "mailto") => return Some(Place::Web(t.into())),
        Some("file") => {
            let t = &t[5..];
            let local = t.strip_prefix("//localhost/").map(|t| format!("/{t}"));
            let t = local.unwrap_or_else(|| match t.strip_prefix("///") {
                Some(t) => format!("/{t}"),
                None => t.into(),
            });
            let t = decode(&t);
            // `/C:/Plans` is a path on a drive.
            match t.as_bytes() {
                [b'/', d, b':', ..] if d.is_ascii_alphabetic() => t[1..].to_string(),
                _ => t,
            }
        }
        // Something that only another program knows.
        Some(_) => return None,
        None if t.to_ascii_lowercase().starts_with("www.") => {
            return Some(Place::Web(format!("https://{t}")))
        }
        None => match m.schema.name {
            // (Many programs write plain paths all the same; a % is rare in them.)
            "IFC2X3" => t.into(),
            _ => decode(t),
        },
    };
    let path = PathBuf::from(match cfg!(windows) {
        true => path.replace('/', "\\"),
        false => path.replace('\\', "/"),
    });
    let first = path.components().next();
    let whole = matches!(first, Some(Component::Prefix(_) | Component::RootDir));
    Some(Place::File(match m.path.parent() {
        Some(dir) if !whole => dir.join(path),
        _ => path,
    }))
}

/// Files that start something instead of showing something.
pub fn is_program(path: &Path) -> bool {
    const SHOWN: &[&str] = &[
        "pdf", "txt", "csv", "md", "rtf", "doc", "docx", "odt", "xls", "xlsx", "ods", "ppt",
        "pptx", "odp", "jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "svg",
        "mp4", "mov", "avi", "mkv", "mp3", "wav", "m4a", "dwg", "dxf", "dgn", "dwf", "dwfx", "ifc",
        "ifczip", "ifcxml", "bcf", "bcfzip", "ids", "nc", "nc1", "step", "stp", "iges", "igs",
        "stl", "skp", "rvt", "nwd", "nwc", "zip", "7z", "xml", "json", "eml", "msg", "las", "laz",
        "e57",
    ];
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase());
    !ext.is_some_and(|e| SHOWN.contains(&e.as_str()))
}

/// The records of documents that are gone after the edits.
pub(crate) fn removed(m: &Model, edits: &[Edit]) -> Vec<u32> {
    let Some(new) = edited(edits) else {
        return Vec::new();
    };
    let keep: FxHashSet<u32> = new.iter().filter_map(|d| d.rec).collect();
    let old = read(m).into_iter().filter_map(|d| d.rec);
    old.filter(|r| !keep.contains(r)).collect()
}

pub(crate) fn apply(m: &Model, edits: &[Edit], plan: &mut SavePlan) -> Result<(), String> {
    let Some(new) = edited(edits) else {
        return Ok(());
    };
    let before: FxHashMap<Option<u32>, Document> =
        read(m).into_iter().map(|d| (d.rec, d)).collect();
    let mut w = Writer::new(m, plan);
    let rec = |p: u32| m.products[p as usize].rec;
    let none = Document::new("", "");
    for d in new.iter() {
        let old = d.rec.and_then(|_| before.get(&d.rec));
        if old == Some(d) {
            continue;
        }
        let old = old.unwrap_or(&none);
        let list = d.elements.iter().filter(|&&p| !old.has(p));
        let list = list.map(|&p| rec(p)).filter(|&r| !w.is_deleted(r));
        let mut list: Vec<Value> = list.map(|r| Value::Ref(m.id(r))).collect();
        let id = match d.rec {
            Some(r) => {
                if old.name != d.name {
                    w.set(r, "Name", Value::string(&d.name))?;
                }
                if old.location != d.location {
                    let at = place_of(m, r).unwrap_or(r);
                    w.set(at, "Location", Value::string(&d.location))?;
                }
                m.id(r)
            }
            // Nothing is left that it belongs to.
            None if list.is_empty() => continue,
            None => {
                let attrs = vec![
                    ("Location", Value::string(&d.location)),
                    ("Name", Value::string(&d.name)),
                ];
                w.put(None, "IfcDocumentReference", attrs)
            }
        };
        let out = old.elements.iter().filter(|&&p| !d.has(p));
        let out: FxHashSet<u64> = out.map(|&p| m.id(rec(p))).collect();
        for r in d.rec.map_or(Vec::new(), |r| relations(m, r)) {
            if w.is_deleted(r) {
                continue;
            }
            let mut p = w.params(r)?;
            let k = m.attr_index(r, "RelatedObjects");
            let Some(Value::List(l)) = k.and_then(|k| p.get_mut(k)) else {
                continue;
            };
            let n = l.len();
            l.retain(|v| v.as_ref_id().is_none_or(|id| !out.contains(&id)));
            if !list.is_empty() && !l.is_empty() {
                l.append(&mut list);
            } else if n == l.len() {
                continue;
            }
            if l.is_empty() {
                w.delete(r);
            } else {
                w.patch(r, p);
            }
        }
        if !list.is_empty() {
            let attrs = vec![
                ("Name", Value::string(&d.name)),
                ("RelatedObjects", Value::List(list)),
                ("RelatingDocument", Value::Ref(id)),
            ];
            w.put(None, "IfcRelAssociatesDocument", attrs);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(schema: &str) -> Model {
        let t = format!(
            "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('','',(''),(''),'','','');\n\
             FILE_SCHEMA(('{schema}'));\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n"
        );
        let mut m = Model::from_bytes(t.into_bytes()).unwrap();
        m.path = "/work/site/model.ifc".into();
        m
    }

    #[test]
    fn places() {
        let (old, new) = (model("IFC2X3"), model("IFC4"));
        let file = |s: &str| Some(Place::File(s.into()));
        let near = Path::new("/work/site/Plans 1/é 50%.pdf");
        let far = Path::new("/data/a b.pdf");
        for m in [&old, &new] {
            for p in [near, far] {
                assert_eq!(place(m, &location_of(m, p)), Some(Place::File(p.into())));
            }
            assert_eq!(place(m, "docs\\x.pdf"), file("/work/site/docs/x.pdf"));
            assert_eq!(place(m, "file:///data/a%20b.pdf"), file("/data/a b.pdf"));
            let web = "https://a.example/b?c=1";
            assert_eq!(place(m, web), Some(Place::Web(web.into())));
            let web = Some(Place::Web("https://www.a.example".into()));
            assert_eq!(place(m, "www.a.example"), web);
            assert_eq!(place(m, "javascript:alert(1)"), None);
            assert_eq!(place(m, "ms-settings:x"), None);
            assert_eq!(place(m, " "), None);
        }
        assert_eq!(location_of(&old, near), "Plans 1/é 50%.pdf");
        assert_eq!(location_of(&new, near), "Plans%201/é%2050%25.pdf");
        assert_eq!(location_of(&new, far), "file:///data/a%20b.pdf");
        assert_eq!(file_name("https://a.example/x%20y.pdf"), "x y.pdf");
        assert_eq!(file_name("C:\\a\\b.pdf"), "b.pdf");
        assert_eq!(scheme("C:/a"), None);
    }

    #[test]
    fn programs() {
        for (p, yes) in [
            ("a.PDF", false),
            ("a.exe", true),
            ("a.pdf.lnk", true),
            ("a", true),
        ] {
            assert_eq!(is_program(Path::new(p)), yes, "{p}");
        }
    }
}
