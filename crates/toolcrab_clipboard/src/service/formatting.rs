//! Basic formatting of a text entry for display: bold, italic, underline, strikethrough, links
//! and code, as style spans over the entry's PLAIN text. Pure, no GPUI.
//!
//! The spans come from the stored HTML through a small parser for a fixed tag set (no
//! network, no WebKit). Colours, backgrounds, font families and sizes are never taken.
//! The HTML's text is aligned with the plain text: whitespace (also non-breaking and
//! zero-width) does not count, and up to `MAX_BULLET_SKIP` characters at the start of a plain
//! line may be skipped (list bullets or numbers the copying app added). At the first character
//! that does not match, alignment stops: the spans before it are kept (every styled character
//! matched exactly), the rest stays plain.

use std::ops::Range;

/// Only this much of the HTML is read; the rest of the entry stays plain.
pub const MAX_HTML_BYTES: usize = 256 * 1024;
/// At most this many spans per entry.
pub const MAX_SPANS: usize = 2000;
/// Characters at the start of a plain line that may have no HTML counterpart ("• ", "12. ").
const MAX_BULLET_SKIP: usize = 4;

/// The basic styles a character can have.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub link: bool,
    pub code: bool,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        *self == Style::default()
    }

    /// The styles both have.
    fn shared(&self, other: &Style) -> Style {
        Style {
            bold: self.bold && other.bold,
            italic: self.italic && other.italic,
            underline: self.underline && other.underline,
            strike: self.strike && other.strike,
            link: self.link && other.link,
            code: self.code && other.code,
        }
    }
}

/// A style over `range`, byte offsets into the plain text (always on char boundaries).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: Style,
}

/// What one open tag changes; `None` leaves the outer value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Change {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    link: Option<bool>,
    code: Option<bool>,
}

impl Change {
    fn apply(&self, style: &mut Style) {
        let set = |target: &mut bool, value: Option<bool>| {
            if let Some(value) = value {
                *target = value;
            }
        };
        set(&mut style.bold, self.bold);
        set(&mut style.italic, self.italic);
        set(&mut style.underline, self.underline);
        set(&mut style.strike, self.strike);
        set(&mut style.link, self.link);
        set(&mut style.code, self.code);
    }
}

/// Spans for `plain` from the stored `html` bytes (only the first `MAX_HTML_BYTES`).
pub fn spans_from_html(plain: &str, html: &[u8]) -> Vec<Span> {
    let html = String::from_utf8_lossy(&html[..html.len().min(MAX_HTML_BYTES)]);
    align(plain, &html_chars(&html))
}

/// The text of `html` as characters with their style. Block tags and `<br>` give a line
/// break; the contents of `head`, `script`, `style`, `title`, `template` and `noscript` and
/// comments are skipped; unknown tags are ignored but their text is kept.
pub fn html_chars(html: &str) -> Vec<(char, Style)> {
    let mut out = Vec::new();
    let mut stack: Vec<(String, Change)> = Vec::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        if rest.starts_with('<') {
            let Some(end) = rest.find('>') else {
                break; // A tag cut off: nothing more is text.
            };
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            let (closing, name, attributes) = split_tag(tag);
            if name.is_empty() || name.starts_with('!') || name.starts_with('?') {
                continue;
            }
            if !closing && SKIPPED.contains(&name.as_str()) {
                let close = format!("</{name}");
                rest = find_ignore_case(rest, &close).map_or("", |at| {
                    let after = &rest[at..];
                    after.find('>').map_or("", |end| &after[end + 1..])
                });
                continue;
            }
            if BREAKS.contains(&name.as_str()) || (BLOCKS.contains(&name.as_str())) {
                out.push(('\n', current(&stack)));
            }
            if VOID.contains(&name.as_str()) || tag.trim_end().ends_with('/') {
                continue;
            }
            if closing {
                if let Some(at) = stack.iter().rposition(|(open, _)| *open == name) {
                    stack.truncate(at);
                }
            } else {
                stack.push((name.clone(), change_for(&name, attributes)));
            }
            continue;
        }
        let text_end = rest.find('<').unwrap_or(rest.len());
        let style = current(&stack);
        decode_entities(&rest[..text_end], |c| out.push((c, style)));
        rest = &rest[text_end..];
    }
    out
}

const SKIPPED: [&str; 6] = ["head", "script", "style", "title", "template", "noscript"];
const VOID: [&str; 8] = ["br", "img", "hr", "meta", "link", "input", "wbr", "col"];
const BREAKS: [&str; 2] = ["br", "hr"];
const BLOCKS: [&str; 20] = [
    "p",
    "div",
    "li",
    "ul",
    "ol",
    "tr",
    "table",
    "blockquote",
    "pre",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "dd",
];

fn current(stack: &[(String, Change)]) -> Style {
    let mut style = Style::default();
    for (_, change) in stack {
        change.apply(&mut style);
    }
    style
}

/// (closing, lowercase name, attribute text) of the text between `<` and `>`.
fn split_tag(tag: &str) -> (bool, String, &str) {
    let tag = tag.trim_start();
    let (closing, tag) = match tag.strip_prefix('/') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, tag),
    };
    let end = tag
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(tag.len());
    (closing, tag[..end].to_ascii_lowercase(), &tag[end..])
}

fn change_for(name: &str, attributes: &str) -> Change {
    let mut change = Change::default();
    match name {
        "b" | "strong" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => change.bold = Some(true),
        "i" | "em" | "cite" | "var" => change.italic = Some(true),
        "u" | "ins" => change.underline = Some(true),
        "s" | "strike" | "del" => change.strike = Some(true),
        "a" => change.link = Some(find_ignore_case(attributes, "href").is_some()),
        "code" | "pre" | "kbd" | "tt" | "samp" => change.code = Some(true),
        _ => {}
    }
    if let Some(css) = attribute(attributes, "style") {
        apply_css(&css, &mut change);
    }
    change
}

/// The value of attribute `name` (quoted with " or ', or bare).
fn attribute(attributes: &str, name: &str) -> Option<String> {
    let lower = attributes.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        let before_ok = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
        let after = lower[from..].trim_start();
        if !before_ok || !after.starts_with('=') {
            continue;
        }
        let start = attributes.len() - after.len() + 1;
        let value = attributes[start..].trim_start();
        let quote = value.chars().next()?;
        return Some(if quote == '"' || quote == '\'' {
            let value = &value[1..];
            value[..value.find(quote).unwrap_or(value.len())].to_string()
        } else {
            let end = value.find(char::is_whitespace).unwrap_or(value.len());
            value[..end].to_string()
        });
    }
    None
}

fn apply_css(css: &str, change: &mut Change) {
    for declaration in css.split(';') {
        let Some((key, value)) = declaration.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        match key.as_str() {
            "font-weight" => {
                let bold = match value.as_str() {
                    "bold" | "bolder" => Some(true),
                    "normal" | "lighter" => Some(false),
                    number => number.parse::<u32>().ok().map(|weight| weight >= 600),
                };
                if bold.is_some() {
                    change.bold = bold;
                }
            }
            "font-style" => {
                change.italic = Some(value.starts_with("italic") || value.starts_with("oblique"))
            }
            "text-decoration" | "text-decoration-line" => {
                change.underline = Some(value.contains("underline"));
                change.strike = Some(value.contains("line-through"));
            }
            "font-family"
                if ["mono", "courier", "consolas", "menlo"]
                    .iter()
                    .any(|font| value.contains(font)) =>
            {
                change.code = Some(true);
            }
            _ => {}
        }
    }
}

fn find_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|&at| haystack[at..at + needle.len()].eq_ignore_ascii_case(needle))
}

/// Calls `push` with each character of `text`, entities decoded. An unknown or broken
/// entity stays as written.
fn decode_entities(text: &str, mut push: impl FnMut(char)) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        rest[..at].chars().for_each(&mut push);
        let after = &rest[at + 1..];
        let decoded = after
            .find(';')
            .filter(|end| *end <= 10)
            .and_then(|end| entity(&after[..end]).map(|c| (c, end)));
        match decoded {
            Some((c, end)) => {
                push(c);
                rest = &after[end + 1..];
            }
            None => {
                push('&');
                rest = after;
            }
        }
    }
    rest.chars().for_each(push);
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse::<u32>().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "middot" => '·',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "shy" => '\u{ad}',
        _ => return None,
    })
}

/// Characters that never count in the alignment.
fn ignorable(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' | '\u{ad}'
        )
}

/// Spans over `plain` from the styled HTML characters (see the module doc for the rule).
pub fn align(plain: &str, html: &[(char, Style)]) -> Vec<Span> {
    let mut styles: Vec<(usize, usize, Option<Style>)> = Vec::new(); // (start, end, style)
    let mut html = html.iter().filter(|(c, _)| !ignorable(*c)).peekable();
    let mut line_start = true;
    let mut skipped_on_line = 0;
    for (at, c) in plain.char_indices() {
        let end = at + c.len_utf8();
        if c == '\n' {
            line_start = true;
            skipped_on_line = 0;
        }
        if ignorable(c) {
            styles.push((at, end, None));
            continue;
        }
        let Some((wanted, style)) = html.peek().copied() else {
            break;
        };
        if *wanted == c {
            html.next();
            styles.push((at, end, Some(*style)));
            line_start = false;
        } else if line_start && skipped_on_line < MAX_BULLET_SKIP {
            // A bullet the app added: shown plain, never styled by its neighbours.
            skipped_on_line += 1;
            styles.push((at, end, Some(Style::default())));
        } else {
            break;
        }
    }
    spans_of(&styles)
}

/// Merges per-character styles into spans. Whitespace between two characters takes the styles
/// both share (a link's underline continues across a space); plain parts give no span.
fn spans_of(styles: &[(usize, usize, Option<Style>)]) -> Vec<Span> {
    // The next matched style after each position, found in one backward pass.
    let mut after: Vec<Option<Style>> = vec![None; styles.len()];
    let mut next = None;
    for (index, (_, _, style)) in styles.iter().enumerate().rev() {
        after[index] = next;
        if style.is_some() {
            next = *style;
        }
    }
    let mut filled: Vec<(usize, usize, Style)> = Vec::with_capacity(styles.len());
    let mut before: Option<Style> = None;
    for (index, (start, end, style)) in styles.iter().enumerate() {
        let shown = match (style, before, after[index]) {
            (Some(style), _, _) => *style,
            (None, Some(before), Some(after)) => before.shared(&after),
            _ => Style::default(),
        };
        if style.is_some() {
            before = *style;
        }
        filled.push((*start, *end, shown));
    }
    let mut spans: Vec<Span> = Vec::new();
    for (start, end, style) in filled {
        if style.is_plain() {
            continue;
        }
        match spans.last_mut() {
            Some(last) if last.range.end == start && last.style == style => last.range.end = end,
            _ => {
                if spans.len() == MAX_SPANS {
                    break;
                }
                spans.push(Span {
                    range: start..end,
                    style,
                });
            }
        }
    }
    spans
}

/// Spans moved onto one displayed line. `source` is the line's byte range in the plain text;
/// `map` gives, for each source byte offset of a character start in the line (and its end),
/// the offset in the displayed line; `shown` is the displayed line's length. Empty results
/// are dropped.
pub fn line_spans(
    spans: &[Span],
    source: Range<usize>,
    map: &dyn Fn(usize) -> usize,
    shown: usize,
) -> Vec<Span> {
    spans
        .iter()
        .filter_map(|span| {
            let start = span.range.start.max(source.start);
            let end = span.range.end.min(source.end);
            (start < end).then(|| Span {
                range: map(start).min(shown)..map(end).min(shown),
                style: span.style,
            })
        })
        .filter(|span| span.range.start < span.range.end)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOLD: Style = Style {
        bold: true,
        italic: false,
        underline: false,
        strike: false,
        link: false,
        code: false,
    };

    fn styled(plain: &str, html: &str) -> Vec<(String, Style)> {
        spans_from_html(plain, html.as_bytes())
            .into_iter()
            .map(|span| (plain[span.range].to_string(), span.style))
            .collect()
    }

    fn with(f: impl Fn(&mut Style)) -> Style {
        let mut style = Style::default();
        f(&mut style);
        style
    }

    #[test]
    fn bold_and_italic_tags_and_their_nesting() {
        assert_eq!(
            styled("a bold c", "a <b>bold</b> c"),
            [("bold".into(), BOLD)]
        );
        let both = with(|s| {
            s.bold = true;
            s.italic = true
        });
        assert_eq!(
            styled("one two three", "<b>one <i>two</i></b> three"),
            [("one ".into(), BOLD), ("two".into(), both)],
            "a space takes what both sides share"
        );
    }

    #[test]
    fn overlapping_and_unclosed_tags_never_go_wrong() {
        let italic = with(|s| s.italic = true);
        let both = with(|s| {
            s.bold = true;
            s.italic = true
        });
        // <b>x<i>y</b>z</i>: closing b also closes the inner i (it was opened inside).
        assert_eq!(
            styled("xyz", "<b>x<i>y</b>z</i>"),
            [("x".into(), BOLD), ("y".into(), both)]
        );
        assert_eq!(
            styled("ab", "<i>a<b>b"),
            [("a".into(), italic), ("b".into(), both)]
        );
        assert_eq!(
            styled("ab", "a</b>b"),
            [],
            "a stray closing tag changes nothing"
        );
    }

    #[test]
    fn a_link_with_bold_inside_and_an_anchor_without_href() {
        let link = with(|s| s.link = true);
        let bold_link = with(|s| {
            s.link = true;
            s.bold = true
        });
        assert_eq!(
            styled(
                "see the docs",
                r#"see <a href="https://x.example">the <b>docs</b></a>"#
            ),
            [("the ".into(), link), ("docs".into(), bold_link)]
        );
        assert_eq!(styled("name", r#"<a name="top">name</a>"#), []);
    }

    #[test]
    fn the_other_tags_and_inline_styles() {
        assert_eq!(styled("u", "<u>u</u>")[0].1, with(|s| s.underline = true));
        assert_eq!(styled("s", "<del>s</del>")[0].1, with(|s| s.strike = true));
        assert_eq!(styled("c", "<code>c</code>")[0].1, with(|s| s.code = true));
        assert_eq!(styled("k", "<kbd>k</kbd>")[0].1, with(|s| s.code = true));
        assert_eq!(
            styled("Title", "<h2>Title</h2>")[0].1,
            BOLD,
            "headings show bold"
        );
        assert_eq!(
            styled("w", r#"<span style="font-weight: 700">w</span>"#)[0].1,
            BOLD
        );
        assert_eq!(styled("w", r#"<span style="font-weight:500">w</span>"#), []);
        assert_eq!(
            styled(
                "w",
                r#"<span style='font-style:italic;text-decoration:underline line-through'>w</span>"#
            )[0]
            .1,
            with(|s| {
                s.italic = true;
                s.underline = true;
                s.strike = true
            })
        );
        // Google Docs wraps the whole copy in a bold tag that its style turns off.
        assert_eq!(
            styled(
                "plain bold",
                r#"<b style="font-weight:normal;" id="docs"><span>plain </span><span style="font-weight:700">bold</span></b>"#
            ),
            [("bold".into(), BOLD)]
        );
        assert_eq!(
            styled(
                "x",
                r#"<span style="color:red;background:white;font-size:40px">x</span>"#
            ),
            [],
            "colours and sizes are not taken"
        );
    }

    #[test]
    fn entities_are_decoded_and_unknown_ones_kept() {
        assert_eq!(
            styled("a & b", "<b>a &amp; b</b>"),
            [("a & b".into(), BOLD)]
        );
        assert_eq!(
            styled("x\u{a0}y", "<b>x&nbsp;y</b>"),
            [("x\u{a0}y".into(), BOLD)]
        );
        assert_eq!(
            styled("€ ✓", "<b>&#x20AC; &#10003;</b>"),
            [("€ ✓".into(), BOLD)]
        );
        assert_eq!(styled("&zz; x", "<b>&zz; x</b>"), [("&zz; x".into(), BOLD)]);
        assert_eq!(styled("<b>", "<i>&lt;b&gt;</i>")[0].0, "<b>");
        assert_eq!(
            styled("&#xFFFFFFF;", "<b>&#xFFFFFFF;</b>"),
            [("&#xFFFFFFF;".into(), BOLD)],
            "an invalid number stays as text"
        );
    }

    #[test]
    fn script_style_head_and_comments_are_skipped() {
        let html = "<html><head><title>T</title><style>b{}</style></head><body><!--StartFragment--><script>var a='<b>';</script><b>x</b><!--EndFragment--></body></html>";
        assert_eq!(styled("x", html), [("x".into(), BOLD)]);
        assert_eq!(
            styled("x", "<SCRIPT>no</SCRIPT><B>x</B>"),
            [("x".into(), BOLD)],
            "any case"
        );
    }

    #[test]
    fn whitespace_differences_and_block_breaks_do_not_matter() {
        let html = "<p><b>first   line</b></p>\n<p>second <i>line</i></p>";
        let italic = with(|s| s.italic = true);
        assert_eq!(
            styled("first line\n\nsecond line", html),
            [("first line".into(), BOLD), ("line".into(), italic)]
        );
        assert_eq!(styled("a\tb", "<b>a b</b>"), [("a\tb".into(), BOLD)]);
        assert_eq!(styled("ab", "<b>a\u{200b}b</b>"), [("ab".into(), BOLD)]);
    }

    #[test]
    fn list_bullets_the_app_added_are_skipped_at_line_starts_only() {
        let html = "<ul><li><b>one</b></li><li>two</li></ul>";
        assert_eq!(styled("• one\n• two", html), [("one".into(), BOLD)]);
        let both_bold = "<ul><li><b>one</b></li><li><b>two</b></li></ul>";
        assert_eq!(
            styled("• one\n• two", both_bold),
            [("one".into(), BOLD), ("two".into(), BOLD)],
            "a bullet between two bold items stays plain"
        );
        assert_eq!(styled("12. one\n13. two", html)[0].0, "one");
        assert_eq!(
            styled("one•two", "<b>one</b>two"),
            [("one".into(), BOLD)],
            "a mismatch inside a line stops the alignment"
        );
        assert_eq!(
            styled("12345one", "<b>one</b>"),
            [],
            "more than 4 skipped: stop"
        );
    }

    #[test]
    fn plain_text_shorter_or_longer_than_the_html() {
        assert_eq!(
            styled("ab", "<b>abcdef</b>"),
            [("ab".into(), BOLD)],
            "shorter"
        );
        assert_eq!(
            styled("abcdef", "<b>ab</b>"),
            [("ab".into(), BOLD)],
            "longer: rest plain"
        );
        assert_eq!(
            styled("ab X cd", "<b>ab</b> Y <b>cd</b>"),
            [("ab".into(), BOLD)],
            "a different character: spans before it are kept, none after"
        );
        assert_eq!(styled("", "<b>x</b>"), []);
        assert_eq!(styled("x", ""), []);
    }

    #[test]
    fn multi_byte_characters_at_span_edges_stay_on_boundaries() {
        let plain = "Привет 👋мир";
        let spans = spans_from_html(plain, "При<b>вет 👋</b>мир".as_bytes());
        assert_eq!(spans.len(), 1);
        assert_eq!(&plain[spans[0].range.clone()], "вет 👋");
        for span in &spans {
            assert!(
                plain.is_char_boundary(span.range.start) && plain.is_char_boundary(span.range.end)
            );
        }
    }

    #[test]
    fn empty_tags_give_no_span() {
        assert_eq!(styled("ab", "a<b></b>b<i> </i>"), []);
    }

    #[test]
    fn only_the_first_part_of_a_huge_document_is_read() {
        let plain = format!("{}x", "a".repeat(MAX_HTML_BYTES));
        let html = format!("{}<b>x</b>", "a".repeat(MAX_HTML_BYTES));
        assert_eq!(
            spans_from_html(&plain, html.as_bytes()),
            [],
            "x is past the cap"
        );
        let html = format!("<b>a</b>{}", "a".repeat(MAX_HTML_BYTES * 2));
        assert_eq!(spans_from_html(&plain, html.as_bytes()).len(), 1);
    }

    #[test]
    fn the_span_count_is_capped() {
        let plain = "a b ".repeat(MAX_SPANS + 10);
        let html = "<b>a</b> b ".repeat(MAX_SPANS + 10);
        assert_eq!(spans_from_html(&plain, html.as_bytes()).len(), MAX_SPANS);
    }

    #[test]
    fn malformed_and_truncated_documents_never_panic() {
        let doc = r#"<html><head><style>p{}</style></head><body><p class='x'>Héllo <b style="font-weight:bold">wörld 👋</b> &amp; <a href=x>li<i>nk</a></i> &#x1F600; &nbsp</p><!-- c --><script>if(a<b){}</script></body></html>"#;
        let plain = "Héllo wörld 👋 & link 😀";
        let mut cuts: Vec<usize> = (0..=doc.len())
            .filter(|at| doc.is_char_boundary(*at))
            .collect();
        cuts.extend([1, 2, 3]);
        for cut in cuts {
            let bytes = &doc.as_bytes()[..cut.min(doc.len())];
            for span in spans_from_html(plain, bytes) {
                assert!(plain.is_char_boundary(span.range.start));
                assert!(plain.is_char_boundary(span.range.end));
            }
            let _ = html_chars(&String::from_utf8_lossy(bytes));
        }
        for junk in [
            "<",
            ">",
            "<<>>",
            "</",
            "<!--",
            "&",
            "&#",
            "&#x;",
            "<a href=",
            "<b style=\"",
            "<script>",
            "< b>x",
            "<b\n>x</b\n>",
        ] {
            let _ = spans_from_html("x", junk.as_bytes());
        }
        assert_eq!(
            styled("x", "< b>x"),
            [("x".into(), BOLD)],
            "a space after < is tolerated"
        );
    }

    #[test]
    fn a_long_text_with_much_whitespace_is_fast() {
        let plain = format!("<{}>", " ".repeat(500_000));
        let html = format!("<b>&lt;{}&gt;</b>", " ".repeat(500_000));
        let started = std::time::Instant::now();
        assert_eq!(spans_from_html(&plain, html.as_bytes()).len(), 1);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn line_spans_map_and_clip_to_one_line() {
        let spans = vec![
            Span {
                range: 0..3,
                style: BOLD,
            },
            Span {
                range: 5..9,
                style: BOLD,
            },
        ];
        let lines = line_spans(&spans, 4..8, &|at| at - 4, 3);
        assert_eq!(
            lines,
            [Span {
                range: 1..3,
                style: BOLD
            }],
            "clipped at both ends"
        );
        assert!(
            line_spans(&spans, 3..5, &|at| at - 3, 2).is_empty(),
            "between spans"
        );
    }
}
