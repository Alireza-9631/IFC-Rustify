//! Reading and writing small XML files.

use quick_xml::events::Event;

/// An element, without its namespace.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: String,
}

impl Node {
    pub fn parse(data: &[u8]) -> Result<Node, String> {
        let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
        let text = std::str::from_utf8(data).map_err(|_| "the XML is not UTF-8 text")?;
        let mut r = quick_xml::Reader::from_str(text);
        let mut stack = vec![Node::default()];
        let local = |n: &str| n.rsplit(':').next().unwrap_or("").to_string();
        loop {
            let at = r.buffer_position();
            let bad = |e: &dyn std::fmt::Display| format!("XML, near byte {at}: {e}");
            match r.read_event().map_err(|e| bad(&e))? {
                e @ (Event::Start(_) | Event::Empty(_)) => {
                    let (Event::Start(b) | Event::Empty(b)) = &e else {
                        unreachable!()
                    };
                    let mut n = Node {
                        name: local(b.name().as_ref().as_ref()),
                        ..Default::default()
                    };
                    for a in b.attributes() {
                        let a = a.map_err(|e| bad(&e))?;
                        let raw = a.value.to_string();
                        let v = quick_xml::escape::unescape(&raw).map_err(|e| bad(&e))?;
                        n.attrs
                            .push((local(a.key.as_ref().as_ref()), v.into_owned()));
                    }
                    if matches!(e, Event::Start(_)) {
                        // Nothing real is this deep.
                        if stack.len() > 200 {
                            return Err("the XML is nested too deeply".into());
                        }
                        stack.push(n);
                    } else {
                        stack.last_mut().unwrap().children.push(n);
                    }
                }
                Event::End(_) => {
                    let n = stack.pop().unwrap();
                    let Some(up) = stack.last_mut() else {
                        return Err("the XML has an end too many".into());
                    };
                    up.children.push(n);
                }
                Event::Text(t) => {
                    let raw = t.as_ref().to_string();
                    stack.last_mut().unwrap().text.push_str(&raw);
                }
                Event::CData(t) => {
                    let raw = t.as_ref().to_string();
                    stack.last_mut().unwrap().text.push_str(&raw);
                }
                Event::GeneralRef(g) => {
                    let raw = format!("&{};", AsRef::<str>::as_ref(&g));
                    let v = quick_xml::escape::unescape(&raw).map_err(|e| bad(&e))?;
                    stack.last_mut().unwrap().text.push_str(&v);
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if stack.len() != 1 {
            return Err("the XML is not complete".into());
        }
        let mut top = stack.pop().unwrap();
        top.children.pop().ok_or("the XML is empty".into())
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        let a = self.attrs.iter().find(|a| a.0.eq_ignore_ascii_case(name));
        a.map(|a| a.1.as_str())
    }

    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of a child; empty if there is none.
    pub fn text_of(&self, name: &str) -> String {
        self.child(name)
            .map_or(String::new(), |c| c.text.trim().to_string())
    }
}

/// Writes elements with indentation.
pub struct Writer {
    out: String,
    open: Vec<&'static str>,
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\t' => out.push(c),
            // Not allowed in XML.
            c if (c as u32) < 32 => {}
            c => out.push(c),
        }
    }
    out
}

impl Default for Writer {
    fn default() -> Self {
        Writer {
            out: "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n".into(),
            open: Vec::new(),
        }
    }
}

impl Writer {
    fn tag(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.out.push_str(&"  ".repeat(self.open.len()));
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs {
            let v = escape(v).replace('\n', "&#10;");
            self.out.push_str(&format!(" {k}=\"{v}\""));
        }
    }

    pub fn start(&mut self, name: &'static str, attrs: &[(&str, &str)]) {
        self.tag(name, attrs);
        self.out.push_str(">\n");
        self.open.push(name);
    }

    pub fn end(&mut self) {
        let name = self.open.pop().unwrap_or("");
        self.out.push_str(&"  ".repeat(self.open.len()));
        self.out.push_str(&format!("</{name}>\n"));
    }

    pub fn empty(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.tag(name, attrs);
        self.out.push_str("/>\n");
    }

    pub fn text(&mut self, name: &str, text: &str) {
        self.tag(name, &[]);
        self.out.push_str(&format!(">{}</{name}>\n", escape(text)));
    }

    /// Only if there is a text.
    pub fn maybe(&mut self, name: &str, text: &str) {
        if !text.is_empty() {
            self.text(name, text);
        }
    }

    pub fn finish(mut self) -> String {
        while !self.open.is_empty() {
            self.end();
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let mut w = Writer::default();
        w.start("A", &[("x", "1 < \"2\"\n3")]);
        w.text("B", "é & <c>\nd");
        w.empty("C", &[]);
        let s = w.finish();
        let n = Node::parse(s.as_bytes()).unwrap();
        assert_eq!(n.attr("x"), Some("1 < \"2\"\n3"));
        assert_eq!(n.text_of("B"), "é & <c>\nd");
        assert_eq!(n.children.len(), 2);
    }

    #[test]
    fn namespaces_and_broken_files() {
        let n = Node::parse(b"\xef\xbb\xbf<a:x xmlns:a='u'><a:y>&#233;<![CDATA[<]]></a:y></a:x>");
        assert_eq!(n.unwrap().text_of("y"), "é<");
        assert!(Node::parse(b"<a><b></a>").is_err());
        assert!(Node::parse(b"<a>").is_err());
        assert!(Node::parse(b"").is_err());
    }
}
