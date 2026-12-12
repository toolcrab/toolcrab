//! A web selection's text as the page shows it: blocks apart, words whole. An OS layer that reads
//! the selection's plain text and, separately, the text of each block it spans (macOS: Chrome's
//! `AXSelectedText` and its text markers walked paragraph by paragraph) passes both to
//! [`repaired`], which keeps the plain text but for the block breaks it lost, the hyphens the
//! browser only drew, and the characters the browser cut off its end ([`cut_short`]).

const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];

/// Characters a page may hold inside words that neither string is sure to keep: the soft hyphen,
/// zero-width space, non-joiner and joiner, word joiner, byte order mark and object replacement.
const INVISIBLE: [char; 7] = [
    '\u{AD}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{2060}', '\u{FEFF}', '\u{FFFC}',
];

/// The hyphen Chrome puts into its accessibility text where `hyphens: auto` splits a word at a
/// line end; a typed hyphen is the hyphen-minus.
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

/// How many solid characters `text` has: an OS layer reads blocks until they hold as many as the
/// plain text.
pub(crate) fn solid_len(text: &str) -> usize {
    text.chars().filter(|&c| solid(c)).count()
}

/// How many characters Chrome cut off the end of a selection that ends `offset` UTF-16 units
/// into an element whose drawn text is `rendered`: it counts the offset in the page's text but
/// cuts its own text, which holds a [`DRAWN_HYPHEN`] more for each word split before the end.
pub(crate) fn cut_short(rendered: &str, offset: usize) -> usize {
    let rendered: Vec<char> = rendered.chars().collect();
    let (mut units, mut lost) = (0, 0);
    for (i, c) in rendered.iter().enumerate() {
        if units >= offset {
            break;
        }
        if drawn(&rendered, i) {
            lost += 1;
        } else {
            units += c.len_utf16();
        }
    }
    lost
}

/// `plain`, a selection's text, with what `blocks` tells about it: `None` when nothing changes or
/// `plain` is not, solid character by solid character, the start of the blocks laid end to end.
///
/// - A `\n` goes where one block ends and the next starts, when `plain` has no whitespace there:
///   Chromium joins a heading and the paragraph under it, or two list items, with nothing.
/// - A [`DRAWN_HYPHEN`] between two letters is dropped: the browser drew it at a line wrap.
///   Every other hyphen, dash and bullet is text and stays, whatever wraps after it.
/// - The `cut` characters the browser cut off the end of `plain` ([`cut_short`]) are taken back
///   from the last block, never beyond its end.
///
/// All of `plain` else is kept as it is. Each block is the text of one paragraph as the browser
/// reports it, the first one starting where the selection starts.
pub(crate) fn repaired(plain: &str, blocks: &[String], cut: usize) -> Option<String> {
    if solid_len(plain) == 0 {
        return None;
    }
    let mut whole: Vec<char> = Vec::new();
    for block in blocks {
        if !whole.is_empty() {
            whole.push('\n');
        }
        whole.extend(block.chars());
    }
    let plain: Vec<char> = plain.chars().collect();
    let mut out = String::with_capacity(plain.len() + 8);
    let mut changed = false;
    let mut spaced = false;
    let mut at = 0;
    for (i, &c) in plain.iter().enumerate() {
        if drawn(&plain, i) {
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
        while at < whole.len() && (!solid(whole[at]) || drawn(&whole, at)) {
            broke |= LINE_BREAKS.contains(&whole[at]);
            at += 1;
        }
        if whole.get(at) != Some(&c) {
            return None;
        }
        if broke && !spaced && !out.is_empty() {
            out.push('\n');
            changed = true;
        }
        spaced = false;
        out.push(c);
        at += 1;
    }
    let mut taken = 0;
    while taken < cut && at < whole.len() && !LINE_BREAKS.contains(&whole[at]) {
        if !drawn(&whole, at) {
            out.push(whole[at]);
            taken += 1;
            changed = true;
        }
        at += 1;
    }
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(text: &str) -> Vec<String> {
        text.split('\n').map(String::from).collect()
    }

    fn check(cases: &[(&str, &str, usize, Option<&str>, &str)]) {
        for &(plain, marked, cut, expected, case) in cases {
            assert_eq!(
                repaired(plain, &blocks(marked), cut).as_deref(),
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
        let cases: Vec<(&str, String, usize, Option<String>, &str)> = vec![
            (
                B_PLAIN_540,
                B_BLOCKS_540.into(),
                1,
                Some(B_WHOLE.into()),
                "B, a wrap after Arrange- and one split word",
            ),
            (
                B_PLAIN_600,
                B_BLOCKS_600.into(),
                2,
                Some(B_WHOLE.into()),
                "B, two split words",
            ),
            (
                B_660,
                B_WHOLE.into(),
                0,
                Some(B_WHOLE.into()),
                "B, no split word",
            ),
            (
                A_PLAIN_540,
                A_BLOCKS_540.into(),
                1,
                Some(A_WHOLE.into()),
                "A, one split word",
            ),
            (
                TWO_PLAIN_600,
                format!("{B_BLOCKS_600}{TWO_TAIL}"),
                1,
                Some(two_whole),
                "two headings and paragraphs, the cut only in the last",
            ),
            (
                MIX_PLAIN,
                MIX_BLOCKS.into(),
                0,
                Some(MIX_WHOLE.into()),
                "divs, a list, a table and br lines, bold inside a word",
            ),
            (
                "NotwithstandingIncomprehensibilities characterize bureaucraticorganizations.UncharacteristicallyНе‐пред‐ска‐зуе‐мостьЭлектрификация свер‐хестественно преобразо‐вала производственные отношени",
                "Notwithstanding\nIncomprehensibilities characterize bureaucraticorganizations.\nUncharacteristically\nНе‐пред‐ска‐зуе‐мость\nЭлектрификация свер‐хестественно преобразо‐вала производственные отношения".into(),
                2,
                Some("Notwithstanding\nIncomprehensibilities characterize bureaucraticorganizations.\nUncharacteristically\nНепредсказуемость\nЭлектрификация сверхестественно преобразовала производственные отношения".into()),
                "nested divs, table cells, a word split four times and across bold",
            ),
            (
                "ния;• автоматическая проверка соответствия бизнес-инвариантам;• создани",
                "ния;\n• автоматическая проверка соответствия бизнес-инвариантам;\n• создани".into(),
                0,
                Some("ния;\n• автоматическая проверка соответствия бизнес-инвариантам;\n• создани".into()),
                "list items, a wrap after the typed hyphen of бизнес-",
            ),
            (
                MID_PLAIN,
                MID_BLOCKS.into(),
                1,
                Some(
                    "Internationalization considerations\nExtraordinarilycomprehensive documentation for state-of-the-art accessibility.\nДостопримечательности\nВысококвалифицированные специа"
                        .into(),
                ),
                "ending inside a paragraph, a split word before the end",
            ),
            (
                MID_BOLD_PLAIN,
                MID_BLOCKS.into(),
                0,
                Some(
                    "Internationalization considerations\nExtraordinarilycomprehensive documentation for state-of-the-art accessibility.\nДостопримечательности\nВысококвалифицированные специалисты по автоматизированн"
                        .into(),
                ),
                "ending in a part after bold: nothing was cut",
            ),
        ];
        for (plain, marked, cut, expected, case) in cases {
            assert_eq!(repaired(plain, &blocks(&marked), cut), expected, "{case}");
        }
    }

    #[test]
    fn the_cut_counts_only_split_words_before_the_end() {
        let p = "Освоите построение комплексных тестов с использованием Playwright, научитесь работать с состоянием приложения, изоля‐цией баз данных и устранением нестабильных (flaky) тестов.";
        let dom = p.replace('‐', "");
        let units = |s: &str| s.encode_utf16().count();
        let leaf = "Высококвалифици‐рованные специа‐листы по ";
        for (rendered, offset, lost, case) in [
            (p, units(&dom), 1, "a whole paragraph, live"),
            (leaf, 30, 1, "inside a part, live"),
            (
                "зированному тестированию.",
                8,
                0,
                "a part with no split word, live",
            ),
            (leaf, 0, 0, "at the start"),
            (leaf, 15, 0, "right before a split"),
            (leaf, 16, 1, "right after a split"),
            (leaf, 1000, 2, "past the end"),
            ("", 5, 0, "nothing drawn"),
            ("a‐", 2, 0, "a hyphen at the end is not between letters"),
            ("a-b‐c", 4, 1, "a typed hyphen is text"),
            ("😀a‐b", 3, 0, "UTF-16 units: the emoji is two"),
            ("😀a‐b", 4, 1, "UTF-16 units, past the split"),
        ] {
            assert_eq!(cut_short(rendered, offset), lost, "{case}");
        }
    }

    #[test]
    fn a_break_goes_only_where_a_block_ends_and_the_plain_text_glues() {
        check(&[
            (
                "Принципы тестированияРазберетесь, почему.\nИзучите контракты.",
                "Принципы тестирования\nРазберетесь, почему.\nИзучите контракты.",
                0,
                Some("Принципы тестирования\nРазберетесь, почему.\nИзучите контракты."),
                "a glued heading beside a kept break",
            ),
            (
                "Title Body",
                "Title\nBody",
                0,
                None,
                "a space where a block ends",
            ),
            (
                "Name\tAge",
                "Name\nAge",
                0,
                None,
                "a tab where a block ends",
            ),
            (
                "AaBbCc",
                "Aa\nBb\n\nCc",
                0,
                Some("Aa\nBb\nCc"),
                "an empty block: one break",
            ),
            (
                "日本語テキスト",
                "日本語\nテキスト",
                0,
                Some("日本語\nテキスト"),
                "Japanese",
            ),
            (
                "Family👨\u{200D}👩\u{200D}👧 here",
                "Family\n👨👩👧 here",
                0,
                Some("Family\n👨\u{200D}👩\u{200D}👧 here"),
                "an emoji sequence kept whole",
            ),
            (
                "Принципы\u{200B}Изучите",
                "Принципы\nИзучите",
                0,
                Some("Принципы\u{200B}\nИзучите"),
                "the break after the invisible characters of the gap",
            ),
            (
                "Text",
                "\u{FFFC}\nText",
                0,
                None,
                "nothing before the first solid",
            ),
            ("Text", "Text\n\u{FFFC}", 0, None, "nothing after the last"),
            (
                "Line one\nLine two",
                "Line one\nLine two",
                0,
                None,
                "already apart",
            ),
            ("ПринципыДругой", "Принципы\nИной", 0, None, "another text"),
            (
                "Принципы",
                "Прин",
                0,
                None,
                "blocks shorter than the plain text",
            ),
            (
                "Прин",
                "Принципы\nИной",
                0,
                None,
                "a part of the first block",
            ),
            ("", "Title\nBody", 3, None, "nothing selected"),
            ("Title", "", 0, None, "no blocks"),
            (" ", "\n", 0, None, "only whitespace"),
        ]);
    }

    #[test]
    fn only_a_drawn_hyphen_between_letters_is_dropped() {
        check(&[
            ("инвариан‐ты", "инвариан‐ты", 0, Some("инварианты"), "alone"),
            (
                "Заголовок‐текст",
                "Заголовок‐текст",
                0,
                Some("Заголовоктекст"),
                "before a capital or not, drawn is drawn",
            ),
            ("‐ab", "‐ab", 0, None, "at the start"),
            ("ab‐", "ab‐", 0, None, "at the end"),
            ("a ‐ b", "a ‐ b", 0, None, "between spaces"),
            ("12‐34", "12‐34", 0, None, "between digits"),
            ("ab‐‐cd", "ab‐‐cd", 0, None, "two in a row"),
            (
                "ЗаголовокКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c.",
                "Заголовок\nКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c.",
                0,
                Some("Заголовок\nКакой-то AI-агент, E2E-тест, 2024-12-01, -5 и a - b — c."),
                "typed hyphens and dashes stay beside an inserted break",
            ),
            (
                "Arrange-Act",
                "Arrange-Act",
                0,
                None,
                "a typed hyphen at a line end",
            ),
            (
                "инвариан‐ты",
                "инварианты",
                0,
                Some("инварианты"),
                "drawn in the plain text only",
            ),
            (
                "инварианты",
                "инвариан‐ты",
                0,
                None,
                "drawn in the blocks only: nothing to change",
            ),
        ]);
    }

    #[test]
    fn the_cut_is_taken_back_from_the_last_block_only() {
        check(&[
            (
                "тестировани",
                "тестирования.",
                2,
                Some("тестирования."),
                "two",
            ),
            (
                "тестировани",
                "тестирования.",
                1,
                Some("тестирования"),
                "one",
            ),
            (
                "тестировани",
                "тестирования.",
                9,
                Some("тестирования."),
                "never past the block",
            ),
            (
                "тести",
                "тести\nНовый",
                3,
                None,
                "never into the next block",
            ),
            (
                "тести",
                "тести‐рования",
                2,
                Some("тестиро"),
                "a drawn hyphen is not counted",
            ),
            (
                "тести ",
                "тести рования",
                2,
                Some("тести ро"),
                "after the plain text's space",
            ),
        ]);
    }

    #[test]
    fn solid_characters_are_counted_without_whitespace_or_invisibles() {
        for (text, count) in [
            ("", 0),
            (" \n\t", 0),
            ("a b", 2),
            ("a\u{AD}b‐c", 4),
            ("日本", 2),
        ] {
            assert_eq!(solid_len(text), count, "{text:?}");
        }
    }
}
