//! Release notes in Markdown turned into lines to show: headings, bullets and paragraphs.
//! Links show their text, `**`, `__` and backticks are dropped, everything else stays as
//! written.

/// A line of release notes, without Markdown markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// `#` to `######`.
    Heading(String),
    /// `-`, `*` or `+` at any indent; following indented lines join it.
    Bullet(String),
    /// Lines up to a blank line, joined with spaces.
    Text(String),
}

/// The most characters [`lines`] returns, over all lines.
pub const MAX_CHARS: usize = 4000;

/// The lines to show for `markdown`. Past [`MAX_CHARS`] characters the text is cut there and a
/// `…` is added (to the cut line, or as a line of its own kind when the cut falls between lines).
pub fn lines(markdown: &str) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut open = false;
    for raw in markdown.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            open = false;
            continue;
        }
        let joins = open
            && match out.last() {
                Some(Line::Text(_)) => true,
                Some(Line::Bullet(_)) => raw.starts_with([' ', '\t']),
                _ => false,
            };
        if let Some(text) = heading(trimmed) {
            out.push(Line::Heading(inline(text)));
            open = false;
        } else if let Some(text) = bullet(trimmed) {
            out.push(Line::Bullet(inline(text)));
            open = true;
        } else if let (true, Some(Line::Bullet(text) | Line::Text(text))) = (joins, out.last_mut())
        {
            text.push(' ');
            text.push_str(&inline(trimmed));
        } else {
            out.push(Line::Text(inline(trimmed)));
            open = true;
        }
    }
    cap(out)
}

fn heading(line: &str) -> Option<&str> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    let rest = line[hashes..].strip_prefix(' ')?;
    let rest = rest.trim_end();
    let closed = rest.trim_end_matches('#');
    let text = if closed.is_empty() || closed.ends_with(' ') {
        closed.trim_end()
    } else {
        rest
    };
    (1..=6).contains(&hashes).then_some(text)
}

fn bullet(line: &str) -> Option<&str> {
    line.strip_prefix(['-', '*', '+'])?
        .strip_prefix(' ')
        .map(str::trim_start)
}

/// `[text](url)` becomes `text`; emphasis and code markers go.
fn inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('[') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let link = after.find("](").and_then(|close| {
            let url = &after[close + 2..];
            url.find(')').map(|end| (&after[..close], &url[end + 1..]))
        });
        match link {
            Some((label, tail)) if !label.contains('[') => {
                out.push_str(label);
                rest = tail;
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace("__", "").replace('`', "")
}

fn cap(lines: Vec<Line>) -> Vec<Line> {
    let mut left = MAX_CHARS;
    let mut out = Vec::new();
    for mut line in lines {
        let text = match &mut line {
            Line::Heading(text) | Line::Bullet(text) | Line::Text(text) => text,
        };
        let count = text.chars().count();
        if count > left {
            let cut: String = text.chars().take(left).collect();
            *text = format!("{cut}…");
            out.push(line);
            return out;
        }
        left -= count;
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(text: &str) -> Line {
        Line::Heading(text.into())
    }
    fn b(text: &str) -> Line {
        Line::Bullet(text.into())
    }
    fn t(text: &str) -> Line {
        Line::Text(text.into())
    }

    #[test]
    fn a_typical_release_text() {
        let md = "## What's new\n\n- Dictation in **12** languages\n- Faster `clipboard`\n\n### Fixes\r\n* A crash at start ([#12](https://github.com/x/issues/12))\r\n\r\n**Full Changelog**: https://github.com/x/compare/v1...v2\n";
        assert_eq!(
            lines(md),
            [
                h("What's new"),
                b("Dictation in 12 languages"),
                b("Faster clipboard"),
                h("Fixes"),
                b("A crash at start (#12)"),
                t("Full Changelog: https://github.com/x/compare/v1...v2"),
            ]
        );
    }

    #[test]
    fn empty_and_blank() {
        assert_eq!(lines(""), []);
        assert_eq!(lines("\n \n\t\n"), []);
    }

    #[test]
    fn headings_of_every_level_and_not_headings() {
        assert_eq!(lines("# One"), [h("One")]);
        assert_eq!(lines("###### Six ##"), [h("Six")]);
        assert_eq!(lines("####### Seven"), [t("####### Seven")]);
        assert_eq!(lines("#tag"), [t("#tag")]);
        assert_eq!(lines("#"), [t("#")]);
        assert_eq!(lines("## About C#"), [h("About C#")]);
        assert_eq!(lines("## Empty ###   "), [h("Empty")]);
        assert_eq!(lines("# ###"), [h("")]);
    }

    #[test]
    fn paragraphs_join_until_a_blank_line() {
        assert_eq!(lines("one\ntwo\n\nthree"), [t("one two"), t("three")]);
        assert_eq!(lines("# Title\nbody"), [h("Title"), t("body")]);
    }

    #[test]
    fn bullets_nested_and_continued() {
        assert_eq!(lines("- a\n  - b\n+ c"), [b("a"), b("b"), b("c")]);
        assert_eq!(lines("- first line\n  goes on"), [b("first line goes on")]);
        assert_eq!(
            lines("- item\nnot indented"),
            [b("item"), t("not indented")]
        );
        assert_eq!(lines("-not a bullet"), [t("-not a bullet")]);
        assert_eq!(lines("- "), [t("-")]);
        assert_eq!(lines("1. numbered"), [t("1. numbered")]);
    }

    #[test]
    fn links_show_their_text() {
        assert_eq!(
            lines("see [the docs](https://x) and [faq](y)."),
            [t("see the docs and faq.")]
        );
        assert_eq!(
            lines("[a] and [b](c"),
            [t("[a] and [b](c")],
            "unclosed links stay"
        );
        assert_eq!(lines("[[x](y)"), [t("[x")]);
        assert_eq!(lines("[](empty)"), [t("")]);
        assert_eq!(lines("<https://x>"), [t("<https://x>")]);
    }

    #[test]
    fn everything_else_is_plain_text() {
        assert_eq!(lines("```\ncode\n```"), [t(" code ")]);
        assert_eq!(lines("> quote"), [t("> quote")]);
        assert_eq!(lines("<!-- note -->"), [t("<!-- note -->")]);
        assert_eq!(lines("---"), [t("---")]);
    }

    fn total(lines: &[Line]) -> usize {
        lines
            .iter()
            .map(|line| match line {
                Line::Heading(s) | Line::Bullet(s) | Line::Text(s) => s.chars().count(),
            })
            .sum()
    }

    #[test]
    fn exactly_at_the_cap_is_kept_whole() {
        let md = "x".repeat(MAX_CHARS);
        assert_eq!(lines(&md), [t(&md)]);
    }

    #[test]
    fn past_the_cap_is_cut_with_an_ellipsis() {
        let md = "é".repeat(MAX_CHARS + 1);
        let out = lines(&md);
        assert_eq!(out.len(), 1);
        assert_eq!(total(&out), MAX_CHARS + 1);
        assert!(matches!(&out[0], Line::Text(s) if s.ends_with("é…")));

        let many = "- item\n".repeat(MAX_CHARS);
        let out = lines(&many);
        assert_eq!(out.len(), MAX_CHARS / 4 + 1);
        assert_eq!(total(&out), MAX_CHARS + 1);
        assert!(matches!(out.last(), Some(Line::Bullet(s)) if s == "…"));
    }
}
