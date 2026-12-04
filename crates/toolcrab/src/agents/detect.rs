//! Which agents are installed, where each one's program is and where its config file lives.
//! A program is looked for, stopping at the first hit: on `PATH` (on Windows with each
//! `PATHEXT` extension), in well-known install folders, for Codex in the ChatGPT app (macOS),
//! and last, on macOS and Linux, through the user's login shell, once for every program still
//! missing: a GUI app does not inherit the shell's `PATH` (nvm, custom profiles).
//! Detection runs no agent program and writes nothing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{AGENTS, AgentId, Os, System, claude_desktop_dir, env_dir, home, is_absolute};

/// How long the login shell may take to answer.
pub(super) const SHELL_TIMEOUT: Duration = Duration::from_secs(3);

/// `PATHEXT` when it is unset or empty.
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The Codex CLI inside the ChatGPT app, below an `Applications` folder.
const CHATGPT_CODEX: [&str; 6] = [
    "ChatGPT.app",
    "Contents",
    "Resources",
    "codex-cli",
    "bin",
    "codex",
];

/// Where a program was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Path,
    /// A well-known install folder not on this process's `PATH`.
    KnownDir,
    /// Inside another app's bundle (Codex in ChatGPT.app).
    AppBundle,
    /// Reported by the user's login shell.
    LoginShell,
}

/// A program's path and where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub source: Source,
}

/// One agent on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub id: AgentId,
    pub installed: bool,
    /// The agent's CLI when it has one and it was found.
    pub program: Option<Found>,
    /// The config file, overrides applied; it may not exist. `None` without a home folder.
    pub config: Option<PathBuf>,
    /// The ChatGPT desktop app is installed and shares this agent's config (Codex on macOS),
    /// so one Connect covers both.
    pub chatgpt_app: bool,
}

/// Every agent of `AGENTS`, in its order. Blocking: it checks files and may wait up to
/// `SHELL_TIMEOUT` for the login shell, so it must never run on the UI thread.
pub fn detect(os: Os, system: &dyn System) -> Vec<Detection> {
    let mut programs: Vec<Option<Found>> = AGENTS
        .iter()
        .map(|agent| {
            agent
                .program
                .and_then(|name| find_without_shell(os, system, name))
        })
        .collect();
    if os != Os::Windows {
        let missing: Vec<&str> = AGENTS
            .iter()
            .zip(&programs)
            .filter(|(_, found)| found.is_none())
            .filter_map(|(agent, _)| agent.program)
            .collect();
        let answers = ask_login_shell(os, system, &missing);
        for (agent, found) in AGENTS.iter().zip(&mut programs) {
            if found.is_none()
                && let Some((_, path)) = answers
                    .iter()
                    .find(|(name, _)| Some(*name) == agent.program)
            {
                *found = Some(Found {
                    path: path.clone(),
                    source: Source::LoginShell,
                });
            }
        }
    }
    AGENTS
        .iter()
        .zip(programs)
        .map(|(agent, program)| Detection {
            id: agent.id,
            installed: match agent.program {
                Some(_) => program.is_some(),
                None => claude_desktop_installed(os, system),
            },
            program,
            config: agent.config_file(os, system),
            chatgpt_app: agent.id == AgentId::Codex && chatgpt_installed(os, system),
        })
        .collect()
}

/// The program `name` on `PATH`, in a known folder or (Codex, macOS) in the ChatGPT app.
fn find_without_shell(os: Os, system: &dyn System, name: &str) -> Option<Found> {
    let files = file_names(os, system, name);
    let in_dirs = |dirs: Vec<PathBuf>, source: Source| {
        dirs.iter()
            .flat_map(|dir| files.iter().map(move |file| dir.join(file)))
            .find(|path| system.is_program(path))
            .map(|path| Found { path, source })
    };
    in_dirs(path_dirs(os, system), Source::Path)
        .or_else(|| in_dirs(known_dirs(os, system), Source::KnownDir))
        .or_else(|| {
            if os == Os::Mac && name == "codex" {
                chatgpt_codex(os, system)
            } else {
                None
            }
        })
}

/// The file names `name` may have: itself, on Windows itself with each `PATHEXT` extension.
fn file_names(os: Os, system: &dyn System, name: &str) -> Vec<String> {
    if os != Os::Windows {
        return vec![name.to_string()];
    }
    let pathext = system
        .env("PATHEXT")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_PATHEXT.to_string());
    pathext
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| format!("{name}{}", ext.to_ascii_lowercase()))
        .collect()
}

/// The absolute folders of this process's `PATH`; on Windows a folder may be in quotes.
fn path_dirs(os: Os, system: &dyn System) -> Vec<PathBuf> {
    let separator = if os == Os::Windows { ';' } else { ':' };
    system
        .env("PATH")
        .unwrap_or_default()
        .split(separator)
        .map(|dir| match os {
            Os::Windows => dir
                .strip_prefix('"')
                .and_then(|dir| dir.strip_suffix('"'))
                .unwrap_or(dir),
            Os::Mac | Os::Linux => dir,
        })
        .filter(|dir| is_absolute(os, dir))
        .map(PathBuf::from)
        .collect()
}

/// Folders where installers put agent CLIs, in the order they are searched.
pub(super) fn known_dirs(os: Os, system: &dyn System) -> Vec<PathBuf> {
    let home = home(system, os);
    let in_home = |parts: &[&str]| {
        home.as_ref().map(|home| {
            parts
                .iter()
                .fold(home.clone(), |path, part| path.join(part))
        })
    };
    let fixed = |path: &str| Some(PathBuf::from(path));
    let dirs = match os {
        Os::Windows => vec![
            in_home(&[".local", "bin"]),
            env_dir(system, os, "APPDATA").map(|dir| dir.join("npm")),
        ],
        Os::Mac | Os::Linux => {
            let mut dirs = vec![
                in_home(&[".local", "bin"]),
                fixed("/opt/homebrew/bin"),
                fixed("/usr/local/bin"),
                in_home(&[".npm-global", "bin"]),
                in_home(&[".bun", "bin"]),
                in_home(&[".opencode", "bin"]),
            ];
            if os == Os::Linux {
                dirs.push(fixed("/home/linuxbrew/.linuxbrew/bin"));
            }
            dirs
        }
    };
    dirs.into_iter().flatten().collect()
}

/// The Codex CLI in `/Applications/ChatGPT.app`, else in `~/Applications`.
fn chatgpt_codex(os: Os, system: &dyn System) -> Option<Found> {
    applications(os, system)
        .into_iter()
        .map(|dir| CHATGPT_CODEX.iter().fold(dir, |path, part| path.join(part)))
        .find(|path| system.is_program(path))
        .map(|path| Found {
            path,
            source: Source::AppBundle,
        })
}

/// The ChatGPT app in `/Applications` or `~/Applications` (macOS only).
fn chatgpt_installed(os: Os, system: &dyn System) -> bool {
    os == Os::Mac
        && applications(os, system)
            .iter()
            .any(|dir| system.exists(&dir.join(CHATGPT_CODEX[0])))
}

/// macOS's `/Applications`, then `~/Applications`.
fn applications(os: Os, system: &dyn System) -> Vec<PathBuf> {
    let user = home(system, os).map(|home| home.join("Applications"));
    std::iter::once(PathBuf::from("/Applications"))
        .chain(user)
        .collect()
}

/// Claude Desktop has no CLI: the app on macOS, else its install or config folder.
fn claude_desktop_installed(os: Os, system: &dyn System) -> bool {
    let candidates: Vec<PathBuf> = match os {
        Os::Mac => applications(os, system)
            .into_iter()
            .map(|dir| dir.join("Claude.app"))
            .collect(),
        Os::Windows => [
            env_dir(system, os, "LOCALAPPDATA").map(|dir| dir.join("AnthropicClaude")),
            claude_desktop_dir(system, os),
        ]
        .into_iter()
        .flatten()
        .collect(),
        Os::Linux => claude_desktop_dir(system, os).into_iter().collect(),
    };
    candidates.iter().any(|path| system.exists(path))
}

/// Asks the login shell (`$SHELL`) once where each of `names` is; the names are table constants.
/// Returns the names it found with their paths.
fn ask_login_shell<'a>(os: Os, system: &dyn System, names: &[&'a str]) -> Vec<(&'a str, PathBuf)> {
    let Some(shell) = login_shell_program(os, system).filter(|_| !names.is_empty()) else {
        return Vec::new();
    };
    let script = names
        .iter()
        .map(|name| format!("command -v {name}"))
        .collect::<Vec<_>>()
        .join("; ");
    let Some(output) = system.login_shell(&shell, &script) else {
        return Vec::new();
    };
    parse_shell_output(os, system, &output, names)
}

/// The user's login shell (`$SHELL`) when it is an absolute path to a program.
fn login_shell_program(os: Os, system: &dyn System) -> Option<PathBuf> {
    system
        .env("SHELL")
        .filter(|shell| is_absolute(os, shell))
        .map(PathBuf::from)
        .filter(|shell| system.is_program(shell))
}

/// What the login shell exports for each of `names` (table constants), asked once; only
/// absolute paths count. Empty on Windows, without a shell, or when it fails or times out.
pub(super) fn login_shell_env(
    os: Os,
    system: &dyn System,
    names: &[&str],
) -> Vec<(String, String)> {
    let Some(shell) =
        login_shell_program(os, system).filter(|_| os != Os::Windows && !names.is_empty())
    else {
        return Vec::new();
    };
    // `printenv` sees only exported variables, as the agent started from the shell does.
    let script = names
        .iter()
        .map(|name| format!("printf '{ENV_MARK}%s=' {name}; printenv {name} || echo"))
        .collect::<Vec<_>>()
        .join("; ");
    let Some(output) = system.login_shell(&shell, &script) else {
        return Vec::new();
    };
    parse_shell_env(os, &output, names)
}

/// Starts each line `login_shell_env` asks for, to tell it from what start-up files print.
const ENV_MARK: &str = "toolcrab-env:";

/// The value of the first `<ENV_MARK><name>=<value>` line for each of `names`, when absolute.
fn parse_shell_env(os: Os, output: &str, names: &[&str]) -> Vec<(String, String)> {
    let mut seen: Vec<&str> = Vec::new();
    let mut found = Vec::new();
    for line in output.lines() {
        let Some((name, value)) = line
            .strip_prefix(ENV_MARK)
            .and_then(|rest| rest.split_once('='))
        else {
            continue;
        };
        if names.contains(&name) && !seen.contains(&name) {
            seen.push(name);
            if is_absolute(os, value) {
                found.push((name.to_string(), value.to_string()));
            }
        }
    }
    found
}

/// The first line for each of `names` that is an absolute path to a program file named so;
/// start-up files print other text, and `command -v` prints aliases and function names as is.
fn parse_shell_output<'a>(
    os: Os,
    system: &dyn System,
    output: &str,
    names: &[&'a str],
) -> Vec<(&'a str, PathBuf)> {
    let mut found: Vec<(&str, PathBuf)> = Vec::new();
    for line in output.lines() {
        if !is_absolute(os, line) {
            continue;
        }
        let path = Path::new(line);
        let Some(name) = names
            .iter()
            .find(|name| path.file_name().is_some_and(|file| file == **name))
        else {
            continue;
        };
        if !found.iter().any(|(known, _)| known == name) && system.is_program(path) {
            found.push((name, path.to_path_buf()));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::tests::{FakeSystem, under, windows_home};
    use super::*;

    fn found(detections: &[Detection], id: AgentId) -> Option<Found> {
        detections
            .iter()
            .find(|detection| detection.id == id)
            .unwrap()
            .program
            .clone()
    }

    fn installed(detections: &[Detection]) -> Vec<AgentId> {
        detections
            .iter()
            .filter(|detection| detection.installed)
            .map(|detection| detection.id)
            .collect()
    }

    fn at(path: &str, source: Source) -> Option<Found> {
        Some(Found {
            path: PathBuf::from(path),
            source,
        })
    }

    fn mac() -> FakeSystem {
        FakeSystem::default()
            .env("HOME", "/Users/me")
            .env("PATH", "/usr/bin:/bin")
    }

    #[test]
    fn nothing_installed_finds_nothing_and_asks_the_shell_once_for_all_programs() {
        let system = mac().env("SHELL", "/bin/zsh").program("/bin/zsh");
        let detections = detect(Os::Mac, &system);
        assert_eq!(detections.len(), AGENTS.len());
        assert!(installed(&detections).is_empty());
        let calls = system.shell_calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, PathBuf::from("/bin/zsh"));
        assert_eq!(
            calls[0].1,
            "command -v claude; command -v codex; command -v opencode; command -v hermes"
        );
        let codex = detections.iter().find(|d| d.id == AgentId::Codex).unwrap();
        assert_eq!(
            codex.config,
            Some(
                PathBuf::from("/Users/me")
                    .join(".codex")
                    .join("config.toml")
            ),
            "the config path is given also when not installed"
        );
    }

    #[test]
    fn path_wins_over_known_folders_and_the_shell_is_asked_only_for_the_rest() {
        let system = mac()
            .env("SHELL", "/bin/zsh")
            .program("/bin/zsh")
            .program("/usr/bin/claude")
            .program("/opt/homebrew/bin/claude")
            .program("/opt/homebrew/bin/opencode")
            .program("/Users/me/.local/bin/hermes");
        let detections = detect(Os::Mac, &system);
        assert_eq!(
            found(&detections, AgentId::ClaudeCode),
            at("/usr/bin/claude", Source::Path)
        );
        assert_eq!(
            found(&detections, AgentId::OpenCode),
            at("/opt/homebrew/bin/opencode", Source::KnownDir)
        );
        assert_eq!(
            found(&detections, AgentId::Hermes),
            at("/Users/me/.local/bin/hermes", Source::KnownDir)
        );
        assert_eq!(system.shell_calls.borrow()[0].1, "command -v codex");
    }

    #[test]
    fn known_folders_are_searched_in_order() {
        let system = mac()
            .program("/usr/local/bin/opencode")
            .program("/Users/me/.opencode/bin/opencode")
            .program("/Users/me/.bun/bin/claude")
            .program("/Users/me/.npm-global/bin/claude");
        let detections = detect(Os::Mac, &system);
        assert_eq!(
            found(&detections, AgentId::OpenCode),
            at("/usr/local/bin/opencode", Source::KnownDir)
        );
        assert_eq!(
            found(&detections, AgentId::ClaudeCode),
            at("/Users/me/.npm-global/bin/claude", Source::KnownDir)
        );
    }

    #[test]
    fn linuxbrew_is_a_known_folder_on_linux_only() {
        let system = mac().program("/home/linuxbrew/.linuxbrew/bin/hermes");
        let linux = detect(Os::Linux, &system);
        assert_eq!(
            found(&linux, AgentId::Hermes),
            at("/home/linuxbrew/.linuxbrew/bin/hermes", Source::KnownDir)
        );
        assert_eq!(found(&detect(Os::Mac, &system), AgentId::Hermes), None);
    }

    #[test]
    fn a_file_that_is_not_a_program_and_relative_path_folders_do_not_count() {
        let system = mac()
            .env("PATH", "bin:.::/usr/bin")
            .path("/usr/bin/claude")
            .program("bin/claude")
            .program("claude");
        assert_eq!(found(&detect(Os::Mac, &system), AgentId::ClaudeCode), None);
    }

    #[test]
    fn codex_is_found_in_the_chatgpt_app_on_macos_after_the_folders() {
        let bundled = "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";
        let user_bundled =
            "/Users/me/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";
        let system = mac().program(bundled).program(user_bundled);
        assert_eq!(
            found(&detect(Os::Mac, &system), AgentId::Codex),
            at(bundled, Source::AppBundle)
        );
        let only_user = mac().program(user_bundled);
        assert_eq!(
            found(&detect(Os::Mac, &only_user), AgentId::Codex),
            at(user_bundled, Source::AppBundle)
        );
        assert_eq!(
            found(&detect(Os::Linux, &system), AgentId::Codex),
            None,
            "macOS only"
        );
        let on_path = mac().program(bundled).program("/usr/bin/codex");
        assert_eq!(
            found(&detect(Os::Mac, &on_path), AgentId::Codex),
            at("/usr/bin/codex", Source::Path)
        );
    }

    #[test]
    fn the_chatgpt_app_is_noted_on_codex_only_and_on_macos_only() {
        let chatgpt_app = |os: Os, system: &FakeSystem| {
            detect(os, system)
                .into_iter()
                .filter(|detection| detection.chatgpt_app)
                .map(|detection| detection.id)
                .collect::<Vec<_>>()
        };
        let app = mac().path("/Applications/ChatGPT.app");
        assert_eq!(chatgpt_app(Os::Mac, &app), [AgentId::Codex]);
        let user_app = mac().path(PathBuf::from("/Users/me/Applications").join("ChatGPT.app"));
        assert_eq!(chatgpt_app(Os::Mac, &user_app), [AgentId::Codex]);
        assert!(chatgpt_app(Os::Mac, &mac()).is_empty(), "no app");
        assert!(chatgpt_app(Os::Linux, &app).is_empty(), "macOS only");
        assert!(
            chatgpt_app(Os::Mac, &mac().path("/Applications/ChatGPT")).is_empty(),
            "only the app bundle counts"
        );
        let with_cli = mac()
            .path("/Applications/ChatGPT.app")
            .program("/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex");
        let codex = detect(Os::Mac, &with_cli)
            .into_iter()
            .find(|detection| detection.id == AgentId::Codex)
            .unwrap();
        assert!(codex.installed && codex.chatgpt_app, "the app's own CLI");
    }

    fn shell_env(os: Os, output: Option<&str>, names: &[&str]) -> (Vec<(String, String)>, usize) {
        let mut system = mac().env("SHELL", "/bin/zsh").program("/bin/zsh");
        system.shell_output = output.map(str::to_string);
        let found = login_shell_env(os, &system, names);
        (found, system.shell_calls.borrow().len())
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn the_login_shell_gives_what_it_exports_once() {
        let names = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "HERMES_HOME"];
        let output = "Welcome back!\n\
            toolcrab-env:CLAUDE_CONFIG_DIR=/Users/me/.claude-work\n\
            toolcrab-env:CODEX_HOME=\n\
            toolcrab-env:HERMES_HOME=/Users/me/my hermes=1\n";
        let (found, calls) = shell_env(Os::Mac, Some(output), &names);
        assert_eq!(
            found,
            pairs(&[
                ("CLAUDE_CONFIG_DIR", "/Users/me/.claude-work"),
                ("HERMES_HOME", "/Users/me/my hermes=1"),
            ])
        );
        assert_eq!(calls, 1, "one shell for every name");
        let mut system = mac().env("SHELL", "/bin/zsh").program("/bin/zsh");
        system.shell_output = Some(String::new());
        login_shell_env(Os::Mac, &system, &names);
        let script = &system.shell_calls.borrow()[0].1;
        for name in names {
            assert!(script.contains(&format!("printenv {name}")), "{script}");
        }
    }

    #[test]
    fn only_marked_absolute_first_answers_count() {
        let names = ["CODEX_HOME", "HERMES_HOME"];
        let output = "CODEX_HOME=/not/marked\n\
            toolcrab-env:CODEX_HOME=relative/codex\n\
            toolcrab-env:CODEX_HOME=/second/answer\n\
            toolcrab-env:OTHER=/not/asked\n\
            toolcrab-env:HERMES_HOME=~/hermes\n\
            toolcrab-env:HERMES_HOME\n";
        assert_eq!(shell_env(Os::Linux, Some(output), &names).0, []);
    }

    #[test]
    fn no_usable_shell_means_no_shell_values() {
        let names = ["CODEX_HOME"];
        let output = Some("toolcrab-env:CODEX_HOME=/s/codex\n");
        assert_eq!(
            shell_env(Os::Windows, output, &names),
            (vec![], 0),
            "Windows"
        );
        assert_eq!(
            shell_env(Os::Mac, output, &[]),
            (vec![], 0),
            "nothing to ask"
        );
        assert_eq!(
            shell_env(Os::Mac, None, &names),
            (vec![], 1),
            "failed or too slow"
        );
        let mut no_shell = mac();
        no_shell.shell_output = output.map(str::to_string);
        assert_eq!(login_shell_env(Os::Mac, &no_shell, &names), []);
        assert!(no_shell.shell_calls.borrow().is_empty(), "no $SHELL");
        let relative = mac().env("SHELL", "zsh").program("zsh");
        assert_eq!(login_shell_env(Os::Mac, &relative, &names), []);
    }

    #[test]
    fn the_login_shell_finds_what_a_gui_path_misses() {
        let mut system = mac()
            .env("SHELL", "/bin/zsh")
            .program("/bin/zsh")
            .program("/Users/me/.nvm/versions/node/v22/bin/codex")
            .program("/opt/x/claude");
        system.shell_output = Some(
            "Welcome back!\n/Users/me/.nvm/versions/node/v22/bin/codex\nclaude: aliased to /opt/x/claude\n"
                .into(),
        );
        let detections = detect(Os::Mac, &system);
        assert_eq!(
            found(&detections, AgentId::Codex),
            at(
                "/Users/me/.nvm/versions/node/v22/bin/codex",
                Source::LoginShell
            )
        );
        assert_eq!(found(&detections, AgentId::ClaudeCode), None);
        assert_eq!(installed(&detections), vec![AgentId::Codex]);
    }

    #[test]
    fn shell_lines_must_be_absolute_existing_programs_with_the_asked_name() {
        let system = FakeSystem::default()
            .program("/a/codex")
            .program("/b/codex")
            .program("/a/other")
            .path("/c/claude");
        let output =
            "  /a/codex\nalias codex=/a/codex\ncodex\n/a/other\n/c/claude\n/b/codex\n/a/codex\n";
        let names = ["claude", "codex"];
        assert_eq!(
            parse_shell_output(Os::Linux, &system, output, &names),
            vec![("codex", PathBuf::from("/b/codex"))],
            "the first good line per name wins; a file that is no program does not count"
        );
        assert!(parse_shell_output(Os::Linux, &system, "", &names).is_empty());
    }

    #[test]
    fn the_shell_is_not_asked_without_a_usable_shell_or_on_windows_or_when_all_are_found() {
        for system in [
            mac(),
            mac().env("SHELL", "zsh").program("zsh"),
            mac().env("SHELL", "/bin/zsh"),
        ] {
            detect(Os::Mac, &system);
            assert!(system.shell_calls.borrow().is_empty());
        }
        let windows = FakeSystem::default()
            .env("USERPROFILE", r"C:\Users\me")
            .env("SHELL", "/bin/zsh")
            .program("/bin/zsh");
        detect(Os::Windows, &windows);
        assert!(windows.shell_calls.borrow().is_empty());
        let all = ["claude", "codex", "opencode", "hermes"].iter().fold(
            mac().env("SHELL", "/bin/zsh").program("/bin/zsh"),
            |system, name| system.program(format!("/usr/bin/{name}")),
        );
        detect(Os::Linux, &all);
        assert!(all.shell_calls.borrow().is_empty());
    }

    #[test]
    fn a_shell_that_prints_only_noise_finds_nothing() {
        let mut system = mac().env("SHELL", "/bin/zsh").program("/bin/zsh");
        system.shell_output = Some("Welcome back!\n\nclaude not found\n".into());
        assert!(installed(&detect(Os::Linux, &system)).is_empty());
        assert_eq!(system.shell_calls.borrow().len(), 1);
    }

    fn windows() -> FakeSystem {
        windows_home()
            .env("LOCALAPPDATA", r"C:\Users\me\AppData\Local")
            .env("PATH", r"C:\Windows;relative;C:\Tools")
    }

    fn win(dir: &str, file: &str) -> PathBuf {
        under(dir, &[file])
    }

    #[test]
    fn a_quoted_windows_path_folder_is_used_without_its_quotes() {
        let system = windows()
            .env("PATH", r#"C:\Windows;"C:\Tools\bin";"relative""#)
            .program(win(r"C:\Tools\bin", "claude.exe"))
            .program(win("relative", "codex.exe"));
        let detections = detect(Os::Windows, &system);
        assert_eq!(
            found(&detections, AgentId::ClaudeCode),
            Some(Found {
                path: win(r"C:\Tools\bin", "claude.exe"),
                source: Source::Path
            })
        );
        assert_eq!(found(&detections, AgentId::Codex), None);
    }

    #[test]
    fn windows_path_honours_pathext_and_its_order() {
        let system = windows()
            .env("PATHEXT", ".EXE;.CMD")
            .program(win(r"C:\Tools", "claude.cmd"))
            .program(win(r"C:\Tools", "claude.exe"))
            .program(win(r"C:\Tools", "codex"))
            .program(win("relative", "opencode.exe"));
        let detections = detect(Os::Windows, &system);
        assert_eq!(
            found(&detections, AgentId::ClaudeCode),
            Some(Found {
                path: win(r"C:\Tools", "claude.exe"),
                source: Source::Path
            })
        );
        assert_eq!(
            found(&detections, AgentId::Codex),
            None,
            "no extension, no program"
        );
        assert_eq!(
            found(&detections, AgentId::OpenCode),
            None,
            "relative folder"
        );
    }

    #[test]
    fn windows_without_pathext_uses_the_default_extensions() {
        let system = windows().program(win(r"C:\Windows", "hermes.cmd"));
        assert_eq!(
            found(&detect(Os::Windows, &system), AgentId::Hermes),
            Some(Found {
                path: win(r"C:\Windows", "hermes.cmd"),
                source: Source::Path
            })
        );
        assert_eq!(
            file_names(Os::Windows, &windows().env("PATHEXT", ""), "x"),
            vec!["x.com", "x.exe", "x.bat", "x.cmd"]
        );
    }

    #[test]
    fn windows_known_folders_are_local_bin_then_npm() {
        let local_bin = PathBuf::from(r"C:\Users\me").join(".local").join("bin");
        let npm = PathBuf::from(r"C:\Users\me\AppData\Roaming").join("npm");
        let system = windows()
            .program(local_bin.join("claude.exe"))
            .program(npm.join("claude.cmd"))
            .program(npm.join("codex.cmd"));
        let detections = detect(Os::Windows, &system);
        assert_eq!(
            found(&detections, AgentId::ClaudeCode),
            Some(Found {
                path: local_bin.join("claude.exe"),
                source: Source::KnownDir
            })
        );
        assert_eq!(
            found(&detections, AgentId::Codex),
            Some(Found {
                path: npm.join("codex.cmd"),
                source: Source::KnownDir
            })
        );
    }

    #[test]
    fn claude_desktop_is_the_app_on_macos_and_a_folder_elsewhere() {
        let desktop = |os: Os, system: &FakeSystem| {
            installed(&detect(os, system)).contains(&AgentId::ClaudeDesktop)
        };
        assert!(desktop(Os::Mac, &mac().path("/Applications/Claude.app")));
        assert!(desktop(
            Os::Mac,
            &mac().path(PathBuf::from("/Users/me/Applications").join("Claude.app"))
        ));
        assert!(!desktop(
            Os::Mac,
            &mac().path(PathBuf::from(
                "/Users/me/Library/Application Support/Claude"
            ))
        ));
        assert!(!desktop(Os::Mac, &mac()));

        let linux_dir = PathBuf::from("/Users/me").join(".config").join("Claude");
        assert!(desktop(Os::Linux, &mac().path(&linux_dir)));
        assert!(desktop(
            Os::Linux,
            &mac()
                .env("XDG_CONFIG_HOME", "/x")
                .path(PathBuf::from("/x").join("Claude"))
        ));
        assert!(!desktop(Os::Linux, &mac()));

        let install = PathBuf::from(r"C:\Users\me\AppData\Local").join("AnthropicClaude");
        let config = PathBuf::from(r"C:\Users\me\AppData\Roaming").join("Claude");
        assert!(desktop(Os::Windows, &windows().path(install)));
        assert!(desktop(Os::Windows, &windows().path(config)));
        assert!(!desktop(Os::Windows, &windows()));

        let detections = detect(Os::Mac, &mac().path("/Applications/Claude.app"));
        assert_eq!(
            found(&detections, AgentId::ClaudeDesktop),
            None,
            "no program to find"
        );
    }

    #[test]
    #[ignore = "reads this machine and starts the login shell"]
    fn this_machine() {
        for detection in detect(Os::CURRENT, &super::super::RealSystem) {
            println!("{detection:?}");
        }
    }
}
