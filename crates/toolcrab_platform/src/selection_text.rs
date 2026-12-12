//! A web selection's text as the page shows it: blocks apart, words whole. An OS layer that reads
//! the selection's plain text and, separately, the text of each block it spans (macOS: Chrome's
//! `AXSelectedText` and its text markers walked paragraph by paragraph) passes both to
//! [`split_repair`], which keeps the plain text but for the block breaks it lost, the hyphens the
//! browser only drew, the characters the browser cut off its end ([`end_of`]) and those it put in
//! front of its start ([`start_of`]), and tells where each block ends in it. Both ends are told by the page text of the leaf they lie in,
//! which the OS layer passes only once it proved the browser counts its offsets in that text; a
//! selection with both ends in one leaf is that leaf's page text between them ([`within_leaf`]).

const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// Characters a page may hold inside words that neither string is sure to keep: the soft hyphen,
/// zero-width space, non-joiner and joiner, word joiner, byte order mark and object replacement.
const INVISIBLE: [char; 7] = [
    '\u{AD}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}', '\u{FFFC}',
];

/// The hyphen Chrome puts into its accessibility text where `hyphens: auto` splits a word at a
/// line end. A page can type it too: only [`end_of`] and [`start_of`] tell the two apart.
const DRAWN_HYPHEN: char = '\u{2010}';

fn solid(c: char) -> bool {
    !c.is_whitespace() && !INVISIBLE.contains(&c)
}

/// Whether `text[i]` is a [`DRAWN_HYPHEN`] between two letters.
fn drawn(text: &[char], i: usize) -> bool {
    let letter = |at: Option<usize>| {
        at.and_then(|at| text.get(at))
            .is_some_and(|c| c.is_alphabetic())
    };
    text[i] == DRAWN_HYPHEN && letter(i.checked_sub(1)) && letter(Some(i + 1))
}

/// Whether `text[i]` is a [`drawn`] hyphen, or a [`DRAWN_HYPHEN`] after a letter that ends
/// `text`: the letter after it was cut off with the text.
fn drawn_or_cut(text: &[char], i: usize) -> bool {
    let cut = i + 1 == text.len() && i > 0 && text[i - 1].is_alphabetic();
    drawn(text, i) || (text[i] == DRAWN_HYPHEN && cut)
}

/// How many solid characters `text` has, not counting [`drawn`] hyphens: an OS layer reads blocks
/// until they hold as many as the plain text.
pub(crate) fn solid_len(text: &str) -> usize {
    solid_count(&text.chars().collect::<Vec<char>>())
}

/// [`solid_len`] of characters.
fn solid_count(text: &[char]) -> usize {
    (0..text.len())
        .filter(|&i| solid(text[i]) && !drawn(text, i))
        .count()
}

/// How far a step through a leaf's drawn text against its page text has come.
#[derive(Debug, Clone, Copy, Default)]
struct Pos {
    /// Characters of the drawn text passed.
    drawn: usize,
    /// UTF-16 units of the drawn text passed.
    drawn_units: usize,
    /// Characters of the page text passed.
    page: usize,
    /// UTF-16 units of the page text passed.
    page_units: usize,
}

/// Steps from `at` through `rendered` against `page` while `go` holds for the position and the
/// next drawn character, or to the drawn text's end, telling `each` every drawn character and
/// whether the browser only drew it. `None` at a character that is neither the next page
/// character nor a hyphen [`drawn_or_cut`].
fn step(
    rendered: &[char],
    page: &[char],
    mut at: Pos,
    go: impl Fn(&Pos, char) -> bool,
    mut each: impl FnMut(char, bool),
) -> Option<Pos> {
    while let Some(&c) = rendered.get(at.drawn).filter(|&&c| go(&at, c)) {
        if page.get(at.page) == Some(&c) {
            at.page += 1;
            at.page_units += c.len_utf16();
            each(c, false);
        } else if drawn_or_cut(rendered, at.drawn) {
            each(c, true);
        } else {
            return None;
        }
        at.drawn += 1;
        at.drawn_units += c.len_utf16();
    }
    Some(at)
}

/// The text of a selection from `start` to `end` UTF-16 units into one leaf whose page text is
/// `page` and drawn text `rendered`, given as `plain` by a browser that cuts the drawn text there
/// (Chrome) or the page text: the page text between the two, which holds neither the hyphens the
/// browser drew nor anything it put in front or cut off. `None` when `plain` is neither cut, when
/// the drawn text is not the page text with hyphens drawn into it, or when an offset falls inside
/// a character.
pub(crate) fn within_leaf(
    plain: &str,
    rendered: &str,
    page: &str,
    start: usize,
    end: usize,
) -> Option<String> {
    let chars = |text: &str| text.chars().collect::<Vec<char>>();
    step(
        &chars(rendered),
        &chars(page),
        Pos::default(),
        |at, _| at.drawn_units < end,
        |_, _| {},
    )?;
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let (page, rendered) = (units(page), units(rendered));
    let cut = |text: &[u16]| text.get(start..end).map(String::from_utf16_lossy);
    if cut(&rendered).as_deref() != Some(plain) && cut(&page).as_deref() != Some(plain) {
        return None;
    }
    String::from_utf16(page.get(start..end)?).ok()
}

/// How a selection's plain text ends in the text leaf its end lies in, told by that leaf's page
/// text, which holds the hyphens the page typed but not the ones Chrome drew.
#[derive(Debug, PartialEq)]
pub(crate) struct End {
    /// For each of the last characters of the plain text, whether Chrome only drew it.
    drawn: Vec<bool>,
    /// Whether the plain text's last character is the half of a character Chrome cut through.
    split: bool,
    /// The page text Chrome cut off the end of the plain text.
    cut: String,
}

/// How the plain text ends, for a selection that ends `offset` UTF-16 units into a leaf whose
/// page text is `page` and whose drawn text is `rendered`: Chrome counts the offset in the page
/// text but cuts its drawn text there, one unit short for each drawn hyphen before the end.
/// `start` is how many UTF-16 units of `page` lie in front of the selection: its start when it
/// may start in this leaf, else 0: a cut that would reach in front of it is left empty. `None`
/// when the texts do not agree, so that nothing is put back on a guess.
pub(crate) fn end_of(
    plain: &str,
    rendered: &str,
    page: &str,
    offset: usize,
    start: usize,
) -> Option<End> {
    let units: Vec<u16> = page.encode_utf16().collect();
    let page: Vec<char> = page.chars().collect();
    let rendered: Vec<char> = rendered.chars().collect();
    let mut head = Vec::new();
    let at = step(
        &rendered,
        &page,
        Pos::default(),
        |at, c| at.drawn_units + c.len_utf16() <= offset,
        |c, drawn| head.push((c, drawn)),
    )?;
    // Short of the offset with drawn text left: the next character holds the offset inside it.
    let split = at.drawn_units < offset;
    if split {
        rendered.get(at.drawn)?;
    }
    let cut = String::from_utf16(units.get(at.page_units..offset)?).ok()?;
    let cut = if at.page_units < start {
        String::new()
    } else {
        cut
    };
    let mut plain: Vec<char> = plain.chars().collect();
    if split && plain.pop() != Some(char::REPLACEMENT_CHARACTER) {
        return None;
    }
    let shared = plain.len().min(head.len());
    let ends = |text: &[(char, bool)]| {
        text[text.len() - shared..]
            .iter()
            .map(|&(c, _)| c)
            .eq(plain[plain.len() - shared..].iter().copied())
    };
    if !ends(&head) {
        return None;
    }
    // A browser that draws hyphens but cuts nothing fits too when the text repeats: no proof, no restore.
    if !split
        && !cut.is_empty()
        && uncut(&rendered, &page, head.clone(), at, offset).is_some_and(|whole| ends(&whole))
    {
        return None;
    }
    let head = &head[head.len() - shared..];
    Some(End {
        drawn: head.iter().map(|&(_, drawn)| drawn).collect(),
        split,
        cut,
    })
}

/// `head`, the drawn text up to `at`, drawn on until page unit `offset`: what the plain text would
/// end with had the browser cut nothing. `None` when the drawn text does not reach `offset` on a
/// page character boundary.
fn uncut(
    rendered: &[char],
    page: &[char],
    mut head: Vec<(char, bool)>,
    at: Pos,
    offset: usize,
) -> Option<Vec<(char, bool)>> {
    let at = step(
        rendered,
        page,
        at,
        |at, _| at.page_units < offset,
        |c, drawn| head.push((c, drawn)),
    )?;
    (at.page_units == offset).then_some(head)
}

/// What the browser put in front of a selection's plain text that starts `offset` UTF-16 units
/// into a leaf whose page text is `page` and whose drawn text is `rendered`: Chrome counts the
/// offset in the page text but starts its drawn text there, one unit early for each drawn hyphen
/// before the start. Empty when `plain` starts as the true start does, so that a browser that
/// starts where it should loses nothing, or when it does not start as the early start does; all
/// of `plain` when it lies wholly in front of the true start. A true start past the drawn text
/// the browser reports is told by the page text; one at the leaf's end, by the early part alone.
/// A hyphen drawn right before the true start goes with the early part.
pub(crate) fn start_of(plain: &str, rendered: &str, page: &str, offset: usize) -> String {
    let page: Vec<char> = page.chars().collect();
    let rendered: Vec<char> = rendered.chars().collect();
    let Some(at) = step(
        &rendered,
        &page,
        Pos::default(),
        |at, _| at.page_units < offset,
        |_, _| {},
    ) else {
        return String::new();
    };
    let (mut units, mut from) = (0, 0);
    while units < offset {
        let Some(c) = rendered.get(from) else {
            return String::new();
        };
        units += c.len_utf16();
        from += 1;
    }
    let mut early: Vec<char> = Vec::new();
    if units > offset {
        early.push(char::REPLACEMENT_CHARACTER);
    }
    let true_start = if at.page_units == offset {
        let mut drawn_start = at.drawn;
        // A hyphen drawn where the selection starts ends the line before it.
        while drawn_start < rendered.len()
            && page.get(at.page) != Some(&rendered[drawn_start])
            && drawn_or_cut(&rendered, drawn_start)
        {
            drawn_start += 1;
        }
        early.extend(&rendered[from.min(drawn_start)..drawn_start]);
        at.page
    } else {
        early.extend(&rendered[from..]);
        let (mut on_page, mut at_page) = (at.page_units, at.page);
        while on_page < offset {
            let Some(&c) = page.get(at_page) else {
                return String::new();
            };
            early.push(c);
            on_page += c.len_utf16();
            at_page += 1;
        }
        if on_page != offset {
            return String::new();
        }
        at_page
    };
    // The drawn character in front of the plain text tells a hyphen it starts with drawn.
    let before = (units == offset)
        .then(|| from.checked_sub(1).map(|i| rendered[i]))
        .flatten();
    let skip = usize::from(before.is_some());
    let plain: Vec<char> = before.into_iter().chain(plain.chars()).collect();
    let rest = &page[true_start..];
    let mut used = skip;
    if !early.is_empty() && !fits(&plain, skip, rest) {
        let (reached, held) = matched(&plain, skip, &early);
        // A start at the leaf's end goes on in a leaf whose text is not known here.
        let goes_on = rest.is_empty() || fits(&plain, reached, rest);
        if reached < plain.len() && (held < early.len() || !goes_on) {
            return String::new();
        }
        used = reached;
    }
    // A hyphen drawn right before the true start lies in front of it too.
    while used < plain.len() && rest.first() != Some(&plain[used]) && drawn_or_cut(&plain, used) {
        used += 1;
    }
    plain[skip..used].iter().collect()
}

/// How many characters of `plain` from `from` and of `text` from its start match, past the
/// hyphens [`drawn_or_cut`] in `plain` that `text` lacks: the index in `plain` reached, and the
/// characters of `text` matched.
fn matched(plain: &[char], from: usize, text: &[char]) -> (usize, usize) {
    let (mut i, mut j) = (from, 0);
    while i < plain.len() && j < text.len() {
        // The browser's end may cut the last character of `plain` through.
        let split = i + 1 == plain.len()
            && plain[i] == char::REPLACEMENT_CHARACTER
            && text[j].len_utf16() > 1;
        if plain[i] == text[j] || split {
            j += 1;
        } else if !drawn_or_cut(plain, i) {
            break;
        }
        i += 1;
    }
    (i, j)
}

/// Whether `plain` from `from` goes on as `text` starts for as long as both go on ([`matched`]).
fn fits(plain: &[char], from: usize, text: &[char]) -> bool {
    let (used, held) = matched(plain, from, text);
    held > 0 && (used == plain.len() || held == text.len())
}

/// What is left to read of `plain` when [`split_repair`] fails: all but `early`, what the browser
/// put in front of it ([`start_of`]).
pub(crate) fn unrepaired<'a>(plain: &'a str, early: &str) -> &'a str {
    plain.strip_prefix(early).unwrap_or(plain)
}

/// How much of the plain text the blocks hold.
#[derive(Debug, PartialEq)]
pub(crate) enum Reach {
    /// All of it, and how it ends when that is known.
    All(Option<End>),
    /// Only its start: the walk ran out of time or the browser stopped answering.
    Part,
}

/// Why [`split_repair`] keeps a selection's plain text as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// It holds no solid character once what the browser put in front of it is dropped, so no
    /// block can be told in it; from the test-only [`repair`], also: the blocks change nothing.
    Unchanged,
    /// It is not, solid character by solid character, the start of the blocks laid end to end.
    Mismatch,
}

/// What [`split_repair`] made of a selection's plain text.
#[derive(Debug, PartialEq)]
pub(crate) struct Split {
    /// The text read: `plain` itself when not `changed`.
    pub(crate) text: String,
    /// Whether the blocks changed anything in `plain`.
    pub(crate) changed: bool,
    /// For each block holding a solid character of `text`, in order: the byte offset into `text`
    /// where it ends (right before the next block's first solid character; `text.len()` for the
    /// last) and its index in the blocks passed. Empty with [`Reach::Part`]: the part past the
    /// blocks walked is of no known block.
    pub(crate) ends: Vec<(usize, usize)>,
}

/// `plain`, a selection's text, with what `blocks` tells about it, and where each block ends in
/// it; why not ([`Kept`]) when the blocks are of another text or `plain` holds no solid character
/// once `early` is dropped.
///
/// - A `\n` goes where one block ends and the next starts, when `plain` has no whitespace there:
///   Chromium joins a heading and the paragraph under it, or two list items, with nothing.
/// - A [`DRAWN_HYPHEN`] between two letters is dropped: the browser drew it at a line wrap. In
///   the leaf the selection ends in, [`End`] tells which ones the page typed, and those stay.
///   Every other hyphen, dash and bullet is text and stays, whatever wraps after it.
/// - [`End::cut`] is put back after `plain` when the last block goes on with it.
/// - `early`, what the browser put in front of the selection ([`start_of`]), is dropped from the
///   start of `plain` and of the first block.
/// - With [`Reach::Part`], the part of `plain` past the blocks follows as it is.
///
/// Each block is the text of one paragraph as the browser reports it, the first one starting
/// where the selection starts.
pub(crate) fn split_repair(
    plain: &str,
    early: &str,
    blocks: &[String],
    reach: &Reach,
) -> Result<Split, Kept> {
    let early: Vec<char> = early.chars().collect();
    let mut plain: Vec<char> = plain.chars().collect();
    let mut changed = !early.is_empty() && plain.starts_with(&early);
    if changed {
        plain.drain(..early.len());
    }
    if solid_count(&plain) == 0 {
        return Err(Kept::Unchanged);
    }
    let mut whole: Vec<char> = Vec::new();
    // Where each block starts in `whole`.
    let mut starts = Vec::with_capacity(blocks.len());
    for (n, block) in blocks.iter().enumerate() {
        let block: Vec<char> = block.chars().collect();
        if !whole.is_empty() {
            whole.push('\n');
        }
        starts.push(whole.len());
        let shifted = n == 0 && changed && block.starts_with(&early);
        whole.extend(&block[if shifted { early.len() } else { 0 }..]);
    }
    let block_at = |at: usize| {
        starts
            .partition_point(|&start| start <= at)
            .saturating_sub(1)
    };
    let mut ends = Vec::new();
    let mut current: Option<usize> = None;
    let end = match reach {
        Reach::All(end) => end.as_ref(),
        Reach::Part => None,
    };
    if end.is_some_and(|end| end.split) {
        plain.pop();
        changed = true;
    }
    // `End::drawn` lines up with the end of the plain text, however much its start lost.
    let exact_from = plain
        .len()
        .saturating_sub(end.map_or(0, |end| end.drawn.len()));
    let drawn_at = |i: usize, end: &End| end.drawn[end.drawn.len() - (plain.len() - i)];
    let mut out = String::with_capacity(plain.len() + 8);
    let mut spaced = false;
    let mut at = 0;
    for (i, &c) in plain.iter().enumerate() {
        let only_drawn = match end {
            Some(end) if i >= exact_from => drawn_at(i, end),
            _ => drawn(&plain, i),
        };
        if only_drawn {
            changed = true;
            continue;
        }
        if !solid(c) {
            spaced |= c.is_whitespace();
            if whole.get(at) == Some(&c) {
                at += 1;
            }
            out.push(c);
            continue;
        }
        let mut broke = false;
        while at < whole.len() && (!solid(whole[at]) || (drawn(&whole, at) && whole[at] != c)) {
            broke |= LINE_BREAKS.contains(&whole[at]);
            at += 1;
        }
        if at == whole.len() && *reach == Reach::Part {
            if !spaced && !out.is_empty() {
                out.push('\n');
                changed = true;
            }
            out.extend(&plain[i..]);
            return Ok(Split {
                text: out,
                changed,
                ends: Vec::new(),
            });
        }
        if whole.get(at) != Some(&c) {
            return Err(Kept::Mismatch);
        }
        if broke && !spaced && !out.is_empty() {
            out.push('\n');
            changed = true;
        }
        let block = block_at(at);
        if let Some(previous) = current.filter(|&previous| previous != block) {
            ends.push((out.len(), previous));
        }
        current = Some(block);
        spaced = false;
        out.push(c);
        at += 1;
    }
    if let Some(end) = end.filter(|end| goes_on(&whole, at, &end.cut)) {
        changed |= !end.cut.is_empty();
        out.push_str(&end.cut);
    }
    let ends = match (reach, current) {
        (Reach::All(_), Some(last)) => {
            ends.push((out.len(), last));
            ends
        }
        _ => Vec::new(),
    };
    Ok(Split {
        text: out,
        changed,
        ends,
    })
}

/// [`split_repair`]'s text, `Err(Kept::Unchanged)` when it changes nothing.
#[cfg(test)]
pub(crate) fn repair(
    plain: &str,
    early: &str,
    blocks: &[String],
    reach: &Reach,
) -> Result<String, Kept> {
    let split = split_repair(plain, early, blocks, reach)?;
    split.changed.then_some(split.text).ok_or(Kept::Unchanged)
}

/// [`repair`], `None` when it keeps the plain text.
#[cfg(test)]
fn repaired(plain: &str, blocks: &[String], reach: &Reach) -> Option<String> {
    repair(plain, "", blocks, reach).ok()
}

/// Whether `whole` goes on with `cut` from `at`, but for drawn hyphens.
fn goes_on(whole: &[char], mut at: usize, cut: &str) -> bool {
    cut.chars().all(|c| {
        while at < whole.len() && drawn(whole, at) && whole[at] != c {
            at += 1;
        }
        let same = whole.get(at) == Some(&c);
        at += 1;
        same
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(text: &str) -> Vec<String> {
        text.split('\n').map(String::from).collect()
    }

    /// What a selection whose last leaf Chrome cut `cut` off reaches, with no hyphen known typed.
    fn cut(cut: &str) -> Reach {
        Reach::All((!cut.is_empty()).then(|| End {
            drawn: Vec::new(),
            split: false,
            cut: cut.into(),
        }))
    }

    /// The end of a selection that ends `offset` units into a leaf whose drawn text is `rendered`:
    /// its page text is `rendered` without the hyphens Chrome draws between letters.
    fn leaf(plain: &str, rendered: &str, offset: usize) -> Reach {
        let chars: Vec<char> = rendered.chars().collect();
        let page: String = (0..chars.len())
            .filter(|&i| !drawn(&chars, i))
            .map(|i| chars[i])
            .collect();
        let end = end_of(plain, rendered, &page, offset, 0);
        assert!(end.is_some(), "{plain:?} ends in {rendered:?}");
        Reach::All(end)
    }

    fn check(cases: &[(&str, &str, &str, Option<&str>, &str)]) {
        for &(plain, marked, cut_off, expected, case) in cases {
            assert_eq!(
                repaired(plain, &blocks(marked), &cut(cut_off)).as_deref(),
                expected,
                "{case}"
            );
        }
    }

    // Verbatim from Chrome on `macos/selection/fixtures/article.html` at the column width in each
    // name (`width=` in its hash); the blocks are what `AXNextParagraphEndTextMarkerForTextMarker`
    // walks, `cut` what `cut_short` makes of the end.
    const B_PLAIN_540: &str = "Wi-Fi-датчики как помощники садоводаНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, прото‐кол Zigbee, работу с реле, клапанами и таймерами, а также научитесь собирать систему, удобную для ежедневного полива";
    const B_BLOCKS_540: &str = "Wi-Fi-датчики как помощники садовода\nНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, прото‐кол Zigbee, работу с реле, клапанами и таймерами, а также научитесь собирать систему, удобную для ежедневного полива.";
    const B_PLAIN_600: &str = "Wi-Fi-датчики как помощники садоводаНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, протокол Zigbee, ра‐боту с реле, клапанами и таймерами, а также научитесь собирать си‐стему, удобную для ежедневного полив";
    const B_BLOCKS_600: &str = "Wi-Fi-датчики как помощники садовода\nНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, протокол Zigbee, ра‐боту с реле, клапанами и таймерами, а также научитесь собирать си‐стему, удобную для ежедневного полива.";
    const B_WHOLE: &str = "Wi-Fi-датчики как помощники садовода\nНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, протокол Zigbee, работу с реле, клапанами и таймерами, а также научитесь собирать систему, удобную для ежедневного полива.";
    const B_660: &str = "Wi-Fi-датчики как помощники садоводаНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, протокол Zigbee, работу с реле, клапанами и таймерами, а также научитесь собирать систему, удобную для ежедневного полива.";
    const A_PLAIN_480: &str = "Как устроен домашний огородРасскажем, почему огород начинают с плана участка, а не с покупки семян. Сравним грядки, теплицы, ком‐постные ящики и капельный полив, которые помогают спокойно выращивать урожай";
    const A_BLOCKS_480: &str = "Как устроен домашний огород\nРасскажем, почему огород начинают с плана участка, а не с покупки семян. Сравним грядки, теплицы, ком‐постные ящики и капельный полив, которые помогают спокойно выращивать урожай.";
    const A_WHOLE: &str = "Как устроен домашний огород\nРасскажем, почему огород начинают с плана участка, а не с покупки семян. Сравним грядки, теплицы, компостные ящики и капельный полив, которые помогают спокойно выращивать урожай.";
    const TWO_PLAIN_600: &str = "Wi-Fi-датчики как помощники садоводаНаучитесь ставить датчики, которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему Plug-and-Play, протокол Zigbee, ра‐боту с реле, клапанами и таймерами, а также научитесь собирать си‐стему, удобную для ежедневного полива.Осенняя и весенняя посадкаОсвоите обрезку деревьев и кустарников, научитесь работать с пе‐регноем, мульчированием почвы и защитой нежных (exotic) растений от заморозков";
    const TWO_TAIL: &str = "\nОсенняя и весенняя посадка\nОсвоите обрезку деревьев и кустарников, научитесь работать с пе‐регноем, мульчированием почвы и защитой нежных (exotic) растений от заморозков.";

    // Verbatim from Chrome 158 on a test page of divs, a list, a table and `<br>` lines in
    // 150 px columns with `hyphens: auto` in English and Russian, bold inside a split word.
    const MIX_PLAIN: &str = "Internationalization considerationsExtraordinarilycom‐prehensive docu‐mentation for state-of-the-art accessibility.Достопримечатель‐ностиВысококвалифици‐рованные специа‐листы по автома‐тизированному тестированию.• First-class responsibilities• Second item with a link insideCell oneCell twoCell threeCell fourLine one\nLine two\nLine three with some-hyphen wordsPlain closing sentence with inline emphasis and a COVID-19 note, 2024-12-01, -5.";
    const MIX_BLOCKS: &str = "Internationalization considerations\nExtraordinarilycom‐prehensive docu‐mentation for state-of-the-art accessibility.\nДостопримечатель‐ности\nВысококвалифици‐рованные специа‐листы по автома‐тизированному тестированию.\n• First-class responsibilities\n• Second item with a link inside\nCell one\nCell two\nCell three\nCell four\nLine one\nLine two\nLine three with some-hyphen words\nPlain closing sentence with inline emphasis and a COVID-19 note, 2024-12-01, -5.";
    const MIX_WHOLE: &str = "Internationalization considerations\nExtraordinarilycomprehensive documentation for state-of-the-art accessibility.\nДостопримечательности\nВысококвалифицированные специалисты по автоматизированному тестированию.\n• First-class responsibilities\n• Second item with a link inside\nCell one\nCell two\nCell three\nCell four\nLine one\nLine two\nLine three with some-hyphen words\nPlain closing sentence with inline emphasis and a COVID-19 note, 2024-12-01, -5.";
    const MID_PLAIN: &str = "Internationalization considerationsExtraordinarilycom‐prehensive docu‐mentation for state-of-the-art accessibility.Достопримечатель‐ностиВысококвалифици‐рованные специ";
    const MID_BLOCKS: &str = "Internationalization considerations\nExtraordinarilycom‐prehensive docu‐mentation for state-of-the-art accessibility.\nДостопримечатель‐ности\nВысококвалифици‐рованные специа‐листы по автома‐тизированному тестированию.";
    const MID_BOLD_PLAIN: &str = "Internationalization considerationsExtraordinarilycom‐prehensive docu‐mentation for state-of-the-art accessibility.Достопримечатель‐ностиВысококвалифици‐рованные специа‐листы по автома‐тизированн";

    #[test]
    fn chrome_selections_read_as_the_page_shows_them() {
        let two_whole = format!("{B_WHOLE}{}", TWO_TAIL.replace('‐', ""));
        let units = |s: &str| s.encode_utf16().count();
        let b_last = |text: &str| text.rsplit('\n').next().unwrap().to_string();
        let full = |plain: &str, blocks: &str| {
            let rendered = b_last(blocks);
            let page = rendered.replace('‐', "");
            leaf(plain, &rendered, units(&page))
        };
        let cases: Vec<(&str, String, Reach, Option<String>, &str)> = vec![
            (
                B_PLAIN_540,
                B_BLOCKS_540.into(),
                full(B_PLAIN_540, B_BLOCKS_540),
                Some(B_WHOLE.into()),
                "B, one split word",
            ),
            (
                B_PLAIN_600,
                B_BLOCKS_600.into(),
                full(B_PLAIN_600, B_BLOCKS_600),
                Some(B_WHOLE.into()),
                "B, two split words",
            ),
            (
                B_660,
                B_WHOLE.into(),
                full(B_660, B_WHOLE),
                Some(B_WHOLE.into()),
                "B, no split word",
            ),
            (
                A_PLAIN_480,
                A_BLOCKS_480.into(),
                full(A_PLAIN_480, A_BLOCKS_480),
                Some(A_WHOLE.into()),
                "A, one split word",
            ),
            (
                TWO_PLAIN_600,
                format!("{B_BLOCKS_600}{TWO_TAIL}"),
                full(TWO_PLAIN_600, TWO_TAIL),
                Some(two_whole),
                "two headings and paragraphs, the cut only in the last",
            ),
            (
                MIX_PLAIN,
                MIX_BLOCKS.into(),
                full(MIX_PLAIN, MIX_BLOCKS),
                Some(MIX_WHOLE.into()),
                "divs, a list, a table and br lines, bold inside a word",
            ),
            (
                "NotwithstandingIncomprehensibilities characterize bureaucraticorganizations.UncharacteristicallyНе‐пред‐ска‐зуе‐мостьЭлектрификация свер‐хестественно преобразо‐вала производственные отношени",
                "Notwithstanding\nIncomprehensibilities characterize bureaucraticorganizations.\nUncharacteristically\nНе‐пред‐ска‐зуе‐мость\nЭлектрификация свер‐хестественно преобразо‐вала производственные отношения".into(),
                leaf("Электрификация свер‐хестественно преобразо‐вала производственные отношени", "преобразо‐вала производственные отношения", 40),
                Some("Notwithstanding\nIncomprehensibilities characterize bureaucraticorganizations.\nUncharacteristically\nНепредсказуемость\nЭлектрификация сверхестественно преобразовала производственные отношения".into()),
                "nested divs, table cells, a word split four times and across bold",
            ),
            (
                "ния;• ручная проверка кальций-магниевых подкормок;• посад",
                "ния;\n• ручная проверка кальций-магниевых подкормок;\n• посад".into(),
                Reach::All(None),
                Some("ния;\n• ручная проверка кальций-магниевых подкормок;\n• посад".into()),
                "list items, a typed hyphen inside",
            ),
            (
                MID_PLAIN,
                MID_BLOCKS.into(),
                leaf(MID_PLAIN, "Высококвалифици‐рованные специа‐листы по ", 30),
                Some(
                    "Internationalization considerations\nExtraordinarilycomprehensive documentation for state-of-the-art accessibility.\nДостопримечательности\nВысококвалифицированные специа"
                        .into(),
                ),
                "ending inside a paragraph, a split word before the end",
            ),
            (
                MID_BOLD_PLAIN,
                MID_BLOCKS.into(),
                leaf(MID_BOLD_PLAIN, "зированному тестированию.", 8),
                Some(
                    "Internationalization considerations\nExtraordinarilycomprehensive documentation for state-of-the-art accessibility.\nДостопримечательности\nВысококвалифицированные специалисты по автоматизированн"
                        .into(),
                ),
                "ending in a part after bold: nothing was cut",
            ),
        ];
        for (plain, marked, reach, expected, case) in cases {
            assert_eq!(
                repaired(plain, &blocks(&marked), &reach),
                expected,
                "{case}"
            );
        }
    }

    #[test]
    fn a_break_goes_only_where_a_block_ends_and_the_plain_text_glues() {
        check(&[
            (
                "Устройство огородаРасскажем, зачем.\nСравним грядки.",
                "Устройство огорода\nРасскажем, зачем.\nСравним грядки.",
                "",
                Some("Устройство огорода\nРасскажем, зачем.\nСравним грядки."),
                "a glued heading beside a kept break",
            ),
            (
                "Title Body",
                "Title\nBody",
                "",
                None,
                "a space where a block ends",
            ),
            (
                "Name\tAge",
                "Name\nAge",
                "",
                None,
                "a tab where a block ends",
            ),
            (
                "AaBbCc",
                "Aa\nBb\n\nCc",
                "",
                Some("Aa\nBb\nCc"),
                "an empty block: one break",
            ),
            (
                "日本語テキスト",
                "日本語\nテキスト",
                "",
                Some("日本語\nテキスト"),
                "Japanese",
            ),
            (
                "Family👨\u{200D}👩\u{200D}👧 here",
                "Family\n👨👩👧 here",
                "",
                Some("Family\n👨\u{200D}👩\u{200D}👧 here"),
                "an emoji sequence kept whole",
            ),
            (
                "Огород\u{200B}Сравним",
                "Огород\nСравним",
                "",
                Some("Огород\u{200B}\nСравним"),
                "the break after the invisible characters of the gap",
            ),
            (
                "Text",
                "\u{FFFC}\nText",
                "",
                None,
                "nothing before the first solid",
            ),
            ("Text", "Text\n\u{FFFC}", "", None, "nothing after the last"),
            (
                "Line one\nLine two",
                "Line one\nLine two",
                "",
                None,
                "already apart",
            ),
            ("ОгородДругой", "Огород\nИной", "", None, "another text"),
            (
                "Огород",
                "Ого",
                "",
                None,
                "blocks shorter than the plain text",
            ),
            ("Ого", "Огород\nИной", "", None, "a part of the first block"),
            ("", "Title\nBody", "ody", None, "nothing selected"),
            ("Title", "", "", None, "no blocks"),
            (" ", "\n", "", None, "only whitespace"),
        ]);
    }

    #[test]
    fn only_a_drawn_hyphen_between_letters_is_dropped() {
        check(&[
            (
                "подсолну‐хи",
                "подсолну‐хи",
                "",
                Some("подсолнухи"),
                "alone",
            ),
            (
                "Заголовок‐текст",
                "Заголовок‐текст",
                "",
                Some("Заголовоктекст"),
                "before a capital or not, drawn is drawn",
            ),
            ("‐ab", "‐ab", "", None, "at the start"),
            ("ab‐", "ab‐", "", None, "at the end"),
            ("a ‐ b", "a ‐ b", "", None, "between spaces"),
            ("12‐34", "12‐34", "", None, "between digits"),
            ("ab‐‐cd", "ab‐‐cd", "", None, "two in a row"),
            (
                "ЗаголовокКакой-то IT-отдел, Wi-Fi-сеть, 2024-12-01, -5 и a - b — c.",
                "Заголовок\nКакой-то IT-отдел, Wi-Fi-сеть, 2024-12-01, -5 и a - b — c.",
                "",
                Some("Заголовок\nКакой-то IT-отдел, Wi-Fi-сеть, 2024-12-01, -5 и a - b — c."),
                "typed hyphens and dashes stay beside an inserted break",
            ),
            (
                "Plug-and",
                "Plug-and",
                "",
                None,
                "a typed hyphen at a line end",
            ),
            (
                "подсолну‐хи",
                "подсолнухи",
                "",
                Some("подсолнухи"),
                "drawn in the plain text only",
            ),
            (
                "подсолнухи",
                "подсолну‐хи",
                "",
                None,
                "drawn in the blocks only: nothing to change",
            ),
        ]);
    }

    #[test]
    fn the_cut_is_put_back_only_where_the_last_block_goes_on_with_it() {
        check(&[
            (
                "тестировани",
                "тестирования.",
                "я.",
                Some("тестирования."),
                "two",
            ),
            (
                "тестировани",
                "тестирования.",
                "я",
                Some("тестирования"),
                "one",
            ),
            (
                "тестировани",
                "тестирования.",
                "я.x",
                None,
                "never past the block",
            ),
            (
                "тести",
                "тести\nНовый",
                "ров",
                None,
                "never into the next block",
            ),
            (
                "тести",
                "тести‐рования",
                "ро",
                Some("тестиро"),
                "a drawn hyphen is skipped",
            ),
            (
                "тести ",
                "тести рования",
                "ро",
                Some("тести ро"),
                "after the plain text's space",
            ),
        ]);
    }

    // Verbatim from Chrome 158 on a test page: the leaf's `AXValue` and drawn text, the end
    // marker's `AXIndexForTextMarker`, `AXSelectedText` and the walked paragraphs.
    const TYPED_PAGE: &str = "Please re‐enter the room now.";
    const MIX_PAGE: &str = "Высококвалифицированные специалисты по‐новому пере‐проверяют автоматизированное тестирование.";
    const MIX_DRAWN: &str = "Высококвалифици‐рованные специа‐листы по‐новому пере‐проверяют автоматизирован‐ное тестирован";
    const MIX_BLOCK: &str = "Высококвалифици‐рованные специа‐листы по‐новому пере‐проверяют автоматизирован‐ное тестирование.";
    const MIX_PLAIN_70: &str =
        "Высококвалифици‐рованные специа‐листы по‐новому пере‐проверяют автомат";
    const EMOJI_PAGE: &str =
        "Высококвалифицированные специалисты автоматизированного тестирования 👍secret words";
    const EMOJI_DRAWN: &str =
        "Высококвалифици‐рованные специа‐листы автоматизи‐рованного тестиро‐вания 👍secret w";
    const EMOJI_BLOCKS: &str = "Please re‐enter the room now.\nВысококвалифици‐рованные специа‐листы по‐новому пере‐проверяют автоматизирован‐ное тестирование.\nВысококвалифици‐рованные специа‐листы автоматизи‐рованного тестиро‐вания 👍secret words";
    const EMOJI_HEAD: &str = "Please re‐enter the room now.Высококвалифици‐рованные специа‐листы по‐новому пере‐проверяют автоматизирован‐ное тестирование.Высококвалифици‐рованные специа‐листы автоматизи‐рованного тестиро‐";
    const EMOJI_READ: &str = "Please reenter the room now.\nВысококвалифицированные специалисты поновому перепроверяют автоматизированное тестирование.\nВысококвалифицированные специалисты автоматизированного тестиро";

    fn read_to(
        plain: &str,
        rendered: &str,
        page: &str,
        offset: usize,
        blocks_: &str,
    ) -> Option<String> {
        let end = end_of(plain, rendered, page, offset, 0);
        repaired(plain, &blocks(blocks_), &Reach::All(end))
    }

    #[test]
    fn a_hyphen_the_page_typed_at_the_end_stays_and_nothing_unselected_is_read() {
        let typed = end_of("Please re‐enter th", TYPED_PAGE, TYPED_PAGE, 18, 0).unwrap();
        assert_eq!(typed.cut, "", "live: Chrome cut nothing");
        assert!(typed.drawn.iter().all(|&drawn| !drawn));
        assert_eq!(
            read_to("Please re‐enter th", TYPED_PAGE, TYPED_PAGE, 18, TYPED_PAGE),
            None,
            "the selection is read as it is, the typed hyphen kept"
        );
        assert_eq!(
            read_to(MIX_PLAIN_70, MIX_DRAWN, MIX_PAGE, 70, MIX_BLOCK).as_deref(),
            Some("Высококвалифицированные специалисты по‐новому пере‐проверяют автоматиз"),
            "live: typed and drawn in one leaf, two drawn before the end"
        );
        for (offset, plain, read, case) in [
            (1, "П", None, "one character"),
            (6, "Please", None, "a word"),
            (10, "Please re‐", None, "right after the typed hyphen"),
            (29, TYPED_PAGE, None, "the whole leaf"),
        ] {
            assert_eq!(
                read_to(plain, TYPED_PAGE, TYPED_PAGE, offset, TYPED_PAGE),
                read,
                "{case}"
            );
        }
    }

    #[test]
    fn the_cut_is_counted_in_utf16_units_and_never_splits_a_character() {
        for (offset, tail, cut, case) in [
            (69, "ва", "ния ", "right before the emoji"),
            (71, "вани", "я 👍", "live: right after the emoji"),
            (72, "вания", " 👍s", "live: a letter past it"),
            (
                73,
                "вания ",
                "👍se",
                "two letters past: the emoji was cut whole",
            ),
            (
                74,
                "вания \u{FFFD}",
                "👍sec",
                "live: Chrome cut through the emoji",
            ),
        ] {
            let end = end_of(
                &format!("{EMOJI_HEAD}{tail}"),
                EMOJI_DRAWN,
                EMOJI_PAGE,
                offset,
                0,
            );
            assert_eq!(end.map(|end| end.cut).as_deref(), Some(cut), "{case}");
        }
        let plain_71 = format!("{EMOJI_HEAD}вани");
        assert_eq!(
            read_to(&plain_71, EMOJI_DRAWN, EMOJI_PAGE, 71, EMOJI_BLOCKS).as_deref(),
            Some(format!("{EMOJI_READ}вания 👍").as_str()),
            "live: the emoji is put back whole and nothing after it"
        );
        let split = format!("{EMOJI_HEAD}вания \u{FFFD}");
        assert_eq!(
            read_to(&split, EMOJI_DRAWN, EMOJI_PAGE, 74, EMOJI_BLOCKS).as_deref(),
            Some(format!("{EMOJI_READ}вания 👍sec").as_str()),
            "live: Chrome cut through the emoji; its half is dropped and the rest put back"
        );
    }

    #[test]
    fn nothing_is_put_back_when_the_end_cannot_be_told() {
        let mix = |plain: &str, rendered: &str, page: &str, offset: usize| {
            end_of(plain, rendered, page, offset, 0)
        };
        for (end, case) in [
            (
                mix(MIX_PLAIN_70, MIX_DRAWN, "", 70),
                "a container: no page text",
            ),
            (
                mix(MIX_PLAIN_70, MIX_DRAWN, MIX_PAGE, 500),
                "an offset past the page text",
            ),
            (
                mix(MIX_PLAIN_70, "Высококвалифици‐рованные иначе", MIX_PAGE, 70),
                "the drawn text is another text",
            ),
            (
                mix(MIX_PLAIN_70, "Высоко", MIX_PAGE, 70),
                "the drawn text is too short",
            ),
            (
                mix("другой конец", MIX_DRAWN, MIX_PAGE, 70),
                "the plain text ends otherwise",
            ),
            (
                mix("a\u{FFFD}", "a👍", "a👍", 2),
                "the page offset inside a pair",
            ),
            (
                mix("a👍b", "a‐b👍", "ab👍", 3),
                "a split the plain text does not show",
            ),
            (mix("ab", "a b", "a  b", 3), "collapsed whitespace"),
        ] {
            assert_eq!(end, None, "{case}");
        }
        assert_eq!(
            repaired(MIX_PLAIN_70, &blocks(MIX_BLOCK), &Reach::All(None)).as_deref(),
            Some("Высококвалифицированные специалисты поновому перепроверяют автомат"),
            "unknown: the break and hyphen repair go on, the cut is lost, not guessed"
        );
    }

    const PRICE_PAGE: &str = "Kommunikationstechnik kostet 1000000 €";
    const PRICE_ONE: &str = "Kommunika‐tionstechnik kostet 1000000 €";
    const PRICE_TWO: &str = "Kom‐munika‐tionstechnik kostet 1000000 €";

    #[test]
    fn nothing_is_put_back_when_a_browser_that_cuts_nothing_fits_too() {
        for (plain, rendered, page, offset, case) in [
            (
                "00",
                PRICE_ONE,
                PRICE_PAGE,
                35,
                "uncut zeros 4-5, one drawn",
            ),
            (
                "00",
                PRICE_TWO,
                PRICE_PAGE,
                35,
                "uncut zeros 4-5, two drawn",
            ),
            (
                "!!",
                "Won‐derful Wow!!!!",
                "Wonderful Wow!!!!",
                16,
                "uncut !! in Wow!!!!",
            ),
            (
                "👍",
                "Wo‐nder‐ful 👍👍",
                "Wonderful 👍👍",
                14,
                "uncut second emoji, two drawn",
            ),
            (
                "👍",
                "Won‐derful 👍👍",
                "Wonderful 👍👍",
                14,
                "uncut emoji, a pair cut",
            ),
            (
                "Won‐derful words",
                "Won‐derful words",
                "Wonderful words",
                15,
                "uncut, no repeat",
            ),
            ("", PRICE_ONE, PRICE_PAGE, 35, "empty plain"),
        ] {
            assert_eq!(end_of(plain, rendered, page, offset, 0), None, "{case}");
        }
        assert_eq!(
            read_to("00", PRICE_ONE, PRICE_PAGE, 35, "00 €"),
            None,
            "read as selected, no zero added"
        );
        assert_eq!(
            read_to(
                "Won‐derful words",
                "Won‐derful words",
                "Wonderful words",
                15,
                "Won‐derful words"
            )
            .as_deref(),
            Some("Wonderful words"),
            "the drawn hyphen still goes, nothing is added"
        );
        assert_eq!(
            read_to("", PRICE_ONE, PRICE_PAGE, 35, "00 €"),
            None,
            "empty plain"
        );
    }

    #[test]
    fn a_real_cut_inside_repeating_text_is_lost_not_guessed() {
        assert_eq!(
            end_of("00", PRICE_ONE, PRICE_PAGE, 34, 0),
            None,
            "Chrome cut zero 4 off zeros 2-4: the uncut reading fits too"
        );
        for (plain, rendered, offset, cut, case) in [
            (
                "1000",
                PRICE_ONE,
                34,
                "0",
                "one drawn: the 1 tells the readings apart",
            ),
            ("10000", PRICE_TWO, 36, "00", "two drawn"),
            (
                "ful 👍",
                "Wo‐nder‐ful 👍👍",
                14,
                "👍",
                "two drawn, an emoji cut whole",
            ),
        ] {
            let page = rendered.replace('‐', "");
            let end = end_of(plain, rendered, &page, offset, 0);
            assert_eq!(end.map(|end| end.cut).as_deref(), Some(cut), "{case}");
        }
        assert_eq!(
            read_to("10000", PRICE_TWO, PRICE_PAGE, 36, "1000000 €").as_deref(),
            Some("1000000"),
            "the cut zeros are put back"
        );
    }

    #[test]
    fn a_drawn_hyphen_does_not_end_the_walk_a_block_early() {
        let walked = ["подсолну‐хи", "Новый"];
        assert!(solid_len(walked[0]) < solid_len("подсолнухиН"));
        assert_eq!(
            repaired(
                "подсолнухиН",
                &blocks(&walked.join("\n")),
                &Reach::All(None)
            )
            .as_deref(),
            Some("подсолнухи\nН"),
        );
        assert_eq!(
            repaired(
                "Тестподсол‐нухиН",
                &blocks("Тест\nподсол‐нухи\nНовый абзац"),
                &Reach::All(None)
            )
            .as_deref(),
            Some("Тест\nподсолнухи\nН"),
            "live: a heading split by hyphenation between two blocks"
        );
    }

    #[test]
    fn a_walk_cut_short_repairs_its_part_and_reads_the_rest_as_it_is() {
        let two_tail_raw = "Осенняя и весенняя посадкаОсвоите обрезку деревьев и кустарников, научитесь работать с пе‐регноем, мульчированием почвы и защитой нежных (exotic) растений от заморозков";
        for (marked, expected, case) in [
            (
                B_BLOCKS_600.to_string(),
                Some(format!("{B_WHOLE}\n{two_tail_raw}")),
                "two of four blocks",
            ),
            (
                B_BLOCKS_600.split('\n').next().unwrap().to_string(),
                Some(format!(
                    "Wi-Fi-датчики как помощники садовода\n{}",
                    &TWO_PLAIN_600["Wi-Fi-датчики как помощники садовода".len()..]
                )),
                "one block",
            ),
            (String::new(), None, "no block"),
            (
                format!("{B_BLOCKS_600}{TWO_TAIL}"),
                Some({
                    let tail = TWO_TAIL.replace('‐', "");
                    format!("{B_WHOLE}{}", tail.trim_end_matches('.'))
                }),
                "every block, but nothing put back",
            ),
        ] {
            assert_eq!(
                repaired(TWO_PLAIN_600, &blocks(&marked), &Reach::Part),
                expected,
                "{case}"
            );
        }
        assert_eq!(
            repaired("Другой текст", &blocks("Иной"), &Reach::Part),
            None,
            "blocks of another text"
        );
    }

    #[test]
    fn empty_paragraphs_and_stacked_line_breaks_read_as_they_are() {
        // Verbatim from Chrome 158: `<p><br></p>` three times, and four `<br>` in a row.
        for (plain, marked) in [
            (
                "Third paragraph\n\n\nFourth",
                "Third paragraph\n\n\n\n\n\n\nFourth paragraph",
            ),
            ("Line one\n\n\n\nLine", "Line one\n\n\n\n\n\n\n\n\nLine two"),
        ] {
            assert_eq!(
                repaired(plain, &blocks(marked), &Reach::All(None)),
                None,
                "{plain:?}"
            );
        }
        assert_eq!(
            repaired(
                "Seventh paragraph\u{FFFC}Eighth",
                &blocks("Seventh paragraph\n\u{FFFC}Eighth paragraph"),
                &Reach::All(None)
            )
            .as_deref(),
            Some("Seventh paragraph\u{FFFC}\nEighth"),
            "live: empty paragraphs, a rule and an image between two"
        );
    }

    #[test]
    fn solid_characters_are_counted_without_whitespace_or_invisibles() {
        for (text, count) in [
            ("", 0),
            (" \n\t", 0),
            ("a b", 2),
            ("a\u{AD}b‐c", 3),
            ("a-b", 3),
            ("‐ab", 3),
            ("ab‐", 3),
            ("12‐34", 5),
            ("подсолну‐хи", 10),
            ("日本", 2),
        ] {
            assert_eq!(solid_len(text), count, "{text:?}");
        }
    }

    #[test]
    fn a_kept_plain_text_tells_whether_it_was_of_another_text() {
        let all = Reach::All(None);
        for (case, plain, marked, reach, expected) in [
            (
                "no solid character",
                " \n",
                "Заголовок",
                &all,
                Err(Kept::Unchanged),
            ),
            ("empty", "", "", &all, Err(Kept::Unchanged)),
            (
                "already as drawn",
                "Один абзац.",
                "Один абзац.",
                &all,
                Err(Kept::Unchanged),
            ),
            (
                "break already there",
                "Заголовок\nТекст",
                "Заголовок\nТекст",
                &all,
                Err(Kept::Unchanged),
            ),
            (
                "no block walked",
                "ЗаголовокТекст",
                "",
                &Reach::Part,
                Err(Kept::Unchanged),
            ),
            (
                "another text from the start",
                "Другой",
                "Иной",
                &all,
                Err(Kept::Mismatch),
            ),
            (
                "another text from the middle",
                "ЗаголовокТекст",
                "Заголовок\nТоже",
                &all,
                Err(Kept::Mismatch),
            ),
            (
                "the rest past a walked paragraph",
                "ЗаголТекст",
                "Загол",
                &Reach::Part,
                Ok("Загол\nТекст"),
            ),
            (
                "glued heading",
                "ЗаголовокТекст",
                "Заголовок\nТекст",
                &all,
                Ok("Заголовок\nТекст"),
            ),
        ] {
            assert_eq!(
                repair(plain, "", &blocks(marked), reach)
                    .as_deref()
                    .map_err(|kept| *kept),
                expected,
                "{case}"
            );
        }
    }

    // Verbatim from Chrome on `macos/selection/fixtures/article.html` at its own column width: the
    // first paragraph's page text and its drawn text, which Chrome cuts as short as the page text.
    fn a_page() -> &'static str {
        A_WHOLE
            .split_once('\n')
            .expect("a heading, then the paragraph")
            .1
    }
    const A_RENDERED: &str = "Расскажем, почему огород на‐чинают с плана участка, а не с покупки семян. Сравним гряд‐ки, теплицы, компостные ящи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать ур";

    /// What a browser put in front of `plain`, starting `offset` units into a leaf drawn as
    /// `rendered` whose page text is `rendered` without the hyphens drawn between letters.
    fn early(plain: &str, rendered: &str, offset: usize) -> String {
        let chars: Vec<char> = rendered.chars().collect();
        let page: String = (0..chars.len())
            .filter(|&i| !drawn(&chars, i))
            .map(|i| chars[i])
            .collect();
        start_of(plain, rendered, &page, offset)
    }

    #[test]
    fn chrome_starts_a_selection_early_by_each_hyphen_it_drew_before_it() {
        // (plain, its start and end offsets, the first block, what went in front, read), verbatim.
        let cases = [
            (
                "плана участка, а не с покупки семя",
                37,
                71,
                "плана участка, а не с покупки семян. Сравним гряд‐ки, теплицы, компостные ящи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать урожай.",
                "п",
                "лана участка, а не с покупки семян",
            ),
            (
                " теплицы, компостные ящи‐ки и капельный по",
                90,
                132,
                " теплицы, компостные ящи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать урожай.",
                " т",
                "еплицы, компостные ящики и капельный полив",
            ),
            (
                "щи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать ур",
                112,
                178,
                "щи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать урожай.",
                "щи‐",
                "ки и капельный полив, которые помогают спокойно выращивать урожай.",
            ),
            (
                " ящи‐ки и капель",
                110,
                126,
                " ящи‐ки и капельный полив, кото‐рые помогают спокойно выра‐щивать урожай.",
                " я",
                "щики и капельный",
            ),
            (
                "почему огород на‐чинают с плана участк",
                11,
                49,
                "почему огород на‐чинают с плана участка, а не с покупки семян.",
                "",
                "почему огород начинают с плана участка",
            ),
        ];
        for (plain, start, end, block, front, read) in cases {
            let early = start_of(plain, A_RENDERED, a_page(), start);
            assert_eq!(early, front, "{plain:?}");
            let reach = Reach::All(end_of(plain, A_RENDERED, a_page(), end, start));
            assert!(reach != Reach::All(None), "{plain:?}");
            let blocks = [block.to_owned()];
            assert_eq!(repair(plain, &early, &blocks, &reach).as_deref(), Ok(read));
        }
    }

    #[test]
    fn nothing_is_dropped_from_a_start_the_browser_did_not_move() {
        // The true start of each selection above, as a browser that counts right gives it.
        for (plain, start) in [
            ("лана участка, а не с покупки семян", 37),
            ("еплицы, компостные ящи‐ки и капельный полив", 90),
            ("ки и капельный полив", 112),
            ("щи‐ки и капель", 110),
        ] {
            assert_eq!(
                start_of(plain, A_RENDERED, a_page(), start),
                "",
                "{plain:?}"
            );
        }
        // Only the hyphen drawn at the line end before the start goes.
        assert_eq!(
            start_of("‐ки и капельный полив", A_RENDERED, a_page(), 112),
            "‐"
        );
        // Text that repeats as often as the early part is long fits both starts: no proof, no drop.
        assert_eq!(early("абабаб", "аб‐аб‐абабаб", 6), "");
        assert_eq!(early("абаб", "аб‐аб‐абабаб", 6), "");
        // Repeating with another period still tells the two apart.
        assert_eq!(early("бабаб", "аб‐абабаб", 4), "б");
        assert_eq!(early("абаб", "аб‐абабаб", 4), "");
    }

    #[test]
    fn the_early_part_is_counted_in_utf16_units_and_only_where_it_is_proven() {
        let cases = [
            // At the leaf's start, and with no drawn hyphen before the start.
            ("Расскажем", A_RENDERED, 0, ""),
            ("Расскажем", "Расскажем", 0, ""),
            ("жем", "Расскажем", 6, ""),
            // One drawn hyphen right before the start: only it went in front.
            ("‐ла", "за уг‐ла", 5, "‐"),
            // Chrome's start cuts through a character drawn as two units.
            ("\u{FFFD}де", "аб‐вг😀де", 6, "\u{FFFD}"),
            // A character of two units goes in front whole.
            ("😀еж", "аб‐вг‐д😀еж", 7, "😀"),
            ("😀😀еж", "аб‐вг‐д😀😀еж", 7, "😀"),
            ("😀еж", "аб‐вг‐д😀😀еж", 7, ""),
            // A plain text that holds nothing past the early part is all early.
            ("п", A_RENDERED, 37, "п"),
            ("щи", A_RENDERED, 112, "щи"),
            ("", A_RENDERED, 37, ""),
            // A plain text that goes on unlike the leaf.
            ("плана участие", A_RENDERED, 37, ""),
            ("Xлана", A_RENDERED, 37, ""),
        ];
        for (plain, rendered, offset, front) in cases {
            assert_eq!(
                early(plain, rendered, offset),
                front,
                "{plain:?} in {rendered:?}"
            );
        }
        // A hyphen the page typed moves nothing; a drawn one after it still does.
        let typed = "из‐за угла";
        assert_eq!(start_of("за угла", typed, typed, 3), "");
        assert_eq!(start_of("ла", typed, typed, 8), "");
        assert_eq!(start_of("‐ла", "из‐за уг‐ла", typed, 8), "‐");
        // The page's character holds the offset inside it.
        assert_eq!(start_of("б", "а😀б", "а😀б", 2), "");
        // The start lies past the drawn text the browser reports.
        assert_eq!(start_of("ла", "из‐за у", "из‐за угла", 8), "");
        // The drawn text is of another page text.
        assert_eq!(start_of("ла", "ко‐за уг‐ла", "из‐за угла", 8), "");
    }

    #[test]
    fn a_dropped_start_keeps_blocks_and_typed_hyphens_in_line() {
        let part = |plain: &str, early: &str, blocks: &[&str]| {
            let blocks: Vec<String> = blocks.iter().map(|&b| b.to_owned()).collect();
            repair(plain, early, &blocks, &Reach::Part)
        };
        // A walk cut short: the blocks it read, then the rest as it is.
        assert_eq!(part(" теплицы, ко", " т", &[]).as_deref(), Ok("еплицы, ко"));
        assert_eq!(
            part("щи‐ки иЗаголовок", "щи‐", &["щи‐ки и"]).as_deref(),
            Ok("ки и\nЗаголовок")
        );
        assert_eq!(
            part("щи‐ки иЗаголовокТекст", "щи‐", &["щи‐ки и", "Заголовок"]).as_deref(),
            Ok("ки и\nЗаголовок\nТекст")
        );
        // A first block that starts where it should still lines up.
        assert_eq!(
            part("щи‐ки иЗаголовок", "щи‐", &["ки и", "Заголовок"]).as_deref(),
            Ok("ки и\nЗаголовок")
        );
        // An early part that the plain text does not start with is no early part.
        assert_eq!(part("ки и", "щи‐", &["ки и"]), Err(Kept::Unchanged));
        // Nothing but the early part and whitespace.
        assert_eq!(part(" т ", " т", &[" т "]), Err(Kept::Unchanged));
        // Which hyphens were drawn is counted from the end of what is left: the drawn one goes, the
        // typed one stays and the cut is put back.
        let page = "котик угла из‐за";
        let rendered = "ко‐тик уг‐ла из‐";
        let plain = "‐тик уг‐ла из‐";
        let early = start_of(plain, rendered, page, 2);
        assert_eq!(early, "‐");
        let end = end_of(plain, rendered, page, page.encode_utf16().count(), 0);
        assert!(end.is_some());
        let blocks = ["‐тик уг‐ла из‐за".to_owned()];
        assert_eq!(
            repair(plain, &early, &blocks, &Reach::All(end)).as_deref(),
            Ok("тик угла из‐за")
        );
    }

    /// Leaves of one paragraph each, `~` where Chrome draws a hyphen; `‐` is one the page typed.
    const LEAVES: [&str; 12] = [
        "Extra~ordinary docu~mentation is here",
        "ко~ро~ва",
        "Рас~скажем о гряд~ках и те~плицах по‐новому, без спешки и су~еты.",
        "  plain words, no hyphen drawn at all  ",
        "Один пере~нос, потом длинный хвост и короткое слово в конце: да",
        "Smile 😀 then 𝒜 let~ters 😀😀 and split~ting at 𝒜 end",
        "ab~ab~abab ab",
        " об~ла~ко и ту~ча ",
        "re‐enter, re~turn‐key and a typed ‐ alone",
        "Рас~скажем о мо~ло~ко",
        "ab~cd~ef gh~ij",
        "си~сте~му, полива.",
    ];

    /// A leaf of [`LEAVES`]: its page text, its drawn text whole and as Chrome reports it (cut as
    /// long as the page text), and each character boundary of the page text in UTF-16 units with
    /// the hyphens drawn before the character after it.
    struct TestLeaf {
        page: String,
        whole: Vec<u16>,
        rendered: String,
        bounds: Vec<(usize, usize)>,
    }

    fn leaves() -> impl Iterator<Item = TestLeaf> {
        LEAVES.into_iter().map(|leaf| {
            let page = leaf.replace('~', "");
            let drawn_text = leaf.replace('~', "‐");
            let chars: Vec<char> = drawn_text.chars().collect();
            for (i, mark) in leaf.chars().enumerate() {
                assert!(mark != '~' || drawn(&chars, i), "{leaf:?} at {i}");
            }
            let whole: Vec<u16> = drawn_text.encode_utf16().collect();
            let rendered = String::from_utf16_lossy(&whole[..page.encode_utf16().count()]);
            let (mut bounds, mut units, mut hyphens) = (Vec::new(), 0, 0);
            for c in leaf.chars() {
                if c == '~' {
                    hyphens += 1;
                } else {
                    bounds.push((units, hyphens));
                    units += c.len_utf16();
                }
            }
            bounds.push((units, hyphens));
            TestLeaf {
                page,
                whole,
                rendered,
                bounds,
            }
        })
    }

    /// Every selection of every leaf in [`LEAVES`] between two character boundaries, as Chrome
    /// gives it (its drawn text from where the page text's start would be, cut there) and as a
    /// browser that counts right does (the page text), told to `read(plain, rendered, page, start,
    /// end)`: the pairs tried and each read that holds a character outside the selection.
    fn every_selection(
        read: impl Fn(&str, &TestLeaf, usize, usize) -> String,
    ) -> (usize, Vec<(String, String, String)>) {
        let bare = |text: &str| -> String { text.chars().filter(|&c| c != DRAWN_HYPHEN).collect() };
        let (mut pairs, mut leaks) = (0, Vec::new());
        for leaf in leaves() {
            let page_units: Vec<u16> = leaf.page.encode_utf16().collect();
            for (i, &(start, _)) in leaf.bounds.iter().enumerate() {
                for &(end, _) in &leaf.bounds[i + 1..] {
                    let truth = String::from_utf16(&page_units[start..end]).unwrap();
                    let shifted = String::from_utf16_lossy(&leaf.whole[start..end]);
                    for plain in [shifted, truth.clone()] {
                        pairs += 1;
                        let got = read(&plain, &leaf, start, end);
                        if !bare(&truth).contains(&bare(&got)) {
                            leaks.push((truth.clone(), plain.clone(), got));
                        }
                    }
                }
            }
        }
        (pairs, leaks)
    }

    #[test]
    fn a_selection_in_one_leaf_reads_as_its_page_text_however_the_browser_cuts_it() {
        let (pairs, leaks) = every_selection(|plain, leaf, start, end| {
            let read = within_leaf(plain, &leaf.rendered, &leaf.page, start, end);
            let page: Vec<u16> = leaf.page.encode_utf16().collect();
            assert_eq!(
                read.as_deref(),
                String::from_utf16(&page[start..end]).ok().as_deref(),
                "{plain:?} at {start}..{end}"
            );
            read.unwrap_or_default()
        });
        assert!(pairs > 10_000, "{pairs}");
        assert_eq!(leaks, []);
    }

    #[test]
    fn a_selection_in_one_leaf_read_as_two_leaves_reads_nothing_new_in_front_of_it() {
        let (pairs, leaks) = every_selection(|plain, leaf, start, end| {
            let early = start_of(plain, &leaf.rendered, &leaf.page, start);
            let end = end_of(plain, &leaf.rendered, &leaf.page, end, start);
            let blocks = [String::from_utf16_lossy(&leaf.whole[start..])];
            repair(plain, &early, &blocks, &Reach::All(end))
                .unwrap_or_else(|_| unrepaired(plain, &early).to_owned())
        });
        assert!(pairs > 10_000, "{pairs}");
        let left = [
            // A character cut through at both ends: the half of the selected one is read as U+FFFD.
            ("😀", "\u{FFFD}\u{FFFD}", "\u{FFFD}"),
            // The same, with a part kept as the browser gave it.
            (
                "😀 and splitting at 𝒜 ",
                "\u{FFFD}😀 and split‐ting at \u{FFFD}",
                "😀 and split‐ting at \u{FFFD}",
            ),
            (
                " and splitting at 𝒜 ",
                "\u{FFFD} and split‐ting at \u{FFFD}",
                " and split‐ting at \u{FFFD}",
            ),
            // Repeating text: the plain text starts as both the early and the true start do.
            ("ti", "t‐", "tti"),
        ];
        let left: Vec<(String, String, String)> = left
            .iter()
            .map(|&(truth, plain, read)| (truth.into(), plain.into(), read.into()))
            .collect();
        assert_eq!(leaks, left);
    }

    /// Whether `read` is the end of `truth`, but for the line breaks of either, the hyphens the
    /// page typed that `read` lost and the [`drawn`] hyphens of a part read as the browser gave it:
    /// nothing in front of the selection, no hyphen drawn at its start.
    fn ends_selection(truth: &str, read: &str) -> bool {
        let text = |s: &str| s.chars().filter(|&c| c != '\n').collect::<Vec<char>>();
        let (truth, read) = (text(truth), text(read));
        let read: Vec<char> = (0..read.len())
            .filter(|&i| !drawn(&read, i))
            .map(|i| read[i])
            .collect();
        let mut at = truth.len();
        read.iter().rev().all(|&c| {
            while at > 0 && truth[at - 1] != c && truth[at - 1] == DRAWN_HYPHEN {
                at -= 1;
            }
            let same = at > 0 && truth[at - 1] == c;
            at = at.saturating_sub(1);
            same
        })
    }

    /// The next leaf's text, of letters no leaf of [`LEAVES`] holds, so that no leak hides in it.
    const NEXT: &str = "ΩΨ";

    /// Every selection from a character boundary of a leaf in [`LEAVES`], its end included, on
    /// into [`NEXT`], as Chrome gives it (its drawn text from where the page text's start would be,
    /// then the next leaf; the first block walked from there) and as a browser that counts right
    /// does (the page text or the drawn text from the true start), read through each walk: both
    /// blocks with the end told by the next leaf, the first block cut short, no block. The pairs
    /// tried and each read that is not an end of the selection ([`ends_selection`]).
    fn every_selection_on() -> (usize, Vec<(String, String, String)>) {
        assert!(LEAVES.iter().all(|leaf| !leaf.contains(['Ω', 'Ψ'])));
        let next_units = NEXT.encode_utf16().count();
        let (mut pairs, mut leaks) = (0, Vec::new());
        for leaf in leaves() {
            let page_units: Vec<u16> = leaf.page.encode_utf16().collect();
            for &(start, before) in &leaf.bounds {
                let page_rest = String::from_utf16(&page_units[start..]).unwrap();
                let truth = format!("{page_rest}\n{NEXT}");
                let browsers = [
                    (String::from_utf16_lossy(&leaf.whole[start..]), start),
                    (page_rest, start + before),
                    (
                        String::from_utf16_lossy(&leaf.whole[start + before..]),
                        start + before,
                    ),
                ];
                for (n, (head, from)) in browsers.into_iter().enumerate() {
                    let plain = format!("{head}{NEXT}");
                    let block = String::from_utf16_lossy(&leaf.whole[from..]);
                    let early = start_of(&plain, &leaf.rendered, &leaf.page, start);
                    let end = end_of(&plain, NEXT, NEXT, next_units, 0);
                    assert!(end.is_some(), "{plain:?}");
                    let walks = [
                        (vec![block.clone(), NEXT.to_owned()], Reach::All(end)),
                        (vec![block], Reach::Part),
                        (Vec::new(), Reach::Part),
                    ];
                    for (blocks, reach) in walks {
                        pairs += 1;
                        let read = repair(&plain, &early, &blocks, &reach)
                            .unwrap_or_else(|_| unrepaired(&plain, &early).to_owned());
                        if n == 1 {
                            // Only a typed hyphen between letters goes, as [`repair`] drops it
                            // outside the end leaf.
                            let bare = |text: &str| text.replace(['\n', DRAWN_HYPHEN], "");
                            assert_eq!(bare(&read), bare(&truth), "{plain:?} loses nothing");
                        }
                        if !ends_selection(&truth, &read) {
                            leaks.push((truth.clone(), plain.clone(), read));
                        }
                    }
                }
            }
        }
        leaks.dedup();
        (pairs, leaks)
    }

    #[test]
    fn a_selection_on_into_another_leaf_never_reads_a_character_in_front_of_it() {
        let (pairs, leaks) = every_selection_on();
        assert!(pairs > 3_000, "{pairs}");
        // Text that repeats so that the plain text starts as both the early and the true start do
        // fits both: no proof, no drop. The e of here; the last o of молоко.
        let repeating = [
            ("e\nΩΨ", "ereΩΨ", "ere\nΩΨ"),
            ("e\nΩΨ", "ereΩΨ", "ereΩΨ"),
            ("о\nΩΨ", "о‐коΩΨ", "око\nΩΨ"),
            ("о\nΩΨ", "о‐коΩΨ", "о‐коΩΨ"),
        ];
        let repeating: Vec<(String, String, String)> = repeating
            .iter()
            .map(|&(truth, plain, read)| (truth.into(), plain.into(), read.into()))
            .collect();
        assert_eq!(leaks, repeating);
    }

    #[test]
    fn a_start_by_a_drawn_hyphen_past_the_reported_text_or_at_the_leaf_end_reads_only_itself() {
        // (leaf, the true start's page offset, Chrome's first block from there, the next block,
        // read): Chrome's plain text is the two blocks glued.
        let cases = [
            ("Рас~скажем о мо~ло~ко", 16, "ло‐ко", "Новый", "ко\nНовый"),
            ("ab~cd~ef gh~ij", 9, "gh‐ij", "X", "ij\nX"),
            ("ab~cd~ef gh~ij", 11, "‐ij", "X", "X"),
            ("си~сте~му, полива.", 16, "а.", "Осенняя", "Осенняя"),
        ];
        for (leaf, start, first, next, read) in cases {
            let page = leaf.replace('~', "");
            let drawn: Vec<u16> = leaf.replace('~', "‐").encode_utf16().collect();
            let rendered = String::from_utf16_lossy(&drawn[..page.encode_utf16().count()]);
            let plain = format!("{first}{next}");
            let early = start_of(&plain, &rendered, &page, start);
            let blocks = [first.to_owned(), next.to_owned()];
            let end = end_of(&plain, next, next, next.encode_utf16().count(), 0);
            assert_eq!(
                repair(&plain, &early, &blocks, &Reach::All(end)).as_deref(),
                Ok(read),
                "{plain:?}"
            );
        }
    }

    #[test]
    fn a_cut_put_back_never_reaches_in_front_of_a_start_in_the_same_leaf() {
        // `a😀b~cd~e𝒜f g`, the f selected: Chrome's plain text is half of the 𝒜 in front of it.
        let page = "a😀bcde𝒜f g";
        let rendered = "a😀b‐cd‐e𝒜f";
        let (start, end) = (9, 10);
        let plain = "\u{FFFD}";
        assert_eq!(
            within_leaf(plain, rendered, page, start, end).as_deref(),
            Some("f")
        );
        let cut = |start| end_of(plain, rendered, page, end, start).map(|end| (end.split, end.cut));
        // The cut starts 7 units in, at the 𝒜: a start there or before keeps it, one past it not.
        assert_eq!(cut(0), Some((true, "𝒜f".into())));
        assert_eq!(cut(7), Some((true, "𝒜f".into())));
        assert_eq!(cut(8), Some((true, String::new())));
        assert_eq!(cut(start), Some((true, String::new())));
        // The same leaf read as two: nothing in front of the f, so nothing at all.
        let early = start_of(plain, rendered, page, start);
        let reach = Reach::All(end_of(plain, rendered, page, end, start));
        let read = repair(plain, &early, &["\u{FFFD}f g".to_owned()], &reach)
            .unwrap_or_else(|_| unrepaired(plain, &early).to_owned());
        assert_eq!(read, "");
    }

    #[test]
    fn a_selection_shorter_than_what_chrome_put_in_front_reads_only_itself() {
        let page = "Extraordinary documentation is here";
        let rendered = "Extra‐ordinary docu‐mentation is he";
        let start = page.find("is").unwrap();
        assert_eq!(
            within_leaf("n ", rendered, page, start, start + 2).as_deref(),
            Some("is")
        );
        assert_eq!(start_of("n ", rendered, page, start), "n ");
        assert_eq!(
            within_leaf("on ", rendered, page, start - 1, start + 2).as_deref(),
            Some(" is"),
            "it starts with a space"
        );
        let early = start_of("on ", rendered, page, start - 1);
        assert_eq!(early, "on");
        assert_eq!(
            repair("on ", &early, &[], &Reach::Part),
            Err(Kept::Unchanged)
        );
        assert_eq!(unrepaired("on ", &early), " ");
        assert_eq!(
            within_leaf("о‐", "ко‐ро‐", "корова", 4, 6).as_deref(),
            Some("ва")
        );
        for (plain, rendered, page, case) in [
            ("ab", "a b", "a  b", "collapsed whitespace"),
            ("xy", "ab", "ab", "another text"),
            ("a\u{FFFD}", "a😀", "a😀", "an offset inside a character"),
        ] {
            assert_eq!(within_leaf(plain, rendered, page, 0, 2), None, "{case}");
        }
    }

    /// The text of each block [`split_repair`] tells, trimmed, with its block's index, after
    /// checking the ends: strictly ascending in text and blocks, on char boundaries, the last one
    /// the text's end.
    fn split_blocks(split: &Split) -> Vec<(&str, usize)> {
        let text = &split.text;
        if let Some(&(last, _)) = split.ends.last() {
            assert_eq!(last, text.len(), "the last block ends the text");
        }
        let mut from = 0;
        let mut previous = None;
        split
            .ends
            .iter()
            .map(|&(end, block)| {
                assert!(end > from, "ends ascend: {:?}", split.ends);
                assert!(text.is_char_boundary(end), "{end} in {text:?}");
                assert!(previous.is_none_or(|previous| block > previous));
                let part = text[from..end].trim();
                (from, previous) = (end, Some(block));
                part
            })
            .zip(split.ends.iter().map(|&(_, block)| block))
            .collect()
    }

    fn split(plain: &str, early: &str, marked: &str, reach: &Reach) -> Split {
        split_repair(plain, early, &blocks(marked), reach).expect("blocks of the same text")
    }

    #[test]
    fn each_block_ends_before_the_next_one_starts_in_the_text_read() {
        let mix = split(MIX_PLAIN, "", MIX_BLOCKS, &cut(""));
        assert_eq!(mix.text, MIX_WHOLE);
        let expected: Vec<(&str, usize)> = MIX_WHOLE.split('\n').zip(0..).collect();
        assert_eq!(
            split_blocks(&mix),
            expected,
            "every block, the list items apart"
        );

        // One block: its end is the text's end.
        let one = split("почему огород", "", "почему огород начинают", &cut(""));
        assert_eq!(split_blocks(&one), [("почему огород", 0)]);

        // Already apart: the text stays the app's and its blocks are still told.
        let kept = split("Заголовок\n\nТекст", "", "Заголовок\nТекст", &cut(""));
        assert!(!kept.changed);
        assert_eq!(kept.text, "Заголовок\n\nТекст");
        assert_eq!(
            kept.ends,
            [("Заголовок\n\n".len(), 0), (kept.text.len(), 1)]
        );

        // Whitespace around goes with the block it follows; the first block takes what leads.
        let spaced = split(" Заголовок Текст ", "", "Заголовок\nТекст", &cut(""));
        assert_eq!(
            spaced.ends,
            [(" Заголовок ".len(), 0), (spaced.text.len(), 1)]
        );
    }

    #[test]
    fn blocks_without_a_character_of_the_selection_are_not_told() {
        // An empty paragraph between two: its index is skipped.
        let gap = split("АБ", "", "А\n\nБ", &cut(""));
        assert_eq!(gap.text, "А\nБ");
        assert_eq!(split_blocks(&gap), [("А", 0), ("Б", 2)]);
        // A selection begun at a paragraph's end: the first block holds nothing of it.
        let after = split("Wi-Fi-датчики", "", "\nWi-Fi-датчики как", &cut(""));
        assert_eq!(split_blocks(&after), [("Wi-Fi-датчики", 1)]);
    }

    #[test]
    fn block_ends_hold_after_the_start_is_dropped_and_the_end_put_back() {
        let dropped = split("щи‐ки иЗаголовок", "щи‐", "щи‐ки и\nЗаголовок", &cut(""));
        assert_eq!(dropped.text, "ки и\nЗаголовок");
        assert_eq!(split_blocks(&dropped), [("ки и", 0), ("Заголовок", 1)]);

        let restored = split(A_PLAIN_480, "", A_BLOCKS_480, &cut("."));
        assert_eq!(restored.text, A_WHOLE);
        let (heading, paragraph) = A_WHOLE.split_once('\n').unwrap();
        assert_eq!(
            split_blocks(&restored),
            [(heading, 0), (paragraph, 1)],
            "the cut put back is the last block's"
        );

        // Hyphens told by the end's leaf: the drawn one goes, the typed one and the cut stay.
        let (rendered, page) = ("ко‐тик уг‐ла из‐", "котик угла из‐за");
        let plain = "Сад\nко‐тик уг‐ла из‐";
        let end = end_of(plain, rendered, page, page.encode_utf16().count(), 0);
        let ended = split(plain, "", "Сад\nко‐тик уг‐ла из‐за", &Reach::All(end));
        assert_eq!(split_blocks(&ended), [("Сад", 0), ("котик угла из‐за", 1)]);
    }

    #[test]
    fn a_walk_cut_short_or_of_another_text_tells_no_blocks() {
        let part = split(TWO_PLAIN_600, "", B_BLOCKS_600, &Reach::Part);
        assert!(part.changed && part.text.starts_with(B_WHOLE));
        assert!(
            part.ends.is_empty(),
            "the part past the walk is of no known block"
        );
        // Walked all of it, still short of time.
        let all_walked = split(B_PLAIN_600, "", B_BLOCKS_600, &Reach::Part);
        assert!(all_walked.ends.is_empty());

        let another = split_repair("Другой текст", "", &blocks("Заголовок\nТекст"), &cut(""));
        assert_eq!(another, Err(Kept::Mismatch));
        let nothing = split_repair("щи‐ ", "щи‐", &blocks("щи‐ки"), &cut(""));
        assert_eq!(
            nothing,
            Err(Kept::Unchanged),
            "nothing left past the early part"
        );
    }
}
