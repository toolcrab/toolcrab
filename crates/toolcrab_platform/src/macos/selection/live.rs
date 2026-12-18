//! Live check of web selections read through the real entry ([`MacSelection::read_in`], which
//! [`SelectionSource::read`] runs on the system-wide element), asked of a Chrome this test starts
//! with its own profile and of no other process. Opt-in: with the Accessibility permission granted
//! to the terminal, run
//! `TOOLCRAB_LIVE_CHROME=1 cargo test -p toolcrab_platform --lib live -- --ignored --nocapture`
//! (`TOOLCRAB_CHROME` names another Chrome binary). It serves `fixtures/` on 127.0.0.1; each page
//! selects its range on load from the URL hash (`select.js`), so no debugging port is opened, and
//! the tree is switched on as the copy-on-select watch does it (`AXEnhancedUserInterface`). Each
//! selection is also read as that watch reads it from the text under the pointer, at both its ends.
//! Every read's blocks keep their bounds, and their kinds and list markers are the case's where it
//! names them. Last, it weighs what kinds and markers cost on a long selection (`long.html`).
//! First the flag is left to a hold (`SelectionSource::hold`), as read aloud takes it: in one test,
//! as this process's `NSWorkspace` tells the app in front only once without a main run loop.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use super::*;
use crate::BlockKind::{Heading, ListItem, Text};

const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
/// How long a page may take to load, select and show its tree.
const LOAD_WAIT: Duration = Duration::from_secs(20);
/// Wide enough for the fixture's narrow column, which Chrome hyphenates.
const WINDOW_WIDTH: u32 = 900;

/// Serves the fixtures on 127.0.0.1; each request for `/ready…` is told on the channel instead.
fn serve() -> (u16, Receiver<String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/macos/selection/fixtures");
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("its address").port();
    let (ready, told) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let path = line.split(' ').nth(1).unwrap_or("/").to_owned();
            let path = path.split('?').next().unwrap_or("/");
            let mut stream = &stream;
            if path.starts_with("/ready") {
                let _ = ready.send(path.to_owned());
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                continue;
            }
            let kind = if path.ends_with(".js") {
                "text/javascript"
            } else {
                "text/html; charset=utf-8"
            };
            let name = path.trim_start_matches('/');
            let body = (!name.contains(['/', '\\']))
                .then(|| std::fs::read(root.join(name)).ok())
                .flatten();
            let reply = match body {
                Some(body) => [
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes(),
                    body,
                ]
                .concat(),
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            };
            let _ = stream.write_all(&reply);
        }
    });
    (port, told)
}

/// A Chrome of this test's own, with its own profile; quit when dropped.
struct Chrome {
    child: Child,
    binary: String,
    profile: PathBuf,
}

impl Chrome {
    fn launch(url: &str) -> Self {
        let binary = std::env::var("TOOLCRAB_CHROME").unwrap_or_else(|_| CHROME.into());
        let profile =
            std::env::temp_dir().join(format!("toolcrab-live-chrome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        let child = Command::new(&binary)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
            ])
            .arg(format!("--window-size={WINDOW_WIDTH},900"))
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Chrome starts");
        Self {
            child,
            binary,
            profile,
        }
    }

    fn pid(&self) -> i32 {
        i32::try_from(self.child.id()).expect("a pid")
    }

    /// This Chrome's application element, after checking it is still this test's process.
    fn app(&mut self) -> Owned {
        assert!(
            self.child.try_wait().expect("Chrome's state").is_none(),
            "Chrome quit"
        );
        let app = ax::application(self.pid()).expect("Chrome's element");
        assert_eq!(ax::pid(&app), Some(self.pid()), "asked another process");
        app
    }

    /// Opens `url` in a new tab of this Chrome, which takes the focus.
    fn open(&self, url: &str) {
        Command::new(&self.binary)
            .arg(format!("--user-data-dir={}", self.profile.display()))
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("Chrome takes the page");
    }

    /// The selection as the real entry reads it, asked of this Chrome only.
    fn read(&mut self) -> Option<SelectionRead> {
        let app = self.app();
        match MacSelection::default().read_in(&app, SelectionEnd::default()) {
            Ok(Some(Selected::Text(read))) => Some(read),
            _ => None,
        }
    }

    /// The selection as the copy-on-select watch reads it from the element under the pointer
    /// ([`selection_in`]), with the text leaf at each end of the selection under it, in order.
    fn read_under_ends(&mut self) -> Vec<Option<SelectionRead>> {
        let Some(focused) = ax::element_attribute(&self.app(), ns_string!("AXFocusedUIElement"))
        else {
            return vec![None, None];
        };
        assert_eq!(ax::pid(&focused), Some(self.pid()), "asked another process");
        let Some((anchor, focus)) =
            ax::attribute(&focused, ns_string!("AXSelectedTextMarkerRange"))
                .and_then(|range| ax::marker_ends(&range))
        else {
            return vec![None, None];
        };
        let (start, end) = ax::in_order(&focused, &anchor, &focus).unwrap_or((anchor, focus));
        [start, end]
            .iter()
            .map(|marker| {
                let leaf =
                    ax::parameterized(&focused, ns_string!("AXUIElementForTextMarker"), marker)?
                        .element()?;
                assert_eq!(ax::pid(&leaf), Some(self.pid()), "asked another process");
                match selection_in(&leaf, MAX_PARENTS, Instant::now() + READ_BUDGET) {
                    Found::Text(read, _) => Some(read),
                    _ => None,
                }
            })
            .collect()
    }

    /// Where the selection's start lies in its text leaf, as UTF-16 units: the offset, and the
    /// length of the leaf's page text and of its drawn text as Chrome reports it.
    fn start_in_leaf(&mut self) -> Option<(usize, usize, usize)> {
        let focused = ax::element_attribute(&self.app(), ns_string!("AXFocusedUIElement"))?;
        assert_eq!(ax::pid(&focused), Some(self.pid()), "asked another process");
        let range = ax::attribute(&focused, ns_string!("AXSelectedTextMarkerRange"))?;
        let (anchor, focus) = ax::marker_ends(&range)?;
        let (start, _) = ax::in_order(&focused, &anchor, &focus).unwrap_or((anchor, focus));
        let leaf = leaf_at(&focused, &start, Instant::now() + READ_BUDGET)?;
        let units = |text: &str| text.encode_utf16().count();
        Some((leaf.offset, units(&leaf.page), units(&leaf.rendered)))
    }

    /// The selection's text exactly as this Chrome gives it, unrepaired.
    fn raw(&mut self) -> Option<String> {
        let focused = ax::element_attribute(&self.app(), ns_string!("AXFocusedUIElement"))?;
        assert_eq!(ax::pid(&focused), Some(self.pid()), "asked another process");
        ax::string_attribute(&focused, ns_string!("AXSelectedText"))
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        // SAFETY: signals only the process this test started.
        unsafe { libc::kill(self.pid(), libc::SIGTERM) };
        let quit = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < quit {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}

/// A selection of the fixture page and the text it reads as.
struct Case {
    name: &'static str,
    from: &'static str,
    to: &'static str,
    /// Made from its end to its start, as a drag upwards does.
    back: bool,
    /// Starting at the end of `from` instead of at its start.
    after: bool,
    expected: String,
    /// The kinds of its blocks (`SelectionRead::blocks`), in order.
    kinds: &'static [BlockKind],
    /// The list marker lengths of its blocks (`TextBlock::marker`), in order.
    markers: &'static [usize],
}

/// The page's first block.
const HEADING: &str = "Как устроен домашний огород";
const PARAGRAPH: &str = "Расскажем, почему огород начинают с плана участка, а не с покупки \
                         семян. Сравним грядки, теплицы, компостные ящики и капельный полив, \
                         которые помогают спокойно выращивать урожай.";
const THREE_BLOCKS: &str = "Wi-Fi-датчики как помощники садовода\nНаучитесь ставить датчики, \
                            которые сообщают о влажности почвы через Wi-Fi-шлюз. Разберём схему \
                            Plug-and-Play, протокол Zigbee, работу с реле, клапанами и таймерами, \
                            а также научитесь собирать систему, удобную для ежедневного полива.\n\
                            Осенняя и весенняя посадка";
/// Chrome gives the list markers it draws as selected text.
const TOOLS: &str = "Инструменты садовода\n• надёжная лопата;\n• острый секатор.";
const SEASON: &str = "План на сезон\n1. Вскопать грядки.\n◦ Убрать сорняки.\n2. Посеять морковь.";
/// A quote, the cells of a table and a paragraph.
const NOTES_END: &str = "Терпение растит больше, чем удобрение.\nСвёкла\nМай\nКонец заметок.";

fn cases() -> Vec<Case> {
    let case = |name, from, to, back, expected: &str| Case {
        name,
        from,
        to,
        back,
        after: false,
        expected: expected.to_owned(),
        kinds: &[],
        markers: &[],
    };
    let kinds = |kinds, case| Case { kinds, ..case };
    let markers = |markers, case| Case { markers, ..case };
    let whole = format!("{HEADING}\n{PARAGRAPH}");
    let from_middle = &PARAGRAPH[PARAGRAPH.find("почему").expect("in the paragraph")..];
    let page = [
        &whole,
        THREE_BLOCKS,
        "Освоите обрезку деревьев и кустарников, научитесь работать с перегноем, мульчированием \
         почвы и защитой нежных (exotic) растений от заморозков.",
        TOOLS,
        "Метеостанция измеряет температуру воздуха, атмосферное давление и относительную \
         влажность, а записанные наблюдения помогают планировать полив.",
        "Под конец соберём простую метеостанцию и научимся читать её показания без спешки.",
        SEASON,
        NOTES_END,
    ]
    .join("\n");
    vec![
        kinds(
            &[Heading, Text],
            case(
                "heading and paragraph, cold first read",
                "Как устроен",
                "урожай.",
                false,
                &whole,
            ),
        ),
        kinds(
            &[Heading, Text],
            case(
                "heading and paragraph selected upwards",
                "Как устроен",
                "урожай.",
                true,
                &whole,
            ),
        ),
        kinds(
            &[Text],
            case(
                "from the middle of a paragraph",
                "почему огород",
                "урожай.",
                false,
                from_middle,
            ),
        ),
        kinds(
            &[Text],
            case(
                "upwards from the middle of a paragraph",
                "почему огород",
                "урожай.",
                true,
                from_middle,
            ),
        ),
        kinds(
            &[Heading, Text],
            case(
                "from the middle of the page's first block",
                "устроен",
                "урожай.",
                false,
                &whole[whole.find("устроен").expect("in the heading")..],
            ),
        ),
        kinds(
            &[Heading, Text],
            case(
                "ending in the middle of a paragraph",
                "Как устроен",
                "компостные",
                false,
                &whole[..whole.find(" ящики").expect("in the paragraph")],
            ),
        ),
        kinds(
            &[Text],
            case(
                "inside one paragraph",
                "почему",
                "участка",
                false,
                "почему огород начинают с плана участка",
            ),
        ),
        kinds(
            &[Heading, Text, Heading],
            case(
                "three blocks",
                "Wi-Fi-датчики",
                "посадка",
                false,
                THREE_BLOCKS,
            ),
        ),
        markers(
            &[0, 3, 4, 3],
            kinds(
                &[Heading, ListItem, ListItem, ListItem],
                case(
                    "a numbered list with a nested item",
                    "План на сезон",
                    "морковь.",
                    false,
                    SEASON,
                ),
            ),
        ),
        kinds(
            &[Text, Text, Text, Text],
            case(
                "a quote, a table and a paragraph",
                "Терпение",
                "заметок.",
                false,
                NOTES_END,
            ),
        ),
        kinds(
            &[
                Heading, Text, Heading, Text, Heading, Text, Heading, ListItem, ListItem, Text,
                Text, Heading, ListItem, ListItem, ListItem, Text, Text, Text, Text,
            ],
            case("the whole page", "Как устроен", "заметок.", false, &page),
        ),
        case(
            "from mid-word after one drawn hyphen",
            "лана участка",
            "семян",
            false,
            "лана участка, а не с покупки семян",
        ),
        case(
            "from mid-word after two drawn hyphens",
            "еплицы",
            "полив",
            false,
            "еплицы, компостные ящики и капельный полив",
        ),
        case(
            "upwards from mid-word after two drawn hyphens",
            "еплицы",
            "полив",
            true,
            "еплицы, компостные ящики и капельный полив",
        ),
        case(
            "from the second half of a split word",
            "ки и капельный",
            "урожай.",
            false,
            "ки и капельный полив, которые помогают спокойно выращивать урожай.",
        ),
        case(
            "from mid-word in a bold leaf after drawn hyphens",
            "тмосферное",
            "давление",
            false,
            "тмосферное давление",
        ),
        case(
            "from mid-word in the leaf after a bold one",
            "тносительную",
            "полив.",
            false,
            "тносительную влажность, а записанные наблюдения помогают планировать полив.",
        ),
        case(
            "from mid-word after a drawn hyphen in the leaf after a bold one",
            "ую влажность",
            "полив.",
            false,
            "ую влажность, а записанные наблюдения помогают планировать полив.",
        ),
        case(
            "the first leaf of a paragraph with a bold one",
            "Метеостанция",
            "воздуха,",
            false,
            "Метеостанция измеряет температуру воздуха,",
        ),
        case(
            "from the first half of a split word",
            "щики и",
            "капельный",
            false,
            "щики и капельный",
        ),
        // Chrome gives "к", all of it before the word, as the selection after three drawn hyphens.
        case(
            "a word shorter than the drawn hyphens before it",
            "и капель",
            "и",
            false,
            "и",
        ),
        // Chrome gives "‐ки ": what is left past the part before it is a space.
        case(
            "starting with a space after drawn hyphens",
            " и к",
            "к",
            false,
            " и к",
        ),
        markers(
            &[0, 4, 4],
            kinds(
                &[Heading, ListItem, ListItem],
                case(
                    "heading and list",
                    "Инструменты",
                    "острый секатор.",
                    false,
                    TOOLS,
                ),
            ),
        ),
        // From the end of a paragraph with drawn hyphens into the next block.
        Case {
            after: true,
            kinds: &[Heading],
            ..case(
                "from the end of a paragraph into the next block",
                "урожай.",
                "датчики",
                false,
                "Wi-Fi-датчики",
            )
        },
        kinds(
            &[Text, Heading],
            case(
                "from the word part after a paragraph's last drawn hyphen into the next block",
                "ивать урожай.",
                "датчики",
                false,
                "ивать урожай.\nWi-Fi-датчики",
            ),
        ),
        case(
            "from past the drawn text Chrome reports into the next block",
            "жай.",
            "датчики",
            false,
            "жай.\nWi-Fi-датчики",
        ),
        markers(
            &[0, 4, 4],
            kinds(
                &[Heading, ListItem, ListItem],
                case(
                    "a bulleted list whose item starts with an initial",
                    "Garden notes",
                    "Rake the beds.",
                    false,
                    "Garden notes\n• A. Smith said hello.\n• Rake the beds.",
                ),
            ),
        ),
        markers(
            &[0, 4],
            kinds(
                &[ListItem, ListItem],
                case(
                    "from an item's text past its bullet",
                    "A. Smith",
                    "Rake the beds.",
                    false,
                    "A. Smith said hello.\n• Rake the beds.",
                ),
            ),
        ),
        markers(
            &[0, 3, 3],
            kinds(
                &[ListItem, ListItem, ListItem],
                case(
                    "a numbered item starting with a sign",
                    "Rake the beds.",
                    "Water the roses.",
                    false,
                    "Rake the beds.\n1. + 5 points for weeding.\n2. Water the roses.",
                ),
            ),
        ),
        markers(
            &[0, 0, 0],
            kinds(
                &[ListItem, ListItem, Text],
                case(
                    "an item of a list with no markers",
                    "Water the roses.",
                    "The end.",
                    false,
                    "Water the roses.\nJ. Brown planted beans.\nThe end.",
                ),
            ),
        ),
        markers(
            &[0, 3, 3],
            case(
                "items whose words start as their marker does",
                "The end.",
                "Beans.",
                false,
                "The end.\nA. A. Ames sowed peas.\nB. Beans.",
            ),
        ),
        markers(
            &[0, 3],
            kinds(
                &[ListItem, ListItem],
                case(
                    "from an item's words that read as its marker",
                    "A. Ames",
                    "Beans.",
                    false,
                    "A. Ames sowed peas.\nB. Beans.",
                ),
            ),
        ),
    ]
}

fn hash(case: &Case, ready: &str) -> String {
    let encoded = |text: &str| {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    format!(
        "#from={}&to={}&ready={ready}{}{}",
        encoded(case.from),
        encoded(case.to),
        if case.back { "&back=1" } else { "" },
        if case.after { "&after=1" } else { "" }
    )
}

fn wait_ready(told: &Receiver<String>, id: &str) {
    let until = Instant::now() + LOAD_WAIT;
    while told
        .recv_timeout(until.saturating_duration_since(Instant::now()))
        .unwrap_or_else(|_| panic!("page {id} did not select in time"))
        != id
    {}
}

#[test]
#[ignore = "starts Chrome: TOOLCRAB_LIVE_CHROME=1, see the module doc"]
fn web_selections_are_read_repaired_through_the_real_entry() {
    if std::env::var_os("TOOLCRAB_LIVE_CHROME").is_none() {
        return;
    }
    let (port, told) = serve();
    let url = |case: &Case, ready: &str| {
        format!("http://127.0.0.1:{port}/article.html{}", hash(case, ready))
    };
    let cases = cases();
    let mut chrome = Chrome::launch(&url(&cases[0], "/ready-0"));
    wait_ready(&told, "/ready-0");
    a_hold_alone_makes_the_selection_readable_and_lets_go(&mut chrome, &cases[0]);
    let app = chrome.app();
    ax::set_flag(&app, TreeFlag::Enhanced.name(), true);
    let mut failed = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        if index > 0 {
            let ready = format!("/ready-{index}");
            chrome.open(&url(case, &ready));
            wait_ready(&told, &ready);
        }
        // Every read, from the first one at a cold tree on, is nothing yet or the repaired text.
        let until = Instant::now() + LOAD_WAIT;
        let read = loop {
            let read = chrome.read();
            if read.is_some() || Instant::now() >= until {
                break read;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let raw = chrome.raw().unwrap_or_default();
        eprintln!("{}: raw {raw:?}\n  read {read:?}", case.name);
        eprintln!(
            "  start (offset, page, drawn units) {:?}",
            chrome.start_in_leaf()
        );
        if index == 0 {
            assert!(
                raw.contains('\u{2010}') && !raw.ends_with('.'),
                "the page no longer shows a drawn hyphen and a cut tail: {raw:?}"
            );
        }
        let under = chrome.read_under_ends();
        eprintln!("  under its start and end {under:?}");
        if std::iter::once(&read)
            .chain(&under)
            .any(|read| !read.as_ref().is_some_and(|read| reads_as(read, case)))
        {
            failed.push(case.name);
        }
    }
    assert!(failed.is_empty(), "not repaired: {failed:?}");
    what_kinds_and_markers_cost_on_a_long_selection(&mut chrome, port, &told);
}

/// How many reads of the long page each way the cost is the median of.
const COST_READS: usize = 30;

/// On `long.html`, a selection of many blocks a few `div`s deep: the median time of a read through
/// the real entry with kinds and markers asked and without, read in turns. Both read the same text
/// and the same block ends.
fn what_kinds_and_markers_cost_on_a_long_selection(
    chrome: &mut Chrome,
    port: u16,
    told: &Receiver<String>,
) {
    let case = Case {
        name: "a long page",
        from: "Opening line",
        to: "Closing line of the long page.",
        back: false,
        after: false,
        expected: String::new(),
        kinds: &[],
        markers: &[],
    };
    chrome.open(&format!(
        "http://127.0.0.1:{port}/long.html{}",
        hash(&case, "/ready-long")
    ));
    wait_ready(told, "/ready-long");
    let until = Instant::now() + LOAD_WAIT;
    let first = loop {
        match chrome.read() {
            Some(read) if read.text.ends_with("Closing line of the long page.") => break read,
            _ if Instant::now() >= until => panic!("the long page was not read"),
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let count = |kind| {
        first
            .blocks
            .iter()
            .filter(|block| block.kind == kind)
            .count()
    };
    assert!(
        first.blocks.len() >= 80 && count(ListItem) >= 50 && count(Text) >= 30,
        "blocks of the long page: {:?}",
        first.blocks
    );
    assert!(
        (first.blocks.iter())
            .filter(|block| block.kind == ListItem)
            .all(|block| block.marker > 0),
        "every item of the long page has its marker: {:?}",
        first.blocks
    );
    let mut times = [Vec::new(), Vec::new()];
    for _ in 0..COST_READS {
        for (off, times) in times.iter_mut().enumerate() {
            SHAPES_OFF.store(off == 1, std::sync::atomic::Ordering::Relaxed);
            let began = Instant::now();
            let read = chrome.read();
            times.push(began.elapsed());
            let read = read.expect("the long page reads again");
            assert_eq!(read.text, first.text);
            let ends = |read: &SelectionRead| -> Vec<usize> {
                read.blocks.iter().map(|block| block.end).collect()
            };
            assert_eq!(ends(&read), ends(&first));
        }
    }
    SHAPES_OFF.store(false, std::sync::atomic::Ordering::Relaxed);
    let [on, off] = times.map(|mut times| {
        times.sort();
        times[times.len() / 2]
    });
    eprintln!(
        "a long page of {} blocks, median of {COST_READS} reads: kinds and markers {on:?}, \
         without {off:?}, added {:?}",
        first.blocks.len(),
        on.saturating_sub(off)
    );
}

/// Whether `read` is `case`'s text, its blocks keep their bounds, each marker lies within its
/// block and, where `case` names kinds and markers, they are its blocks'.
fn reads_as(read: &SelectionRead, case: &Case) -> bool {
    let ends: Vec<usize> = read.blocks.iter().map(|block| block.end).collect();
    let bounded = ends.is_empty()
        || (ends.windows(2).all(|pair| pair[0] < pair[1])
            && ends.iter().all(|&end| read.text.is_char_boundary(end))
            && ends.last() == Some(&read.text.len()));
    let mut start = 0;
    let marked = read.blocks.iter().all(|block| {
        let text = read.text.get(start..block.end).unwrap_or_default();
        start = block.end;
        block.marker <= text.len() && text.is_char_boundary(block.marker)
    });
    let kinds: Vec<BlockKind> = read.blocks.iter().map(|block| block.kind).collect();
    let markers: Vec<usize> = read.blocks.iter().map(|block| block.marker).collect();
    read.text == case.expected
        && bounded
        && marked
        && (case.kinds.is_empty() || kinds == case.kinds)
        && (case.markers.is_empty() || markers == case.markers)
}

/// Whether `flag` is on in `app`.
fn flag_on(app: &Owned, flag: TreeFlag) -> bool {
    ax::attribute(app, flag.name()).is_some_and(|on| ax::is_true(&on))
}

/// With `chrome`, which shows `case` selected, in front and its flag off: a hold switches the
/// flag on, the real entry then reads the repaired text, and the flag is off again without it.
fn a_hold_alone_makes_the_selection_readable_and_lets_go(chrome: &mut Chrome, case: &Case) {
    let until = Instant::now() + LOAD_WAIT;
    while frontmost().map(|(pid, _)| pid) != Some(chrome.pid()) {
        assert!(
            Instant::now() < until,
            "the test's Chrome never came to the front"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let app = chrome.app();
    assert!(
        !flag_on(&app, TreeFlag::Enhanced),
        "a fresh Chrome has its flag off"
    );

    let hold = MacSelection::default().hold();
    let read = loop {
        let read = chrome.read();
        if read.is_some() || Instant::now() >= until {
            break read;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        read.as_ref().is_some_and(|read| reads_as(read, case)),
        "read through the hold: {read:?}"
    );
    let asked: Vec<i32> = lock(&TREES).asked.iter().copied().collect();
    assert_eq!(
        asked,
        vec![chrome.pid()],
        "the hold asked the test's Chrome only"
    );
    assert!(
        flag_on(&app, TreeFlag::Enhanced),
        "the hold switched the flag on"
    );

    drop(hold);
    finish_tree_work(LOAD_WAIT);
    assert!(
        !flag_on(&chrome.app(), TreeFlag::Enhanced),
        "off again with the hold"
    );
}
