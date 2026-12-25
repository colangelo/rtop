// rtop's own (not ported). Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! The part of TOML that rtop.toml uses, read with the place of everything, so that one value can be changed and the rest
//! of the file stays. What is not read is a `Bad` line, never lost. Works on bytes: a text may
//! hold bytes that are not UTF-8, as in btop's format.

use std::ops::Range;

use crate::tools::{from_bytes, to_bytes};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(i64),
    Bool(bool),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// `[a.b]`
    Section(Vec<String>),
    /// `key = value`. <notes>: the comments inside a list
    Setting {
        key: String,
        value: Value,
        notes: Vec<Range<usize>>,
    },
    /// Not read, and why. <key> where the line has a name and an equals sign; <section> where it starts like a section
    Bad {
        key: Option<String>,
        section: bool,
        why: String,
    },
}

/// A section, a setting or a line that is not read. Empty lines and comments are left out
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// From 1
    pub number: usize,
    /// All of it, from the start of its first line to after its last line end
    pub span: Range<usize>,
    /// The value alone, or what stands in its place
    pub at: Range<usize>,
    pub item: Item,
}

/// Why something is not read, and where the next line to read starts, if that is not the next one
struct Fault {
    why: String,
    resume: Option<usize>,
}

fn fault<T>(why: impl Into<String>) -> Result<T, Fault> {
    Err(Fault {
        why: why.into(),
        resume: None,
    })
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.p).copied()
    }

    fn starts(&self, with: &[u8]) -> bool {
        self.b[self.p..].starts_with(with)
    }

    fn blanks(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.p += 1;
        }
    }

    fn at_line_end(&self) -> bool {
        matches!(
            &self.b[self.p..],
            [] | [b'\n', ..] | [b'\r', b'\n', ..] | [b'\r']
        )
    }

    /// To the end of this line, before its line end
    fn skip_text(&mut self) {
        while !self.at_line_end() {
            self.p += 1;
        }
    }

    fn skip_line_end(&mut self) {
        if self.starts(b"\r\n") {
            self.p += 2;
        } else if self.p < self.b.len() && self.at_line_end() {
            self.p += 1;
        }
    }

    /// Only blanks and a comment may follow
    fn rest(&mut self) -> Result<(), Fault> {
        self.blanks();
        if self.peek() == Some(b'#') {
            self.skip_text();
        }
        if self.at_line_end() {
            Ok(())
        } else {
            fault("something follows the end")
        }
    }

    fn bare(&mut self) -> String {
        let start = self.p;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            self.p += 1;
        }
        from_bytes(&self.b[start..self.p])
    }

    fn name(&mut self) -> Result<String, Fault> {
        match self.peek() {
            Some(b'"') => self.text(),
            Some(b'\'') => self.plain_text(),
            _ => match self.bare() {
                name if name.is_empty() => fault("a name is missing"),
                name => Ok(name),
            },
        }
    }

    /// `"…"` with escapes
    fn text(&mut self) -> Result<String, Fault> {
        self.p += 1;
        let mut out = Vec::new();
        loop {
            if self.at_line_end() {
                return fault("a text without its end");
            }
            let c = self.b[self.p];
            self.p += 1;
            match c {
                b'"' => return Ok(from_bytes(&out)),
                b'\\' => {
                    let code = self.peek().unwrap_or(b'\n');
                    self.p += usize::from(!self.at_line_end());
                    let digits = match code {
                        b'x' => 2,
                        b'u' => 4,
                        b'U' => 8,
                        _ => 0,
                    };
                    let c = match code {
                        b'b' => '\x08',
                        b't' => '\t',
                        b'n' => '\n',
                        b'f' => '\x0c',
                        b'r' => '\r',
                        b'e' => '\x1b',
                        b'"' | b'\\' => char::from(code),
                        _ if digits > 0 => {
                            let hex = self.b.get(self.p..self.p + digits);
                            let hex = hex.filter(|h| h.iter().all(u8::is_ascii_hexdigit));
                            let found = hex
                                .and_then(|h| std::str::from_utf8(h).ok())
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                                .and_then(char::from_u32);
                            let Some(found) = found else {
                                return fault("a \\u that names no character");
                            };
                            self.p += digits;
                            found
                        }
                        _ => return fault("a \\ with a letter that means nothing; write \\\\"),
                    };
                    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                _ => out.push(c),
            }
        }
    }

    /// `'…'`, as it stands
    fn plain_text(&mut self) -> Result<String, Fault> {
        self.p += 1;
        let start = self.p;
        while self.peek() != Some(b'\'') {
            if self.at_line_end() {
                return fault("a text without its end");
            }
            self.p += 1;
        }
        self.p += 1;
        Ok(from_bytes(&self.b[start..self.p - 1]))
    }

    /// `"""…"""` or `'''…'''`: not read, but its lines are no settings
    fn long_text(&mut self) -> Fault {
        let quotes = &self.b[self.p..self.p + 3];
        let inside = &self.b[self.p + 3..];
        let why = "a text over several lines is not read".to_string();
        let resume = inside
            .windows(3)
            .position(|w| w == quotes)
            .map(|end| self.next_line(self.p + 3 + end + 3));
        Fault { why, resume }
    }

    fn next_line(&self, from: usize) -> usize {
        let more = self.b[from..].iter().position(|&c| c == b'\n');
        more.map_or(self.b.len(), |i| from + i + 1)
    }

    /// `["a", "b"]`, also over several lines
    fn list(&mut self, notes: &mut Vec<Range<usize>>) -> Result<Vec<String>, Fault> {
        const UNFINISHED: &str = "a list without its end, or something in it that is no text";
        self.p += 1;
        let mut items = Vec::new();
        let mut comma = true;
        loop {
            self.blanks();
            match self.peek() {
                Some(b'#') => {
                    let start = self.p;
                    self.skip_text();
                    notes.push(start..self.p);
                }
                Some(b'\n' | b'\r') if self.at_line_end() => self.skip_line_end(),
                Some(b']') => {
                    self.p += 1;
                    return Ok(items);
                }
                Some(b',') if !comma => {
                    self.p += 1;
                    comma = true;
                }
                Some(b'"' | b'\'') if comma => {
                    if self.starts(b"\"\"\"") || self.starts(b"'''") {
                        return Err(self.long_text());
                    }
                    let item = if self.peek() == Some(b'"') {
                        self.text()
                    } else {
                        self.plain_text()
                    };
                    items.push(item.or_else(|_| fault(UNFINISHED))?);
                    comma = false;
                }
                _ => return fault(UNFINISHED),
            }
        }
    }

    fn value(&mut self, notes: &mut Vec<Range<usize>>) -> Result<Value, Fault> {
        match self.peek() {
            Some(b'"' | b'\'') if self.starts(b"\"\"\"") || self.starts(b"'''") => {
                Err(self.long_text())
            }
            Some(b'"') => self.text().map(Value::Text),
            Some(b'\'') => self.plain_text().map(Value::Text),
            Some(b'[') => self.list(notes).map(Value::List),
            _ if self.at_line_end() || self.peek() == Some(b'#') => fault("the value is missing"),
            _ => {
                let start = self.p;
                while !self.at_line_end() && !matches!(self.peek(), Some(b' ' | b'\t' | b'#')) {
                    self.p += 1;
                }
                word(&from_bytes(&self.b[start..self.p]))
            }
        }
    }

    /// One line that is neither empty nor a comment
    fn item(&mut self) -> (Item, Range<usize>, Option<usize>) {
        let start = self.p;
        if self.peek() == Some(b'[') {
            let item = self.section();
            let resume = item.as_ref().err().and_then(|f| f.resume);
            let item = item.map_or_else(
                |f| Item::Bad {
                    key: None,
                    section: true,
                    why: f.why,
                },
                Item::Section,
            );
            return (item, start..self.p, resume);
        }
        let key = match self.name() {
            Ok(key) => key,
            Err(f) => return (bad(None, f.why), start..start, None),
        };
        self.blanks();
        if self.peek() == Some(b'.') {
            let why = "a name with a dot is not read; write the section above it".to_string();
            return (bad(None, why), start..start, None);
        }
        if self.peek() != Some(b'=') {
            return (bad(None, "an equals sign is missing"), start..start, None);
        }
        self.p += 1;
        self.blanks();
        let from = self.p;
        let mut notes = Vec::new();
        let value = self.value(&mut notes);
        let to = self.p;
        match value {
            Ok(value) => match self.rest() {
                Ok(()) => (Item::Setting { key, value, notes }, from..to, None),
                Err(f) => (bad(Some(key), f.why), from..usize::MAX, None),
            },
            Err(f) => {
                // a single word is all there is to replace; of anything else the end is not known
                let word = !matches!(self.b.get(from), Some(b'"' | b'\'' | b'['));
                let to = if word && self.rest().is_ok() {
                    to
                } else {
                    usize::MAX
                };
                (bad(Some(key), f.why), from..to, f.resume)
            }
        }
    }

    fn section(&mut self) -> Result<Vec<String>, Fault> {
        self.p += 1;
        if self.peek() == Some(b'[') {
            return fault("[[ ]] is not read");
        }
        let mut path = Vec::new();
        loop {
            self.blanks();
            path.push(self.name()?);
            self.blanks();
            match self.peek() {
                Some(b'.') => self.p += 1,
                Some(b']') => break,
                _ => return fault("a section without its ]"),
            }
        }
        self.p += 1;
        self.rest()?;
        Ok(path)
    }
}

fn bad(key: Option<String>, why: impl Into<String>) -> Item {
    Item::Bad {
        key,
        section: false,
        why: why.into(),
    }
}

/// A value without quotes: a number, true or false
fn word(word: &str) -> Result<Value, Fault> {
    match word {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "True" | "False" | "TRUE" | "FALSE" => {
            return fault("true and false are written in small letters");
        }
        _ => {}
    }
    let digits = word.strip_prefix(['+', '-']).unwrap_or(word);
    let whole = digits.split('_').all(|part| !part.is_empty())
        && digits.bytes().all(|c| c.is_ascii_digit() || c == b'_')
        && (digits.len() == 1 || !digits.starts_with('0'));
    if whole {
        return match word.replace('_', "").parse() {
            Ok(number) => Ok(Value::Number(number)),
            Err(_) => fault("the number is too large"),
        };
    }
    if digits.starts_with(|c: char| c.is_ascii_digit()) || word.starts_with('{') {
        fault("only texts, whole numbers, true, false and lists of texts are read")
    } else {
        fault("a text needs quotes")
    }
}

/// Everything in <text> that is no comment and no empty line
pub fn read(text: &[u8]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut r = Reader { b: text, p: 0 };
    let (mut number, mut counted) = (1, 0);
    if r.starts(b"\xef\xbb\xbf") {
        r.p = 3;
    }
    while r.p < text.len() {
        let start = r.p;
        r.blanks();
        if r.at_line_end() || r.peek() == Some(b'#') {
            r.skip_text();
            r.skip_line_end();
            continue;
        }
        let first_end = r.next_line(start);
        let (item, at, resume) = r.item();
        r.p = match (&item, resume) {
            (_, Some(p)) => p,
            (Item::Bad { .. }, None) => first_end,
            _ => r.next_line(r.p),
        };
        number += text[counted..start].iter().filter(|&&c| c == b'\n').count();
        counted = start;
        let mut to = at.end;
        if to == usize::MAX {
            to = r.p;
            while to > at.start && matches!(text[to - 1], b'\n' | b'\r') {
                to -= 1;
            }
        }
        lines.push(Line {
            number,
            span: start..r.p,
            at: at.start..to,
            item,
        });
    }
    lines
}

/// `"…"` with what needs an escape escaped
pub fn quoted(text: &str) -> Vec<u8> {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out += "\\\"",
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            c if c.is_ascii_control() => out += &format!("\\u{:04X}", u32::from(c)),
            c => out.push(c),
        }
    }
    out.push('"');
    to_bytes(&out).into_owned()
}

/// The value as it is written
pub fn written(value: &Value) -> Vec<u8> {
    match value {
        Value::Text(text) => quoted(text),
        Value::Number(number) => number.to_string().into_bytes(),
        Value::Bool(value) => value.to_string().into_bytes(),
        Value::List(items) => {
            let items: Vec<Vec<u8>> = items.iter().map(|item| quoted(item)).collect();
            [b"[", items.join(&b", "[..]).as_slice(), b"]"].concat()
        }
    }
}

/// A name in a section's brackets, in quotes where it needs them
pub fn written_name(name: &str) -> Vec<u8> {
    let bare = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    if !name.is_empty() && name.bytes().all(bare) {
        name.as_bytes().to_vec()
    } else {
        quoted(name)
    }
}

/// The line end that <text> uses
pub fn line_end(text: &[u8]) -> &'static [u8] {
    match text.iter().position(|&c| c == b'\n') {
        Some(i) if i > 0 && text[i - 1] == b'\r' => b"\r\n",
        _ => b"\n",
    }
}

/// <text> with each range replaced. The ranges do not overlap; of several at one place the first comes first
pub fn replaced(text: &[u8], mut edits: Vec<(Range<usize>, Vec<u8>)>) -> Vec<u8> {
    edits.sort_by_key(|e| (e.0.start, e.0.end));
    let mut out = Vec::with_capacity(text.len() + 64);
    let mut p = 0;
    for (range, new) in edits {
        out.extend_from_slice(&text[p..range.start]);
        out.extend_from_slice(&new);
        p = range.end;
    }
    out.extend_from_slice(&text[p..]);
    out
}

/// The edits that give <line> another value. Comments inside its list move above it
pub fn new_value(text: &[u8], line: &Line, value: &Value) -> Vec<(Range<usize>, Vec<u8>)> {
    let mut edits = Vec::new();
    if let Item::Setting { notes, .. } = &line.item {
        for note in notes {
            let moved = [&text[note.clone()], line_end(text)].concat();
            edits.push((line.span.start..line.span.start, moved));
        }
    }
    edits.push((line.at.clone(), written(value)));
    edits
}

/// The edit that puts whole lines at <at>, the start of a line or the end of the text
pub fn new_lines(text: &[u8], at: usize, lines: &[Vec<u8>]) -> (Range<usize>, Vec<u8>) {
    let end = line_end(text);
    let mut new = Vec::new();
    match text[..at].last() {
        None | Some(b'\n') => {}
        Some(b'\r') => new.push(b'\n'),
        Some(_) => new.extend_from_slice(end),
    }
    for line in lines {
        new.extend_from_slice(line);
        new.extend_from_slice(end);
    }
    (at..at, new)
}
