//! Clean-up: markdown marks, fenced code and file paths removed, URLs marked for the word "link",
//! runs of end marks shortened, whitespace collapsed, the text cut into paragraphs. Each kept character knows the bytes of the
//! input it stands for.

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

/// Characters dropped from the input: the byte order mark and the zero-width space.
fn invisible(c: char) -> bool {
    matches!(c, '\u{FEFF}' | '\u{200B}')
}

/// `line` without leading whitespace and invisible characters.
fn trim_start(line: &str) -> &str {
    line.trim_start_matches(|c: char| c.is_whitespace() || invisible(c))
}

#[derive(PartialEq)]
enum Block {
    Text,
    Heading,
    Item,
}

/// The cleaned paragraphs of `text`, none empty. A paragraph ends at a blank line, a fence, a line
/// with no letters or digits, or a line break after a sentence end; a heading and a list item are
/// paragraphs of their own. U+2028 and U+2029 break lines as `\n` does.
pub(super) fn paragraphs(text: &str) -> Vec<Vec<Ch>> {
    const BREAKS: [char; 3] = ['\n', '\u{2028}', '\u{2029}'];
    let mut out = Vec::new();
    let mut current: Vec<Ch> = Vec::new();
    let mut fence = false;
    let mut offset = 0;
    let mut line_end = 0;
    for line in text.split_inclusive(BREAKS) {
        let start = offset;
        offset += line.len();
        let body = line.trim_end_matches(|c| BREAKS.contains(&c) || c == '\r');
        let previous_end = std::mem::replace(&mut line_end, start + body.len());
        let trimmed = trim_start(body);
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = !fence;
            flush(&mut current, &mut out);
            continue;
        }
        let (skip, block) = block_prefix(body);
        let content = &body[skip..];
        if fence || !content.chars().any(char::is_alphanumeric) {
            flush(&mut current, &mut out);
            continue;
        }
        if block != Block::Text || ends_sentence(&current) {
            flush(&mut current, &mut out);
        }
        if !current.is_empty() {
            current.push(Ch {
                c: '\n',
                start: previous_end,
                end: start,
                escaped: false,
            });
        }
        let at = start + skip;
        current.extend(
            content
                .char_indices()
                .filter(|&(_, c)| !invisible(c))
                .map(|(i, c)| Ch {
                    c,
                    start: at + i,
                    end: at + i + c.len_utf8(),
                    escaped: false,
                }),
        );
        if block == Block::Heading {
            flush(&mut current, &mut out);
        }
    }
    flush(&mut current, &mut out);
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
/// and the kind of block it starts.
fn block_prefix(line: &str) -> (usize, Block) {
    let mut rest = trim_start(line);
    while let Some(after) = rest.strip_prefix('>') {
        rest = trim_start(after);
    }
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
    {
        rest = after;
        Block::Item
    } else {
        Block::Text
    };
    let rest = trim_start(rest);
    (line.len() - rest.len(), block)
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

/// A path by its look: rooted (`/`, `~/`, `./`, `../`, `C:\`), with a backslash, or with a slash
/// and a file extension at the end. `и/или` and `km/h` are not paths.
fn is_path(word: &str) -> bool {
    let bytes = word.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let extension = word.rsplit_once('/').is_some_and(|(_, name)| {
        name.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(char::is_alphanumeric)
        })
    });
    ["/", "~/", "./", "../"]
        .iter()
        .any(|root| word.starts_with(root))
        || drive
        || word.contains('\\')
        || extension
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
        let cases: [(&str, &[&str]); 8] = [
            (
                "Сайт https://example.com/a?b=c тут.",
                &["Сайт \u{E000} тут."],
            ),
            ("(см. www.example.com).", &["(см. \u{E000})."]),
            ("Открой /etc/hosts.", &["Открой."]),
            ("Файл src/main.rs и ~/notes тоже.", &["Файл и тоже."]),
            (r"Путь C:\Users\me\a.txt есть", &["Путь есть"]),
            ("Дробь 1/2, и/или km/h.", &["Дробь 1/2, и/или km/h."]),
            ("Файл `./run.sh` готов", &["Файл готов"]),
            ("Это https: и http://", &["Это https: и http://"]),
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
