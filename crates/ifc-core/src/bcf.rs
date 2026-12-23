//! Notes about a model as BCF files (BIM Collaboration Format), to exchange them with other
//! software. Reads versions 2.0, 2.1 and 3.0; writes 2.1.

use crate::xml::{Node, Writer};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Topic {
    pub guid: String,
    pub title: String,
    pub text: String,
    /// Such as Issue or Request.
    pub kind: String,
    pub status: String,
    pub priority: String,
    pub labels: Vec<String>,
    /// Such as 2026-12-23T10:00:00Z.
    pub date: String,
    pub author: String,
    pub changed: String,
    pub changed_by: String,
    pub due: String,
    pub assigned: String,
    pub comments: Vec<Comment>,
    pub views: Vec<Viewpoint>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comment {
    pub guid: String,
    pub date: String,
    pub author: String,
    pub text: String,
    /// The view it is about.
    pub view: Option<String>,
}

/// Coordinates are in metres, as in the IFC file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewpoint {
    pub guid: String,
    pub camera: Option<Camera>,
    /// GlobalIds.
    pub selected: Vec<String>,
    /// Elements are visible, except for these; or the other way round.
    pub visible: bool,
    pub except: Vec<String>,
    /// Colour (red, green, blue) and elements.
    pub colors: Vec<([u8; 3], Vec<String>)>,
    pub lines: Vec<[[f64; 3]; 2]>,
    /// A point of each plane, and the direction in which everything is cut away.
    pub planes: Vec<[[f64; 3]; 2]>,
    /// A picture as PNG or JPEG.
    pub picture: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub eye: [f64; 3],
    pub direction: [f64; 3],
    pub up: [f64; 3],
    pub lens: Lens,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lens {
    /// Vertical field of view in degrees.
    Perspective(f64),
    /// Height of the view in metres.
    Parallel(f64),
}

/// The model the notes are about.
#[derive(Clone, Debug, Default)]
pub struct ModelFile {
    pub name: String,
    /// GlobalId of its IfcProject.
    pub project: String,
}

/// A new random identifier.
pub fn new_guid() -> String {
    use std::hash::{BuildHasher, Hasher};
    // (Each RandomState has its own random key from the system.)
    let one = || {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        h.write_u128(now.map_or(0, |d| d.as_nanos()));
        h.finish()
    };
    let (a, b) = (one(), one());
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        a >> 32,
        a >> 16 & 0xffff,
        a & 0xfff,
        b >> 48 & 0x3fff | 0x8000,
        b & 0xffff_ffff_ffff
    )
}

/// The time now, as in the files.
pub fn now() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let s = now.map_or(0, |d| d.as_secs() as i64);
    let (h, m, s2) = (s / 3600 % 24, s / 60 % 60, s % 60);
    let day = crate::schedule::date_text(s / 86400);
    format!("{day}T{h:02}:{m:02}:{s2:02}Z")
}

// ----- reading ---------------------------------------------------------------------------------

/// More than this is not a file of notes.
const LIMIT: u64 = 200 << 20;

pub fn read(path: &Path) -> Result<Vec<Topic>, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    read_bytes(data)
}

pub fn read_bytes(data: Vec<u8>) -> Result<Vec<Topic>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(data)).map_err(|_| "this is not a BCF file")?;
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    let mut total = 0;
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| e.to_string())?.replace('\\', "/");
        let mut v = Vec::new();
        f.take(LIMIT)
            .read_to_end(&mut v)
            .map_err(|e| e.to_string())?;
        total += v.len() as u64;
        if total > 5 * LIMIT {
            return Err("the BCF file is too large".into());
        }
        files.insert(name, v);
    }
    let mut names: Vec<&String> = files.keys().collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let Some(dir) = name.strip_suffix("markup.bcf") else {
            continue;
        };
        let node = Node::parse(&files[name]).map_err(|e| format!("{name}: {e}"))?;
        out.extend(topic(&node, dir, &files));
    }
    if out.is_empty() && !files.contains_key("bcf.version") {
        return Err("this is not a BCF file".into());
    }
    out.sort_by(|a, b| a.date.cmp(&b.date));
    Ok(out)
}

/// Items of a list: directly inside (2.x) or in an element of their own (3.0).
fn items<'a>(n: &'a Node, list: &'a str, item: &'a str) -> Vec<&'a Node> {
    let inside = n.all(list).flat_map(|l| l.all(item));
    let mut out: Vec<&Node> = inside.collect();
    if out.is_empty() {
        out.extend(
            n.all(item)
                .filter(|c| c.children.iter().all(|x| x.name != item)),
        );
    }
    out
}

fn topic(markup: &Node, dir: &str, files: &HashMap<String, Vec<u8>>) -> Option<Topic> {
    let t = markup.child("Topic")?;
    let labels = match t.child("Labels").filter(|l| !l.children.is_empty()) {
        Some(l) => l.all("Label").map(|l| l.text.trim().to_string()).collect(),
        None => t.all("Labels").map(|l| l.text.trim().to_string()).collect(),
    };
    // Inside the topic since version 3.0.
    let mut comments = items(t, "Comments", "Comment");
    comments.extend(markup.all("Comment"));
    let comments = comments.into_iter().map(|c| Comment {
        guid: c.attr("Guid").unwrap_or_default().into(),
        date: c.text_of("Date"),
        author: c.text_of("Author"),
        text: c.text_of("Comment"),
        view: c
            .child("Viewpoint")
            .and_then(|v| v.attr("Guid"))
            .map(Into::into),
    });
    let mut views: Vec<&Node> = Vec::new();
    if let Some(v) = t.child("Viewpoints") {
        views.extend(v.all("ViewPoint"));
    }
    views.extend(markup.all("Viewpoints"));
    let file = |name: String| {
        let full = format!("{dir}{name}");
        files.get(&full).filter(|_| !name.is_empty())
    };
    let mut views: Vec<Viewpoint> = views
        .into_iter()
        .map(|v| {
            let info = file(v.text_of("Viewpoint")).and_then(|d| Node::parse(d).ok());
            let mut out = info.map_or(Viewpoint::default(), |n| viewpoint(&n));
            if let Some(g) = v.attr("Guid") {
                out.guid = g.into();
            }
            out.picture = file(v.text_of("Snapshot")).cloned();
            out
        })
        .collect();
    if views.is_empty() {
        if let Some(d) = file("viewpoint.bcfv".into()) {
            let mut v = Node::parse(d).map_or(Viewpoint::default(), |n| viewpoint(&n));
            v.picture = file("snapshot.png".into()).cloned();
            views.push(v);
        }
    }
    let attr = |n: &str| t.attr(n).unwrap_or_default().to_string();
    let some = |a: String, b: String| if a.is_empty() { b } else { a };
    let guid = some(attr("Guid"), dir.trim_matches('/').to_string());
    Some(Topic {
        guid: some(guid, new_guid()),
        title: t.text_of("Title"),
        text: t.text_of("Description"),
        kind: attr("TopicType"),
        status: attr("TopicStatus"),
        priority: t.text_of("Priority"),
        labels,
        date: t.text_of("CreationDate"),
        author: t.text_of("CreationAuthor"),
        changed: t.text_of("ModifiedDate"),
        changed_by: t.text_of("ModifiedAuthor"),
        due: t.text_of("DueDate"),
        assigned: t.text_of("AssignedTo"),
        comments: comments.collect(),
        views,
    })
}

fn point(n: Option<&Node>) -> Option<[f64; 3]> {
    let n = n?;
    let x = |k: &str| n.text_of(k).parse::<f64>().ok().filter(|v| v.is_finite());
    Some([x("X")?, x("Y")?, x("Z")?])
}

fn viewpoint(n: &Node) -> Viewpoint {
    let guids = |n: &Node| -> Vec<String> {
        let all = n.all("Component");
        all.filter_map(|c| c.attr("IfcGuid").map(Into::into))
            .collect()
    };
    let mut v = Viewpoint {
        guid: n.attr("Guid").unwrap_or_default().into(),
        visible: true,
        ..Default::default()
    };
    let camera = |c: &Node, lens: Option<Lens>| {
        Some(Camera {
            eye: point(c.child("CameraViewPoint"))?,
            direction: point(c.child("CameraDirection"))?,
            up: point(c.child("CameraUpVector"))?,
            lens: lens?,
        })
    };
    let number = |c: &Node, k: &str| c.text_of(k).parse::<f64>().ok().filter(|x| *x > 0.0);
    if let Some(c) = n.child("PerspectiveCamera") {
        v.camera = camera(c, number(c, "FieldOfView").map(Lens::Perspective));
    } else if let Some(c) = n.child("OrthogonalCamera") {
        v.camera = camera(c, number(c, "ViewToWorldScale").map(Lens::Parallel));
    }
    if let Some(c) = n.child("Components") {
        let direct = || c.all("Component");
        if direct().next().is_some() {
            // Version 2.0: everything about an element is with it.
            let is = |x: &Node, k: &str, usual: bool| {
                x.attr(k).map_or(usual, |s| s == "true" || s == "1")
            };
            let id = |x: &Node| x.attr("IfcGuid").map(String::from);
            let selected = direct().filter(|x| is(x, "Selected", false));
            v.selected = selected.filter_map(id).collect();
            v.visible = c.attr("DefaultVisibilityComponents") != Some("false");
            let other = direct().filter(|x| is(x, "Visible", true) != v.visible);
            v.except = other.filter_map(id).collect();
        }
        if let Some(s) = c.child("Selection") {
            v.selected = guids(s);
        }
        if let Some(s) = c.child("Visibility") {
            v.visible = matches!(s.attr("DefaultVisibility"), Some("true" | "1"));
            v.except = s.child("Exceptions").map_or(Vec::new(), guids);
        }
        for s in c.child("Coloring").iter().flat_map(|s| s.all("Color")) {
            let hex = s.attr("Color").unwrap_or_default().trim_start_matches('#');
            // (Eight digits begin with the opacity.)
            let rgb = hex.get(hex.len().saturating_sub(6)..).unwrap_or_default();
            if let Ok(c) = u32::from_str_radix(rgb, 16) {
                let list = s.child("Components").unwrap_or(s);
                let rgb = [c >> 16, c >> 8, c].map(|x| x as u8);
                v.colors.push((rgb, guids(list)));
            }
        }
    }
    let lines = n
        .child("Lines")
        .map_or(Vec::new(), |l| l.all("Line").collect());
    let two = |n: &Node, a: &str, b: &str| Some([point(n.child(a))?, point(n.child(b))?]);
    v.lines = lines
        .into_iter()
        .filter_map(|l| two(l, "StartPoint", "EndPoint"))
        .collect();
    let planes = n.child("ClippingPlanes");
    let planes = planes.map_or(Vec::new(), |l| l.all("ClippingPlane").collect());
    v.planes = planes
        .into_iter()
        .filter_map(|l| two(l, "Location", "Direction"))
        .collect();
    v
}

// ----- writing ---------------------------------------------------------------------------------

/// Writes all or nothing.
pub fn write(path: &Path, topics: &[Topic], file: &ModelFile) -> Result<(), String> {
    crate::drawing::write(path, &bytes(topics, file)?)
}

pub fn bytes(topics: &[Topic], file: &ModelFile) -> Result<Vec<u8>, String> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let packed = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut add = |name: String, data: &[u8]| -> Result<(), String> {
        zip.start_file(name, packed).map_err(|e| e.to_string())?;
        zip.write_all(data).map_err(|e| e.to_string())
    };
    let mut w = Writer::default();
    w.start("Version", &[("VersionId", "2.1")]);
    w.text("DetailedVersion", "2.1");
    add("bcf.version".into(), w.finish().as_bytes())?;
    for t in topics {
        for v in &t.views {
            add(format!("{}/{}.bcfv", t.guid, v.guid), info(v).as_bytes())?;
            if let Some(p) = &v.picture {
                add(format!("{}/{}", t.guid, picture_name(v)), p)?;
            }
        }
        add(format!("{}/markup.bcf", t.guid), markup(t, file).as_bytes())?;
    }
    let done = zip.finish().map_err(|e| e.to_string())?;
    Ok(done.into_inner())
}

fn picture_name(v: &Viewpoint) -> String {
    let jpeg = v
        .picture
        .as_ref()
        .is_some_and(|p| p.starts_with(b"\xff\xd8"));
    format!("{}.{}", v.guid, if jpeg { "jpg" } else { "png" })
}

fn markup(t: &Topic, file: &ModelFile) -> String {
    let mut w = Writer::default();
    w.start("Markup", &[]);
    if !file.name.is_empty() {
        w.start("Header", &[]);
        let mut attrs = vec![("isExternal", "true")];
        if file.project.len() == 22 {
            attrs.insert(0, ("IfcProject", &file.project));
        }
        w.start("File", &attrs);
        w.text("Filename", &file.name);
        w.end();
        w.end();
    }
    let mut attrs = vec![("Guid", t.guid.as_str())];
    let kinds = [("TopicType", &t.kind), ("TopicStatus", &t.status)];
    attrs.extend(
        kinds
            .into_iter()
            .filter(|k| !k.1.is_empty())
            .map(|k| (k.0, k.1.as_str())),
    );
    w.start("Topic", &attrs);
    w.text("Title", if t.title.is_empty() { "-" } else { &t.title });
    w.maybe("Priority", &t.priority);
    for l in &t.labels {
        w.maybe("Labels", l);
    }
    // These two must be there.
    let or = |s: &str, other: &str| {
        if s.is_empty() {
            other.to_string()
        } else {
            s.to_string()
        }
    };
    w.text("CreationDate", &or(&t.date, &now()));
    w.text("CreationAuthor", &or(&t.author, "-"));
    w.maybe("ModifiedDate", &t.changed);
    w.maybe("ModifiedAuthor", &t.changed_by);
    w.maybe("DueDate", &t.due);
    w.maybe("AssignedTo", &t.assigned);
    w.maybe("Description", &t.text);
    w.end();
    for c in &t.comments {
        w.start("Comment", &[("Guid", &c.guid)]);
        w.text("Date", &or(&c.date, &now()));
        w.text("Author", &or(&c.author, "-"));
        w.text("Comment", &c.text);
        if let Some(v) = &c.view {
            w.empty("Viewpoint", &[("Guid", v)]);
        }
        w.end();
    }
    for v in &t.views {
        w.start("Viewpoints", &[("Guid", &v.guid)]);
        w.text("Viewpoint", &format!("{}.bcfv", v.guid));
        if v.picture.is_some() {
            w.text("Snapshot", &picture_name(v));
        }
        w.end();
    }
    w.finish()
}

fn info(v: &Viewpoint) -> String {
    let mut w = Writer::default();
    w.start("VisualizationInfo", &[("Guid", &v.guid)]);
    let list = |w: &mut Writer, guids: &[String]| {
        for g in guids {
            w.empty("Component", &[("IfcGuid", g)]);
        }
    };
    w.start("Components", &[]);
    if !v.selected.is_empty() {
        w.start("Selection", &[]);
        list(&mut w, &v.selected);
        w.end();
    }
    let shown = if v.visible { "true" } else { "false" };
    w.start("Visibility", &[("DefaultVisibility", shown)]);
    if !v.except.is_empty() {
        w.start("Exceptions", &[]);
        list(&mut w, &v.except);
        w.end();
    }
    w.end();
    if !v.colors.is_empty() {
        w.start("Coloring", &[]);
        for ([r, g, b], guids) in &v.colors {
            w.start("Color", &[("Color", &format!("FF{r:02X}{g:02X}{b:02X}"))]);
            list(&mut w, guids);
            w.end();
        }
        w.end();
    }
    w.end();
    let point = |w: &mut Writer, name: &'static str, p: [f64; 3]| {
        w.start(name, &[]);
        for (k, x) in ["X", "Y", "Z"].into_iter().zip(p) {
            w.text(k, &format!("{x}"));
        }
        w.end();
    };
    if let Some(c) = &v.camera {
        let (name, size, value) = match c.lens {
            // (This version allows nothing else.)
            Lens::Perspective(f) => ("PerspectiveCamera", "FieldOfView", f.clamp(45.0, 60.0)),
            Lens::Parallel(h) => ("OrthogonalCamera", "ViewToWorldScale", h),
        };
        w.start(name, &[]);
        point(&mut w, "CameraViewPoint", c.eye);
        point(&mut w, "CameraDirection", c.direction);
        point(&mut w, "CameraUpVector", c.up);
        w.text(size, &format!("{value}"));
        w.end();
    }
    for (group, one, names, all) in [
        ("Lines", "Line", ["StartPoint", "EndPoint"], &v.lines),
        (
            "ClippingPlanes",
            "ClippingPlane",
            ["Location", "Direction"],
            &v.planes,
        ),
    ] {
        if all.is_empty() {
            continue;
        }
        w.start(group, &[]);
        for [a, b] in all {
            w.start(one, &[]);
            point(&mut w, names[0], *a);
            point(&mut w, names[1], *b);
            w.end();
        }
        w.end();
    }
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            let o = zip::write::SimpleFileOptions::default();
            zip.start_file(*name, o).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn there_and_back() {
        let view = Viewpoint {
            guid: new_guid(),
            camera: Some(Camera {
                eye: [1.5, -2.0, 3.25],
                direction: [0.0, 1.0, 0.0],
                up: [0.0, 0.0, 1.0],
                lens: Lens::Parallel(12.5),
            }),
            selected: vec!["3Cnd9seUnAlApJa3Bk_4Tr".into()],
            visible: false,
            except: vec!["1Cnd9seUnAlApJa3Bk_4Tr".into()],
            colors: vec![([255, 0, 16], vec!["2Cnd9seUnAlApJa3Bk_4Tr".into()])],
            lines: vec![[[0.0; 3], [1.0, 2.0, 3.0]]],
            planes: vec![[[0.0, 0.0, 2.0], [0.0, 0.0, 1.0]]],
            picture: Some(b"\x89PNG not really".to_vec()),
        };
        let t = Topic {
            guid: new_guid(),
            title: "Trou manquant <1>".into(),
            text: "Zwei\nZeilen & mehr".into(),
            kind: "Issue".into(),
            status: "Open".into(),
            priority: "High".into(),
            labels: vec!["Steel".into(), "Lot 1".into()],
            date: "2026-12-23T10:00:00Z".into(),
            author: "a@b.c".into(),
            due: "2027-01-10T00:00:00Z".into(),
            assigned: "d@e.f".into(),
            comments: vec![Comment {
                guid: new_guid(),
                date: "2026-12-23T11:00:00Z".into(),
                author: "a@b.c".into(),
                text: "Seen".into(),
                view: Some(view.guid.clone()),
            }],
            views: vec![view],
            ..Default::default()
        };
        let data = bytes(std::slice::from_ref(&t), &ModelFile::default()).unwrap();
        assert_eq!(read_bytes(data).unwrap(), [t]);
    }

    #[test]
    fn version_3() {
        let markup = r#"<Markup><Topic Guid="g" TopicType="Clash" TopicStatus="Open"><Title>T</Title>
            <Labels><Label>A</Label><Label>B</Label></Labels><CreationDate>2020-01-01T00:00:00Z</CreationDate>
            <CreationAuthor>x</CreationAuthor><Comments><Comment Guid="c"><Date>d</Date><Author>y</Author>
            <Comment>Hello</Comment></Comment></Comments>
            <Viewpoints><ViewPoint Guid="v"><Viewpoint>v.bcfv</Viewpoint></ViewPoint></Viewpoints></Topic></Markup>"#;
        let info = r#"<VisualizationInfo Guid="v"><Components><Coloring><Color Color="FF0000"><Components>
            <Component IfcGuid="q"/></Components></Color></Coloring><Visibility DefaultVisibility="true"/></Components>
            <PerspectiveCamera><CameraViewPoint><X>1</X><Y>2</Y><Z>3</Z></CameraViewPoint><CameraDirection><X>1</X><Y>0</Y><Z>0</Z>
            </CameraDirection><CameraUpVector><X>0</X><Y>0</Y><Z>1</Z></CameraUpVector><FieldOfView>60</FieldOfView></PerspectiveCamera></VisualizationInfo>"#;
        let t = read_bytes(zipped(&[
            ("bcf.version", "<Version/>"),
            ("g/markup.bcf", markup),
            ("g/v.bcfv", info),
        ]))
        .unwrap();
        assert_eq!(t[0].labels, ["A", "B"]);
        assert_eq!(t[0].comments.len(), 1);
        assert_eq!(t[0].comments[0].text, "Hello");
        let v = &t[0].views[0];
        assert_eq!(v.colors, [([255, 0, 0], vec!["q".to_string()])]);
        assert_eq!(v.camera.unwrap().lens, Lens::Perspective(60.0));
        assert!(v.visible);
    }

    #[test]
    fn not_a_bcf_file() {
        assert!(read_bytes(b"hello".to_vec()).is_err());
        assert!(read_bytes(zipped(&[("a.txt", "x")])).is_err());
    }
}
