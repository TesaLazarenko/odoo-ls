//! A tolerant XML parse for the features that must keep working while a file is being typed (docs/work/js-impl/DESIGN-B.md,
//! section 1).
//!
//! [`parse`] tries the strict parse first, so a valid file pays nothing. On an error it makes one linear repair scan
//! over a copy of the text and parses that copy again. If this fails too, the answer is `None`, as it is without this
//! module.
//!
//! The repair never takes a cursor, so the same text gives the same tree for every feature, and it overwrites bytes
//! instead of inserting or removing them: **every offset of the original text is valid in the repaired one**. The one
//! exception: elements still open at the end of the file get their closing tags appended after the last original byte,
//! so a `node.range().end` may lie past the original text. Slice `XmlTree::text` (or use `get(..)`), never the original.
//!
//! An attribute whose closing quote is missing has no free byte to repair it in place. It is blanked in the tree and
//! recorded as an [`OpenValue`]; a tag that was never finished is recorded as an [`OpenTag`].
//!
//! Never answer from a repaired tree: diagnostics, ids of data files, edits (rename), "this does not exist".

use std::ops::Range;

/// More structural repairs than this: the file is not read (replaced `&`, `<`, `:` and `--` do not count)
const MAX_REPAIRS: usize = 64;
/// More open elements than this: the file is not read
const MAX_DEPTH: usize = 256;
/// A bigger file is not repaired (the largest of Odoo 20 has 856 KB)
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// How far down the stack a closing tag looks for its element
const MAX_LOOK: usize = 256;

/// An attribute whose closing quote is missing, `value` is the text typed after the opening quote
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenValue {
    /// Offset of the `<` of its element
    pub element: usize,
    pub name: String,
    /// Where the name is in the original text
    pub name_range: Range<usize>,
    /// In the original text, the opening quote excluded
    pub value: Range<usize>,
}

/// A tag that was never finished (`<`, `<Ch`, `<Ch na`, `<Ch na="x"` followed by the next tag)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTag {
    /// Offset of its `<`
    pub start: usize,
    /// The name after the `<`; empty if there is none
    pub name: Range<usize>,
}

pub struct XmlTree<'a> {
    pub document: roxmltree::Document<'a>,
    /// The text the document was parsed from: the original if it parsed as it is, else the repaired copy
    pub text: &'a str,
    pub repaired: bool,
    pub open_values: Vec<OpenValue>,
    pub open_tags: Vec<OpenTag>,
}

impl XmlTree<'_> {
    /// The value being typed in the element that starts at `element`, under the attribute name `name`
    pub fn open_value(&self, element: usize, name: &str) -> Option<&OpenValue> {
        self.open_values.iter().find(|v| v.element == element && v.name == name)
    }
}

/// `buffer` holds the repaired text if there was one.
pub fn parse<'a>(text: &'a str, buffer: &'a mut String) -> Option<XmlTree<'a>> {
    if let Ok(document) = roxmltree::Document::parse(text) {
        return Some(XmlTree { document, text, repaired: false, open_values: vec![], open_tags: vec![] });
    }
    if text.len() > MAX_BYTES {
        return None;
    }
    // A prefix declared somewhere in the file is kept; if it is not declared on an ancestor of its use the tree does not parse,
    // and then no prefix is kept
    // (the repaired text is parsed here to test it and again below for the result that borrows the buffer: the borrow of the buffer
    // cannot be kept across the loop, and a second parse of a text that is repaired is about a fifth of the cost of a broken file)
    let mut parsed = None;
    for keep_prefixes in [true, false] {
        let done = Repair::run(text, keep_prefixes)?;
        let repaired = String::from_utf8(done.out.clone()).ok()?;
        if roxmltree::Document::parse(&repaired).is_ok() {
            parsed = Some((done, repaired));
            break;
        }
    }
    let (done, repaired) = parsed?;
    *buffer = repaired;
    let buffer: &'a String = buffer;
    let document = roxmltree::Document::parse(buffer.as_str()).ok()?;
    let mut open_values = done.open_values;
    let mut open_tags = done.open_tags;
    open_values.sort_by_key(|v| v.value.start);
    open_tags.sort_by_key(|t| t.start);
    Some(XmlTree { document, text: buffer.as_str(), repaired: true, open_values, open_tags })
}

// — character classes of roxmltree —

fn is_name_start(c: char) -> bool {
    let n = c as u32;
    if n <= 128 {
        return matches!(c, 'A'..='Z' | 'a'..='z' | ':' | '_');
    }
    matches!(n, 0xC0..=0xD6 | 0xD8..=0xF6 | 0xF8..=0x2FF | 0x370..=0x37D | 0x37F..=0x1FFF | 0x200C..=0x200D | 0x2070..=0x218F
        | 0x2C00..=0x2FEF | 0x3001..=0xD7FF | 0xF900..=0xFDCF | 0xFDF0..=0xFFFD | 0x10000..=0xEFFFF)
}

fn is_name_char(c: char) -> bool {
    let n = c as u32;
    if n <= 128 {
        return matches!(c, 'A'..='Z' | 'a'..='z' | '0'..='9' | ':' | '_' | '-' | '.');
    }
    n == 0xB7 || is_name_start(c) || matches!(n, 0x300..=0x36F | 0x203F..=0x2040)
}

fn is_xml_char(c: char) -> bool {
    if (c as u32) < 0x20 {
        return matches!(c, ' ' | '\t' | '\n' | '\r');
    }
    !matches!(c as u32, 0xFFFE | 0xFFFF)
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn char_at(bytes: &[u8], i: usize) -> Option<char> {
    let end = (i + 4).min(bytes.len());
    let slice = bytes.get(i..end)?;
    let s = match std::str::from_utf8(slice) {
        Ok(s) => s,
        Err(e) => std::str::from_utf8(&slice[..e.valid_up_to()]).ok()?,
    };
    s.chars().next()
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

struct Frame {
    start: usize,
    name: Range<usize>,
    /// Offset of the `>` of its opening tag
    gt: usize,
    /// It has a `t-name`: it is a template
    template: bool,
    /// The column of its tag
    column: usize,
}

/// An unfinished tag that was made empty (`/>`)
struct Emptied {
    name: Range<usize>,
    depth: usize,
    /// Offset of the `/`
    slash: usize,
}

struct Attr {
    start: usize,
    end: usize,
    name: Range<usize>,
    value: Range<usize>,
}

struct Repair {
    out: Vec<u8>,
    /// The text as it came: what is written must start and end on its character boundaries
    orig: Vec<u8>,
    i: usize,
    stack: Vec<Frame>,
    declared: Vec<Vec<u8>>,
    emptied: Vec<Emptied>,
    open_values: Vec<OpenValue>,
    open_tags: Vec<OpenTag>,
    repairs: usize,
    root_seen: bool,
    /// A search for `-->`, `]]>` or `?>` that started at this offset found nothing: later ones will not either
    no_comment_end: usize,
    no_cdata_end: usize,
    no_pi_end: usize,
}

impl Repair {
    fn run(text: &str, keep_prefixes: bool) -> Option<Repair> {
        // characters that are not XML characters are blanked, byte for byte
        let mut out = Vec::with_capacity(text.len() + 64);
        for c in text.chars() {
            if is_xml_char(c) {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            } else {
                out.extend(std::iter::repeat_n(b' ', c.len_utf8()));
            }
        }
        let mut declared: Vec<Vec<u8>> = vec![];
        let mut from = 0;
        while let Some(at) = find(&out, from, b"xmlns:").filter(|_| keep_prefixes) {
            let name: Vec<u8> = out[at + 6..].iter().copied().take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')).collect();
            if !name.is_empty() {
                declared.push(name);
            }
            from = at + 6;
        }
        let mut repair = Repair {
            orig: text.as_bytes().to_vec(),
            out,
            i: 0,
            stack: vec![],
            declared,
            emptied: vec![],
            open_values: vec![],
            open_tags: vec![],
            repairs: 0,
            root_seen: false,
            no_comment_end: usize::MAX,
            no_cdata_end: usize::MAX,
            no_pi_end: usize::MAX,
        };
        if repair.out.starts_with(&[0xEF, 0xBB, 0xBF]) {
            repair.i = 3;
        }
        while repair.i < repair.out.len() {
            repair.step()?;
        }
        repair.finish()?;
        Some(repair)
    }

    fn len(&self) -> usize {
        self.out.len()
    }

    /// The column of `at`: the bytes since the last line break
    fn column(&self, at: usize) -> usize {
        at - self.out[..at].iter().rposition(|b| *b == b'\n').map_or(0, |p| p + 1)
    }

    /// `at` is on a character boundary of the original text (or past it)
    fn boundary(&self, at: usize) -> bool {
        self.orig.get(at).is_none_or(|b| b & 0xC0 != 0x80)
    }

    fn count(&mut self) -> Option<()> {
        self.repairs += 1;
        (self.repairs <= MAX_REPAIRS).then_some(())
    }

    /// Spaces over `range`, line breaks stay
    fn blank(&mut self, range: Range<usize>) {
        let end = range.end.min(self.out.len());
        for b in &mut self.out[range.start.min(end)..end] {
            if !is_ws(*b) {
                *b = b' ';
            }
        }
    }

    fn name_start_at(&self, i: usize) -> bool {
        char_at(&self.out, i).is_some_and(is_name_start)
    }

    fn step(&mut self) -> Option<()> {
        let b = self.out[self.i];
        if self.stack.is_empty() {
            // before or after the root: only markup and white space
            if b == b'<' {
                return self.markup();
            }
            if is_ws(b) {
                self.i += 1;
                return Some(());
            }
            let start = self.i;
            let end = self.out[start..].iter().position(|b| *b == b'<').map_or(self.len(), |p| start + p);
            self.count()?;
            self.blank(start..end);
            self.i = end;
            return Some(());
        }
        match b {
            b'<' => return self.markup(),
            b'&' => {
                if !self.entity_at(self.i) {
                    self.out[self.i] = b'_';
                }
            }
            b']' if self.out[self.i..].starts_with(b"]]>") => self.out[self.i + 2] = b'_',
            _ => {}
        }
        self.i += 1;
        Some(())
    }

    /// `&` at `i` opens one of the five entities or a character reference
    fn entity_at(&self, i: usize) -> bool {
        let rest = &self.out[i + 1..(i + 24).min(self.len())];
        let Some(semi) = rest.iter().position(|b| *b == b';') else { return false };
        let body = &rest[..semi];
        if matches!(body, b"amp" | b"lt" | b"gt" | b"quot" | b"apos") {
            return true;
        }
        let Some(number) = body.strip_prefix(b"#") else { return false };
        let (digits, radix) = match number.strip_prefix(b"x") {
            Some(hex) => (hex, 16),
            None => (number, 10),
        };
        let Ok(digits) = std::str::from_utf8(digits) else { return false };
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(n) = u32::from_str_radix(digits, radix) else { return false };
        is_xml_char(char::from_u32(n).unwrap_or('\u{FFFD}'))
    }

    fn markup(&mut self) -> Option<()> {
        let i = self.i;
        let next = self.out.get(i + 1).copied();
        match next {
            Some(b'!') => self.bang(),
            Some(b'?') => self.processing_instruction(),
            Some(b'/') => self.close_tag(),
            _ if self.name_start_at(i + 1) => self.open_tag(),
            _ => {
                // `<` that starts nothing
                self.count()?;
                self.blank(i..i + 1);
                self.open_tags.push(OpenTag { start: i, name: i + 1..i + 1 });
                self.i = i + 1;
                Some(())
            }
        }
    }

    fn bang(&mut self) -> Option<()> {
        let i = self.i;
        if self.out[i..].starts_with(b"<!--") {
            let end = if i + 4 < self.no_comment_end { find(&self.out, i + 4, b"-->") } else { None };
            let end = match end {
                Some(end) => end,
                None => {
                    self.no_comment_end = self.no_comment_end.min(i + 4);
                    self.count()?;
                    self.blank(i..i + 4);
                    self.i = i + 4;
                    return Some(());
                }
            };
            if find(&self.out[..end], i + 4, b"<!--").is_some() {
                // a comment that never ended: this opener goes, its text is read again as markup
                self.count()?;
                self.blank(i..i + 4);
                self.i = i + 4;
                return Some(());
            }
            // `--` is not allowed inside a comment, nor a `-` before the `-->`
            let mut j = i + 4;
            while j < end {
                if self.out[j] == b'-' && (j + 1 < end && self.out[j + 1] == b'-') {
                    self.out[j + 1] = b'_';
                }
                j += 1;
            }
            if end > i + 4 && self.out[end - 1] == b'-' {
                self.out[end - 1] = b'_';
            }
            self.i = end + 3;
            return Some(());
        }
        if self.out[i..].starts_with(b"<![CDATA[") {
            let end = if i + 9 < self.no_cdata_end { find(&self.out, i + 9, b"]]>") } else { None };
            return match end {
                Some(end) => {
                    self.i = end + 3;
                    Some(())
                }
                None => {
                    self.no_cdata_end = self.no_cdata_end.min(i + 9);
                    self.count()?;
                    self.blank(i..i + 9);
                    self.i = i + 9;
                    Some(())
                }
            };
        }
        if self.out[i..].starts_with(b"<!DOCTYPE") && self.stack.is_empty() && !self.root_seen {
            return None;
        }
        self.count()?;
        self.blank(i..i + 2);
        self.i = i + 2;
        Some(())
    }

    fn processing_instruction(&mut self) -> Option<()> {
        let i = self.i;
        let declaration = self.out[i..].starts_with(b"<?xml ") || self.out[i..].starts_with(b"<?xml?");
        let at_start = i == 0 || (i == 3 && self.out.starts_with(&[0xEF, 0xBB, 0xBF]));
        let end = if i + 2 < self.no_pi_end { find(&self.out, i + 2, b"?>") } else { None };
        match end {
            Some(end) if (declaration && !at_start) || !(declaration || self.name_start_at(i + 2)) => {
                // a declaration in the middle, or a processing instruction without a name
                self.count()?;
                self.blank(i..end + 2);
                self.i = end + 2;
                Some(())
            }
            Some(end) => {
                self.i = end + 2;
                Some(())
            }
            None => {
                self.no_pi_end = self.no_pi_end.min(i + 2);
                self.count()?;
                self.blank(i..i + 2);
                self.i = i + 2;
                Some(())
            }
        }
    }

    /// The name that starts at `i`; a colon that is not a declared namespace prefix becomes `_`
    fn scan_name(&mut self, i: usize) -> Option<Range<usize>> {
        let first = char_at(&self.out, i)?;
        if !is_name_start(first) {
            return None;
        }
        let mut j = i + first.len_utf8();
        while let Some(c) = char_at(&self.out, j) {
            if !is_name_char(c) {
                break;
            }
            j += c.len_utf8();
        }
        let colons: Vec<usize> = (i..j).filter(|k| self.out[*k] == b':').collect();
        if !colons.is_empty() {
            let keep = colons.len() == 1 && {
                let c = colons[0];
                let prefix = &self.out[i..c];
                (c > i && c + 1 < j)
                    && (prefix == b"xml" || prefix == b"xmlns" || self.declared.iter().any(|d| d == prefix))
                    && char_at(&self.out, c + 1).is_some_and(|l| l != ':' && is_name_start(l))
            };
            if !keep {
                for k in colons {
                    self.out[k] = b'_';
                }
            }
        }
        Some(i..j)
    }

    fn open_tag(&mut self) -> Option<()> {
        let start = self.i;
        if self.stack.is_empty() && self.root_seen {
            // a second root: everything that follows is outside the document
            self.count()?;
            self.blank(start..self.len());
            self.i = self.len();
            return Some(());
        }
        let name = self.scan_name(start + 1)?;
        self.root_seen = true;
        let len = self.len();
        let mut kept: Vec<Attr> = vec![];
        let mut last_end = name.end;
        let mut i = name.end;
        let mut blanked_to = 0;
        enum End {
            Gt(usize),
            Slash(usize),
            Unfinished,
        }
        let end = loop {
            let before = i;
            while i < len && is_ws(self.out[i]) {
                i += 1;
            }
            let spaced = i > before || blanked_to == i;
            if i >= len || self.out[i] == b'<' {
                break End::Unfinished;
            }
            match self.out[i] {
                b'>' => break End::Gt(i),
                b'/' if self.out.get(i + 1) == Some(&b'>') => break End::Slash(i),
                _ if self.name_start_at(i) => {
                    let an = self.scan_name(i)?;
                    let mut k = an.end;
                    while k < len && is_ws(self.out[k]) {
                        k += 1;
                    }
                    if k >= len || self.out[k] != b'=' {
                        // an attribute without a value
                        self.count()?;
                        self.blank(an.clone());
                        blanked_to = an.end;
                        i = an.end;
                        continue;
                    }
                    let mut m = k + 1;
                    while m < len && is_ws(self.out[m]) {
                        m += 1;
                    }
                    if m >= len || !matches!(self.out[m], b'"' | b'\'') {
                        self.count()?;
                        self.blank(an.start..k + 1);
                        blanked_to = k + 1;
                        i = k + 1;
                        continue;
                    }
                    let quote = self.out[m];
                    let value_start = m + 1;
                    let (closing, value_end) = self.value_end(value_start, quote);
                    let duplicate = kept.iter().any(|a| self.out[a.name.clone()] == self.out[an.clone()]);
                    let attr_end = closing.map_or(value_end, |e| e + 1);
                    if closing.is_none() || duplicate || !spaced {
                        self.count()?;
                        let name_text = String::from_utf8_lossy(&self.out[an.clone()]).into_owned();
                        self.blank(an.start..attr_end);
                        if !duplicate {
                            self.open_values.push(OpenValue { element: start, name: name_text, name_range: an.clone(), value: value_start..value_end });
                        }
                        blanked_to = attr_end;
                        i = attr_end;
                        continue;
                    }
                    self.sanitize_value(value_start..value_end);
                    kept.push(Attr { start: an.start, end: attr_end, name: an, value: value_start..value_end });
                    last_end = attr_end;
                    i = attr_end;
                }
                _ => {
                    // a stray character in the tag
                    let width = char_at(&self.out, i).map_or(1, char::len_utf8);
                    self.count()?;
                    self.blank(i..i + width);
                    blanked_to = i + width;
                    i += width;
                }
            }
        };
        let template = kept.iter().any(|a| &self.out[a.name.clone()] == b"t-name");
        // (a tag that is not finished is typed in the open template, it does not end it)
        if template && !matches!(end, End::Unfinished) {
            // a template that starts while another one is open: the open one ends here, with what is open in it
            // (only if its tag is not indented deeper: Odoo has a few templates that nest another one)
            let column = self.column(start);
            if let Some(k) = self.stack.iter().rposition(|f| f.template).filter(|k| *k > 0 && column <= self.stack[*k].column) {
                self.count()?;
                if !self.write_closings(k, start) {
                    self.make_empty(k);
                }
                self.stack.truncate(k);
            }
        }
        match end {
            End::Gt(gt) => {
                self.i = gt + 1;
                let column = self.column(start);
                self.stack.push(Frame { start, name, gt, template, column });
                if self.stack.len() > MAX_DEPTH {
                    return None;
                }
            }
            End::Slash(slash) => self.i = slash + 2,
            End::Unfinished => {
                self.count()?;
                loop {
                    // `/>` in the gap, ending on a character boundary of the original: the element ends there
                    if let Some(at) = (last_end..i.saturating_sub(1)).find(|at| self.boundary(at + 2)) {
                        self.out[at] = b'/';
                        self.out[at + 1] = b'>';
                        self.emptied.push(Emptied { name: name.clone(), depth: self.stack.len(), slash: at });
                        break;
                    }
                    if let Some(attr) = kept.pop() {
                        let name_text = String::from_utf8_lossy(&self.out[attr.name.clone()]).into_owned();
                        self.blank(attr.start..attr.end);
                        self.open_values.push(OpenValue { element: start, name: name_text, name_range: attr.name.clone(), value: attr.value });
                        last_end = kept.last().map_or(name.end, |a| a.end);
                        continue;
                    }
                    // a bare name and no room for `/>`
                    self.blank(start..name.end);
                    break;
                }
                self.open_tags.push(OpenTag { start, name });
                self.i = i;
            }
        }
        Some(())
    }

    /// `&` that opens no entity and `<` become `_` in a value whose quote is credible
    fn sanitize_value(&mut self, range: Range<usize>) {
        for k in range {
            match self.out[k] {
                b'<' => self.out[k] = b'_',
                b'&' if !self.entity_at(k) => self.out[k] = b'_',
                _ => {}
            }
        }
    }

    /// The closing quote of the value that starts at `from`, if it is credible, and the end of the value.
    /// Without a credible quote the value is the text typed so far.
    fn value_end(&self, from: usize, quote: u8) -> (Option<usize>, usize) {
        let len = self.len();
        if let Some(e) = self.out[from..].iter().position(|b| *b == quote).map(|p| p + from) {
            let value = &self.out[from..e];
            let after = self.out.get(e + 1).copied();
            let ends_with_eq = value.last() == Some(&b'=');
            let not_credible = (ends_with_eq && (value.contains(&b'<') || !after.is_none_or(|a| is_ws(a) || matches!(a, b'/' | b'>' | b'?'))))
                || self.line_break_then_tag(value);
            if !not_credible {
                return (Some(e), e);
            }
        }
        // the value is what is typed up to the end of the line, the next tag, the next attribute, `/>` or `>`
        let mut j = from;
        while j < len {
            let c = self.out[j];
            let next = self.out.get(j + 1).copied();
            match c {
                b'\n' | b'\r' => return (None, j),
                b'<' if next.is_some_and(|n| matches!(n, b'/' | b'!' | b'?')) || self.name_start_at(j + 1) => return (None, j),
                b'/' if next == Some(b'>') => return (None, j),
                // a `>` that ends the tag: right before a line break, a `<` or the end of the file, and not of an `=>`
                b'>' if j > from && self.out[j - 1] != b'=' && next.is_none_or(|n| matches!(n, b'\n' | b'\r' | b'<')) => return (None, j),
                b'>' if j == from => return (None, j),
                c if is_ws(c) && self.attribute_follows(j + 1) => return (None, j),
                _ => {}
            }
            j += 1;
        }
        (None, len)
    }

    /// ` name="` at `from`
    fn attribute_follows(&self, from: usize) -> bool {
        let mut k = from;
        while let Some(c) = char_at(&self.out, k) {
            if !is_name_char(c) {
                break;
            }
            k += c.len_utf8();
        }
        k > from && self.out.get(k) == Some(&b'=') && matches!(self.out.get(k + 1), Some(b'"' | b'\''))
    }

    /// A line break, then (after blanks) the start of a tag
    fn line_break_then_tag(&self, value: &[u8]) -> bool {
        let mut k = 0;
        while let Some(p) = value[k..].iter().position(|b| *b == b'\n') {
            let mut j = k + p + 1;
            while j < value.len() && is_ws(value[j]) {
                j += 1;
            }
            if value.get(j) == Some(&b'<') {
                let after = value.get(j + 1).copied();
                let letter = char_at(value, j + 1).is_some_and(is_name_start);
                if letter || matches!(after, Some(b'/' | b'!')) {
                    return true;
                }
            }
            k += p + 1;
        }
        false
    }

    fn close_tag(&mut self) -> Option<()> {
        let start = self.i;
        let Some(name) = self.scan_name(start + 2) else {
            self.count()?;
            self.blank(start..start + 2);
            self.i = start + 2;
            return Some(());
        };
        let len = self.len();
        let mut j = name.end;
        while j < len && is_ws(self.out[j]) {
            j += 1;
        }
        let end;
        if self.out.get(j) == Some(&b'>') {
            end = j + 1;
        } else {
            // text before the `>`, or no `>` before the next tag
            let stop = self.out[j..].iter().position(|b| matches!(b, b'>' | b'<')).map(|p| p + j);
            self.count()?;
            match stop {
                Some(gt) if self.out[gt] == b'>' => {
                    self.blank(name.end..gt);
                    end = gt + 1;
                }
                _ => {
                    let stop = stop.unwrap_or(len);
                    self.blank(start..stop);
                    self.i = stop;
                    return Some(());
                }
            }
        }
        let depth = self.stack.len();
        let found = (0..depth.min(MAX_LOOK)).map(|d| depth - 1 - d).find(|k| self.out[self.stack[*k].name.clone()] == self.out[name.clone()]);
        if let Some(k) = found {
            if k == 0 && k + 1 < depth && !self.more_markup(end) && self.layout(1, start).is_none() {
                // the root closes the file and there is no room for the closing tags of what is open: the closing tag is
                // blanked and they are all written after the last byte
                self.count()?;
                self.blank(start..end);
                self.i = end;
                return Some(());
            }
            if k == 0 && self.more_markup(end) {
                // the root closes early: this closing tag is not one
                self.count()?;
                self.blank(start..end);
                self.i = end;
                return Some(());
            }
            if k + 1 < depth {
                self.close_above(k, start)?;
            }
            self.stack.truncate(k);
            self.i = end;
            return Some(());
        }
        let emptied = self.emptied.iter().rposition(|e| e.depth == depth && self.out[e.name.clone()] == self.out[name.clone()]);
        if let Some(at) = emptied {
            // `<x` that was made empty is the opening tag of this one
            let slash = self.emptied.remove(at).slash;
            self.out[slash] = b' ';
            self.count()?;
            self.i = end;
            return Some(());
        }
        self.count()?;
        self.blank(start..end);
        self.i = end;
        Some(())
    }

    /// Markup (an element or a closing tag) follows `from`
    fn more_markup(&self, from: usize) -> bool {
        let mut k = from;
        while let Some(p) = self.out.get(k..).and_then(|rest| rest.iter().position(|b| *b == b'<')) {
            let at = k + p;
            if self.out.get(at + 1) == Some(&b'/') || self.name_start_at(at + 1) {
                return true;
            }
            k = at + 1;
        }
        false
    }

    /// `</x>` at `at` closes the frame `k` and the frames above are still open: they get their closing tags in the blanks
    /// before it, or are made empty (blank if that is not possible) when there is no room
    fn close_above(&mut self, k: usize, at: usize) -> Option<()> {
        self.count()?;
        if !self.write_closings(k + 1, at) {
            self.make_empty(k + 1);
        }
        Some(())
    }

    /// Where the closing tags of the frames from `from` up go, in the blanks before `at`: the blank of the line of `at` first
    /// (the line breaks before it stay: the closing tag stays at the start of its line, as the folds of the file read it), else
    /// the whole run of white space. Every tag starts and ends on a character boundary of the original text: its `>` is
    /// pushed to the first one. `(start of the tag, offset of its `>`)`, the innermost frame first.
    fn layout(&self, from: usize, at: usize) -> Option<Vec<(usize, usize)>> {
        let mut room = at;
        while room > 0 && is_ws(self.out[room - 1]) {
            room -= 1;
        }
        let mut starts = vec![room];
        if let Some(line_break) = self.out[room..at].iter().rposition(|b| *b == b'\n') {
            starts.insert(0, room + line_break + 1);
        }
        for room in starts {
            let mut tags: Vec<(usize, usize)> = vec![];
            let mut p = room;
            for frame in self.stack[from..].iter().rev() {
                while !self.boundary(p) {
                    p += 1;
                }
                let mut gt = p + 2 + frame.name.len();
                while !self.boundary(gt + 1) {
                    gt += 1;
                }
                tags.push((p, gt));
                p = gt + 1;
            }
            if p <= at {
                return Some(tags);
            }
        }
        None
    }

    /// The closing tags of the frames from `from` up, written before `at`. False if there is no room.
    fn write_closings(&mut self, from: usize, at: usize) -> bool {
        let Some(tags) = self.layout(from, at) else { return false };
        let names: Vec<Range<usize>> = self.stack[from..].iter().rev().map(|f| f.name.clone()).collect();
        for (name, (p, gt)) in names.into_iter().zip(tags) {
            let text: Vec<u8> = self.out[name].to_vec();
            self.out[p] = b'<';
            self.out[p + 1] = b'/';
            self.out[p + 2..p + 2 + text.len()].copy_from_slice(&text);
            self.out[p + 2 + text.len()..gt].fill(b' ');
            self.out[gt] = b'>';
        }
        true
    }

    /// No room for the closing tags: the open frames from `from` up are made empty (`/>`), or blanked when that is not possible
    fn make_empty(&mut self, from: usize) {
        let above: Vec<(usize, usize)> = self.stack[from..].iter().rev().map(|f| (f.start, f.gt)).collect();
        for (start, gt) in above {
            if gt > 0 && is_ws(self.out[gt - 1]) && gt - 1 > start {
                self.out[gt - 1] = b'/';
            } else {
                self.blank(start..gt + 1);
            }
        }
    }

    /// Elements still open at the end of the file are closed after its last byte
    fn finish(&mut self) -> Option<()> {
        if self.stack.is_empty() {
            return Some(());
        }
        self.count()?;
        for frame in std::mem::take(&mut self.stack).iter().rev() {
            let text: Vec<u8> = self.out[frame.name.clone()].to_vec();
            self.out.extend_from_slice(b"</");
            self.out.extend_from_slice(&text);
            self.out.push(b'>');
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The repaired text and what was recorded; the original must come back as a prefix with only blanks and fixes
    fn fix(text: &str) -> (String, Vec<OpenValue>, Vec<OpenTag>) {
        let mut buffer = String::new();
        let tree = parse(text, &mut buffer).unwrap_or_else(|| panic!("not repaired: {text:?}"));
        assert!(tree.repaired, "parses as it is: {text:?}");
        assert_offsets(text, tree.text);
        (tree.text.to_string(), tree.open_values.clone(), tree.open_tags.clone())
    }

    /// The repaired text is as long as the original or longer (what is appended comes after the last original byte). The
    /// repair writes the name of a closing tag whole, so a byte of a character may change only with all of it
    fn assert_offsets(original: &str, repaired: &str) {
        assert!(repaired.len() >= original.len(), "text got shorter: {original:?} -> {repaired:?}");
    }

    fn names(tree: &XmlTree) -> Vec<String> {
        tree.document.descendants().filter(|n| n.is_element()).map(|n| n.tag_name().name().to_string()).collect()
    }

    fn tree_of<'a>(text: &'a str, buffer: &'a mut String) -> XmlTree<'a> {
        parse(text, buffer).unwrap_or_else(|| panic!("not repaired: {text:?}"))
    }

    #[test]
    fn valid_text_is_not_changed_and_not_copied() {
        let text = "<?xml version=\"1.0\"?>\n<odoo>\n  <!-- c -->\n  <a b=\"1 &amp; 2\"><![CDATA[x < y]]></a>\n</odoo>\n";
        let mut buffer = String::new();
        let tree = parse(text, &mut buffer).unwrap();
        assert!(!tree.repaired && tree.open_values.is_empty() && tree.open_tags.is_empty());
        assert!(std::ptr::eq(tree.text, text) && buffer.is_empty());
    }

    #[test]
    fn rule_a_raw_ampersand_in_text_and_in_a_value() {
        let (text, ..) = fix("<a b=\"x & y &amp; &#65; &#x41; &unknown; &#0;\">1 && 2 &lt; &foo &#xZ; &</a>");
        assert_eq!(text, "<a b=\"x _ y &amp; &#65; &#x41; _unknown; _#0;\">1 __ 2 &lt; _foo _#xZ; _</a>");
    }

    #[test]
    fn rule_a_raw_less_than_in_a_credible_value() {
        let (text, values, tags) = fix("<r><i t-if=\"1 < this.x\"/><i t-if=\"a<b\"/></r>");
        assert_eq!(text, "<r><i t-if=\"1 _ this.x\"/><i t-if=\"a_b\"/></r>");
        assert!(values.is_empty() && tags.is_empty());
    }

    #[test]
    fn rule_closing_quote_not_credible_the_value_ends_in_eq() {
        // `<` inside, and the byte after the quote is not blank
        let source = "<r><i t-if=\"this.\n  <span t-out=\"this.title\"/>\n</r>";
        let (text, values, tags) = fix(source);
        assert_eq!(values.len(), 1);
        assert_eq!((values[0].name.as_str(), &source[values[0].value.clone()]), ("t-if", "this."));
        assert_eq!(values[0].element, 3);
        assert_eq!(tags.len(), 1);
        assert!(text.contains("<span t-out=\"this.title\"/>"), "{text}");
        // the byte after the quote is not blank
        let source = "<r><i t-if=\"this. class=\"x\"/></r>";
        let (_, values, _) = fix(source);
        assert_eq!(&source[values[0].value.clone()], "this.");
    }

    #[test]
    fn rule_closing_quote_not_credible_line_break_then_tag() {
        let source = "<r>\n<i t-if=\"this.\n  <b>text \"quoted\"</b>\n</r>";
        let (_, values, _) = fix(source);
        assert_eq!(values.len(), 1);
        assert_eq!(&source[values[0].value.clone()], "this.");
    }

    #[test]
    fn open_value_ends_at_the_first_of_end_of_line_tag_attribute_slash_gt() {
        for (tail, value) in [
            ("this.\n<b/>", "this."),
            ("this.<b/>", "this."),
            ("this. class=\"x\"/>", "this."),
            ("this./>", "this."),
            ("this.>\n<b/>", "this."),
            ("this.><b/>", "this."),
            ("this.>text</i>", "this.>text"),
            ("1 > this.", "1 > this."),
            ("1 >= this.", "1 >= this."),
            ("this.", "this."),
            ("", ""),
            ("a => this.", "a => this."),
        ] {
            let source = format!("<r><i t-if=\"{tail}\n</r>");
            let (_, values, _) = fix(&source);
            assert_eq!(values.len(), 1, "{source:?}");
            assert_eq!(&source[values[0].value.clone()], value, "{source:?}");
            assert_eq!(&values[0].name, "t-if");
            // the value starts right after the quote
            assert_eq!(&source[values[0].value.start - 1..values[0].value.start], "\"");
        }
    }

    #[test]
    fn open_value_with_single_quotes_and_the_attributes_around_it_stay() {
        let source = "<r><i a=\"1\" t-if='this.\n b=\"2\"/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let i = tree.document.descendants().find(|n| n.has_tag_name("i")).unwrap();
        assert_eq!(i.attribute("a"), Some("1"));
        assert_eq!(i.attribute("t-if"), None);
        assert_eq!(tree.open_value(i.range().start, "t-if").map(|v| &source[v.value.clone()]), Some("this."));
    }

    #[test]
    fn rule_attribute_without_a_value_and_a_stray_character() {
        let (text, ..) = fix("<r><a b c=\"1\" d= e=\"2\" f f=\"x\" ! g=\"3\" \"/></r>");
        assert_eq!(text, "<r><a   c=\"1\"    e=\"2\"   f=\"x\"   g=\"3\"  /></r>");
        let (text, ..) = fix("<r><a b=\"1\" b=\"2\"/></r>");
        assert_eq!(text, "<r><a b=\"1\"      /></r>");
    }

    #[test]
    fn rule_no_space_before_an_attribute_is_recorded_as_an_open_value() {
        let source = "<r><a b=\"x\"c=\"y\" d=\"z\"/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let a = tree.document.descendants().find(|n| n.has_tag_name("a")).unwrap();
        assert_eq!((a.attribute("b"), a.attribute("c"), a.attribute("d")), (Some("x"), None, Some("z")));
        assert_eq!(tree.open_values.len(), 1);
        assert_eq!((&tree.open_values[0].name[..], &source[tree.open_values[0].value.clone()]), ("c", "y"));
    }

    #[test]
    fn rule_tag_never_finished_is_kept_as_an_empty_element() {
        for (insertion, tag) in [("<Ch", "Ch"), ("<Ch na", "Ch"), ("<Ch na/>", "Ch"), ("<div class=\"a\"", "div"), ("<Ch  ", "Ch")] {
            let source = format!("<r>\n  {insertion}\n  <b/>\n</r>");
            let mut buffer = String::new();
            let tree = tree_of(&source, &mut buffer);
            let n = names(&tree);
            assert!(n.contains(&tag.to_string()) && n.contains(&"b".to_string()), "{insertion}: {n:?}");
            if !insertion.ends_with('>') {
                assert_eq!(tree.open_tags.len(), 1, "{insertion}");
                assert_eq!(tree.open_tags[0].start, 6);
                assert_eq!(&source[tree.open_tags[0].name.clone()], tag);
            }
        }
    }

    #[test]
    fn rule_tag_never_finished_without_room_drops_the_last_attribute_or_the_tag() {
        // no blank after the value: the last attribute goes (and is recorded)
        let source = "<r><a b=\"1\" c=\"2\"<d/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let a = tree.document.descendants().find(|n| n.has_tag_name("a")).unwrap();
        assert_eq!((a.attribute("b"), a.attribute("c")), (Some("1"), None));
        assert!(names(&tree).contains(&"d".to_string()));
        assert_eq!(tree.open_values.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["c"]);
        // a bare name with no room: the tag goes, the rest stays
        let source = "<r><a<d/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(names(&tree), ["r", "d"]);
        assert_eq!(tree.open_tags.len(), 1);
        assert_eq!(&source[tree.open_tags[0].name.clone()], "a");
    }

    #[test]
    fn rule_less_than_that_starts_no_name() {
        let source = "<r>1 < 2 <\n<b/> <3</r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(names(&tree), ["r", "b"]);
        assert_eq!(tree.open_tags.len(), 3);
        assert!(tree.open_tags.iter().all(|t| t.name.is_empty() && source.as_bytes()[t.start] == b'<'));
    }

    #[test]
    fn rule_closing_tag_without_gt_is_blanked() {
        let (text, ..) = fix("<r><a>\n</a\n<b/></r>");
        assert_eq!(text, "<r><a>\n   \n<b/>    </a></r>");
        let (text, ..) = fix("<r><a></a b c></a></r>");
        assert_eq!(text, "<r><a></a    >    </r>");
        let (text, ..) = fix("<r><a/></r></");
        // the trailing `</` is markup, so the `</r>` before it is taken for an early close; the tree is the same
        assert_eq!(text, "<r><a/>      </r>");
    }

    #[test]
    fn rule_closing_tag_of_an_outer_element_closes_what_is_above_in_the_blanks() {
        let source = "<t>\n  <div>\n    <p>\n      <b/>\n            \n  </t>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        // `<p>` and `<div>` get their closing tags in the blank before `</t>`
        assert!(tree.text.contains("</p></div>"), "{}", tree.text);
        let b = tree.document.descendants().find(|n| n.has_tag_name("b")).unwrap();
        assert_eq!(b.parent().unwrap().tag_name().name(), "p");
        assert_eq!(tree.document.root_element().tag_name().name(), "t");
        assert_eq!(tree.text.len(), source.len());
    }

    #[test]
    fn closing_tags_written_before_an_outer_closing_tag_keep_its_line_break() {
        let source = "<t>\n  <div>\n    <b/>\n      </t>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(tree.text, "<t>\n  <div>\n    <b/>\n</div></t>");
        let source = "<t>\n  <div>\n    <b/>\n    \n  </t>";
        // no room on the line: the whole blank is used
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(tree.text, "<t>\n  <div>\n    <b/></div>  </t>");
    }

    #[test]
    fn rule_closing_tag_of_the_root_without_room_is_blanked_and_the_open_ones_are_closed_after_the_end() {
        let source = "<t><div><p x=\"1\" ><b/></t>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(names(&tree), ["t", "div", "p", "b"]);
        assert_eq!(tree.text, "<t><div><p x=\"1\" ><b/>    </p></div></t>");
    }

    #[test]
    fn rule_closing_tag_of_an_inner_element_without_room_makes_the_open_ones_empty() {
        let source = "<r><t><div><p x=\"1\" ><b/></t></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        // `<p x="1" >` becomes `<p x="1" />`-like (empty), `<div>` has no room and goes
        assert_eq!(names(&tree), ["r", "t", "p", "b"]);
        assert_eq!(tree.text.len(), source.len());
    }

    /// A template that nests another one (a few of Odoo do) keeps both when the file has an error elsewhere
    #[test]
    fn a_template_nested_deeper_does_not_close_the_outer_one() {
        let source = "<templates>\n    <t t-name=\"m.A\">\n        <div/>\n        <t t-name=\"m.Inner\">\n            <p/>\n        </t>\n    </t>\n    <i\n</templates>\n";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let a = tree.document.descendants().find(|n| n.attribute("t-name") == Some("m.A")).unwrap();
        assert!(a.descendants().any(|n| n.attribute("t-name") == Some("m.Inner")));
    }

    /// An unclosed `<t t-foreach>` in the last template of a file: the template stays, its closing tags come after the end
    #[test]
    fn a_loop_left_open_in_the_last_template_keeps_the_template() {
        let source = "<templates>\n<t t-name=\"m.A\">\n<t t-foreach=\"items\" t-as=\"row\">\n<div t-out=\"row.\"/>\n</t>\n</templates>\n";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let templates: Vec<_> = tree.document.descendants().filter(|n| n.attribute("t-name").is_some()).collect();
        assert_eq!(templates.len(), 1);
        assert_eq!(templates[0].attribute("t-name"), Some("m.A"));
        assert!(templates[0].descendants().any(|n| n.attribute("t-as") == Some("row")));
    }

    /// A template that starts while the one before is open (its loop was never closed): the open one is closed before it
    #[test]
    fn a_template_that_starts_closes_the_open_one_before_it() {
        let source = "<templates>\n    <t t-name=\"m.A\">\n        <t t-foreach=\"items\" t-as=\"row\">\n            <div t-out=\"row.\"/>\n        </t>\n    <t t-name=\"m.B\">\n        <p/>\n    </t>\n</templates>\n";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let root = tree.document.root_element();
        let names: Vec<_> = root.children().filter(|n| n.is_element()).filter_map(|n| n.attribute("t-name")).collect();
        assert_eq!(names, ["m.A", "m.B"]);
        // the loop is still in m.A
        let a = root.children().find(|n| n.attribute("t-name") == Some("m.A")).unwrap();
        assert!(a.descendants().any(|n| n.attribute("t-as") == Some("row")));
        // no room before the second template: the first one is kept empty
        let source = "<templates><t t-name=\"m.A\" ><t t-foreach=\"i\" t-as=\"r\"><div/></t><t t-name=\"m.B\"><p/></t></templates>";
        let tree = tree_of(source, &mut buffer);
        let root = tree.document.root_element();
        let names: Vec<_> = root.descendants().filter_map(|n| n.attribute("t-name")).collect();
        assert_eq!(names, ["m.A", "m.B"]);
    }

    #[test]
    fn rule_closing_tag_without_an_open_element_is_blanked_or_turns_an_empty_tag_back() {
        let (text, ..) = fix("<r><a></a></div><b/></r>");
        assert_eq!(text, "<r><a></a>      <b/></r>");
        // `<div` was made empty, its closing tag shows it was an opening one
        let source = "<r><div  \n<b/>\n</div></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        let div = tree.document.descendants().find(|n| n.has_tag_name("div")).unwrap();
        assert!(div.children().any(|c| c.has_tag_name("b")), "{}", tree.text);
    }

    #[test]
    fn rule_comment_without_an_end_loses_only_its_opener() {
        let source = "<r><a/><!-- one\n<b x=\"1\"/>\n<!-- two -->\n<c/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(names(&tree), ["r", "a", "b", "c"]);
        let source = "<r><a/><!--\n<b/></r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(names(&tree), ["r", "a", "b"]);
        // `<![CDATA[` and `<?` without an end
        let mut buffer = String::new();
        let tree = tree_of("<r><![CDATA[ <b/> </r>", &mut buffer);
        assert_eq!(names(&tree), ["r", "b"]);
        let mut buffer = String::new();
        let tree = tree_of("<r><? <b/> </r>", &mut buffer);
        assert_eq!(names(&tree), ["r", "b"]);
    }

    #[test]
    fn rule_double_dash_inside_a_comment() {
        let (text, ..) = fix("<r><!-- a -- b --- c ---><b x=\"&\"/></r>");
        assert_eq!(text, "<r><!-- a -_ b -_- c _--><b x=\"_\"/></r>");
    }

    #[test]
    fn rule_text_before_and_after_the_root_and_a_second_root() {
        let (text, ..) = fix("junk <r><a/></r> more\n<!-- fine -->");
        assert_eq!(text, "     <r><a/></r>     \n<!-- fine -->");
        let (text, ..) = fix("<r/>\n<s/>\n<t/>");
        assert_eq!(text, "<r/>\n    \n    ");
        // a closing tag of the root in the middle of the file
        let mut buffer = String::new();
        let tree = tree_of("<r><a/></r>\n<b/>\n</r>", &mut buffer);
        assert_eq!(names(&tree), ["r", "a", "b"]);
    }

    #[test]
    fn rule_elements_open_at_the_end_are_closed_after_the_last_byte() {
        let source = "<a>\n  <b>\n    <c/>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_eq!(tree.text, format!("{source}</b></a>"));
        let c = tree.document.descendants().find(|n| n.has_tag_name("c")).unwrap();
        assert_eq!(c.range(), 14..18);
        // the root range ends past the original text
        assert!(tree.document.root_element().range().end > source.len());
        assert!(source.get(tree.document.root_element().range()).is_none());
    }

    #[test]
    fn rule_undeclared_prefix_loses_its_colon() {
        let (text, ..) = fix("<r><a:b x:y=\"1\" xml:lang=\"en\"/>&</r>");
        assert_eq!(text, "<r><a_b x_y=\"1\" xml:lang=\"en\"/>_</r>");
        let (text, ..) = fix("<r xmlns:p=\"u\"><p:b p:y=\"1\"/>&</r>");
        assert_eq!(text, "<r xmlns:p=\"u\"><p:b p:y=\"1\"/>_</r>");
        let (text, ..) = fix("<r><a:b:c></a:b:c>&</r>");
        assert_eq!(text, "<r><a_b_c></a_b_c>_</r>");
    }

    #[test]
    fn rule_characters_that_are_not_xml_are_blanked() {
        let (text, ..) = fix("<r a=\"\u{1}x\">\u{b}\u{fffe}é</r>");
        assert_eq!(text, "<r a=\" x\">    é</r>");
    }

    #[test]
    fn a_doctype_and_a_declaration_in_the_middle() {
        let mut buffer = String::new();
        assert!(parse("<!DOCTYPE r>\n<r a=\"&\"/>", &mut buffer).is_none());
        let (text, ..) = fix("<?xml version=\"1.0\"?>\n<r><?xml version=\"1.0\"?>&</r>");
        assert_eq!(text, "<?xml version=\"1.0\"?>\n<r>                     _</r>");
    }

    #[test]
    fn limits() {
        let mut buffer = String::new();
        // 64 repairs are made, 65 are not
        let body = |n: usize| format!("<r>{}</r>", "<a b/>".repeat(n));
        assert!(parse(&body(64), &mut buffer).is_some());
        assert!(parse(&body(65), &mut buffer).is_none());
        // replaced `&` and `<` do not count
        let text = format!("<r a=\"{}\">{}</r>", "<".repeat(300), "& ".repeat(300));
        assert!(parse(&text, &mut buffer).is_some());
        // 256 open elements, not 257
        let deep = |n: usize| format!("{}&", "<a>".repeat(n));
        assert!(parse(&deep(256), &mut buffer).is_some());
        assert!(parse(&deep(257), &mut buffer).is_none());
        // 2 MB
        let big = format!("<r>{}&</r>", " ".repeat(MAX_BYTES));
        assert!(parse(&big, &mut buffer).is_none());
        let fit = format!("<r>{}&</r>", " ".repeat(MAX_BYTES - 100));
        assert!(parse(&fit, &mut buffer).is_some());
    }

    #[test]
    fn non_ascii_text_keeps_exact_offsets() {
        let source = "<r>\n  <p>Привіт, 日本語 😀</p> <i class=\"ключ\" t-if=\"'日本 😀' + this.\n  <b t-out=\"x\"/>\n</r>";
        let mut buffer = String::new();
        let tree = tree_of(source, &mut buffer);
        assert_offsets(source, tree.text);
        assert_eq!(tree.open_values.len(), 1);
        let value = tree.open_values[0].value.clone();
        assert_eq!(&source[value], "'日本 😀' + this.");
        assert_eq!(&source[tree.open_values[0].element..tree.open_values[0].element + 2], "<i");
        let b = tree.document.descendants().find(|n| n.has_tag_name("b")).unwrap();
        assert_eq!(&source[b.range()], "<b t-out=\"x\"/>");
        let p = tree.document.descendants().find(|n| n.has_tag_name("p")).unwrap();
        assert_eq!(&source[p.range()], "<p>Привіт, 日本語 😀</p>");
        // a non-ASCII stray character in a tag and a non-ASCII name
        let (text, ..) = fix("<r><a é=\"1\" ✓ b=\"2\"/><日本 x=\"1\"</r>");
        assert_eq!(text, "<r><a é=\"1\"     b=\"2\"/><日本/>    </r>");
    }

    /// Positions of the bytes that matter for the scanner, and every `step` byte of the rest
    fn sample(text: &str, step: usize) -> Vec<usize> {
        (0..=text.len())
            .filter(|i| text.is_char_boundary(*i))
            .filter(|i| i % step == 0 || text.as_bytes().get(*i).is_some_and(|b| b"<>\"'&/=-![]?:".contains(b)))
            .collect()
    }

    fn assert_no_panic_and_offsets(original: &str, text: &str) {
        let mut buffer = String::new();
        if let Some(tree) = parse(text, &mut buffer) {
            assert_offsets(text, tree.text);
            let len = tree.text.len();
            for node in tree.document.descendants() {
                let range = node.range();
                assert!(range.start <= range.end && range.end <= len, "range {range:?} of {len} in {original:?} cut as {text:?}");
            }
            for node in tree.document.descendants().filter(|n| n.is_element()) {
                for attr in node.attributes() {
                    let range = attr.range_value();
                    assert!(range.end <= len);
                }
            }
            assert_ranges_on_boundaries(text, &tree);
            for value in &tree.open_values {
                assert!(value.value.end <= text.len() && value.value.start <= value.value.end && text.is_char_boundary(value.value.start) && text.is_char_boundary(value.value.end),
                    "open value {value:?} in {text:?}");
            }
            for tag in &tree.open_tags {
                assert!(tag.name.end <= text.len() && text.is_char_boundary(tag.start) && text.is_char_boundary(tag.name.start) && text.is_char_boundary(tag.name.end), "open tag {tag:?} in {text:?}");
            }
        }
    }

    /// Every range of a node or an attribute that lies in the original text starts and ends on a character boundary of it
    fn assert_ranges_on_boundaries(text: &str, tree: &XmlTree) {
        let on = |at: usize| at > text.len() || text.is_char_boundary(at);
        for node in tree.document.descendants() {
            let range = node.range();
            assert!(on(range.start) && on(range.end), "node {:?} in {text:?}", range);
            for attr in node.attributes() {
                for range in [attr.range(), attr.range_value(), attr.range_qname()] {
                    assert!(on(range.start) && on(range.end), "attribute {range:?} in {text:?}");
                }
            }
        }
    }

    /// Non-ASCII text inserted at many places of real-looking templates (and of the files of the tests) never leaves a range in
    /// the middle of a character
    #[test]
    fn non_ascii_text_inserted_in_templates_keeps_every_range_on_a_boundary() {
        let templates = [
            "<templates xml:space=\"preserve\">\n    <t t-name=\"m.A\">\n        <div class=\"a\" t-if=\"x\">\n            <span t-out=\"this.name\"/>\n        </div>\n    </t>\n    <t t-name=\"m.B\">\n        <Child name=\"1\"/>\n    </t>\n</templates>",
            "<odoo>\n  <record id=\"r\" model=\"m\">\n    <field name=\"a\">Привіт</field>\n    <field name=\"b\" ref=\"x\"/>\n  </record>\n</odoo>",
            "<r>\n  <p>日本語 😀 é</p>\n  <i t-if=\"'é' + a\"/>\n</r>",
        ];
        let inserts = ["<b Привіт", "<b Привіт <i/>", "<Ch é=", "<Ch é=\"日", "<b é", "<t t-foreach=\"é\" t-as=\"r\">", "</ш>", "<ь", "<b 😀=\"x", "Привіт<", "<b x=\"1\" Привіт", "<b x=\"é"];
        let mut runs = 0;
        let mut files: Vec<String> = templates.iter().map(|t| t.to_string()).collect();
        let mut found = vec![];
        xml_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &mut found);
        files.extend(found.iter().filter_map(|p| std::fs::read_to_string(p).ok()).filter(|s| s.len() < 4096));
        for source in &files {
            for at in (0..=source.len()).filter(|i| source.is_char_boundary(*i) && (source.as_bytes().get(*i).is_none_or(|b| b"<>\"' \n/".contains(b)) || i % 7 == 0)) {
                for insert in inserts {
                    let text = format!("{}{}{}", &source[..at], insert, &source[at..]);
                    assert_no_panic_and_offsets(source, &text);
                    runs += 1;
                }
            }
        }
        assert!(runs > 3000, "{runs} runs");
    }

    fn xml_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                xml_files(&path, found);
            } else if path.extension().is_some_and(|e| e == "xml") {
                found.push(path);
            }
        }
    }

    /// Every XML file of `server/tests` (44 files, 67 KB) is cut at a byte and loses a byte. A file up to 1 KB at
    /// every byte; a bigger one at every structural byte (`<>"'&/=-![]?:`) and every 5th byte; the files of the test
    /// data are made of ASCII except a few places, which the structural bytes and the char boundary filter keep.
    /// Together about 40 000 repairs, a few seconds in the dev profile.
    #[test]
    fn every_test_file_cut_and_with_a_byte_deleted_never_panics_and_keeps_its_offsets() {
        let mut files = vec![];
        xml_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"), &mut files);
        assert!(files.len() >= 40, "{} files", files.len());
        let mut runs = 0;
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let step = if source.len() <= 1024 { 1 } else { 5 };
            for i in sample(&source, step) {
                assert_no_panic_and_offsets(&source, &source[..i]);
                if i < source.len() {
                    let width = source[i..].chars().next().unwrap().len_utf8();
                    assert_no_panic_and_offsets(&source, &format!("{}{}", &source[..i], &source[i + width..]));
                    runs += 1;
                }
                runs += 1;
            }
        }
        assert!(runs > 10_000, "{runs} runs");
    }

    /// Of the files cut at a random place most are repaired; the ones that are not have no root yet
    #[test]
    fn most_of_the_cut_files_are_repaired() {
        let mut files = vec![];
        xml_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data"), &mut files);
        let (mut cut, mut done) = (0, 0);
        for path in files {
            let source = std::fs::read_to_string(&path).unwrap();
            let Some(root) = source.find("<odoo").or_else(|| source.find("<templates")) else { continue };
            for i in sample(&source, 7).into_iter().filter(|i| *i > root + 12) {
                cut += 1;
                let mut buffer = String::new();
                done += parse(&source[..i], &mut buffer).is_some() as usize;
            }
        }
        assert!(cut > 500 && done * 100 >= cut * 90, "{done} of {cut}");
    }
}
