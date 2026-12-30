//! A tolerant reader of JSON with comments and trailing commas (JSONC) that keeps the byte span
//! of every value, and splices that insert, replace or remove one object member while every
//! other byte of the text (comments, order, indentation, line endings, a BOM) stays as it was.
//! Pure: text in, text out.

use std::ops::Range;

/// How deep objects and arrays may nest; deeper input is refused instead of overflowing the stack.
const MAX_DEPTH: usize = 128;

/// The text is not JSON(C); reading stopped at byte `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SyntaxError {
    pub(super) offset: usize,
}

/// One value and its byte span in the text.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Value {
    span: Range<usize>,
    pub(super) kind: Kind,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Kind {
    Object(Vec<Member>),
    Array(Vec<Value>),
    /// A string, escapes decoded, a lone surrogate as U+FFFD: to compare, never to write back
    /// ([`source`] gives the text as written).
    String(String),
    /// A number, `true`, `false` or `null`.
    Other,
}

/// One `"key": value` of an object.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Member {
    /// The key, decoded as in [`Kind::String`].
    pub(super) key: String,
    /// The key's span, quotes included.
    key_span: Range<usize>,
    pub(super) value: Value,
    /// The byte of the comma after the value, when there is one.
    comma: Option<usize>,
}

/// A replacement of the bytes in `range` by `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Splice {
    pub(super) range: Range<usize>,
    text: String,
}

/// A value to write: what Toolcrab's entries are made of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Json<'a> {
    Str(&'a str),
    Strs(Vec<&'a str>),
    Object(Vec<(&'a str, Json<'a>)>),
    Array(Vec<Json<'a>>),
    /// A value's text as it is, such as one cut from the file with [`source`].
    Raw(&'a str),
}

/// Where a key path leads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Lookup<'a> {
    /// The path's last key is member `index` of `object`.
    Found { object: &'a Value, index: usize },
    /// `path[depth]` is missing from `object`, the deepest object on the path.
    Missing { object: &'a Value, depth: usize },
}

/// Why a key path cannot be followed; the number is how many keys of the path name the culprit
/// (0: the top level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathError {
    NotObject(usize),
    /// The key appears more than once in its object.
    Duplicate(usize),
}

/// Reads `text`: one value, a leading BOM, comments (`//`, `/* */`) and trailing commas allowed.
pub(super) fn parse(text: &str) -> Result<Value, SyntaxError> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos: if text.starts_with('\u{FEFF}') { 3 } else { 0 },
        depth: 0,
    };
    parser.trivia()?;
    let value = parser.value()?;
    parser.trivia()?;
    if parser.pos != text.len() {
        return Err(parser.error());
    }
    Ok(value)
}

/// The 1-based line and column (in characters) of byte `offset`.
pub(super) fn line_column(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |n| n + 1);
    (
        before.matches('\n').count() + 1,
        before[line_start..].chars().count() + 1,
    )
}

/// The members of `value`; none when it is not an object.
pub(super) fn members(value: &Value) -> &[Member] {
    match &value.kind {
        Kind::Object(members) => members,
        _ => &[],
    }
}

/// The items of `value`; none when it is not an array.
pub(super) fn items(value: &Value) -> &[Value] {
    match &value.kind {
        Kind::Array(items) => items,
        _ => &[],
    }
}

/// The bytes of `value` in `text`, the text it was parsed from.
pub(super) fn source<'a>(text: &'a str, value: &Value) -> &'a str {
    &text[value.span.clone()]
}

/// The value of `key` in `object` when it appears exactly once.
pub(super) fn field<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    let mut hits = members(object).iter().filter(|member| member.key == key);
    let first = hits.next()?;
    hits.next().is_none().then_some(&first.value)
}

/// Follows the non-empty key `path` from `root` through objects.
pub(super) fn lookup<'a>(root: &'a Value, path: &[&str]) -> Result<Lookup<'a>, PathError> {
    let mut object = root;
    for (depth, key) in path.iter().enumerate() {
        let Kind::Object(members) = &object.kind else {
            return Err(PathError::NotObject(depth));
        };
        let mut hits = members
            .iter()
            .enumerate()
            .filter(|(_, member)| member.key == *key);
        let Some((index, member)) = hits.next() else {
            return Ok(Lookup::Missing { object, depth });
        };
        if hits.next().is_some() {
            return Err(PathError::Duplicate(depth + 1));
        }
        if depth + 1 == path.len() {
            return Ok(Lookup::Found { object, index });
        }
        object = &member.value;
    }
    Ok(Lookup::Missing { object, depth: 0 })
}

/// `text` with `splices` (ascending, not overlapping) applied.
pub(super) fn splice(text: &str, splices: &[Splice]) -> String {
    let mut out = text.to_string();
    for splice in splices.iter().rev() {
        out.replace_range(splice.range.clone(), &splice.text);
    }
    out
}

/// A new document holding `value`: two-space indents, LF, a final line break.
pub(super) fn document(value: &Json) -> String {
    let style = Style {
        nl: "\n",
        unit: "  ".into(),
        colon: ": ".into(),
        sep: " ".into(),
    };
    format!("{}\n", render(value, "", &style, true))
}

/// Adds `"key": value` as the last member of `object` (parsed from `text`, whose top level is
/// `root`). Layout follows the neighbours: own lines with their indent, or one line; a trailing
/// comma after the last member is kept and given to the new one too.
pub(super) fn insert(
    text: &str,
    root: &Value,
    object: &Value,
    key: &str,
    value: &Json,
) -> Vec<Splice> {
    let style = style(text, root, object);
    let open = object.span.start;
    let close = object.span.end - 1;
    let member = |indent: &str, multiline: bool| {
        format!(
            "{}{}{}",
            quote(key),
            style.colon,
            render(value, indent, &style, multiline)
        )
    };
    let nl = style.nl;
    let Some(last) = members(object).last() else {
        let outer = line_indent(text, open);
        let indent = format!("{outer}{}", style.unit);
        let member = member(&indent, true);
        return vec![if text[open + 1..close].contains('\n') {
            insertion(open + 1, format!("{nl}{indent}{member}"))
        } else {
            Splice {
                range: open + 1..close,
                text: format!("{nl}{indent}{member}{nl}{outer}"),
            }
        }];
    };
    let end = last.value.span.end;
    if own_line(text, last.key_span.start) {
        let indent = line_indent(text, last.key_span.start);
        let member = member(indent, true);
        match last.comma {
            Some(comma) => {
                let at = line_rest_end(text, comma + 1);
                vec![insertion(at, format!("{nl}{indent}{member},"))]
            }
            None => {
                let at = line_rest_end(text, end);
                vec![
                    insertion(end, ",".into()),
                    insertion(at, format!("{nl}{indent}{member}")),
                ]
            }
        }
    } else {
        let sep = &style.sep;
        let member = member("", false);
        match last.comma {
            Some(comma) => vec![insertion(comma + 1, format!("{sep}{member},"))],
            None => vec![insertion(end, format!(",{sep}{member}"))],
        }
    }
}

/// Replaces the value of member `index` of `object` by `value`, laid out like the member.
pub(super) fn replace(
    text: &str,
    root: &Value,
    object: &Value,
    index: usize,
    value: &Json,
) -> Vec<Splice> {
    let style = style(text, root, object);
    let member = &members(object)[index];
    let start = member.key_span.start;
    let multiline = own_line(text, start);
    vec![Splice {
        range: member.value.span.clone(),
        text: render(value, line_indent(text, start), &style, multiline),
    }]
}

/// Removes member `index` of `object` with its comma and, when it has its own line, that line.
/// Comments outside the member are kept. An object left with only whitespace inside becomes `{}`.
///
/// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
pub(super) fn remove(text: &str, object: &Value, index: usize) -> Vec<Splice> {
    let slots: Vec<Slot> = members(object)
        .iter()
        .map(|member| Slot {
            range: member.key_span.start..member.value.span.end,
            comma: member.comma,
        })
        .collect();
    take_out(text, object, &slots, index)
}

/// [`remove`] for item `index` of `array`; one left with only whitespace inside becomes `[]`.
pub(super) fn remove_item(text: &str, array: &Value, index: usize) -> Vec<Splice> {
    let slots: Vec<Slot> = items(array)
        .iter()
        .map(|item| Slot {
            range: item.span.clone(),
            comma: comma_after(text, item.span.end),
        })
        .collect();
    take_out(text, array, &slots, index)
}

/// The byte of the comma after the value that ends at `pos`, when there is one.
fn comma_after(text: &str, pos: usize) -> Option<usize> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        pos,
        depth: 0,
    };
    parser.trivia().ok()?;
    (parser.peek() == Some(b',')).then_some(parser.pos)
}

/// A member or an item of a container: its bytes and the comma after it.
struct Slot {
    range: Range<usize>,
    comma: Option<usize>,
}

/// Removes slot `index` of `slots`, all that `container` holds, as [`remove`] tells.
fn take_out(text: &str, container: &Value, slots: &[Slot], index: usize) -> Vec<Splice> {
    let slot = &slots[index];
    let (first, end) = (slot.range.start, slot.range.end);
    let own = own_line(text, first);
    let own_start = |after: usize| {
        if code_follows(text, after) {
            line_start(text, first)
        } else {
            break_before(text, first)
        }
    };
    let cuts = match slot.comma {
        Some(comma) => {
            let (mut start, mut stop) = (first, comma + 1);
            if own && !code_follows(text, stop) {
                start = break_before(text, first);
            } else if own || index == 0 {
                stop = text.len() - text[stop..].trim_start_matches([' ', '\t']).len();
            } else {
                start = text[..first].trim_end_matches([' ', '\t']).len();
            }
            join(text, start..end, comma..stop)
        }
        None if index == 0 => {
            std::iter::once(if own { own_start(end) } else { first }..end).collect()
        }
        None => {
            let comma = slots[index - 1]
                .comma
                .expect("a slot before another has a comma");
            if own && text[comma + 1..break_before(text, first)].is_empty() {
                std::iter::once(comma..end).collect()
            } else if own {
                vec![comma..comma + 1, own_start(end)..end]
            } else {
                join(text, comma..comma + 1, first..end)
            }
        }
    };
    let inner = container.span.start + 1..container.span.end - 1;
    if slots.len() == 1 {
        let mut left = text[inner.clone()].to_string();
        for cut in cuts.iter().rev() {
            left.replace_range(cut.start - inner.start..cut.end - inner.start, "");
        }
        if left.trim().is_empty() {
            return vec![deletion(inner)];
        }
    }
    cuts.into_iter().map(deletion).collect()
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn error(&self) -> SyntaxError {
        SyntaxError { offset: self.pos }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    fn trivia(&mut self) -> Result<(), SyntaxError> {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'/') => match self.bytes.get(self.pos + 1) {
                    Some(b'/') => {
                        self.pos = self.text[self.pos..]
                            .find(['\n', '\r'])
                            .map_or(self.text.len(), |n| self.pos + n);
                    }
                    Some(b'*') => {
                        let length = self.text[self.pos + 2..]
                            .find("*/")
                            .ok_or_else(|| self.error())?;
                        self.pos += length + 4;
                    }
                    _ => return Err(self.error()),
                },
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self) -> Result<Value, SyntaxError> {
        let start = self.pos;
        let kind = match self.peek() {
            Some(b'{') => self.object()?,
            Some(b'[') => self.array()?,
            Some(b'"') => Kind::String(self.string()?),
            Some(b't') => self.word("true")?,
            Some(b'f') => self.word("false")?,
            Some(b'n') => self.word("null")?,
            Some(b'-' | b'0'..=b'9') => self.number()?,
            _ => return Err(self.error()),
        };
        Ok(Value {
            span: start..self.pos,
            kind,
        })
    }

    fn nest(&mut self) -> Result<(), SyntaxError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.error());
        }
        self.pos += 1;
        Ok(())
    }

    fn object(&mut self) -> Result<Kind, SyntaxError> {
        self.nest()?;
        let mut members = Vec::new();
        loop {
            self.trivia()?;
            match self.peek() {
                Some(b'}') => break,
                Some(b'"') => {}
                _ => return Err(self.error()),
            }
            let key_start = self.pos;
            let key = self.string()?;
            let key_span = key_start..self.pos;
            self.trivia()?;
            if self.peek() != Some(b':') {
                return Err(self.error());
            }
            self.pos += 1;
            self.trivia()?;
            let value = self.value()?;
            self.trivia()?;
            let comma = (self.peek() == Some(b',')).then_some(self.pos);
            members.push(Member {
                key,
                key_span,
                value,
                comma,
            });
            if comma.is_some() {
                self.pos += 1;
            } else if self.peek() != Some(b'}') {
                return Err(self.error());
            }
        }
        self.pos += 1;
        self.depth -= 1;
        Ok(Kind::Object(members))
    }

    fn array(&mut self) -> Result<Kind, SyntaxError> {
        self.nest()?;
        let mut items = Vec::new();
        loop {
            self.trivia()?;
            if self.peek() == Some(b']') {
                break;
            }
            items.push(self.value()?);
            self.trivia()?;
            if self.peek() == Some(b',') {
                self.pos += 1;
            } else if self.peek() != Some(b']') {
                return Err(self.error());
            }
        }
        self.pos += 1;
        self.depth -= 1;
        Ok(Kind::Array(items))
    }

    fn string(&mut self) -> Result<String, SyntaxError> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.text[self.pos..].chars().next() else {
                return Err(self.error());
            };
            match c {
                '"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                '\\' => {
                    self.pos += 1;
                    out.push(self.escape()?);
                }
                c if c < ' ' => return Err(self.error()),
                c => {
                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    /// Decision record: `docs/adr/0066-reading-agent-programs-and-configs.md`.
    fn escape(&mut self) -> Result<char, SyntaxError> {
        let simple = match self.peek() {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.pos += 1;
                let unit = self.hex4()?;
                let after = self.pos;
                if (0xD800..0xDC00).contains(&unit) && self.text[after..].starts_with("\\u") {
                    self.pos += 2;
                    let low = self.hex4()?;
                    if (0xDC00..0xE000).contains(&low) {
                        let code = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                        return Ok(char::from_u32(code).expect("a surrogate pair is a character"));
                    }
                    self.pos = after;
                }
                return Ok(char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            _ => return Err(self.error()),
        };
        self.pos += 1;
        Ok(simple)
    }

    fn hex4(&mut self) -> Result<u32, SyntaxError> {
        let digits = self
            .text
            .get(self.pos..self.pos + 4)
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| self.error())?;
        self.pos += 4;
        Ok(u32::from_str_radix(digits, 16).expect("four hex digits"))
    }

    /// `-? (0 | [1-9][0-9]*) (\.[0-9]+)? ([eE][+-]?[0-9]+)?`; what follows is the caller's.
    fn number(&mut self) -> Result<Kind, SyntaxError> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            self.digits()?;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        Ok(Kind::Other)
    }

    /// One or more digits.
    fn digits(&mut self) -> Result<(), SyntaxError> {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(self.error());
        }
        Ok(())
    }

    fn word(&mut self, word: &str) -> Result<Kind, SyntaxError> {
        let rest = &self.text[self.pos..];
        let after = rest.as_bytes().get(word.len());
        if !rest.starts_with(word) || after.is_some_and(|b| b.is_ascii_alphanumeric()) {
            return Err(self.error());
        }
        self.pos += word.len();
        Ok(Kind::Other)
    }
}

/// How new text is laid out, copied from the file.
struct Style {
    nl: &'static str,
    /// One indent level.
    unit: String,
    /// Between a key and its value, as `: `.
    colon: String,
    /// After a comma on one line.
    sep: String,
}

fn style(text: &str, root: &Value, object: &Value) -> Style {
    let members = members(object);
    let colon = members
        .iter()
        .map(|member| &text[member.key_span.end..member.value.span.start])
        .find(|colon| colon.trim() == ":" && !colon.contains('\n'))
        .unwrap_or(": ");
    let sep = members
        .windows(2)
        .filter_map(|pair| Some(&text[pair[0].comma? + 1..pair[1].key_span.start]))
        .find(|sep| sep.chars().all(|c| c == ' ' || c == '\t'))
        .unwrap_or(" ");
    Style {
        nl: if text.contains("\r\n") { "\r\n" } else { "\n" },
        unit: unit(text, root).unwrap_or("  ").to_string(),
        colon: colon.to_string(),
        sep: sep.to_string(),
    }
}

/// The file's indent step: what a member on its own line adds to its object's line indent.
fn unit<'a>(text: &'a str, value: &Value) -> Option<&'a str> {
    match &value.kind {
        Kind::Object(members) => {
            let outer = line_indent(text, value.span.start);
            members
                .iter()
                .find_map(|member| {
                    let start = member.key_span.start;
                    let indent = line_indent(text, start);
                    (own_line(text, start) && indent.len() > outer.len())
                        .then(|| indent.strip_prefix(outer))
                        .flatten()
                })
                .or_else(|| members.iter().find_map(|member| unit(text, &member.value)))
        }
        Kind::Array(items) => items.iter().find_map(|item| unit(text, item)),
        _ => None,
    }
}

fn render(value: &Json, indent: &str, style: &Style, multiline: bool) -> String {
    match value {
        Json::Str(text) => quote(text),
        Json::Raw(text) => text.to_string(),
        Json::Array(items) if items.is_empty() => "[]".into(),
        Json::Array(items) if multiline => {
            let inner = format!("{indent}{}", style.unit);
            let items: Vec<String> = items
                .iter()
                .map(|item| format!("{}{inner}{}", style.nl, render(item, &inner, style, true)))
                .collect();
            format!("[{}{}{indent}]", items.join(","), style.nl)
        }
        Json::Array(items) => {
            let items: Vec<String> = items
                .iter()
                .map(|item| render(item, "", style, false))
                .collect();
            format!("[{}]", items.join(&format!(",{}", style.sep)))
        }
        Json::Strs(items) => {
            let items: Vec<String> = items.iter().map(|item| quote(item)).collect();
            format!("[{}]", items.join(&format!(",{}", style.sep)))
        }
        Json::Object(fields) if fields.is_empty() => "{}".into(),
        Json::Object(fields) if multiline => {
            let inner = format!("{indent}{}", style.unit);
            let fields: Vec<String> = fields
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}{inner}{}{}{}",
                        style.nl,
                        quote(key),
                        style.colon,
                        render(value, &inner, style, true)
                    )
                })
                .collect();
            format!("{{{}{}{indent}}}", fields.join(","), style.nl)
        }
        Json::Object(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}{}{}",
                        quote(key),
                        style.colon,
                        render(value, "", style, false)
                    )
                })
                .collect();
            format!("{{{}}}", fields.join(&format!(",{}", style.sep)))
        }
    }
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("a string serializes")
}

fn insertion(at: usize, text: String) -> Splice {
    Splice {
        range: at..at,
        text,
    }
}

fn deletion(range: Range<usize>) -> Splice {
    Splice {
        range,
        text: String::new(),
    }
}

/// `first` and `second` as one range when only whitespace is between them.
fn join(text: &str, first: Range<usize>, second: Range<usize>) -> Vec<Range<usize>> {
    if text[first.end..second.start].trim().is_empty() {
        std::iter::once(first.start..second.end).collect()
    } else {
        vec![first, second]
    }
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |n| n + 1)
}

/// The spaces and tabs that start the line holding `pos`.
fn line_indent(text: &str, pos: usize) -> &str {
    let line = &text[line_start(text, pos)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// Whether only spaces and tabs come before `pos` on its line.
fn own_line(text: &str, pos: usize) -> bool {
    text[line_start(text, pos)..pos]
        .chars()
        .all(|c| c == ' ' || c == '\t')
}

/// The line break that ends the line before the one holding `pos` (its `\r` for CRLF).
fn break_before(text: &str, pos: usize) -> usize {
    let nl = line_start(text, pos) - 1;
    if text[..nl].ends_with('\r') {
        nl - 1
    } else {
        nl
    }
}

/// Whether the line holding `pos` has more than blanks and a `//` comment after it.
fn code_follows(text: &str, pos: usize) -> bool {
    line_rest_end(text, pos) == pos && {
        let rest = text[pos..].trim_start_matches([' ', '\t']);
        !(rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n"))
    }
}

/// Where a new line goes after `pos`: past spaces, tabs and a `//` comment to the line's end;
/// `pos` itself when anything else follows on the line.
fn line_rest_end(text: &str, pos: usize) -> usize {
    let rest = &text[pos..];
    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
    let line = line.strip_suffix('\r').unwrap_or(line);
    let code = line.trim_start_matches([' ', '\t']);
    if code.is_empty() || code.starts_with("//") {
        pos + line.len()
    } else {
        pos
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Json<'static> {
        Json::Object(vec![("c", Json::Str("x")), ("d", Json::Strs(vec!["mcp"]))])
    }

    /// The object at `path` (empty: the top level) of `root`.
    fn object<'a>(root: &'a Value, path: &[&str]) -> &'a Value {
        path.iter()
            .fold(root, |value, key| field(value, key).unwrap())
    }

    /// `text` with `entry()` added as `k` to the object at `path`.
    fn add(text: &str, path: &[&str]) -> String {
        let root = parse(text).unwrap();
        let target = object(&root, path);
        assert!(field(target, "k").is_none());
        splice(text, &insert(text, &root, target, "k", &entry()))
    }

    /// `text` without the member `key` of the object at `path`.
    fn drop_key(text: &str, path: &[&str], key: &str) -> String {
        let root = parse(text).unwrap();
        let target = object(&root, path);
        let index = members(target).iter().position(|m| m.key == key).unwrap();
        splice(text, &remove(text, target, index))
    }

    /// Adds `k` at `path`, checks it reads back, removes it and checks the original returns.
    fn round_trip(text: &str, path: &[&str]) -> String {
        let added = add(text, path);
        let root = parse(&added).unwrap_or_else(|e| panic!("{e:?} in {added:?}"));
        let mut full = path.to_vec();
        full.push("k");
        let Ok(Lookup::Found { object, index }) = lookup(&root, &full) else {
            panic!("k not found in {added:?}");
        };
        assert!(matches!(
            field(&members(object)[index].value, "d").map(|v| &v.kind),
            Some(Kind::Array(items)) if items.len() == 1
        ));
        assert_eq!(drop_key(&added, path, "k"), text, "after {added:?}");
        added
    }

    #[test]
    fn adds_on_own_lines_with_the_neighbours_indent() {
        let text = "{\n  \"a\": 1,\n  \"b\": 2\n}\n";
        assert_eq!(
            round_trip(text, &[]),
            "{\n  \"a\": 1,\n  \"b\": 2,\n  \"k\": {\n    \"c\": \"x\",\n    \"d\": [\"mcp\"]\n  }\n}\n"
        );
    }

    #[test]
    fn crlf_and_tabs_are_copied() {
        let text = "{\r\n\t\"s\": {\r\n\t\t\"a\": 1\r\n\t}\r\n}\r\n";
        assert_eq!(
            round_trip(text, &["s"]),
            "{\r\n\t\"s\": {\r\n\t\t\"a\": 1,\r\n\t\t\"k\": {\r\n\t\t\t\"c\": \"x\",\r\n\t\t\t\"d\": [\"mcp\"]\r\n\t\t}\r\n\t}\r\n}\r\n"
        );
    }

    #[test]
    fn four_space_indent_is_found_in_another_object() {
        let text = "{\n    \"a\": {\n        \"b\": 1\n    },\n    \"s\": {}\n}";
        let added = add(text, &["s"]);
        assert_eq!(
            added,
            "{\n    \"a\": {\n        \"b\": 1\n    },\n    \"s\": {\n        \"k\": {\n            \"c\": \"x\",\n            \"d\": [\"mcp\"]\n        }\n    }\n}"
        );
        assert_eq!(
            drop_key(&added, &["s"], "k"),
            text,
            "an emptied object is `{{}}` again"
        );
    }

    #[test]
    fn comments_in_every_position_survive() {
        let text = "// head\n/* block\n   head */ { /* a */ \"a\" /* b */ : /* c */ 1 /* d */ , // e\n  \"b\": \"x // no /* no */ {}\" // f\n  /* g */\n} // tail\n";
        round_trip(text, &[]);
        for key in ["a", "b"] {
            let removed = drop_key(text, &[], key);
            for comment in [
                "// head", "/* a */", "/* d */", "// e", "// f", "/* g */", "// tail",
            ] {
                assert!(removed.contains(comment), "{comment} lost: {removed:?}");
            }
            parse(&removed).unwrap();
        }
        assert_eq!(
            drop_key(text, &[], "b"),
            "// head\n/* block\n   head */ { /* a */ \"a\" /* b */ : /* c */ 1 /* d */  // e // f\n  /* g */\n} // tail\n"
        );
    }

    #[test]
    fn a_line_comment_after_the_last_member_stays_on_its_line() {
        let text = "{\n  \"a\": 1 // note\n}";
        assert_eq!(
            round_trip(text, &[]),
            "{\n  \"a\": 1, // note\n  \"k\": {\n    \"c\": \"x\",\n    \"d\": [\"mcp\"]\n  }\n}"
        );
        round_trip("{\n  \"a\": 1 /* x */\n}", &[]);
        round_trip("{\n  \"a\": 1   \n}", &[]);
    }

    #[test]
    fn trailing_commas_are_kept_and_copied() {
        let text = "{\n  \"a\": [1, 2,],\n}\n";
        assert_eq!(
            round_trip(text, &[]),
            "{\n  \"a\": [1, 2,],\n  \"k\": {\n    \"c\": \"x\",\n    \"d\": [\"mcp\"]\n  },\n}\n"
        );
        round_trip("{\"a\": 1,}", &[]);
    }

    #[test]
    fn empty_objects() {
        assert_eq!(
            add("{}", &[]),
            "{\n  \"k\": {\n    \"c\": \"x\",\n    \"d\": [\"mcp\"]\n  }\n}"
        );
        round_trip("{}", &[]);
        round_trip("{\n  \"s\": {}\n}", &["s"]);
        round_trip("{ // only a comment\n}", &[]);
        for blank in ["{ }", "{\n}"] {
            let added = add(blank, &[]);
            assert_eq!(
                drop_key(&added, &[], "k"),
                "{}",
                "inner blanks are not kept"
            );
        }
    }

    #[test]
    fn removes_first_middle_last_and_only_member() {
        let text = "{\n  \"a\": 1,\n  \"b\": 2,\n  \"c\": 3\n}";
        assert_eq!(drop_key(text, &[], "a"), "{\n  \"b\": 2,\n  \"c\": 3\n}");
        assert_eq!(drop_key(text, &[], "b"), "{\n  \"a\": 1,\n  \"c\": 3\n}");
        assert_eq!(drop_key(text, &[], "c"), "{\n  \"a\": 1,\n  \"b\": 2\n}");
        assert_eq!(drop_key("{\n  \"a\": 1\n}", &[], "a"), "{}");
        assert_eq!(
            drop_key("{\"a\": 1, \"b\": 2, \"c\": 3}", &[], "a"),
            "{\"b\": 2, \"c\": 3}"
        );
        assert_eq!(
            drop_key("{\"a\": 1, \"b\": 2, \"c\": 3}", &[], "b"),
            "{\"a\": 1, \"c\": 3}"
        );
        assert_eq!(
            drop_key("{\"a\": 1, \"b\": 2, \"c\": 3}", &[], "c"),
            "{\"a\": 1, \"b\": 2}"
        );
        assert_eq!(drop_key("{ \"a\": 1 }", &[], "a"), "{}");
        assert_eq!(
            drop_key("{\n  \"a\": 1, // keep\n  \"b\": 2\n}", &[], "a"),
            "{ // keep\n  \"b\": 2\n}"
        );
        assert_eq!(
            drop_key("{\n  \"a\": 1, // e\n  \"b\": 2, \"c\": 3\n}", &[], "b"),
            "{\n  \"a\": 1, // e\n  \"c\": 3\n}",
            "code after the cut never joins a line comment"
        );
        assert_eq!(
            drop_key("{\n  \"a\": 1, // e\n  \"b\": 2}", &[], "b"),
            "{\n  \"a\": 1 // e\n}"
        );
    }

    /// `text`, an array, without its item `index`.
    fn drop_item(text: &str, index: usize) -> String {
        let root = parse(text).unwrap();
        let after = splice(text, &remove_item(text, &root, index));
        parse(&after).unwrap_or_else(|e| panic!("{e:?} in {after:?}"));
        after
    }

    #[test]
    fn removes_first_middle_last_and_only_item_and_keeps_the_other_bytes() {
        let lines = "[\n  1,\n  {\"a\":   2},\n  [3]\n]";
        assert_eq!(drop_item(lines, 0), "[\n  {\"a\":   2},\n  [3]\n]");
        assert_eq!(drop_item(lines, 1), "[\n  1,\n  [3]\n]");
        assert_eq!(drop_item(lines, 2), "[\n  1,\n  {\"a\":   2}\n]");
        assert_eq!(drop_item("[1, 2, 3]", 0), "[2, 3]");
        assert_eq!(drop_item("[1, 2, 3]", 1), "[1, 3]");
        assert_eq!(drop_item("[1, 2, 3]", 2), "[1, 2]");
        for only in ["[1]", "[ 1 ]", "[\n  1\n]", "[1,]"] {
            assert_eq!(drop_item(only, 0), "[]", "{only:?}");
        }
        assert_eq!(
            drop_item("[\r\n\t1, // one\r\n\t2, // two\r\n]", 1),
            "[\r\n\t1, // one // two\r\n]"
        );
        assert_eq!(
            drop_item("[1 /* , */, 2]", 0),
            "[ /* , */2]",
            "a comma in a comment is not the item's"
        );
        assert_eq!(drop_item("[1, 2 /* no comma */]", 1), "[1 /* no comma */]");
    }

    #[test]
    fn one_line_files_stay_on_one_line() {
        assert_eq!(
            round_trip("{\"a\": 1, \"b\": 2}", &[]),
            "{\"a\": 1, \"b\": 2, \"k\": {\"c\": \"x\", \"d\": [\"mcp\"]}}"
        );
        assert_eq!(
            round_trip("{\"a\":1,\"b\":2}\n", &[]),
            "{\"a\":1,\"b\":2,\"k\":{\"c\":\"x\",\"d\":[\"mcp\"]}}\n"
        );
        round_trip("{\"s\": {\"a\": true}}", &["s"]);
    }

    #[test]
    fn a_bom_stays_first() {
        let text = "\u{FEFF}{\n  \"a\": 1\n}\n";
        assert!(round_trip(text, &[]).starts_with("\u{FEFF}{\n"));
        assert_eq!(add("\u{FEFF}{}", &[]).chars().next(), Some('\u{FEFF}'));
    }

    #[test]
    fn deep_nesting_and_nested_targets() {
        let text = "{\"x\": {\n  \"y\": {\n    \"z\": {\n      \"a\": null\n    }\n  }\n}}";
        round_trip(text, &["x", "y", "z"]);
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&ok).is_ok());
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert!(parse(&deep).is_err());
        let objects = "{\"a\":".repeat(MAX_DEPTH + 1);
        assert!(parse(&objects).is_err());
    }

    #[test]
    fn strings_with_escapes_braces_and_slashes() {
        let text = r#"{"k\"ey": "{[//]}", "\u0041\ud83d\ude00": "a\\b\/c\n", "/*": "*/"}"#;
        let root = parse(text).unwrap();
        let keys: Vec<&str> = members(&root).iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, ["k\"ey", "A😀", "/*"]);
        assert_eq!(
            field(&root, "A😀").map(|v| &v.kind),
            Some(&Kind::String("a\\b/c\n".into()))
        );
        round_trip(text, &[]);
        assert_eq!(
            quote("C:\\Program Files\\t\"x\""),
            r#""C:\\Program Files\\t\"x\"""#
        );
    }

    #[test]
    fn a_lone_surrogate_escape_is_read_and_stays_as_written() {
        for (escaped, decoded) in [
            (r"hi \ud83d", "hi \u{FFFD}"),
            (r"\ude00 hi", "\u{FFFD} hi"),
            (r"\ud83d\u0041", "\u{FFFD}A"),
            (r"\ud83d\n", "\u{FFFD}\n"),
            (r"\ud83dx", "\u{FFFD}x"),
            (r"\ud83d\ud83d\ude00", "\u{FFFD}😀"),
            (r"\ud83d\ude00\ude00", "😀\u{FFFD}"),
            (r"\ude00\ud83d", "\u{FFFD}\u{FFFD}"),
            (r"\uD800", "\u{FFFD}"),
            (r"\uDBFF", "\u{FFFD}"),
            (r"\uDC00", "\u{FFFD}"),
            (r"\uDFFF", "\u{FFFD}"),
            (r"\uD7FF\uE000", "\u{D7FF}\u{E000}"),
            (r"\uD800\uDC00\uDBFF\uDFFF", "\u{10000}\u{10FFFF}"),
        ] {
            let text = format!("{{\n  \"a\": \"{escaped}\",\n  \"{escaped}\": 1\n}}\n");
            let root = parse(&text).unwrap_or_else(|e| panic!("{e:?} in {text:?}"));
            assert_eq!(
                field(&root, "a").map(|value| &value.kind),
                Some(&Kind::String(decoded.into())),
                "{escaped}"
            );
            assert_eq!(members(&root)[1].key, decoded, "{escaped}");
            round_trip(&text, &[]);
        }
    }

    #[test]
    fn replaces_a_value_in_the_members_layout() {
        let text = "{\n  \"k\": {\"old\": true}, // keep\n  \"a\": 1\n}";
        let root = parse(text).unwrap();
        let out = splice(text, &replace(text, &root, &root, 0, &entry()));
        assert_eq!(
            out,
            "{\n  \"k\": {\n    \"c\": \"x\",\n    \"d\": [\"mcp\"]\n  }, // keep\n  \"a\": 1\n}"
        );
        let inline = "{\"k\": 1, \"a\": 2}";
        let root = parse(inline).unwrap();
        assert_eq!(
            splice(inline, &replace(inline, &root, &root, 0, &entry())),
            "{\"k\": {\"c\": \"x\", \"d\": [\"mcp\"]}, \"a\": 2}"
        );
    }

    #[test]
    fn lookup_reports_missing_duplicates_and_non_objects() {
        let root = parse(r#"{"a": {"b": 1, "b": 2}, "c": [], "d": {}}"#).unwrap();
        assert!(matches!(
            lookup(&root, &["d", "x"]),
            Ok(Lookup::Missing { depth: 1, .. })
        ));
        assert!(matches!(
            lookup(&root, &["x", "y"]),
            Ok(Lookup::Missing { depth: 0, .. })
        ));
        assert_eq!(lookup(&root, &["a", "b"]), Err(PathError::Duplicate(2)));
        assert_eq!(lookup(&root, &["c", "x"]), Err(PathError::NotObject(1)));
        assert!(field(object(&root, &["a"]), "b").is_none(), "ambiguous");
        assert_eq!(
            lookup(&parse("[1]").unwrap(), &["a"]),
            Err(PathError::NotObject(0))
        );
        assert_eq!(
            lookup(&parse("\"s\"").unwrap(), &["a"]),
            Err(PathError::NotObject(0))
        );
    }

    #[test]
    fn every_truncation_is_refused() {
        let text = "{\n  // c\n  \"a\": [1, -2.5e3, true, false, null, \"\\u00e9 é\"],\n  /* d */ \"b\": {\"c\": {}}\n}";
        parse(text).unwrap();
        for (cut, _) in text.char_indices().skip(1) {
            assert!(parse(&text[..cut]).is_err(), "{:?}", &text[..cut]);
        }
        assert!(parse("").is_err());
    }

    #[test]
    fn broken_input_is_refused_with_its_place() {
        for broken in [
            "{\"a\": 1 \"b\": 2}",
            "{,}",
            "{\"a\"}",
            "{'a': 1}",
            "{\"a\": tru}",
            "{\"a\": truely}",
            "{\"a\": 1} x",
            "{ /* open }",
            "{\"a\": \"line\nbreak\"}",
            "{\"a\": \"\\x\"}",
            "{\"a\": \"\\uZZZZ\"}",
            "{\"a\": \"\\ud8\"}",
            "{\"a\": \"\\ud83d\\uZZZZ\"}",
            "{\"a\": \"\\ud83d\\ud8\"}",
            "{\"a\": \"\\ud83d\\x\"}",
            "{\"a\": \"\\ud83d",
            "{\"a\": -}",
            "{a: 1}",
            "/ {}",
            "[1,,2]",
            "{\"a\": 1,,}",
        ] {
            assert!(parse(broken).is_err(), "{broken:?}");
        }
        let text = "{\n  \"a\": 1,\n  \"b\" 2\n}";
        let error = parse(text).unwrap_err();
        assert_eq!(line_column(text, error.offset), (3, 7));
    }

    #[test]
    fn a_line_comment_ends_at_a_lone_cr_or_a_line_feed() {
        for text in [
            "{ // c\r \"toolcrab\": 1}",
            "{ // c\r\n \"toolcrab\": 1}",
            "{ // c\n \"toolcrab\": 1}",
        ] {
            let root = parse(text).unwrap_or_else(|e| panic!("{e:?} in {text:?}"));
            assert!(field(&root, "toolcrab").is_some(), "{text:?}");
        }
    }

    #[test]
    fn numbers_follow_the_json_grammar() {
        for good in [
            "0", "-0", "7", "-12", "10", "0.5", "-0.5", "1.25", "1e5", "1E+5", "1e-05", "-2.5E3",
        ] {
            assert!(parse(&format!("[{good}]")).is_ok(), "{good}");
        }
        for (bad, offset) in [
            ("1.2.3", 4),
            ("--1", 2),
            ("01", 2),
            ("-01", 3),
            ("1e+", 4),
            ("1e", 3),
            ("1.", 3),
            (".5", 1),
            ("+1", 1),
            ("-", 2),
            ("1.e5", 3),
        ] {
            assert_eq!(
                parse(&format!("[{bad}]")),
                Err(SyntaxError { offset }),
                "{bad}"
            );
        }
    }
}
