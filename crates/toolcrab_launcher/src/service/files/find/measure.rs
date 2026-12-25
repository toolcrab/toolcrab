//! How much the search finds and how much of it is noise, on made-up names. The numbers are for a
//! person to compare before and after a change of the matching rules:
//! `cargo test -p toolcrab_launcher --release -- --ignored measure --nocapture`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::kind::FileKind;
use super::super::{Found, RootFilesBuilder};
use super::*;

/// Hits a user sees without scrolling.
const FIRST: usize = 5;
const RUNS: usize = 3;

const LATIN: &str = "report invoice contract photo image backup summary budget project design \
    draft final notes meeting agenda presentation slides logo banner icon header footer index \
    main config settings readme license changelog package module test tests utils helper server \
    client api database schema query table user account profile login password security network \
    system update install setup release version build script style theme template layout page \
    home about contact service product catalog price list order delivery payment receipt bank \
    statement tax salary insurance passport visa ticket booking hotel travel map route guide \
    manual book chapter paper article thesis lecture homework exam course school university \
    science math physics history music song track album video movie clip trailer screen \
    screenshot capture record audio voice sound mix cover letter resume portfolio interview job \
    offer team plan roadmap strategy marketing campaign brand email newsletter social media post \
    blog event calendar schedule task todo checklist review feedback survey result data export \
    import analysis chart graph model training sample example demo archive old new copy temp \
    cache log error debug trace metrics monitor dashboard admin panel button menu window dialog \
    form input output stream buffer parser lexer token node tree graphql react angular docker \
    kubernetes linux windows mac android phone tablet camera lens light dark red green blue \
    black white summer winter spring autumn beach mountain river city street house kitchen \
    garden family birthday wedding party holiday recipe cake soup salad coffee tea wine health \
    doctor medicine sport football running bike car engine repair the of and to for in on at by \
    with my our it is as an or no do go we so up v a i x";

const CYRILLIC: &str = "отчёт договор счёт акт накладная смета план проект презентация документ \
    письмо заявление приказ протокол справка анкета резюме паспорт виза билет бронь гостиница \
    страховка налог зарплата платёж чек оплата доставка заказ каталог товар цена список таблица \
    график расчёт бюджет анализ итог данные база клиент поставщик партнёр сотрудник отдел \
    встреча совещание задача календарь расписание расписка доверенность аренда квартира дом \
    ремонт кухня ванная мебель сад дача машина гараж дорога карта город улица река море горы \
    лес зима весна лето осень отпуск поездка путешествие фото видео музыка песня альбом фильм \
    книга глава статья реферат диплом лекция урок экзамен школа университет наука история \
    физика химия литература язык словарь перевод рецепт торт суп салат кофе чай вино здоровье \
    врач анализы лекарство спорт футбол семья дети мама папа бабушка день рождения свадьба \
    праздник новый старый первый последний общий личный важное разное черновик копия архив \
    январь февраль март апрель май июнь июль август сентябрь октябрь ноябрь декабрь звіт рахунок \
    угода кошторис лист заява наказ довідка зарплатня податок замовлення доставлення ціна \
    перелік розклад зустріч завдання відпустка подорож пісня книжка стаття навчання родина діти \
    свято аудит формат сигнал сон лот рис рок ток кот мир том бар бал пар сок нос лис мат в на \
    за по до от из к с о у и а не но то он мы со об для при без над під від та це";

/// Cyrillic words as people and programs write them in Latin letters.
const SPELLED: &str = "otchet dogovor schet akt nakladnaya smeta proekt prezentatsiya dokument \
    pismo pis'mo zayavlenie prikaz spravka rezyume strahovka nalog zarplata platezh oplata \
    dostavka zakaz tovar tsena spisok tablitsa raschet byudzhet klient zadacha arenda kvartira \
    remont kuhnya mebel dacha mashina doroga karta gorod ulitsa more leto osen otpusk poezdka \
    muzyka pesnya kniga statya lektsiya urok shkola istoriya slovar perevod retsept semya den' \
    rozhdeniya svadba prazdnik novyy staryy chernovik kopiya yanvar mart aprel may iyun iyul \
    zvit rakhunok na za po ot iz i s v dlya";

const LATIN_ENDS: &[&str] = &[
    ".pdf", ".docx", ".xlsx", ".txt", ".md", ".jpg", ".png", ".rs", ".ts", ".json", ".html",
    ".zip", "",
];
const CYRILLIC_ENDS: &[&str] = &[".pdf", ".docx", ".xlsx", ".txt", ".jpg", ".rtf", ""];
const BETWEEN: &[&str] = &[" ", " ", "_", "-", "."];

/// Queries that no name was made for: what they show is noise. Many are near a word that is there.
const NO_ANSWER: &[&str] = &[
    // Latin, one word.
    "gazebo",
    "tractor",
    "sock",
    "son",
    "lot",
    "tom",
    "zebra",
    "bear",
    "ox",
    "rust",
    "kit",
    "sox",
    "ham",
    "pottery",
    "factory",
    "gallery",
    "support",
    "notebook",
    "disc",
    "network8",
    "vaccine",
    "vodka",
    "borsc",
    "monday",
    "kayak",
    "yacht",
    "fee",
    "bee",
    "zoo",
    "www",
    "eee",
    "too",
    "off",
    "egg",
    "saab",
    "mitten",
    "comet",
    "maric",
    "stark",
    "product9",
    "pomegranate",
    "sir",
    "dot",
    "basket",
    "planet",
    "granit",
    "poetry",
    "display",
    "gostinik",
    // Latin, more words.
    "audit to do",
    "album no 3",
    "sad on a hill",
    "plan to go home",
    "tractor manual",
    "garden gazebo",
    "signal to noise",
    "format as csv",
    "audit of gazebo",
    "album to print",
    "expert on call",
    "sir to do",
    "son of zebra",
    "lot no 7",
    "rock and sock",
    "invoice 98765432",
    "passport kit",
    "camera obscura",
    "doctor on tv",
    "too good",
    "map of oz",
    "history of rust",
    "bar at sea",
    "recipe egg",
    "kvitantsiya on",
    "kvitantsiya do",
    "zagranpasport no",
    "skvorechnik v",
    "uchebnik iz rima",
    "traktor na dache",
    "besedka v sadu",
    "otchet o kitah",
    "dogovor na korovu",
    "pismo k slonu",
    // Cyrillic, one word.
    "беседка",
    "трактор",
    "зуб",
    "рак",
    "лук",
    "жук",
    "щит",
    "бег",
    "фен",
    "нло",
    "сша",
    "био",
    "ель",
    "яхта",
    "грузовик",
    "скворечник",
    "носорог",
    "подшипник",
    "шпагат",
    "кит",
    "рот",
    "топ",
    "пан",
    "бит",
    "мех",
    "вес",
    "бот",
    "ель9",
    "кон",
    "тест8",
    // Cyrillic, more words.
    "договор на корову",
    "отчёт о китах",
    "трактор на даче",
    "письмо к слону",
    "беседка в саду",
    "счёт за шпагат",
    "учебник из рима",
    "фото 98765432",
    "план для кита",
    "рак на горе",
    "лук и рис",
    "скворечник в",
    "ремонт яхты",
    "ооо носорог",
    "зуб за зуб",
    "рецепт из лука",
];

/// Queries in one script and the name in the other that they are for.
const ACROSS: &[(&str, &str)] = &[
    ("kvitantsiya", "Квитанция ЖКХ.pdf"),
    ("kvitantsiya zhkh", "Квитанция ЖКХ.pdf"),
    ("zagranpasport", "Загранпаспорт скан.jpg"),
    ("svidetelstvo", "Свидетельство о браке.pdf"),
    ("svidetelstvo brak", "Брак, свидетельство.pdf"),
    ("polis osago", "Полис ОСАГО.pdf"),
    ("instruktsiya stiralka", "Инструкция стиралка.pdf"),
    ("obyavlenie", "Объявление.docx"),
    ("hryvnia kurs", "Гривня курс.xlsx"),
    ("harkiv vokzal", "Харків вокзал.jpg"),
    ("dovirenist", "Довіреність.pdf"),
    ("uchebnik algebra", "Учебник алгебра.pdf"),
    ("prilozhenie dogovor", "Приложение договор.docx"),
    ("tovarishch", "Товарищ.txt"),
    ("yubiley", "Юбилей.jpg"),
    ("shchenok", "Щенок.jpg"),
    ("чертеж", "chertezh.dwg"),
    ("общежитие", "obshchezhitie.pdf"),
    ("инструкция", "instruktsiya.pdf"),
    ("накладная тара", "nakladnaya_tara.xlsx"),
    ("свидетельство", "svidetelstvo.pdf"),
    ("выписка егрн", "vypiska_egrn.pdf"),
    ("харків", "kharkiv-2019.jpg"),
    ("цветы", "tsvety.png"),
    ("фотография", "fotografiya.jpg"),
    // With a short word.
    ("spravka iz banka", "Справка из банка.pdf"),
    ("dogovor na arendu", "Договор на аренду.pdf"),
    ("otchet za kvartal", "Отчёт за квартал.pdf"),
    ("zayavka v zhek", "Заявка в ЖЭК.docx"),
    ("raspiska o poluchenii", "Расписка о получении.pdf"),
    ("заявка на пропуск", "zayavka_na_propusk.docx"),
    ("счет за садик", "schet-za-sadik.pdf"),
    ("doverennost ot babushki", "Доверенность от бабушки.pdf"),
    // Letters that melt together.
    ("ooo romashka", "Договор ООО Ромашка.pdf"),
    ("fio", "ФИО.xlsx"),
    ("ооо василек", "ooo_vasilek.pdf"),
    // A number right after the word.
    ("shkaf", "Шкаф1.jpg"),
    ("zabor", "Забор2.docx"),
    ("чехол", "chehol3.jpg"),
    ("klub 2024", "Клуб2 2024.pdf"),
    // A soft sign before `о`.
    ("bulyon", "Бульон.txt"),
    ("batalyon", "Батальон.jpg"),
    ("павильон", "pavilion.pdf"),
    ("syohodni", "Сьогодні.txt"),
    // An apostrophe.
    ("объяснение", "ob'yasnenie.doc"),
    ("поздравительное письмо", "pozdravitel'noe pis'mo.pdf"),
    ("ob'ekt", "Объект.pdf"),
    ("kompyuter", "Комп'ютер.jpg"),
    // Not typed to the end.
    ("vozduk", "Воздух.txt"),
    ("solovy", "Соловьёв.pdf"),
    ("informat", "Информация.txt"),
    ("skidochnay", "Скидочная.jpg"),
];

/// SplitMix64: the same names on every machine.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) % end as u64) as usize
    }

    fn one_of<'t>(&mut self, texts: &[&'t str]) -> &'t str {
        texts[self.below(texts.len())]
    }

    fn token(&mut self, letters: &str) -> String {
        let letters: Vec<char> = letters.chars().collect();
        let length = 6 + self.below(14);
        (0..length)
            .map(|_| letters[self.below(letters.len())])
            .collect()
    }

    fn phrase(&mut self, vocabularies: &[&[&str]], ends: &[&str]) -> String {
        let between = self.one_of(BETWEEN);
        let mut name = String::new();
        for number in 0..1 + self.below(4) {
            if number > 0 {
                name.push_str(between);
            }
            let vocabulary = vocabularies[self.below(vocabularies.len())];
            name.push_str(self.one_of(vocabulary));
            if self.below(12) == 0 {
                name.push_str(&(1 + self.below(20)).to_string());
            }
        }
        match self.below(4) {
            0 => name.push_str(&format!("{between}{}", 2000 + self.below(27))),
            1 => name.push_str(&format!(" ({})", 1 + self.below(30))),
            _ => {}
        }
        name + self.one_of(ends)
    }
}

/// `count` made-up names, with those of [`ACROSS`] spread among them.
fn realistic(count: usize) -> FileIndex {
    let latin: Vec<&str> = LATIN.split_whitespace().collect();
    let cyrillic: Vec<&str> = CYRILLIC.split_whitespace().collect();
    let spelled: Vec<&str> = SPELLED.split_whitespace().collect();
    let mut random = Random(1);
    let step = count / ACROSS.len();
    let names = (0..count).map(|number| {
        if number % step == step / 2
            && let Some((_, name)) = ACROSS.get(number / step)
        {
            return name.to_string();
        }
        match random.below(100) {
            0..35 => random.phrase(&[&latin], LATIN_ENDS),
            35..65 => random.phrase(&[&cyrillic], CYRILLIC_ENDS),
            65..75 => random.phrase(&[&spelled], LATIN_ENDS),
            75..80 => random.phrase(&[&latin, &cyrillic], LATIN_ENDS),
            80..90 => {
                let start =
                    random.one_of(&["IMG_", "DSC", "Screenshot ", "Снимок экрана ", "scan"]);
                format!("{start}{}.png", random.below(100_000))
            }
            90..95 => random.token("0123456789abcdef"),
            _ => random.token("0123456789abcdefghijklmnopqrstuvwxyz") + ".tmp",
        }
    });
    let mut builder = RootFilesBuilder::new("/r".into(), usize::MAX);
    builder.add(names.enumerate().map(|(number, name)| Found {
        path: format!("/r/{}/{}/{name}", number % 97, number % 20_011).into(),
        modified: Some((number * 7919 % count) as i64),
        created: None,
        size: 1,
        kind: FileKind::Other,
        is_package: false,
        cloud_only: false,
    }));
    FileIndex::default().with_part(Arc::new(builder.finish()))
}

fn pass<'a>(index: &'a FileIndex, text: &str, typos: bool) -> Vec<Hit<'a>> {
    let query = FileQuery {
        name: Query::new(text),
        folders: Query::new(""),
    };
    let search = Search {
        query: &query,
        typos,
        spans: &Spans::default(),
        only: None,
        opened: &HashSet::new(),
        keep: &|_| true,
        wanted: &|| true,
    };
    search.run(index).unwrap().hits
}

fn is_right(hits: &[Hit], name: &str) -> bool {
    let name = fold(name);
    hits.iter()
        .take(FIRST)
        .any(|hit| hit.entry.folded() == name)
}

#[test]
#[ignore = "prints numbers for a person to compare; needs --release"]
fn measure_noise_and_right_answers() {
    let index = realistic(500_000);
    let (mut strict, mut across, mut typo) = (Vec::new(), Vec::new(), Vec::new());
    let mut noisy = 0;
    for text in NO_ANSWER {
        let query = Query::new(text);
        let as_typed = |hit: &&Hit| query.words().all(|word| hit.entry.folded().contains(word));
        let hits = pass(&index, text, false);
        // One query may count for both.
        strict.extend(hits.iter().find(as_typed).map(|hit| (text, *hit)));
        let other = hits.iter().find(|hit| !as_typed(hit));
        across.extend(other.map(|hit| (text, *hit)));
        let mut is_noisy = !hits.is_empty();
        if hits.is_empty()
            && query.words().any(may_have_typo)
            && let Some(hit) = pass(&index, text, true).first()
        {
            typo.push((text, *hit));
            is_noisy = true;
        }
        noisy += usize::from(is_noisy);
    }
    println!(
        "no-answer queries: {}, with a row: {noisy}",
        NO_ANSWER.len()
    );
    for (what, shown) in [("strict", strict), ("across", across), ("typo", typo)] {
        println!("  a row by the {what} pass: {}", shown.len());
        for (text, hit) in shown {
            println!("    {text} -> {}", hit.entry.text());
        }
    }

    let missed: Vec<_> = ACROSS
        .iter()
        .filter(|(text, name)| {
            let hits = find(
                &index,
                text,
                &Spans::default(),
                None,
                &HashSet::new(),
                &|_| true,
                &|| true,
            )
            .unwrap()
            .hits;
            !is_right(&hits, name)
        })
        .collect();
    let right = ACROSS.len() - missed.len();
    println!(
        "right file in the first {FIRST}: {right} of {}",
        ACROSS.len()
    );
    for (text, name) in missed {
        println!("    missed: {text} -> {name}");
    }
}

#[test]
#[ignore = "prints numbers for a person to compare"]
fn measure_rows_lost_while_typing() {
    let mut lost = 0;
    for (text, name) in ACROSS {
        let mut builder = RootFilesBuilder::new("/r".into(), usize::MAX);
        builder.add([Found {
            path: format!("/r/{name}").into(),
            modified: None,
            created: None,
            size: 1,
            kind: FileKind::Other,
            is_package: false,
            cloud_only: false,
        }]);
        let index = FileIndex::default().with_part(Arc::new(builder.finish()));
        let mut was_found = false;
        for (end, c) in text.char_indices() {
            let typed = &text[..end + c.len_utf8()];
            let is_found = !pass(&index, typed, false).is_empty();
            if was_found && !is_found {
                lost += 1;
                println!("    {typed} loses {name}");
            }
            was_found = is_found;
        }
    }
    println!("rows lost by one more letter: {lost}");
}

#[test]
#[ignore = "prints numbers for a person to compare; needs --release"]
fn measure_time_at_a_million_names() {
    let index = realistic(1_000_000);
    let mut times: Vec<(Duration, &str)> = NO_ANSWER
        .iter()
        .copied()
        .chain(ACROSS.iter().map(|(text, _)| *text))
        .map(|text| {
            let run = |_| {
                let start = Instant::now();
                find(
                    &index,
                    text,
                    &Spans::default(),
                    None,
                    &HashSet::new(),
                    &|_| true,
                    &|| true,
                )
                .unwrap();
                start.elapsed()
            };
            // The least of a few, as other programs run at the same time.
            ((0..RUNS).map(run).min().unwrap(), text)
        })
        .collect();
    times.sort_unstable();
    let (usual, (slowest, text)) = (times[times.len() / 2].0, times[times.len() - 1]);
    println!("usual {usual:.1?}, slowest {slowest:.1?} ({text})");
}

#[test]
#[ignore = "prints numbers for a person to compare; needs --release"]
fn measure_time_without_a_word() {
    let far = |number: usize| (number * 7919 % 1_000_003) as i64 * 60;
    // The first span holds a hundredth of the files, the next the rest of the newer half.
    let spans = Spans::new(60_000_180, vec![59_400_000, 30_000_000, 0]);
    let pdf = |entry: &Entry| entry.kind() == FileKind::Pdf;
    let every = |_: &Entry| true;
    for (what, index) in [
        ("20 a folder", in_folders_of(20, |number, _| far(number))),
        (
            "one folder",
            in_folders_of(1_000_000, |number, _| far(number)),
        ),
        ("masses of 100", in_folders_of(100, |_, folder| far(folder))),
        ("one mass", in_folders_of(1_000_000, |_, _| 0)),
    ] {
        type Keep<'a> = &'a (dyn Fn(&Entry) -> bool + Sync);
        let asked: [(&str, &str, Option<Only>, Keep); 5] = [
            ("the letter a", "a", None, &every),
            (
                "the letter a in a short span",
                "a",
                Some(Only::Span(0)),
                &every,
            ),
            ("no word, a short span", "", Some(Only::Span(0)), &every),
            ("no word, a long span", "", Some(Only::Span(1)), &every),
            ("no word, one kind", "", None, &pdf),
        ];
        for (request, text, only, keep) in asked {
            let mut found = 0;
            let run = |_| {
                let (start, opened) = (Instant::now(), HashSet::new());
                let matches = find(&index, text, &spans, only.as_ref(), &opened, keep, &|| true);
                let time = start.elapsed();
                found = matches.unwrap().counts.iter().sum();
                time
            };
            let time = (0..5 * RUNS).map(run).min().unwrap();
            println!("{what}, {request}: {time:.1?} for {found} matches");
        }
    }
}

/// A million names in folders of `size` files; `date` gives the time of a file by its number and
/// that of its folder.
fn in_folders_of(size: usize, date: impl Fn(usize, usize) -> i64) -> FileIndex {
    let latin: Vec<&str> = LATIN.split_whitespace().collect();
    let mut random = Random(2);
    let mut builder = RootFilesBuilder::new("/r".into(), usize::MAX);
    builder.add((0..1_000_000).map(|number| {
        let folder = number / size;
        let name = random.phrase(&[&latin], LATIN_ENDS);
        Found {
            kind: FileKind::of_file(Path::new(&name)),
            path: format!("/r/{folder}/{number} {name}").into(),
            modified: Some(date(number, folder)),
            created: None,
            size: 1,
            is_package: false,
            cloud_only: false,
        }
    }));
    FileIndex::default().with_part(Arc::new(builder.finish()))
}

#[test]
#[ignore = "prints numbers for a person to compare; needs --release"]
fn measure_time_of_one_letter() {
    let far = |number: usize| (number * 7919 % 1_000_003) as i64 * 60;
    for (what, index) in [
        ("20 a folder", in_folders_of(20, |number, _| far(number))),
        (
            "one folder",
            in_folders_of(1_000_000, |number, _| far(number)),
        ),
        ("masses of 100", in_folders_of(100, |_, folder| far(folder))),
        (
            "masses of 1000",
            in_folders_of(1000, |_, folder| far(folder)),
        ),
        ("one mass", in_folders_of(1_000_000, |_, _| 0)),
    ] {
        for text in ["b", "a"] {
            let mut count = 0;
            let run = |_| {
                let start = Instant::now();
                let (spans, opened) = (Spans::default(), HashSet::new());
                let found = find(&index, text, &spans, None, &opened, &|_| true, &|| true);
                let time = start.elapsed();
                count = found.unwrap().counts[0];
                time
            };
            let time = (0..5 * RUNS).map(run).min().unwrap();
            println!("{what}, {text}: {time:.1?} for {count} matches");
        }
    }
}
