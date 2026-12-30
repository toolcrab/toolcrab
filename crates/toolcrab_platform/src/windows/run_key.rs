//! Launch at login on Windows, the plain part: the command line of the `Run` value and reading
//! it back, and the `StartupApproved` record in which Task Manager and Settings keep their
//! switch for it. The registry is read and written elsewhere.

use anyhow::{Result, bail};

use crate::login_item::LoginCommand;
use crate::os_entry::EntryProgram;

/// `command` as a command line: the program always in quotes (a path cannot hold one), each
/// argument quoted as `CommandLineToArgvW` reads it back.
pub fn command_line(command: &LoginCommand) -> Result<String> {
    let program = command.program_text()?;
    if program.contains('"') || program.contains('\0') {
        bail!("the path {program} cannot be written into a command line");
    }
    let mut line = format!("\"{program}\"");
    for arg in &command.args {
        line.push(' ');
        line.push_str(&quote(arg));
    }
    Ok(line)
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let count = if c == '"' {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        quoted.extend(std::iter::repeat_n('\\', count));
        quoted.push(c);
        backslashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted + "\""
}

/// The command in a command line, as `CommandLineToArgvW` splits it: the program up to its
/// closing quote (or the first space), then the arguments.
pub fn parse_command_line(line: &str) -> LoginCommand {
    let line = line.trim_start();
    let (program, rest) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
        None => line.split_once([' ', '\t']).unwrap_or((line, "")),
    };
    LoginCommand {
        program: program.into(),
        args: split_args(rest),
    }
}

/// The program that the `Run` value `line` starts. Stricter than [`parse_command_line`]: Windows
/// tries an unquoted path with spaces at each space, so one is read only up to its first `.exe`
/// before a space or the end. Not understood without that, and when the opening quote has no
/// closing one that ends the word.
pub fn program(line: &str) -> EntryProgram {
    let line = line.trim_start();
    let ends_word = |rest: &str| rest.is_empty() || rest.starts_with([' ', '\t']);
    let program = match line.strip_prefix('"') {
        Some(quoted) => quoted
            .split_once('"')
            .filter(|(_, rest)| ends_word(rest))
            .map(|(program, _)| program),
        None => line
            .to_ascii_lowercase()
            .match_indices(".exe")
            .map(|(at, extension)| line.split_at(at + extension.len()))
            .find(|(_, rest)| ends_word(rest))
            .map(|(program, _)| program),
    };
    program
        .filter(|program| !program.is_empty() && !program.contains('"'))
        .map_or(EntryProgram::NotUnderstood, |program| {
            EntryProgram::Path(program.into())
        })
}

fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut arg: Option<String> = None;
    let mut quoted = false;
    let mut backslashes = 0;
    for c in text.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        if matches!(c, ' ' | '\t') && !quoted {
            if backslashes > 0 {
                arg.get_or_insert_default()
                    .extend(std::iter::repeat_n('\\', backslashes));
            }
            args.extend(arg.take());
        } else {
            let word = arg.get_or_insert_default();
            if c == '"' {
                word.extend(std::iter::repeat_n('\\', backslashes / 2));
                if backslashes % 2 == 1 {
                    word.push('"');
                } else {
                    quoted = !quoted;
                }
            } else {
                word.extend(std::iter::repeat_n('\\', backslashes));
                word.push(c);
            }
        }
        backslashes = 0;
    }
    if backslashes > 0 {
        arg.get_or_insert_default()
            .extend(std::iter::repeat_n('\\', backslashes));
    }
    args.extend(arg);
    args
}

/// Whether a `StartupApproved\Run` record leaves the entry on: its first byte is even (2, 6)
/// when on, odd (3, 7) when switched off. `None` for a record that is not the 12 bytes Windows
/// writes, which says nothing.
pub fn approved(record: &[u8]) -> Option<bool> {
    match record {
        [first, ..] if record.len() == 12 => Some(first % 2 == 0),
        _ => None,
    }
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

    const PROGRAM: &str = r"C:\Program Files\Toolcrab\toolcrab.exe";

    #[test]
    fn the_run_value_quotes_the_program_and_keeps_a_plain_argument_bare() {
        assert_eq!(
            command_line(&command(PROGRAM, &["--background"])).unwrap(),
            r#""C:\Program Files\Toolcrab\toolcrab.exe" --background"#
        );
        assert_eq!(
            command_line(&command(r"C:\Tools\toolcrab.exe", &[])).unwrap(),
            r#""C:\Tools\toolcrab.exe""#
        );
        assert!(command_line(&command(r#"C:\a"b\x.exe"#, &[])).is_err());
    }

    #[test]
    fn arguments_are_quoted_as_the_windows_parser_reads_them() {
        let line = |arg: &str| command_line(&command(r"C:\x.exe", &[arg])).unwrap();
        assert_eq!(line(""), r#""C:\x.exe" """#);
        assert_eq!(line("a b"), r#""C:\x.exe" "a b""#);
        assert_eq!(line(r#"say "hi""#), r#""C:\x.exe" "say \"hi\"""#);
        assert_eq!(
            line(r"C:\dir with space\"),
            r#""C:\x.exe" "C:\dir with space\\""#
        );
        assert_eq!(line(r"a\b"), r#""C:\x.exe" a\b"#, "no quote, no doubling");
    }

    #[test]
    fn every_command_round_trips_through_the_run_value() {
        let long = format!(r"C:\{}\toolcrab.exe", "Folder".repeat(80));
        let programs = [
            PROGRAM,
            r"C:\Tools\toolcrab.exe",
            r"C:\Users\someone\AppData\Local\Programs\Tom & Jerry <tools> 100%\toolcrab.exe",
            r"D:\Інструменти\ツール\toolcrab.exe",
            r"\\server\share\toolcrab.exe",
            long.as_str(),
        ];
        let arg_sets: [&[&str]; 4] = [
            &["--background"],
            &[],
            &["", "a b", r#"q"uote"#, r"end\", r"mid\\"],
            &[r#"\"#, r#"\\""#, "\t", "%PATH%"],
        ];
        for program in programs {
            for args in arg_sets {
                let wanted = command(program, args);
                let line = command_line(&wanted).unwrap();
                assert_eq!(parse_command_line(&line), wanted, "{line}");
            }
        }
    }

    #[test]
    fn a_value_written_by_hand_is_read_as_windows_reads_it() {
        assert_eq!(
            parse_command_line(r"C:\Tools\toolcrab.exe --background"),
            command(r"C:\Tools\toolcrab.exe", &["--background"]),
            "unquoted"
        );
        assert_eq!(
            parse_command_line(r#"  "C:\Program Files\Toolcrab\toolcrab.exe"   --background  "#),
            command(PROGRAM, &["--background"])
        );
        assert_eq!(
            parse_command_line(r#""C:\open\toolcrab.exe"#),
            command(r"C:\open\toolcrab.exe", &[]),
            "no closing quote"
        );
        assert_eq!(parse_command_line(""), command("", &[]));
        assert_eq!(
            parse_command_line(r#""C:\x.exe" a\\\"b c"#),
            command(r"C:\x.exe", &[r#"a\"b"#, "c"])
        );
    }

    #[test]
    fn the_program_is_read_back_from_every_run_value_written() {
        for path in [
            PROGRAM,
            r"D:\Інструменти\my.exe tools\toolcrab.exe",
            r"\\server\share\100% & more\toolcrab",
        ] {
            for args in [&["--background"][..], &[], &["", "a b", r#"q"uote"#]] {
                let line = command_line(&command(path, args)).unwrap();
                assert_eq!(program(&line), EntryProgram::Path(path.into()), "{line}");
            }
        }
    }

    #[test]
    fn an_unquoted_program_is_read_with_its_spaces_and_an_unclear_one_is_not_understood() {
        for (line, path) in [
            (
                r"C:\Program Files\Toolcrab\toolcrab.exe --background",
                PROGRAM,
            ),
            (r"  C:\Tools\TOOLCRAB.EXE", r"C:\Tools\TOOLCRAB.EXE"),
            (
                "C:\\a.exefiles\\toolcrab.exe\t-x b.exe",
                r"C:\a.exefiles\toolcrab.exe",
            ),
            (r#"C:\x.exe "a b""#, r"C:\x.exe"),
            (
                r"%LOCALAPPDATA%\toolcrab.exe",
                r"%LOCALAPPDATA%\toolcrab.exe",
            ),
        ] {
            assert_eq!(program(line), EntryProgram::Path(path.into()), "{line}");
        }
        for line in [
            "",
            "   ",
            r#""""#,
            r#""C:\open\toolcrab.exe"#,
            r#""C:\My Tools"\toolcrab.exe"#,
            r#"C:\"My Tools"\toolcrab.exe"#,
            r"C:\Program Files\Toolcrab\toolcrab --background",
            r"C:\Tools\toolcrab",
        ] {
            assert_eq!(program(line), EntryProgram::NotUnderstood, "{line:?}");
        }
    }

    #[test]
    fn the_startup_approved_record_says_on_off_or_nothing() {
        let record = |first: u8| {
            let mut bytes = [0u8; 12];
            bytes[0] = first;
            bytes
        };
        assert_eq!(approved(&record(0x02)), Some(true));
        assert_eq!(approved(&record(0x06)), Some(true));
        assert_eq!(approved(&record(0x03)), Some(false));
        assert_eq!(approved(&record(0x07)), Some(false));
        assert_eq!(approved(&record(0x00)), Some(true));
        assert_eq!(approved(&record(0xff)), Some(false));
        assert_eq!(approved(&[]), None, "empty");
        assert_eq!(approved(&[0x03]), None, "short");
        assert_eq!(approved(&[0x03; 11]), None, "one byte short");
        assert_eq!(approved(&[0x03; 13]), None, "long");
    }
}
