//! The clipboard's commands. `list` and `get` read a snapshot of the history; `copy` writes
//! the pasteboard; `pin`, `unpin`, `delete` and `clear` change the history and save it;
//! `apps` and `app_rule` read and change the per-app rules, `select_app` one app's copy-on-select
//! rule (the app saves them). The text of
//! an entry marked as a likely password is masked in `list` and `get`, unless `get` names it
//! by id with `reveal`; `copy` always writes the real text (the app refuses an agent's copy of
//! a likely password, see [`names_likely_password`]). They
//! run on the main thread; the only disk work is the small history save and, for `copy`,
//! reading an image's PNG or a text's formatting files (each at most 1 MiB).

use std::path::PathBuf;
use toolcrab_platform::Capability;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec, Effect, Gate, LogArgs, When, acting_agent};
#[cfg(test)]
use toolcrab_platform::AppIdKind;
use toolcrab_platform::{AppId, Pasteboard, PasteboardContent, RichText};

use crate::service::{
    AppRule, AppRules, ClipboardService, Entry, EntryKind, SelectAppRule, files_left_notice,
    matches_shown, removed_until_restart_notice,
};

pub const LIST: &str = "clipboard.list";
pub const GET: &str = "clipboard.get";
pub const COPY: &str = "clipboard.copy";
pub const PIN: &str = "clipboard.pin";
pub const UNPIN: &str = "clipboard.unpin";
pub const DELETE: &str = "clipboard.delete";
pub const CLEAR: &str = "clipboard.clear";
pub const APPS: &str = "clipboard.apps";
pub const APP_RULE: &str = "clipboard.app_rule";
pub const SELECT_APP: &str = "clipboard.select_app";

/// The `rule` word of `app_rule` that removes an app's rule.
const SAVE: &str = "save";

/// The `rule` word of `select_app` that removes an app's entry.
const REMOVE: &str = "remove";

/// Stands for the text of a likely password; its length says nothing about the real one.
pub(crate) const MASK: &str = "••••••••";

/// Characters of text shown in a `list` preview.
pub(crate) const PREVIEW_CHARS: usize = 200;

/// An agent reads a likely password in full only with `[agents] reveal_passwords`.
const REVEAL_GATE: Gate = Gate {
    switch: "agents.reveal_passwords",
    on: toolcrab_core::setting::reveal_passwords,
    when: When::ReadsPrivate,
    refusal: "Refused: agents may not read a likely password in full (`reveal`) unless the user \
              allows it. Call it again without `reveal` to get the entry masked. Only if the \
              user wants an agent to read passwords, they turn on {switch}. Never ask the user \
              for a password.",
};

/// The same switch for a likely password put on the pasteboard, since any app or shell can
/// read it there.
const COPY_GATE: Gate = Gate {
    switch: "agents.reveal_passwords",
    on: toolcrab_core::setting::reveal_passwords,
    when: When::NamesPrivate("entry"),
    refusal: "Refused: agents may not put a likely password on the clipboard unless the user \
              allows it, because any app or shell can read it there. Copy another entry, or tell \
              the user which entry to copy so they do it themselves. Only if the user wants an \
              agent to use passwords, they turn on {switch}. Never ask the user for a password.",
};

/// Params of a command that takes one entry by index or id.
fn entry_params() -> Value {
    json!({
        "type": "object",
        "properties": {
            "entry": {
                "type": "string",
                "description": "Index shown by `list` (1 = first) or entry id.",
            },
        },
        "required": ["entry"],
        "x-positional": ["entry"],
    })
}

/// Decision record: `docs/adr/0053-clipboard-log-privacy.md`.
fn entry_spec(name: &str, description: &str, effect: Effect) -> CommandSpec {
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: entry_params(),
        effect,
        rules: Default::default(),
    }
    .logs(LogArgs::Safe)
}

/// Decision record: `docs/adr/0051-agent-facing-commands.md`.
/// Decision record: `docs/adr/0053-clipboard-log-privacy.md`.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List clipboard history entries. Pinned entries come first, then the \
                          rest, newest first. A likely password shows as dots; one the user kept (`secret: kept`) is a \
                          normal entry and shows in full. Text copied by selecting it has `origin: selection`."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "type": {
                        "type": "string",
                        "enum": ["text", "link", "image", "files"],
                        "description": "Only entries of this type.",
                    },
                    "query": {
                        "type": "string",
                        "description": "Only entries containing every word (case-insensitive).",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 1000,
                        "description": "At most this many entries.",
                    },
                },
            }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        }
        .reads_content(),
        CommandSpec {
            name: GET.into(),
            description: "Get the content of one clipboard history entry. It is the text, the \
                          image file's path or the file paths. A likely password is masked unless named by id with --reveal; one the user kept \
                          (`secret: kept`) is a normal entry and is never masked."
                .into(),
            params: {
                let mut params = entry_params();
                params["properties"]["reveal"] = json!({
                    "type": "boolean",
                    "description": "Show the text of a likely password (the entry must be given by id). \
                                    Agents get it only when the user allows it.",
                });
                params
            },
            effect: Effect::ReadOnly,
            rules: Default::default(),
        }
        .private_when("reveal")
        .gated(REVEAL_GATE)
        .logs(LogArgs::Safe)
        .reads_content(),
        CommandSpec {
            name: COPY.into(),
            description: "Copy a clipboard history entry back to the clipboard. It keeps its \
                          formatting (with --plain: the plain text only). Never pastes. Agents may copy a likely password \
                          only when the user allows it."
                .into(),
            params: {
                let mut params = entry_params();
                params["properties"]["plain"] = json!({
                    "type": "boolean",
                    "description": "Only the plain text, without the formatting it was copied with.",
                });
                params
            },
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .gated(COPY_GATE)
        .logs(LogArgs::Safe),
        entry_spec(
            PIN,
            "Pin a clipboard history entry. It stays on top and is never dropped by the limit.",
            Effect::Changes,
        ),
        entry_spec(UNPIN, "Unpin a clipboard history entry.", Effect::Changes),
        entry_spec(
            DELETE,
            "Delete one entry from the clipboard history. `written` false = the history cannot be \
             saved now, so the entry is deleted only until Toolcrab restarts. `damaged_files_left` = how many \
             damaged history files are still on disk; they may hold the deleted text.",
            Effect::Destructive,
        ),
        CommandSpec {
            name: CLEAR.into(),
            description: "Clear the clipboard history: delete every unpinned entry. With --all, \
                          pinned entries too. The user's clear also deletes the damaged history \
                          files that were kept aside (`damaged_files_deleted`); an agent's clear leaves them. \
                          `damaged_files_left` = how many are still there; they may hold deleted text. `written` false = \
                          the history cannot be saved now, so the entries are deleted only until \
                          Toolcrab restarts."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "all": { "type": "boolean", "description": "Also delete pinned entries." },
                },
            }),
            effect: Effect::Destructive,
            rules: Default::default(),
        }
        .logs(LogArgs::Safe),
        CommandSpec {
            name: APPS.into(),
            description: "List the per-app clipboard rules. Each names an app whose copies are \
                          never saved (never) or whose likely passwords are not saved (passwords)."
                .into(),
            params: json!({ "type": "object", "properties": {} }),
            effect: Effect::ReadOnly,
            rules: Default::default(),
        }
        .needs(Some(Capability::SourceApp)),
        CommandSpec {
            name: APP_RULE.into(),
            description: "Set what the clipboard history saves from one app. It can never save \
                          what is copied in the app (never), skip only what looks like a password \
                          (passwords), or save everything again (save)."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": {
                        "type": "string",
                        "description": "The app's bundle id, e.g. com.apple.Notes.",
                    },
                    "rule": {
                        "type": "string",
                        "enum": [AppRule::Never.as_config(), AppRule::Passwords.as_config(), SAVE],
                        "description": "never: skip all its copies; passwords: skip its likely \
                                        passwords; save: save them as usual.",
                    },
                },
                "required": ["app", "rule"],
                "x-positional": ["app", "rule"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::Safe)
        .needs(Some(Capability::SourceApp)),
        CommandSpec {
            name: SELECT_APP.into(),
            description: "Set where copy on select copies in one app. It can copy every \
                          selection, in text fields too (everywhere), none (off), or follow the \
                          general switches (remove)."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": {
                        "type": "string",
                        "description": "The app's bundle id, e.g. com.apple.Terminal.",
                    },
                    "rule": {
                        "type": "string",
                        "enum": [
                            SelectAppRule::Everywhere.as_config(),
                            SelectAppRule::Off.as_config(),
                            REMOVE,
                        ],
                        "description": "everywhere: copy every selection; off: copy none; \
                                        remove: follow the general switches.",
                    },
                },
                "required": ["app", "rule"],
                "x-positional": ["app", "rule"],
            }),
            effect: Effect::Idempotent,
            rules: Default::default(),
        }
        .logs(LogArgs::Safe)
        .needs(Some(Capability::SelectionCopy)),
    ]
}

/// Runs a validated clipboard command on the running service. `pasteboard` is written by
/// `copy`.
///
/// Decision record: `docs/adr/0055-clipboard-watching-and-own-writes.md`.
pub fn handle(
    service: &ClipboardService,
    pasteboard: &dyn Pasteboard,
    command: &Command,
) -> Result<Value> {
    let entries = service.entries();
    let image_path = |file: &str| service.image_path(file);
    let wanted = command.args["entry"].as_str().unwrap_or_default();
    match command.name.as_str() {
        LIST | GET => read(&entries, &image_path, command),
        COPY => {
            let entry = find(&entries, wanted)?;
            let plain = command.args["plain"].as_bool().unwrap_or(false);
            let rich = written_rich(plain, || service.rich_text(entry));
            let concealed = entry.is_likely_secret();
            let content = content_of(entry, &image_path)?;
            service.own_write(
                pasteboard,
                || pasteboard.write(&content, &rich, concealed),
                || {
                    if concealed {
                        service.wrote_concealed(entry)?;
                    }
                    Ok(json!({ "id": entry.id, "type": type_name(&entry.kind) }))
                },
            )
        }
        PIN | UNPIN => {
            let id = find(&entries, wanted)?.id.clone();
            let pinned = command.name == PIN;
            if !service.set_pinned(&id, pinned)? {
                bail!("no entry with id `{id}`");
            }
            Ok(json!({ "id": id, "pinned": pinned }))
        }
        DELETE => {
            let id = find(&entries, wanted)?.id.clone();
            if !service.delete(&id)? {
                bail!("no entry with id `{id}`");
            }
            Ok(removal(service, json!({ "id": id, "deleted": true }), 1))
        }
        CLEAR => {
            let all = command.args["all"].as_bool().unwrap_or(false);
            let cleared = service.clear(all)?;
            let mut answer = json!({ "removed": cleared.removed });
            if cleared.damaged_files > 0 {
                answer["damaged_files_deleted"] = json!(cleared.damaged_files);
            }
            let answer = removal(service, answer, cleared.removed);
            let told = answer.get("written").is_some();
            if let Some(left) = answer["damaged_files_left"].as_u64()
                && !told
                && acting_agent().is_none()
            {
                service.notice(files_left_notice(left as usize));
            }
            Ok(answer)
        }
        APPS => Ok(apps(&service.app_rules())),
        APP_RULE => {
            let (app, rule) = app_rule(&command.args)?;
            service.set_app_rule(&app, rule);
            Ok(json!({ "app": app.to_string(), "rule": rule.map_or(SAVE, AppRule::as_config) }))
        }
        SELECT_APP => {
            let app = app_arg(&command.args)?;
            let rule = match command.args["rule"].as_str().unwrap_or_default() {
                REMOVE => None,
                word => Some(
                    SelectAppRule::parse(word).with_context(|| format!("unknown rule `{word}`"))?,
                ),
            };
            service.set_select_rule(&app, rule);
            let word = rule.map_or(REMOVE, SelectAppRule::as_config);
            Ok(json!({ "app": app.to_string(), "rule": word }))
        }
        other => bail!("unknown command `{other}`"),
    }
}

/// `answer` to a command that removed `count` entries, with `"written": false` when a restart
/// brings them back ([`ClipboardService::saving_off`]); a user, not an agent, gets a notice too.
/// `"damaged_files_left"` counts the damaged history files that may still hold a deleted text
/// ([`ClipboardService::damaged_files_left`]); absent when there is none.
///
/// Decision record: `docs/adr/0052-clipboard-history-on-disk.md`.
fn removal(service: &ClipboardService, mut answer: Value, count: usize) -> Value {
    if count > 0 && service.saving_off() {
        answer["written"] = json!(false);
        if acting_agent().is_none() {
            service.notice(removed_until_restart_notice());
        }
    }
    let left = service.damaged_files_left();
    if left > 0 {
        answer["damaged_files_left"] = json!(left);
    }
    answer
}

/// `apps`: one `{ app, rule }` per rule, the app as [`AppId`] text (a bundle id on macOS).
fn apps(rules: &AppRules) -> Value {
    rules
        .iter()
        .map(|(app, rule)| json!({ "app": app.to_string(), "rule": rule.as_config() }))
        .collect()
}

/// The app (trimmed, not empty, read as [`AppId`] text) and rule (`None` for `save`) of
/// validated `app_rule` args.
fn app_rule(args: &Value) -> Result<(AppId, Option<AppRule>)> {
    let app = app_arg(args)?;
    let rule = match args["rule"].as_str().unwrap_or_default() {
        SAVE => None,
        word => Some(AppRule::parse(word).with_context(|| format!("unknown rule `{word}`"))?),
    };
    Ok((app, rule))
}

/// The `app` of validated args: trimmed, not empty, read as [`AppId`] text.
fn app_arg(args: &Value) -> Result<AppId> {
    let app = args["app"].as_str().unwrap_or_default().trim();
    if app.is_empty() {
        bail!("`app` must be a bundle id, e.g. com.apple.Notes");
    }
    Ok(AppId::parse(app))
}

/// `list` and `get` over a snapshot (pure). `image_path` maps an image file name to its path,
/// `None` when the name is not a stored image.
fn read(
    entries: &[Entry],
    image_path: &dyn Fn(&str) -> Option<PathBuf>,
    command: &Command,
) -> Result<Value> {
    match command.name.as_str() {
        LIST => Ok(list(
            entries,
            command.args["type"].as_str(),
            command.args["query"].as_str().unwrap_or_default(),
            command.args["limit"].as_i64(),
        )),
        GET => get(
            entries,
            image_path,
            command.args["entry"].as_str().unwrap_or_default(),
            command.args["reveal"].as_bool().unwrap_or(false),
        ),
        other => bail!("unknown command `{other}`"),
    }
}

/// The formatting a `copy` writes next to the text: none for a plain copy, else the stored.
fn written_rich(plain: bool, stored: impl FnOnce() -> RichText) -> RichText {
    if plain { RichText::default() } else { stored() }
}

/// What to put on the pasteboard for an entry. An image is read from its PNG file.
fn content_of(
    entry: &Entry,
    image_path: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<PasteboardContent> {
    Ok(match &entry.kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => {
            PasteboardContent::Text(text.clone())
        }
        EntryKind::Image { file, .. } => {
            let Some(path) = image_path(file) else {
                bail!("the image of this entry is missing");
            };
            let png =
                std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            PasteboardContent::Image(png)
        }
        EntryKind::Files { paths } => PasteboardContent::Files(paths.clone()),
    })
}

/// `index` is the 1-based position in the whole history, so it stays valid for `get` after a
/// filtered list. A likely password matches only a blank query, so a query cannot probe it.
fn list(entries: &[Entry], kind: Option<&str>, query: &str, limit: Option<i64>) -> Value {
    let limit = limit.map_or(usize::MAX, |limit| limit.max(0) as usize);
    let matches = matches_shown(query);
    let items: Vec<Value> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| kind.is_none_or(|kind| type_name(&entry.kind) == kind))
        .filter(|(_, entry)| matches(entry))
        .take(limit)
        .map(|(position, entry)| {
            let mut item = json!({
                "index": position + 1,
                "id": entry.id,
                "type": type_name(&entry.kind),
                "created_at": entry.created_at,
                "pinned": entry.pinned,
                "source_app": entry.app().map(AppId::to_string),
                "preview": if entry.is_likely_secret() { MASK.to_string() } else { preview(&entry.kind) },
            });
            with_marks(&mut item, entry);
            item
        })
        .collect();
    Value::Array(items)
}

/// Adds `"secret": "likely" | "kept"` and `"origin": "selection"` to an entry's output when it
/// has such a mark.
fn with_marks(item: &mut Value, entry: &Entry) {
    if let Some(mark) = entry.secret {
        item["secret"] = json!(mark.as_str());
    }
    if let Some(origin) = entry.origin {
        item["origin"] = json!(origin.as_str());
    }
}

/// `reveal` shows a likely password's text, only for an entry named by id: an index can point
/// at another entry once the history changed.
fn get(
    entries: &[Entry],
    image_path: &dyn Fn(&str) -> Option<PathBuf>,
    wanted: &str,
    reveal: bool,
) -> Result<Value> {
    let entry = find(entries, wanted)?;
    if entry.is_likely_secret() && reveal && entry.id != wanted {
        bail!("--reveal needs the entry's id, not its index");
    }
    let masked = entry.is_likely_secret() && !reveal;
    let text = |text: &str| {
        if masked {
            MASK.to_string()
        } else {
            text.to_string()
        }
    };
    let mut item = match &entry.kind {
        EntryKind::Text { text: body } => json!({ "type": "text", "text": text(body) }),
        EntryKind::Link { url } => json!({ "type": "link", "text": text(url) }),
        EntryKind::Image {
            file,
            width,
            height,
            ..
        } => json!({
            "type": "image",
            "path": image_path(file),
            "width": width,
            "height": height,
        }),
        EntryKind::Files { paths } => json!({ "type": "files", "paths": paths }),
    };
    with_marks(&mut item, entry);
    Ok(item)
}

/// Whether `wanted` (an index shown by `list`, or an id) names an entry marked as a likely
/// password now (not a kept one); false when it names no entry.
pub fn names_likely_password(entries: &[Entry], wanted: &str) -> bool {
    find(entries, wanted).is_ok_and(Entry::is_likely_secret)
}

/// How to name the entry `wanted` names now so that it names the same entry however the
/// history moves: its id, or `wanted` when that id would read as an index. Fails as the
/// commands do when `wanted` names no entry.
pub fn lasting_name(entries: &[Entry], wanted: &str) -> Result<String> {
    let id = &find(entries, wanted)?.id;
    let reads_as_index = !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
    Ok(if reads_as_index { wanted } else { id }.to_string())
}

/// The entry `wanted` (an index or an id) names now, as the commands find it.
pub fn named_entry<'a>(entries: &'a [Entry], wanted: &str) -> Option<&'a Entry> {
    find(entries, wanted).ok()
}

/// An entry by 1-based index (all digits) or by id (anything else).
pub(crate) fn find<'a>(entries: &'a [Entry], wanted: &str) -> Result<&'a Entry> {
    if !wanted.is_empty() && wanted.chars().all(|c| c.is_ascii_digit()) {
        let count = entries.len();
        return match wanted.parse::<usize>() {
            Ok(0) => bail!("entry indexes start at 1"),
            Ok(index) if index <= count => Ok(&entries[index - 1]),
            _ => bail!("no entry {wanted}: the history has {count} entries"),
        };
    }
    entries
        .iter()
        .find(|entry| entry.id == wanted)
        .ok_or_else(|| anyhow::anyhow!("no entry with id `{wanted}`"))
}

pub(crate) fn type_name(kind: &EntryKind) -> &'static str {
    match kind {
        EntryKind::Text { .. } => "text",
        EntryKind::Link { .. } => "link",
        EntryKind::Image { .. } => "image",
        EntryKind::Files { .. } => "files",
    }
}

/// Up to [`PREVIEW_CHARS`] characters of `text` on one line, with `…` when cut.
pub(crate) fn one_line(text: &str) -> String {
    let mut line: String = text
        .trim()
        .chars()
        .take(PREVIEW_CHARS)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    if text.trim().chars().nth(PREVIEW_CHARS).is_some() {
        line.push('…');
    }
    line
}

/// One line: up to [`PREVIEW_CHARS`] characters of text (with `…` when cut), `WxH image`, or
/// file names.
pub(crate) fn preview(kind: &EntryKind) -> String {
    match kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => one_line(text),
        EntryKind::Image {
            width: Some(width),
            height: Some(height),
            ..
        } => format!("{width}x{height} image"),
        EntryKind::Image { .. } => "image".to_string(),
        EntryKind::Files { paths } => paths
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.into(),
            kind,
            created_at: 1_700_000_000,
            pinned: false,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    fn text(id: &str, text: &str) -> Entry {
        entry(id, EntryKind::Text { text: text.into() })
    }

    fn image(id: &str, size: Option<(u32, u32)>) -> Entry {
        entry(
            id,
            EntryKind::Image {
                file: format!("{id}.png"),
                sha256: "h".into(),
                width: size.map(|s| s.0),
                height: size.map(|s| s.1),
            },
        )
    }

    fn files(id: &str, paths: &[&str]) -> Entry {
        entry(
            id,
            EntryKind::Files {
                paths: paths.iter().map(PathBuf::from).collect(),
            },
        )
    }

    /// text, link, image, files, text — newest first.
    fn sample() -> Vec<Entry> {
        let mut pinned = text("t1", "first text");
        pinned.pinned = true;
        pinned.source_app = Some("com.apple.Notes".into());
        vec![
            pinned,
            entry(
                "l1",
                EntryKind::Link {
                    url: "https://example.com".into(),
                },
            ),
            image("i1", Some((640, 480))),
            files("f1", &["/a/one.txt", "/b/two.pdf"]),
            text("t2", "second text"),
        ]
    }

    fn run(entries: &[Entry], name: &str, args: Value) -> Result<Value> {
        read(
            entries,
            &|file| Some(PathBuf::from(format!("/data/images/{file}"))),
            &Command::new(name, args),
        )
    }

    fn indexes(result: &Value) -> Vec<(u64, String)> {
        result
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["index"].as_u64().unwrap(),
                    item["id"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn list_returns_every_field_for_each_entry() {
        let result = run(&sample(), LIST, json!({})).unwrap();
        assert_eq!(
            result[0],
            json!({
                "index": 1, "id": "t1", "type": "text", "created_at": 1_700_000_000,
                "pinned": true, "source_app": "com.apple.Notes", "preview": "first text",
            })
        );
        let types: Vec<&str> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["text", "link", "image", "files", "text"]);
        let previews: Vec<&str> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["preview"].as_str().unwrap())
            .collect();
        assert_eq!(
            previews,
            [
                "first text",
                "https://example.com",
                "640x480 image",
                "one.txt, two.pdf",
                "second text"
            ]
        );
    }

    #[test]
    fn list_of_empty_history_is_empty() {
        assert_eq!(run(&[], LIST, json!({})).unwrap(), json!([]));
        assert_eq!(
            run(&[], LIST, json!({ "type": "image", "limit": 1 })).unwrap(),
            json!([])
        );
    }

    #[test]
    fn filtered_list_keeps_full_history_indexes() {
        let result = run(&sample(), LIST, json!({ "type": "text" })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into()), (5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "type": "files" })).unwrap();
        assert_eq!(indexes(&result), [(4, "f1".into())]);
    }

    #[test]
    fn index_from_filtered_list_gets_the_same_entry() {
        let listed = run(&sample(), LIST, json!({ "type": "text" })).unwrap();
        let index = listed[1]["index"].as_u64().unwrap().to_string();
        let got = run(&sample(), GET, json!({ "entry": index })).unwrap();
        assert_eq!(got, json!({ "type": "text", "text": "second text" }));
    }

    #[test]
    fn filter_with_no_match_is_empty() {
        let only_text = vec![text("a", "x")];
        assert_eq!(
            run(&only_text, LIST, json!({ "type": "image" })).unwrap(),
            json!([])
        );
    }

    #[test]
    fn limit_applies_after_the_filter() {
        let result = run(&sample(), LIST, json!({ "type": "text", "limit": 1 })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into())]);
    }

    #[test]
    fn limit_boundaries() {
        let entries: Vec<Entry> = (0..1001)
            .map(|i| text(&format!("e{i}"), &format!("t{i}")))
            .collect();
        let count = |limit: i64| {
            run(&entries, LIST, json!({ "limit": limit }))
                .unwrap()
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count(1), 1);
        assert_eq!(count(2), 2);
        assert_eq!(count(999), 999);
        assert_eq!(count(1000), 1000);
        assert_eq!(count(1001), 1001);
        assert_eq!(count(5000), 1001);
    }

    #[test]
    fn limit_larger_than_history_returns_everything() {
        assert_eq!(
            run(&sample(), LIST, json!({ "limit": 1000 }))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            5
        );
    }

    #[test]
    fn spec_validation_enforces_limit_and_type() {
        let list_spec = &specs()[0];
        let check = |args: Value| toolcrab_core::validate_args(list_spec, &args);
        assert!(check(json!({ "limit": 0 })).is_err());
        assert!(check(json!({ "limit": 1 })).is_ok());
        assert!(check(json!({ "limit": 1000 })).is_ok());
        assert!(check(json!({ "limit": 1001 })).is_err());
        assert!(check(json!({ "limit": -1 })).is_err());
        for kind in ["text", "link", "image", "files"] {
            assert!(check(json!({ "type": kind })).is_ok(), "{kind}");
        }
        assert!(check(json!({ "type": "file" })).is_err());
        assert!(check(json!({ "type": "Text" })).is_err());
    }

    #[test]
    fn get_spec_requires_entry_and_marks_it_positional() {
        let get_spec = &specs()[1];
        assert_eq!(get_spec.positional(), ["entry"]);
        assert!(toolcrab_core::validate_args(get_spec, &json!({})).is_err());
        assert!(toolcrab_core::validate_args(get_spec, &json!({ "entry": 1 })).is_err());
        assert!(toolcrab_core::validate_args(get_spec, &json!({ "entry": "1" })).is_ok());
    }

    #[test]
    fn get_returns_each_kind() {
        let entries = sample();
        assert_eq!(
            run(&entries, GET, json!({ "entry": "1" })).unwrap(),
            json!({ "type": "text", "text": "first text" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "2" })).unwrap(),
            json!({ "type": "link", "text": "https://example.com" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "3" })).unwrap(),
            json!({ "type": "image", "path": "/data/images/i1.png", "width": 640, "height": 480 })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "4" })).unwrap(),
            json!({ "type": "files", "paths": ["/a/one.txt", "/b/two.pdf"] })
        );
    }

    #[test]
    fn get_image_without_size_has_null_size() {
        let result = run(&[image("x", None)], GET, json!({ "entry": "1" })).unwrap();
        assert_eq!(
            result,
            json!({ "type": "image", "path": "/data/images/x.png", "width": null, "height": null })
        );
    }

    #[test]
    fn get_by_id() {
        assert_eq!(
            run(&sample(), GET, json!({ "entry": "t2" })).unwrap()["text"],
            "second text"
        );
    }

    #[test]
    fn get_index_boundaries() {
        let entries = sample();
        let error = |entry: &str| {
            run(&entries, GET, json!({ "entry": entry }))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(error("0"), "entry indexes start at 1");
        assert_eq!(error("00"), "entry indexes start at 1");
        assert!(
            run(&entries, GET, json!({ "entry": "5" })).is_ok(),
            "last entry"
        );
        assert!(
            run(&entries, GET, json!({ "entry": "005" })).is_ok(),
            "leading zeros"
        );
        assert_eq!(error("6"), "no entry 6: the history has 5 entries");
        assert_eq!(
            error("99999999999999999999999"),
            "no entry 99999999999999999999999: the history has 5 entries"
        );
    }

    #[test]
    fn get_on_empty_history() {
        let error = run(&[], GET, json!({ "entry": "1" }))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "no entry 1: the history has 0 entries");
    }

    #[test]
    fn non_numeric_entry_is_looked_up_as_id() {
        let entries = sample();
        for wanted in ["-1", "1.0", " 1", "nope", "", "１"] {
            let error = run(&entries, GET, json!({ "entry": wanted }))
                .unwrap_err()
                .to_string();
            assert_eq!(error, format!("no entry with id `{wanted}`"), "{wanted:?}");
        }
    }

    #[test]
    fn preview_is_one_line_of_at_most_200_chars() {
        let long = format!("  line one\nline\ttwo {}", "ж".repeat(300));
        let result = run(&[text("a", &long)], LIST, json!({})).unwrap();
        let preview = result[0]["preview"].as_str().unwrap();
        assert!(preview.starts_with("line one line two жж"), "{preview}");
        assert_eq!(preview.chars().count(), PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains('\n') && !preview.contains('\t'));
    }

    #[test]
    fn preview_at_exactly_200_chars_is_not_cut() {
        let exact = "a".repeat(PREVIEW_CHARS);
        let result = run(&[text("a", &exact)], LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], exact);
        let over = "a".repeat(PREVIEW_CHARS + 1);
        let result = run(&[text("a", &over)], LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], format!("{exact}…"));
    }

    #[test]
    fn preview_of_image_without_size_and_of_root_path() {
        let entries = [image("x", None), files("f", &["/"])];
        let result = run(&entries, LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], "image");
        assert_eq!(result[1]["preview"], "/");
    }

    #[test]
    fn unknown_command_is_an_error() {
        assert_eq!(
            run(&[], "clipboard.nope", json!({}))
                .unwrap_err()
                .to_string(),
            "unknown command `clipboard.nope`"
        );
    }

    #[test]
    fn list_query_filters_and_keeps_full_history_indexes() {
        let result = run(&sample(), LIST, json!({ "query": "TEXT" })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into()), (5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "query": "second text" })).unwrap();
        assert_eq!(indexes(&result), [(5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "query": "two.pdf" })).unwrap();
        assert_eq!(indexes(&result), [(4, "f1".into())]);
        let result = run(&sample(), LIST, json!({ "query": "example" })).unwrap();
        assert_eq!(indexes(&result), [(2, "l1".into())]);
    }

    #[test]
    fn list_query_with_no_match_is_empty() {
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "nothing like this" })).unwrap(),
            json!([])
        );
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "640x480" })).unwrap(),
            json!([]),
            "images have no text"
        );
    }

    #[test]
    fn list_blank_query_lists_everything() {
        let all = run(&sample(), LIST, json!({})).unwrap();
        assert_eq!(run(&sample(), LIST, json!({ "query": "" })).unwrap(), all);
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "   " })).unwrap(),
            all
        );
    }

    #[test]
    fn list_query_combines_with_type_then_limit() {
        let result = run(
            &sample(),
            LIST,
            json!({ "query": "text", "type": "text", "limit": 1 }),
        )
        .unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into())]);
        let result = run(
            &sample(),
            LIST,
            json!({ "query": "example", "type": "text" }),
        )
        .unwrap();
        assert_eq!(
            result,
            json!([]),
            "the link matches the query but not the type"
        );
    }

    fn spec(name: &str) -> CommandSpec {
        specs().into_iter().find(|spec| spec.name == name).unwrap()
    }

    #[test]
    fn apps_lists_each_rule_by_bundle_id() {
        assert_eq!(apps(&AppRules::new()), json!([]));
        let rules: AppRules = [("com.b", AppRule::Never), ("com.a", AppRule::Never)]
            .into_iter()
            .map(|(app, rule)| (AppId::from(app), rule))
            .chain([
                (AppId::new(AppIdKind::Desktop, "org.a"), AppRule::Passwords),
                (AppId::new(AppIdKind::Exe, "/bin/x"), AppRule::Never),
            ])
            .collect();
        assert_eq!(
            apps(&rules),
            json!([
                { "app": "com.a", "rule": "never" },
                { "app": "com.b", "rule": "never" },
                { "app": "desktop:org.a", "rule": "passwords" },
                { "app": "exe:/bin/x", "rule": "never" },
            ])
        );
        assert!(toolcrab_core::validate_args(&spec(APPS), &json!({})).is_ok());
    }

    #[test]
    fn app_rule_reads_never_and_save_and_trims_the_app() {
        assert_eq!(
            app_rule(&json!({ "app": " com.a ", "rule": "never" })).unwrap(),
            (AppId::bundle("com.a"), Some(AppRule::Never))
        );
        assert_eq!(
            app_rule(&json!({ "app": "com.a", "rule": "save" })).unwrap(),
            (AppId::bundle("com.a"), None)
        );
        assert_eq!(
            app_rule(&json!({ "app": "Отдел.приложение-1_x", "rule": "never" }))
                .unwrap()
                .0,
            AppId::bundle("Отдел.приложение-1_x"),
            "odd characters are kept"
        );
        assert_eq!(
            app_rule(&json!({ "app": " desktop:org.a ", "rule": "never" }))
                .unwrap()
                .0,
            AppId::new(AppIdKind::Desktop, "org.a"),
            "a prefixed text names its kind"
        );
        for blank in ["", "   "] {
            let error = app_rule(&json!({ "app": blank, "rule": "never" })).unwrap_err();
            assert!(error.to_string().starts_with("`app` must be"), "{blank:?}");
        }
    }

    #[test]
    fn app_rule_spec_takes_app_and_rule_positionally_and_only_known_rules() {
        let spec = spec(APP_RULE);
        assert_eq!(spec.positional(), ["app", "rule"]);
        let check = |args: Value| toolcrab_core::validate_args(&spec, &args);
        assert!(check(json!({ "app": "com.a", "rule": "never" })).is_ok());
        assert!(check(json!({ "app": "com.a", "rule": "save" })).is_ok());
        assert!(check(json!({ "app": "com.a", "rule": "passwords" })).is_ok());
        for bad in [
            json!({ "app": "com.a" }),
            json!({ "rule": "never" }),
            json!({ "app": "com.a", "rule": "Never" }),
            json!({ "app": "com.a", "rule": "Passwords" }),
            json!({ "app": 1, "rule": "never" }),
        ] {
            assert!(check(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn select_app_spec_takes_app_and_rule_positionally_and_only_known_rules() {
        let spec = spec(SELECT_APP);
        assert_eq!(spec.positional(), ["app", "rule"]);
        let check = |args: Value| toolcrab_core::validate_args(&spec, &args);
        for rule in ["everywhere", "off", "remove"] {
            assert!(
                check(json!({ "app": "com.a", "rule": rule })).is_ok(),
                "{rule}"
            );
        }
        for bad in [
            json!({ "app": "com.a" }),
            json!({ "rule": "off" }),
            json!({ "app": "com.a", "rule": "Off" }),
            json!({ "app": "com.a", "rule": "never" }),
            json!({ "app": "com.a", "rule": "save" }),
            json!({ "app": 1, "rule": "off" }),
        ] {
            assert!(check(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn list_and_get_name_a_selection_and_nothing_else() {
        use crate::service::{Origin, SecretMark};
        let selected = |id: &str, body: &str| Entry {
            origin: Some(Origin::Selection),
            ..text(id, body)
        };
        let entries = [
            selected("sel", "picked words"),
            text("plain", "typed words"),
            Entry {
                secret: Some(SecretMark::Kept),
                ..selected("both", "Kq8mR2vL5qWz")
            },
        ];
        let listed = run(&entries, LIST, json!({})).unwrap();
        assert_eq!(listed[0]["origin"], "selection");
        assert!(listed[1].get("origin").is_none(), "{}", listed[1]);
        assert_eq!(
            (&listed[2]["origin"], &listed[2]["secret"]),
            (&json!("selection"), &json!("kept"))
        );
        for (wanted, origin) in [
            ("sel", Some("selection")),
            ("2", None),
            ("3", Some("selection")),
        ] {
            let got = run(&entries, GET, json!({ "entry": wanted })).unwrap();
            assert_eq!(
                got.get("origin").and_then(Value::as_str),
                origin,
                "{wanted}"
            );
        }
        let query = run(&entries, LIST, json!({ "query": "picked" })).unwrap();
        assert_eq!(query[0]["origin"], "selection", "a filtered list too");
    }

    #[test]
    fn list_spec_accepts_query_as_string_only() {
        let list_spec = &specs()[0];
        assert!(toolcrab_core::validate_args(list_spec, &json!({ "query": "привет" })).is_ok());
        assert_eq!(
            toolcrab_core::validate_args(list_spec, &json!({ "query": 5 })),
            Err("`query` must be a string".into())
        );
    }

    fn secret(id: &str, body: &str, mark: crate::service::SecretMark) -> Entry {
        Entry {
            secret: Some(mark),
            ..text(id, body)
        }
    }

    /// A likely password, a kept one and a plain text.
    fn with_secrets() -> Vec<Entry> {
        use crate::service::SecretMark::{Kept, Likely};
        vec![
            secret("pw", "Xk9mP2vL5qWzR7tB", Likely),
            secret("kept", "Kq8mR2vL5qWz", Kept),
            text("plain", "plain words"),
            Entry {
                kind: EntryKind::Link {
                    url: "https://example.com/Xk9mP2".into(),
                },
                ..secret("link", "", Likely)
            },
        ]
    }

    #[test]
    fn list_masks_a_likely_password_with_a_fixed_mask_and_names_the_mark() {
        let result = run(&with_secrets(), LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], MASK);
        assert_eq!(result[0]["secret"], "likely");
        assert_eq!(result[1]["preview"], "Kq8mR2vL5qWz");
        assert_eq!(result[1]["secret"], "kept");
        assert_eq!(result[2]["preview"], "plain words");
        assert!(result[2].get("secret").is_none(), "absent without a mark");
        assert_eq!(result[3]["preview"], MASK);
        let short = run(
            &[secret("s", "Xk9#mP2$", crate::service::SecretMark::Likely)],
            LIST,
            json!({}),
        )
        .unwrap();
        assert_eq!(short[0]["preview"], MASK, "the same mask for any length");
        assert_eq!(MASK.chars().count(), 8);
        assert!(!result.to_string().contains("Xk9mP2vL5qWzR7tB"), "{result}");
    }

    #[test]
    fn a_query_never_finds_a_likely_password_by_its_text() {
        let entries = with_secrets();
        for query in ["Xk9", "xk9mp2vl5qwzr7tb", "example"] {
            assert_eq!(
                run(&entries, LIST, json!({ "query": query })).unwrap(),
                json!([]),
                "{query}"
            );
        }
        assert_eq!(
            indexes(&run(&entries, LIST, json!({ "query": "Kq8" })).unwrap()),
            [(2, "kept".into())]
        );
        assert_eq!(
            run(&entries, LIST, json!({ "query": " " }))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }

    #[test]
    fn get_masks_a_likely_password_unless_its_id_comes_with_reveal() {
        let entries = with_secrets();
        let masked = json!({ "type": "text", "text": MASK, "secret": "likely" });
        assert_eq!(run(&entries, GET, json!({ "entry": "1" })).unwrap(), masked);
        assert_eq!(
            run(&entries, GET, json!({ "entry": "pw" })).unwrap(),
            masked
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "pw", "reveal": false })).unwrap(),
            masked
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "pw", "reveal": true })).unwrap(),
            json!({ "type": "text", "text": "Xk9mP2vL5qWzR7tB", "secret": "likely" })
        );
        let error = run(&entries, GET, json!({ "entry": "1", "reveal": true })).unwrap_err();
        assert_eq!(
            error.to_string(),
            "--reveal needs the entry's id, not its index"
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "4" })).unwrap(),
            json!({ "type": "link", "text": MASK, "secret": "likely" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "2" })).unwrap(),
            json!({ "type": "text", "text": "Kq8mR2vL5qWz", "secret": "kept" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "3", "reveal": true })).unwrap(),
            json!({ "type": "text", "text": "plain words" }),
            "reveal on a plain entry changes nothing"
        );
        let spec = spec(GET);
        assert!(
            toolcrab_core::validate_args(&spec, &json!({ "entry": "pw", "reveal": true })).is_ok()
        );
        assert!(
            toolcrab_core::validate_args(&spec, &json!({ "entry": "pw", "reveal": "yes" }))
                .is_err()
        );
    }

    #[test]
    fn only_an_entry_still_marked_likely_names_a_password_by_index_or_id() {
        let entries = with_secrets();
        for (wanted, likely) in [
            ("1", true),
            ("pw", true),
            ("4", true),
            ("link", true),
            ("2", false),
            ("kept", false),
            ("3", false),
            ("plain", false),
            ("0", false),
            ("5", false),
            ("nope", false),
            ("", false),
        ] {
            assert_eq!(
                names_likely_password(&entries, wanted),
                likely,
                "{wanted:?}"
            );
        }
        assert!(!names_likely_password(&[], "1"), "empty history");
    }

    #[test]
    fn a_lasting_name_is_the_id_unless_the_id_reads_as_an_index() {
        let mut entries = with_secrets();
        for (wanted, name) in [("1", "pw"), ("pw", "pw"), ("3", "plain"), ("4", "link")] {
            assert_eq!(lasting_name(&entries, wanted).unwrap(), name, "{wanted}");
        }
        for missing in ["0", "5", "nope", ""] {
            assert!(lasting_name(&entries, missing).is_err(), "{missing:?}");
        }
        assert!(lasting_name(&[], "1").is_err(), "empty history");
        entries[2].id = "42".into();
        assert_eq!(lasting_name(&entries, "3").unwrap(), "3", "an id of digits");
        assert_eq!(find(&entries, "3").unwrap().id, "42");
    }

    #[test]
    fn list_shows_no_app_for_images_and_files() {
        let mut image = image("i", None);
        image.source_app = Some("com.tinyspeck.slackmacgap".into());
        let mut note = text("t", "x");
        note.source_app = Some("com.apple.Notes".into());
        let result = run(&[image, note], LIST, json!({})).unwrap();
        assert_eq!(result[0]["source_app"], Value::Null);
        assert_eq!(result[1]["source_app"], "com.apple.Notes");
    }

    #[test]
    fn app_rule_takes_passwords() {
        assert_eq!(
            app_rule(&json!({ "app": "com.vault", "rule": "passwords" })).unwrap(),
            (AppId::bundle("com.vault"), Some(AppRule::Passwords))
        );
        let rules: AppRules = [(AppId::bundle("com.vault"), AppRule::Passwords)]
            .into_iter()
            .collect();
        assert_eq!(
            apps(&rules),
            json!([{ "app": "com.vault", "rule": "passwords" }])
        );
    }
}
