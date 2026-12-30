use toolcrab_core::fault::Fault;

use super::*;
use crate::agents::AgentId;
use crate::agents::config_file::Unwritten;
use crate::agents::connect::Status;

const RAW: &str = "raw detail (os error 13)";
const SAID: &str = "no such server";
const CONFIG: &str = "/home/me/agent.json";

fn fault(cause: fault::Cause) -> Fault {
    Fault {
        cause,
        reason: RAW.into(),
    }
}

/// Every error of a config file, with each cause.
fn file_errors() -> Vec<FileError> {
    let path = || CONFIG.into();
    let unreadable = fault::Cause::ALL.map(|cause| FileError::Unreadable {
        path: path(),
        fault: fault(cause),
    });
    let unwritable = fault::Cause::ALL.map(|cause| FileError::Unwritable {
        path: path(),
        why: Unwritten::Failed(fault(cause)),
    });
    let others = [
        FileError::NoPath,
        FileError::NoFolder(path()),
        FileError::NotUtf8(path()),
        FileError::Syntax {
            path: path(),
            line: 3,
            column: 14,
        },
        FileError::NotObject {
            path: path(),
            key: String::new(),
        },
        FileError::NotObject {
            path: path(),
            key: "mcp.servers".into(),
        },
        FileError::NotArray {
            path: path(),
            key: "hooks.Stop".into(),
        },
        FileError::Duplicate {
            path: path(),
            key: "mcp".into(),
        },
        FileError::Unsafe(path()),
        FileError::Changed(path()),
        FileError::Unwritable {
            path: path(),
            why: Unwritten::ReadOnly,
        },
    ];
    unreadable
        .into_iter()
        .chain(unwritable)
        .chain(others)
        .collect()
}

fn run_error(problem: Problem) -> Error {
    Error::Run(RunError {
        program: "/opt/bin/codex".into(),
        problem,
    })
}

fn failed_run(code: Option<i32>, stderr: &str) -> Error {
    run_error(Problem::Failed {
        code,
        stderr: stderr.into(),
    })
}

/// Every error that a removal can end with for an agent's MCP entry, but for [`Problem::NoHome`],
/// which reads as [`FileError::NoPath`].
fn entry_errors() -> Vec<Error> {
    let not_run = fault::Cause::ALL.map(|cause| run_error(Problem::NotRun(fault(cause))));
    let others = [
        run_error(Problem::NotUnderstood),
        run_error(Problem::TooOld { needs: "1.17.0" }),
        failed_run(Some(2), SAID),
        failed_run(Some(2), ""),
        failed_run(None, SAID),
        failed_run(None, ""),
        Error::EntryLeft(CONFIG.into()),
        Error::MayBeLeft(CONFIG.into()),
        Error::NotRemoved,
        Error::CliUnknown,
    ];
    let files = file_errors().into_iter().map(Error::Removal);
    not_run.into_iter().chain(others).chain(files).collect()
}

fn line(what: What, became: Became) -> Line {
    Line { what, became }
}

/// The file that the item of a [`failed`] line is in.
const ITEM_FILE: &str = "/home/me/item-file";

fn failed(what: What, error: Error) -> Line {
    failed_in(what, error, &[ITEM_FILE])
}

fn failed_in(what: What, error: Error, files: &[&str]) -> Line {
    let became = Became::Failed {
        cause: Cause::Agent(error),
        files: files.iter().map(PathBuf::from).collect(),
    };
    line(what, became)
}

fn login_failed(cause: fault::Cause) -> Line {
    let became = Became::Failed {
        cause: Cause::Os(fault(cause)),
        files: Vec::new(),
    };
    line(What::StartAtLogin, became)
}

const BRIDGE: What = What::Bridge(AgentId::ClaudeCode);
const ENTRY: What = What::Entry(AgentId::Codex);

fn login_kept(why: KeptFor) -> Line {
    line(What::StartAtLogin, Became::Kept(Kept::Login(why)))
}

/// Every line that a clean-up can give, each with another text.
fn lines() -> Vec<Line> {
    let mut all = Vec::new();
    for what in [BRIDGE, ENTRY] {
        all.push(line(what, Became::Removed(Vec::new())));
        all.push(line(what, Became::Removed(vec![Note::OtherCopyStays])));
        all.push(line(what, Became::NothingThere));
        all.push(line(what, Became::Kept(Kept::OtherCopy)));
    }
    all.push(line(BRIDGE, Became::Removed(vec![Note::LineBack])));
    all.push(line(
        BRIDGE,
        Became::Removed(vec![Note::LineBack, Note::OtherCopyStays]),
    ));
    all.extend(
        file_errors()
            .into_iter()
            .map(|why| line(BRIDGE, Became::Removed(vec![line_lost(why)]))),
    );
    let bridge = file_errors().into_iter().map(Error::Bridge);
    all.extend(bridge.map(|error| failed(BRIDGE, error)));
    all.extend(entry_errors().into_iter().map(|error| failed(ENTRY, error)));
    all.push(line(What::StartAtLogin, Became::Removed(Vec::new())));
    all.push(line(What::StartAtLogin, Became::NothingThere));
    all.push(login_kept(KeptFor::OtherProgram("/opt/bin/other".into())));
    all.push(login_kept(KeptFor::NotUnderstood));
    all.extend(fault::Cause::ALL.map(login_failed));
    all.push(failed_in(BRIDGE, Error::Bridge(FileError::NoPath), &[]));
    all.push(failed_in(ENTRY, Error::NotRemoved, &[]));
    all.push(line(What::Models, Became::Removed(Vec::new())));
    all.push(line(What::Updates, Became::Removed(Vec::new())));
    all.push(line(What::Downloads, Became::NothingThere));
    all.push(linked_models());
    all.extend(fault::Cause::ALL.map(|cause| downloads_failed(What::Models, cause, &[ITEM_FILE])));
    all.push(downloads_failed(What::Downloads, fault::Cause::Other, &[]));
    all
}

fn linked_models() -> Line {
    line(
        What::Models,
        Became::Kept(Kept::Link("/home/me/models".into())),
    )
}

fn downloads_failed(what: What, cause: fault::Cause, folders: &[&str]) -> Line {
    let became = Became::Failed {
        cause: Cause::Os(fault(cause)),
        files: folders.iter().map(PathBuf::from).collect(),
    };
    line(what, became)
}

#[test]
fn each_line_of_the_downloads_has_its_exact_english_text() {
    let no_permission = fault::Cause::NoPermission;
    for (line, text) in [
        (
            line(What::Models, Became::Removed(Vec::new())),
            "The downloaded models are deleted.",
        ),
        (
            line(What::Updates, Became::Removed(Vec::new())),
            "The downloaded updates are deleted.",
        ),
        (
            line(What::Downloads, Became::NothingThere),
            "There were no downloaded models or updates.",
        ),
        (
            linked_models(),
            "The downloaded files in /home/me/models stay, because that folder is behind a link to \
             another place. You can delete them there by hand.",
        ),
        (
            downloads_failed(What::Updates, no_permission, &["/home/me/updates"]),
            "Could not delete the downloaded files. Toolcrab is not allowed to do this. Delete the \
             folder /home/me/updates by hand.",
        ),
        (
            downloads_failed(What::Downloads, no_permission, &[]),
            "Could not delete the downloaded files. Toolcrab is not allowed to do this. Delete the \
             folders models and updates from Toolcrab's own folders by hand.",
        ),
    ] {
        assert_eq!(line_text("en", &line), text);
    }
}

fn line_lost(why: FileError) -> Note {
    Note::LineLost {
        why,
        kept: "/home/me/kept.json".into(),
        settings: "/home/me/settings.json".into(),
    }
}

/// The texts of the window as a whole.
fn window_texts(code: &str) -> Vec<String> {
    let ends = [End::Done, End::SomeLeft, End::NothingTried].map(|end| end.text(code));
    ends.into_iter()
        .chain([in_progress(code), close(code)])
        .collect()
}

/// Parts of words that offer a second try in the language `code`, in lower case.
fn second_try(code: &str) -> &'static [&'static str] {
    match code {
        "en" => &["try again", "retry", "try once more"],
        "de" => &["erneut", "noch einmal", "nochmal", "versuch"],
        "es-419" | "es-ES" => &["intent", "intént", "de nuevo", "otra vez"],
        "fr-CA" | "fr-FR" => &["réessay", "essayez", "à nouveau", "de nouveau"],
        "it" => &["riprov", "di nuovo", "prova"],
        "ja" => &["もう一度", "再試行", "再度", "試し"],
        "pt-BR" => &["tente", "de novo", "novamente"],
        "ru" => &["попробуй", "ещё раз", "снова", "повтор"],
        "tr" => &["dene", "yeniden", "tekrar"],
        "uk" => &["спробуй", "ще раз", "знову", "повтор"],
        _ => panic!("no words for {code}"),
    }
}

#[test]
fn every_line_and_state_has_its_own_whole_text_in_each_language() {
    let lines = lines();
    let texts_in = |code: &str| -> Vec<String> {
        let lines = lines.iter().map(|line| line_text(code, line));
        lines.chain(window_texts(code)).collect()
    };
    let english = texts_in("en");
    for language in i18n::LANGUAGES {
        let code = language.code;
        let texts = texts_in(code);
        for (n, text) in texts.iter().enumerate() {
            assert!(!text.trim().is_empty(), "{code}: {n} is empty");
            assert_eq!(text.trim(), text, "{code}: outer spaces");
            for wrong in [
                "%{",
                "removal_result",
                "settings.agents",
                "raw detail",
                "os error",
                "..",
            ] {
                assert!(!text.contains(wrong), "{code}: {wrong} in {text}");
            }
            assert!(!texts[..n].contains(text), "{code}: {text} twice");
            assert!(
                code == "en" || *text != english[n],
                "{text} untranslated in {code}"
            );
        }
    }
}

#[test]
fn no_text_offers_a_second_try_in_any_language() {
    for language in i18n::LANGUAGES {
        let code = language.code;
        let lines = lines();
        let texts = lines.iter().map(|line| line_text(code, line));
        for text in texts.chain(window_texts(code)) {
            let lower = text.to_lowercase();
            for words in second_try(code) {
                assert!(!lower.contains(words), "{code}: “{words}” in {text}");
            }
        }
    }
}

#[test]
fn the_words_for_a_second_try_are_those_of_the_shared_sentences() {
    for language in i18n::LANGUAGES {
        let code = language.code;
        for cause in fault::Cause::ALL {
            let shared = toolcrab_ui::fault::reason_in(code, cause).to_lowercase();
            assert!(
                second_try(code).iter().any(|words| shared.contains(words)),
                "{code}: {shared}"
            );
        }
    }
}

#[test]
fn a_text_names_the_agent_the_files_and_the_quoted_words_in_each_language() {
    let login = login_file();
    let lost = line(BRIDGE, Became::Removed(vec![line_lost(FileError::NoPath)]));
    let other = login_kept(KeptFor::OtherProgram("/opt/bin/other".into()));
    let cases: [(Line, &[&str]); 9] = [
        (line(ENTRY, Became::NothingThere), &["Codex", "MCP"]),
        (
            line(BRIDGE, Became::Kept(Kept::OtherCopy)),
            &["Claude Code", "Toolcrab"],
        ),
        (lost, &["/home/me/kept.json", "/home/me/settings.json"]),
        (other, &["/opt/bin/other"]),
        (login_kept(KeptFor::NotUnderstood), &[&login]),
        (login_failed(fault::Cause::Busy), &[&login]),
        (
            failed(ENTRY, failed_run(Some(2), "no such\n  server\n")),
            &["codex", "2", SAID, "toolcrab"],
        ),
        (
            failed(ENTRY, Error::Removal(FileError::Changed(CONFIG.into()))),
            &["Codex", CONFIG, "toolcrab"],
        ),
        (
            failed(BRIDGE, Error::Bridge(FileError::NotUtf8(CONFIG.into()))),
            &["Claude Code", CONFIG, ITEM_FILE],
        ),
    ];
    for language in i18n::LANGUAGES {
        let code = language.code;
        for (line, parts) in &cases {
            let text = line_text(code, line);
            for part in *parts {
                assert!(text.contains(part), "{code}: no {part} in {text}");
            }
        }
        let nothing = End::NothingTried.text(code);
        assert!(nothing.contains(&login), "{code}: {nothing}");
    }
}

#[test]
fn each_line_that_asks_for_a_removal_by_hand_names_the_file_in_each_language() {
    let login = login_file();
    for language in i18n::LANGUAGES {
        let code = language.code;
        for line in lines().iter().filter(|line| is_left(line)) {
            let file = match &line.became {
                Became::Failed {
                    cause: Cause::Agent(Error::EntryLeft(_) | Error::MayBeLeft(_)),
                    ..
                } => CONFIG,
                Became::Failed { files, .. } if line.what != What::StartAtLogin => {
                    if files.is_empty() {
                        continue;
                    }
                    ITEM_FILE
                }
                Became::Kept(Kept::Link(_)) => "/home/me/models",
                _ => &login,
            };
            let text = line_text(code, line);
            assert!(text.contains(file), "{code}: no {file} in {text}");
        }
        for (what, error) in [
            (BRIDGE, Error::Bridge(FileError::NoPath)),
            (ENTRY, Error::NotRemoved),
        ] {
            let text = line_text(code, &failed_in(what, error, &["/a.json", "/b.jsonc"]));
            assert!(text.contains("/a.json, /b.jsonc"), "{code}: {text}");
        }
    }
}

#[test]
fn without_a_known_file_a_failure_names_the_agent_it_is_in() {
    assert_eq!(
        line_text("en", &failed_in(ENTRY, Error::NotRemoved, &[])),
        "Could not remove the MCP server from Codex. Codex still lists Toolcrab after the removal. \
         Delete the server toolcrab from the config file of Codex by hand."
    );
}

#[test]
fn only_an_unexpected_failure_points_to_the_log() {
    let log = shown(&crate::app_log::path().unwrap());
    for language in i18n::LANGUAGES {
        let code = language.code;
        for cause in fault::Cause::ALL {
            let text = line_text(code, &login_failed(cause));
            let unexpected = cause == fault::Cause::Other;
            assert_eq!(text.contains(&log), unexpected, "{code}: {text}");
        }
    }
}

/// That the window stays open until the end, in the language `code`.
fn stays_open(code: &str) -> &'static str {
    match code {
        "en" => "This window stays open until it is done.",
        "de" => "Dieses Fenster bleibt offen, bis das Aufräumen fertig ist.",
        "es-419" | "es-ES" => "Esta ventana seguirá abierta hasta que termine la limpieza.",
        "fr-CA" | "fr-FR" => "Cette fenêtre reste ouverte jusqu’à la fin du nettoyage.",
        "it" => "Questa finestra resta aperta fino al termine della pulizia.",
        "ja" => "このウインドウは、処理が終わるまで開いたままです。",
        "pt-BR" => "Esta janela fica aberta até a limpeza terminar.",
        "ru" => "Это окно останется открытым до конца очистки.",
        "tr" => "Temizlik bitene kadar bu pencere açık kalır.",
        "uk" => "Це вікно лишатиметься відкритим до кінця очищення.",
        _ => panic!("no sentence for {code}"),
    }
}

#[test]
fn only_the_text_of_a_running_clean_up_ends_with_the_window_staying_open_in_each_language() {
    for language in i18n::LANGUAGES {
        let code = language.code;
        let sentence = stays_open(code);
        let running = in_progress(code);
        let before = running.strip_suffix(sentence);
        let before = before.unwrap_or_else(|| panic!("{code}: {running}"));
        assert!(before.trim_end().ends_with(['.', '。']), "{code}: {before}");
        for end in [End::Done, End::SomeLeft, End::NothingTried] {
            assert!(!end.text(code).contains(sentence), "{code}: {end:?}");
        }
    }
}

/// The words [`SAID`] of Codex, as the Agents page quotes them in the language `code`.
fn codex_said(code: &str) -> &'static str {
    match code {
        "en" => "Codex said: “no such server”",
        "de" => "Meldung von Codex: „no such server“",
        "es-419" | "es-ES" => "Mensaje de Codex: “no such server”",
        "fr-CA" => "Message de Codex\u{a0}: «\u{a0}no such server\u{a0}»",
        "fr-FR" => "Message de Codex\u{202f}: «\u{202f}no such server\u{202f}»",
        "it" => "Messaggio di Codex: “no such server”",
        "ja" => "Codexのメッセージ：「no such server」",
        "pt-BR" => "Mensagem do Codex: “no such server”",
        "ru" => "Сообщение Codex: «no such server»",
        "tr" => "Codex mesajı: “no such server”",
        "uk" => "Повідомлення Codex: «no such server»",
        _ => panic!("no quote for {code}"),
    }
}

#[test]
fn a_quote_has_the_agents_own_name_and_the_marks_of_the_agents_page_in_each_language() {
    for language in i18n::LANGUAGES {
        let code = language.code;
        let quote = codex_said(code);
        for exit in [Some(2), None] {
            for stderr in [SAID, " no such\n\tserver \n"] {
                let text = line_text(code, &failed(ENTRY, failed_run(exit, stderr)));
                assert_eq!(text.matches(quote).count(), 1, "{code}: {text}");
                assert_eq!(text.matches(SAID).count(), 1, "{code}: {text}");
            }
            let silent = line_text(code, &failed(ENTRY, failed_run(exit, " \n")));
            let lead_in = quote.split(SAID).next().unwrap();
            assert!(!silent.contains(lead_in), "{code}: {silent}");
        }
    }
}

#[test]
fn the_home_folder_is_shown_as_a_tilde() {
    let home = Some(Path::new("/home/me"));
    for (path, home, expected) in [
        ("/home/me/.codex/config.toml", home, "~/.codex/config.toml"),
        ("/home/me", home, "/home/me"),
        ("/home/me2/config.toml", home, "/home/me2/config.toml"),
        ("/mnt/home/me/config.toml", home, "/mnt/home/me/config.toml"),
        ("/home/me/x", None, "/home/me/x"),
        ("/home/me/x", Some(Path::new("")), "/home/me/x"),
        ("/home/me/x", Some(Path::new("/")), "/home/me/x"),
    ] {
        assert_eq!(under_home(Path::new(path), home), expected);
    }
}

#[test]
fn a_failure_says_what_failed_why_and_what_to_do_by_hand() {
    let unwritable = FileError::Unwritable {
        path: CONFIG.into(),
        why: Unwritten::Failed(fault(fault::Cause::DiskFull)),
    };
    let by_hand = "Delete the server toolcrab from /home/me/item-file by hand.";
    let not_run = |cause| failed(ENTRY, run_error(Problem::NotRun(fault(cause))));
    for (line, middle) in [
        (
            failed(ENTRY, Error::Removal(unwritable)),
            "Cannot write /home/me/agent.json. The disk is full.",
        ),
        (
            failed(ENTRY, failed_run(Some(2), SAID)),
            "codex failed with exit code 2. Codex said: “no such server”",
        ),
        (
            failed(ENTRY, failed_run(Some(2), " \n")),
            "codex failed with exit code 2.",
        ),
        (
            failed(ENTRY, run_error(Problem::NoHome)),
            "The config file cannot be found: the home folder is unknown.",
        ),
        (
            not_run(fault::Cause::TimedOut),
            "codex did not finish in time.",
        ),
        (
            not_run(fault::Cause::NoPermission),
            "codex did not run. Toolcrab is not allowed to do this.",
        ),
    ] {
        assert_eq!(
            line_text("en", &line),
            format!("Could not remove the MCP server from Codex. {middle} {by_hand}")
        );
    }
    assert_eq!(
        line_text("en", &login_failed(fault::Cause::NoPermission)),
        format!(
            "Could not remove the start at login. Toolcrab is not allowed to do this. Delete the \
             file {} by hand.",
            login_file()
        )
    );
}

/// The error of the file `path` after `last`, from the first for `None`, with its whole English
/// text, in which the file is `shown`: each variant at least once, a failed read or write with
/// `cause`, whose sentence is `why`.
fn next_file_error(
    last: Option<&FileError>,
    path: &Path,
    shown: &str,
    (cause, why): (fault::Cause, &str),
) -> Option<(FileError, String)> {
    let path = || path.to_path_buf();
    let key = || "mcp.servers".to_string();
    let Some(last) = last else {
        let text = "The config file cannot be found: the home folder is unknown.";
        return Some((FileError::NoPath, text.into()));
    };
    Some(match last {
        FileError::NoPath => (
            FileError::NoFolder(path()),
            format!("{shown} does not exist."),
        ),
        FileError::NoFolder(_) => (
            FileError::Unreadable {
                path: path(),
                fault: fault(cause),
            },
            format!("Cannot read {shown}. {why}"),
        ),
        FileError::Unreadable { .. } => (
            FileError::NotUtf8(path()),
            format!("{shown} is not UTF-8 text."),
        ),
        FileError::NotUtf8(_) => (
            FileError::Syntax {
                path: path(),
                line: 3,
                column: 14,
            },
            format!("{shown} has a syntax error at line 3, column 14."),
        ),
        FileError::Syntax { .. } => (
            FileError::NotObject {
                path: path(),
                key: String::new(),
            },
            format!("The top level of {shown} is not an object."),
        ),
        FileError::NotObject { key: top, .. } if top.is_empty() => (
            FileError::NotObject {
                path: path(),
                key: key(),
            },
            format!("In {shown}, mcp.servers is not an object."),
        ),
        FileError::NotObject { .. } => (
            FileError::NotArray {
                path: path(),
                key: key(),
            },
            format!("In {shown}, mcp.servers is not a list."),
        ),
        FileError::NotArray { .. } => (
            FileError::Duplicate {
                path: path(),
                key: key(),
            },
            format!("In {shown}, mcp.servers appears more than once."),
        ),
        FileError::Duplicate { .. } => (
            FileError::Unsafe(path()),
            format!("Toolcrab could not plan a safe edit of {shown}; nothing was changed."),
        ),
        FileError::Unsafe(_) => (
            FileError::Changed(path()),
            format!("{shown} changed while Toolcrab was editing it; nothing was written."),
        ),
        FileError::Changed(_) => (
            FileError::Unwritable {
                path: path(),
                why: Unwritten::ReadOnly,
            },
            format!("Cannot write {shown}. The file is read-only."),
        ),
        FileError::Unwritable { why: last, .. } => match last {
            Unwritten::ReadOnly => (
                FileError::Unwritable {
                    path: path(),
                    why: Unwritten::Failed(fault(cause)),
                },
                format!("Cannot write {shown}. {why}"),
            ),
            Unwritten::Failed(_) => return None,
        },
    })
}

#[test]
fn each_error_of_a_config_file_has_its_exact_english_text() {
    let log = shown(&crate::app_log::path().unwrap());
    let in_home = std::env::home_dir().unwrap().join("agent.json");
    let tilde = Path::new("~").join("agent.json").display().to_string();
    for (path, shown) in [(Path::new(CONFIG), CONFIG), (&in_home, &tilde)] {
        for cause in fault::Cause::ALL {
            let why = match cause {
                fault::Cause::NoPermission => "Toolcrab is not allowed to do this.".into(),
                fault::Cause::DiskFull => "The disk is full.".into(),
                fault::Cause::FileGone => "A file or folder was not found.".into(),
                fault::Cause::Busy => "A file is in use by another program.".into(),
                fault::Cause::TimedOut => "It took too long.".into(),
                fault::Cause::Other => {
                    format!("Something unexpected went wrong. The reason is in the log {log}.")
                }
            };
            let next = |last: Option<&FileError>| next_file_error(last, path, shown, (cause, &why));
            let mut case = next(None);
            while let Some((error, reason)) = case {
                assert_eq!(
                    line_text("en", &failed(ENTRY, Error::Removal(error.clone()))),
                    format!(
                        "Could not remove the MCP server from Codex. {reason} Delete the server \
                         toolcrab from /home/me/item-file by hand."
                    )
                );
                let lost = line(BRIDGE, Became::Removed(vec![line_lost(error.clone())]));
                assert_eq!(
                    line_text("en", &lost),
                    format!(
                        "The status line and hooks are removed from Claude Code. Your own status \
                         line is not back. {reason} What was kept of it is in /home/me/kept.json. \
                         You can set it by hand in /home/me/settings.json."
                    )
                );
                case = next(Some(&error));
            }
        }
    }
}

#[test]
fn an_entry_that_only_the_user_can_remove_says_so_once() {
    for error in [
        Error::EntryLeft(CONFIG.into()),
        Error::MayBeLeft(CONFIG.into()),
    ] {
        let text = line_text("en", &failed(ENTRY, error));
        assert_eq!(text.matches("by hand").count(), 1, "{text}");
    }
}

#[test]
fn an_entry_that_only_the_user_can_remove_names_its_agent_in_each_language() {
    for language in i18n::LANGUAGES {
        let code = language.code;
        for agent in &crate::agents::AGENTS {
            for what in [What::Entry(agent.id), What::Bridge(agent.id)] {
                let lead_in = line_text(code, &failed(what, Error::NotRemoved));
                for (error, shared) in [
                    (
                        Error::EntryLeft(CONFIG.into()),
                        entry_left_in(code, agent.name, &CONFIG),
                    ),
                    (
                        Error::MayBeLeft(CONFIG.into()),
                        may_be_left_in(code, agent.name, &CONFIG),
                    ),
                ] {
                    let text = line_text(code, &failed(what, error));
                    let before = text.strip_suffix(&shared);
                    let before = before.unwrap_or_else(|| panic!("{code}: {shared} in {text}"));
                    assert!(lead_in.starts_with(before), "{code}: {text}");
                    assert!(shared.contains(agent.name), "{code}: {text}");
                    assert!(!text.contains("%{"), "{code}: {text}");
                    assert!(!text.to_lowercase().contains("the agent"), "{code}: {text}");
                }
            }
        }
    }
}

#[test]
fn an_error_that_no_removal_gives_shows_no_words_of_it() {
    let said = crate::agents::connect::Said {
        agent: AgentId::Codex,
        words: "a rule".into(),
    };
    let blocked = Error::Blocked(said.clone());
    let not_confirmed = Error::NotConfirmed {
        status: Status::Disabled,
        said,
    };
    for error in [Error::NotInstalled, blocked, not_confirmed] {
        let text = line_text("en", &failed(ENTRY, error));
        assert!(text.contains("Something unexpected went wrong."), "{text}");
        assert!(!text.contains("a rule"), "{text}");
    }
}

#[test]
fn the_end_follows_from_the_lines_and_the_error() {
    let removed = || line(ENTRY, Became::Removed(Vec::new()));
    let other_copy = || line(BRIDGE, Became::Kept(Kept::OtherCopy));
    let not_removed = || failed(ENTRY, Error::NotRemoved);
    let nothing = || line(What::StartAtLogin, Became::NothingThere);
    let other_program = || login_kept(KeptFor::OtherProgram("/opt/bin/other".into()));
    let lost = || line(BRIDGE, Became::Removed(vec![line_lost(FileError::NoPath)]));
    for (lines, failed, end) in [
        (vec![], true, End::NothingTried),
        (vec![], false, End::Done),
        (vec![removed(), removed()], false, End::Done),
        (vec![removed(), nothing()], false, End::Done),
        (vec![other_copy()], false, End::Done),
        (vec![other_program()], false, End::Done),
        (vec![lost()], false, End::Done),
        (vec![not_removed(), removed()], true, End::SomeLeft),
        (vec![removed(), not_removed()], false, End::SomeLeft),
        (
            vec![removed(), login_kept(KeptFor::NotUnderstood)],
            false,
            End::SomeLeft,
        ),
        (vec![removed(), linked_models()], false, End::SomeLeft),
        (vec![removed()], true, End::SomeLeft),
    ] {
        assert_eq!(End::of(&lines, failed), end, "{lines:?}, failed: {failed}");
    }
}

#[test]
fn a_line_is_left_only_when_the_person_has_to_do_something() {
    for line in lines() {
        let left = matches!(line.became, Became::Failed { .. })
            || [login_kept(KeptFor::NotUnderstood), linked_models()].contains(&line);
        assert_eq!(is_left(&line), left, "{line:?}");
    }
}
