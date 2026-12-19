//! Clean-up: markdown marks, fenced code and file paths removed, URLs marked for the word "link",
//! runs of end marks shortened, whitespace collapsed, the text cut into paragraphs. Each kept character knows the bytes of the
//! input it stands for.

use std::collections::HashMap;

use super::END_MARKS;
use super::Language;

/// Stands for a removed URL until the sentence's language picks the word for it.
pub(super) const LINK: char = '\u{E000}';

/// A character of the cleaned text and the input bytes it stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Ch {
    pub c: char,
    pub start: usize,
    pub end: usize,
    /// Written after a backslash: kept as is, never a markdown mark.
    pub escaped: bool,
}

/// The characters of `chars` as a string.
pub(super) fn text(chars: &[Ch]) -> String {
    chars.iter().map(|ch| ch.c).collect()
}

/// Characters dropped from the input: the byte order mark, the soft hyphen, the zero-width space
/// and non-joiner, and the word joiner.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{FEFF}' | '\u{AD}' | '\u{200B}' | '\u{200C}' | '\u{2060}'
    )
}

/// A control character other than `\n` and `\t`: never reaches the engine, which refuses a NUL.
fn control(c: char) -> bool {
    c.is_control() && c != '\n' && c != '\t'
}

/// Characters of the terminal control sequence at the start of `chars` (`ESC [`, parameter bytes,
/// a final byte, as in `\x1b[0m`); 0 when there is none.
fn escape_len(chars: &[char]) -> usize {
    if chars.first() != Some(&'\u{1B}') || chars.get(1) != Some(&'[') {
        return 0;
    }
    let body = chars[2..]
        .iter()
        .take_while(|c| ('!'..='?').contains(*c))
        .count();
    match chars.get(2 + body) {
        Some(c) if ('@'..='~').contains(c) => body + 3,
        _ => 0,
    }
}

const JOINER: char = '\u{200D}';

/// Whether `c` is dropped between `before` and `after`: an [`invisible`] character anywhere, the
/// zero-width joiner only inside a word, so that emoji sequences stay whole.
fn dropped(before: Option<char>, c: char, after: Option<char>) -> bool {
    invisible(c)
        || (c == JOINER
            && before.is_some_and(char::is_alphanumeric)
            && after.is_some_and(char::is_alphanumeric))
}

/// Characters skipped around block marks: whitespace and invisible characters.
fn skippable(c: char) -> bool {
    c.is_whitespace() || invisible(c)
}

/// The characters that end a line; `\r` also as the first half of `\r\n`.
const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// A line shorter than this share (in percent) of the text's longest line is not a hard wrap.
const SHORT_LINE_PERCENT: usize = 60;

/// A text whose longest line has fewer characters than this is not hard-wrapped at all.
const WRAP_WIDTH: usize = 60;

/// `line` without leading skippable characters.
fn trim_start(line: &str) -> &str {
    line.trim_start_matches(skippable)
}

/// `line` after its indent and quote marks.
fn after_quotes(line: &str) -> &str {
    let mut rest = trim_start(line);
    while let Some(after) = rest.strip_prefix('>') {
        rest = trim_start(after);
    }
    rest
}

#[derive(PartialEq)]
enum Block {
    Text,
    Heading,
    Item,
    /// A list item with a number: "1) Раз", or "1. Раз" when [`list_numbers`] takes it; else
    /// "8. Dezember 2026: …" is text.
    Numbered,
}

/// The cleaned paragraphs of `text`, none empty. A paragraph ends at a blank line, a fence, a line
/// with no letters or digits, a line break after a sentence end, or a line break before a line
/// whose first letter is upper-case when the line before is short (see [`short_line`]) and does
/// not end with a comma, semicolon or hyphen (a heading or a title without a mark); a heading and
/// a list item are paragraphs of their own. A line break after a soft hyphen between two letters
/// joins the word; any other line break is a space. `\r\n`, `\r`,
/// U+2028 and U+2029 break lines as `\n` does. A terminal control sequence (`\x1b[0m`) is
/// dropped; any other control character but `\n` and `\t` is a space.
pub(super) fn paragraphs(text: &str) -> Vec<Vec<Ch>> {
    let lines = lines(text);
    let bodies: Vec<&str> = lines
        .iter()
        .map(|line| line.trim_end_matches(LINE_BREAKS))
        .collect();
    let longest = bodies
        .iter()
        .map(|body| body.trim_end().chars().count())
        .max()
        .unwrap_or(0);
    let mut previous = "";
    let mut out = Vec::new();
    let mut current: Vec<Ch> = Vec::new();
    let mut fence = false;
    let mut offset = 0;
    let mut line_end = 0;
    for ((line, body), numbered) in lines.iter().zip(&bodies).zip(list_numbers(&bodies)) {
        let start = offset;
        offset += line.len();
        let previous_end = std::mem::replace(&mut line_end, start + body.len());
        if fence_line(body) {
            fence = !fence;
            flush(&mut current, &mut out);
            continue;
        }
        let (skip, block) = block_prefix(body, numbered);
        let content = &body[skip..];
        if fence || !content.chars().any(char::is_alphanumeric) {
            flush(&mut current, &mut out);
            continue;
        }
        let capital = content
            .chars()
            .find(|c| c.is_alphanumeric())
            .is_some_and(char::is_uppercase);
        let title_above = capital
            && !previous
                .trim_end()
                .ends_with([',', ';', '-', '\u{2010}', '\u{00AD}'])
            && short_line(previous, longest);
        if block != Block::Text || title_above || ends_sentence(&current) {
            flush(&mut current, &mut out);
        }
        let soft_wrap = previous
            .trim_end()
            .strip_suffix('\u{AD}')
            .is_some_and(|word| word.ends_with(char::is_alphabetic))
            && content.starts_with(char::is_alphabetic);
        if !current.is_empty() && !soft_wrap {
            current.push(Ch {
                c: '\n',
                start: previous_end,
                end: start,
                escaped: false,
            });
        }
        let at = start + skip;
        let all: Vec<char> = content.chars().collect();
        let mut escape = 0;
        current.extend(
            content
                .char_indices()
                .enumerate()
                .filter(|&(n, (_, c))| {
                    if escape == 0 {
                        escape = escape_len(&all[n..]);
                    }
                    if escape > 0 {
                        escape -= 1;
                        return false;
                    }
                    let before = n.checked_sub(1).map(|n| all[n]);
                    !dropped(before, c, all.get(n + 1).copied())
                })
                .map(|(_, (i, c))| Ch {
                    c: if control(c) { ' ' } else { c },
                    start: at + i,
                    end: at + i + c.len_utf8(),
                    escaped: false,
                }),
        );
        previous = body;
        if block == Block::Heading {
            flush(&mut current, &mut out);
        }
    }
    flush(&mut current, &mut out);
    out
}

/// Whether `line` is too short to be a hard wrap of a text whose longest line has `longest`
/// characters.
fn short_line(line: &str, longest: usize) -> bool {
    longest < WRAP_WIDTH || line.trim_end().chars().count() * 100 < longest * SHORT_LINE_PERCENT
}

/// The lines of `text`, each with its break: `\n`, `\r\n`, a lone `\r`, U+2028 or U+2029.
fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let lone_cr = c == '\r' && chars.peek().is_none_or(|&(_, next)| next != '\n');
        if lone_cr || (c != '\r' && LINE_BREAKS.contains(&c)) {
            let end = i + c.len_utf8();
            out.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// `chars` with each [`LINK`] written as the word for "link" in `language`.
pub(super) fn name_links(chars: &[Ch], language: Language) -> Vec<Ch> {
    let word = match language {
        Language::Ru => "ссылка",
        Language::Uk => "посилання",
        Language::En | Language::It | Language::Pt | Language::Other => "link",
        Language::De => "Link",
        Language::Es => "enlace",
        Language::Fr => "lien",
        Language::Tr => "bağlantı",
        Language::Ja => "リンク",
    };
    let mut out = Vec::with_capacity(chars.len());
    for &ch in chars {
        if ch.c == LINK {
            out.extend(word.chars().map(|c| Ch { c, ..ch }));
        } else {
            out.push(ch);
        }
    }
    out
}

fn flush(current: &mut Vec<Ch>, out: &mut Vec<Vec<Ch>>) {
    let cleaned = end_runs(&collapse(&marks(&urls_and_paths(&links(&escapes(
        current,
    ))))));
    if !cleaned.is_empty() {
        out.push(cleaned);
    }
    current.clear();
}

/// Bytes of the block marks at the start of `line` (indent, `>`, `#`, a list bullet or number)
/// and the kind of block it starts; a number with a dot only when `numbered`.
fn block_prefix(line: &str, numbered: bool) -> (usize, Block) {
    let mut rest = after_quotes(line);
    let hashes = rest.len() - rest.trim_start_matches('#').len();
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let block = if (1..=6).contains(&hashes) && rest[hashes..].starts_with(' ') {
        rest = &rest[hashes..];
        Block::Heading
    } else if let Some(after) = rest
        .strip_prefix(['-', '*', '+'])
        .filter(|after| after.starts_with(' '))
    {
        rest = after;
        Block::Item
    } else if (1..=3).contains(&digits)
        && let Some(after) = rest[digits..]
            .strip_prefix(['.', ')'])
            .filter(|after| after.starts_with(' '))
            .filter(|_| numbered || rest[digits..].starts_with(')'))
    {
        rest = after;
        Block::Numbered
    } else {
        Block::Text
    };
    let rest = trim_start(rest);
    (line.len() - rest.len(), block)
}

fn fence_line(line: &str) -> bool {
    let trimmed = trim_start(line);
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

/// The indent (the bytes before the digits, quote marks too), the end of the digits and the
/// number of a line that starts with "N. " or "N) ", and whether it is "N. ".
fn number(line: &str) -> Option<(usize, usize, usize, bool)> {
    let (skip, block) = block_prefix(line, true);
    if block != Block::Numbered {
        return None;
    }
    let head = line[..skip].trim_end_matches(skippable);
    let dot = head.ends_with('.');
    let head = head.strip_suffix(['.', ')'])?;
    let digits = head.trim_start_matches(|c: char| !c.is_ascii_digit());
    Some((
        head.len() - digits.len(),
        head.len(),
        digits.parse().ok()?,
        dot,
    ))
}

/// Which of `lines` start with a list number: "N) " always, "N. " when N is 1 or the nearest
/// numbered line before or after it at the same level has N − 1 or N + 1. Two numbered lines are
/// at the same level when their digits start or end at the same byte offset. A line of text
/// between them whose text starts at a column no deeper than the item's digits ends the search
/// (see [`columns`]); blank and deeper lines do not. Fence lines and the lines in a fence have no
/// number and do not end the search.
fn list_numbers(lines: &[&str]) -> Vec<bool> {
    let mut fence = false;
    let mut numbers: Vec<Option<(usize, usize, usize, bool)>> = Vec::with_capacity(lines.len());
    let mut depths: Vec<Option<usize>> = Vec::with_capacity(lines.len());
    for line in lines {
        let marker = fence_line(line);
        fence ^= marker;
        let number = number(line).filter(|_| !fence && !marker);
        numbers.push(number);
        depths.push(depth(line).filter(|_| !fence && !marker && number.is_none()));
    }
    let mut near = vec![Vec::new(); numbers.len()];
    for backward in [false, true] {
        let mut last: HashMap<(bool, usize), (usize, usize)> = HashMap::new();
        let mut indices: Vec<usize> = (0..numbers.len()).collect();
        if backward {
            indices.reverse();
        }
        for i in indices {
            if let Some((start, end, n, _)) = numbers[i] {
                let column = columns(&lines[i][..start]);
                for key in [(true, start), (false, end)] {
                    if let Some((m, _)) = last.insert(key, (n, column)) {
                        near[i].push(m);
                    }
                }
            } else if let Some(depth) = depths[i] {
                last.retain(|_, &mut (_, column)| column < depth);
            }
        }
    }
    numbers
        .iter()
        .zip(near)
        .map(|(number, near)| {
            number.is_some_and(|(_, _, n, dot)| {
                !dot || n == 1 || near.iter().any(|m: &usize| m.abs_diff(n) == 1)
            })
        })
        .collect()
}

/// The columns before the text of `line` (indent and quote marks), or `None` for a blank line.
fn depth(line: &str) -> Option<usize> {
    let rest = after_quotes(line);
    (!rest.is_empty()).then(|| columns(&line[..line.len() - rest.len()]))
}

/// The columns `prefix` takes: a tab moves to the next multiple of 4, an invisible character takes
/// none, any other character takes one.
fn columns(prefix: &str) -> usize {
    prefix.chars().fold(0, |column, c| match c {
        '\t' => column / 4 * 4 + 4,
        c if invisible(c) => column,
        _ => column + 1,
    })
}

/// Whether the raw paragraph so far ends with a sentence end mark, closing marks aside.
fn ends_sentence(chars: &[Ch]) -> bool {
    chars
        .iter()
        .rev()
        .map(|ch| ch.c)
        .find(|c| !c.is_whitespace() && !"*_`\"'»”)".contains(*c))
        .is_some_and(|c| END_MARKS.contains(&c))
}

/// A backslash before ASCII punctuation, a markdown escape, removed; the character after it is
/// marked escaped and spans the backslash too. A backslash before a line break or at the end, a
/// hard line break, removed.
fn escapes(chars: &[Ch]) -> Vec<Ch> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.c == '\\' && chars.get(i + 1).is_none_or(|next| next.c == '\n') {
            i += 1;
            continue;
        }
        if ch.c == '\\'
            && let Some(&next) = chars
                .get(i + 1)
                .filter(|next| next.c.is_ascii_punctuation())
        {
            out.push(Ch {
                start: ch.start,
                escaped: true,
                ..next
            });
            i += 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// `[text](url)` and `![text](url)` as `text`.
fn links(chars: &[Ch]) -> Vec<Ch> {
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].c == '['
            && !chars[i].escaped
            && let Some((close, after)) = link_at(chars, i)
        {
            if out.last().is_some_and(|ch: &Ch| ch.c == '!' && !ch.escaped) {
                out.pop();
            }
            out.extend_from_slice(&chars[i + 1..close]);
            i = after;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// For a link opening at `open`: the index of its `]` and the index after its `)`. The text is at
/// most 300 characters, the URL at most 2 000; neither crosses a line break.
fn link_at(chars: &[Ch], open: usize) -> Option<(usize, usize)> {
    let find = |from: usize, mark: char, cap: usize| {
        chars
            .get(from..)?
            .iter()
            .take(cap + 1)
            .take_while(|ch| ch.c != '\n')
            .position(|ch| ch.c == mark && !ch.escaped)
            .map(|at| from + at)
    };
    let close = find(open + 1, ']', 300)?;
    if chars
        .get(close + 1)
        .is_none_or(|ch| ch.c != '(' || ch.escaped)
    {
        return None;
    }
    let end = find(close + 2, ')', 2_000)?;
    Some((close, end + 1))
}

/// Each URL as one [`LINK`]; file paths removed. Brackets, quotes and punctuation around them stay.
fn urls_and_paths(chars: &[Ch]) -> Vec<Ch> {
    const OPEN: &str = "([<\"'«“`*_";
    const CLOSE: &str = ")]>\"'»”`*_.,;:!?…";
    let mut out = Vec::with_capacity(chars.len());
    for token in chars.split_inclusive(|ch| ch.c.is_whitespace()) {
        let body = token.len() - usize::from(token.last().is_some_and(|ch| ch.c.is_whitespace()));
        let lead = token[..body]
            .iter()
            .take_while(|ch| OPEN.contains(ch.c))
            .count();
        let trail = token[lead..body]
            .iter()
            .rev()
            .take_while(|ch| CLOSE.contains(ch.c))
            .count();
        let core = &token[lead..body - trail];
        let word = text(core);
        if is_url(&word) {
            out.extend_from_slice(&token[..lead]);
            out.push(Ch {
                c: LINK,
                start: core[0].start,
                end: core[core.len() - 1].end,
                escaped: false,
            });
            out.extend_from_slice(&token[body - trail..]);
        } else if is_path(&word) {
            out.extend_from_slice(&token[..lead]);
            out.extend_from_slice(&token[body - trail..]);
        } else {
            out.extend_from_slice(token);
        }
    }
    out
}

fn is_url(word: &str) -> bool {
    let lower = word.to_lowercase();
    ["http://", "https://", "ftp://", "file://", "www."]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && lower.len() > scheme.len())
}

/// A path by its look: rooted (`/`, `~/`, `./`, `../`, `C:\`), with a backslash, a domain then a
/// slash (`example.com/setup.exe`, see [`is_domain`]), or a folder (a segment with no dot but a leading one) then a
/// slash and a name with a file extension that has a letter (`src/main.rs`). `и/или`, `km/h`,
/// `1/2.5` and `Node.js/Vue.js` are not paths.
fn is_path(word: &str) -> bool {
    let bytes = word.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let extension = word.rsplit_once('/').is_some_and(|(folders, name)| {
        folders
            .split('/')
            .any(|folder| !folder.is_empty() && !folder.chars().skip(1).any(|c| c == '.'))
            && name.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty()
                    && (1..=5).contains(&ext.len())
                    && ext.chars().all(char::is_alphanumeric)
                    && ext.chars().any(char::is_alphabetic)
            })
    });
    ["/", "~/", "./", "../"]
        .iter()
        .any(|root| word.starts_with(root))
        || drive
        || word.contains('\\')
        || extension
        || word
            .split_once('/')
            .is_some_and(|(host, _)| is_domain(host))
}

/// Top-level domains a host may end with. Ones that are also common file extensions or
/// abbreviations (`md`, `rs`, `py`, `sh`, `js`, `ts`, `go`, `cc`, `so`, `zip`, `mov`) are left out:
/// a word that looks like an address with one of them is read, not dropped.
const TOP_DOMAINS: &[&str] = &[
    "com", "org", "net", "io", "dev", "app", "ai", "co", "me", "info", "edu", "gov", "biz", "pro",
    "xyz", "site", "online", "tech", "tv", "ru", "ua", "by", "kz", "uz", "ge", "am", "az", "lt",
    "lv", "ee", "de", "uk", "us", "eu", "fr", "es", "it", "pl", "nl", "be", "ch", "at", "se", "fi",
    "cz", "ca", "jp", "cn", "kr", "tr", "br", "il", "рф", "укр", "бел", "рус", "срб", "қаз",
];

/// Lower-case labels joined by dots, the last one a known top-level domain ([`TOP_DOMAINS`]),
/// optionally followed by a port: `example.com`, `sub.example.co.uk`, `example.com:8080`. A capital
/// (`Node.js`), a digit at the end (`v1.2`) or an unknown last label (`тыс.руб`, `file.txt`) make
/// it a name, not a domain.
fn is_domain(host: &str) -> bool {
    let name = match host.split_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        Some(_) => return false,
        None => host,
    };
    let labels: Vec<&str> = name.split('.').collect();
    let Some((&top, rest)) = labels.split_last() else {
        return false;
    };
    !rest.is_empty()
        && rest.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c == '-' || (c.is_alphanumeric() && !c.is_uppercase()))
        })
        && TOP_DOMAINS.contains(&top)
}

/// Emphasis, strike-through and code marks removed; `_` between letters becomes a space. Escaped
/// characters stay.
fn marks(chars: &[Ch]) -> Vec<Ch> {
    let mut out = Vec::with_capacity(chars.len());
    for (i, &ch) in chars.iter().enumerate() {
        let near = |offset: isize| {
            i.checked_add_signed(offset)
                .and_then(|j| chars.get(j))
                .map(|ch| ch.c)
        };
        match ch.c {
            _ if ch.escaped => out.push(ch),
            '`' | '*' => {}
            '~' if near(-1) == Some('~') || near(1) == Some('~') => {}
            '_' => {
                if near(-1).is_some_and(char::is_alphanumeric)
                    && near(1).is_some_and(char::is_alphanumeric)
                {
                    out.push(Ch { c: ' ', ..ch });
                }
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Runs of end marks shortened: three or more dots, or dots with `…`, as one `…`; a run of `!` or
/// of `?` as one. Mixed runs such as `?!` stay.
fn end_runs(chars: &[Ch]) -> Vec<Ch> {
    let mut out: Vec<Ch> = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let dots = chars[i..]
            .iter()
            .take_while(|ch| matches!(ch.c, '.' | '…'))
            .count();
        if dots >= 3 || (dots > 1 && chars[i..i + dots].iter().any(|ch| ch.c == '…')) {
            out.push(Ch {
                c: '…',
                end: chars[i + dots - 1].end,
                ..ch
            });
            i += dots;
            continue;
        }
        match out.last_mut() {
            Some(last) if matches!(ch.c, '!' | '?') && last.c == ch.c => last.end = ch.end,
            _ => out.push(ch),
        }
        i += 1;
    }
    out
}

/// Runs of whitespace as one space, none at the ends and none before closing punctuation.
fn collapse(chars: &[Ch]) -> Vec<Ch> {
    let mut out: Vec<Ch> = Vec::with_capacity(chars.len());
    for &ch in chars {
        if ch.c.is_whitespace() {
            if out.last().is_some_and(|last| last.c != ' ') {
                out.push(Ch { c: ' ', ..ch });
            }
            continue;
        }
        if ".,;:!?…)»”".contains(ch.c) && out.last().is_some_and(|last| last.c == ' ') {
            out.pop();
        }
        out.push(ch);
    }
    if out.last().is_some_and(|last| last.c == ' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{RU, prepared};
    use super::super::{Language, PrepareOptions};
    use super::*;

    fn cleaned(input: &str) -> Vec<String> {
        paragraphs(input).iter().map(|chars| text(chars)).collect()
    }

    #[test]
    fn a_line_break_is_a_space_or_ends_the_paragraph() {
        let cases: [(&str, &[&str]); 21] = [
            (
                "Заголовок\nТекст под ним.",
                &["Заголовок", "Текст под ним."],
            ),
            (
                "Заголовок\n\nТекст под ним.",
                &["Заголовок", "Текст под ним."],
            ),
            (
                "Заголовок\r\nТекст под ним.",
                &["Заголовок", "Текст под ним."],
            ),
            (
                "Заголовок\rТекст под ним.",
                &["Заголовок", "Текст под ним."],
            ),
            ("Заголовок\u{2028}Текст.", &["Заголовок", "Текст."]),
            ("Заголовок\u{2029}Текст.", &["Заголовок", "Текст."]),
            ("Title\nBody text.", &["Title", "Body text."]),
            (
                "Раз\nТекст.\nДва\nЕщё текст.",
                &["Раз", "Текст.", "Два", "Ещё текст."],
            ),
            ("Хлеб\nМолоко\nСыр", &["Хлеб", "Молоко", "Сыр"]),
            (
                "Заголовок\n«Цитата» под ним",
                &["Заголовок", "«Цитата» под ним"],
            ),
            (
                "фраза, перенесённая\nна новую строку.",
                &["фраза, перенесённая на новую строку."],
            ),
            (
                "a sentence wrapped\nin the middle.",
                &["a sentence wrapped in the middle."],
            ),
            ("перенос\r\nв строке", &["перенос в строке"]),
            ("перенос\rв строке", &["перенос в строке"]),
            ("перенос\u{2028}в строке", &["перенос в строке"]),
            ("Глава\n2 раздела", &["Глава 2 раздела"]),
            ("\nЗаголовок\nТекст\n", &["Заголовок", "Текст"]),
            ("\r\n\r\nТекст\r\n\r\n", &["Текст"]),
            ("\n", &[]),
            ("\r\n\u{2028}\u{2029}\r", &[]),
            ("", &[]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_heading_over_its_paragraph_is_a_unit_of_its_own() {
        let heading = "Устройство домашнего огорода";
        let first = "Расскажем, почему огород начинают с плана участка, а не с покупки семян.";
        let second = "Сравним грядки, теплицы и ящики.";
        for (break_, name) in [
            ("\n", "LF"),
            ("\n\n", "a blank line"),
            ("\r\n", "CR LF"),
            ("\u{2028}", "U+2028"),
        ] {
            let text = format!("{heading}{break_}{first} {second}");
            let pieces = prepared(&text, &RU);
            let units: Vec<(&str, bool)> = pieces
                .iter()
                .map(|piece| (piece.text.as_str(), piece.paragraph_end))
                .collect();
            assert_eq!(
                units,
                [
                    (heading, true),
                    (format!("{first} {second}").as_str(), true)
                ],
                "{name}"
            );
            assert_eq!(&text[pieces[0].source.clone()], heading, "{name}");
        }
        let wrapped = prepared("Мы обсудили, почему тесты\nпроверяют поведение.", &RU);
        let units: Vec<&str> = wrapped.iter().map(|piece| piece.text.as_str()).collect();
        assert_eq!(units, ["Мы обсудили, почему тесты проверяют поведение."]);
    }

    #[test]
    fn a_hard_wrap_before_a_capital_stays_in_the_paragraph() {
        let cases: [(&str, &[&str]); 8] = [
            (
                "Wir treffen uns am Montag im großen Besprechungsraum im zweiten Stock des\nBüros, um die Planung für das nächste Quartal gemeinsam zu besprechen.",
                &[
                    "Wir treffen uns am Montag im großen Besprechungsraum im zweiten Stock des Büros, um die Planung für das nächste Quartal gemeinsam zu besprechen.",
                ],
            ),
            (
                "We went over the plan for the next quarter in the big room, and after\nJohn had read the numbers out loud we agreed on the dates for the launch.",
                &[
                    "We went over the plan for the next quarter in the big room, and after John had read the numbers out loud we agreed on the dates for the launch.",
                ],
            ),
            (
                "The report was long and dense, so before the meeting this morning\nI read it twice and marked every number that had changed since May.",
                &[
                    "The report was long and dense, so before the meeting this morning I read it twice and marked every number that had changed since May.",
                ],
            ),
            ("Milk\nBread\nCheese", &["Milk", "Bread", "Cheese"]),
            (
                "Иван Петров,\nМария Иванова",
                &["Иван Петров, Мария Иванова"],
            ),
            (
                "Termine;\nMontag und Dienstag",
                &["Termine; Montag und Dienstag"],
            ),
            ("Rhein-\nMain-Gebiet", &["Rhein- Main-Gebiet"]),
            (
                "Einleitung\nDie Planung für das nächste Quartal steht, und wir treffen uns am Montag.",
                &[
                    "Einleitung",
                    "Die Planung für das nächste Quartal steht, und wir treffen uns am Montag.",
                ],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_short_line_before_a_capital_ends_the_paragraph() {
        let long = "w".repeat(100);
        // The longest line has 100 characters: under 60 ends the paragraph, 60 and more do not.
        for (width, split) in [(1, true), (59, true), (60, false), (61, false), (99, false)] {
            let above = "a".repeat(width);
            let expected = if split {
                vec![above.clone(), "Next.".to_owned(), long.clone()]
            } else {
                vec![format!("{above} Next."), long.clone()]
            };
            assert_eq!(
                cleaned(&format!("{above}\nNext.\n{long}")),
                expected,
                "{width}"
            );
        }
        // A text whose longest line is under 60 characters is not wrapped at all.
        for (width, split) in [(1, true), (59, true), (60, false), (61, false)] {
            let above = "a".repeat(width);
            let expected = if split {
                vec![above.clone(), "Next.".to_owned()]
            } else {
                vec![format!("{above} Next.")]
            };
            assert_eq!(cleaned(&format!("{above}\nNext.")), expected, "{width}");
        }
    }

    #[test]
    fn markdown_marks() {
        let cases: [(&str, &[&str]); 12] = [
            ("# Заголовок", &["Заголовок"]),
            ("### Глава три\nТекст", &["Глава три", "Текст"]),
            (
                "Это *важно* и **очень** _важно_.",
                &["Это важно и очень важно."],
            ),
            ("Это ~~не~~ так.", &["Это не так."]),
            ("snake_case и __init__", &["snake case и init"]),
            ("> Цитата\n> дальше.", &["Цитата дальше."]),
            (
                "- один\n- два\n* три\n+ четыре",
                &["один", "два", "три", "четыре"],
            ),
            ("1. Раз\n2) Два", &["Раз", "Два"]),
            (
                "Смотри [документацию](https://x.org/a_b) тут.",
                &["Смотри документацию тут."],
            ),
            ("![схема](img.png) ниже", &["схема ниже"]),
            (
                "Команда `cargo test` проходит.",
                &["Команда cargo test проходит."],
            ),
            ("До\n```rust\nfn main() {}\n```\nПосле", &["До", "После"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_number_with_a_dot_is_a_list_number_only_in_a_list() {
        let cases: [(&str, &[&str]); 45] = [
            ("1. Раз\n2. Два", &["Раз", "Два"]),
            ("1. Купить молоко", &["Купить молоко"]),
            (
                "Список дел:\n1. Купить молоко",
                &["Список дел:", "Купить молоко"],
            ),
            ("1. Install the package.", &["Install the package."]),
            (
                "1. Раз\n2. Два\n1. Ещё\n2. Всё",
                &["Раз", "Два", "Ещё", "Всё"],
            ),
            ("  1. Раз\n> 2. Два", &["Раз", "Два"]),
            (
                "Список:\n1. Раз\nи всё.\n3. Три",
                &["Список:", "Раз и всё.", "3. Три"],
            ),
            ("1) Раз", &["Раз"]),
            ("1) Раз\n5) Пять", &["Раз", "Пять"]),
            (
                "8. Dezember 2026: Wir eröffnen.",
                &["8. Dezember 2026: Wir eröffnen."],
            ),
            (
                "Neu.\n8. Dezember 2026: Wir eröffnen.",
                &["Neu.", "8. Dezember 2026: Wir eröffnen."],
            ),
            (
                "1. Mai: Feiertag.\n3. Oktober: Feiertag.",
                &["Mai: Feiertag.", "3. Oktober: Feiertag."],
            ),
            (
                "10. Mai: Fest.\n11. Mai: Markt.",
                &["Mai: Fest.", "Mai: Markt."],
            ),
            (
                "```\n1. a\n2. b\n```\n8. Dezember 2026: Wir eröffnen.",
                &["8. Dezember 2026: Wir eröffnen."],
            ),
            ("1. Mai: Wir feiern.", &["Mai: Wir feiern."]),
            ("1000. Mal\n2. Mal", &["1000. Mal 2. Mal"]),
            (
                "1. Шаг один\n   1. Подшаг\n   2. Подшаг\n2. Шаг два",
                &["Шаг один", "Подшаг", "Подшаг", "Шаг два"],
            ),
            (
                "1. Step one\n   1. Substep\n   2. Substep\n2. Step two",
                &["Step one", "Substep", "Substep", "Step two"],
            ),
            (
                "1. Купить молоко\n2. Купить хлеб\n\n8. марта у нас праздник.",
                &["Купить молоко", "Купить хлеб", "8. марта у нас праздник."],
            ),
            ("1. a\n\n2. b", &["a", "b"]),
            ("1. a.\n2. b.\n1. c.\n3. d.", &["a.", "b.", "c.", "3. d."]),
            ("1. a.\r\n2. b.\r\n4. c.", &["a.", "b.", "4. c."]),
            ("1. a\n  1. b.\n  3. c.\n2. d", &["a", "b.", "3. c.", "d"]),
            ("1. a\n  1. b\n2. c.\n  2. d.", &["a", "b", "c.", "d."]),
            ("```\n1. a\n```\n2. b", &["2. b"]),
            (
                "3. Купить хлеб\n4. Купить молоко\n5. Позвонить маме",
                &["Купить хлеб", "Купить молоко", "Позвонить маме"],
            ),
            (
                "3. Купити хліб\n4. Купити молоко",
                &["Купити хліб", "Купити молоко"],
            ),
            ("3. Buy bread\n4. Buy milk", &["Buy bread", "Buy milk"]),
            ("1) Раз\n2. Два", &["Раз", "Два"]),
            ("1. Раз\n2) Два\n3. Три", &["Раз", "Два", "Три"]),
            ("8. a\n\n9. b", &["a", "b"]),
            ("8. a\r\n9. b\r\n", &["a", "b"]),
            ("```\n7. a\n```\n8. b", &["8. b"]),
            ("8. a\n```\n9. b\n```", &["8. a"]),
            ("1. a\n  2. b", &["a 2. b"]),
            ("  1. a\n2. b", &["a 2. b"]),
            ("2. a\n  1. b\n  2. c\n3. d", &["a", "b", "c", "d"]),
            ("> 4. a\n> 5. b", &["a", "b"]),
            ("# 1. Title\n2. b", &["1. Title", "2. b"]),
            (
                " 8. Купить хлеб\n 9. Купить молоко\n10. Позвонить маме",
                &["Купить хлеб", "Купить молоко", "Позвонить маме"],
            ),
            (
                " 8. Buy bread\n 9. Buy milk\n10. Call mum",
                &["Buy bread", "Buy milk", "Call mum"],
            ),
            (" 9. a\n10. b", &["a", "b"]),
            ("99. a\n100. b", &["a", "b"]),
            (" 99. a\n100. b", &["a", "b"]),
            ("9. a\n 10. b", &["9. a 10. b"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn text_between_items_ends_a_list() {
        let cases: [(&str, &[&str]); 9] = [
            (
                "1. Begrüßung\nWir treffen uns am\n2. Dezember, 10 Uhr.",
                &["Begrüßung", "Wir treffen uns am 2. Dezember, 10 Uhr."],
            ),
            (
                "1. Begrüßung.\nDas Treffen ist am\n2. Dezember.",
                &["Begrüßung.", "Das Treffen ist am 2. Dezember."],
            ),
            (
                "1. Erstens\n   weiter\n2. Zweitens\n   mehr\n3. Drittens",
                &["Erstens weiter", "Zweitens mehr", "Drittens"],
            ),
            ("1. a.\n\n   b.\n\n2. c.", &["a.", "b.", "c."]),
            ("1. a\n\n\n2. b\n  \n3. c", &["a", "b", "c"]),
            ("1. a\n   1. b\n   2. c\n2. d", &["a", "b", "c", "d"]),
            (
                "1. a\n   1. b.\n   Text.\n   2. c\n2. d",
                &["a", "b.", "Text.", "2. c", "d"],
            ),
            (
                "1. a\n   1. b.\nText.\n   2. c.\n2. d",
                &["a", "b.", "Text.", "2. c.", "2. d"],
            ),
            ("> 1. a.\n> Text.\n> 2. b", &["a.", "Text.", "2. b"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn invisible_and_no_break_spaces_around_a_list_number() {
        let cases: [(&str, &[&str]); 9] = [
            ("1. \u{200B}a", &["a"]),
            ("1) \u{FEFF}a", &["a"]),
            ("Hello world.\n1. \u{200B}Step", &["Hello world.", "Step"]),
            ("1. \u{a0}a", &["a"]),
            ("1) \u{a0}a", &["a"]),
            ("Hello world.\n1. \u{a0}Step", &["Hello world.", "Step"]),
            ("\u{FEFF}1. a", &["a"]),
            ("\u{200B}1) a", &["a"]),
            ("Hello world.\n\u{FEFF}1. Step", &["Hello world.", "Step"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn a_fence_between_items_keeps_the_list() {
        let cases: [(&str, &[&str]); 4] = [
            (
                "1. Install:\n```\nbrew install x\n```\n2. Run it",
                &["Install:", "Run it"],
            ),
            (
                "1. Install:\n   ```\n   brew install x\n   ```\n2. Run it",
                &["Install:", "Run it"],
            ),
            (
                "1. Install:\n   ~~~\nbrew install x\n   ~~~\n2. Run it",
                &["Install:", "Run it"],
            ),
            ("```\n1. a\n```\n2. b", &["2. b"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn text_depth_is_counted_in_columns() {
        let cases: [(&str, &[&str]); 4] = [
            (
                "  1. Open the file\n\tthen save it\n  2. Close it",
                &["Open the file then save it", "Close it"],
            ),
            (
                "\u{a0}\u{a0}1. a\n   more\n\u{a0}\u{a0}2. b",
                &["a more", "b"],
            ),
            ("    1. a.\n\tmore.\n    2. b", &["a.", "more.", "2. b"]),
            ("\u{FEFF}1. a.\nmore.\n2. b", &["a.", "more.", "2. b"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn accepted_ceilings_leave_the_number_as_written() {
        let cases: [(&str, &[&str]); 3] = [
            (
                "1. Install the app\nand open it.\n2. Click Start.",
                &["Install the app and open it.", "2. Click Start."],
            ),
            (
                "1. Step one\n## Details\n2. Step two",
                &["Step one", "Details", "2. Step two"],
            ),
            ("1. a\n---\n2. b", &["a", "2. b"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn paragraphs_and_whitespace() {
        let cases: [(&str, &[&str]); 5] = [
            ("Раз.\nДва.", &["Раз.", "Два."]),
            (
                "строка без точки\nпродолжается",
                &["строка без точки продолжается"],
            ),
            ("Раз.\n\n\n  Два  \t три.", &["Раз.", "Два три."]),
            ("Раз\r\n\r\nДва", &["Раз", "Два"]),
            ("Текст\n---\nДальше", &["Текст", "Дальше"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn urls_and_paths_removed() {
        let cases: [(&str, &[&str]); 27] = [
            (
                "Сайт https://example.com/a?b=c тут.",
                &["Сайт \u{E000} тут."],
            ),
            ("(см. www.example.com).", &["(см. \u{E000})."]),
            ("Открой /etc/hosts.", &["Открой."]),
            ("Файл src/main.rs и ~/notes тоже.", &["Файл и тоже."]),
            ("Файл папка/отчёт.docx и ёлка/файл.txt", &["Файл и"]),
            (r"Путь C:\Users\me\a.txt есть", &["Путь есть"]),
            ("Дробь 1/2, и/или km/h.", &["Дробь 1/2, и/или km/h."]),
            (
                "Это and/or, 24/7 и TCP/IP.",
                &["Это and/or, 24/7 и TCP/IP."],
            ),
            (
                "Сравнили Node.js/Deno.js и Next.js/Vue.js.",
                &["Сравнили Node.js/Deno.js и Next.js/Vue.js."],
            ),
            (
                "Версии v1.2/1.3, доли 1/2.5 и 0.5/1.0.",
                &["Версии v1.2/1.3, доли 1/2.5 и 0.5/1.0."],
            ),
            (
                "Раз docs/v1.2/notes.md два .config/app.toml три data/2024.csv и a/b/c.txt.",
                &["Раз два три и."],
            ),
            (
                "Пути /usr/local/bin/tool.sh и ~/notes/todo.md.",
                &["Пути и."],
            ),
            ("Файл `./run.sh` готов", &["Файл готов"]),
            ("Это https: и http://", &["Это https: и http://"]),
            (
                "Скачай example.com/setup.exe или github.io/index.html.",
                &["Скачай или."],
            ),
            (
                "Там sub.example.co.uk/a/b и example.com/ тоже.",
                &["Там и тоже."],
            ),
            ("Сайт пример.рф/файл.txt тут.", &["Сайт тут."]),
            ("Сайт example.com тут.", &["Сайт example.com тут."]),
            (
                "Файлы README.md/LICENSE и node.js/vue.js.",
                &["Файлы README.md/LICENSE и node.js/vue.js."],
            ),
            ("Доли 1.5/2.5 и т.е./т.к.", &["Доли 1.5/2.5 и т.е./т.к."]),
            (
                "Цена 5 тыс.руб/мес, 2 млн.руб/год, 10 тыс.шт/год и 3 тис.грн/міс.",
                &["Цена 5 тыс.руб/мес, 2 млн.руб/год, 10 тыс.шт/год и 3 тис.грн/міс."],
            ),
            (
                "Сравни file.txt/other.txt и config.yaml/config.json.",
                &["Сравни file.txt/other.txt и config.yaml/config.json."],
            ),
            (
                "Код main.rs/lib.rs, run.sh/app.py, notes.md/todo.md и index.js/index.ts.",
                &["Код main.rs/lib.rs, run.sh/app.py, notes.md/todo.md и index.js/index.ts."],
            ),
            (
                "Адрес example.COM/x, localhost/x и foo.bar/baz.",
                &["Адрес example.COM/x, localhost/x и foo.bar/baz."],
            ),
            ("Сервер example.com:8080/x тут.", &["Сервер тут."]),
            (
                "Порт example.com:/x и example.com:80a/x.",
                &["Порт example.com:/x и example.com:80a/x."],
            ),
            ("Сайты shop.example.de/a и мой.сайт.укр/б.", &["Сайты и."]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn end_mark_runs_shortened() {
        let cases: [(&str, &[&str]); 5] = [
            (
                "Ну... Ладно!!! Да??? Правда?!",
                &["Ну… Ладно! Да? Правда?!"],
            ),
            ("Введение ……… 3", &["Введение… 3"]),
            ("Глава .......... 5", &["Глава… 5"]),
            ("Ну..", &["Ну.."]),
            ("Что ? ? ? Ну . . . . да", &["Что? Ну… да"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn invisible_characters_and_line_separators() {
        let cases: [(&str, &[&str]); 4] = [
            ("\u{FEFF}```\ncode\n```\nПроза.", &["Проза."]),
            ("\u{FEFF}# Заголовок\nТекст.", &["Заголовок", "Текст."]),
            (
                "Раз.\u{2028}Два.\u{2029}\u{2029}Три",
                &["Раз.", "Два.", "Три"],
            ),
            ("При\u{200B}вет", &["Привет"]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
        let text = "\u{FEFF}# Заголовок";
        assert_eq!(&text[prepared(text, &RU)[0].source.clone()], "Заголовок");
        let text = "Раз\u{2028}два.";
        assert_eq!(&text[prepared(text, &RU)[0].source.clone()], text);
    }

    #[test]
    fn control_characters_never_reach_the_engine() {
        let cases: [(&str, &[&str]); 14] = [
            ("\0Привет", &["Привет"]),
            ("При\0вет", &["При вет"]),
            ("Раз\0два", &["Раз два"]),
            ("Раз \0 два", &["Раз два"]),
            ("Конец.\0", &["Конец."]),
            ("Раз.\r\nДва.", &["Раз.", "Два."]),
            ("Раз\r\nдва", &["Раз два"]),
            ("\x1b[31mERROR\x1b[0m: диск", &["ERROR: диск"]),
            ("\x1b[1;32mok\x1b[m готово", &["ok готово"]),
            ("Раз\x1bдва \x1b[ три", &["Раз два [ три"]),
            ("Раз\x07\x08\x7f\u{85}\u{9b}два", &["Раз два"]),
            ("Раз\tдва", &["Раз два"]),
            ("\0\x01\x1b\x7f", &[]),
            ("\x1b[0m", &[]),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
        let text = "\x1b[1mРаз\x1b[0m\0два.";
        let piece = &prepared(text, &RU)[0];
        assert_eq!(piece.text, "Раз два.");
        assert_eq!(&text[piece.source.clone()], "Раз\x1b[0m\0два.");
    }

    #[test]
    fn soft_hyphens_and_joiners_inside_words_are_dropped() {
        let cases: [(&str, &[&str]); 19] = [
            ("подсолну\u{AD}хи", &["подсолнухи"]),
            ("Сажаем подсолну\u{AD}\nхи.", &["Сажаем подсолнухи."]),
            ("sunflo\u{AD}\r\nwers", &["sunflowers"]),
            ("Нью\u{AD}\nЙорк", &["НьюЙорк"]),
            ("Раз\u{AD}\n2024", &["Раз 2024"]),
            ("Раз \u{AD}\nдва", &["Раз два"]),
            ("какой-\nто", &["какой- то"]),
            ("подсолну\u{AD}\n\nхи", &["подсолну", "хи"]),
            ("\u{AD}Начало и конец\u{AD}", &["Начало и конец"]),
            ("Слово\u{AD}, и\u{AD}. Ещё\u{AD}!", &["Слово, и. Ещё!"]),
            (
                "по\u{AD}\u{AD}\u{200B}дс\u{2060}ол\u{200C}ну\u{200D}хи",
                &["подсолнухи"],
            ),
            ("кто-то пере\u{AD}нос", &["кто-то перенос"]),
            (
                "Java\u{AD}Script и i\u{200B}Phone",
                &["JavaScript и iPhone"],
            ),
            ("тест\u{AD}-\u{AD}кейс", &["тест-кейс"]),
            ("\u{2060}\u{200C}Слово", &["Слово"]),
            (
                "Семья 👨\u{200D}👩\u{200D}👧 тут",
                &["Семья 👨\u{200D}👩\u{200D}👧 тут"],
            ),
            ("Конец\u{200D}", &["Конец\u{200D}"]),
            ("\u{AD}", &[]),
            (
                "Заголовок\nПодсолну\u{AD}хи.",
                &["Заголовок", "Подсолнухи."],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
        let text = "\u{AD}подсолну\u{AD}хи\u{AD}";
        let piece = &prepared(text, &RU)[0];
        assert_eq!(piece.text, "подсолнухи");
        assert_eq!(&text[piece.source.clone()], "подсолну\u{AD}хи");
    }

    #[test]
    fn markdown_escapes() {
        let cases: [(&str, &[&str]); 6] = [
            ("Имя snake\\_case тут.", &["Имя snake_case тут."]),
            (
                "Первая строка\\\nвторая строка.",
                &["Первая строка вторая строка."],
            ),
            (r"Знаки \* и \[x\] тут", &["Знаки * и [x] тут"]),
            (r"\# Не заголовок", &["# Не заголовок"]),
            (r"Путь C:\dir\file.txt есть", &["Путь есть"]),
            (
                r"Не ссылка [a]\(b), Ура\![c](d)",
                &["Не ссылка [a](b), Ура!c"],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(cleaned(text), expected, "{text:?}");
        }
    }

    #[test]
    fn link_word_per_language() {
        let cases = [
            (
                "Вот ссылка https://a.io/x на сайт.",
                "Вот ссылка ссылка на сайт.",
                Language::Ru,
            ),
            (
                "Ось тут https://a.io/x є опис.",
                "Ось тут посилання є опис.",
                Language::Uk,
            ),
            (
                "See https://a.io/x for more.",
                "See link for more.",
                Language::En,
            ),
            (
                "詳しくは https://a.io/x を見てください。",
                "詳しくは リンク を見てください。",
                Language::Ja,
            ),
            (
                "Weitere Informationen über den Laden und die Preise findest du unter https://a.io/x heute.",
                "Weitere Informationen über den Laden und die Preise findest du unter Link heute.",
                Language::De,
            ),
        ];
        for (text, spoken, language) in cases {
            let pieces = prepared(text, &RU);
            assert_eq!(pieces[0].text, spoken);
            assert_eq!(pieces[0].language, language);
            assert_eq!(&text[pieces[0].source.clone()], text);
        }
        let en = PrepareOptions {
            default_language: Language::En,
            ..RU
        };
        assert_eq!(prepared("https://a.io/x", &en)[0].text, "link");
    }

    #[test]
    fn sources_point_into_the_input() {
        let text = "> **Жирный** текст";
        let chars = &paragraphs(text)[0];
        assert_eq!(&text[chars[0].start..chars[0].end], "Ж");
        let last = chars[chars.len() - 1];
        assert_eq!(&text[last.start..last.end], "т");
    }
}
