//! Unsaved changes are kept in the settings folder while you work, to bring them back when the app
//! or the computer stops before they are saved.
//!
//! Two lines: what the changes belong to, and the changes. Changes point at records by their place
//! in the file, so they are only offered for exactly the same file.

use super::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, Write};
use std::sync::Mutex;

const FORMAT: u32 = 1;

/// What the changes belong to.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Header {
    format: u32,
    pub path: PathBuf,
    size: u64,
    /// Nanoseconds since 1970.
    modified: u64,
    records: usize,
    pub changes: usize,
    /// Day, as in 2026-12-23.
    pub date: String,
}

#[derive(Serialize, Deserialize)]
struct Changes {
    edits: Vec<Edit>,
    batches: Vec<Batch>,
}

/// The place where the changes of an open file are kept.
pub struct Rescue {
    path: PathBuf,
    /// Held as long as the file is open: another window of the app keeps off.
    _lock: File,
    /// State of the edits that was written last.
    written: Option<u64>,
    writing: bool,
    /// The changes are saved or not wanted: nothing must be written any more.
    over: Arc<Mutex<bool>>,
}

fn folder() -> Option<PathBuf> {
    setting_path("unsaved")
}

fn lock(json: &Path) -> Option<File> {
    let mut open = File::options();
    open.create(true).truncate(false).write(true);
    let f = open.open(json.with_extension("lock")).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

impl Header {
    fn new(m: &Model) -> Option<Header> {
        let path = std::path::absolute(&m.path).ok()?;
        let about = std::fs::metadata(&path).ok()?;
        let modified = about.modified().ok()?;
        let modified = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(Header {
            format: FORMAT,
            path,
            size: about.len(),
            modified: modified.as_nanos() as u64,
            records: m.in_file().0,
            changes: 0,
            date: String::new(),
        })
    }

    fn same_file(&self, other: &Header) -> bool {
        (&self.path, self.size, self.modified, self.records)
            == (&other.path, other.size, other.modified, other.records)
    }

    fn name(&self) -> String {
        let text = format!(
            "{}|{}|{}",
            self.path.to_string_lossy().to_lowercase(),
            self.size,
            self.modified
        );
        format!("{:016x}", session::hash(&text))
    }
}

fn read_header(path: &Path) -> Option<Header> {
    let mut line = String::new();
    let f = File::open(path).ok()?;
    std::io::BufReader::new(f).read_line(&mut line).ok()?;
    let h: Header = serde_json::from_str(&line).ok()?;
    (h.format == FORMAT).then_some(h)
}

/// All kept changes that no running app is working on.
fn kept(dir: &Path) -> Vec<(PathBuf, Header)> {
    let Ok(files) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let files = files.flatten().map(|f| f.path());
    let files = files.filter(|p| p.extension().is_some_and(|e| e == "json"));
    let free = files.filter(|p| lock(p).is_some());
    let mut all: Vec<_> = free.filter_map(|p| Some((read_header(&p)?, p))).collect();
    all.sort_by(|a, b| (&b.0.date, &a.1).cmp(&(&a.0.date, &b.1)));
    all.into_iter().map(|(h, p)| (p, h)).collect()
}

fn read(path: &Path) -> Result<Changes, String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let mut f = std::io::BufReader::new(f);
    f.read_line(&mut String::new()).map_err(|e| e.to_string())?;
    let c: Changes = serde_json::from_reader(f).map_err(|e| e.to_string())?;
    let batches = c
        .batches
        .iter()
        .all(|b| b.1 > 0 && b.0 + b.1 <= c.edits.len());
    if !batches {
        return Err("they do not belong to this file".into());
    }
    Ok(c)
}

fn write(path: &Path, h: &Header, c: &Changes, over: &Mutex<bool>) -> Result<(), String> {
    let part = path.with_extension("part");
    let save = || -> std::io::Result<()> {
        let mut f = std::io::BufWriter::new(File::create(&part)?);
        serde_json::to_writer(&mut f, h)?;
        f.write_all(b"\n")?;
        serde_json::to_writer(&mut f, c)?;
        // On the disk, also if the power goes off now.
        f.into_inner()?.sync_all()
    };
    save().map_err(|e| e.to_string())?;
    let over = over.lock().unwrap_or_else(|e| e.into_inner());
    match *over {
        true => std::fs::remove_file(&part),
        false => std::fs::rename(&part, path),
    }
    .map_err(|e| e.to_string())
}

impl Rescue {
    fn at(path: PathBuf) -> Option<Rescue> {
        Some(Rescue {
            _lock: lock(&path)?,
            path,
            written: None,
            writing: false,
            over: Default::default(),
        })
    }

    /// A free place for the changes of a file.
    fn new(dir: &Path, h: &Header) -> Option<Rescue> {
        std::fs::create_dir_all(dir).ok()?;
        let name = h.name();
        let places = (0..100).map(|n| dir.join(format!("{name}-{n}.json")));
        // Changes that are there already wait for an answer.
        places.filter(|p| !p.exists()).find_map(Rescue::at)
    }

    /// The changes are saved, or not wanted any more.
    fn discard(self) {
        let mut over = self.over.lock().unwrap_or_else(|e| e.into_inner());
        *over = true;
        std::fs::remove_file(&self.path).ok();
        std::fs::remove_file(self.path.with_extension("lock")).ok();
    }
}

/// Kept changes whose file is still there, for the first page.
pub fn waiting() -> Vec<Header> {
    let all = folder().map(|d| kept(&d)).unwrap_or_default();
    let all = all.into_iter().map(|(_, h)| h);
    all.filter(|h| h.path.exists()).collect()
}

impl App {
    /// Looks for unsaved changes of the file that was just opened.
    pub fn find_rescue(&mut self) {
        let Some(h) = self.doc.model.as_ref().and_then(|m| Header::new(m)) else {
            return;
        };
        let all = folder().map(|d| kept(&d)).unwrap_or_default();
        let same = all.iter().filter(|(_, k)| k.same_file(&h));
        for (path, k) in same {
            if let Some(r) = Rescue::at(path.clone()) {
                self.doc.rescue = Some(r);
                self.doc.rescue_offer = Some(k.clone());
                return;
            }
        }
        if let Some((_, k)) = all.iter().find(|(_, k)| k.path == h.path) {
            self.status = format!(
                "There are {} unsaved change(s) of {}, but the file is another version now: they \
                 cannot be brought back.",
                fmt_n(k.changes),
                k.date
            );
        }
    }

    /// Keeps the changes of all open files, and forgets those that are saved.
    pub fn watch_rescue(&mut self) {
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            if d.rescue_offer.is_some() {
                continue;
            }
            if !d.unsaved() {
                d.forget_rescue();
                continue;
            }
            let generation = d.generation;
            let known = |r: &Rescue| r.writing || r.written == Some(generation);
            if d.rescue.as_ref().is_some_and(known) {
                continue;
            }
            let Some(mut h) = d.model.as_ref().and_then(|m| Header::new(m)) else {
                continue;
            };
            h.changes = d.changes();
            h.date = ifc_core::schedule::date_text(sequence::today());
            if d.rescue.is_none() {
                d.rescue = folder().and_then(|dir| Rescue::new(&dir, &h));
            }
            let Some(r) = &mut d.rescue else { continue };
            r.writing = true;
            let (path, over, key) = (r.path.clone(), r.over.clone(), d.key);
            let changes = Changes {
                edits: d.edits.clone(),
                batches: d.batches.clone(),
            };
            let (tx, ctx) = (tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                if let Err(e) = write(&path, &h, &changes, &over) {
                    log(&format!("unsaved changes: cannot write {path:?}: {e}"));
                }
                let done = move |app: &mut App| {
                    let d = app.doc_mut(key).and_then(|d| d.rescue.as_mut());
                    if let Some(r) = d.filter(|r| r.path == path) {
                        r.writing = false;
                        r.written = Some(generation);
                    }
                };
                tx.send(Msg::Do(Box::new(done))).ok();
                ctx.request_repaint();
            });
        }
    }

    /// The app ends as it should: what is not saved is not wanted.
    pub fn end_rescue(&mut self) {
        for d in std::iter::once(&mut self.doc).chain(&mut self.others) {
            if d.rescue_offer.is_none() && (self.quit || !d.unsaved()) {
                d.forget_rescue();
            }
        }
    }

    /// Is there a question about unsaved changes?
    pub fn rescuing(&self) -> bool {
        self.docs().iter().any(|d| d.rescue_offer.is_some())
    }

    /// The question whether to bring unsaved changes back.
    pub fn rescue_window(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        let docs = self.docs();
        let found = docs.iter().find_map(|d| {
            let h = d.rescue_offer.clone()?;
            Some((d.key, d.name(), h))
        });
        let Some((key, name, h)) = found else { return };
        let (mut yes, mut no) = (false, false);
        egui::Modal::new(egui::Id::unique("rescue")).show(ctx, |ui| {
            ui.heading("Bring back your unsaved changes?");
            ui.add_space(4.0);
            ui.label(format!(
                "IFC-Rustify stopped before {} change(s) to {name} were saved, on {}.",
                fmt_n(h.changes),
                h.date
            ));
            ui.label("Bring them back, look at them, and save them with the Save as… button.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                yes = ui.button("Bring them back").clicked();
                let b = ui.button("Throw them away");
                no = b.on_hover_text("They are lost for good").clicked();
            });
        });
        if no {
            if let Some(d) = self.doc_mut(key) {
                d.rescue_offer = None;
                d.forget_rescue();
            }
        }
        if yes {
            self.bring_back(key);
        }
    }

    fn bring_back(&mut self, key: u64) {
        // Edits are made on the active file.
        if self.doc.key != key {
            self.activate(key);
        }
        let Some(r) = &self.doc.rescue else {
            return;
        };
        let path = r.path.clone();
        self.work(
            "Bringing back your changes",
            move |_| read(&path),
            move |res| {
                Msg::Do(Box::new(move |app: &mut App| {
                    app.busy = None;
                    if app.doc.key != key {
                        return;
                    }
                    match res {
                        Ok(c) => app.make_again(c),
                        Err(e) => app.not_back(&e),
                    }
                }))
            },
        );
    }
}

impl App {
    fn not_back(&mut self, e: &str) {
        // What is there stays; new changes go to another place.
        self.doc.rescue_offer = None;
        self.doc.rescue = None;
        self.error = Some(format!("The changes could not be brought back:\n{e}"));
    }

    /// Makes changes from before a crash again.
    fn make_again(&mut self, c: Changes) {
        let Some(m) = self.doc.model.clone() else {
            return;
        };
        // Something may have been changed before the question was answered.
        let at = self.doc.edits.len();
        let all: Vec<Edit> = self.doc.edits.iter().cloned().chain(c.edits).collect();
        let batches = c.batches;
        self.regrow(
            "Bringing back your changes",
            m,
            all,
            None,
            move |app, all| {
                let all = match all {
                    Ok(x) => x,
                    Err(e) => return app.not_back(&e),
                };
                app.doc.rescue_offer = None;
                app.doc.edits = all;
                let batches = batches.into_iter();
                app.doc
                    .batches
                    .extend(batches.map(|(k, n, what)| (k + at, n, what)));
                app.edits_changed();
                app.status = format!(
                    "Your {} change(s) are back. They are not saved yet.",
                    fmt_n(app.doc.changes())
                );
            },
        );
    }
}

impl Doc {
    pub fn forget_rescue(&mut self) {
        if let Some(r) = self.rescue.take() {
            r.discard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifc_core::{documents, groups, props, schedule};

    fn header() -> Header {
        Header {
            format: FORMAT,
            path: "/a/é.ifc".into(),
            size: 7,
            modified: 8,
            records: 100,
            changes: 9,
            date: "2026-12-23".into(),
        }
    }

    fn one_of_each() -> Changes {
        let elements = Arc::new(vec![1, 2]);
        let step = schedule::Step {
            key: 1,
            rec: None,
            name: "Säule".into(),
            code: "1".into(),
            kind: schedule::Kind::Build,
            start: Some(5),
            finish: None,
            level: 0,
            milestone: false,
            after: vec![],
            elements: elements.clone(),
        };
        let edits = vec![
            Edit::Delete(vec![1, 2, 99]),
            Edit::SetAttr {
                targets: vec![3],
                attr: "Name".into(),
                value: Value::string("Träger 'a' \\ 中"),
            },
            Edit::SetAttr {
                targets: vec![3],
                attr: "Tag".into(),
                value: Value::Null,
            },
            Edit::SetProp {
                targets: vec![3],
                pset: "A".into(),
                name: "B".into(),
                value: None,
                like: Some(Value::Typed(
                    "IFCREAL".into(),
                    Box::new(Value::Real("1.E-5".into())),
                )),
            },
            Edit::AddProp {
                targets: vec![3],
                pset: "A".into(),
                name: "B".into(),
                prop: props::NewProp::parse("IfcText", "x").unwrap(),
            },
            Edit::SetColor {
                targets: vec![3],
                color: 0x80ff0000,
            },
            Edit::Move {
                targets: vec![3],
                by: [1.5, -0.1, 1e-7],
            },
            Edit::Turn {
                targets: vec![3],
                at: [1.0, 2.0, 3.0],
                axis: [0.0, 0.0, 1.0],
                degrees: -90.0,
            },
            Edit::Copy {
                targets: vec![3],
                by: [0.0, 1000.0, 0.3],
                seed: u64::MAX,
            },
            Edit::Quantities(Arc::new(vec![(3, [Some(1.5), None, Some(1e-7), None])])),
            Edit::Schedules(Arc::new(vec![schedule::Schedule {
                rec: Some(4),
                name: "Plan".into(),
                steps: vec![step],
            }])),
            Edit::Groups(Arc::new(vec![groups::Group {
                rec: None,
                name: "Lot 1".into(),
                elements: elements.clone(),
            }])),
            Edit::Documents(Arc::new(vec![documents::Document {
                rec: None,
                name: "Plan".into(),
                location: "a.pdf".into(),
                elements,
            }])),
        ];
        Changes {
            edits,
            batches: vec![(1, 2, "two at once".into())],
        }
    }

    #[test]
    fn changes_come_back() {
        let dir = std::env::temp_dir().join(format!("rescue-{}", std::process::id()));
        let (h, c) = (header(), one_of_each());
        let r = Rescue::new(&dir, &h).unwrap();
        write(&r.path, &h, &c, &r.over).unwrap();
        // The app still runs: nobody else gets them.
        assert!(kept(&dir).is_empty());
        let other = Rescue::new(&dir, &h).unwrap();
        assert_ne!(other.path, r.path);
        other.discard();

        // It stops.
        drop(r);
        let found = kept(&dir);
        assert_eq!(found.len(), 1);
        assert!(found[0].1.same_file(&h) && found[0].1 == h);
        let back = read(&found[0].0).unwrap();
        assert_eq!(format!("{:?}", back.edits), format!("{:?}", c.edits));
        assert_eq!(back.batches, c.batches);
        // Not for a file with fewer records.
        let fit = |records, products| back.edits.iter().all(|e| e.fits(records, products));
        assert!(fit(100, 10));
        assert!(!fit(50, 10) && !fit(100, 2));

        // Unanswered changes are never written over.
        let r = Rescue::new(&dir, &h).unwrap();
        assert_ne!(r.path, found[0].0);
        // Saved while they were being written: they must not appear afterwards.
        let (path, over) = (r.path.clone(), r.over.clone());
        r.discard();
        write(&path, &h, &c, &over).unwrap();
        assert!(!path.exists());

        Rescue::at(found[0].0.clone()).unwrap().discard();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_files_are_left_alone() {
        let dir = std::env::temp_dir().join(format!("rescue-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), "nothing").unwrap();
        assert!(kept(&dir).is_empty());
        let mut text = serde_json::to_string(&header()).unwrap();
        text += "\n{\"edits\": [{\"Later\": 1}], \"batches\": []}";
        std::fs::write(dir.join("b.json"), text).unwrap();
        let found = kept(&dir);
        assert_eq!(found.len(), 1);
        assert!(read(&found[0].0).is_err() && found[0].0.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
