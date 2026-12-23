//! The work session: what was open and how it was shown, to go on with it the next time.
//!
//! Kept in the settings folder, one file for each model; nothing is written next to the model.

use super::*;
use serde::{Deserialize, Serialize};
use viewer::{Measure, Position, SavedMeasure};

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
struct OpenFile {
    path: PathBuf,
    at: [f64; 3],
    turn: [f64; 3],
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Session {
    /// The first one decides which session belongs to it.
    files: Vec<OpenFile>,
    /// Day, as in 2026-12-23.
    date: String,
    view: views::View,
    measures: Vec<SavedMeasure>,
    measuring: bool,
    labels: Option<labels::Saved>,
    organise: String,
    whole: bool,
    /// Point clouds.
    clouds: Vec<PathBuf>,
}

#[derive(Default)]
pub struct Sessions {
    /// One that can be continued.
    offer: Option<Session>,
    /// One whose files are being opened.
    going_on: Option<Session>,
    /// When it was written last, and the picture then.
    written: Option<(std::time::Instant, u64)>,
    /// How the model looked when it was opened: nothing worth keeping.
    untouched: Option<Session>,
}

/// So many sessions are kept.
const KEPT: usize = 60;

fn folder() -> Option<PathBuf> {
    setting_path("sessions")
}

/// FNV-1a: the same in every version of the app.
pub fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

fn path_for(model: &Path) -> Option<PathBuf> {
    let hash = hash(&model.to_string_lossy().to_lowercase());
    Some(folder()?.join(format!("{hash:016x}.json")))
}

fn read(path: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str(&text) {
        Ok(s) => Some(s),
        Err(e) => {
            log(&format!("session {}: {e}", path.display()));
            None
        }
    }
}

fn write(path: &Path, s: &Session) -> Result<(), String> {
    let dir = path.parent().ok_or("no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string(s).map_err(|e| e.to_string())?;
    let part = path.with_extension("part");
    std::fs::write(&part, text)
        .and_then(|_| std::fs::rename(&part, path))
        .map_err(|e| e.to_string())?;
    // Only the newest ones stay.
    let files = std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten();
    let mut old: Vec<_> = files
        .filter(|f| f.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    old.sort();
    for (_, p) in old.iter().rev().skip(KEPT) {
        std::fs::remove_file(p).ok();
    }
    Ok(())
}

impl App {
    /// Looks for a session of the file that was just opened.
    pub fn find_session(&mut self, model: &Path) {
        self.session = Sessions::default();
        let model = std::path::absolute(model).unwrap_or(model.to_path_buf());
        self.session.offer = path_for(&model)
            .and_then(|p| read(&p))
            .filter(|s| s.files.first().is_some_and(|f| f.path == model));
    }

    fn take_session(&self) -> Option<Session> {
        let v = self.viewer.as_ref().filter(|v| !v.layers.is_empty())?;
        let files = self.docs().into_iter().filter_map(|d| {
            let path = &d.model.as_ref()?.path;
            Some(OpenFile {
                path: std::path::absolute(path).unwrap_or(path.clone()),
                at: d.position.at,
                turn: d.position.turn,
            })
        });
        let space = v.space();
        Some(Session {
            files: files.collect(),
            date: ifc_core::schedule::date_text(sequence::today()),
            view: self.take_view(String::new())?,
            measures: v.measures.iter().map(|m| m.save(space)).collect(),
            measuring: v.measuring,
            labels: Some(self.labels.save()),
            organise: self.doc.explore.field.clone(),
            whole: self.whole,
            clouds: v.scans().iter().map(|s| s.look.path.clone()).collect(),
        })
    }

    /// Writes the session, if there is something to go on with.
    pub fn store_session(&mut self) {
        // One that is still offered or being opened must not be lost by looking at the file.
        let waiting = self.session.going_on.is_some();
        let Some(drawn) = self.viewer.as_ref().map(|v| v.drawings()) else {
            return;
        };
        if waiting || self.session.written.is_some_and(|w| w.1 == drawn) {
            return;
        }
        self.session.written = Some((std::time::Instant::now(), drawn));
        if self.session.offer.is_some() {
            return;
        }
        let Some(s) = self.take_session() else { return };
        if self.session.untouched.as_ref() == Some(&s) {
            return;
        }
        let path = s.files.first().and_then(|f| path_for(&f.path));
        let Some(path) = path else { return };
        if let Err(e) = write(&path, &s) {
            log(&format!("session: cannot write {}: {e}", path.display()));
        }
    }

    /// Now and then, so that little is lost if the computer stops.
    pub fn watch_session(&mut self) {
        let due = match self.session.written {
            Some((t, _)) => t.elapsed().as_secs() > 120,
            None => {
                let drawn = self.viewer.as_ref().map_or(0, |v| v.drawings());
                self.session.written = Some((std::time::Instant::now(), drawn));
                false
            }
        };
        let resting = self.viewer.as_ref().is_some_and(|v| v.resting(&self.ctx));
        if self.session.untouched.is_none() && resting && self.doc.geom_progress.is_none() {
            self.session.untouched = self.take_session();
        }
        if due && resting && self.busy.is_none() {
            self.store_session();
        }
        self.go_on();
    }

    /// The question whether to go on.
    pub fn session_bar(&mut self, ui: &mut egui::Ui) {
        let Some(s) = &self.session.offer else { return };
        let mut answer = None;
        ui.horizontal(|ui| {
            let more = match s.files.len() {
                0 | 1 => String::new(),
                n => format!(", with {} other file(s)", n - 1),
            };
            ui.label(format!("You worked on this model on {}{more}.", s.date));
            let b = egui::Button::new("Go on where you stopped");
            let hint =
                "The same view, sections, measurements, labels, and what was hidden or selected";
            if ui.add(b).on_hover_text(hint).clicked() {
                answer = Some(true);
            }
            if ui.button("No").clicked() {
                answer = Some(false);
            }
        });
        let Some(yes) = answer else { return };
        let Some(s) = self.session.offer.take().filter(|_| yes) else {
            return;
        };
        let open: Vec<PathBuf> = self.docs().iter().map(|d| d.path()).collect();
        let more = s.files.iter().map(|f| &f.path);
        let more = more.filter(|p| !open.contains(p) && p.exists());
        self.waiting.extend(more.cloned());
        self.session.going_on = Some(s);
    }

    /// Shows the session as soon as all of its files are there.
    fn go_on(&mut self) {
        let ready = self.session.going_on.is_some()
            && self.waiting.is_empty()
            && self.busy.is_none()
            && self.docs().iter().all(|d| d.geom_progress.is_none())
            && self
                .viewer
                .as_ref()
                .is_some_and(|v| self.docs().iter().all(|d| v.layer(d.key).is_some()));
        if !ready {
            return;
        }
        let Some(s) = self.session.going_on.take() else {
            return;
        };
        for f in &s.files {
            let position = Position {
                at: f.at,
                turn: f.turn,
            };
            let key = self
                .docs()
                .iter()
                .find(|d| d.path() == f.path)
                .map(|d| d.key);
            if let Some(key) = key {
                if let Some(d) = self.doc_mut(key) {
                    d.position = position;
                }
                if let Some(v) = &mut self.viewer {
                    v.set_position(key, position);
                    self.sections.extend(v.bounds());
                }
            }
        }
        if self.whole != s.whole {
            self.set_whole(s.whole);
        }
        self.show_view(&s.view);
        if let Some(l) = &s.labels {
            self.labels.restore(l);
        }
        if let Some(v) = &mut self.viewer {
            let space = v.space();
            v.measures = s
                .measures
                .iter()
                .map(|m| Measure::restore(m, space))
                .collect();
            v.measuring = s.measuring;
        }
        if !s.organise.is_empty() && s.organise != self.doc.explore.field {
            self.organise(s.organise);
        }
        self.waiting
            .extend(s.clouds.iter().filter(|p| p.exists()).cloned());
        self.status = format!("As you left it on {}.", s.date);
        let gone = s.files.iter().filter(|f| !f.path.exists()).count();
        if gone > 0 {
            self.status += &format!(" {gone} file(s) are not there any more.");
        }
    }
}

impl Doc {
    pub fn path(&self) -> PathBuf {
        let p = self.model.as_ref().map(|m| m.path.clone());
        let p = p.unwrap_or_default();
        std::path::absolute(&p).unwrap_or(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_kept() {
        let dir = std::env::temp_dir().join(format!("sessions-{}", std::process::id()));
        let path = dir.join("a.json");
        let s = Session {
            files: vec![OpenFile {
                path: "/a/é.ifc".into(),
                at: [1.0, 2.0, 3.0],
                ..Default::default()
            }],
            date: "2026-12-23".into(),
            organise: "Class".into(),
            ..Default::default()
        };
        write(&path, &s).unwrap();
        assert_eq!(read(&path), Some(s));
        std::fs::write(&path, r#"{"date": "x", "later": 1}"#).unwrap();
        assert_eq!(read(&path).unwrap().date, "x");
        std::fs::write(&path, "nothing").unwrap();
        assert_eq!(read(&path), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
