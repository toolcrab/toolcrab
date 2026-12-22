//! Which app a process belongs to, and the installed apps, from desktop entries (the XDG Desktop
//! Entry spec) and procfs. Plain Rust, so it builds and is tested on every OS. A process names
//! its app, strongest first, by its Flatpak sandbox, its systemd scope or service, the
//! `GIO_LAUNCHED_DESKTOP_FILE` GLib gave it, then its executable; an app it cannot name is
//! absent, never guessed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::procfs::{self, PF_KTHREAD, ProcFs};
use crate::{AppGroup, AppId, AppIdKind, AppInfo, Pid};

/// How many processes `owning_app` asks, the process itself and its parents.
pub const MAX_DEPTH: usize = 6;
/// The subdirectory levels below an `applications` folder that are scanned.
const MAX_SUBDIRS: usize = 4;
/// Programs that run another program, so their executable names no app.
const LAUNCHERS: &[&str] = &[
    "sh",
    "bash",
    "dash",
    "zsh",
    "fish",
    "ksh",
    "env",
    "flatpak",
    "snap",
    "sudo",
    "pkexec",
    "perl",
    "ruby",
    "node",
    "java",
    "mono",
    "wine",
    "gjs",
    "xdg-open",
    "gtk-launch",
];

/// One `key=value` line of an INI-style file, with its group and the raw value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IniLine<'a> {
    pub group: &'a str,
    pub key: &'a str,
    pub value: &'a str,
}

/// The `key=value` lines of a desktop-entry-style file under their `[group]`; comments, blank
/// lines, lines before any group and lines without `=` are left out. Spaces around the key
/// and the value are dropped.
pub fn ini(text: &str) -> Vec<IniLine<'_>> {
    let mut group = None;
    let mut lines = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            group = Some(name);
            continue;
        }
        let (Some(group), Some((key, value))) = (group, line.split_once('=')) else {
            continue;
        };
        lines.push(IniLine {
            group,
            key: key.trim(),
            value: value.trim(),
        });
    }
    lines
}

/// The value of `key` in `[group]` (its first occurrence).
pub fn ini_value<'a>(lines: &[IniLine<'a>], group: &str, key: &str) -> Option<&'a str> {
    lines
        .iter()
        .find(|line| line.group == group && line.key == key)
        .map(|line| line.value)
}

/// A string value with its escapes `\s`, `\n`, `\t`, `\r` and `\\` read; another escape stays.
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The items of a `;`-separated list value (a `;` in an item is written `\;`), their escapes
/// read; blank items, such as the one after a trailing `;`, are left out.
pub fn list(value: &str) -> Vec<String> {
    let mut items = vec![String::new()];
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        let item = items.last_mut().expect("never empty");
        match c {
            ';' => items.push(String::new()),
            '\\' => match chars.next() {
                Some(';') => item.push(';'),
                escaped => {
                    item.push('\\');
                    item.extend(escaped);
                }
            },
            c => item.push(c),
        }
    }
    items
        .iter()
        .map(|item| unescape(item))
        .filter(|item| !item.trim().is_empty())
        .collect()
}

/// A locale as POSIX names it, `lang_COUNTRY.ENCODING@MODIFIER` (the encoding is dropped).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locale {
    pub lang: String,
    pub country: Option<String>,
    pub modifier: Option<String>,
}

impl Locale {
    pub fn parse(text: &str) -> Self {
        let (rest, modifier) = match text.split_once('@') {
            Some((rest, modifier)) => (rest, Some(modifier.to_owned())),
            None => (text, None),
        };
        let rest = rest.split('.').next().unwrap_or_default();
        let (lang, country) = match rest.split_once('_') {
            Some((lang, country)) => (lang, Some(country.to_owned())),
            None => (rest, None),
        };
        Self {
            lang: lang.to_owned(),
            country,
            modifier: modifier.filter(|modifier| !modifier.is_empty()),
        }
    }

    /// The messages locale of `env`: the first set of `LC_ALL`, `LC_MESSAGES` and `LANG`.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|name| env(name).filter(|value| !value.is_empty()))
            .map_or_else(Self::default, |value| Self::parse(&value))
    }

    /// How well a `Key[locale]` suits this locale, 0 best (the spec's order
    /// `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`, `lang`); `None` when not at all.
    fn rank(&self, key_locale: &str) -> Option<usize> {
        if self.lang.is_empty() {
            return None;
        }
        let key = Self::parse(key_locale);
        let candidates = [
            (self.country.as_ref(), self.modifier.as_ref()),
            (self.country.as_ref(), None),
            (None, self.modifier.as_ref()),
            (None, None),
        ];
        candidates
            .iter()
            .enumerate()
            .filter(|(index, (country, modifier))| match index {
                0 => country.is_some() && modifier.is_some(),
                1 => country.is_some(),
                2 => modifier.is_some(),
                _ => true,
            })
            .find(|(_, (country, modifier))| {
                key.lang == self.lang
                    && key.country.as_ref() == *country
                    && key.modifier.as_ref() == *modifier
            })
            .map(|(index, _)| index)
    }
}

/// An application's desktop entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The desktop file id without `.desktop`, e.g. `org.gnome.Terminal`.
    pub id: String,
    /// `Name`, localized.
    pub name: String,
    /// The other names it may be found by: the unlocalized `Name`, then `GenericName` and each
    /// of `Keywords`, localized. May repeat `name` or each other.
    pub keywords: Vec<String>,
    pub icon: Option<String>,
    /// `Exec` split into arguments, field codes removed; empty when it is missing or malformed.
    pub exec: Vec<String>,
    pub try_exec: Option<String>,
    pub wm_class: Option<String>,
    pub no_display: bool,
    /// `OnlyShowIn`: the only desktops that list it; empty for no such limit.
    pub only_show_in: Vec<String>,
    /// `NotShowIn`: the desktops that do not list it.
    pub not_show_in: Vec<String>,
    /// `Terminal`: it runs in a terminal window.
    pub terminal: bool,
}

/// The application `text` describes as `id`; `None` for a hidden entry, another type, or one
/// without a name.
pub fn parse_entry(id: &str, text: &str, locale: &Locale) -> Option<DesktopEntry> {
    let lines: Vec<_> = ini(text)
        .into_iter()
        .filter(|line| line.group == "Desktop Entry")
        .collect();
    let raw = |key: &str| ini_value(&lines, "Desktop Entry", key);
    let value = |key: &str| raw(key).map(unescape);
    let flag = |key: &str| value(key).as_deref() == Some("true");
    if value("Type").as_deref() != Some("Application") || flag("Hidden") {
        return None;
    }
    let localized = |key: &str| {
        lines
            .iter()
            .filter_map(|line| {
                let suffix = line.key.strip_prefix(key)?;
                let locale_name = suffix.strip_prefix('[')?.strip_suffix(']')?;
                Some((locale.rank(locale_name)?, line.value))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, value)| value)
            .or_else(|| raw(key))
    };
    let items = |value: Option<&str>| value.map(list).unwrap_or_default();
    let name = localized("Name")
        .map(unescape)
        .filter(|name| !name.trim().is_empty())?;
    let keywords = value("Name")
        .into_iter()
        .chain(localized("GenericName").map(unescape))
        .chain(items(localized("Keywords")))
        .collect();
    Some(DesktopEntry {
        id: id.to_owned(),
        name,
        keywords,
        icon: value("Icon").filter(|icon| !icon.is_empty()),
        exec: value("Exec")
            .and_then(|exec| exec_args(&exec))
            .unwrap_or_default(),
        try_exec: value("TryExec").filter(|program| !program.is_empty()),
        wm_class: value("StartupWMClass").filter(|class| !class.is_empty()),
        no_display: flag("NoDisplay"),
        only_show_in: items(raw("OnlyShowIn")),
        not_show_in: items(raw("NotShowIn")),
        terminal: flag("Terminal"),
    })
}

/// `Exec` (its string escapes already read) split by the spec's quoting rules, with the field
/// codes (`%f`, `%U`, `%i` …) removed and `%%` read as `%`; `None` for an unclosed quote.
pub fn exec_args(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut chars = exec.chars().peekable();
    loop {
        while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        let Some(&first) = chars.peek() else {
            return Some(args);
        };
        let mut arg = String::new();
        let mut had_code = false;
        if first == '"' {
            chars.next();
            loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.peek() {
                        Some('"' | '`' | '$' | '\\') => arg.push(chars.next()?),
                        _ => arg.push('\\'),
                    },
                    c => arg.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| *c != ' ' && *c != '\t') {
                if c != '%' {
                    arg.push(c);
                    continue;
                }
                match chars.next() {
                    Some('%') => arg.push('%'),
                    Some(_) => had_code = true,
                    None => arg.push('%'),
                }
            }
        }
        if !(had_code && arg.is_empty()) {
            args.push(arg);
        }
    }
}

/// The program that `Exec` runs, past an `env VAR=value` prefix; `None` for a launcher that runs
/// another program (a shell, an interpreter, `flatpak` …) or an `env` with options.
pub fn exec_program(args: &[String]) -> Option<&str> {
    let mut args = args;
    if args.first().map(|program| file_name(program)) == Some("env") {
        let assignments = args[1..]
            .iter()
            .take_while(|arg| arg.contains('=') && !arg.starts_with('-'))
            .count();
        args = &args[1 + assignments..];
    }
    let program = args.first()?;
    let name = file_name(program);
    let launcher = name.is_empty()
        || name.starts_with('-')
        || name.starts_with("python")
        || LAUNCHERS.contains(&name);
    (!launcher).then_some(program.as_str())
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// A desktop file found in an `applications` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopFile {
    /// The desktop file id without `.desktop` (`kde4/a.desktop` gives `kde4-a`).
    pub id: String,
    pub path: PathBuf,
}

/// The `applications` folders, first wins: `$XDG_DATA_HOME` (default `~/.local/share`), then
/// each of `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`); relative entries are skipped.
pub fn data_dirs(env: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let home_data = crate::dirs::absolute(&env, "XDG_DATA_HOME")
        .or_else(|| crate::dirs::absolute(&env, "HOME").map(|home| home.join(".local/share")));
    let system = env("XDG_DATA_DIRS")
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in home_data.into_iter().chain(
        system
            .split(':')
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute()),
    ) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The desktop files in `applications` (each `<data dir>/applications`), in priority order with
/// every id once (the first folder with an id wins, within one the flatter file), and the
/// folders read. Unreadable folders are skipped.
pub fn scan(applications: &[PathBuf]) -> (Vec<DesktopFile>, Vec<PathBuf>) {
    let mut files: Vec<DesktopFile> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut visited = Vec::new();
    for root in applications {
        let mut found = Vec::new();
        scan_dir(root, "", 0, &mut found, &mut visited);
        found.sort_by_key(|file| (file.id.clone(), file.path.components().count()));
        files.extend(
            found
                .into_iter()
                .filter(|file| seen.insert(file.id.clone())),
        );
    }
    (files, visited)
}

fn scan_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    found: &mut Vec<DesktopFile>,
    visited: &mut Vec<PathBuf>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    visited.push(dir.to_path_buf());
    for entry in entries.filter_map(|entry| entry.ok()) {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = entry.path();
        if path.is_dir() {
            if depth < MAX_SUBDIRS {
                scan_dir(
                    &path,
                    &format!("{prefix}{name}-"),
                    depth + 1,
                    found,
                    visited,
                );
            }
        } else if let Some(stem) = name
            .strip_suffix(".desktop")
            .filter(|stem| !stem.is_empty())
        {
            found.push(DesktopFile {
                id: format!("{prefix}{stem}"),
                path,
            });
        }
    }
}

/// The installed applications, by id and by the programs they run.
#[derive(Debug, Default)]
pub struct Index {
    entries: Vec<DesktopEntry>,
    by_id: HashMap<String, usize>,
    by_file: HashMap<PathBuf, usize>,
    by_exe_path: HashMap<String, usize>,
    by_exe_name: HashMap<String, usize>,
}

impl Index {
    /// The index of `files` (as [`scan`] gives them) read through `read`. `resolve` gives a
    /// program's full canonical path (a bare name through `PATH`), `None` when it is not
    /// installed; an entry whose `TryExec` does not resolve is left out. Of entries that run
    /// the same program, the one with the fewest arguments wins (the plain launch over, say, a
    /// private window), then the earlier file; hidden (`NoDisplay`) entries are never matched by
    /// program, as they are not apps a user starts.
    pub fn build(
        files: &[DesktopFile],
        locale: &Locale,
        read: impl Fn(&Path) -> Option<Vec<u8>>,
        resolve: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let mut index = Self::default();
        for file in files {
            let Some(text) = read(&file.path) else {
                continue;
            };
            let Some(entry) = parse_entry(&file.id, &String::from_utf8_lossy(&text), locale) else {
                continue;
            };
            if entry
                .try_exec
                .as_deref()
                .is_some_and(|program| resolve(program).is_none())
            {
                continue;
            }
            let slot = index.entries.len();
            index.by_id.insert(entry.id.clone(), slot);
            index.by_file.insert(file.path.clone(), slot);
            index.entries.push(entry);
        }
        let mut by_program: Vec<usize> = (0..index.entries.len())
            .filter(|&slot| !index.entries[slot].no_display)
            .collect();
        by_program.sort_by_key(|&slot| (index.entries[slot].exec.len(), slot));
        for slot in by_program {
            let entry = &index.entries[slot];
            let programs = exec_program(&entry.exec)
                .into_iter()
                .chain(entry.try_exec.as_deref());
            for program in programs {
                // `/snap/bin/firefox` resolves to `/usr/bin/snap`, which runs every snap.
                let mut paths: Vec<String> = resolve(program)
                    .filter(|path| exec_program(std::slice::from_ref(path)).is_some())
                    .into_iter()
                    .collect();
                if program.starts_with('/') {
                    paths.push(program.to_owned());
                }
                for path in paths {
                    index.by_exe_path.entry(path).or_insert(slot);
                }
                index
                    .by_exe_name
                    .entry(file_name(program).to_owned())
                    .or_insert(slot);
            }
        }
        index
    }

    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.by_id.get(id).map(|&slot| &self.entries[slot])
    }

    /// The entry an app identity names (an `application.id`, a portal app id, a program or
    /// an app name): its id, with or without `.desktop`, else the first entry whose id differs
    /// only in letter case.
    pub fn find(&self, identity: &str) -> Option<&DesktopEntry> {
        let identity = identity.trim();
        let id = identity.strip_suffix(".desktop").unwrap_or(identity);
        if id.is_empty() {
            return None;
        }
        self.get(id).or_else(|| {
            self.entries
                .iter()
                .find(|entry| entry.id.eq_ignore_ascii_case(id))
        })
    }

    /// The entries, in priority order.
    pub fn entries(&self) -> &[DesktopEntry] {
        &self.entries
    }

    /// The desktop file the entry `id` was read from.
    pub fn file(&self, id: &str) -> Option<&Path> {
        let slot = self.by_id.get(id)?;
        self.by_file
            .iter()
            .find(|(_, of)| *of == slot)
            .map(|(path, _)| path.as_path())
    }

    /// The entry a desktop file path names: the indexed file, else its file name as the id.
    fn by_path(&self, path: &str) -> Option<&DesktopEntry> {
        if let Some(&slot) = self.by_file.get(Path::new(path)) {
            return Some(&self.entries[slot]);
        }
        self.get(file_name(path).strip_suffix(".desktop")?)
    }

    /// The displayed entry that runs the executable `exe`: by full path, else by file name.
    fn by_exe(&self, exe: &str) -> Option<&DesktopEntry> {
        let slot = self
            .by_exe_path
            .get(exe)
            .or_else(|| self.by_exe_name.get(file_name(exe)))?;
        Some(&self.entries[*slot])
    }
}

/// The app id in `.flatpak-info` (`[Application] name=`); `None` for a runtime sandbox.
pub fn flatpak_app(info: &str) -> Option<String> {
    ini_value(&ini(info), "Application", "name")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The systemd unit in `<pid>/cgroup`: the last `.scope` or `.service` of the unified (`0::`)
/// hierarchy, else of any line.
pub fn cgroup_unit(cgroup: &str) -> Option<&str> {
    let paths = || cgroup.lines().filter_map(|line| line.splitn(3, ':').nth(2));
    let unified = cgroup.lines().find_map(|line| line.strip_prefix("0::"));
    unified.into_iter().chain(paths()).find_map(|path| {
        path.rsplit('/')
            .find(|part| part.ends_with(".scope") || part.ends_with(".service"))
    })
}

/// The desktop id a systemd unit names: `app[-<launcher>]-<id>-<random>.scope` and
/// `app[-<launcher>]-<id>[@<random>].service` (the XDG systemd scheme, `-` in an id written
/// `\x2d`), a snap's `snap.<name>.<app>…` as `<name>_<app>`, or dbus-broker's
/// `dbus-:<connection>-<bus name>@<n>.service` (a D-Bus activated app's bus name is its id).
/// `None` for any other unit or one whose parts cannot be told apart.
pub fn unit_app_id(unit: &str) -> Option<String> {
    if let Some(snap) = unit.strip_prefix("snap.") {
        return snap_app_id(snap);
    }
    if let Some(activated) = unit.strip_prefix("dbus-:") {
        let (head, _) = activated.strip_suffix(".service")?.split_once('@')?;
        let id = systemd_unescape(head.split_once('-')?.1)?;
        return (!id.is_empty()).then_some(id);
    }
    let head = if let Some(body) = unit.strip_suffix(".scope") {
        body.strip_prefix("app-")?.rsplit_once('-')?.0
    } else {
        let body = unit.strip_suffix(".service")?.strip_prefix("app-")?;
        body.split_once('@').map_or(body, |(head, _)| head)
    };
    let parts: Vec<&str> = head.split('-').collect();
    let id = match parts.as_slice() {
        [id] | [_, id] => systemd_unescape(id)?,
        _ => return None,
    };
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    (!id.is_empty()).then(|| id.to_owned())
}

/// `<name>.<app>-<uuid>.scope`, `<name>.<app>.<uuid>.scope` or `<name>.<app>.service`.
fn snap_app_id(rest: &str) -> Option<String> {
    const UUID: usize = 36;
    let body = if let Some(body) = rest.strip_suffix(".scope") {
        let cut = body.len().checked_sub(UUID + 1)?;
        let (head, uuid) = body.split_at_checked(cut)?;
        let uuid = uuid.strip_prefix(['-', '.'])?;
        let groups: Vec<usize> = uuid.split('-').map(str::len).collect();
        let hex = uuid.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
        if groups != [8, 4, 4, 4, 12] || !hex {
            return None;
        }
        head
    } else {
        rest.strip_suffix(".service")?
    };
    let (name, app) = body.split_once('.')?;
    let valid = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    (valid(name) && valid(app)).then(|| format!("{name}_{app}"))
}

/// A unit name part with systemd's `\xNN` escapes read; `None` when it is not UTF-8.
pub fn systemd_unescape(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = bytes
            .get(at..at + 4)
            .filter(|part| part.starts_with(b"\\x"))
            .and_then(|part| std::str::from_utf8(&part[2..]).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// The desktop file GLib launched `pid` from: `GIO_LAUNCHED_DESKTOP_FILE` of its environment,
/// only when `GIO_LAUNCHED_DESKTOP_FILE_PID` is `pid` itself (a child inherits both, and is
/// named through its parent instead).
pub fn gio_desktop_file(environ: &[u8], pid: Pid) -> Option<String> {
    let mut file = None;
    let mut launched = None;
    for pair in environ.split(|&byte| byte == 0) {
        let pair = String::from_utf8_lossy(pair);
        if let Some(value) = pair.strip_prefix("GIO_LAUNCHED_DESKTOP_FILE=") {
            file = Some(value.to_owned());
        } else if let Some(value) = pair.strip_prefix("GIO_LAUNCHED_DESKTOP_FILE_PID=") {
            launched = value.parse::<u32>().ok();
        }
    }
    file.filter(|file| !file.is_empty() && launched == Some(pid.0))
}

fn info(pid: Pid, entry: &DesktopEntry) -> AppInfo {
    AppInfo {
        pid,
        app_id: Some(AppId::new(AppIdKind::Desktop, entry.id.clone())),
        name: entry.name.clone(),
    }
}

/// The app `pid` itself names (no parents asked); `None` when it names none in `index`.
pub fn app_at(fs: &impl ProcFs, index: &Index, pid: Pid) -> Option<AppInfo> {
    let text = |name: &str| {
        fs.read(&format!("{pid}/{name}"))
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    if let Some(id) = text("root/.flatpak-info").and_then(|info| flatpak_app(&info)) {
        return Some(index.get(&id).map_or_else(
            || AppInfo {
                pid,
                app_id: Some(AppId::new(AppIdKind::Desktop, id.clone())),
                name: id.clone(),
            },
            |entry| info(pid, entry),
        ));
    }
    let from_unit = text("cgroup").and_then(|cgroup| {
        let id = unit_app_id(cgroup_unit(&cgroup)?)?;
        index.get(&id).map(|entry| info(pid, entry))
    });
    let from_gio = || {
        let environ = fs.read(&format!("{pid}/environ"))?;
        index
            .by_path(&gio_desktop_file(&environ, pid)?)
            .map(|entry| info(pid, entry))
    };
    let from_exe = || {
        let exe = fs.link(&format!("{pid}/exe"))?;
        let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
        index.by_exe(exe).map(|entry| info(pid, entry))
    };
    from_unit.or_else(from_gio).or_else(from_exe)
}

/// The app `pid` itself names (as [`app_at`]) as a group: keyed by the desktop id, its main
/// executable the program the app's entry runs.
pub fn app_group(fs: &impl ProcFs, index: &Index, pid: Pid) -> Option<AppGroup> {
    let app = app_at(fs, index, pid)?;
    let key = app.app_id?.value;
    let is_main = fs.link(&format!("{pid}/exe")).is_some_and(|exe| {
        let exe = exe.strip_suffix(" (deleted)").unwrap_or(&exe);
        index.by_exe(exe).is_some_and(|entry| entry.id == key)
    });
    Some(AppGroup {
        key,
        name: app.name,
        is_main,
    })
}

/// The parent of `pid` from its `stat`.
pub fn parent(fs: &impl ProcFs, pid: Pid) -> Option<Pid> {
    procfs::parse_stat(&fs.read(&format!("{pid}/stat"))?).map(|stat| stat.ppid)
}

/// The app `pid` belongs to: its own, else its nearest parent's (at most [`MAX_DEPTH`] asked).
pub fn owning_app(fs: &impl ProcFs, index: &Index, pid: Pid) -> Option<AppInfo> {
    crate::walk_to_app(
        pid,
        MAX_DEPTH,
        |pid| app_at(fs, index, pid),
        |pid| parent(fs, pid),
    )
}

/// Every app a process of user `me` names, once (with its lowest pid), by name then id.
pub fn running_apps(fs: &impl ProcFs, index: &Index, me: u32) -> Vec<AppInfo> {
    let mut apps = Vec::new();
    for pid in procfs::pids(fs) {
        let ours = fs
            .read(&format!("{pid}/status"))
            .and_then(|status| procfs::parse_status(&status))
            .is_some_and(|status| status.uid == me);
        let user_space = fs
            .read(&format!("{pid}/stat"))
            .and_then(|stat| procfs::parse_stat(&stat))
            .is_some_and(|stat| stat.flags & PF_KTHREAD == 0);
        if !(ours && user_space) {
            continue;
        }
        apps.extend(app_at(fs, index, pid));
    }
    crate::unique_apps(apps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn de() -> Locale {
        Locale::parse("de_DE.UTF-8@euro")
    }

    fn entry(text: &str) -> Option<DesktopEntry> {
        parse_entry("app", text, &de())
    }

    fn app(body: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName=App\n{body}")
    }

    #[test]
    fn a_locale_reads_its_parts_and_drops_the_encoding() {
        assert_eq!(
            Locale::parse("sr_RS.UTF-8@latin"),
            Locale {
                lang: "sr".into(),
                country: Some("RS".into()),
                modifier: Some("latin".into()),
            }
        );
        assert_eq!(Locale::parse("fr").country, None);
        assert_eq!(Locale::parse("C.UTF-8").lang, "C");
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        };
        assert_eq!(
            Locale::from_env(env(&[("LANG", "uk_UA.UTF-8"), ("LC_MESSAGES", "")])).lang,
            "uk"
        );
        assert_eq!(
            Locale::from_env(env(&[("LANG", "uk_UA"), ("LC_ALL", "it_IT")])).lang,
            "it"
        );
        assert_eq!(Locale::from_env(env(&[])), Locale::default());
    }

    #[test]
    fn the_name_follows_the_spec_order_of_locale_matches() {
        let all = "[Desktop Entry]\nType=Application\nName=Plain\nName[de]=Lang\n\
                   Name[de@euro]=LangMod\nName[de_DE]=LangCountry\nName[de_DE@euro]=Full\n\
                   Name[de_AT]=Other\n";
        assert_eq!(entry(all).unwrap().name, "Full");
        let without_full = all.replace("Name[de_DE@euro]=Full\n", "");
        assert_eq!(entry(&without_full).unwrap().name, "LangCountry");
        let only_mod = without_full.replace("Name[de_DE]=LangCountry\n", "");
        assert_eq!(entry(&only_mod).unwrap().name, "LangMod");
        let only_lang = only_mod.replace("Name[de@euro]=LangMod\n", "");
        assert_eq!(entry(&only_lang).unwrap().name, "Lang");
        let other_country = only_lang.replace("Name[de]=Lang\n", "");
        assert_eq!(entry(&other_country).unwrap().name, "Plain");
        let plain_locale = parse_entry("app", all, &Locale::parse("de")).unwrap();
        assert_eq!(plain_locale.name, "Lang");
        let no_locale = parse_entry("app", all, &Locale::default()).unwrap();
        assert_eq!(no_locale.name, "Plain");
    }

    #[test]
    fn values_read_their_escapes_and_keep_unknown_ones() {
        assert_eq!(unescape(r"a\sb\nc\td\\e\rf"), "a b\nc\td\\e\rf");
        assert_eq!(unescape(r"x\qy\"), r"x\qy\");
        let parsed = entry(&app("Icon=/data/x\\sy.png\nName[de]= Mein\\sProgramm \n")).unwrap();
        assert_eq!(parsed.icon.as_deref(), Some("/data/x y.png"));
        assert_eq!(parsed.name, "Mein Programm");
    }

    #[test]
    fn a_list_splits_at_plain_semicolons_and_drops_blank_items() {
        assert_eq!(list("web;browser;"), ["web", "browser"]);
        assert_eq!(list("web"), ["web"]);
        assert_eq!(list(r"a\;b;c\sd;"), ["a;b", "c d"]);
        assert_eq!(list(r"back\\;next"), [r"back\", "next"]);
        assert_eq!(list(r"open\"), [r"open\"]);
        for blank in ["", ";", " ; ;;"] {
            assert_eq!(list(blank), Vec::<String>::new(), "{blank:?}");
        }
    }

    #[test]
    fn keywords_are_the_plain_name_the_generic_name_and_the_localized_keywords() {
        let keywords = |body: &str| entry(&app(body)).unwrap().keywords;
        assert_eq!(keywords(""), ["App"]);
        assert_eq!(
            keywords(
                "Name[de]=Programm\nGenericName=Browser\nGenericName[de]=Netzbetrachter\n\
                 Keywords=web;net;\nKeywords[de]=Netz;Seiten;\nKeywords[fr]=toile;"
            ),
            ["App", "Netzbetrachter", "Netz", "Seiten"]
        );
        assert_eq!(
            keywords("GenericName=Browser\nKeywords=web;net\nKeywords[fr]=toile;"),
            ["App", "Browser", "web", "net"],
            "no translation: the plain values"
        );
        assert_eq!(keywords("Keywords="), ["App"]);
    }

    #[test]
    fn only_shown_applications_of_the_desktop_entry_group_count() {
        assert!(entry(&app("")).is_some());
        assert!(entry(&app("Hidden=true")).is_none());
        assert!(entry(&app("Hidden=false")).is_some());
        assert!(entry(&app("NoDisplay=true")).unwrap().no_display);
        assert!(!entry(&app("NoDisplay=True")).unwrap().no_display);
        assert!(entry("[Desktop Entry]\nType=Link\nName=Web\n").is_none());
        assert!(entry("[Desktop Entry]\nName=No type\n").is_none());
        assert!(entry("[Desktop Entry]\nType=Application\nName=  \n").is_none());
        let in_action = "[Desktop Entry]\nType=Application\nName=Main\n\
                         [Desktop Action new]\nName=New window\nExec=other\nIcon=x\n";
        let parsed = entry(in_action).unwrap();
        assert_eq!((parsed.name.as_str(), parsed.icon), ("Main", None));
        assert!(parsed.exec.is_empty());
        let first_wins = entry(&app("Icon=one\nIcon=two")).unwrap();
        assert_eq!(first_wins.icon.as_deref(), Some("one"));
    }

    #[test]
    fn malformed_files_never_panic() {
        for text in [
            "",
            "garbage",
            "[Desktop Entry",
            "[Desktop Entry]\n=\n==\nName\nType=Application",
            "[Desktop Entry]\nType=Application\nName=X\nExec=\"open",
            "[Desktop Entry]\nType=Application\nName=X\nExec=%\nName[=y\nName[]=z",
            "\u{feff}[Desktop Entry]\nType=Application\nName=X",
            "[]\nType=Application\nName=X\n",
        ] {
            let _ = parse_entry("x", text, &de());
        }
        let unclosed = entry(&app("Exec=\"prog arg")).unwrap();
        assert!(unclosed.exec.is_empty());
    }

    #[test]
    fn exec_splits_quotes_and_drops_field_codes() {
        let args = |exec: &str| exec_args(exec).unwrap();
        assert_eq!(args("firefox %u"), ["firefox"]);
        assert_eq!(args("  app\t--new  %F %i %c %k "), ["app", "--new"]);
        assert_eq!(args("app --file=%f"), ["app", "--file="]);
        assert_eq!(args("app 100%%"), ["app", "100%"]);
        assert_eq!(args("app %"), ["app", "%"]);
        assert_eq!(
            args(r#""/data/My App/run" "say \"hi\"" "a\$b" "c\\d" "e\x""#),
            ["/data/My App/run", "say \"hi\"", "a$b", r"c\d", r"e\x"]
        );
        assert_eq!(args(r#"app """#), ["app", ""]);
        assert_eq!(args(""), Vec::<String>::new());
        assert_eq!(exec_args("\"unclosed"), None);
    }

    #[test]
    fn the_program_skips_an_env_prefix_and_refuses_launchers() {
        let program = |exec: &str| exec_program(&exec_args(exec).unwrap()).map(str::to_owned);
        assert_eq!(
            program("/usr/bin/gedit %U").as_deref(),
            Some("/usr/bin/gedit")
        );
        assert_eq!(program("env A=1 B=2 app --x").as_deref(), Some("app"));
        assert_eq!(program("/usr/bin/env A=1 app").as_deref(), Some("app"));
        assert_eq!(program("env -u A app"), None);
        assert_eq!(program("env A=1"), None);
        assert_eq!(program("sh -c \"app\""), None);
        assert_eq!(program("/usr/bin/python3 /data/x/tool.py"), None);
        assert_eq!(program("python3.12 tool.py"), None);
        assert_eq!(program("flatpak run org.example.App"), None);
        assert_eq!(program(""), None);
    }

    // XDG and Linux paths are Unix paths: `/…` is absolute and `/`-joined only there.
    #[cfg(unix)]
    #[test]
    fn data_dirs_put_the_home_first_and_skip_relative_and_repeated_ones() {
        let env = |vars: Vec<(&'static str, &'static str)>| {
            move |name: &str| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            }
        };
        assert_eq!(
            data_dirs(env(vec![("HOME", "/data/home")])),
            [
                PathBuf::from("/data/home/.local/share"),
                "/usr/local/share".into(),
                "/usr/share".into()
            ]
        );
        assert_eq!(
            data_dirs(env(vec![
                ("HOME", "/data/home"),
                ("XDG_DATA_HOME", "/data/xdg"),
                (
                    "XDG_DATA_DIRS",
                    "/data/flatpak/exports/share:rel:/usr/share:/data/xdg"
                ),
            ])),
            [
                PathBuf::from("/data/xdg"),
                "/data/flatpak/exports/share".into(),
                "/usr/share".into()
            ]
        );
        assert_eq!(
            data_dirs(env(vec![("XDG_DATA_HOME", "relative")])),
            [PathBuf::from("/usr/local/share"), "/usr/share".into()]
        );
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("toolcrab-test-{}-apps-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_scan_gives_subfolder_ids_and_the_first_folder_wins() {
        let root = temp_dir("scan");
        let home = root.join("home/applications");
        let system = root.join("system/applications");
        write(&home.join("same.desktop"), "home");
        write(&system.join("same.desktop"), "system");
        write(&system.join("kde4/sub/a.desktop"), "nested");
        write(&system.join("kde4-sub-a.desktop"), "flat");
        write(&system.join("readme.txt"), "");
        write(&system.join(".desktop"), "");
        let (files, visited) = scan(&[home.clone(), root.join("missing"), system.clone()]);
        let ids: Vec<&str> = files.iter().map(|file| file.id.as_str()).collect();
        assert_eq!(ids, ["same", "kde4-sub-a"]);
        assert_eq!(files[0].path, home.join("same.desktop"));
        assert_eq!(files[1].path.parent().unwrap(), system);
        assert!(visited.contains(&system.join("kde4/sub")));
        assert!(!visited.contains(&root.join("missing")));
        let _ = std::fs::remove_dir_all(root);
    }

    fn file(id: &str) -> DesktopFile {
        DesktopFile {
            id: id.into(),
            path: PathBuf::from(format!("/data/apps/{id}.desktop")),
        }
    }

    fn index(files: &[(&str, &str)]) -> Index {
        let texts: HashMap<PathBuf, String> = files
            .iter()
            .map(|(id, text)| (file(id).path, text.to_string()))
            .collect();
        let list: Vec<DesktopFile> = files.iter().map(|(id, _)| file(id)).collect();
        Index::build(
            &list,
            &de(),
            |path| texts.get(path).map(|text| text.clone().into_bytes()),
            |program| match program {
                "gone" => None,
                "firefox" => Some("/usr/lib/firefox/firefox".into()),
                path if path.starts_with('/') => Some(path.into()),
                name => Some(format!("/usr/bin/{name}")),
            },
        )
    }

    fn named(name: &str, body: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\n{body}")
    }

    #[test]
    fn an_identity_finds_the_entry_of_its_id_with_or_without_desktop_in_any_case() {
        let id = "io.github.celluloid_player.Celluloid";
        let index = index(&[
            (
                id,
                &named("Celluloid", "Icon=io.github.celluloid_player.Celluloid"),
            ),
            ("org.example.Tool", &named("Tool", "")),
            ("org.example.tool", &named("Tool (lower)", "")),
        ]);
        let found = |identity: &str| index.find(identity).map(|entry| entry.name.as_str());
        assert_eq!(found(id), Some("Celluloid"), "exact");
        assert_eq!(found(&format!("{id}.desktop")), Some("Celluloid"));
        assert_eq!(found(&format!(" {id} ")), Some("Celluloid"));
        assert_eq!(
            found("IO.GITHUB.CELLULOID_PLAYER.CELLULOID"),
            Some("Celluloid")
        );
        assert_eq!(
            found("org.example.tool"),
            Some("Tool (lower)"),
            "exact beats case"
        );
        assert_eq!(found("org.example.TOOL"), Some("Tool"), "first by priority");
        assert_eq!(index.find(id).unwrap().icon.as_deref(), Some(id));
        for missing in [
            "celluloid",
            "",
            ".desktop",
            "   ",
            "io.github.celluloid_player",
        ] {
            assert_eq!(found(missing), None, "{missing:?}");
        }
    }

    #[test]
    fn the_index_matches_programs_by_path_then_name_with_a_stable_choice() {
        let index = index(&[
            (
                "private",
                &named("Private", "Exec=firefox --private-window %u"),
            ),
            ("firefox", &named("Firefox", "Exec=firefox %u")),
            (
                "tool",
                &named("Tool", "Exec=/opt/tool/bin/tool\nTryExec=tool-check"),
            ),
            ("hidden", &named("Helper", "Exec=helper\nNoDisplay=true")),
            ("twin-b", &named("Twin B", "Exec=twin")),
            ("twin-a", &named("Twin A", "Exec=twin")),
            ("gone", &named("Gone", "Exec=gone\nTryExec=gone")),
            ("script", &named("Script", "Exec=sh -c app")),
        ]);
        let exe = |path: &str| index.by_exe(path).map(|entry| entry.id.as_str());
        assert_eq!(exe("/usr/lib/firefox/firefox"), Some("firefox"));
        assert_eq!(exe("/data/other/firefox"), Some("firefox"));
        assert_eq!(exe("/opt/tool/bin/tool"), Some("tool"));
        assert_eq!(exe("/usr/bin/tool-check"), Some("tool"));
        assert_eq!(exe("/usr/bin/helper"), None);
        assert_eq!(exe("/usr/bin/twin"), Some("twin-b"));
        assert_eq!(exe("/usr/bin/gone"), None);
        assert_eq!(exe("/bin/sh"), None);
        assert!(index.get("gone").is_none());
        assert_eq!(index.get("hidden").unwrap().name, "Helper");
        assert_eq!(index.entries().len(), 7);
        let by_path = |path: &str| index.by_path(path).map(|entry| entry.id.as_str());
        assert_eq!(by_path("/data/apps/tool.desktop"), Some("tool"));
        assert_eq!(by_path("/data/elsewhere/tool.desktop"), Some("tool"));
        assert_eq!(by_path("/data/elsewhere/tool.txt"), None);
    }

    #[test]
    fn units_name_apps_in_the_xdg_systemd_and_snap_schemes() {
        let id = |unit: &str| unit_app_id(unit);
        let some = |text: &str| Some(text.to_owned());
        assert_eq!(
            id("app-gnome-org.gnome.Terminal-4123.scope"),
            some("org.gnome.Terminal")
        );
        assert_eq!(
            id(r"app-gnome-google\x2dchrome-9011.scope"),
            some("google-chrome")
        );
        assert_eq!(
            id(r"app-gnome-org.gnome.Evolution\x2dalarm\x2dnotify-2240.scope"),
            some("org.gnome.Evolution-alarm-notify")
        );
        assert_eq!(
            id("app-flatpak-org.mozilla.firefox-81233.scope"),
            some("org.mozilla.firefox")
        );
        assert_eq!(
            id("app-org.kde.konsole-a1b2c3d4.scope"),
            some("org.kde.konsole")
        );
        assert_eq!(
            id("app-org.kde.dolphin@0a5e1c2b4d6f4b8f9a7c3e2d1f0b9a8c.service"),
            some("org.kde.dolphin")
        );
        assert_eq!(
            id("app-org.kde.discover.notifier@autostart.service"),
            some("org.kde.discover.notifier")
        );
        assert_eq!(id("app-gnome-firefox.service"), some("firefox"));
        assert_eq!(id("app-firefox.desktop-77.scope"), some("firefox"));
        assert_eq!(id("app-gnome-google-chrome-9011.scope"), None);
        assert_eq!(id("app-4123.scope"), None);
        assert_eq!(id("app--1.scope"), None);
        assert_eq!(id(r"app-gnome-bad\xff-1.scope"), None);
        assert_eq!(
            id("vte-spawn-5e3c2b1a-1111-2222-3333-444455556666.scope"),
            None
        );
        assert_eq!(id("org.gnome.Shell@wayland.service"), None);
        assert_eq!(id("user@1000.service"), None);
        assert_eq!(id("app.slice"), None);
        assert_eq!(
            id("snap.firefox.firefox-2b4e6f1a-3c5d-4e7f-8a9b-0c1d2e3f4a5b.scope"),
            some("firefox_firefox")
        );
        assert_eq!(
            id("snap.code.code.2b4e6f1a-3c5d-4e7f-8a9b-0c1d2e3f4a5b.scope"),
            some("code_code")
        );
        assert_eq!(id("snap.lxd.daemon.service"), some("lxd_daemon"));
        assert_eq!(
            id("snap.firefox.hook.configure-2b4e6f1a-3c5d-4e7f-8a9b-0c1d2e3f4a5b.scope"),
            None
        );
        assert_eq!(id("snap.firefox.firefox-notauuid.scope"), None);
        assert_eq!(id("snap.firefox.scope"), None);
        assert_eq!(
            id("dbus-:1.2-org.gnome.Nautilus@0.service"),
            some("org.gnome.Nautilus")
        );
        assert_eq!(
            id(r"dbus-:1.14-org.example.My\x2dApp@3.service"),
            some("org.example.My-App")
        );
        assert_eq!(id("dbus-:1.2-@0.service"), None);
        assert_eq!(id("dbus-:1.2-org.gnome.Nautilus.service"), None);
        assert_eq!(id("dbus.service"), None);
        assert_eq!(id("session-2.scope"), None, "a plain session scope");
    }

    #[test]
    fn a_session_scope_names_no_app_and_the_process_falls_back_to_its_executable() {
        let index = desktop_index();
        let fs = Fake::default()
            .process(5, 1, 1000, "/usr/bin/editor")
            .file(
                "5/cgroup",
                b"0::/user.slice/user-1000.slice/session-2.scope\n",
            )
            .process(6, 1, 1000, "/usr/bin/unknown")
            .file(
                "6/cgroup",
                b"0::/user.slice/user-1000.slice/session-2.scope\n",
            );
        assert_eq!(id(app_at(&fs, &index, Pid(5))), Some((5, "editor".into())));
        assert_eq!(app_at(&fs, &index, Pid(6)), None);
    }

    #[test]
    fn systemd_escapes_read_as_bytes() {
        assert_eq!(systemd_unescape(r"a\x2db\x2e").as_deref(), Some("a-b."));
        assert_eq!(systemd_unescape(r"\xc3\xa9").as_deref(), Some("é"));
        assert_eq!(systemd_unescape(r"\x2").as_deref(), Some(r"\x2"));
        assert_eq!(systemd_unescape(r"\xzz").as_deref(), Some(r"\xzz"));
        assert_eq!(systemd_unescape(r"\xff"), None);
    }

    #[test]
    fn the_cgroup_unit_is_the_last_unit_of_the_unified_line() {
        let gnome = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                     app-gnome-org.gnome.Terminal-4123.scope\n";
        assert_eq!(
            cgroup_unit(gnome),
            Some("app-gnome-org.gnome.Terminal-4123.scope")
        );
        let nested = "0::/user.slice/user@1000.service/app.slice/app-firefox-1.scope/tab\n";
        assert_eq!(cgroup_unit(nested), Some("app-firefox-1.scope"));
        let v1 = "12:pids:/user.slice/user@1000.service/app-gnome-x-1.scope\n\
                  1:name=systemd:/user.slice/user@1000.service/app-gnome-x-1.scope\n";
        assert_eq!(cgroup_unit(v1), Some("app-gnome-x-1.scope"));
        let shell_only = "0::/user.slice/user-1000.slice/user@1000.service/init.scope\n";
        assert_eq!(cgroup_unit(shell_only), Some("init.scope"));
        assert_eq!(cgroup_unit("0::/\n"), None);
        assert_eq!(cgroup_unit(""), None);
    }

    #[test]
    fn flatpak_info_names_the_app_not_a_runtime() {
        let app = "[Application]\nname=org.gnome.Calculator\nruntime=runtime/x\n[Instance]\n";
        assert_eq!(flatpak_app(app).as_deref(), Some("org.gnome.Calculator"));
        assert_eq!(flatpak_app("[Runtime]\nname=org.gnome.Platform\n"), None);
        assert_eq!(flatpak_app("[Application]\nname=\n"), None);
        assert_eq!(flatpak_app("\0\u{1}"), None);
    }

    #[test]
    fn the_gio_file_counts_only_for_the_launched_pid() {
        let environ = b"PATH=/bin\0GIO_LAUNCHED_DESKTOP_FILE=/data/apps/a.desktop\0\
                        GIO_LAUNCHED_DESKTOP_FILE_PID=42\0";
        assert_eq!(
            gio_desktop_file(environ, Pid(42)).as_deref(),
            Some("/data/apps/a.desktop")
        );
        assert_eq!(gio_desktop_file(environ, Pid(43)), None);
        let without_pid = b"GIO_LAUNCHED_DESKTOP_FILE=/data/apps/a.desktop\0";
        assert_eq!(gio_desktop_file(without_pid, Pid(42)), None);
        let bad_pid = b"GIO_LAUNCHED_DESKTOP_FILE=/x.desktop\0GIO_LAUNCHED_DESKTOP_FILE_PID=-1";
        assert_eq!(gio_desktop_file(bad_pid, Pid(42)), None);
        let empty = b"GIO_LAUNCHED_DESKTOP_FILE=\0GIO_LAUNCHED_DESKTOP_FILE_PID=42";
        assert_eq!(gio_desktop_file(empty, Pid(42)), None);
        assert_eq!(gio_desktop_file(b"", Pid(42)), None);
    }

    #[derive(Default)]
    struct Fake {
        files: HashMap<String, Vec<u8>>,
        links: HashMap<String, String>,
    }

    impl Fake {
        fn file(mut self, path: &str, text: &[u8]) -> Self {
            self.files.insert(path.into(), text.to_vec());
            self
        }

        fn process(self, pid: u32, ppid: u32, uid: u32, exe: &str) -> Self {
            let stat = format!("{pid} (x) S {ppid} 0 0 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 5 0 0");
            let status = format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n");
            let mut fake = self
                .file(&format!("{pid}/stat"), stat.as_bytes())
                .file(&format!("{pid}/status"), status.as_bytes());
            fake.links.insert(format!("{pid}/exe"), exe.into());
            fake
        }
    }

    impl ProcFs for Fake {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.files.get(path).cloned()
        }

        fn link(&self, path: &str) -> Option<String> {
            self.links.get(path).cloned()
        }

        fn list(&self, _path: &str) -> Vec<String> {
            let mut pids: Vec<String> = self
                .files
                .keys()
                .filter_map(|key| key.split('/').next())
                .map(str::to_owned)
                .collect();
            pids.sort();
            pids.dedup();
            pids
        }
    }

    fn desktop_index() -> Index {
        index(&[
            (
                "org.gnome.Terminal",
                &named("Terminal", "Exec=gnome-terminal"),
            ),
            ("firefox", &named("Firefox", "Exec=firefox %u")),
            ("editor", &named("Editor", "Exec=/usr/bin/editor")),
            ("org.gnome.Calculator", &named("Calculator", "Exec=calc")),
            ("other", &named("Other", "Exec=other")),
        ])
    }

    fn id(app: Option<AppInfo>) -> Option<(u32, String)> {
        app.map(|app| (app.pid.0, app.app_id.unwrap().value))
    }

    #[test]
    fn a_process_names_its_app_by_the_strongest_sign() {
        let index = desktop_index();
        let scope = b"0::/user.slice/user@1000.service/app.slice/app-gnome-firefox-9.scope\n";
        let environ = b"GIO_LAUNCHED_DESKTOP_FILE=/data/apps/editor.desktop\0\
                        GIO_LAUNCHED_DESKTOP_FILE_PID=10\0";
        let fs = Fake::default()
            .process(10, 1, 1000, "/usr/bin/other")
            .file("10/cgroup", scope)
            .file("10/environ", environ)
            .file(
                "10/root/.flatpak-info",
                b"[Application]\nname=org.gnome.Calculator\n",
            )
            .process(11, 1, 1000, "/usr/bin/other")
            .file("11/cgroup", scope)
            .file("11/environ", environ)
            .process(12, 1, 1000, "/usr/bin/other")
            .file(
                "12/environ",
                String::from_utf8_lossy(environ)
                    .replace("PID=10", "PID=12")
                    .as_bytes(),
            )
            .process(13, 1, 1000, "/usr/bin/other (deleted)")
            .process(14, 1, 1000, "/usr/bin/other")
            .file(
                "14/root/.flatpak-info",
                b"[Application]\nname=org.example.Unlisted\n",
            )
            .process(15, 1, 1000, "/usr/bin/unknown")
            .file(
                "15/cgroup",
                b"0::/user.slice/app-gnome-not.installed-3.scope\n",
            );
        let at = |pid: u32| id(app_at(&fs, &index, Pid(pid)));
        assert_eq!(at(10), Some((10, "org.gnome.Calculator".into())));
        assert_eq!(at(11), Some((11, "firefox".into())));
        assert_eq!(at(12), Some((12, "editor".into())));
        assert_eq!(at(13), Some((13, "other".into())));
        let unlisted = app_at(&fs, &index, Pid(14)).unwrap();
        assert_eq!(unlisted.name, "org.example.Unlisted");
        assert_eq!(at(15), None);
        assert_eq!(at(99), None);
        assert_eq!(app_at(&fs, &index, Pid(10)).unwrap().name, "Calculator");
    }

    #[test]
    fn a_helper_belongs_to_its_nearest_app_and_an_orphan_to_none() {
        let index = desktop_index();
        let fs = Fake::default()
            .process(100, 1, 1000, "/usr/bin/gnome-terminal")
            .process(101, 100, 1000, "/bin/bash")
            .process(102, 101, 1000, "/usr/bin/vim")
            .process(200, 1, 1000, "/usr/bin/unknown")
            .process(201, 200, 1000, "/usr/bin/unknown")
            .process(301, 300, 1000, "/usr/bin/unknown");
        let owner = |pid: u32| id(owning_app(&fs, &index, Pid(pid)));
        assert_eq!(owner(102), Some((100, "org.gnome.Terminal".into())));
        assert_eq!(owner(100), Some((100, "org.gnome.Terminal".into())));
        assert_eq!(owner(201), None);
        assert_eq!(owner(301), None);
        let mut deep = Fake::default().process(1, 0, 0, "/usr/bin/firefox");
        for pid in 2..=(MAX_DEPTH as u32 + 2) {
            deep = deep.process(pid, pid - 1, 1000, "/usr/bin/unknown");
        }
        deep = deep.process(2, 1, 1000, "/usr/bin/firefox");
        let deep_owner = |pid: u32| id(owning_app(&deep, &index, Pid(pid)));
        assert_eq!(
            deep_owner(MAX_DEPTH as u32 + 1),
            Some((2, "firefox".into()))
        );
        assert_eq!(deep_owner(MAX_DEPTH as u32 + 2), None);
    }

    fn snap_index() -> Index {
        let firefox = DesktopFile {
            id: "firefox_firefox".into(),
            path: "/var/lib/snapd/desktop/applications/firefox_firefox.desktop".into(),
        };
        let text = "[Desktop Entry]\nType=Application\nName=Firefox\n\
                    Exec=/snap/bin/firefox %u\nIcon=/snap/firefox/current/default256.png\n";
        Index::build(
            &[firefox],
            &de(),
            |_| Some(text.as_bytes().to_vec()),
            |program| (program == "/snap/bin/firefox").then(|| "/usr/bin/snap".to_owned()),
        )
    }

    #[test]
    fn a_snap_command_names_its_app_but_the_snap_launcher_names_none() {
        let index = snap_index();
        let exe = |path: &str| index.by_exe(path).map(|entry| entry.id.as_str());
        assert_eq!(exe("/usr/bin/snap"), None);
        assert_eq!(exe("/snap/bin/firefox"), Some("firefox_firefox"));
        assert_eq!(
            exe("/snap/firefox/8762/usr/lib/firefox/firefox"),
            Some("firefox_firefox")
        );
        let entry = index.get("firefox_firefox").unwrap();
        assert_eq!(
            entry.icon.as_deref(),
            Some("/snap/firefox/current/default256.png")
        );
    }

    #[test]
    fn firefox_content_processes_group_under_the_snap_app() {
        let index = snap_index();
        let scope = b"0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                      snap.firefox.firefox-2b4e6f1a-3c5d-4e7f-8a9b-0c1d2e3f4a5b.scope\n";
        let firefox = "/snap/firefox/8762/usr/lib/firefox/firefox";
        let fs = Fake::default()
            .process(100, 1, 1000, firefox)
            .file("100/cgroup", scope)
            .process(101, 100, 1000, firefox)
            .file("101/cgroup", scope)
            .process(
                102,
                100,
                1000,
                "/snap/firefox/8762/usr/lib/firefox/crashhelper",
            )
            .file("102/cgroup", scope)
            .process(103, 1, 1000, "/usr/bin/snap")
            .file(
                "103/cgroup",
                b"0::/user.slice/user-1000.slice/session-2.scope\n",
            );
        let group = |pid: u32| app_group(&fs, &index, Pid(pid));
        let main = AppGroup {
            key: "firefox_firefox".into(),
            name: "Firefox".into(),
            is_main: true,
        };
        assert_eq!(group(100), Some(main.clone()));
        assert_eq!(group(101), Some(main.clone()), "a content process");
        assert_eq!(
            group(102),
            Some(AppGroup {
                is_main: false,
                ..main
            }),
            "a helper of another executable, named by the scope"
        );
        assert_eq!(group(103), None);
        assert_eq!(group(999), None);
    }

    #[test]
    fn running_apps_are_the_users_apps_once_each_by_name() {
        let index = desktop_index();
        let fs = Fake::default()
            .process(30, 1, 1000, "/usr/lib/firefox/firefox")
            .process(20, 1, 1000, "/usr/bin/firefox")
            .process(40, 1, 1000, "/usr/bin/editor")
            .process(50, 1, 0, "/usr/bin/other")
            .process(60, 1, 1000, "/usr/bin/unknown")
            .process(70, 2, 1000, "/usr/bin/calc")
            .file(
                "70/stat",
                b"70 (kworker) S 2 0 0 0 -1 2097152 0 0 0 0 1 1 0 0 20 0 1 0 5 0 0",
            );
        let apps = running_apps(&fs, &index, 1000);
        let listed: Vec<(u32, &str)> = apps
            .iter()
            .map(|app| (app.pid.0, app.name.as_str()))
            .collect();
        assert_eq!(listed, [(40, "Editor"), (20, "Firefox")]);
        assert!(running_apps(&Fake::default(), &index, 1000).is_empty());
    }
}
