//! Copies in the open model: taking them in, and taking them out again (undo). The model and the
//! 3D view change at the same moment, so that the numbers of the elements always fit.

use crate::viewer::GpuScene;
use crate::*;
use eframe::wgpu;
use glam::DAffine3;
use ifc_core::place;

/// What the 3D view shows a file as: how elements moved, and how many edits made copies.
pub type Shown = (ifc_core::place::Ways, usize);

pub fn shown(m: &Model, edits: &[Edit]) -> Shown {
    (place::placed(edits), m.copied)
}

type Source = (Arc<viewer::Buffers>, Arc<ifc_core::geometry::Geometry>);

/// The elements where the edits put them.
pub fn scene(device: &wgpu::Device, source: Source, m: &Model, moved: &place::Ways) -> GpuScene {
    let first = m.in_file().1 as u32;
    let way = |p: u32| moved.get(&m.products[p as usize].rec).copied();
    let old = moved.iter().filter_map(|(r, by)| {
        let p = *m.product_of.get(r)?;
        (p < first).then_some((p, *by))
    });
    let mut old: Vec<(u32, DAffine3)> = old.collect();
    old.sort_unstable_by_key(|x| x.0);
    let copies = (first..m.products.len() as u32).filter_map(|p| {
        let o = m.origin(p)?;
        Some((o.root, way(p).unwrap_or_default() * o.way))
    });
    GpuScene::placed(device, source, &old, &copies.collect::<Vec<_>>())
}

/// Makes a list with a value per element as long as there are elements: copies get the value of
/// their original.
pub fn fill<T: Clone>(list: &mut Vec<T>, m: &Model) {
    if list.is_empty() {
        return;
    }
    list.truncate(m.products.len());
    for p in list.len()..m.products.len() {
        let from = m.origin(p as u32).and_then(|o| list.get(o.from as usize));
        let Some(x) = from.cloned() else { break };
        list.push(x);
    }
}

pub fn makes_copies(edits: &[Edit]) -> bool {
    edits.iter().any(|e| matches!(e, Edit::Copy { .. }))
}

impl Doc {
    /// Goes on with a model that has more copies, or fewer.
    fn take_model(&mut self, m: Arc<Model>) {
        let old = self.model.as_ref().map_or(0, |m| m.products.len()) as u32;
        let n = m.products.len() as u32;
        self.model = Some(m);
        self.fill_lists();
        let there = |p: &u32| *p < n;
        self.selected.retain(there);
        self.hidden_3d.retain(there);
        self.focus = self.focus.filter(there);
        self.part = self.part.filter(there);
        self.filtered.retain(there);
        self.anchor = None;
        self.edit_count = None;
        self.group_titles = None;
        self.groups_base.take();
        self.papers_base.take();
        let m = self.model.as_ref().unwrap();
        if let Some(only) = &mut self.isolate_3d {
            only.retain(there);
            for p in old..n {
                if m.origin(p).is_some_and(|o| only.contains(&o.from)) {
                    only.insert(p);
                }
            }
        }
        for t in self.class_colors.len()..m.type_names.len() {
            self.class_colors
                .push(viewer::class_color(m.class_name(t as u16)));
        }
        self.rows.start_again();
        self.explore.start_again(n);
    }

    /// See [`fill`].
    pub fn fill_lists(&mut self) {
        let Some(m) = &self.model else { return };
        fill(&mut self.file_colors, m);
        fill(&mut self.state_3d, m);
        if let Some((_, c)) = &mut self.value_colors {
            fill(c, m);
        }
        if let Some(c) = &mut self.marks {
            fill(Arc::make_mut(c), m);
        }
        if let Some(q) = &mut self.rows.quantities {
            fill(Arc::make_mut(q), m);
        }
        for f in &mut self.explore.facets {
            fill(Arc::make_mut(&mut f.hit), m);
        }
        if let Some(l) = &mut self.explore.list {
            fill(&mut l.data.of, m);
        }
    }
}

impl App {
    /// Did [`Self::regrow`] work? If not, it says so.
    pub fn grown<T>(&mut self, res: Result<T, String>) -> Option<T> {
        res.map_err(|e| self.error = Some(format!("This could not be done:\n{e}")))
            .ok()
    }

    /// Makes the copies of these edits, starting from `start`, and then goes on with `done`.
    /// `repeat`: the edit from which on they are new; they get the changes before it as well,
    /// which are added to the edits that `done` gets.
    pub fn regrow(
        &mut self,
        what: &str,
        start: Arc<Model>,
        mut edits: Vec<Edit>,
        repeat: Option<usize>,
        done: impl FnOnce(&mut App, Result<Vec<Edit>, String>) + Send + 'static,
    ) {
        let (key, generation) = (self.doc.key, self.doc.generation);
        let v = self.viewer.as_ref();
        let source = v.and_then(|v| Some((v.device(), v.layer(key)?.scene.source())));
        self.work(
            what,
            move |_| {
                let m = place::with_copies(&start, &edits)?;
                let m = m.map_or(start.clone(), Arc::new);
                if let Some(at) = repeat {
                    let first = start.products.len() as u32;
                    let more = place::repeated(&m, &edits[..at], first);
                    edits.extend(more);
                }
                let shown = shown(&m, &edits);
                let scene = source.map(|(d, s)| scene(&d, s, &m, &shown.0));
                Ok((m, edits, shown, scene))
            },
            move |res| {
                Msg::Do(Box::new(move |app: &mut App| {
                    app.busy = None;
                    let (m, edits, shown, scene) = match res {
                        Ok(x) => x,
                        Err(e) => return done(app, Err(e)),
                    };
                    if (app.doc.key, app.doc.generation) != (key, generation) {
                        let e = "something else was changed meanwhile, please try again";
                        return done(app, Err(e.into()));
                    }
                    let fewer = app.doc.model.as_ref().map_or(0, |m| m.products.len());
                    if m.products.len() < fewer {
                        app.tools.forget(key);
                    }
                    app.doc.take_model(m);
                    app.sequence.forget(key);
                    // (Without one, the shapes are not ready, or just came: they follow.)
                    if let (Some(v), Some(scene)) = (&mut app.viewer, scene) {
                        v.replace_scene(key, scene);
                        v.set_state(key, &app.doc.state_3d);
                        app.doc.placed = shown;
                        app.doc.places += 1;
                    }
                    app.doc.state_sig = (u64::MAX, 0);
                    done(app, Ok(edits));
                }))
            },
        );
    }
}
