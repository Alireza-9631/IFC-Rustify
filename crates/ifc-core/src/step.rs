//! Low-level STEP (ISO 10303-21) text handling: record indexing, parameter values,
//! string encoding and reference scanning.
//!
//! The indexer only finds where each `#id=TYPE(...);` record starts and ends. Parameters are
//! parsed on demand, so opening a multi-gigabyte file stays fast and light on memory.

use memchr::{memchr, memchr2};
use rustc_hash::FxHashMap;

/// One `#id=TYPE(...);` record in the file.
#[derive(Clone, Copy, Debug)]
pub struct Rec {
    /// Byte offset of the `#`.
    pub start: u64,
    /// Length up to and including the closing `;`.
    pub len: u32,
    /// Interned type name index.
    pub ty: u16,
    /// Offset of the opening `(` of the parameters, relative to `start`.
    pub pofs: u16,
}

pub struct Indexed {
    pub recs: Vec<Rec>,
    pub ids: Vec<u64>,
    /// Interned type names, uppercase (`IFCWALL`). Index = `Rec::ty`.
    pub type_names: Vec<String>,
    /// First identifier of `FILE_SCHEMA`, e.g. `IFC4`.
    pub schema_id: String,
}

pub const COMPLEX_TYPE: &str = "<COMPLEX>";

/// Returns the index of the `;` ending the statement that starts at or before `i`,
/// skipping over quoted strings (`''` is an escaped quote).
pub fn find_statement_end(data: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let p = i + memchr2(b'\'', b';', &data[i..])?;
        if data[p] == b';' {
            return Some(p);
        }
        i = skip_string(data, p)?;
    }
}

/// `q` is the index of an opening quote; returns the index just after the closing quote.
#[inline]
fn skip_string(data: &[u8], q: usize) -> Option<usize> {
    let mut j = q + 1;
    loop {
        let c = j + memchr(b'\'', &data[j..])?;
        if data.get(c + 1) == Some(&b'\'') {
            j = c + 2;
        } else {
            return Some(c + 1);
        }
    }
}

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// Builds the record index of a STEP file. `progress` receives values from 0.0 to 1.0.
pub fn index(data: &[u8], progress: &mut dyn FnMut(f32)) -> Result<Indexed, String> {
    let len = data.len();
    let mut recs = Vec::with_capacity(len / 80);
    let mut ids = Vec::with_capacity(len / 80);
    let mut type_names: Vec<String> = Vec::new();
    let mut by_raw: FxHashMap<&[u8], u16> = FxHashMap::default();
    let mut by_upper: FxHashMap<String, u16> = FxHashMap::default();
    let mut schema_id = String::new();
    let mut last_report = 0usize;
    let mut i = 0usize;

    while i < len {
        // Skip whitespace and comments between statements.
        while i < len && is_ws(data[i]) {
            i += 1;
        }
        if i >= len {
            break;
        }
        if data[i..].starts_with(b"/*") {
            match memchr::memmem::find(&data[i + 2..], b"*/") {
                Some(p) => {
                    i += p + 4;
                    continue;
                }
                None => break,
            }
        }
        if i - last_report > (32 << 20) {
            last_report = i;
            progress(i as f32 / len as f32);
        }

        if data[i] == b'#' {
            let start = i;
            let mut j = i + 1;
            let mut id: u64 = 0;
            while j < len && data[j].is_ascii_digit() {
                id = id.wrapping_mul(10).wrapping_add((data[j] - b'0') as u64);
                j += 1;
            }
            while j < len && is_ws(data[j]) {
                j += 1;
            }
            if j >= len || data[j] != b'=' {
                return Err(format!("malformed record at byte {start}"));
            }
            j += 1;
            while j < len && is_ws(data[j]) {
                j += 1;
            }
            let (ty_raw, mut p) = if data.get(j) == Some(&b'(') {
                (COMPLEX_TYPE.as_bytes(), j)
            } else {
                let ts = j;
                while j < len && (data[j].is_ascii_alphanumeric() || data[j] == b'_') {
                    j += 1;
                }
                (&data[ts..j], j)
            };
            while p < len && is_ws(data[p]) {
                p += 1;
            }
            let end = find_statement_end(data, p)
                .ok_or_else(|| format!("unterminated record #{id} at byte {start}"))?;
            let ty = match by_raw.get(ty_raw) {
                Some(&t) => t,
                None => {
                    let upper = String::from_utf8_lossy(ty_raw).to_ascii_uppercase();
                    let t = match by_upper.get(&upper) {
                        Some(&t) => t,
                        None => {
                            let t = u16::try_from(type_names.len())
                                .map_err(|_| "too many entity types")?;
                            type_names.push(upper.clone());
                            by_upper.insert(upper, t);
                            t
                        }
                    };
                    by_raw.insert(ty_raw, t);
                    t
                }
            };
            let rlen =
                u32::try_from(end + 1 - start).map_err(|_| format!("record #{id} is too long"))?;
            let pofs =
                u16::try_from(p - start).map_err(|_| format!("record #{id}: malformed header"))?;
            recs.push(Rec {
                start: start as u64,
                len: rlen,
                ty,
                pofs,
            });
            ids.push(id);
            i = end + 1;
        } else {
            // Keyword statement: ISO-10303-21, HEADER, FILE_SCHEMA(...), ENDSEC, DATA, END-ISO...
            let end = find_statement_end(data, i).unwrap_or(len);
            let stmt = &data[i..end];
            if stmt.len() >= 11 && stmt[..11].eq_ignore_ascii_case(b"FILE_SCHEMA") {
                if let Some(q) = memchr(b'\'', stmt) {
                    if let Some(e) = memchr(b'\'', &stmt[q + 1..]) {
                        schema_id = String::from_utf8_lossy(&stmt[q + 1..q + 1 + e])
                            .trim()
                            .to_string();
                    }
                }
            }
            i = end + 1;
        }
    }
    progress(1.0);
    Ok(Indexed {
        recs,
        ids,
        type_names,
        schema_id,
    })
}

/// Calls `f` with every `#id` reference in a parameter list (strings are skipped).
#[inline]
pub fn for_each_ref(s: &[u8], mut f: impl FnMut(u64)) {
    let mut i = 0;
    while let Some(r) = memchr2(b'\'', b'#', &s[i..]) {
        let p = i + r;
        if s[p] == b'\'' {
            match skip_string(s, p) {
                Some(n) => i = n,
                None => return,
            }
        } else {
            let mut j = p + 1;
            let mut id: u64 = 0;
            while j < s.len() && s[j].is_ascii_digit() {
                id = id.wrapping_mul(10).wrapping_add((s[j] - b'0') as u64);
                j += 1;
            }
            if j > p + 1 {
                f(id);
            }
            i = j;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------------------------

/// A parameter value. Strings and reals keep their exact original text, so writing a record
/// back out reproduces it byte for byte.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Value {
    Null,
    Derived,
    Int(i64),
    /// Original text, e.g. `0.5` or `1.E-5`.
    Real(String),
    /// Raw escaped bytes between the quotes.
    Str(Vec<u8>),
    /// Without the dots, e.g. `T` or `NOTDEFINED`.
    Enum(String),
    /// Raw text between the double quotes.
    Binary(String),
    Ref(u64),
    List(Vec<Value>),
    /// e.g. `IFCLABEL('x')`.
    Typed(String, Box<Value>),
}

impl Value {
    pub fn string(s: &str) -> Value {
        Value::Str(encode_string(s))
    }

    pub fn as_ref_id(&self) -> Option<u64> {
        match self {
            Value::Ref(r) => Some(*r),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<String> {
        match self {
            Value::Str(s) => Some(decode_string(s)),
            Value::Typed(_, v) => v.as_str(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Real(r) => r.parse().ok(),
            Value::Typed(_, v) => v.as_f64(),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }

    /// Human-readable text for display.
    pub fn display(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Derived => "*".into(),
            Value::Int(i) => i.to_string(),
            Value::Real(r) => match r.parse::<f64>() {
                Ok(f) => {
                    let s = format!("{f}");
                    if s.len() > 14 {
                        format!("{f:.6}")
                    } else {
                        s
                    }
                }
                Err(_) => r.clone(),
            },
            Value::Str(s) => decode_string(s),
            Value::Enum(e) => e.clone(),
            Value::Binary(b) => format!("\"{b}\""),
            Value::Ref(r) => format!("#{r}"),
            Value::List(l) => {
                let mut out = String::from("(");
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if out.len() > 200 {
                        out.push_str("…");
                        break;
                    }
                    out.push_str(&v.display());
                }
                out.push(')');
                out
            }
            Value::Typed(_, v) => v.display(),
        }
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.push(b'$'),
            Value::Derived => out.push(b'*'),
            Value::Int(i) => out.extend_from_slice(i.to_string().as_bytes()),
            Value::Real(r) => out.extend_from_slice(r.as_bytes()),
            Value::Str(s) => {
                out.push(b'\'');
                out.extend_from_slice(s);
                out.push(b'\'');
            }
            Value::Enum(e) => {
                out.push(b'.');
                out.extend_from_slice(e.as_bytes());
                out.push(b'.');
            }
            Value::Binary(b) => {
                out.push(b'"');
                out.extend_from_slice(b.as_bytes());
                out.push(b'"');
            }
            Value::Ref(r) => {
                out.push(b'#');
                out.extend_from_slice(r.to_string().as_bytes());
            }
            Value::List(l) => write_list(l, out),
            Value::Typed(name, v) => {
                out.extend_from_slice(name.as_bytes());
                out.push(b'(');
                v.write(out);
                out.push(b')');
            }
        }
    }
}

/// Ids a reference or a list of references points at.
pub fn ref_ids(v: &Value) -> Vec<u64> {
    match v {
        Value::Ref(id) => vec![*id],
        Value::List(l) => l.iter().filter_map(|x| x.as_ref_id()).collect(),
        // e.g. IFCPROPERTYSETDEFINITIONSET((#1,#2))
        Value::Typed(_, v) => ref_ids(v),
        _ => Vec::new(),
    }
}

pub fn write_list(l: &[Value], out: &mut Vec<u8>) {
    out.push(b'(');
    for (i, v) in l.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        v.write(out);
    }
    out.push(b')');
}

/// Parses a parameter list starting at `(`.
pub fn parse_params(s: &[u8]) -> Result<Vec<Value>, String> {
    let mut p = Parser { s, i: 0 };
    p.ws();
    match p.value()? {
        Value::List(l) => Ok(l),
        _ => Err("expected a parameter list".into()),
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && is_ws(self.s[self.i]) {
            self.i += 1;
        }
    }

    fn err(&self, what: &str) -> String {
        format!("{what} at offset {}", self.i)
    }

    fn value(&mut self) -> Result<Value, String> {
        self.ws();
        let c = *self
            .s
            .get(self.i)
            .ok_or_else(|| self.err("unexpected end"))?;
        match c {
            b'(' => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b')') {
                    self.i += 1;
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b')') => {
                            self.i += 1;
                            return Ok(Value::List(items));
                        }
                        _ => return Err(self.err("expected , or )")),
                    }
                }
            }
            b'$' => {
                self.i += 1;
                Ok(Value::Null)
            }
            b'*' => {
                self.i += 1;
                Ok(Value::Derived)
            }
            b'#' => {
                let st = self.i + 1;
                self.i += 1;
                while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                    self.i += 1;
                }
                let id = std::str::from_utf8(&self.s[st..self.i])
                    .ok()
                    .and_then(|t| t.parse().ok())
                    .ok_or_else(|| self.err("bad reference"))?;
                Ok(Value::Ref(id))
            }
            b'\'' => {
                let end =
                    skip_string(self.s, self.i).ok_or_else(|| self.err("unterminated string"))?;
                let v = Value::Str(self.s[self.i + 1..end - 1].to_vec());
                self.i = end;
                Ok(v)
            }
            b'.' => {
                let st = self.i + 1;
                let e = memchr(b'.', &self.s[st..]).ok_or_else(|| self.err("unterminated enum"))?;
                self.i = st + e + 1;
                Ok(Value::Enum(
                    String::from_utf8_lossy(&self.s[st..st + e]).into_owned(),
                ))
            }
            b'"' => {
                let st = self.i + 1;
                let e =
                    memchr(b'"', &self.s[st..]).ok_or_else(|| self.err("unterminated binary"))?;
                self.i = st + e + 1;
                Ok(Value::Binary(
                    String::from_utf8_lossy(&self.s[st..st + e]).into_owned(),
                ))
            }
            b'+' | b'-' | b'0'..=b'9' => {
                let st = self.i;
                self.i += 1;
                let mut real = false;
                while self.i < self.s.len() {
                    match self.s[self.i] {
                        b'0'..=b'9' => {}
                        b'.' | b'E' | b'e' => real = true,
                        b'+' | b'-' if matches!(self.s[self.i - 1], b'E' | b'e') => {}
                        _ => break,
                    }
                    self.i += 1;
                }
                let t = std::str::from_utf8(&self.s[st..self.i]).unwrap_or("0");
                if real {
                    Ok(Value::Real(t.to_string()))
                } else {
                    match t.parse() {
                        Ok(v) => Ok(Value::Int(v)),
                        Err(_) => Ok(Value::Real(t.to_string())),
                    }
                }
            }
            c if c.is_ascii_alphabetic() => {
                let st = self.i;
                while self.i < self.s.len()
                    && (self.s[self.i].is_ascii_alphanumeric() || self.s[self.i] == b'_')
                {
                    self.i += 1;
                }
                let name = String::from_utf8_lossy(&self.s[st..self.i]).into_owned();
                self.ws();
                if self.s.get(self.i) != Some(&b'(') {
                    return Err(self.err("expected ( after type name"));
                }
                self.i += 1;
                let inner = self.value()?;
                self.ws();
                if self.s.get(self.i) != Some(&b')') {
                    return Err(self.err("expected ) after typed value"));
                }
                self.i += 1;
                Ok(Value::Typed(name, Box::new(inner)))
            }
            _ => Err(self.err("unexpected character")),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------------------------

/// Decodes a raw STEP string (without quotes): `''`, `\\`, `\X2\…\X0\`, `\X4\…\X0\`, `\X\hh`,
/// `\S\c`. Raw non-ASCII bytes are read as UTF-8 if valid, otherwise as ISO 8859-1.
pub fn decode_string(raw: &[u8]) -> String {
    let utf8 = std::str::from_utf8(raw).is_ok();
    if !raw.iter().any(|&b| b == b'\\' || b == b'\'' || b >= 0x80) {
        return String::from_utf8_lossy(raw).into_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let hex =
        |s: &[u8]| -> Option<u32> { u32::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok() };
    while i < raw.len() {
        let b = raw[i];
        if b == b'\'' && raw.get(i + 1) == Some(&b'\'') {
            out.push('\'');
            i += 2;
        } else if b == b'\\' {
            let rest = &raw[i..];
            if rest.starts_with(b"\\\\") {
                out.push('\\');
                i += 2;
            } else if rest.starts_with(b"\\X2\\") || rest.starts_with(b"\\X4\\") {
                let w = if rest[2] == b'2' { 4 } else { 8 };
                let mut j = i + 4;
                let mut units: Vec<u16> = Vec::new();
                while j + w <= raw.len() && !raw[j..].starts_with(b"\\X0\\") {
                    match hex(&raw[j..j + w]) {
                        Some(v) if w == 4 => units.push(v as u16),
                        Some(v) => {
                            let mut buf = [0u16; 2];
                            if let Some(c) = char::from_u32(v) {
                                units.extend_from_slice(c.encode_utf16(&mut buf));
                            }
                        }
                        None => break,
                    }
                    j += w;
                }
                out.push_str(&String::from_utf16_lossy(&units));
                i = if raw[j..].starts_with(b"\\X0\\") {
                    j + 4
                } else {
                    j
                };
            } else if rest.starts_with(b"\\X\\") && rest.len() >= 5 {
                if let Some(v) = hex(&rest[3..5]) {
                    out.push(char::from_u32(v).unwrap_or('?'));
                }
                i += 5;
            } else if rest.starts_with(b"\\S\\") && rest.len() >= 4 {
                out.push(char::from_u32(rest[3] as u32 + 128).unwrap_or('?'));
                i += 4;
            } else if rest.len() >= 4 && rest[1] == b'P' && rest[3] == b'\\' {
                i += 4; // code page switch, ignored
            } else {
                out.push('\\');
                i += 1;
            }
        } else if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if utf8 {
            let s = std::str::from_utf8(&raw[i..]).unwrap_or_default();
            let c = s.chars().next().unwrap_or('?');
            out.push(c);
            i += c.len_utf8().max(1);
        } else {
            out.push(b as char); // ISO 8859-1
            i += 1;
        }
    }
    out
}

/// Encodes text as a raw STEP string (without quotes). Non-ASCII characters become `\X2\…\X0\`.
pub fn encode_string(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut wide: Vec<u16> = Vec::new();
    let flush = |wide: &mut Vec<u16>, out: &mut Vec<u8>| {
        if !wide.is_empty() {
            out.extend_from_slice(b"\\X2\\");
            for u in wide.iter() {
                out.extend_from_slice(format!("{u:04X}").as_bytes());
            }
            out.extend_from_slice(b"\\X0\\");
            wide.clear();
        }
    };
    for c in s.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut wide, &mut out);
            match c {
                '\'' => out.extend_from_slice(b"''"),
                '\\' => out.extend_from_slice(b"\\\\"),
                _ => out.push(c as u8),
            }
        } else {
            let mut buf = [0u16; 2];
            wide.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut wide, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_roundtrip() {
        for s in ["plain", "it's", "back\\slash", "Ébène 床 😀", ""] {
            assert_eq!(decode_string(&encode_string(s)), s);
        }
        assert_eq!(decode_string(b"\\X\\E9t\\X2\\00E9\\X0\\"), "été");
        assert_eq!(decode_string("café".as_bytes()), "café");
        assert_eq!(decode_string(&[b'c', b'a', b'f', 0xE9]), "café");
    }

    #[test]
    fn params_roundtrip() {
        let src = b"('2O2Fr$t4X7Zf8NOew3FLOH',#5,'Wall ''A''',$,*,.T.,(#1,#2),IFCLABEL('x'),1.E-5,-3,\"0F\",())";
        let v = parse_params(src).unwrap();
        assert_eq!(v.len(), 12);
        assert_eq!(v[1], Value::Ref(5));
        assert_eq!(v[2].as_str().unwrap(), "Wall 'A'");
        assert_eq!(v[8], Value::Real("1.E-5".into()));
        assert_eq!(v[9], Value::Int(-3));
        let mut out = Vec::new();
        write_list(&v, &mut out);
        assert_eq!(out, src.to_vec());
    }

    #[test]
    fn index_and_refs() {
        let f = b"ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n#1=IFCWALL('a;b',#2, (#3 ,#4));\n#2 = IFCX('#99');\nENDSEC;\nEND-ISO-10303-21;\n";
        let ix = index(f, &mut |_| {}).unwrap();
        assert_eq!(ix.schema_id, "IFC4");
        assert_eq!(ix.ids, vec![1, 2]);
        assert_eq!(ix.type_names[ix.recs[0].ty as usize], "IFCWALL");
        let r = ix.recs[0];
        let params = &f[(r.start + r.pofs as u64) as usize..(r.start + r.len as u64 - 1) as usize];
        let mut refs = Vec::new();
        for_each_ref(params, |id| refs.push(id));
        assert_eq!(refs, vec![2, 3, 4]);
        let r = ix.recs[1];
        let params = &f[(r.start + r.pofs as u64) as usize..(r.start + r.len as u64 - 1) as usize];
        refs.clear();
        for_each_ref(params, |id| refs.push(id));
        assert!(refs.is_empty());
    }
}
