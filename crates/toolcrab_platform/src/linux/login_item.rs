//! Launch at login on Linux: an XDG autostart entry, `$XDG_CONFIG_HOME/autostart/<id>.desktop`
//! (`~/.config` without it) with [`crate::login_item::ENTRY_ID`] as the id. A desktop's
//! startup-apps tool switches it off with `Hidden=true` or `X-GNOME-Autostart-enabled=false`,
//! which reads as switched off by the system. The writer and the reader of the text are plain
//! Rust, without file access.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::dirs::AppDirs;
use crate::login_item::{LoginCommand, LoginEntry};
use crate::os_entry::EntryProgram;

/// The autostart entry in the config home `config_home` (`$XDG_CONFIG_HOME`).
pub fn autostart_file(config_home: &Path, app_id: &str) -> PathBuf {
    config_home
        .join("autostart")
        .join(format!("{app_id}.desktop"))
}

/// Toolcrab's autostart entry for the app folders `dirs`: in the config home that `dirs.config` is in.
pub fn own_file(dirs: &AppDirs) -> Result<PathBuf> {
    let config_home = dirs
        .config
        .parent()
        .context("the config folder has no parent")?;
    Ok(autostart_file(config_home, crate::login_item::ENTRY_ID))
}

#[cfg(target_os = "linux")]
pub(crate) fn path() -> Result<PathBuf> {
    own_file(&crate::app_dirs()?)
}

#[cfg(target_os = "linux")]
pub(crate) fn read() -> Result<Option<LoginEntry>> {
    crate::login_item::read_entry(&path()?, parse)
}

#[cfg(target_os = "linux")]
pub(crate) fn read_program() -> Result<Option<EntryProgram>> {
    crate::login_item::read_entry(&path()?, program)
}

#[cfg(target_os = "linux")]
pub(crate) fn write(command: &LoginCommand) -> Result<()> {
    let text = render(command, crate::login_item::ENTRY_NAME, crate::APP_ID)?;
    crate::login_item::write_entry(&path()?, &text)
}

#[cfg(target_os = "linux")]
pub(crate) fn remove() -> Result<()> {
    crate::login_item::remove_entry(&path()?)
}

/// The autostart entry for `command`, shown as `name` with the icon `icon`. A desktop skips it
/// when the program is gone.
///
/// Decision record: `docs/adr/0139-removal-watcher-asks-never-acts-alone.md`.
pub fn render(command: &LoginCommand, name: &str, icon: &str) -> Result<String> {
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={}\n\
         Exec={}\n\
         TryExec={}\n\
         Icon={}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        string_value(name),
        exec_line(command)?,
        string_value(command.program_text()?),
        string_value(icon),
    ))
}

/// The command and the switch in an autostart entry: the `[Desktop Entry]` group's `Exec`,
/// `Hidden` and `X-GNOME-Autostart-enabled`; no `Exec` gives an empty command (stale).
pub fn parse(text: &str) -> LoginEntry {
    let mut exec = None;
    let mut enabled = true;
    for pair in main_group(text) {
        match pair {
            ("Exec", value) => exec = Some(parse_exec(value)),
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => enabled = false,
            _ => {}
        }
    }
    LoginEntry {
        command: exec.unwrap_or_else(|| LoginCommand {
            program: PathBuf::new(),
            args: Vec::new(),
        }),
        enabled,
    }
}

/// The keys and values of the `[Desktop Entry]` group, in order.
fn main_group(text: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut in_entry = false;
    text.lines().map(str::trim).filter_map(move |line| {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            return None;
        }
        let (key, value) = line.split_once('=').filter(|_| in_entry)?;
        Some((key.trim_end(), value.trim_start()))
    })
}

/// The program that the desktop entry `text` starts. Stricter than [`parse`]: not understood when
/// the entry has no `Exec`, a quote is left open, or the program's word has a field code or an
/// unquoted reserved character, which desktops read in different ways.
pub fn program(text: &str) -> EntryProgram {
    main_group(text)
        .filter(|(key, _)| *key == "Exec")
        .last()
        .map(|(_, value)| split_exec(value))
        .filter(|exec| exec.clear)
        .and_then(|exec| exec.words.into_iter().next())
        .map_or(EntryProgram::NotUnderstood, |word| {
            EntryProgram::Path(word.into())
        })
}

/// `command` as an `Exec` value: each word quoted where the desktop-entry rules ask, `%`
/// doubled, then escaped as a string value.
pub fn exec_line(command: &LoginCommand) -> Result<String> {
    let mut words = vec![command.program_text()?];
    words.extend(command.args.iter().map(String::as_str));
    if let Some(word) = words.iter().find(|word| word.contains('\0')) {
        bail!("a NUL cannot be written into an autostart entry: {word:?}");
    }
    let line = words
        .iter()
        .map(|word| quote(word).replace('%', "%%"))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(string_value(&line))
}

/// The characters that stand for themselves only inside double quotes.
const RESERVED: &str = " \t\n\"'\\><~|&;$*?#()`";

/// A word, in double quotes when it has a reserved character or is empty.
fn quote(word: &str) -> String {
    if !word.is_empty() && !word.contains(|c| RESERVED.contains(c)) {
        return word.to_string();
    }
    let mut quoted = String::from("\"");
    for c in word.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted + "\""
}

/// The escapes of a string value; a newline or a tab in a value would end or break the line.
pub(super) fn string_value(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// The command in an `Exec` value: string escapes undone first, then the quoting; `%%` is `%`
/// and a field code (`%U`) is dropped.
pub fn parse_exec(value: &str) -> LoginCommand {
    let mut words = split_exec(value).words.into_iter();
    LoginCommand {
        program: words.next().unwrap_or_default().into(),
        args: words.collect(),
    }
}

/// An `Exec` value split into its words.
struct ExecWords {
    words: Vec<String>,
    /// False when a quote is left open, or the first word has a field code or an unquoted
    /// reserved character.
    clear: bool,
}

fn split_exec(value: &str) -> ExecWords {
    let text = unescape_string(value);
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    let mut clear = true;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    word.get_or_insert_default().push(next);
                }
            }
            '%' => {
                if chars.next() == Some('%') {
                    word.get_or_insert_default().push('%');
                } else {
                    clear &= !words.is_empty();
                }
            }
            ' ' | '\t' | '\n' if !quoted => words.extend(word.take()),
            c => {
                clear &= quoted || !words.is_empty() || !RESERVED.contains(c);
                word.get_or_insert_default().push(c);
            }
        }
    }
    words.extend(word);
    ExecWords {
        words,
        clear: clear && !quoted,
    }
}

fn unescape_string(value: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn command(program: &str, args: &[&str]) -> LoginCommand {
        LoginCommand {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        }
    }

    #[test]
    fn the_entry_starts_the_program_in_the_background_and_is_enabled() {
        let text = render(
            &command("/usr/bin/toolcrab", &["--background"]),
            "Toolcrab",
            "org.toolcrab.Toolcrab",
        )
        .unwrap();
        assert_eq!(
            text,
            "[Desktop Entry]
Type=Application
Name=Toolcrab
Exec=/usr/bin/toolcrab --background
TryExec=/usr/bin/toolcrab
Icon=org.toolcrab.Toolcrab
Terminal=false
X-GNOME-Autostart-enabled=true
"
        );
        let entry = parse(&text);
        assert!(entry.enabled);
        assert_eq!(
            entry.command,
            command("/usr/bin/toolcrab", &["--background"])
        );
    }

    #[test]
    fn reserved_characters_are_quoted_and_escaped_as_the_spec_says() {
        let exec = |program: &str| exec_line(&command(program, &[])).unwrap();
        assert_eq!(exec("/usr/bin/toolcrab"), "/usr/bin/toolcrab");
        assert_eq!(exec("/opt/My Tools/toolcrab"), "\"/opt/My Tools/toolcrab\"");
        assert_eq!(exec("/opt/100%/toolcrab"), "/opt/100%%/toolcrab");
        assert_eq!(exec("/opt/a&b/x"), "\"/opt/a&b/x\"");
        assert_eq!(exec("/opt/\"q\"/x"), "\"/opt/\\\\\"q\\\\\"/x\"");
        assert_eq!(exec("/opt/$HOME/x"), "\"/opt/\\\\$HOME/x\"");
        assert_eq!(
            exec("/opt/back\\slash"),
            "\"/opt/back\\\\\\\\slash\"",
            "four backslashes for one"
        );
        assert_eq!(exec("/opt/new\nline"), "\"/opt/new\\nline\"");
        assert_eq!(
            exec_line(&command("/x", &[""])).unwrap(),
            "/x \"\"",
            "an empty argument stays one"
        );
        assert!(exec_line(&command("/x\0y", &[])).is_err());
    }

    #[test]
    fn every_path_round_trips_through_the_exec_line() {
        let long = format!("/opt/{}/toolcrab", "deep/".repeat(300));
        let programs = [
            "/usr/bin/toolcrab",
            "/home/someone/My Apps/toolcrab",
            "/opt/Tom & Jerry's \"tools\"/<new>/100%/toolcrab",
            "/opt/Інструменти/ツール/toolcrab",
            "/opt/$HOME/`cmd`/a\\b/~/|;*?#()/x",
            "/opt/tab\there/new\nline/cr\rx",
            "/opt/%U/%%/x",
            long.as_str(),
        ];
        for program in programs {
            for args in [&["--background"][..], &[], &["a b", "", "%f"]] {
                let wanted = command(program, args);
                let text = render(&wanted, "Toolcrab", "org.toolcrab.Toolcrab").unwrap();
                assert_eq!(text.lines().count(), 8, "one line per key: {program:?}");
                assert_eq!(parse(&text).command, wanted, "{program:?} {args:?}");
            }
        }
    }

    #[test]
    fn a_desktop_tool_switching_it_off_reads_as_off_by_the_system() {
        let base = "[Desktop Entry]\nType=Application\nExec=/usr/bin/toolcrab --background\n";
        let cases = [
            ("", true),
            ("Hidden=true\n", false),
            ("Hidden=false\n", true),
            ("Hidden = true\n", false),
            ("X-GNOME-Autostart-enabled=false\n", false),
            ("X-GNOME-Autostart-enabled=true\n", true),
            ("X-GNOME-Autostart-enabled=true\nHidden=true\n", false),
            ("Hidden=True\n", true),
            ("# Hidden=true\n", true),
            ("[Desktop Action x]\nHidden=true\n", true),
        ];
        for (extra, enabled) in cases {
            let text = format!("{base}{extra}");
            assert_eq!(parse(&text).enabled, enabled, "{extra:?}");
        }
    }

    #[test]
    fn the_reader_takes_only_the_main_group_and_tolerates_other_layouts() {
        let text = "# made by a desktop tool\n\
                    [Desktop Action new]\nExec=/wrong\n\
                    [Desktop Entry]\r\nName[de]=Toolcrab\r\nExec = \"/opt/My Tools/toolcrab\" --background %U\r\n";
        assert_eq!(
            parse(text).command,
            command("/opt/My Tools/toolcrab", &["--background"])
        );
        let none = parse("[Desktop Entry]\nType=Application\n");
        assert_eq!(none.command, command("", &[]));
        assert!(none.enabled);
        assert_eq!(parse("").command, command("", &[]));
        assert_eq!(
            parse("Exec=/outside/a/group").command,
            command("", &[]),
            "a key before any group"
        );
    }

    #[test]
    fn the_exec_parser_handles_spacing_unquoted_escapes_and_a_dangling_quote() {
        assert_eq!(
            parse_exec("  /usr/bin/toolcrab   --background  "),
            command("/usr/bin/toolcrab", &["--background"])
        );
        assert_eq!(
            parse_exec("a\\sb"),
            command("a", &["b"]),
            "\\s is a space before the quoting rules"
        );
        assert_eq!(parse_exec("\"a\\sb\""), command("a b", &[]));
        assert_eq!(parse_exec("\"open"), command("open", &[]));
        assert_eq!(parse_exec("x %"), command("x", &[]));
        assert_eq!(parse_exec("tail\\"), command("tail\\", &[]));
        assert_eq!(parse_exec(""), command("", &[]));
    }

    fn program_of(exec: &str) -> EntryProgram {
        program(&format!("[Desktop Entry]\nExec={exec}\n"))
    }

    #[test]
    fn the_program_is_read_back_from_every_entry_written() {
        for path in [
            "/usr/bin/toolcrab",
            "/home/ann/My Apps/toolcrab",
            "/opt/Tom & Jerry's \"tools\"/<new>/100%/%U/toolcrab",
            "/opt/$HOME/`cmd`/a\\b/~/|;*?#()/Інструменти",
            "/opt/tab\there/new\nline",
        ] {
            for args in [&["--background"][..], &[], &["a b", "", "%f", "it's", "\""]] {
                let text = render(&command(path, args), "Toolcrab", "icon").unwrap();
                assert_eq!(
                    program(&text),
                    EntryProgram::Path(path.into()),
                    "{path:?} {args:?}"
                );
            }
        }
    }

    #[test]
    fn the_program_of_a_sane_entry_written_by_hand_is_read() {
        for (exec, path) in [
            ("  /usr/bin/toolcrab   --background %U", "/usr/bin/toolcrab"),
            ("\"/opt/My Tools/toolcrab\" %F", "/opt/My Tools/toolcrab"),
            ("/opt/\"My Tools\"/toolcrab", "/opt/My Tools/toolcrab"),
            ("/usr/bin/toolcrab --name=~/x;y", "/usr/bin/toolcrab"),
            ("/usr/bin/env A=1 /opt/toolcrab", "/usr/bin/env"),
            ("env A=1 /opt/toolcrab", "env"),
        ] {
            assert_eq!(program_of(exec), EntryProgram::Path(path.into()), "{exec}");
        }
        assert_eq!(
            program("[Desktop Entry]\nExec=/first\n[Desktop Action x]\nExec=/action\n"),
            EntryProgram::Path("/first".into())
        );
    }

    #[test]
    fn a_program_that_cannot_be_told_for_sure_is_not_understood() {
        for exec in [
            "",
            "   ",
            "%U",
            "%U /opt/toolcrab",
            "/opt/100%/toolcrab",
            "\"/opt/%Utools/toolcrab\"",
            "/opt/toolcrab%",
            "\"/opt/My Tools/toolcrab",
            "/opt/toolcrab \"open",
            "/opt/My\\\\ Tools/toolcrab",
            "/opt/My\\ Tools/toolcrab",
            "'/opt/My Tools/toolcrab'",
            "/opt/'My Tools'/toolcrab",
            "$HOME/toolcrab",
            "~/toolcrab",
        ] {
            assert_eq!(program_of(exec), EntryProgram::NotUnderstood, "{exec:?}");
        }
        for text in [
            "",
            "[Desktop Entry]\nType=Application\n",
            "Exec=/outside/a/group",
            "[Desktop Action x]\nExec=/action\n",
        ] {
            assert_eq!(program(text), EntryProgram::NotUnderstood, "{text:?}");
        }
    }

    #[test]
    fn the_file_lives_in_the_autostart_folder_of_the_config_home() {
        assert_eq!(
            autostart_file(Path::new("/home/someone/.config"), "org.toolcrab.Toolcrab"),
            Path::new("/home/someone/.config/autostart/org.toolcrab.Toolcrab.desktop")
        );
    }

    /// Decision record: `docs/adr/0019-unix-only-path-tests.md`.
    #[cfg(unix)]
    #[test]
    fn the_own_file_follows_the_config_home_and_defaults_to_dot_config_in_home() {
        let usual = "/home/me/.config/autostart/org.toolcrab.Toolcrab.desktop";
        for (config_home, file) in [
            (None, usual),
            (Some(""), usual),
            (Some("relative"), usual),
            (
                Some("/home/me/settings"),
                "/home/me/settings/autostart/org.toolcrab.Toolcrab.desktop",
            ),
            (
                Some("/mnt/config/"),
                "/mnt/config/autostart/org.toolcrab.Toolcrab.desktop",
            ),
        ] {
            let dirs = crate::xdg_dirs(|name| match name {
                "HOME" => Some("/home/me".into()),
                "XDG_CONFIG_HOME" => config_home.map(String::from),
                _ => None,
            })
            .unwrap();
            assert_eq!(own_file(&dirs).unwrap(), Path::new(file), "{config_home:?}");
        }
    }

    #[test]
    fn a_name_with_a_newline_stays_on_its_line() {
        let text = render(&command("/x", &[]), "Tool\ncrab", "icon").unwrap();
        assert!(text.contains("Name=Tool\\ncrab\n"), "{text}");
    }
}
