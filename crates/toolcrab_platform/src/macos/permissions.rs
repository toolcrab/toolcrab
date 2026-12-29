//! Taking back what the user allowed one app in Privacy & Security, with the system's `tccutil`.

use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Result, bail};

/// How long `tccutil` may run.
const LIMIT: Duration = Duration::from_secs(10);

/// Resets every permission `tccutil` knows of the app `bundle_id`, for this user. An error unless
/// it says that it reset them.
pub(crate) fn reset(bundle_id: &str) -> Result<()> {
    let output = crate::output_within(command(bundle_id), LIMIT)?;
    outcome(output.status.code(), &output.stdout, &output.stderr)
}

fn command(bundle_id: &str) -> Command {
    let mut command = Command::new("/usr/bin/tccutil");
    command
        .args(["reset", "All", bundle_id])
        .stdin(Stdio::null());
    command
}

/// What a finished `tccutil reset` did, by its exit `code` (`None`: ended by a signal) and output.
/// Success with nothing on `stdout` is an error: it exits so when it found no app to reset.
fn outcome(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<()> {
    if code == Some(0) && !stdout.trim_ascii().is_empty() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(stderr);
    let said = said.trim();
    match (code, said.is_empty()) {
        (_, false) => bail!("{said}"),
        (Some(0), true) => bail!("`tccutil` found no app to reset"),
        (Some(code), true) => bail!("`tccutil` ended with exit code {code}"),
        (None, true) => bail!("`tccutil` was ended by a signal"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DONE: &[u8] = b"Successfully reset All approval status for org.example.App\n";

    fn error(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> String {
        outcome(code, stdout, stderr).unwrap_err().to_string()
    }

    #[test]
    fn the_reset_names_the_system_tool_every_service_and_only_the_given_app() {
        for id in ["org.example.App", "org.example.App.dev", "with space", ""] {
            let command = command(id);
            assert_eq!(command.get_program(), "/usr/bin/tccutil");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["reset", "All", id],
                "without the last one it would reset every app"
            );
        }
    }

    #[test]
    fn a_reset_that_the_tool_reports_is_done() {
        outcome(Some(0), DONE, b"").unwrap();
        outcome(Some(0), &DONE.repeat(2), b"").unwrap();
        outcome(Some(0), DONE, b"a warning\n").unwrap();
    }

    #[test]
    fn success_without_a_word_reset_nothing_and_is_a_failure() {
        for stdout in [&b""[..], b"\n", b" \n\t"] {
            let error = error(Some(0), stdout, b"");
            assert!(error.contains("no app"), "{error}");
        }
    }

    #[test]
    fn a_failure_gives_the_reason_of_the_tool() {
        let unknown = "tccutil: No such bundle identifier \"org.example.App\": The operation \
                       couldn\u{2019}t be completed. (OSStatus error -10814.)";
        assert_eq!(
            error(Some(64), b"", format!("{unknown}\n").as_bytes()),
            unknown
        );
        let second = b"tccutil: Failed to reset All approval status for org.example.App\n";
        assert_eq!(
            error(Some(70), DONE, second),
            "tccutil: Failed to reset All approval status for org.example.App",
            "one copy was reset, the next was not"
        );
    }

    #[test]
    fn a_failure_without_a_reason_names_the_exit() {
        assert!(error(Some(1), b"", b" \n").contains("exit code 1"));
        assert!(error(None, DONE, b"").contains("signal"));
        assert!(error(Some(70), b"", b"\xff").contains('\u{fffd}'));
    }
}
