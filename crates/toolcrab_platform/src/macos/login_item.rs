//! Launch at login on macOS: a LaunchAgent, `~/Library/LaunchAgents/<id>.plist` with the id
//! [`ENTRY_ID`], that runs the executable inside the bundle at the next login. It is never loaded
//! with `launchctl` now, which would start a second instance. The plist is written as XML and read
//! back tolerantly (only `ProgramArguments`); System Settings → Login Items names it after
//! `AssociatedBundleIdentifiers`. Its switch there is read with
//! `SMAppService.statusForLegacyURL` (macOS 13+), Apple's API for a legacy LaunchAgent.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use objc2::{class, msg_send};
use objc2_foundation::NSURL;

use crate::APP_ID;
use crate::login_item::{
    ENTRY_ID, LoginCommand, LoginEntry, ProgramProblem, read_entry, remove_entry, write_entry,
};
use crate::os_entry::EntryProgram;
use crate::plist::{array_string, document, xml_text};

pub(crate) fn path() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(agent_file(Path::new(&home)))
}

/// The LaunchAgent of the user whose home folder is `home`.
fn agent_file(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{ENTRY_ID}.plist"))
}

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

/// `SMAppServiceStatusRequiresApproval`: the user switched the item off in Login Items.
const REQUIRES_APPROVAL: isize = 2;

pub(crate) fn read() -> Result<Option<LoginEntry>> {
    let path = path()?;
    let entry = read_entry(&path, parse)?;
    Ok(entry.map(|entry| LoginEntry {
        enabled: allowed(status(&path)),
        ..entry
    }))
}

pub(crate) fn read_program() -> Result<Option<EntryProgram>> {
    read_entry(&path()?, program)
}

/// The `SMAppServiceStatus` of the LaunchAgent at `path`; `None` when it cannot be asked.
fn status(path: &Path) -> Option<isize> {
    let url = NSURL::from_file_path(path)?;
    // SAFETY: a class method of SMAppService (macOS 13+, below the bundle's minimum) taking an
    // NSURL and returning an NSInteger.
    Some(unsafe { msg_send![class!(SMAppService), statusForLegacyURL: &*url] })
}

/// Whether Login Items lets an entry of `status` run; a status that cannot be read lets it.
fn allowed(status: Option<isize>) -> bool {
    status != Some(REQUIRES_APPROVAL)
}

pub(crate) fn write(command: &LoginCommand) -> Result<()> {
    write_entry(&path()?, &render(command, ENTRY_ID, APP_ID)?)
}

pub(crate) fn remove() -> Result<()> {
    remove_entry(&path()?)
}

/// The LaunchAgent for `command`, labelled `label` and associated with the bundle id `bundle`
/// (the build that wrote it, which Login Items names). The program
/// is the executable itself, not `open -a`: a start while Toolcrab runs then meets its
/// single-instance check, which exits quietly, instead of a reopen that opens the window.
/// [`ProgramProblem::TemporaryCopy`] for a temporary copy, and an error for a text that XML cannot hold ([`xml_text`]).
///
/// Decision record: `docs/adr/0015-running-program-path.md`.
fn render(command: &LoginCommand, label: &str, bundle: &str) -> Result<String> {
    let program = command.program_text()?;
    if program.contains("/AppTranslocation/") {
        return Err(ProgramProblem::TemporaryCopy.into());
    }
    let arguments: String = std::iter::once(program)
        .chain(command.args.iter().map(String::as_str))
        .map(array_string)
        .collect::<Result<_>>()?;
    let label = xml_text(label)?;
    let bundle = array_string(bundle)?;
    Ok(document(&format!(
        "\t<key>Label</key>\n\
         \t<string>{label}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         {arguments}\
         \t</array>\n\
         \t<key>AssociatedBundleIdentifiers</key>\n\
         \t<array>\n\
         {bundle}\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Interactive</string>\n"
    )))
}

/// The command in a LaunchAgent's `ProgramArguments`; an empty one when there is none (a
/// binary plist, another layout), which shows as stale.
fn parse(text: &str) -> LoginEntry {
    let mut words = text
        .split_once("<key>ProgramArguments</key>")
        .and_then(|(_, rest)| rest.trim_start().strip_prefix("<array>"))
        .and_then(|rest| rest.split_once("</array>"))
        .map(|(array, _)| strings(array))
        .unwrap_or_default()
        .into_iter();
    LoginEntry {
        command: LoginCommand {
            program: words.next().unwrap_or_default().into(),
            args: words.collect(),
        },
        enabled: true,
    }
}

/// The program that the LaunchAgent `text` starts: its `Program`, which launchd prefers, else the
/// first of its `ProgramArguments`. Not understood when neither is there as XML text, one is there
/// twice, or the text has a comment or a `CDATA` section, which may hide either.
fn program(text: &str) -> EntryProgram {
    let count = |part: &str| text.matches(part).count();
    if text.contains("<!--")
        || text.contains("<![CDATA[")
        || count("<key>Program</key>") > 1
        || count("<key>ProgramArguments</key>") > 1
    {
        return EntryProgram::NotUnderstood;
    }
    let named = match text.split_once("<key>Program</key>") {
        Some((_, rest)) => rest
            .trim_start()
            .strip_prefix("<string>")
            .and_then(|rest| rest.split_once("</string>"))
            .map(|(program, _)| unescape(program).into()),
        None => Some(parse(text).command.program),
    };
    named
        .filter(|program| !program.as_os_str().is_empty())
        .map_or(EntryProgram::NotUnderstood, EntryProgram::Path)
}

/// The text of each `<string>` in `array`, unescaped.
fn strings(array: &str) -> Vec<String> {
    array
        .split("<string>")
        .skip(1)
        .filter_map(|part| part.split_once("</string>"))
        .map(|(text, _)| unescape(text))
        .collect()
}

/// Undoes the five named entities and numeric ones (`&#38;`, `&#x26;`); anything else stays.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').and_then(|end| {
            let name = &rest[1..end];
            let char = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name
                    .strip_prefix("#x")
                    .map(|hex| u32::from_str_radix(hex, 16))
                    .or_else(|| name.strip_prefix('#').map(str::parse))
                    .and_then(Result::ok)
                    .and_then(char::from_u32),
            }?;
            Some((char, end + 1))
        });
        match decoded {
            Some((char, length)) => {
                out.push(char);
                rest = &rest[length..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "org.toolcrab.Toolcrab";
    const DEV: &str = "org.toolcrab.Toolcrab.dev";

    fn command(program: &str, args: &[&str]) -> LoginCommand {
        LoginCommand {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
        }
    }

    #[test]
    fn the_file_lives_in_the_launch_agents_of_the_home_folder() {
        assert_eq!(
            agent_file(Path::new("/Users/me")),
            Path::new("/Users/me/Library/LaunchAgents/org.toolcrab.Toolcrab.plist")
        );
    }

    #[test]
    fn the_agent_runs_the_bundled_program_at_load_with_the_bundle_named() {
        let text = render(
            &command(
                "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
                &["--background"],
            ),
            ID,
            DEV,
        )
        .unwrap();
        assert_eq!(
            text,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
\t<key>Label</key>
\t<string>org.toolcrab.Toolcrab</string>
\t<key>ProgramArguments</key>
\t<array>
\t\t<string>/Applications/Toolcrab.app/Contents/MacOS/toolcrab</string>
\t\t<string>--background</string>
\t</array>
\t<key>AssociatedBundleIdentifiers</key>
\t<array>
\t\t<string>org.toolcrab.Toolcrab.dev</string>
\t</array>
\t<key>RunAtLoad</key>
\t<true/>
\t<key>ProcessType</key>
\t<string>Interactive</string>
</dict>
</plist>
"
        );
        assert!(!text.contains("KeepAlive"), "a quit stays quit");
    }

    #[test]
    fn every_path_round_trips_through_the_xml() {
        let long = format!("/Applications/{}/Toolcrab.app", "a".repeat(900));
        let programs = [
            "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
            "/Applications/My Tools/Toolcrab.app/Contents/MacOS/toolcrab",
            "/Applications/Tom & Jerry's \"tools\"/<new>/100%/toolcrab",
            "/Applications/Інструменти/ツール/toolcrab",
            "/Applications/&amp;literal/toolcrab",
            "/Applications/a;b&#38;c/toolcrab",
            "/Applications/a\tb\nc\rd/toolcrab",
            long.as_str(),
        ];
        for program in programs {
            for args in [&["--background"][..], &[], &["a b", "<&>"]] {
                let wanted = command(program, args);
                let text = render(&wanted, ID, ID).unwrap();
                assert_eq!(parse(&text).command, wanted, "{program} {args:?}");
                assert!(parse(&text).enabled);
            }
        }
    }

    #[test]
    fn markup_in_a_path_is_escaped_and_never_ends_the_string() {
        let text = render(&command("/A</string><true/>&B", &[]), ID, ID).unwrap();
        assert!(text.contains("<string>/A&lt;/string&gt;&lt;true/&gt;&amp;B</string>"));
    }

    #[test]
    fn a_text_that_xml_cannot_hold_is_never_written() {
        let plain = "/opt/toolcrab";
        for (program, args, label, bundle) in [
            ("/opt/\u{1}", &[][..], ID, ID),
            (plain, &["a", "\u{1b}"], ID, ID),
            (plain, &[], "\0", ID),
            (plain, &[], ID, "\u{ffff}"),
        ] {
            let error = render(&command(program, args), label, bundle).unwrap_err();
            assert!(error.to_string().contains("XML"), "{error}");
        }
    }

    #[test]
    fn a_temporary_copy_is_never_registered() {
        let translocated =
            "/private/var/folders/xy/AppTranslocation/1234/d/Toolcrab.app/Contents/MacOS/toolcrab";
        let error = render(&command(translocated, &[]), ID, ID).unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&ProgramProblem::TemporaryCopy));
    }

    #[test]
    fn the_reader_takes_another_layout_and_gives_an_empty_command_without_arguments() {
        let other = "<plist><dict><key>RunAtLoad</key><true/>\n\
                     <key>ProgramArguments</key>\n  <array>\n    \
                     <string>/opt/toolcrab</string>\n    <string>--background</string>\n  \
                     </array><key>Label</key><string>x</string></dict></plist>";
        assert_eq!(
            parse(other).command,
            command("/opt/toolcrab", &["--background"])
        );
        for broken in [
            "",
            "bplist00\u{1}\u{2}",
            "<key>ProgramArguments</key><string>/opt/x</string>",
            "<key>ProgramArguments</key><array><string>/opt/x",
            "<key>Program</key><string>/opt/x</string>",
        ] {
            let entry = parse(broken);
            assert_eq!(entry.command, command("", &[]), "{broken:?}");
        }
    }

    #[test]
    fn the_program_is_read_back_from_every_agent_written() {
        for path in [
            "/Applications/Toolcrab.app/Contents/MacOS/toolcrab",
            "/Applications/Tom & Jerry's \"tools\"/<!-- new -->/100%/toolcrab",
            "/Applications/<key>Program</key>/Інструменти/toolcrab",
        ] {
            for args in [&["--background"][..], &[], &["<key>Program</key>"]] {
                let text = render(&command(path, args), ID, ID).unwrap();
                assert_eq!(program(&text), EntryProgram::Path(path.into()), "{text}");
            }
        }
    }

    #[test]
    fn the_program_key_wins_over_the_arguments_as_in_launchd() {
        let arguments =
            "<key>ProgramArguments</key><array><string>/opt/x</string><string>-b</string></array>";
        let program_key = "<key>Program</key>\n\t<string>/opt/a &amp; b</string>";
        for text in [
            format!("{arguments}{program_key}"),
            format!("{program_key}{arguments}"),
            program_key.to_string(),
        ] {
            assert_eq!(
                program(&text),
                EntryProgram::Path("/opt/a & b".into()),
                "{text}"
            );
        }
    }

    #[test]
    fn an_agent_whose_program_cannot_be_told_is_not_understood() {
        let arguments = "<key>ProgramArguments</key><array><string>/opt/x</string></array>";
        for text in [
            "",
            "bplist00\u{1}\u{2}",
            "<key>ProgramArguments</key><array></array>",
            "<key>ProgramArguments</key><array><string></string></array>",
            "<key>ProgramArguments</key><array><string>/opt/x",
            "<key>ProgramArguments</key><string>/opt/x</string>",
            &format!("<key>Program</key><true/>{arguments}"),
            &format!("<!-- {arguments} -->"),
            &format!("{arguments}<!-- edited -->"),
            &format!("{arguments}{arguments}"),
            "<key>Program</key><string><![CDATA[/opt/x]]></string>",
        ] {
            assert_eq!(program(text), EntryProgram::NotUnderstood, "{text:?}");
        }
    }

    #[test]
    fn entities_are_decoded_and_unknown_ones_kept() {
        assert_eq!(unescape("a&amp;b&lt;&gt;&quot;&apos;"), "a&b<>\"'");
        assert_eq!(unescape("&#38;&#x26;&#X26;"), "&&&#X26;");
        assert_eq!(
            unescape("&nbsp; & &; &#xZZ; 100%"),
            "&nbsp; & &; &#xZZ; 100%"
        );
        assert_eq!(unescape("tail&"), "tail&");
        assert_eq!(
            unescape("&#1114112;"),
            "&#1114112;",
            "past the last code point"
        );
        assert_eq!(unescape("Інструменти"), "Інструменти");
    }

    #[test]
    fn only_a_switch_turned_off_in_login_items_blocks_the_entry() {
        assert!(
            !allowed(Some(REQUIRES_APPROVAL)),
            "switched off by the user"
        );
        for status in [0, 1, 3] {
            assert!(
                allowed(Some(status)),
                "not registered, enabled, not found: {status}"
            );
        }
        assert!(allowed(None), "cannot be asked: as written");
    }
}
