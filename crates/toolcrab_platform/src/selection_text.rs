//! A web selection's text as the page shows it: blocks apart, words whole. An OS layer that reads
//! the selection's plain text and, separately, the text of each block it spans (macOS: Chrome's
//! `AXSelectedText` and its text markers walked paragraph by paragraph) passes both to
//! [`repaired`], which keeps the plain text but for the block breaks it lost, the hyphens the
//! browser only drew, and the characters the browser cut off its end ([`end_of`]).

const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// Characters a page may hold inside words that neither string is sure to keep: the soft hyphen,
/// zero-width space, non-joiner and joiner, word joiner, byte order mark and object replacement.
const INVISIBLE: [char; 7] = [
    '\u{AD}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}', '\u{FFFC}',
];

/// The hyphen Chrome puts into its accessibility text where `hyphens: auto` splits a word at a
/// line end. A page can type it too: only [`end_of`] tells the two apart.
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

/// How many solid characters `text` has, not counting [`drawn`] hyphens: an OS layer reads blocks
/// until they hold as many as the plain text.
pub(crate) fn solid_len(text: &str) -> usize {
    let text: Vec<char> = text.chars().collect();
    (0..text.len())
        .filter(|&i| solid(text[i]) && !drawn(&text, i))
        .count()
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
/// `None` when the texts do not agree, so that nothing is put back on a guess.
pub(crate) fn end_of(plain: &str, rendered: &str, page: &str, offset: usize) -> Option<End> {
    let units: Vec<u16> = page.encode_utf16().collect();
    let page: Vec<char> = page.chars().collect();
    let rendered: Vec<char> = rendered.chars().collect();
    let (mut head, mut split) = (Vec::new(), false);
    let (mut taken, mut on_page, mut at) = (0, 0, 0);
    for (i, &c) in rendered.iter().enumerate() {
        if taken >= offset {
            break;
        }
        taken += c.len_utf16();
        if taken > offset {
            split = true;
            break;
        }
        if page.get(at) == Some(&c) {
            head.push((c, false));
            on_page += c.len_utf16();
            at += 1;
        } else if drawn(&rendered, i) {
            head.push((c, true));
        } else {
            return None;
        }
    }
    if taken < offset {
        return None;
    }
    let cut = String::from_utf16(units.get(on_page..offset)?).ok()?;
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
        && uncut(&rendered, &page, head.clone(), at, on_page, offset)
            .is_some_and(|whole| ends(&whole))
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

/// `head`, the drawn text up to page unit `on_page` (page character `at`), drawn on until page
/// unit `offset`: what the plain text would end with had the browser cut nothing. `None` when the
/// drawn text does not reach `offset` on a page character boundary.
fn uncut(
    rendered: &[char],
    page: &[char],
    mut head: Vec<(char, bool)>,
    mut at: usize,
    mut on_page: usize,
    offset: usize,
) -> Option<Vec<(char, bool)>> {
    let mut i = head.len();
    while on_page < offset {
        let c = *rendered.get(i)?;
        if page.get(at) == Some(&c) {
            head.push((c, false));
            on_page += c.len_utf16();
            at += 1;
        } else if drawn(rendered, i) {
            head.push((c, true));
        } else {
            return None;
        }
        i += 1;
    }
    (on_page == offset).then_some(head)
}

/// How much of the plain text the blocks hold.
#[derive(Debug, PartialEq)]
pub(crate) enum Reach {
    /// All of it, and how it ends when that is known.
    All(Option<End>),
    /// Only its start: the walk ran out of time or the browser stopped answering.
    Part,
}

/// Why [`repair`] keeps a selection's plain text as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// Nothing in it needs repair.
    Unchanged,
    /// It is not, solid character by solid character, the start of the blocks laid end to end.
    Mismatch,
}

/// `plain`, a selection's text, with what `blocks` tells about it; why not ([`Kept`]) when nothing
/// changes or the blocks are of another text.
///
/// - A `\n` goes where one block ends and the next starts, when `plain` has no whitespace there:
///   Chromium joins a heading and the paragraph under it, or two list items, with nothing.
/// - A [`DRAWN_HYPHEN`] between two letters is dropped: the browser drew it at a line wrap. In
///   the leaf the selection ends in, [`End`] tells which ones the page typed, and those stay.
///   Every other hyphen, dash and bullet is text and stays, whatever wraps after it.
/// - [`End::cut`] is put back after `plain` when the last block goes on with it.
/// - With [`Reach::Part`], the part of `plain` past the blocks follows as it is.
///
/// Each block is the text of one paragraph as the browser reports it, the first one starting
/// where the selection starts.
pub(crate) fn repair(plain: &str, blocks: &[String], reach: &Reach) -> Result<String, Kept> {
    if solid_len(plain) == 0 {
        return Err(Kept::Unchanged);
    }
    let mut whole: Vec<char> = Vec::new();
    for block in blocks {
        if !whole.is_empty() {
            whole.push('\n');
        }
        whole.extend(block.chars());
    }
    let end = match reach {
        Reach::All(end) => end.as_ref(),
        Reach::Part => None,
    };
    let mut plain: Vec<char> = plain.chars().collect();
    let mut changed = false;
    if end.is_some_and(|end| end.split) {
        plain.pop();
        changed = true;
    }
    let exact_from = plain
        .len()
        .saturating_sub(end.map_or(0, |end| end.drawn.len()));
    let mut out = String::with_capacity(plain.len() + 8);
    let mut spaced = false;
    let mut at = 0;
    for (i, &c) in plain.iter().enumerate() {
        let only_drawn = match end {
            Some(end) if i >= exact_from => end.drawn[i - exact_from],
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
            return changed.then_some(out).ok_or(Kept::Unchanged);
        }
        if whole.get(at) != Some(&c) {
            return Err(Kept::Mismatch);
        }
        if broke && !spaced && !out.is_empty() {
            out.push('\n');
            changed = true;
        }
        spaced = false;
        out.push(c);
        at += 1;
    }
    if let Some(end) = end.filter(|end| goes_on(&whole, at, &end.cut)) {
        changed |= !end.cut.is_empty();
        out.push_str(&end.cut);
    }
    changed.then_some(out).ok_or(Kept::Unchanged)
}

/// [`repair`], `None` when it keeps the plain text.
#[cfg(test)]
fn repaired(plain: &str, blocks: &[String], reach: &Reach) -> Option<String> {
    repair(plain, blocks, reach).ok()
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
        let end = end_of(plain, rendered, &page, offset);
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

    // Verbatim from Chrome 158 on the saved course page; the blocks are what
    // `AXNextParagraphEndTextMarkerForTextMarker` walks, `cut` what `cut_short` makes of the end.
    const B_PLAIN_540: &str = "Unit-тестирование как техническое заданиеНаучитесь писать тесты, которые становятся однозначной спецификацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удоб‐ный для автоматического тестирования";
    const B_BLOCKS_540: &str = "Unit-тестирование как техническое задание\nНаучитесь писать тесты, которые становятся однозначной спецификацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удоб‐ный для автоматического тестирования.";
    const B_PLAIN_600: &str = "Unit-тестирование как техническое заданиеНаучитесь писать тесты, которые становятся однозначной специ‐фикацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удобный для автоматическо‐го тестировани";
    const B_BLOCKS_600: &str = "Unit-тестирование как техническое задание\nНаучитесь писать тесты, которые становятся однозначной специ‐фикацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удобный для автоматическо‐го тестирования.";
    const B_WHOLE: &str = "Unit-тестирование как техническое задание\nНаучитесь писать тесты, которые становятся однозначной спецификацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удобный для автоматического тестирования.";
    const B_660: &str = "Unit-тестирование как техническое заданиеНаучитесь писать тесты, которые становятся однозначной спецификацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удобный для автоматического тестирования.";
    const A_PLAIN_540: &str = "Принципы современного тестированияРазберетесь, почему необходимо тестировать поведение приложения, а не детали реализации. Изучите контракты, инварианты, стратегии покрытия и архитектурные принци‐пы, позволяющие AI безопасно изменять кодовую базу";
    const A_BLOCKS_540: &str = "Принципы современного тестирования\nРазберетесь, почему необходимо тестировать поведение приложения, а не детали реализации. Изучите контракты, инварианты, стратегии покрытия и архитектурные принци‐пы, позволяющие AI безопасно изменять кодовую базу.";
    const A_WHOLE: &str = "Принципы современного тестирования\nРазберетесь, почему необходимо тестировать поведение приложения, а не детали реализации. Изучите контракты, инварианты, стратегии покрытия и архитектурные принципы, позволяющие AI безопасно изменять кодовую базу.";
    const TWO_PLAIN_600: &str = "Unit-тестирование как техническое заданиеНаучитесь писать тесты, которые становятся однозначной специ‐фикацией для AI-агента. Изучите паттерн Arrange-Act-Assert, Dependency Injection, работу с моками, стабами и шпионами, а также научитесь проектировать код, удобный для автоматическо‐го тестирования.Интеграционное и E2E-тестированиеОсвоите построение комплексных тестов с использованием Playwright, научитесь работать с состоянием приложения, изоля‐цией баз данных и устранением нестабильных (flaky) тестов";
    const TWO_TAIL: &str = "\nИнтеграционное и E2E-тестирование\nОсвоите построение комплексных тестов с использованием Playwright, научитесь работать с состоянием приложения, изоля‐цией баз данных и устранением нестабильных (flaky) тестов.";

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
        let two_whole = format!("{B_WHOLE}{}", TWO_TAIL.replace("изоля‐цией", "изоляцией"));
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
                "B, a wrap after Arrange- and one split word",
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
                A_PLAIN_540,
                A_BLOCKS_540.into(),
                full(A_PLAIN_540, A_BLOCKS_540),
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
                "ния;• автоматическая проверка соответствия бизнес-инвариантам;• создани",
                "ния;\n• автоматическая проверка соответствия бизнес-инвариантам;\n• создани".into(),
                Reach::All(None),
                Some("ния;\n• автоматическая проверка соответствия бизнес-инвариантам;\n• создани".into()),
                "list items, a wrap after the typed hyphen of бизнес-",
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
                "Принципы тестированияРазберетесь, почему.\nИзучите контракты.",
                "Принципы тестирования\nРазберетесь, почему.\nИзучите контракты.",
                "",
                Some("Принципы тестирования\nРазберетесь, почему.\nИзучите контракты."),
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
                "Принципы\u{200B}Изучите",
                "Принципы\nИзучите",
                "",
                Some("Принципы\u{200B}\nИзучите"),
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
            ("ПринципыДругой", "Принципы\nИной", "", None, "another text"),
            (
                "Принципы",
                "Прин",
                "",
                None,
                "blocks shorter than the plain text",
            ),
            (
                "Прин",
                "Принципы\nИной",
                "",
                None,
                "a part of the first block",
            ),
            ("", "Title\nBody", "ody", None, "nothing selected"),
            ("Title", "", "", None, "no blocks"),
            (" ", "\n", "", None, "only whitespace"),
        ]);
    }

    #[test]
    fn only_a_drawn_hyphen_between_letters_is_dropped() {
        check(&[
            (
                "инвариан‐ты",
                "инвариан‐ты",
                "",
                Some("инварианты"),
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
                "ЗаголовокКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c.",
                "Заголовок\nКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c.",
                "",
                Some("Заголовок\nКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c."),
                "typed hyphens and dashes stay beside an inserted break",
            ),
            (
                "Arrange-Act",
                "Arrange-Act",
                "",
                None,
                "a typed hyphen at a line end",
            ),
            (
                "инвариан‐ты",
                "инварианты",
                "",
                Some("инварианты"),
                "drawn in the plain text only",
            ),
            (
                "инварианты",
                "инвариан‐ты",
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
        let end = end_of(plain, rendered, page, offset);
        repaired(plain, &blocks(blocks_), &Reach::All(end))
    }

    #[test]
    fn a_hyphen_the_page_typed_at_the_end_stays_and_nothing_unselected_is_read() {
        let typed = end_of("Please re‐enter th", TYPED_PAGE, TYPED_PAGE, 18).unwrap();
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
            end_of(plain, rendered, page, offset)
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
            assert_eq!(end_of(plain, rendered, page, offset), None, "{case}");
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
            end_of("00", PRICE_ONE, PRICE_PAGE, 34),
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
            let end = end_of(plain, rendered, &page, offset);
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
        let walked = ["инвариан‐ты", "Новый"];
        assert!(solid_len(walked[0]) < solid_len("инвариантыН"));
        assert_eq!(
            repaired(
                "инвариантыН",
                &blocks(&walked.join("\n")),
                &Reach::All(None)
            )
            .as_deref(),
            Some("инварианты\nН"),
        );
        assert_eq!(
            repaired(
                "Тестинвари‐антыН",
                &blocks("Тест\nинвари‐анты\nНовый абзац"),
                &Reach::All(None)
            )
            .as_deref(),
            Some("Тест\nинварианты\nН"),
            "live: a heading split by hyphenation between two blocks"
        );
    }

    #[test]
    fn a_walk_cut_short_repairs_its_part_and_reads_the_rest_as_it_is() {
        let two_tail_raw = "Интеграционное и E2E-тестированиеОсвоите построение комплексных тестов с использованием Playwright, научитесь работать с состоянием приложения, изоля‐цией баз данных и устранением нестабильных (flaky) тестов";
        for (marked, expected, case) in [
            (
                B_BLOCKS_600.to_string(),
                Some(format!("{B_WHOLE}\n{two_tail_raw}")),
                "two of four blocks",
            ),
            (
                B_BLOCKS_600.split('\n').next().unwrap().to_string(),
                Some(format!(
                    "Unit-тестирование как техническое задание\n{}",
                    &TWO_PLAIN_600["Unit-тестирование как техническое задание".len()..]
                )),
                "one block",
            ),
            (String::new(), None, "no block"),
            (
                format!("{B_BLOCKS_600}{TWO_TAIL}"),
                Some({
                    let tail = TWO_TAIL.replace("изоля‐цией", "изоляцией");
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
            ("инвариан‐ты", 10),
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
                repair(plain, &blocks(marked), reach)
                    .as_deref()
                    .map_err(|kept| *kept),
                expected,
                "{case}"
            );
        }
    }
}
